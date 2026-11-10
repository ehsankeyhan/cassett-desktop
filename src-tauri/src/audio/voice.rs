//! One deck's playback, the same behaviour as `scripts/dj-deck-worklet.src.js`: motor run-down and
//! run-up, the platter under the hand, loops, reverse; Rubber Band for key lock and the Pitcher.

use super::decode::Pcm;
use super::stretch::Stretcher;
use std::sync::Arc;

const STILL: f64 = 0.004;
const ALPHA: f64 = 1.0 / 8.0;
const BETA: f64 = ALPHA / 32.0;
const MAX_SCRATCH: f64 = 8.0;
pub const BLOCK: usize = 128;
/// vocals, drums, bass, other.
pub const STEMS: usize = 4;

/// What a deck reads from: the song as it is, or its four stems mixed at their own volumes.
/// Zero crossings each side of the read point at full bandwidth.
const SINC_HALF: usize = 8;
const SINC_RES: usize = 512;

/// A Blackman-windowed sinc, tabulated once, from 0 to SINC_HALF zero crossings.
fn sinc_table() -> &'static [f32] {
    static TABLE: std::sync::OnceLock<Vec<f32>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| (0..=SINC_HALF * SINC_RES + 1).map(|i| {
        let x = i as f64 / SINC_RES as f64;
        let sinc = if x == 0.0 { 1.0 } else { (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) };
        let w = x / SINC_HALF as f64; // 0..1 from the centre out
        let window = 0.42 + 0.5 * (std::f64::consts::PI * w).cos() + 0.08 * (2.0 * std::f64::consts::PI * w).cos();
        (sinc * window.max(0.0)) as f32
    }).collect())
}

/// Stereo at fractional frame `pos`, Catmull-Rom between its four neighbours.
#[inline]
fn cubic(samples: &Source, pos: f64) -> [f32; 2] {
    let at = pos as usize;
    let t = (pos - at as f64) as f32;
    [0, 1].map(|c| {
        let (a, b, d, e) = (samples.at(at.saturating_sub(1), c), samples.at(at, c), samples.at(at + 1, c), samples.at(at + 2, c));
        b + 0.5 * t * (d - a + t * (2.0 * a - 5.0 * b + 4.0 * d - e + t * (3.0 * (b - d) + e - a)))
    })
}

/// Stereo at fractional frame `pos`, low-passed to 1/`step` of the source's Nyquist (`step` ≥ 1).
#[inline]
fn band_limited(samples: &Source, pos: f64, step: f64) -> [f32; 2] {
    let table = sinc_table();
    let step = step.min(8.0);
    let reach = (SINC_HALF as f64 * step).ceil() as isize;
    let centre = pos.floor() as isize;
    let scale = SINC_RES as f64 / step;
    let (mut left, mut right, mut total) = (0f32, 0f32, 0f32);
    for k in (centre - reach + 1)..=(centre + reach) {
        if k < 0 { continue; }
        let x = ((k as f64 - pos).abs() * scale) as f32;
        let i = x as usize;
        if i + 1 >= table.len() { continue; }
        let f = x - i as f32;
        let w = table[i] + (table[i + 1] - table[i]) * f;
        left += samples.at(k as usize, 0) * w;
        right += samples.at(k as usize, 1) * w;
        total += w;
    }
    if total.abs() < 1e-6 { return [0.0, 0.0]; }
    [left / total, right / total]
}

struct Source<'a> {
    full: &'a [i16],
    full_scale: f32,
    stems: Option<&'a [Arc<Pcm>; STEMS]>,
    gains: [f32; STEMS],
}

impl Source<'_> {
    #[inline]
    fn at(&self, frame: usize, channel: usize) -> f32 {
        let index = frame * 2 + channel;
        match self.stems {
            // All four parts at full level are the song itself: one read instead of four.
            Some(stems) if !self.gains.iter().all(|g| (g - 1.0).abs() < 1e-4) =>
                stems.iter().zip(self.gains).map(|(stem, gain)| stem.samples.get(index).map_or(0.0, |v| *v as f32 * stem.scale) * gain).sum(),
            _ => self.full.get(index).map_or(0.0, |v| *v as f32 * self.full_scale),
        }
    }
}

