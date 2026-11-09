//! The FX pad's sounds, the same recipes as `lib/dj/effects.ts`. Y (`power`) is how much, X is colour.
//! Effects that move the track itself (roll, brake, reverse, masher, looper, pitcher, speed) are
//! run by the deck and have no audio node here.

use super::dsp::{Biquad, Convolver, Delay, Kind, Noise, Smooth};
use std::f32::consts::TAU;

const BEAT_STEPS: [f32; 6] = [0.25, 0.5, 0.75, 1.0, 1.5, 2.0];
const GLIDE: f32 = 0.02;
const MAX_HITS: usize = 8;

fn step(x: f32, list: &[f32]) -> f32 {
    list[((x * list.len() as f32) as usize).min(list.len() - 1)]
}

#[derive(Clone, Copy)]
struct Hit { wait: i64, age: u64 }

enum Sound {
    Echo { delay: Delay, time: Smooth, feedback: Smooth },
    PingPong { left: Delay, right: Delay, time: Smooth, feedback: Smooth },
    Reverb { convolver: Box<Convolver>, tone: Biquad, frequency: Smooth },
    Flanger { delay: Delay, phase: f32, speed: Smooth },
    Phaser { stages: [Biquad; 4], phase: f32, speed: Smooth, count: u32 },
    Vibrato { delay: Delay, phase: f32, speed: Smooth, depth: Smooth },
    Crush { levels: f32 },
    Slicer { phase: f32, frequency: Smooth, depth: f32 },
    Blast { noise: Noise, band: Biquad, frequency: Smooth, count: u32 },
    Beats { clap: bool, hits: [Option<Hit>; MAX_HITS], noise: Noise, band: Biquad, half: bool, beat: f32 },
    Blower { noise: Noise, band: Biquad, phase: f32, speed: Smooth, count: u32 },
    Sweep { filter: Biquad, frequency: Smooth, kind: Kind, count: u32 },
}

pub struct Fx {
    sound: Sound,
    rate: u32,
    wet: Smooth,
    dry: Smooth,
}

/// Two seconds of decaying noise, as the web console's reverb uses.
fn impulse(rate: u32) -> [Vec<f32>; 2] {
    let length = rate as usize * 2;
    let mut noise = Noise::new(0x2F6E_2B1D);
    [0, 1].map(|_| (0..length).map(|i| noise.next() * (1.0 - i as f32 / length as f32).powi(3)).collect())
}

impl Fx {
    /// Allocates: call off the audio thread. `None` for names the deck runs by itself.
    pub fn new(name: &str, rate: u32) -> Option<Self> {
        let glide = |value: f32| Smooth::new(value, GLIDE, rate);
        let sound = match name {
            "echo" => Sound::Echo { delay: Delay::new(6.0, rate), time: glide(0.25 * rate as f32), feedback: glide(0.0) },
            "pingpong" => Sound::PingPong { left: Delay::new(6.0, rate), right: Delay::new(6.0, rate), time: glide(0.25 * rate as f32), feedback: glide(0.0) },
            "reverb" => Sound::Reverb { convolver: Box::new(Convolver::new(impulse(rate))), tone: Biquad::new(), frequency: glide(350.0) },
            "flanger" => Sound::Flanger { delay: Delay::new(0.05, rate), phase: 0.0, speed: glide(0.25) },
            "phaser" => Sound::Phaser { stages: [Biquad::new(); 4], phase: 0.0, speed: glide(0.4), count: 0 },
            "vibrato" => Sound::Vibrato { delay: Delay::new(0.05, rate), phase: 0.0, speed: glide(5.0), depth: glide(0.002) },
            "crush" => Sound::Crush { levels: 16.0 },
            "slicer" => Sound::Slicer { phase: 0.0, frequency: glide(1.0), depth: 0.0 },
            "blast" => Sound::Blast { noise: Noise::new(11), band: Biquad::new(), frequency: glide(350.0), count: 0 },
            "kick" | "clap" => Sound::Beats { clap: name == "clap", hits: [None; MAX_HITS], noise: Noise::new(23), band: { let mut b = Biquad::new(); b.set(Kind::BandPass, rate, 1500.0, 1.0, 0.0); b }, half: false, beat: 0.5 },
            "blower" => Sound::Blower { noise: Noise::new(37), band: Biquad::new(), phase: 0.0, speed: glide(0.5), count: 0 },
            "sweep" => Sound::Sweep { filter: Biquad::new(), frequency: glide(350.0), kind: Kind::LowPass, count: 0 },
            _ => return None,
        };
        Some(Self { sound, rate, wet: glide(0.0), dry: glide(1.0) })
    }

