//! One deck's playback, the same behaviour as the web's `scripts/dj-deck-worklet.src.js`: motor
//! run-down and run-up, the platter under the hand, loops, a jump kept ready for its place in the
//! song, reverse; Rubber Band for key lock and the Pitcher.

use super::decode::{Pcm, Stems};
use super::graph::BLOCK;
use super::stretch::Stretcher;
use std::sync::Arc;

const STILL: f64 = 0.004;
const ALPHA: f64 = 1.0 / 8.0;
const BETA: f64 = ALPHA / 32.0;
const MAX_SCRATCH: f64 = 8.0;
/// vocals, drums, bass, other.
pub const STEMS: usize = 4;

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

/// What a deck reads from: the song as it is, or its four stems mixed at their own volumes.
struct Source<'a> {
    full: &'a [i16],
    full_scale: f32,
    stems: Option<&'a Stems>,
    gains: [f32; STEMS],
    tails: [Option<Tail>; STEMS],
}

/// A stem that was just taken out, ringing on: its last beat over and over, each time softer. Read
/// from the song itself, so it follows the tempo, the key and the platter like everything else.
#[derive(Clone, Copy)]
struct Tail { from: usize, length: usize, gain: f32 }

impl Tail {
    const TIMES: usize = 8;

    fn at(&self, stems: &Stems, part: usize, frame: usize, channel: usize) -> f32 {
        let Some(gone) = frame.checked_sub(self.from) else { return 0.0 };
        let (turn, within) = (gone / self.length, gone % self.length);
        if turn >= Self::TIMES { return 0.0; }
        // Every turn comes and goes over a few milliseconds: no click where the beat starts again.
        let edge = (within.min(self.length - within) as f32 / (stems.rate as f32 * 0.004)).min(1.0);
        let frame = self.from - self.length + within;
        stems.at(part, frame * 2 + channel) * self.gain * edge * 0.6f32.powi(turn as i32 + 1)
    }
}

impl Source<'_> {
    #[inline]
    fn at(&self, frame: usize, channel: usize) -> f32 {
        let index = frame * 2 + channel;
        match self.stems {
            // All four parts at full level are the song itself: one read instead of four. So is a
            // piece whose parts are not there yet.
            Some(stems) if !self.gains.iter().all(|g| (g - 1.0).abs() < 1e-4) && stems.has(frame) =>
                (0..STEMS).map(|part| stems.at(part, index) * self.gains[part] + self.tails[part].map_or(0.0, |tail| tail.at(stems, part, frame, channel))).sum(),
            _ => self.full.get(index).map_or(0.0, |v| *v as f32 * self.full_scale),
        }
    }
}

/// What a deck tells the page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Told {
    /// Where it is, in seconds of song.
    Position(f64),
    /// The place it was waiting for came.
    Ahead(f64),
    Ended,
}

/// Something that waits for a place in the song: there it goes to `to`, into the loop that comes
/// with it, or stops. In the song's own frames.
#[derive(Clone, Copy)]
struct Ahead { at: f64, to: f64, stop: bool, looped: Option<(f64, f64)> }

pub struct Voice {
    track: Option<Arc<Pcm>>,
    device_rate: u32,
    playing: bool,
    pos: f64,
    rate: f64,
    key_lock: bool,
    pub seq: u64,
    /// When the page asked for what comes next: a song in a mix goes on from there, not from
    /// whenever the message got here, so its beats fall where the page worked them out to be.
    pub asked: Option<f64>,
    loop_frames: Option<(f64, f64)>,
    ahead: Option<Ahead>,
    /// The stretcher, which reads ahead, is past that place already.
    ahead_read: bool,
    ahead_came: bool,
    ended: bool,
    /// The moment to start at, on the audio clock; 0 for none.
    start_at: f64,
    reverse: bool,
    pitch: f64,
    pitch_to: f64,
    pitch_step: f64,
    level: f32,
    fade: f32,
    stop_share: f64,
    start_share: f64,
    starting: bool,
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
    stems: Option<Arc<Stems>>,
    stem_gains: [f32; STEMS],
    stem_now: [f32; STEMS],
    stem_tails: [Option<Tail>; STEMS],
    stretch: Stretcher,
    stretching: bool,
    settle: u32,
    read: f64,
    blocks: u32,
    moved: bool,
}

fn coast(share: f64, rate: u32) -> f64 {
    1.0 - (1.0 - share).powf(60.0 / rate as f64)
}

