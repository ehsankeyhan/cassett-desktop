//! Building blocks that follow the Web Audio specification, so the desktop console sounds like the web one.

use rustfft::{num_complex::Complex32, Fft, FftPlanner};
use std::f32::consts::PI;
use std::sync::Arc;

/// `AudioParam.setTargetAtTime`: moves towards the target with a time constant.
#[derive(Clone, Copy)]
pub struct Smooth {
    pub now: f32,
    pub target: f32,
    coef: f32,
}

impl Smooth {
    pub fn new(value: f32, tau: f32, rate: u32) -> Self {
        Self { now: value, target: value, coef: 1.0 - (-1.0 / (tau * rate as f32)).exp() }
    }
    #[inline]
    pub fn next(&mut self) -> f32 {
        self.now += (self.target - self.now) * self.coef;
        self.now
    }
    /// Advance a whole block at once, for parameters read per block.
    pub fn advance(&mut self, frames: usize) -> f32 {
        self.now += (self.target - self.now) * (1.0 - (1.0 - self.coef).powi(frames as i32));
        self.now
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind { LowShelf, HighShelf, Peaking, LowPass, HighPass, BandPass, AllPass }

/// `BiquadFilterNode`, stereo, using the specification's coefficient formulas.
#[derive(Clone, Copy)]
pub struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    x: [[f32; 2]; 2],
    y: [[f32; 2]; 2],
}

impl Biquad {
    pub fn new() -> Self {
        Self { b: [1.0, 0.0, 0.0], a: [0.0, 0.0], x: [[0.0; 2]; 2], y: [[0.0; 2]; 2] }
    }

