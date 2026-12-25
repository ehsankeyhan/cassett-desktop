//! Rust audio core: what the console plays through (`src/rust-audio.ts` talks to it).

pub mod decode;
pub mod dsp;
pub mod graph;
pub mod separate;
mod stretch;
pub mod tones;
pub mod voice;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use dsp::Resampler;
use graph::{Batch, Clock, Event, Graph, Mic, BLOCK, RATE};
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

#[derive(Serialize, Clone, Debug)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub channels: u16,
    pub sample_rate: u32,
}

/// Hosts other than the system's own (ASIO on Windows) are listed once: finding their devices
/// loads each driver for a moment, which must not happen again while one of them is playing.
static OTHER_HOSTS: Mutex<Option<Vec<Device>>> = Mutex::new(None);

fn other_hosts() -> Vec<Device> {
    let Ok(mut known) = OTHER_HOSTS.lock() else { return Vec::new() };
    known.get_or_insert_with(|| {
        let own = cpal::default_host().id();
        cpal::available_hosts().into_iter().filter(|id| *id != own).filter_map(|id| cpal::host_from_id(id).ok().map(|host| (id, host)))
            .flat_map(|(host_id, host)| {
                host.output_devices().map(|devices| devices.filter_map(|device| {
                    let id = device.id().ok()?;
                    let name = device.description().ok().map_or_else(|| id.id().to_string(), |d| d.name().to_string());
                    let config = device.default_output_config().ok();
                    Some(Device {
                        is_default: false,
                        id: id.to_string(),
                        // "ASIO: Pioneer DDJ": the same hardware is in the list under Windows' own name too.
                        name: format!("{}: {name}", host_id.name()),
                        channels: config.as_ref().map_or(0, |c| c.channels()),
                        sample_rate: config.as_ref().map_or(0, |c| c.sample_rate()),
                    })
                }).collect::<Vec<_>>()).unwrap_or_default()
            })
            .collect()
    }).clone()
}

pub fn list_outputs() -> Result<Vec<Device>, String> {
    let host = cpal::default_host();
    let default = host.default_output_device().and_then(|d| d.id().ok());
    let devices = host.output_devices().map_err(|e| e.to_string())?;
    let mut found: Vec<Device> = devices
        .filter_map(|device| {
            let id = device.id().ok()?;
            let config = device.default_output_config().ok()?;
            Some(Device {
                is_default: default.as_ref() == Some(&id),
                id: id.to_string(),
                name: device.description().ok().map_or_else(|| id.to_string(), |d| d.name().to_string()),
                channels: config.channels(),
                sample_rate: config.sample_rate(),
            })
        })
        .collect();
    found.extend(other_hosts());
    Ok(found)
}

/// Microphones and other inputs.
pub fn list_inputs() -> Result<Vec<Device>, String> {
    let host = cpal::default_host();
    let default = host.default_input_device().and_then(|d| d.id().ok());
    let devices = host.input_devices().map_err(|e| e.to_string())?;
    Ok(devices.filter_map(|device| {
        let id = device.id().ok()?;
        let config = device.default_input_config().ok()?;
        Some(Device {
            is_default: default.as_ref() == Some(&id), name: device.description().ok().map_or_else(|| id.to_string(), |d| d.name().to_string()),
            id: id.to_string(), channels: config.channels(), sample_rate: config.sample_rate(),
        })
    }).collect())
}

fn parse_id(id: Option<&str>) -> Option<cpal::DeviceId> {
    id.and_then(|id| id.parse().ok())
}

/// The id says which host the device is on (the system's own, or ASIO on Windows).
fn find_device(id: Option<&cpal::DeviceId>) -> Result<cpal::Device, String> {
    let host = cpal::default_host();
    // A device saved earlier may be unplugged today: the default beats silence.
    id.and_then(|id| if id.host() == host.id() { host.device_by_id(id) } else { cpal::host_from_id(id.host()).ok()?.device_by_id(id) })
        .or_else(|| host.default_output_device()).ok_or_else(|| "no output device".into())
}

/// Live numbers from the audio callbacks.
#[derive(Default)]
struct Timing {
    /// Callback-to-speaker delay the driver reports, in microseconds.
    master_reported_us: AtomicU64,
    headset_reported_us: AtomicU64,
    master_callback_frames: AtomicU32,
    headset_callback_frames: AtomicU32,
    master_callbacks: AtomicU64,
    stream_errors: AtomicU64,
    headset_underruns: AtomicU64,
    /// Callbacks that found the render thread behind, and blocks it has rendered.
    master_underruns: AtomicU64,
    rendered_blocks: AtomicU64,
    render_us: AtomicU64,
    render_worst_us: AtomicU64,
}