    pub fn update(&mut self, p: f32, x: f32, beat: f32) {
        let rate = self.rate as f32;
        match &mut self.sound {
            Sound::Echo { time, feedback, .. } => {
                time.target = step(x, &BEAT_STEPS) * beat * rate;
                feedback.target = 0.2 + p * 0.55;
                self.wet.target = p;
            }
            Sound::PingPong { time, feedback, .. } => {
                time.target = step(x, &BEAT_STEPS) * beat * rate;
                feedback.target = 0.25 + p * 0.45;
                self.wet.target = p;
            }
            Sound::Reverb { frequency, .. } => { frequency.target = 600.0 * 25f32.powf(x); self.wet.target = p * 1.5; }
            Sound::Flanger { speed, .. } => { speed.target = 0.1 * 30f32.powf(x); self.wet.target = p; }
            Sound::Phaser { speed, .. } => { speed.target = 0.1 * 40f32.powf(x); self.wet.target = p; }
            Sound::Vibrato { speed, depth, .. } => {
                speed.target = 2.0 + x * 10.0;
                depth.target = 0.0005 + p * 0.004;
                let mix = (p * 2.0).min(1.0);
                self.wet.target = mix;
                self.dry.target = 1.0 - mix;
            }
            Sound::Crush { levels } => {
                *levels = 2f32.powf((2.0 + (1.0 - x) * 6.0).round());
                self.wet.target = p * 0.8;
                self.dry.target = 1.0 - p;
            }
            Sound::Slicer { frequency, depth, .. } => {
                frequency.target = 1.0 / (beat * step(1.0 - x, &[0.125, 0.25, 0.5, 1.0]));
                *depth = p / 2.0;
                self.dry.target = 1.0 - p / 2.0;
            }
            Sound::Blast { frequency, .. } => { frequency.target = 300.0 * 40f32.powf(x); self.wet.target = p * p * 0.35; }
            Sound::Beats { half, beat: length, .. } => { *half = x > 0.5; *length = beat; self.wet.target = p; }
            Sound::Blower { speed, .. } => { speed.target = 0.2 + x * 4.0; self.wet.target = p * 0.4; self.dry.target = 1.0 - p * 0.7; }
            Sound::Sweep { frequency, kind, .. } => {
                *kind = if x < 0.5 { Kind::LowPass } else { Kind::HighPass };
                frequency.target = if x < 0.5 { 150.0 * 130f32.powf(x * 2.0) } else { 60.0 * 100f32.powf((x - 0.5) * 2.0) };
                self.wet.target = p;
                self.dry.target = 1.0 - p;
            }
        }
    }

    /// Kick and clap: schedule a hit (and its off-beat, if X asks) `seconds` from now.
    pub fn hit(&mut self, seconds: f32) {
        let rate = self.rate as f32;
        if let Sound::Beats { hits, half, beat, .. } = &mut self.sound {
            let times = [Some(seconds), half.then_some(seconds + *beat / 2.0)];
            for at in times.into_iter().flatten() {
                if let Some(slot) = hits.iter_mut().find(|h| h.is_none()) {
                    *slot = Some(Hit { wait: (at * rate) as i64, age: 0 });
                }
            }
        }
    }

    /// Stopping: the wet path glides shut and the dry path returns.
    pub fn stop(&mut self) {
        self.wet.target = 0.0;
        self.dry.target = 1.0;
        if let Sound::Slicer { depth, .. } = &mut self.sound { *depth = 0.0; }
    }

    pub fn silent(&self) -> bool {
        self.wet.now.abs() < 1e-3 && (self.dry.now - 1.0).abs() < 1e-3
    }