    pub fn set(&mut self, kind: Kind, rate: u32, frequency: f32, q: f32, gain_db: f32) {
        let w = 2.0 * PI * (frequency / rate as f32).clamp(0.0, 0.5);
        let (sin, cos) = w.sin_cos();
        let big_a = 10f32.powf(gain_db / 40.0);
        let alpha_q = sin / (2.0 * q.max(1e-4));
        let alpha_db = sin / (2.0 * 10f32.powf(q / 20.0));
        let alpha_s = sin / 2.0 * 2f32.sqrt(); // shelves use slope 1
        let root = 2.0 * big_a.sqrt() * alpha_s;
        let (b0, b1, b2, a0, a1, a2) = match kind {
            Kind::LowPass => ((1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0, 1.0 + alpha_db, -2.0 * cos, 1.0 - alpha_db),
            Kind::HighPass => ((1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0, 1.0 + alpha_db, -2.0 * cos, 1.0 - alpha_db),
            Kind::BandPass => (alpha_q, 0.0, -alpha_q, 1.0 + alpha_q, -2.0 * cos, 1.0 - alpha_q),
            Kind::AllPass => (1.0 - alpha_q, -2.0 * cos, 1.0 + alpha_q, 1.0 + alpha_q, -2.0 * cos, 1.0 - alpha_q),
            Kind::Peaking => (1.0 + alpha_q * big_a, -2.0 * cos, 1.0 - alpha_q * big_a, 1.0 + alpha_q / big_a, -2.0 * cos, 1.0 - alpha_q / big_a),
            Kind::LowShelf => (
                big_a * (big_a + 1.0 - (big_a - 1.0) * cos + root),
                2.0 * big_a * (big_a - 1.0 - (big_a + 1.0) * cos),
                big_a * (big_a + 1.0 - (big_a - 1.0) * cos - root),
                big_a + 1.0 + (big_a - 1.0) * cos + root,
                -2.0 * (big_a - 1.0 + (big_a + 1.0) * cos),
                big_a + 1.0 + (big_a - 1.0) * cos - root,
            ),
            Kind::HighShelf => (
                big_a * (big_a + 1.0 + (big_a - 1.0) * cos + root),
                -2.0 * big_a * (big_a - 1.0 + (big_a + 1.0) * cos),
                big_a * (big_a + 1.0 + (big_a - 1.0) * cos - root),
                big_a + 1.0 - (big_a - 1.0) * cos + root,
                2.0 * (big_a - 1.0 - (big_a + 1.0) * cos),
                big_a + 1.0 - (big_a - 1.0) * cos - root,
            ),
        };
        self.b = [b0 / a0, b1 / a0, b2 / a0];
        self.a = [a1 / a0, a2 / a0];
    }

    #[inline]
    pub fn process(&mut self, input: [f32; 2]) -> [f32; 2] {
        let mut out = [0.0; 2];
        for c in 0..2 {
            let y = self.b[0] * input[c] + self.b[1] * self.x[c][0] + self.b[2] * self.x[c][1]
                - self.a[0] * self.y[c][0] - self.a[1] * self.y[c][1];
            let y = if y.abs() < 1e-20 { 0.0 } else { y };
            self.x[c] = [input[c], self.x[c][0]];
            self.y[c] = [y, self.y[c][0]];
            out[c] = y;
        }
        out
    }
}

/// `DelayNode`, stereo, with linear interpolation.
pub struct Delay {
    buffer: Vec<[f32; 2]>,
    write: usize,
}

impl Delay {
    pub fn new(seconds: f32, rate: u32) -> Self {
        Self { buffer: vec![[0.0; 2]; (seconds * rate as f32) as usize + 2], write: 0 }
    }
    #[inline]
    pub fn read(&self, frames: f32) -> [f32; 2] {
        let len = self.buffer.len();
        let frames = frames.clamp(1.0, len as f32 - 2.0);
        let whole = frames as usize;
        let t = frames - whole as f32;
        let a = self.buffer[(self.write + len - whole) % len];
        let b = self.buffer[(self.write + len - whole - 1) % len];
        [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
    }
    #[inline]
    pub fn write(&mut self, value: [f32; 2]) {
        self.buffer[self.write] = value;
        self.write = (self.write + 1) % self.buffer.len();
    }
}

/// Small, fast noise; only ever heard as noise.
pub struct Noise(u32);
impl Noise {
    pub fn new(seed: u32) -> Self { Self(seed | 1) }
    #[inline]
    pub fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

const PARTITION: usize = 512;

/// `ConvolverNode` on a stereo impulse: uniform partitions, so long tails stay cheap.
pub struct Convolver {
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
    impulse: Vec<[Vec<Complex32>; 2]>,
    history: Vec<[Vec<Complex32>; 2]>,
    newest: usize,
    input: [Vec<f32>; 2],
    overlap: [Vec<f32>; 2],
    output: [Vec<f32>; 2],
    fill: usize,
    work: Vec<Complex32>,
    scratch: Vec<Complex32>,
    sum: Vec<Complex32>,
}

impl Convolver {
    pub fn new(impulse: [Vec<f32>; 2]) -> Self {
        let size = PARTITION * 2;
        let mut planner = FftPlanner::new();
        let (forward, inverse) = (planner.plan_fft_forward(size), planner.plan_fft_inverse(size));
        let frames = impulse[0].len();
        // The specification's normalisation for a buffer with `normalize` on.
        let power = (impulse.iter().flatten().map(|v| v * v).sum::<f32>() / (2 * frames) as f32).sqrt().max(0.000125);
        let scale = 0.00125 / power;
        let scratch_len = forward.get_inplace_scratch_len().max(inverse.get_inplace_scratch_len());
        let mut scratch = vec![Complex32::default(); scratch_len];
        let mut parts = Vec::new();
        for start in (0..frames).step_by(PARTITION) {
            let part = [0, 1].map(|c| {
                let mut spectrum = vec![Complex32::default(); size];
                for (i, v) in impulse[c][start..(start + PARTITION).min(frames)].iter().enumerate() {
                    spectrum[i].re = v * scale;
                }
                forward.process_with_scratch(&mut spectrum, &mut scratch);
                spectrum
            });
            parts.push(part);
        }
        let empty = || [vec![Complex32::default(); size], vec![Complex32::default(); size]];
        Self {
            forward, inverse,
            history: (0..parts.len()).map(|_| empty()).collect(),
            impulse: parts,
            newest: 0,
            input: [vec![0.0; size], vec![0.0; size]],
            overlap: [vec![0.0; PARTITION], vec![0.0; PARTITION]],
            output: [vec![0.0; PARTITION], vec![0.0; PARTITION]],
            fill: 0,
            work: vec![Complex32::default(); size],
            scratch,
            sum: vec![Complex32::default(); size],
        }
    }

    #[inline]
    pub fn process(&mut self, input: [f32; 2]) -> [f32; 2] {
        let out = [self.output[0][self.fill], self.output[1][self.fill]];
        self.input[0][self.fill] = input[0];
        self.input[1][self.fill] = input[1];
        self.fill += 1;
        if self.fill == PARTITION {
            self.fill = 0;
            self.block();
        }
        out
    }

    fn block(&mut self) {
        let parts = self.impulse.len();
        self.newest = (self.newest + parts - 1) % parts;
        let size = PARTITION * 2;
        for c in 0..2 {
            for i in 0..size {
                self.work[i] = Complex32::new(if i < PARTITION { self.input[c][i] } else { 0.0 }, 0.0);
            }
            self.forward.process_with_scratch(&mut self.work, &mut self.scratch);
            self.history[self.newest][c].copy_from_slice(&self.work);
            self.sum.fill(Complex32::default());
            for p in 0..parts {
                let past = &self.history[(self.newest + p) % parts][c];
                for ((s, a), b) in self.sum.iter_mut().zip(past).zip(&self.impulse[p][c]) {
                    *s += a * b;
                }
            }
            self.inverse.process_with_scratch(&mut self.sum, &mut self.scratch);
            let norm = 1.0 / size as f32;
            for i in 0..PARTITION {
                self.output[c][i] = self.sum[i].re * norm + self.overlap[c][i];
                self.overlap[c][i] = self.sum[i + PARTITION].re * norm;
            }
        }
    }
}

/// `DynamicsCompressorNode` as the console sets it: a hard knee near the top, so it only limits.
pub struct Limiter {
    threshold: f32,
    ratio: f32,
    attack: f32,
    release: f32,
    envelope: f32,
}

impl Limiter {
    pub fn new(rate: u32) -> Self {
        let coef = |seconds: f32| 1.0 - (-1.0 / (seconds * rate as f32)).exp();
        Self { threshold: -1.5, ratio: 20.0, attack: coef(0.002), release: coef(0.12), envelope: 0.0 }
    }
    #[inline]
    pub fn process(&mut self, input: [f32; 2]) -> [f32; 2] {
        let peak = input[0].abs().max(input[1].abs()).max(1e-6);
        let over = (20.0 * peak.log10() - self.threshold).max(0.0);
        let reduction = over * (1.0 - 1.0 / self.ratio);
        let coef = if reduction > self.envelope { self.attack } else { self.release };
        self.envelope += (reduction - self.envelope) * coef;
        let gain = 10f32.powf(-self.envelope / 20.0);
        [input[0] * gain, input[1] * gain]
    }
}
