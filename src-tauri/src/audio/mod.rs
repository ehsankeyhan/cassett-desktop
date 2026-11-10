//! Rust audio core: what the console plays through (`src/rust-engine.ts` talks to it).

pub mod decode;
mod dsp;
pub mod separate;
pub mod fx;
pub mod mixer;
mod stretch;
mod voice;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use mixer::{Command, Meters, Mixer, Trash};
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

#[derive(Serialize, Clone, Debug)]
pub struct OutputDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub channels: u16,
    pub sample_rate: u32,
}

/// Hosts other than the system's own (ASIO on Windows) are listed once: finding their devices
/// loads each driver for a moment, which must not happen again while one of them is playing.
static OTHER_HOSTS: Mutex<Option<Vec<OutputDevice>>> = Mutex::new(None);

fn other_hosts() -> Vec<OutputDevice> {
    let Ok(mut known) = OTHER_HOSTS.lock() else { return Vec::new() };
    known.get_or_insert_with(|| {
        let own = cpal::default_host().id();
        cpal::available_hosts().into_iter().filter(|id| *id != own).filter_map(|id| cpal::host_from_id(id).ok().map(|host| (id, host)))
            .flat_map(|(host_id, host)| {
                host.output_devices().map(|devices| devices.filter_map(|device| {
                    let id = device.id().ok()?;
                    let name = device.description().ok().map_or_else(|| id.id().to_string(), |d| d.name().to_string());
                    let config = device.default_output_config().ok();
                    Some(OutputDevice {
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

pub fn list_outputs() -> Result<Vec<OutputDevice>, String> {
    let host = cpal::default_host();
    let default = host.default_output_device().and_then(|d| d.id().ok());
    let devices = host.output_devices().map_err(|e| e.to_string())?;
    let mut found: Vec<OutputDevice> = devices
        .filter_map(|device| {
            let id = device.id().ok()?;
            let config = device.default_output_config().ok()?;
            Some(OutputDevice {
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
}

#[derive(Serialize, Debug)]
pub struct Status {
    pub positions: [f64; 2],
    pub playing: [bool; 2],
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
    pub key_lock_latency_ms: f64,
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
struct HeadsetReader {
    ring: rtrb::Consumer<f32>,
    step: f64,
    phase: f64,
    current: [f32; 2],
    next: [f32; 2],
    target_fill: usize,
    primed: bool,
}

impl HeadsetReader {
    fn read(&mut self, timing: &Timing) -> [f32; 2] {
        let fill = self.ring.slots() / 2;
        if !self.primed {
            if fill < self.target_fill {
                return [0.0; 2];
            }
            self.primed = true;
        }
        let lean = ((fill as f64 - self.target_fill as f64) / self.target_fill as f64).clamp(-1.0, 1.0) * 0.002;
        self.phase += self.step * (1.0 + lean);
        while self.phase >= 1.0 {
            self.phase -= 1.0;
            self.current = self.next;
            if self.ring.slots() < 2 {
                self.primed = false;
                timing.headset_underruns.fetch_add(1, Relaxed);
                return [0.0; 2];
            }
            self.next = [self.ring.pop().unwrap_or(0.0), self.ring.pop().unwrap_or(0.0)];
        }
        let t = self.phase as f32;
        [self.current[0] + (self.next[0] - self.current[0]) * t, self.current[1] + (self.next[1] - self.current[1]) * t]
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

/// Frames the render thread works in, and how far ahead of the device it keeps the ring: enough to
/// ride out a burst (the worst measured, key lock, is about 1 ms) with little added latency (10 ms).
const RENDER_BLOCK: usize = 256;
const RENDER_AHEAD: usize = RENDER_BLOCK * 2;

/// The mixer runs here, on its own real-time thread, rendering ahead into a ring the device reads.
/// The device callback then only copies, so no burst of work (Rubber Band, a stem load) can make it
/// late. Stereo master and stereo cue go in as four floats per frame.
struct RenderThread { stop: Arc<AtomicBool>, thread: std::thread::JoinHandle<()> }

impl RenderThread {
    fn start(mixer: Arc<Mutex<Mixer>>, mut ring: rtrb::Producer<f32>, rate: u32, timing: Arc<Timing>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let quit = stop.clone();
        let thread = std::thread::Builder::new().name("cassett-audio-render".into()).spawn(move || {
            // Real-time scheduling (MMCSS "Pro Audio" on Windows, a time constraint on macOS).
            let _priority = audio_thread_priority::promote_current_thread_to_real_time(RENDER_BLOCK as u32, rate).ok();
            let (mut master, mut cue) = (vec![0f32; RENDER_BLOCK * 2], vec![0f32; RENDER_BLOCK * 2]);
            let capacity = ring.buffer().capacity() / 4;
            while !quit.load(Relaxed) {
                // At least two of the device's own callbacks ahead: some Windows drivers ask for 1024.
                // One device callback plus a block in hand: WASAPI's shared mode asks for 10 ms
                // (480 frames) at a time, and twice that only added latency.
                let ahead = RENDER_AHEAD.max(timing.master_callback_frames.load(Relaxed) as usize + RENDER_BLOCK).min(capacity - RENDER_BLOCK);
                while capacity - ring.slots() / 4 < ahead && ring.slots() >= RENDER_BLOCK * 4 {
                    match mixer.try_lock() {
                        Ok(mut mixer) => {
                            mixer.lead_seconds = ahead as f64 / rate as f64;
                            mixer.render(&mut master, &mut cue);
                        }
                        Err(_) => { master.fill(0.0); cue.fill(0.0); }
                    }
                    let Ok(chunk) = ring.write_chunk_uninit(RENDER_BLOCK * 4) else { break };
                    let frames = master.chunks_exact(2).zip(cue.chunks_exact(2)).flat_map(|(m, c)| [m[0], m[1], c[0], c[1]]);
                    chunk.fill_from_iter(frames);
                    timing.rendered_blocks.fetch_add(1, Relaxed);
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
    mixer: Arc<Mutex<Mixer>>,
    commands: rtrb::Producer<Command>,
    trash: rtrb::Consumer<Trash>,
    meters: Arc<Meters>,
    timing: Arc<Timing>,
    master: Option<cpal::Stream>,
    render: Option<RenderThread>,
    headset: Option<cpal::Stream>,
    headset_rate: Option<u32>,
    buffer: u32,
    rate: u32,
    /// Tracks decoded and waiting for the deck to take them.
    pub pending: [Option<Arc<decode::Pcm>>; 2],
}

impl Engine {
    pub fn new(buffer: u32) -> Self {
        let (commands, command_rx) = rtrb::RingBuffer::new(256);
        let (trash_tx, trash) = rtrb::RingBuffer::new(64);
        let meters = Arc::new(Meters::default());
        Self {
            mixer: Arc::new(Mutex::new(Mixer::new(48_000, command_rx, trash_tx, meters.clone()))),
            commands, trash, meters,
            timing: Arc::default(),
            master: None, render: None, headset: None, headset_rate: None, buffer, rate: 48_000, pending: [None, None],
        }
    }

    /// Opens both outputs; `None` is the system default, for the headset as for the master.
    /// The same device chosen for both, with four outputs or more (a DJ controller's sound card):
    /// one stream, the master on 1 and 2 and the headset on 3 and 4, as the hardware is wired.
    pub fn set_devices(&mut self, master: Option<&str>, headset: &Option<String>) -> Result<(), String> {
        self.master = None;
        if let Some(render) = self.render.take() { render.end(); }
        self.headset = None;
        self.headset_rate = None;
        self.timing = Arc::default();
        let timing = self.timing.clone();

        let (master_id, headset_id) = (parse_id(master), parse_id(headset.as_deref()));
        let device = find_device(master_id.as_ref())?;
        let (config, format) = open_config(&device, self.buffer)?;
        let (master_rate, master_channels) = (config.sample_rate, config.channels as usize);
        {
            let mut mixer = self.mixer.lock().map_err(|e| e.to_string())?;
            mixer.set_device_rate(master_rate);
            mixer.lead_seconds = RENDER_AHEAD as f64 / master_rate as f64;
        }
        self.rate = master_rate;

        let cue_on_master = master_channels >= 4 && master_id.is_some() && master_id == headset_id;
        let mut cue_tx = None;
        if cue_on_master {
            self.headset_rate = Some(master_rate);
        } else {
            let device = find_device(headset_id.as_ref())?;
            let (config, format) = open_config(&device, self.buffer)?;
            let rate = config.sample_rate;
            let channels = config.channels as usize;
            let (tx, ring) = rtrb::RingBuffer::new(1 << 15);
            cue_tx = Some(tx);
            let mut reader = HeadsetReader {
                ring, step: master_rate as f64 / rate as f64, phase: 0.0, current: [0.0; 2], next: [0.0; 2],
                target_fill: self.buffer as usize * 3, primed: false,
            };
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

        let (ring_tx, mut ring) = rtrb::RingBuffer::<f32>::new(8192 * 4);
        let render = RenderThread::start(self.mixer.clone(), ring_tx, master_rate, timing.clone());
        let waker = render.thread.thread().clone();
        let live = timing.clone();
        let stream = build_output(&device, config, format, move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
            live.master_reported_us.store(reported_us(info), Relaxed);
            live.master_callback_frames.store((data.len() / master_channels) as u32, Relaxed);
            live.master_callbacks.fetch_add(1, Relaxed);
            let frames = data.len() / master_channels;
            let ready = (ring.slots() / 4).min(frames);
            if ready < frames { live.master_underruns.fetch_add(1, Relaxed); }
            if let Ok(chunk) = ring.read_chunk(ready * 4) {
                let (a, b) = chunk.as_slices();
                let mut samples = a.iter().chain(b.iter()).copied();
                for out in data.chunks_exact_mut(master_channels).take(ready) {
                    let (l, r, cl, cr) = (samples.next().unwrap_or(0.0), samples.next().unwrap_or(0.0), samples.next().unwrap_or(0.0), samples.next().unwrap_or(0.0));
                    write_frame(out, l, r, cue_on_master.then_some([cl, cr]));
                    if let Some(tx) = &mut cue_tx { let _ = tx.push(cl); let _ = tx.push(cr); }
                }
                chunk.commit_all();
            }
            for out in data.chunks_exact_mut(master_channels).skip(ready) { out.fill(0.0); }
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

    /// The console has gone: both outputs close, the render thread ends and the decks give their
    /// songs back, so the app costs nothing for audio until a console opens the outputs again.
    pub fn release(&mut self) {
        self.master = None;
        if let Some(render) = self.render.take() { render.end(); }
        self.headset = None;
        self.headset_rate = None;
        self.pending = [None, None];
        if let Ok(mut mixer) = self.mixer.lock() { mixer.unload_all(); }
        while self.trash.pop().is_ok() {}
    }

    pub fn send(&mut self, command: Command) -> Result<(), String> {
        while self.trash.pop().is_ok() {}
        self.commands.push(command).map_err(|_| "audio command queue full".to_string())
    }

    pub fn rate(&self) -> u32 { self.rate }

    pub fn meters(&self) -> Arc<Meters> { self.meters.clone() }

    pub fn status(&self) -> Status {
        let (rate, stretch) = self.mixer.lock().map_or((48_000, 0), |m| (m.rate(), m.key_lock_latency_frames()));
        let t = &self.timing;
        Status {
            positions: [0, 1].map(|d| f64::from_bits(self.meters.decks[d].position.load(Relaxed))),
            playing: [0, 1].map(|d| self.meters.decks[d].playing.load(Relaxed)),
            master_rate: rate,
            headset_rate: self.headset_rate,
            master_reported_ms: t.master_reported_us.load(Relaxed) as f64 / 1000.0,
            headset_reported_ms: t.headset_reported_us.load(Relaxed) as f64 / 1000.0,
            master_callback_frames: t.master_callback_frames.load(Relaxed),
            headset_callback_frames: t.headset_callback_frames.load(Relaxed),
            master_callbacks: t.master_callbacks.load(Relaxed),
            stream_errors: t.stream_errors.load(Relaxed),
            headset_underruns: t.headset_underruns.load(Relaxed),
            master_underruns: t.master_underruns.load(Relaxed),
            rendered_blocks: t.rendered_blocks.load(Relaxed),
            key_lock_latency_ms: stretch as f64 * 1000.0 / rate as f64,
        }
    }
}