#[derive(Serialize, Debug)]
pub struct Status {
    pub master_rate: u32,
    pub headset_rate: Option<u32>,
    pub master_reported_ms: f64,
    pub headset_reported_ms: f64,
    pub master_callback_frames: u32,
    pub headset_callback_frames: u32,
    pub master_callbacks: u64,
    pub stream_errors: u64,
    pub headset_underruns: u64,
    pub master_underruns: u64,
    pub rendered_blocks: u64,
    /// The longest and the average time a block took to work out, in microseconds; it lasts 2667.
    pub block_worst_us: u64,
    pub block_average_us: u64,
}

/// The device's own format at our buffer size, or the nearest size the device takes (an ASIO
/// driver has its own limits).
fn open_config(device: &cpal::Device, buffer: u32) -> Result<(cpal::StreamConfig, cpal::SampleFormat), String> {
    let supported = device.default_output_config().map_err(|e| e.to_string())?;
    let format = supported.sample_format();
    let frames = match supported.buffer_size() {
        cpal::SupportedBufferSize::Range { min, max } if min <= max => buffer.clamp(*min, *max),
        _ => buffer,
    };
    let mut config: cpal::StreamConfig = supported.into();
    config.buffer_size = cpal::BufferSize::Fixed(frames);
    Ok((config, format))
}

/// Opens an output that `fill` writes as floats, whatever the device takes: Core Audio and WASAPI
/// take floats as they are; ASIO drivers mostly want whole numbers, converted here.
fn build_output<F>(device: &cpal::Device, config: cpal::StreamConfig, format: cpal::SampleFormat, fill: F, timing: Arc<Timing>) -> Result<cpal::Stream, String>
where F: FnMut(&mut [f32], &cpal::OutputCallbackInfo) + Send + 'static {
    fn converted<T, F>(device: &cpal::Device, config: cpal::StreamConfig, mut fill: F, timing: Arc<Timing>) -> Result<cpal::Stream, cpal::Error>
    where T: cpal::SizedSample + cpal::FromSample<f32>, F: FnMut(&mut [f32], &cpal::OutputCallbackInfo) + Send + 'static {
        // Larger than any callback asks for, so the audio thread never has to grow it.
        let mut floats = vec![0f32; 1 << 16];
        device.build_output_stream(
            config,
            move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
                if floats.len() < data.len() { floats.resize(data.len(), 0.0); }
                let block = &mut floats[..data.len()];
                fill(block, info);
                for (out, value) in data.iter_mut().zip(block.iter()) { *out = T::from_sample(value.clamp(-1.0, 1.0)); }
            },
            move |_| { timing.stream_errors.fetch_add(1, Relaxed); },
            None,
        )
    }
    use cpal::SampleFormat as S;
    let stream = match format {
        S::F32 => {
            let errors = timing.clone();
            device.build_output_stream(config, fill, move |_| { errors.stream_errors.fetch_add(1, Relaxed); }, None)
        }
        S::I32 => converted::<i32, F>(device, config, fill, timing),
        S::I24 => converted::<cpal::I24, F>(device, config, fill, timing),
        S::I16 => converted::<i16, F>(device, config, fill, timing),
        S::F64 => converted::<f64, F>(device, config, fill, timing),
        other => return Err(format!("unsupported sample format {other}")),
    };
    stream.map_err(|e| e.to_string())
}

/// Carries the cue bus to a second device, whose clock is not the master's: playback speed leans
/// slightly on how full the ring is, so it neither runs dry nor drifts away.
struct HeadsetReader { ring: rtrb::Consumer<[f32; 2]>, reader: Resampler, step: f64, target_fill: usize, primed: bool }

impl HeadsetReader {
    fn read(&mut self, timing: &Timing) -> [f32; 2] {
        let fill = self.ring.slots();
        if !self.primed && fill < self.target_fill { return [0.0; 2]; }
        self.primed = true;
        let lean = ((fill as f64 - self.target_fill as f64) / self.target_fill as f64).clamp(-1.0, 1.0) * 0.002;
        self.reader.pull(self.step * (1.0 + lean), || self.ring.pop().ok()).unwrap_or_else(|| {
            self.primed = false;
            timing.headset_underruns.fetch_add(1, Relaxed);
            [0.0; 2]
        })
    }
}