pub struct Voice {
    pub track: Option<Arc<Pcm>>,
    device_rate: u32,
    pub playing: bool,
    pub pos: f64,
    pub rate: f64,
    pub key_lock: bool,
    pub seq: u64,
    pub ended_seq: u64,
    loop_frames: Option<(f64, f64)>,
    reverse: bool,
    pitch: f64,
    level: f32,
    fade: f32,
    stop_share: f64,
    release_playing: f64,
    release_stopped: f64,
    coasting: bool,
    recent: [f64; 64],
    recent_len: usize,
    recent_at: usize,
    peak_blocks: usize,
    scrub: Option<f64>,
    speed: f64,
    drift: f64,
    stems: Option<[Arc<Pcm>; STEMS]>,
    stem_gains: [f32; STEMS],
    stem_now: [f32; STEMS],
    stretch: Stretcher,
    stretching: bool,
    settle: u32,
    read: f64,
}

fn coast(share: f64, rate: u32) -> f64 {
    1.0 - (1.0 - share).powf(60.0 / rate as f64)
}

impl Voice {
    pub fn new(device_rate: u32) -> Self {
        Self {
            track: None, device_rate, playing: false, pos: 0.0, rate: 1.0, key_lock: true, seq: 0, ended_seq: 0,
            loop_frames: None, reverse: false, pitch: 0.0, level: 0.0, fade: 1.0 / (device_rate as f32 * 0.004),
            stop_share: coast(1.0 / 15.0, device_rate), release_playing: coast(0.4, device_rate), release_stopped: coast(0.1, device_rate),
            coasting: false, recent: [0.0; 64], recent_len: 0, recent_at: 0,
            peak_blocks: ((0.05 * device_rate as f64 / BLOCK as f64).round() as usize).clamp(1, 64),
            scrub: None, speed: 0.0, drift: 0.0,
            stems: None, stem_gains: [1.0; STEMS], stem_now: [1.0; STEMS],
            stretch: Stretcher::new(device_rate, BLOCK), stretching: false, settle: 0, read: 0.0,
        }
    }

    /// Not realtime: call with the stream stopped. Keeps the track and position.
    pub fn set_device_rate(&mut self, rate: u32) {
        let (track, pos, playing, seq, ended) = (self.track.take(), self.pos, self.playing, self.seq, self.ended_seq);
        let (stems, gains) = (self.stems.take(), self.stem_gains);
        let (play_rate, key_lock, stop) = (self.rate, self.key_lock, self.stop_share);
        *self = Self::new(rate);
        self.track = track; self.pos = pos; self.playing = playing; self.seq = seq; self.ended_seq = ended;
        self.rate = play_rate; self.key_lock = key_lock; self.stop_share = stop;
        self.stems = stems; self.stem_gains = gains; self.stem_now = gains;
        if playing { self.speed = self.target(); }
    }

    pub fn key_lock_latency_frames(&self) -> usize { self.stretch.latency_frames() }

    fn source_rate(&self) -> f64 { self.track.as_ref().map_or(self.device_rate as f64, |t| t.rate as f64) }
    fn ratio(&self) -> f64 { self.source_rate() / self.device_rate as f64 }
    fn frames(&self) -> f64 { self.track.as_ref().map_or(0.0, |t| (t.samples.len() / 2) as f64) }
    fn target(&self) -> f64 { if !self.playing { 0.0 } else if self.reverse { -self.rate } else { self.rate } }

    pub fn position_seconds(&self) -> f64 { self.pos / self.source_rate() }
    /// Song seconds per second of sound, as it is moving now.
    pub fn speed(&self) -> f64 { self.speed }

    /// Where the listener is, `lead` seconds of rendered audio behind where the deck has got to.
    pub fn heard_seconds(&self, lead: f64) -> f64 { (self.position_seconds() - self.speed * lead).max(0.0) }

    /// Returns the previous track and stems, which must not be freed on the audio thread.
    pub fn attach(&mut self, track: Arc<Pcm>, seq: u64) -> (Option<Arc<Pcm>>, Option<[Arc<Pcm>; STEMS]>) {
        let old = self.track.replace(track);
        self.jump(0.0, seq);
        (old, self.stems.take())
    }