impl Voice {
    pub fn new(device_rate: u32) -> Self {
        Self {
            track: None, device_rate, playing: false, pos: 0.0, rate: 1.0, key_lock: true, seq: 0, asked: None,
            loop_frames: None, ahead: None, ahead_read: false, ahead_came: false, ended: false, start_at: 0.0,
            reverse: false, pitch: 0.0, pitch_to: 0.0, pitch_step: 0.0, level: 0.0, fade: 1.0 / (device_rate as f32 * 0.004),
            stop_share: coast(1.0 / 15.0, device_rate), start_share: 1.0, starting: false,
            release_playing: coast(0.4, device_rate), release_stopped: coast(0.1, device_rate),
            coasting: false, recent: [0.0; 64], recent_len: 0, recent_at: 0,
            peak_blocks: ((0.05 * device_rate as f64 / BLOCK as f64).round() as usize).clamp(1, 64),
            scrub: None, speed: 0.0, drift: 0.0,
            stems: None, stem_gains: [1.0; STEMS], stem_now: [1.0; STEMS], stem_tails: [None; STEMS],
            stretch: Stretcher::new(device_rate, BLOCK), stretching: false, settle: 0, read: 0.0, blocks: 0, moved: false,
        }
    }

    fn source_rate(&self) -> f64 { self.track.as_ref().map_or(self.device_rate as f64, |t| t.rate as f64) }
    fn ratio(&self) -> f64 { self.source_rate() / self.device_rate as f64 }
    fn frames(&self) -> f64 { self.track.as_ref().map_or(0.0, |t| (t.samples.len() / 2) as f64) }
    fn target(&self) -> f64 { if !self.playing { 0.0 } else if self.reverse { -self.rate } else { self.rate } }
    pub fn seconds(&self) -> f64 { self.pos / self.source_rate() }

    /// A new song, from its start. What was there before comes back in `track` and `stems`, not to
    /// be freed on the audio thread.
    pub fn attach(&mut self, track: &mut Option<Arc<Pcm>>, stems: &mut Option<Arc<Stems>>, seq: u64) {
        if let Some(track) = track.as_ref() { self.move_to_rate(track.rate); }
        std::mem::swap(&mut self.track, track);
        std::mem::swap(&mut self.stems, stems);
        self.stem_tails = [None; STEMS];
        self.jump(0.0, seq);
    }

    /// Another reading of the same song without a jump: its stems with their sum, or the song as
    /// it was loaded.
    pub fn exchange(&mut self, track: &mut Option<Arc<Pcm>>, stems: &mut Option<Arc<Stems>>) {
        let Some(rate) = track.as_ref().map(|t| t.rate) else { return };
        self.move_to_rate(rate);
        self.stem_tails = [None; STEMS];
        std::mem::swap(&mut self.track, track);
        std::mem::swap(&mut self.stems, stems);
    }

    /// Keeps the places in the song when what is read changes its sample rate.
    fn move_to_rate(&mut self, rate: u32) {
        let scale = rate as f64 / self.source_rate();
        if scale == 1.0 { return; }
        self.pos *= scale;
        self.read *= scale;
        let pair = |(start, end): (f64, f64)| (start * scale, end * scale);
        self.loop_frames = self.loop_frames.map(pair);
        self.ahead = self.ahead.map(|a| Ahead { at: a.at * scale, to: a.to * scale, stop: a.stop, looped: a.looped.map(pair) });
        if self.stretching { self.restart_stretch(); }
    }

    /// `echo`: the stems this takes out ring on, a beat of so many seconds of song at a time.
    pub fn set_stem_gains(&mut self, gains: [f32; STEMS], echo: Option<f64>) {
        // Where the sound is being read, which with the key locked is a little ahead of the needle.
        let from = if self.stretching { self.read } else { self.pos } as usize;
        let length = echo.map_or(0, |seconds| (seconds * self.source_rate()) as usize);
        for i in 0..STEMS {
            if gains[i] > 0.0 { self.stem_tails[i] = None; }
            else if self.playing && self.stem_gains[i] > 0.0 && length > 0 && from > length { self.stem_tails[i] = Some(Tail { from, length, gain: self.stem_gains[i] }); }
        }
        self.stem_gains = gains;
    }

    pub fn unload(&mut self, track: &mut Option<Arc<Pcm>>, stems: &mut Option<Arc<Stems>>) {
        self.playing = false;
        self.scrub = None;
        self.ahead = None;
        self.start_at = 0.0;
        std::mem::swap(&mut self.track, track);
        std::mem::swap(&mut self.stems, stems);
    }

