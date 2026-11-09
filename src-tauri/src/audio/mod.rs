//! Rust audio core: what the console plays through (`src/rust-engine.ts` talks to it).

pub mod decode;
mod dsp;
pub mod separate;
pub mod fx;
pub mod mixer;
mod stretch;
mod voice;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use decode::Track;
use mixer::{Command, Meters, Mixer, Trash};
use serde::Serialize;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

#[derive(Serialize, Clone, Debug)]
pub struct OutputDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub channels: u16,
    pub sample_rate: u32,
}

pub fn list_outputs() -> Result<Vec<OutputDevice>, String> {
    let host = cpal::default_host();
    let default = host.default_output_device().and_then(|d| d.id().ok());
    let devices = host.output_devices().map_err(|e| e.to_string())?;
    Ok(devices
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
        .collect())
}

fn find_device(id: Option<&str>) -> Result<cpal::Device, String> {
    let host = cpal::default_host();
    match id {
        None => host.default_output_device().ok_or_else(|| "no output device".into()),
        // A device saved earlier may be unplugged today: the default beats silence.
        Some(id) => id.parse().ok().and_then(|parsed| host.device_by_id(&parsed))
            .or_else(|| host.default_output_device()).ok_or_else(|| "no output device".into()),
    }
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
    pub key_lock_latency_ms: f64,
}

fn open_config(device: &cpal::Device, buffer: u32) -> Result<cpal::StreamConfig, String> {
    let config = device.default_output_config().map_err(|e| e.to_string())?;
    if config.sample_format() != cpal::SampleFormat::F32 {
        return Err(format!("unsupported sample format {}", config.sample_format()));
    }
    let mut config: cpal::StreamConfig = config.into();
    config.buffer_size = cpal::BufferSize::Fixed(buffer);
    Ok(config)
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

fn write_stereo(frame: &mut [f32], left: f32, right: f32) {
    for (channel, slot) in frame.iter_mut().enumerate() {
        *slot = match channel { 0 => left, 1 => right, _ => 0.0 };
    }
}

fn reported_us(info: &cpal::OutputCallbackInfo) -> u64 {
    let stamp = info.timestamp();
    stamp.playback.duration_since(stamp.callback).as_micros() as u64
}

pub struct Engine {
    mixer: Arc<Mutex<Mixer>>,
    commands: rtrb::Producer<Command>,
    trash: rtrb::Consumer<Trash>,
    meters: Arc<Meters>,
    timing: Arc<Timing>,
    master: Option<cpal::Stream>,
    headset: Option<cpal::Stream>,
    headset_rate: Option<u32>,
    buffer: u32,
    rate: u32,
    /// Tracks decoded and waiting for the deck to take them.
    pub pending: [Option<Arc<Track>>; 2],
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
            master: None, headset: None, headset_rate: None, buffer, rate: 48_000, pending: [None, None],
        }
    }

    /// Opens both outputs; `None` is the system default, for the headset as for the master.
    pub fn set_devices(&mut self, master: Option<&str>, headset: &Option<String>) -> Result<(), String> {
        self.master = None;
        self.headset = None;
        self.headset_rate = None;
        self.timing = Arc::default();
        let timing = self.timing.clone();

        let device = find_device(master)?;
        let config = open_config(&device, self.buffer)?;
        let (master_rate, master_channels) = (config.sample_rate, config.channels as usize);
        self.mixer.lock().map_err(|e| e.to_string())?.set_device_rate(master_rate);
        self.rate = master_rate;

        let mut cue_tx;
        {
            let device = find_device(headset.as_deref())?;
            let config = open_config(&device, self.buffer)?;
            let rate = config.sample_rate;
            let channels = config.channels as usize;
            let (tx, ring) = rtrb::RingBuffer::new(1 << 15);
            cue_tx = Some(tx);
            let mut reader = HeadsetReader {
                ring, step: master_rate as f64 / rate as f64, phase: 0.0, current: [0.0; 2], next: [0.0; 2],
                target_fill: self.buffer as usize * 3, primed: false,
            };
            let timing = timing.clone();
            let errors = timing.clone();
            let stream = device
                .build_output_stream(
                    config,
                    move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
                        timing.headset_reported_us.store(reported_us(info), Relaxed);
                        timing.headset_callback_frames.store((data.len() / channels) as u32, Relaxed);
                        for frame in data.chunks_exact_mut(channels) {
                            let [left, right] = reader.read(&timing);
                            write_stereo(frame, left, right);
                        }
                    },
                    move |_| { errors.stream_errors.fetch_add(1, Relaxed); },
                    None,
                )
                .map_err(|e| e.to_string())?;
            stream.play().map_err(|e| e.to_string())?;
            self.headset = Some(stream);
            self.headset_rate = Some(rate);
        }

        let mixer = self.mixer.clone();
        let errors = timing.clone();
        let (mut bus, mut cue_bus) = (vec![0.0f32; 1 << 16], vec![0.0f32; if cue_tx.is_some() { 1 << 16 } else { 0 }]);
        let stream = device
            .build_output_stream(
                config,
                move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
                    timing.master_reported_us.store(reported_us(info), Relaxed);
                    timing.master_callback_frames.store((data.len() / master_channels) as u32, Relaxed);
                    timing.master_callbacks.fetch_add(1, Relaxed);
                    let frames = (data.len() / master_channels).min(bus.len() / 2);
                    data.fill(0.0);
                    // Only contended while the devices are being swapped.
                    let Ok(mut mixer) = mixer.try_lock() else { return };
                    let cue_len = if cue_bus.is_empty() { 0 } else { frames * 2 };
                    mixer.render(&mut bus[..frames * 2], &mut cue_bus[..cue_len]);
                    for (out, input) in data.chunks_exact_mut(master_channels).zip(bus.chunks_exact(2)) {
                        write_stereo(out, input[0], input[1]);
                    }
                    if let Some(tx) = &mut cue_tx {
                        for sample in &cue_bus[..cue_len] {
                            if tx.push(*sample).is_err() { break; }
                        }
                    }
                },
                move |_| { errors.stream_errors.fetch_add(1, Relaxed); },
                None,
            )
            .map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        self.master = Some(stream);
        Ok(())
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
            key_lock_latency_ms: stretch as f64 * 1000.0 / rate as f64,
        }
    }
}
