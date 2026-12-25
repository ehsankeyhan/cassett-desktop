//! Building blocks that follow the Web Audio specification, so the desktop console sounds like the web one.

use super::graph::{Signal, BLOCK};
use rustfft::{num_complex::Complex32, Fft, FftPlanner};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind { LowShelf, HighShelf, Peaking, LowPass, HighPass, BandPass, Notch, AllPass }

impl Kind {
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "lowpass" => Self::LowPass, "highpass" => Self::HighPass, "bandpass" => Self::BandPass, "lowshelf" => Self::LowShelf,
            "highshelf" => Self::HighShelf, "peaking" => Self::Peaking, "notch" => Self::Notch, "allpass" => Self::AllPass, _ => return None,
        })
    }
}

/// What a filter does at one setting of its knobs.
#[derive(Clone, Copy, PartialEq)]
struct Response { b: [f64; 3], a: [f64; 2] }

const THROUGH: Response = Response { b: [1.0, 0.0, 0.0], a: [0.0, 0.0] };
const NOTHING: Response = Response { b: [0.0; 3], a: [0.0, 0.0] };

/// `BiquadFilterNode`, stereo, using the specification's coefficient formulas.
#[derive(Clone, Copy)]
pub struct Biquad {
    pub kind: Kind,
    set: [f32; 3],
    now: Response,
    x: [[f64; 2]; 2],
    y: [[f64; 2]; 2],
}

/// A moving knob is followed in steps this long: a third of a millisecond.
const STEP: usize = 16;

impl Biquad {
    pub fn new() -> Self { Self { kind: Kind::LowPass, set: [f32::NAN; 3], now: THROUGH, x: [[0.0; 2]; 2], y: [[0.0; 2]; 2] } }

    pub fn turn(&mut self, kind: Kind) { self.kind = kind; self.set = [f32::NAN; 3]; }