    /// Switches to the song's stems without a jump. `mix` is the song at the stems' rate.
    pub fn attach_stems(&mut self, mix: Arc<Pcm>, stems: [Arc<Pcm>; STEMS]) -> (Option<Arc<Pcm>>, Option<[Arc<Pcm>; STEMS]>) {
        self.move_to_rate(mix.rate);
        (self.track.replace(mix), self.stems.replace(stems))
    }

    /// Back to the song as it was loaded, without a jump: the stems go.
    pub fn detach_stems(&mut self, original: Arc<Pcm>) -> (Option<Arc<Pcm>>, Option<[Arc<Pcm>; STEMS]>) {
        self.move_to_rate(original.rate);
        (self.track.replace(original), self.stems.take())
    }

    /// Keeps the place in the song when what is read changes its sample rate.
    fn move_to_rate(&mut self, rate: u32) {
        let scale = rate as f64 / self.source_rate();
        self.pos *= scale;
        self.read *= scale;
        if let Some((start, end)) = self.loop_frames { self.loop_frames = Some((start * scale, end * scale)); }
        if self.stretching { self.restart_stretch(); }
    }

    pub fn set_stem_gains(&mut self, gains: [f32; STEMS]) { self.stem_gains = gains; }

    pub fn unload(&mut self) -> (Option<Arc<Pcm>>, Option<[Arc<Pcm>; STEMS]>) {
        self.playing = false;
        self.scrub = None;
        (self.track.take(), self.stems.take())
    }

    pub fn play(&mut self, seq: u64) {
        self.playing = true;
        self.seq = seq;
        if self.speed.abs() < 0.01 { self.speed = self.target(); }
    }

    pub fn pause(&mut self, seq: u64) {
        self.playing = false;
        self.seq = seq;
    }

    pub fn seek(&mut self, seconds: f64, seq: u64) {
        self.jump(seconds * self.source_rate(), seq);
    }

    /// From where the deck is, by this many seconds of song: a beat jump keeps the phase exactly,
    /// which a place worked out away from the audio thread cannot.
    pub fn seek_by(&mut self, seconds: f64, seq: u64) {
        self.jump(self.pos + seconds * self.source_rate(), seq);
    }

    fn jump(&mut self, frame: f64, seq: u64) {
        self.pos = frame.min(self.frames() - 1.0).max(0.0);
        self.seq = seq;
        self.level = 0.0;
        if !self.playing { self.speed = 0.0; }
        if self.stretching { self.restart_stretch(); }
    }

    fn restart_stretch(&mut self) {
        self.stretch.restart();
        self.read = self.pos;
    }

    /// Zero means an instant stop; otherwise the speed has all but died after `seconds`.
    pub fn set_stop_time(&mut self, seconds: f64) {
        self.stop_share = if seconds > 0.0 { 1.0 - (-4.8 / (self.device_rate as f64 * seconds)).exp() } else { 1.0 };
    }

    pub fn set_rate(&mut self, rate: f64, key_lock: bool) { self.rate = rate; self.key_lock = key_lock; }
    pub fn set_reverse(&mut self, on: bool) { self.reverse = on; self.level = 0.0; }
    pub fn set_pitch(&mut self, semitones: f64) { self.pitch = semitones; }

    pub fn set_loop(&mut self, seconds: Option<(f64, f64)>) {
        let rate = self.source_rate();
        self.loop_frames = seconds.map(|(start, end)| (start * rate, end * rate));
    }

    pub fn scrub_start(&mut self, seconds: f64) {
        let frame = seconds * self.source_rate();
        // A hand landing on the moving record slows it from where it is; a far click goes there.
        if (frame - self.pos).abs() > self.source_rate() * 0.25 {
            self.pos = frame;
            self.speed = 0.0;
            self.level = 0.0;
        }
        self.scrub = Some(frame);
        self.drift = self.speed;
        self.stretching = false;
        self.coasting = false;
    }

    pub fn scrub_move(&mut self, seconds: f64) {
        if self.scrub.is_some() { self.scrub = Some(seconds * self.source_rate()); }
    }