    /// Now, or at `when` on the audio clock if that is still to come.
    pub fn play(&mut self, seq: u64, when: f64, now: f64) {
        self.seq = seq;
        self.start_at = if when > now { when } else { 0.0 };
        let (asked, stood) = (self.asked.take(), !self.playing);
        if self.start_at == 0.0 {
            self.go();
            if stood { self.catch_up(asked, now); }
        }
    }

    fn go(&mut self) {
        self.start_at = 0.0;
        self.playing = true;
        if self.speed.abs() < 0.01 {
            self.starting = self.start_share < 1.0;
            if !self.starting { self.speed = self.target(); }
        }
    }

    pub fn pause(&mut self, seq: u64) {
        self.playing = false;
        self.start_at = 0.0;
        self.seq = seq;
    }

    pub fn seek(&mut self, seconds: f64, seq: u64, now: f64) {
        self.jump(seconds * self.source_rate(), seq);
        let asked = self.asked.take();
        if self.playing && self.scrub.is_none() { self.catch_up(asked, now); }
    }

    fn catch_up(&mut self, asked: Option<f64>, now: f64) {
        let Some(asked) = asked else { return };
        self.pos = (self.pos + (now - asked).clamp(0.0, 0.25) * self.target() * self.source_rate()).clamp(0.0, self.frames().max(1.0) - 1.0);
        if self.stretching { self.restart_stretch(); }
    }

    /// From where the deck is, by this many seconds of song: a beat jump keeps the phase exactly,
    /// which a place worked out away from the audio thread cannot.
    pub fn seek_by(&mut self, seconds: f64, seq: u64) {
        self.jump(self.pos + seconds * self.source_rate(), seq);
    }

    fn jump(&mut self, frame: f64, seq: u64) {
        self.moved = true;
        self.pos = frame.min(self.frames() - 1.0).max(0.0);
        self.seq = seq;
        self.level = 0.0;
        if !self.playing { self.speed = 0.0; }
        if self.stretching { self.restart_stretch(); }
    }

    fn restart_stretch(&mut self) {
        self.ahead_read = false;
        self.stretch.restart();
        self.read = self.pos;
    }

    /// Zero means at once; otherwise the speed is all but there after this many seconds.
    pub fn set_motor(&mut self, stop: f64, start: f64) {
        let share = |seconds: f64| if seconds > 0.0 { 1.0 - (-4.8 / (self.device_rate as f64 * seconds)).exp() } else { 1.0 };
        (self.stop_share, self.start_share) = (share(stop), share(start));
    }

    pub fn set_rate(&mut self, rate: f64, key_lock: bool) { self.rate = rate; self.key_lock = key_lock; }
    pub fn set_reverse(&mut self, on: bool) { self.reverse = on; self.level = 0.0; }
    pub fn set_pitch(&mut self, semitones: f64, glide: f64) {
        self.pitch_to = semitones;
        self.pitch_step = if glide > 0.0 { (semitones - self.pitch).abs() * BLOCK as f64 / (glide * self.device_rate as f64) } else { 0.0 };
        if self.pitch_step == 0.0 { self.pitch = semitones; }
    }

    pub fn set_loop(&mut self, seconds: Option<(f64, f64)>) {
        let rate = self.source_rate();
        self.loop_frames = seconds.map(|(start, end)| (start * rate, end * rate));
    }