/// Channels 1 and 2 carry the stereo pair; with `cue`, channels 3 and 4 carry the headset's.
fn write_frame(frame: &mut [f32], left: f32, right: f32, cue: Option<[f32; 2]>) {
    for (channel, slot) in frame.iter_mut().enumerate() {
        *slot = match (channel, cue) { (0, _) => left, (1, _) => right, (2, Some(cue)) => cue[0], (3, Some(cue)) => cue[1], _ => 0.0 };
    }
}

fn reported_us(info: &cpal::OutputCallbackInfo) -> u64 {
    let stamp = info.timestamp();
    stamp.playback.duration_since(stamp.callback).as_micros() as u64
}

/// How far ahead of the device the render thread keeps the ring, in frames: enough to ride out a
/// burst (the worst measured, key lock, is about 1 ms) with little added latency (10 ms).
const RENDER_AHEAD: usize = 512;
/// Room for a block at any rate a device may have.
const BLOCK_AT_MOST: usize = BLOCK * 5;

/// The graph runs here, on its own real-time thread, rendering ahead into a ring the device reads.
/// The device callback then only copies, so no burst of work (Rubber Band, a stem load) can make it
/// late. Stereo master and stereo cue go in as one frame of four, at the device's own rate.
struct RenderThread { stop: Arc<AtomicBool>, thread: std::thread::JoinHandle<()> }

impl RenderThread {
    fn start(graph: Arc<Mutex<Graph>>, mut ring: rtrb::Producer<[f32; 4]>, rate: u32, timing: Arc<Timing>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let quit = stop.clone();
        let thread = std::thread::Builder::new().name("cassett-audio-render".into()).spawn(move || {
            // Real-time scheduling (MMCSS "Pro Audio" on Windows, a time constraint on macOS).
            let _priority = audio_thread_priority::promote_current_thread_to_real_time(BLOCK as u32 * 2, RATE).ok();
            let (mut master, mut cue) = ([0f32; BLOCK * 2], [0f32; BLOCK * 2]);
            let step = RATE as f64 / rate as f64;
            let mut convert = (rate != RATE).then(|| [Resampler::new(step), Resampler::new(step)]);
            let capacity = ring.buffer().capacity();
            while !quit.load(Relaxed) {
                // One device callback plus some in hand: WASAPI's shared mode asks for 10 ms
                // (480 frames) at a time, some Windows drivers for 1024.
                let ahead = RENDER_AHEAD.max(timing.master_callback_frames.load(Relaxed) as usize + BLOCK * 2).min(capacity - BLOCK_AT_MOST);
                while capacity - ring.slots() < ahead {
                    let began = std::time::Instant::now();
                    match graph.try_lock() {
                        Ok(mut graph) => graph.render(&mut master, &mut cue),
                        Err(_) => { master.fill(0.0); cue.fill(0.0); }
                    }
                    let took = began.elapsed().as_micros() as u64;
                    timing.render_us.fetch_add(took, Relaxed);
                    timing.render_worst_us.fetch_max(took, Relaxed);
                    timing.rendered_blocks.fetch_add(1, Relaxed);
                    for (m, c) in master.chunks_exact(2).zip(cue.chunks_exact(2)) {
                        let (m, c) = ([m[0], m[1]], [c[0], c[1]]);
                        let Some([room, headset]) = &mut convert else { let _ = ring.push([m[0], m[1], c[0], c[1]]); continue };
                        // Both give as many frames, so the headset's wait here for the room's.
                        let (mut held, mut n) = ([[0f32; 2]; 8], 0);
                        headset.push(step, c, |frame| { if n < held.len() { held[n] = frame; n += 1; } });
                        n = 0;
                        room.push(step, m, |frame| { let c = held.get(n).copied().unwrap_or_default(); n += 1; let _ = ring.push([frame[0], frame[1], c[0], c[1]]); });
                    }
                }
                // The device wakes this as it reads; the timeout is only a safety net.
                std::thread::park_timeout(std::time::Duration::from_millis(2));
            }
        }).expect("audio render thread");
        Self { stop, thread }
    }

    fn end(self) {
        self.stop.store(true, Relaxed);
        self.thread.thread().unpark();
        let _ = self.thread.join();
    }
}