    pub fn scrub_end(&mut self, seq: u64) {
        self.scrub = None;
        self.seq = seq;
        self.coasting = true;
        // The record leaves the hand at the fastest it was moving a moment ago.
        for &speed in &self.recent[..self.recent_len] {
            if speed.abs() > self.speed.abs() && speed.signum() == self.speed.signum() { self.speed = speed; }
        }
        self.recent_len = 0;
    }

    fn wrap(&mut self) {
        if let Some((start, end)) = self.loop_frames {
            if self.pos >= end {
                self.pos = start + (self.pos - end) % (end - start).max(1.0);
            }
        }
    }

    /// The record under the needle, read band-limited: a windowed sinc whose cutoff falls as the
    /// record speeds up, so a fast scratch loses its top end as a real one does instead of folding
    /// it back as harsh, metallic noise. Only the last crawl to a standstill fades out.
    #[inline]
    fn sample(&mut self, samples: &Source, out: &mut [f32]) {
        let at = self.pos as usize;
        if at < 1 || (at + 2) * 2 + 1 >= samples.full.len() && samples.stems.is_none() {
            out[0] = 0.0;
            out[1] = 0.0;
            return;
        }
        let moving = self.speed.abs() as f32;
        let level = self.level * (moving / 0.012).min(1.0).sqrt();
        let step = self.speed.abs() * self.ratio();
        // Reading slower than the file's own rate (normal play of a 44.1 kHz song at 48 kHz, a
        // slow drag) cannot fold anything back: four-point interpolation is enough there, and
        // costs a quarter of the filter. The filter is for reading faster (scratching, fast cue).
        let value = if step <= 1.02 { cubic(samples, self.pos) } else { band_limited(samples, self.pos, step) };
        out[0] = value[0] * level;
        out[1] = value[1] * level;
    }

    fn render_scrub(&mut self, samples: &Source, out: &mut [f32], target: f64) {
        let frames = out.len() / 2;
        let ratio = self.ratio();
        let n = frames as f64;
        // In output frames: `speed` is a playback speed, 1 being natural whatever the file's rate.
        let error = (target - (self.pos + self.speed * n * ratio)) / ratio;
        self.drift = (self.drift + BETA * error / n).clamp(-MAX_SCRATCH, MAX_SCRATCH);
        let next = (self.drift + ALPHA * error / n).clamp(-MAX_SCRATCH, MAX_SCRATCH);
        self.recent[self.recent_at] = next;
        self.recent_at = (self.recent_at + 1) % self.peak_blocks;
        self.recent_len = (self.recent_len + 1).min(self.peak_blocks);
        let step = (next - self.speed) / n;
        let end = self.frames() - 3.0;
        for frame in out.chunks_exact_mut(2) {
            self.speed += step;
            self.pos = (self.pos + self.speed * ratio).clamp(1.0, end.max(1.0));
            self.level = (self.level + self.fade).min(1.0);
            self.sample(samples, frame);
        }
    }

    fn render_direct(&mut self, samples: &Source, out: &mut [f32]) {
        let goal = self.target();
        let share = if self.coasting {
            if self.playing { self.release_playing } else { self.release_stopped }
        } else if goal == 0.0 { self.stop_share } else { 1.0 };
        let ratio = self.ratio();
        for frame in out.chunks_exact_mut(2) {
            self.speed += (goal - self.speed) * share;
            if (goal - self.speed).abs() < STILL {
                self.speed = goal;
                self.coasting = false;
            }
            self.level = (self.level + self.fade).min(1.0);
            self.sample(samples, frame);
            self.pos = (self.pos + self.speed * ratio).max(1.0);
            self.wrap();
        }
    }