    /// `at`, `to` and the loop in seconds of song.
    pub fn set_ahead(&mut self, next: Option<(f64, f64, bool, Option<(f64, f64)>)>) {
        let rate = self.source_rate();
        let missed = self.stretching && (self.ahead_read || next.is_some_and(|(at, ..)| self.loop_frames.is_none() && self.read > at * rate && self.pos < at * rate));
        self.ahead = next.map(|(at, to, stop, looped)| Ahead { at: at * rate, to: to * rate, stop, looped: looped.map(|(a, b)| (a * rate, b * rate)) });
        self.ahead_read = false;
        // The stretcher had read past the place, or on from it: from here again.
        if missed { self.restart_stretch(); self.level = 0.0; }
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
        if let Some(ahead) = self.ahead.filter(|ahead| !self.reverse && self.pos >= ahead.at) {
            self.pos = ahead.to + self.pos - ahead.at;
            self.loop_frames = ahead.looped;
            // The stretcher's reader is on the other side already.
            self.ahead = None;
            self.ahead_read = false;
            if ahead.stop { self.playing = false; }
            self.ahead_came = true;
        }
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
        } else if goal == 0.0 { self.stop_share } else if self.starting { self.start_share } else { 1.0 };
        let ratio = self.ratio();
        for frame in out.chunks_exact_mut(2) {
            self.speed += (goal - self.speed) * share;
            if (goal - self.speed).abs() < STILL {
                self.speed = goal;
                self.coasting = false;
                self.starting = false;
            }
            self.level = (self.level + self.fade).min(1.0);
            self.sample(samples, frame);
            self.pos = (self.pos + self.speed * ratio).max(1.0);
            self.wrap();
        }
    }

    fn render_stretch(&mut self, samples: &Source, out: &mut [f32]) {
        let ratio = self.ratio();
        // Key lock off, the key moves with the speed, and a chosen shift is added to that.
        self.stretch.set_ratios(ratio, self.rate, self.pitch + if self.key_lock { 0.0 } else { 12.0 * self.rate.log2() });
        let (mut read, mut past, looping, ahead) = (self.read, self.ahead_read, self.loop_frames, self.ahead);
        self.stretch.render(|| {
            if let Some(ahead) = ahead.filter(|ahead| !past && read >= ahead.at) { read = ahead.to; past = true; }
            if let Some((start, end)) = if past { ahead.and_then(|ahead| ahead.looped) } else { looping } {
                if read >= end { read = start; }
            }
            let at = read as usize;
            read = read.floor() + 1.0;
            [samples.at(at, 0), samples.at(at, 1)]
        }, out);
        (self.read, self.ahead_read) = (read, past);
        for frame in out.chunks_exact_mut(2) {
            self.level = (self.level + self.fade).min(1.0);
            frame[0] *= self.level;
            frame[1] *= self.level;
        }
        self.pos += (out.len() / 2) as f64 * self.rate * ratio;
        self.wrap();
        // Our clock and the stretcher's reader can part after a long run of tempo changes.
        if self.loop_frames.is_none() && !self.ahead_read && (self.read - self.pos).abs() > self.source_rate() {
            self.restart_stretch();
            self.level = 0.0;
        }
    }

    /// At native speed the signal stays untouched; stretch only when the speed asks for it.
    fn choose_mode(&mut self) {
        let off = (self.rate - 1.0).abs();
        // A brake or a speed throw, keyless and far from native speed, stays a plain turntable.
        let want = !self.reverse && ((self.pitch != 0.0 && (self.key_lock || off < 0.5)) || (self.key_lock && off > 0.0005));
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

    /// Fills a stereo block of `BLOCK` frames that starts at `now` on the audio clock, and says
    /// whether there is anything in it.
    pub fn render(&mut self, out: &mut [f32], now: f64, mut tell: impl FnMut(Told)) -> bool {
        let Some(track) = self.track.clone() else { return false };
        if self.start_at > 0.0 && now + BLOCK as f64 / self.device_rate as f64 > self.start_at { self.go(); }
        if self.pitch != self.pitch_to {
            let left = self.pitch_to - self.pitch;
            self.pitch = if left.abs() <= self.pitch_step { self.pitch_to } else { self.pitch + left.signum() * self.pitch_step };
        }
        let sounding = self.playing || self.speed != 0.0 || self.scrub.is_some();
        self.moved |= sounding;
        out.fill(0.0);
        let stems = self.stems.clone();
        // A block's worth of smoothing: switching a stem off fades rather than clicks.
        for (now, target) in self.stem_now.iter_mut().zip(self.stem_gains) { *now += (target - *now) * 0.35; }
        // Rung out, or the needle was put somewhere before it.
        let (at, slack) = (self.pos, self.source_rate());
        for tail in &mut self.stem_tails { *tail = tail.filter(|t| at + slack > t.from as f64 && at < (t.from + t.length * Tail::TIMES) as f64); }
        let samples = &Source { full: &track.samples[..], full_scale: track.scale, stems: stems.as_deref(), gains: self.stem_now, tails: self.stem_tails };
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
                self.ended = true;
            }
        }
        // The clones must not be the last owners: a command swapping tracks retires the voice's own.
        drop(stems);
        drop(track);
        if std::mem::take(&mut self.ahead_came) { tell(Told::Ahead(self.seconds())); }
        if std::mem::take(&mut self.ended) { tell(Told::Ended); }
        self.blocks = self.blocks.wrapping_add(1);
        if self.moved && self.blocks % 8 == 0 && self.scrub.is_none() {
            self.moved = false;
            tell(Told::Position(self.seconds()));
        }
        sounding
    }
}