pub struct Engine {
    graph: Arc<Mutex<Graph>>,
    batches: rtrb::Producer<Box<Batch>>,
    spent: rtrb::Consumer<Box<Batch>>,
    /// What the graph says, for whoever reports it to the page.
    events: Arc<Mutex<rtrb::Consumer<(f64, Event)>>>,
    clock: Arc<Clock>,
    timing: Arc<Timing>,
    master: Option<cpal::Stream>,
    render: Option<RenderThread>,
    headset: Option<cpal::Stream>,
    headset_rate: Option<u32>,
    microphones: std::collections::HashMap<u32, cpal::Stream>,
    buffer: u32,
    rate: u32,
}

impl Engine {
    pub fn new(buffer: u32) -> Self {
        let (batches, taken) = rtrb::RingBuffer::new(1024);
        let (give_back, spent) = rtrb::RingBuffer::new(1024);
        let (tell, events) = rtrb::RingBuffer::new(4096);
        let clock = Arc::new(Clock::default());
        Self {
            graph: Arc::new(Mutex::new(Graph::new(taken, give_back, tell, clock.clone()))),
            batches, spent, events: Arc::new(Mutex::new(events)), clock, timing: Arc::default(),
            master: None, render: None, headset: None, headset_rate: None, microphones: Default::default(), buffer, rate: RATE,
        }
    }

    /// Opens the outputs. `None` for the master is the system default; for the headset it is no
    /// headset at all, and an empty name the default. The same device chosen for both, with four
    /// outputs or more (a DJ controller's sound card): one stream, the master on 1 and 2 and the
    /// headset on 3 and 4, as the hardware is wired.
    pub fn set_devices(&mut self, master: Option<&str>, headset: Option<&str>) -> Result<(), String> {
        self.close();
        self.timing = Arc::default();
        let timing = self.timing.clone();

        let (master_id, headset_id) = (parse_id(master), parse_id(headset));
        let device = find_device(master_id.as_ref())?;
        let (config, format) = open_config(&device, self.buffer)?;
        let (master_rate, master_channels) = (config.sample_rate, config.channels as usize);
        self.rate = master_rate;

        let cue_on_master = master_channels >= 4 && master_id.is_some() && master_id == headset_id;
        let mut cue_tx = None;
        if cue_on_master {
            self.headset_rate = Some(master_rate);
        } else if headset.is_some() {
            let device = find_device(headset_id.as_ref())?;
            let (config, format) = open_config(&device, self.buffer)?;
            let rate = config.sample_rate;
            let channels = config.channels as usize;
            let (tx, ring) = rtrb::RingBuffer::new(1 << 14);
            cue_tx = Some(tx);
            let step = master_rate as f64 / rate as f64;
            let mut reader = HeadsetReader { ring, reader: Resampler::new(step), step, target_fill: self.buffer as usize * 3, primed: false };
            let live = timing.clone();
            let stream = build_output(&device, config, format, move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
                live.headset_reported_us.store(reported_us(info), Relaxed);
                live.headset_callback_frames.store((data.len() / channels) as u32, Relaxed);
                for frame in data.chunks_exact_mut(channels) {
                    let [left, right] = reader.read(&live);
                    write_frame(frame, left, right, None);
                }
            }, timing.clone())?;
            stream.play().map_err(|e| e.to_string())?;
            self.headset = Some(stream);
            self.headset_rate = Some(rate);
        }