    fn render_stretch(&mut self, samples: &Source, out: &mut [f32]) {
        let ratio = self.ratio();
        self.stretch.set_ratios(ratio, self.rate, self.pitch);
        let (mut read, looping) = (self.read, self.loop_frames);
        self.stretch.render(|| {
            if let Some((start, end)) = looping {
                if read >= end { read = start; }
            }
            let at = read as usize;
            read = read.floor() + 1.0;
            [samples.at(at, 0), samples.at(at, 1)]
        }, out);
        self.read = read;
        for frame in out.chunks_exact_mut(2) {
            self.level = (self.level + self.fade).min(1.0);
            frame[0] *= self.level;
            frame[1] *= self.level;
        }
        self.pos += (out.len() / 2) as f64 * self.rate * ratio;
        self.wrap();
        // Our clock and the stretcher's reader can part after a long run of tempo changes.
        if self.loop_frames.is_none() && (self.read - self.pos).abs() > self.source_rate() {
            self.restart_stretch();
            self.level = 0.0;
        }
    }

    /// At native speed the signal stays untouched; stretch only when the speed asks for it.
    fn choose_mode(&mut self) {
        let want = !self.reverse && (self.pitch != 0.0 || (self.key_lock && (self.rate - 1.0).abs() > 0.0005));
        if want && !self.stretching {
            self.stretching = true;
            self.level = 0.0;
            self.settle = 0;
            self.restart_stretch();
        } else if !want && self.stretching {
            // A beat-lock correction hovers around 1, so leaving waits half a second.
            self.settle += 1;
            if self.settle as f64 > self.device_rate as f64 * 0.5 / BLOCK as f64 || !self.key_lock || self.reverse {
                self.stretching = false;
                self.level = 0.0;
            }
        } else {
            self.settle = 0;
        }
    }

    /// Fills a stereo block of up to `BLOCK` frames.
    pub fn render(&mut self, out: &mut [f32]) {
        out.fill(0.0);
        let Some(track) = self.track.clone() else { return };
        let stems = self.stems.clone();
        // A block's worth of smoothing: switching a stem off fades rather than clicks.
        for (now, target) in self.stem_now.iter_mut().zip(self.stem_gains) { *now += (target - *now) * 0.35; }
        let samples = &Source { full: &track.samples[..], full_scale: track.scale, stems: stems.as_ref(), gains: self.stem_now };
        if let Some(target) = self.scrub {
            self.render_scrub(samples, out, target);
        } else if self.playing || self.speed != 0.0 {
            let settled = (self.speed - self.target()).abs() < 0.02;
            if self.playing && settled {
                self.choose_mode();
            } else if self.stretching {
                self.stretching = false;
                self.level = 0.0;
            }
            if self.stretching {
                self.speed = self.target();
                self.render_stretch(samples, out);
            } else {
                self.render_direct(samples, out);
            }
            if self.pos >= self.frames() - 3.0 && self.playing {
                self.playing = false;
                self.speed = 0.0;
                self.ended_seq = self.seq;
            }
        }
        // The clones must not be the last owners: a command swapping tracks retires the voice's own.
        drop(stems);
        drop(track);
    }
}


#[cfg(test)]
mod scratch_sound {
    use super::*;

    fn rms_at(freq: f64, speed: f64) -> f64 {
        let rate = 44_100.0;
        let full: Vec<i16> = (0..120_000).flat_map(|i| { let v = ((2.0 * std::f64::consts::PI * freq * i as f64 / rate).sin() * 32767.0) as i16; [v, v] }).collect();
        let source = Source { full: &full, full_scale: Pcm::SCALE, stems: None, gains: [1.0; STEMS] };
        let step = speed * rate / 48_000.0;
        let (mut pos, mut sum, mut n) = (200.0, 0.0, 0.0);
        while pos < 50_000.0 { let v = band_limited(&source, pos, step.max(1.0))[0] as f64; sum += v * v; n += 1.0; pos += step; }
        (sum / n).sqrt()
    }

    /// Above the new Nyquist it is gone; well below it, it is all there.
    #[test]
    fn fast_scratch_does_not_fold_highs_back() {
        assert!(rms_at(15_000.0, 2.0) < 0.03, "{}", rms_at(15_000.0, 2.0));
        assert!(rms_at(15_000.0, 6.0) < 0.03, "{}", rms_at(15_000.0, 6.0));
        assert!((rms_at(1_000.0, 2.0) - 0.707).abs() < 0.02);
        assert!((rms_at(1_000.0, 0.3) - 0.707).abs() < 0.02);
    }
}