#[cfg(test)]
mod scratch_sound {
    use super::*;

    fn rms_at(freq: f64, speed: f64) -> f64 {
        let rate = 44_100.0;
        let full: Vec<i16> = (0..120_000).flat_map(|i| { let v = ((2.0 * std::f64::consts::PI * freq * i as f64 / rate).sin() * 32767.0) as i16; [v, v] }).collect();
        let source = Source { full: &full, full_scale: Pcm::SCALE, stems: None, gains: [1.0; STEMS], tails: [None; STEMS] };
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

#[cfg(test)]
mod stem_echo {
    use super::*;
    use crate::audio::decode::Track;

    const RATE: u32 = 48_000;

    fn level(voice: &mut Voice, blocks: usize) -> f32 {
        let mut out = vec![0.0; BLOCK * 2];
        (0..blocks).map(|_| { voice.render(&mut out, 0.0, |_| ()); out.iter().fold(0f32, |peak, v| peak.max(v.abs())) }).fold(0.0, f32::max)
    }

    /// One stem with a tone, three silent ones, playing two seconds in.
    fn playing(key_lock_tempo: Option<f64>) -> Voice {
        let pcm = |on: bool| Arc::new(Pcm { samples: (0..RATE as usize * 12).flat_map(|i| { let v = if on { ((i as f32 * 0.05).sin() * 16_000.0) as i16 } else { 0 }; [v, v] }).collect(), rate: RATE, scale: Pcm::SCALE });
        let parts = [true, false, false, false].map(|on| { let pcm = pcm(on); Track { samples: pcm.samples.iter().map(|v| *v as f32 * pcm.scale).collect(), rate: RATE } });
        let mut voice = Voice::new(RATE);
        voice.attach(&mut Some(pcm(true)), &mut Some(Arc::new(Stems::from_tracks(&parts))), 1);
        if let Some(rate) = key_lock_tempo { voice.set_rate(rate, true); }
        voice.play(1, 0.0, 0.0);
        level(&mut voice, 750);
        voice
    }

    #[test]
    fn a_muted_stem_rings_out_and_ends() {
        for tempo in [None, Some(1.1)] {
            let mut voice = playing(tempo);
            voice.set_stem_gains([0.0, 1.0, 1.0, 1.0], Some(0.5));
            level(&mut voice, 60); // The mute's own fade is over.
            let first = level(&mut voice, 60);
            assert!(first > 0.2 && first < 0.4, "{tempo:?} first {first}");
            let third = { level(&mut voice, 300); level(&mut voice, 60) };
            assert!(third > 0.05 && third < first * 0.7, "{tempo:?} third {third}");
            level(&mut voice, 1400);
            assert!(level(&mut voice, 40) < 0.001);
        }
    }

    /// The song itself plays where the parts are still on their way, and the parts from where they are there.
    #[test]
    fn parts_are_heard_from_where_they_have_arrived() {
        let mut voice = playing(None);
        let stems = Arc::new(Stems::empty(RATE as usize * 12, RATE, RATE as usize * 3));
        let song = voice.track.clone();
        voice.exchange(&mut song.clone(), &mut Some(stems.clone()));
        voice.set_stem_gains([0.0, 1.0, 1.0, 1.0], None);
        level(&mut voice, 60);
        assert!(level(&mut voice, 60) > 0.45);
        stems.arrived(1); // From the third second to the sixth.
        level(&mut voice, 375);
        assert!(level(&mut voice, 60) < 0.001);
        level(&mut voice, 1125);
        assert!(level(&mut voice, 60) > 0.45);
    }

    #[test]
    fn without_it_the_stem_stops_and_bringing_it_back_ends_the_echo() {
        let mut voice = playing(None);
        voice.set_stem_gains([0.0, 1.0, 1.0, 1.0], None);
        level(&mut voice, 60);
        assert!(level(&mut voice, 60) < 0.001);
        voice.set_stem_gains([1.0; STEMS], None);
        voice.set_stem_gains([0.0, 1.0, 1.0, 1.0], Some(0.5));
        voice.set_stem_gains([1.0; STEMS], None);
        level(&mut voice, 60);
        let back = level(&mut voice, 60);
        assert!((back - 16_000.0 / 32_768.0).abs() < 0.02, "{back}");
    }
}