    /// One frame: `tap` is the channel after its filters. Returns (wet output, dry gain).
    #[inline]
    pub fn process(&mut self, tap: [f32; 2]) -> ([f32; 2], f32) {
        let rate = self.rate as f32;
        let wet_gain = self.wet.next();
        let mut dry_gain = self.dry.next();
        let wet = match &mut self.sound {
            Sound::Echo { delay, time, feedback } => {
                let y = delay.read(time.next());
                let fb = feedback.next();
                delay.write([tap[0] + y[0] * fb, tap[1] + y[1] * fb]);
                y
            }
            Sound::PingPong { left, right, time, feedback } => {
                let t = time.next();
                let (a, b) = (left.read(t), right.read(t));
                let fb = feedback.next();
                left.write([tap[0] + b[0] * fb, tap[1] + b[1] * fb]);
                right.write(a);
                [a[0] + a[1], b[0] + b[1]] // hard-panned, as StereoPanner folds stereo at ±1
            }
            Sound::Reverb { convolver, tone, frequency } => {
                let was = frequency.now;
                let f = frequency.next();
                if (f - was).abs() > 0.5 || frequency.now == frequency.target { tone.set(Kind::LowPass, self.rate, f, 1.0, 0.0); }
                tone.process(convolver.process(tap))
            }
            Sound::Flanger { delay, phase, speed } => {
                *phase = (*phase + speed.next() / rate) % 1.0;
                let y = delay.read((0.004 + 0.003 * (*phase * TAU).sin()) * rate);
                delay.write([tap[0] + y[0] * 0.6, tap[1] + y[1] * 0.6]);
                y
            }
            Sound::Phaser { stages, phase, speed, count } => {
                *phase = (*phase + speed.next() / rate) % 1.0;
                if *count % 16 == 0 {
                    let swing = 500.0 * (*phase * TAU).sin();
                    for (stage, base) in stages.iter_mut().zip([400.0, 800.0, 1600.0, 3200.0]) {
                        stage.set(Kind::AllPass, self.rate, (base + swing).max(10.0), 2.0, 0.0);
                    }
                }
                *count = count.wrapping_add(1);
                stages.iter_mut().fold(tap, |signal, stage| stage.process(signal))
            }
            Sound::Vibrato { delay, phase, speed, depth } => {
                *phase = (*phase + speed.next() / rate) % 1.0;
                let y = delay.read((0.008 + depth.next() * (*phase * TAU).sin()) * rate);
                delay.write(tap);
                y
            }
            Sound::Crush { levels } => [(tap[0] * *levels).round() / *levels, (tap[1] * *levels).round() / *levels],
            Sound::Slicer { phase, frequency, depth } => {
                *phase = (*phase + frequency.next() / rate) % 1.0;
                dry_gain += if *phase < 0.5 { *depth } else { -*depth };
                [0.0; 2]
            }
            Sound::Blast { noise, band, frequency, count } => {
                let f = frequency.next();
                if *count % 32 == 0 { band.set(Kind::BandPass, self.rate, f, 1.5, 0.0); }
                *count = count.wrapping_add(1);
                let v = noise.next();
                band.process([v, v])
            }
            Sound::Beats { clap, hits, noise, band, .. } => {
                let mut sum = 0.0;
                let mut clap_in = 0.0;
                for slot in hits.iter_mut() {
                    let Some(hit) = slot else { continue };
                    if hit.wait > 0 { hit.wait -= 1; continue; }
                    let t = hit.age as f32 / rate;
                    hit.age += 1;
                    if *clap {
                        if t >= 0.2 { *slot = None; continue; }
                        clap_in += noise.next() * 0.001f32.powf((t / 0.16).min(10.0));
                    } else {
                        if t >= 0.25 { *slot = None; continue; }
                        // Exponential ramps integrate to this phase: 150 Hz falling to 45 Hz in 0.12 s.
                        let ratio = 45.0f32 / 150.0;
                        let span = 0.12;
                        let k = ratio.ln() / span;
                        let cycles = if t < span { 150.0 * ((k * t).exp() - 1.0) / k } else { 150.0 * (ratio - 1.0) / k + 45.0 * (t - span) };
                        sum += (cycles * TAU).sin() * 0.001f32.powf((t / 0.22).min(10.0));
                    }
                }
                let filtered = band.process([clap_in, clap_in])[0];
                [sum + filtered, sum + filtered]
            }
            Sound::Blower { noise, band, phase, speed, count } => {
                *phase = (*phase + speed.next() / rate) % 1.0;
                if *count % 32 == 0 { band.set(Kind::LowPass, self.rate, (900.0 + 600.0 * (*phase * TAU).sin()).max(30.0), 8.0, 0.0); }
                *count = count.wrapping_add(1);
                let v = noise.next();
                band.process([v, v])
            }
            Sound::Sweep { filter, frequency, kind, count } => {
                let f = frequency.next();
                if *count % 32 == 0 { filter.set(*kind, self.rate, f, 6.0, 0.0); }
                *count = count.wrapping_add(1);
                filter.process(tap)
            }
        };
        ([wet[0] * wet_gain, wet[1] * wet_gain], dry_gain)
    }
}