    fn response(kind: Kind, rate: u32, frequency: f32, q: f32, gain_db: f32) -> Response {
        let share = 2.0 * frequency as f64 / rate as f64;
        // At the ends of the range the formulas come out as a pole on top of a zero: said plainly.
        match kind {
            Kind::LowPass if share >= 1.0 => return THROUGH,
            Kind::LowPass if share <= 0.0 => return NOTHING,
            Kind::HighPass if share >= 1.0 => return NOTHING,
            Kind::HighPass if share <= 0.0 => return THROUGH,
            Kind::LowShelf | Kind::HighShelf | Kind::Peaking if gain_db == 0.0 => return THROUGH,
            _ => {}
        }
        let (sin, cos) = (std::f64::consts::PI * share.clamp(0.0, 1.0)).sin_cos();
        let (q, gain_db) = (q as f64, gain_db as f64);
        let big_a = 10f64.powf(gain_db / 40.0);
        let alpha_q = sin / (2.0 * q.max(1e-4));
        let alpha_db = sin / (2.0 * 10f64.powf(q / 20.0));
        let alpha_s = sin / 2.0 * 2f64.sqrt(); // shelves use slope 1
        let root = 2.0 * big_a.sqrt() * alpha_s;
        let (b0, b1, b2, a0, a1, a2) = match kind {
            Kind::LowPass => ((1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0, 1.0 + alpha_db, -2.0 * cos, 1.0 - alpha_db),
            Kind::HighPass => ((1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0, 1.0 + alpha_db, -2.0 * cos, 1.0 - alpha_db),
            Kind::BandPass => (alpha_q, 0.0, -alpha_q, 1.0 + alpha_q, -2.0 * cos, 1.0 - alpha_q),
            Kind::Notch => (1.0, -2.0 * cos, 1.0, 1.0 + alpha_q, -2.0 * cos, 1.0 - alpha_q),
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
        Response { b: [b0 / a0, b1 / a0, b2 / a0], a: [a1 / a0, a2 / a0] }
    }

    fn set(&mut self, rate: u32, frequency: f32, q: f32, gain_db: f32) {
        let next = [frequency, q, gain_db];
        if next == self.set { return; }
        self.set = next;
        self.now = Self::response(self.kind, rate, frequency, q, gain_db);
    }

    /// Nothing left ringing in it.
    pub fn still(&self) -> bool { self.y.iter().chain(&self.x).flatten().all(|v| v.abs() < 1e-7) }
    pub fn clear(&mut self) { self.x = [[0.0; 2]; 2]; self.y = [[0.0; 2]; 2]; }

    /// `at(i)`: frequency (detuned already), Q and gain at sample `i`. `steady`: they do not move.
    pub fn block(&mut self, rate: u32, steady: bool, at: impl Fn(usize) -> [f32; 3], input: &Signal, out: &mut Signal) {
        let channels = if input.mono { 1 } else { 2 };
        for start in (0..BLOCK).step_by(if steady { BLOCK } else { STEP }) {
            let [frequency, q, gain] = at(start);
            self.set(rate, frequency, q, gain);
            let end = if steady { BLOCK } else { start + STEP };
            let Response { b, a } = self.now;
            for c in 0..channels {
                if self.now == THROUGH {
                    // As it came, remembering the last of it for when the knob leaves this place.
                    out.s[c][start..end].copy_from_slice(&input.s[c][start..end]);
                    let last = [input.s[c][end - 1] as f64, input.s[c][end - 2] as f64];
                    self.x[c] = last;
                    self.y[c] = last;
                    continue;
                }
                let ([mut x1, mut x2], [mut y1, mut y2]) = (self.x[c], self.y[c]);
                for (o, i) in out.s[c][start..end].iter_mut().zip(&input.s[c][start..end]) {
                    let x = *i as f64;
                    let y = b[0] * x + b[1] * x1 + b[2] * x2 - a[0] * y1 - a[1] * y2;
                    (x2, x1, y2, y1) = (x1, x, y1, y);
                    *o = y as f32;
                }
                self.x[c] = [x1, x2];
                self.y[c] = if y1.is_finite() { [y1, y2] } else { [0.0; 2] };
            }
            if channels == 1 { self.x[1] = self.x[0]; self.y[1] = self.y[0]; }
        }
        if channels == 1 { let (left, right) = out.s.split_at_mut(1); right[0] = left[0]; }
        out.mono = input.mono;
    }
}

/// `DelayNode`, stereo, with linear interpolation.
pub struct Delay {
    buffer: Vec<[f32; 2]>,
    write: usize,
    /// How long nothing has gone in.
    pub quiet: usize,
}

impl Delay {
    pub fn new(seconds: f32, rate: u32) -> Self {
        let len = (seconds * rate as f32).ceil() as usize + BLOCK * 2;
        Self { buffer: vec![[0.0; 2]; len], write: 0, quiet: len }
    }
    pub fn empty(&self) -> bool { self.quiet >= self.buffer.len() }
    /// This block's input, or silence.
    pub fn take(&mut self, input: &Signal) {
        if input.silent { self.quiet += BLOCK; } else { self.quiet = 0; }
        let len = self.buffer.len();
        for i in 0..BLOCK {
            self.buffer[(self.write + i) % len] = if input.silent { [0.0; 2] } else { [input.s[0][i], input.s[1][i]] };
        }
    }
    /// What went in `at(i)` frames before sample `i` of the block that starts now.
    pub fn give(&self, at: impl Fn(usize) -> f32, out: &mut Signal) {
        let len = self.buffer.len();
        for i in 0..BLOCK {
            let frames = at(i).clamp(0.0, (len - BLOCK - 2) as f32);
            let whole = frames as usize;
            let t = frames - whole as f32;
            let here = (self.write + i + len - whole) % len;
            let (a, b) = (self.buffer[here], self.buffer[if here == 0 { len - 1 } else { here - 1 }]);
            out.s[0][i] = a[0] + (b[0] - a[0]) * t;
            out.s[1][i] = a[1] + (b[1] - a[1]) * t;
        }
    }
    pub fn turn(&mut self) { self.write = (self.write + BLOCK) % self.buffer.len(); }
}

const PARTITION: usize = 512;
const SIZE: usize = PARTITION * 2;
/// The upper half of a real signal's spectrum mirrors the lower.
const BINS: usize = PARTITION + 1;
const TURNS: usize = PARTITION / BLOCK;

/// A room, ready to be convolved with: made once for each impulse, shared by all that use it.
pub struct Impulse { parts: Vec<[Vec<Complex32>; 2]>, forward: Arc<dyn Fft<f32>>, inverse: Arc<dyn Fft<f32>> }

impl Impulse {
    pub fn new(channels: &[Vec<f32>], rate: u32) -> Self {
        let mut planner = FftPlanner::new();
        let (forward, inverse) = (planner.plan_fft_forward(SIZE), planner.plan_fft_inverse(SIZE));
        let frames = channels[0].len();
        // The specification's normalisation for a buffer with `normalize` on.
        let power = (channels.iter().flatten().map(|v| v * v).sum::<f32>() / (channels.len() * frames) as f32).sqrt().max(0.000125);
        let scale = 0.00125 / power * 44_100.0 / rate as f32;
        let mut scratch = vec![Complex32::default(); forward.get_inplace_scratch_len()];
        let mut spectrum = vec![Complex32::default(); SIZE];
        let parts = (0..frames).step_by(PARTITION).map(|start| [0, 1].map(|c| {
            let samples = &channels[c.min(channels.len() - 1)][start..(start + PARTITION).min(frames)];
            spectrum.fill(Complex32::default());
            for (slot, v) in spectrum.iter_mut().zip(samples) { slot.re = v * scale; }
            forward.process_with_scratch(&mut spectrum, &mut scratch);
            spectrum[..BINS].to_vec()
        })).collect();
        Self { parts, forward, inverse }
    }
}

/// `ConvolverNode` on a stereo impulse: uniform partitions, so long tails stay cheap. The old
/// partitions are worked through over the four blocks a new one takes to fill, so no block has to
/// do them all.
pub struct Convolver {
    impulse: Arc<Impulse>,
    history: Vec<[Vec<Complex32>; 2]>,
    newest: usize,
    input: [Vec<f32>; 2],
    overlap: [Vec<f32>; 2],
    output: [Vec<f32>; 2],
    turn: usize,
    /// Partitions of the next output already summed, from the second on.
    summed: usize,
    sum: [Vec<Complex32>; 2],
    work: Vec<Complex32>,
    scratch: Vec<Complex32>,
    quiet: usize,
}

impl Convolver {
    pub fn new(impulse: Arc<Impulse>) -> Self {
        let scratch = impulse.forward.get_inplace_scratch_len().max(impulse.inverse.get_inplace_scratch_len());
        let pair = |len| [vec![0.0; len], vec![0.0; len]];
        let spectra = || [vec![Complex32::default(); BINS], vec![Complex32::default(); BINS]];
        let quiet = impulse.parts.len() + 2;
        Self {
            history: impulse.parts.iter().map(|_| spectra()).collect(), newest: 0, input: pair(PARTITION), overlap: pair(PARTITION), output: pair(PARTITION),
            turn: 0, summed: 1, sum: spectra(), work: vec![Complex32::default(); SIZE], scratch: vec![Complex32::default(); scratch], impulse, quiet,
        }
    }

    pub fn empty(&self) -> bool { self.quiet > self.impulse.parts.len() + 1 }

    pub fn block(&mut self, input: &Signal, out: &mut Signal) {
        let at = self.turn * BLOCK;
        for c in 0..2 {
            out.s[c].copy_from_slice(&self.output[c][at..at + BLOCK]);
            if input.silent { self.input[c][at..at + BLOCK].fill(0.0); } else { self.input[c][at..at + BLOCK].copy_from_slice(&input.s[c]); }
        }
        if !input.silent { self.quiet = 0; }
        self.turn += 1;
        let parts = self.history.len();
        self.gather((1 + (parts - 1) * self.turn).div_ceil(TURNS).max(1).min(parts));
        if self.turn == TURNS {
            self.gather(parts);
            self.finish();
        }
    }

    /// The partitions up to `end` against what went in before: partition `p` meets the input `p`
    /// partitions old once the one now filling has taken its place.
    fn gather(&mut self, end: usize) {
        let parts = self.history.len();
        for p in self.summed..end {
            let past = &self.history[(self.newest + p - 1) % parts];
            for c in 0..2 {
                for ((s, a), b) in self.sum[c].iter_mut().zip(&past[c]).zip(&self.impulse.parts[p][c]) { *s += a * b; }
            }
        }
        self.summed = self.summed.max(end);
    }

    fn finish(&mut self) {
        let parts = self.history.len();
        self.newest = (self.newest + parts - 1) % parts;
        for c in 0..2 {
            for (slot, v) in self.work.iter_mut().zip(&self.input[c]) { *slot = Complex32::new(*v, 0.0); }
            self.work[PARTITION..].fill(Complex32::default());
            self.impulse.forward.process_with_scratch(&mut self.work, &mut self.scratch);
            self.history[self.newest][c].copy_from_slice(&self.work[..BINS]);
            for ((s, a), b) in self.sum[c].iter_mut().zip(&self.work).zip(&self.impulse.parts[0][c]) { *s += a * b; }
            self.work[..BINS].copy_from_slice(&self.sum[c]);
            for i in 1..PARTITION { self.work[SIZE - i] = self.sum[c][i].conj(); }
            self.impulse.inverse.process_with_scratch(&mut self.work, &mut self.scratch);
            for i in 0..PARTITION {
                self.output[c][i] = self.work[i].re / SIZE as f32 + self.overlap[c][i];
                self.overlap[c][i] = self.work[i + PARTITION].re / SIZE as f32;
            }
            self.sum[c].fill(Complex32::default());
        }
        self.summed = 1;
        self.turn = 0;
        self.quiet += 1;
    }
}

/// `DynamicsCompressorNode` as the console uses it: a hard knee near the top, so it only limits.
/// Without the browser's look-ahead, which would make the whole console 6 ms later.
pub struct Limiter { envelope: f32 }

impl Limiter {
    pub fn new() -> Self { Self { envelope: 0.0 } }
    pub fn still(&self) -> bool { self.envelope < 1e-3 }
    pub fn block(&mut self, rate: u32, [threshold, _knee, ratio, attack, release]: [f32; 5], signal: &mut Signal) {
        let coef = |seconds: f32| 1.0 - (-1.0 / (seconds.max(1e-5) * rate as f32)).exp();
        let (attack, release, slope) = (coef(attack), coef(release), 1.0 - 1.0 / ratio.max(1.0));
        let floor = 10f32.powf(threshold / 20.0);
        let (left, right) = signal.s.split_at_mut(1);
        for (l, r) in left[0].iter_mut().zip(right[0].iter_mut()) {
            let peak = l.abs().max(r.abs());
            // Under the threshold there is nothing to work out.
            let reduction = if peak > floor { (20.0 * peak.log10() - threshold) * slope } else { 0.0 };
            self.envelope += (reduction - self.envelope) * if reduction > self.envelope { attack } else { release };
            if self.envelope > 1e-4 {
                let gain = 10f32.powf(-self.envelope / 20.0);
                *l *= gain;
                *r *= gain;
            }
        }
    }
}

const TAPS: usize = 32;
const PHASES: usize = 256;

/// From one sample rate to another, or along with a clock that is a little off: a windowed sinc.
pub struct Resampler { table: Vec<[f32; TAPS]>, past: [[f32; 2]; TAPS], at: usize, phase: f64 }

impl Resampler {
    /// `step`: input frames for each output frame.
    pub fn new(step: f64) -> Self {
        let cutoff = (1.0 / step).min(1.0) * if step > 1.001 { 0.94 } else { 1.0 };
        let table = (0..=PHASES).map(|p| {
            let mut row: [f32; TAPS] = std::array::from_fn(|k| {
                let x = k as f64 - (TAPS / 2 - 1) as f64 - p as f64 / PHASES as f64;
                let y = std::f64::consts::PI * x * cutoff;
                let sinc = if x == 0.0 { 1.0 } else { y.sin() / y };
                let w = (x / (TAPS / 2) as f64).clamp(-1.0, 1.0) * std::f64::consts::PI;
                (sinc * (0.42 + 0.5 * w.cos() + 0.08 * (2.0 * w).cos())) as f32
            });
            let sum: f32 = row.iter().sum();
            row.iter_mut().for_each(|v| *v /= sum);
            row
        }).collect();
        Self { table, past: [[0.0; 2]; TAPS], at: 0, phase: 0.0 }
    }

    fn take(&mut self, frame: [f32; 2]) { self.past[self.at] = frame; self.at = (self.at + 1) % TAPS; }

    fn read(&self) -> [f32; 2] {
        let place = self.phase * PHASES as f64;
        let (row, t) = (place as usize, place.fract() as f32);
        let (a, b) = (&self.table[row], &self.table[row + 1]);
        let mut out = [0.0; 2];
        for k in 0..TAPS {
            let frame = self.past[(self.at + k) % TAPS];
            let w = a[k] + (b[k] - a[k]) * t;
            out[0] += frame[0] * w;
            out[1] += frame[1] * w;
        }
        out
    }

    /// One frame out, `step` on from the last, asking for as many as that takes. `None` when they ran out.
    pub fn pull(&mut self, step: f64, mut next: impl FnMut() -> Option<[f32; 2]>) -> Option<[f32; 2]> {
        self.phase += step;
        while self.phase >= 1.0 {
            self.phase -= 1.0;
            let frame = next()?;
            self.take(frame);
        }
        Some(self.read())
    }

    /// One frame in: `out` gets those that fall before the next.
    pub fn push(&mut self, step: f64, frame: [f32; 2], mut out: impl FnMut([f32; 2])) {
        self.take(frame);
        while self.phase < 1.0 {
            out(self.read());
            self.phase += step;
        }
        self.phase -= 1.0;
    }
}

/// A whole sound at another rate.
pub fn resample(channels: Vec<Vec<f32>>, from: u32, to: u32) -> Vec<Vec<f32>> {
    if from == to || channels.is_empty() { return channels; }
    let (step, frames) = (from as f64 / to as f64, channels[0].len());
    let wanted = (frames as f64 / step).round() as usize;
    let mut worker = Resampler::new(step);
    let (mut out, last) = (vec![Vec::with_capacity(wanted + TAPS); channels.len()], channels.len() - 1);
    // The filter's own delay is dropped, and its tail let out.
    let delay = (TAPS / 2) as f64;
    let mut skip = (delay / step) as usize;
    worker.phase = delay - skip as f64 * step;
    for i in 0..frames + TAPS {
        let at = |c: usize| channels[c].get(i).copied().unwrap_or(0.0);
        worker.push(step, [at(0), at(last)], |frame| {
            if skip > 0 { skip -= 1; return; }
            if out[0].len() < wanted { for (c, channel) in out.iter_mut().enumerate() { channel.push(frame[c]); } }
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn convolver_is_the_impulse_itself_a_partition_later() {
        let rate = 44_100;
        let mut impulse = vec![0f32; PARTITION * 9 + 77];
        for (i, v) in impulse.iter_mut().enumerate() { *v = ((i * 7919 % 1000) as f32 / 500.0 - 1.0) * (1.0 - i as f32 / 5000.0); }
        let power = (impulse.iter().map(|v| v * v).sum::<f32>() / impulse.len() as f32).sqrt();
        let mut room = Convolver::new(Arc::new(Impulse::new(&[impulse.clone()], rate)));
        let (mut heard, mut input, mut out) = (Vec::new(), Signal::default(), Signal::default());
        for block in 0..60 {
            input.silent = block != 0;
            input.s = [[0.0; BLOCK]; 2];
            if block == 0 { input.s[0][3] = 1.0; input.s[1][3] = 1.0; }
            room.block(&input, &mut out);
            heard.extend_from_slice(&out.s[0]);
        }
        for (i, v) in impulse.iter().enumerate() {
            let want = v * 0.00125 / power;
            assert!((heard[i + 3 + PARTITION] - want).abs() < 1e-6, "{i}: {} {want}", heard[i + 3 + PARTITION]);
        }
        assert!(room.empty());
    }

    #[test]
    fn a_sound_at_another_rate_is_the_same_sound() {
        let tone = |rate: u32, hz: f64, n: usize| (0..n).map(|i| (i as f64 * hz * std::f64::consts::TAU / rate as f64).sin() as f32).collect::<Vec<_>>();
        for (from, to) in [(44_100u32, 48_000u32), (48_000, 44_100)] {
            let out = resample(vec![tone(from, 5000.0, from as usize)], from, to);
            let want = tone(to, 5000.0, to as usize);
            assert_eq!(out[0].len(), to as usize);
            let worst = out[0][200..to as usize - 200].iter().zip(&want[200..]).fold(0f32, |m, (a, b)| m.max((a - b).abs()));
            assert!(worst < 0.003, "{from} to {to}: {worst}");
        }
    }

    #[test]
    fn filters_open_at_the_ends_of_their_range_change_nothing() {
        let mut input = Signal { silent: false, ..Default::default() };
        for i in 0..BLOCK { input.s[0][i] = (i as f32 * 0.3).sin(); input.s[1][i] = (i as f32 * 0.7).cos(); }
        for (kind, set) in [(Kind::LowPass, [24_000.0, -3.0, 0.0]), (Kind::HighPass, [0.0, -3.0, 0.0]), (Kind::LowShelf, [220.0, 1.0, 0.0])] {
            let (mut filter, mut out) = (Biquad::new(), Signal::default());
            filter.turn(kind);
            filter.block(48_000, true, |_| set, &input, &mut out);
            assert!(out.s == input.s, "{kind:?}");
        }
    }
}