        let (ring_tx, mut ring) = rtrb::RingBuffer::<[f32; 4]>::new(8192);
        let render = RenderThread::start(self.graph.clone(), ring_tx, master_rate, timing.clone());
        let waker = render.thread.thread().clone();
        let live = timing.clone();
        let stream = build_output(&device, config, format, move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
            live.master_reported_us.store(reported_us(info), Relaxed);
            live.master_callback_frames.store((data.len() / master_channels) as u32, Relaxed);
            live.master_callbacks.fetch_add(1, Relaxed);
            let mut dry = false;
            for out in data.chunks_exact_mut(master_channels) {
                let [l, r, cl, cr] = ring.pop().unwrap_or_else(|_| { dry = true; [0.0; 4] });
                write_frame(out, l, r, cue_on_master.then_some([cl, cr]));
                if let Some(tx) = &mut cue_tx { let _ = tx.push([cl, cr]); }
            }
            if dry { live.master_underruns.fetch_add(1, Relaxed); }
            waker.unpark();
        }, timing.clone());
        // Without its output the render thread has nothing to feed.
        let stream = match stream.and_then(|stream| stream.play().map(|()| stream).map_err(|e| e.to_string())) {
            Ok(stream) => stream,
            Err(error) => { render.end(); return Err(error); }
        };
        self.master = Some(stream);
        self.render = Some(render);
        Ok(())
    }

    /// Opens a microphone (`None`: the system's own) and gives the node that plays it.
    pub fn open_microphone(&mut self, stream: u32, id: Option<&str>) -> Result<Mic, String> {
        let host = cpal::default_host();
        let device = parse_id(id).and_then(|id| host.device_by_id(&id)).or_else(|| host.default_input_device()).ok_or("no microphone")?;
        let supported = device.default_input_config().map_err(|e| e.to_string())?;
        let (format, config): (_, cpal::StreamConfig) = (supported.sample_format(), supported.into());
        let (channels, rate) = (config.channels as usize, config.sample_rate);
        let (mut tx, ring) = rtrb::RingBuffer::<[f32; 2]>::new(1 << 14);
        fn listen<T>(device: &cpal::Device, config: cpal::StreamConfig, mut take: impl FnMut(&mut dyn Iterator<Item = f32>) + Send + 'static) -> Result<cpal::Stream, cpal::Error>
        where T: cpal::SizedSample, f32: cpal::FromSample<T> {
            use cpal::Sample;
            device.build_input_stream(config, move |data: &[T], _: &cpal::InputCallbackInfo| take(&mut data.iter().map(|v| f32::from_sample(*v))), |_| {}, None)
        }
        // A microphone with one channel is heard in the middle; the first two of more are left and right.
        let take = move |samples: &mut dyn Iterator<Item = f32>| {
            while let Some(left) = samples.next() {
                let right = if channels > 1 { samples.next().unwrap_or(left) } else { left };
                for _ in 2..channels { samples.next(); }
                let _ = tx.push([left, right]);
            }
        };
        let input = match format {
            cpal::SampleFormat::F32 => listen::<f32>(&device, config, take),
            cpal::SampleFormat::I32 => listen::<i32>(&device, config, take),
            cpal::SampleFormat::I16 => listen::<i16>(&device, config, take),
            other => return Err(format!("unsupported sample format {other}")),
        }.map_err(|e| e.to_string())?;
        input.play().map_err(|e| e.to_string())?;
        self.microphones.insert(stream, input);
        Ok(Mic::new(ring, rate))
    }
    pub fn close_microphone(&mut self, stream: u32) { self.microphones.remove(&stream); }

    fn close(&mut self) {
        self.master = None;
        if let Some(render) = self.render.take() { render.end(); }
        self.headset = None;
        self.headset_rate = None;
    }

    /// The console has gone: the outputs close, the render thread ends and the decks give their
    /// songs back, so the app costs nothing for audio until a console opens the outputs again.
    pub fn release(&mut self) {
        self.close();
        self.microphones.clear();
        if let Ok(mut graph) = self.graph.lock() { graph.clear(); }
        while self.spent.pop().is_ok() {}
        if let Ok(mut events) = self.events.lock() { while events.pop().is_ok() {} }
    }

    pub fn send(&mut self, batch: Batch) -> Result<(), String> {
        while self.spent.pop().is_ok() {}
        self.batches.push(Box::new(batch)).map_err(|_| "audio command queue full".to_string())
    }

    pub fn clock(&self) -> Arc<Clock> { self.clock.clone() }
    pub fn events(&self) -> Arc<Mutex<rtrb::Consumer<(f64, Event)>>> { self.events.clone() }

    pub fn status(&self) -> Status {
        let t = &self.timing;
        let blocks = t.rendered_blocks.load(Relaxed);
        Status {
            master_rate: self.rate,
            headset_rate: self.headset_rate,
            master_reported_ms: t.master_reported_us.load(Relaxed) as f64 / 1000.0,
            headset_reported_ms: t.headset_reported_us.load(Relaxed) as f64 / 1000.0,
            master_callback_frames: t.master_callback_frames.load(Relaxed),
            headset_callback_frames: t.headset_callback_frames.load(Relaxed),
            master_callbacks: t.master_callbacks.load(Relaxed),
            stream_errors: t.stream_errors.load(Relaxed),
            headset_underruns: t.headset_underruns.load(Relaxed),
            master_underruns: t.master_underruns.load(Relaxed),
            rendered_blocks: blocks,
            block_worst_us: t.render_worst_us.swap(0, Relaxed),
            block_average_us: t.render_us.load(Relaxed) / blocks.max(1),
        }
    }
}
