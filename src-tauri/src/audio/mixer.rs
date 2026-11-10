//! The realtime graph, wired as the web console is:
//! voice → trim → EQ → low/high-pass → (FX tap) → dry + wet → pre → cue send + channel → fader → master.
//! No I/O and no allocation in `render`, so the whole thing can be tested without a sound card.

use super::decode::{Pcm, Track};
use super::dsp::{Biquad, Kind, Limiter, Smooth};
use super::fx::Fx;
use super::voice::{Voice, BLOCK, STEMS};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;

#[derive(Clone, Copy)]
pub struct MixValues {
    pub trim: f32,
    pub high_db: f32,
    pub mid_db: f32,
    pub low_db: f32,
    pub lowpass: f32,
    pub highpass: f32,
    pub channel: f32,
}

pub enum Command {
    Attach(usize, Arc<Pcm>, u64),
    /// The song at the stems' rate, and its stems.
    Stems(usize, Arc<Pcm>, Box<[Arc<Pcm>; STEMS]>),
    StemGains(usize, [f32; STEMS]),
    /// The song as it was loaded, in place of its stems.
    Original(usize, Arc<Pcm>),
    Unload(usize),
    Play(usize, u64),
    Pause(usize, u64),
    Seek(usize, f64, u64),
    /// A seek from where the deck is now, in seconds.
    SeekBy(usize, f64, u64),
    Rate(usize, f64, bool),
    StopTime(usize, f64),
    Reverse(usize, bool),
    Pitch(usize, f64),
    Loop(usize, Option<(f64, f64)>),
    ScrubStart(usize, f64),
    ScrubMove(usize, f64),
    ScrubEnd(usize, u64),
    Mix(usize, MixValues),
    CueSend(usize, f32),
    Output(usize, f32),
    SetFx(usize, Option<Box<Fx>>),
    FxParams(usize, f32, f32, f32),
    FxHit(usize, f32),
    Volume(f32),
    /// The sampler: a sound by id, a hit after a delay in seconds, a stop, and its level.
    SampleLoad(u32, Arc<Track>),
    /// A sound by id after a delay in seconds; with a period, it starts again every period, in time.
    /// With a deck, it joins that deck's channel before its fader; otherwise the master.
    /// With a cue (a deck and a place in its song, in seconds) it sounds when that deck gets there.
    SamplePlay(u32, f32, Option<f32>, Option<usize>, Option<(usize, f64)>),
    SampleStop(u32),
    /// A sound's own level, under the sampler's.
    SampleGain(u32, f32),
    SampleVolume(f32),
    Limiter(bool),
    HeadsetVolume(f32),
    HeadsetMix(f32, f32),
}

/// What must not be freed on the audio thread travels back on this.
pub enum Trash {
    Track(Arc<Pcm>),
    Stems([Arc<Pcm>; STEMS]),
    Sound(Arc<Track>),
    Fx(Box<Fx>),
}

/// What the rest of the app may read while audio runs.
#[derive(Default)]
pub struct DeckMeter {
    pub pre_peak: AtomicU32,
    pub position: AtomicU64,
    pub seq: AtomicU64,
    pub ended_seq: AtomicU64,
    pub playing: AtomicBool,
    pub peak: AtomicU32,
}

#[derive(Default)]
pub struct Meters {
    pub decks: [DeckMeter; 2],
    pub master_peak: AtomicU32,
    pub cue_peak: AtomicU32,
}

/// Keeps the largest value until someone reads it.
fn hold_peak(slot: &AtomicU32, value: f32) {
    if value > f32::from_bits(slot.load(Relaxed)) { slot.store(value.to_bits(), Relaxed); }
}

struct Channel {
    voice: Voice,
    block: Vec<f32>,
    trim: Smooth,
    high_db: Smooth,
    mid_db: Smooth,
    low_db: Smooth,
    lowpass_hz: Smooth,
    highpass_hz: Smooth,
    channel: Smooth,
    output: Smooth,
    cue: Smooth,
    bands: [Biquad; 3],
    lowpass: Biquad,
    highpass: Biquad,
    fx: Option<Box<Fx>>,
    /// The previous effect, still fading out.
    fading: Option<Box<Fx>>,
}

impl Channel {
    fn new(rate: u32) -> Self {
        let tau = |value: f32| Smooth::new(value, 0.012, rate);
        Self {
            voice: Voice::new(rate), block: vec![0.0; BLOCK * 2],
            trim: tau(1.0), high_db: tau(0.0), mid_db: tau(0.0), low_db: tau(0.0), lowpass_hz: tau(20_000.0), highpass_hz: tau(10.0),
            channel: tau(0.7225), output: Smooth::new(1.0, 0.008, rate), cue: tau(0.0),
            bands: [Biquad::new(); 3], lowpass: Biquad::new(), highpass: Biquad::new(), fx: None, fading: None,
        }
    }

    fn update_filters(&mut self, frames: usize, rate: u32) {
        let (low, mid, high) = (self.low_db.advance(frames), self.mid_db.advance(frames), self.high_db.advance(frames));
        self.bands[0].set(Kind::LowShelf, rate, 220.0, 1.0, low);
        self.bands[1].set(Kind::Peaking, rate, 1000.0, 0.7, mid);
        self.bands[2].set(Kind::HighShelf, rate, 4000.0, 1.0, high);
        self.lowpass.set(Kind::LowPass, rate, self.lowpass_hz.advance(frames), 1.0, 0.0);
        self.highpass.set(Kind::HighPass, rate, self.highpass_hz.advance(frames), 1.0, 0.0);
    }
}

const SAMPLE_SOUNDS: usize = 64;
const SAMPLE_VOICES: usize = 16;

#[derive(Clone, Copy)]
struct Hit { cue: Option<(usize, f64)>, life: u64, id: u32, sound: usize, wait: u64, pos: f64, period: u64, elapsed: u64, route: usize, gain: f32 }
/// A hit's route: deck 0, deck 1, or the master.
const TO_MASTER: usize = 2;

pub struct Mixer {
    /// Audio rendered ahead of the device: positions are reported this far back, as heard.
    pub lead_seconds: f64,
    sounds: Vec<Option<(u32, Arc<Track>)>>,
    hits: [Option<Hit>; SAMPLE_VOICES],
    /// Each sound's own level by id (0: free), kept apart from the sounds so it can arrive first.
    sound_gains: [(u32, f32); SAMPLE_SOUNDS],
    sample_gain: Smooth,
    decks: [Channel; 2],
    rate: u32,
    master: Smooth,
    limiter_on: bool,
    limiter: Limiter,
    headset_out: Smooth,
    headset_cue: Smooth,
    headset_master: Smooth,
    commands: rtrb::Consumer<Command>,
    trash: rtrb::Producer<Trash>,
    meters: Arc<Meters>,
}

impl Mixer {
    pub fn new(rate: u32, commands: rtrb::Consumer<Command>, trash: rtrb::Producer<Trash>, meters: Arc<Meters>) -> Self {
        Self {
            lead_seconds: 0.0,
            sounds: vec![None; SAMPLE_SOUNDS], hits: [None; SAMPLE_VOICES], sound_gains: [(0, 1.0); SAMPLE_SOUNDS], sample_gain: Smooth::new(0.64, 0.01, rate),
            decks: [Channel::new(rate), Channel::new(rate)], rate,
            master: Smooth::new(0.81, 0.01, rate), limiter_on: true, limiter: Limiter::new(rate),
            headset_out: Smooth::new(0.64, 0.01, rate), headset_cue: Smooth::new(1.0, 0.01, rate), headset_master: Smooth::new(0.0, 0.01, rate),
            commands, trash, meters,
        }
    }

    pub fn rate(&self) -> u32 { self.rate }

    pub fn key_lock_latency_frames(&self) -> usize { self.decks[0].voice.key_lock_latency_frames() }

    /// Not realtime: call with the stream stopped. Filters and effects restart at the new rate.
    pub fn set_device_rate(&mut self, rate: u32) {
        if rate == self.rate { return; }
        self.rate = rate;
        self.limiter = Limiter::new(rate);
        for deck in &mut self.decks {
            deck.voice.set_device_rate(rate);
            deck.fx = None;
            deck.fading = None;
        }
    }

    /// Not realtime: call with the stream stopped, when the console has gone. What it last asked
    /// for is taken in (levels and settings stay), then both decks let go of their songs and stems.
    pub fn unload_all(&mut self) {
        self.apply();
        for deck in &mut self.decks {
            drop(deck.voice.unload());
            deck.fx = None;
            deck.fading = None;
        }
        self.hits = [None; SAMPLE_VOICES];
    }

    fn retire(&mut self, (track, stems): (Option<Arc<Pcm>>, Option<[Arc<Pcm>; STEMS]>)) {
        if let Some(track) = track { self.throw(Trash::Track(track)); }
        if let Some(stems) = stems { self.throw(Trash::Stems(stems)); }
    }

    fn throw(&mut self, item: Trash) {
        let _ = self.trash.push(item);
    }

    fn apply(&mut self) {
        while let Ok(command) = self.commands.pop() {
            match command {
                Command::Attach(d, track, seq) => {
                    let old = self.decks[d].voice.attach(track, seq);
                    self.retire(old);
                }
                Command::Stems(d, mix, stems) => {
                    let old = self.decks[d].voice.attach_stems(mix, *stems);
                    self.retire(old);
                }
                Command::StemGains(d, gains) => self.decks[d].voice.set_stem_gains(gains),
                Command::Original(d, track) => {
                    let old = self.decks[d].voice.detach_stems(track);
                    self.retire(old);
                }
                Command::Unload(d) => {
                    let old = self.decks[d].voice.unload();
                    self.retire(old);
                }
                Command::Play(d, seq) => self.decks[d].voice.play(seq),
                Command::Pause(d, seq) => self.decks[d].voice.pause(seq),
                Command::Seek(d, seconds, seq) => self.decks[d].voice.seek(seconds, seq),
                Command::SeekBy(d, seconds, seq) => self.decks[d].voice.seek_by(seconds, seq),
                Command::Rate(d, rate, lock) => self.decks[d].voice.set_rate(rate, lock),
                Command::StopTime(d, seconds) => self.decks[d].voice.set_stop_time(seconds),
                Command::Reverse(d, on) => self.decks[d].voice.set_reverse(on),
                Command::Pitch(d, semitones) => self.decks[d].voice.set_pitch(semitones),
                Command::Loop(d, range) => self.decks[d].voice.set_loop(range),
                Command::ScrubStart(d, seconds) => self.decks[d].voice.scrub_start(seconds),
                Command::ScrubMove(d, seconds) => self.decks[d].voice.scrub_move(seconds),
                Command::ScrubEnd(d, seq) => self.decks[d].voice.scrub_end(seq),
                Command::Mix(d, v) => {
                    let deck = &mut self.decks[d];
                    deck.trim.target = v.trim;
                    deck.high_db.target = v.high_db;
                    deck.mid_db.target = v.mid_db;
                    deck.low_db.target = v.low_db;
                    deck.lowpass_hz.target = v.lowpass;
                    deck.highpass_hz.target = v.highpass;
                    deck.channel.target = v.channel;
                }
                Command::CueSend(d, gain) => self.decks[d].cue.target = gain,
                Command::Output(d, gain) => self.decks[d].output.target = gain,
                Command::SetFx(d, next) => {
                    let deck = &mut self.decks[d];
                    let mut old = std::mem::replace(&mut deck.fx, next);
                    if let Some(old) = &mut old { old.stop(); }
                    if let Some(older) = std::mem::replace(&mut deck.fading, old) { self.throw(Trash::Fx(older)); }
                }
                Command::FxParams(d, p, x, beat) => { if let Some(fx) = &mut self.decks[d].fx { fx.update(p, x, beat); } }
                Command::FxHit(d, seconds) => { if let Some(fx) = &mut self.decks[d].fx { fx.hit(seconds); } }
                Command::Volume(v) => self.master.target = v,
                Command::SampleLoad(id, sound) => {
                    let slot = self.sounds.iter().position(|s| s.as_ref().is_some_and(|(i, _)| *i == id))
                        .or_else(|| self.sounds.iter().position(Option::is_none));
                    if let Some(slot) = slot {
                        if let Some((_, old)) = self.sounds[slot].replace((id, sound)) { self.throw(Trash::Sound(old)); }
                    }
                }
                Command::SamplePlay(id, delay, period, deck, cue) => {
                    let sound = self.sounds.iter().position(|s| s.as_ref().is_some_and(|(i, _)| *i == id));
                    let free = self.hits.iter().position(Option::is_none);
                    if let (Some(sound), Some(free)) = (sound, free) {
                        let period = period.map_or(0, |p| (p.max(0.05) * self.rate as f32) as u64);
                        // A timed hit is aimed at a beat as it is heard, which is `lead_seconds` after it is made.
                        let lead = if delay > 0.0 { (self.lead_seconds * self.rate as f64) as u64 } else { 0 };
                        self.hits[free] = Some(Hit { sound, wait: ((delay.max(0.0) * self.rate as f32) as u64).saturating_sub(lead), pos: 0.0, period, elapsed: 0, route: deck.map_or(TO_MASTER, |d| d.min(1)),
                            cue, life: self.rate as u64, id, gain: self.sound_gains.iter().find(|(i, _)| *i == id).map_or(1.0, |(_, g)| *g) });
                    }
                }
                Command::SampleGain(id, gain) => {
                    let place = self.sound_gains.iter().position(|(i, _)| *i == id).or_else(|| self.sound_gains.iter().position(|(i, _)| *i == 0));
                    if let Some(place) = place { self.sound_gains[place] = (id, gain); }
                    for hit in self.hits.iter_mut().flatten() { if hit.id == id { hit.gain = gain; } }
                }
                Command::SampleStop(id) => {
                    for hit in &mut self.hits {
                        if hit.is_some_and(|h| self.sounds[h.sound].as_ref().is_some_and(|(i, _)| *i == id)) { *hit = None; }
                    }
                }
                Command::SampleVolume(v) => self.sample_gain.target = v,
                Command::Limiter(on) => self.limiter_on = on,
                Command::HeadsetVolume(v) => self.headset_out.target = v,
                Command::HeadsetMix(cue, master) => { self.headset_cue.target = cue; self.headset_master.target = master; }
            }
        }
    }

    /// Both buses interleaved stereo, the same length. Empty `cue` means no headset device.
    pub fn render(&mut self, master: &mut [f32], cue: &mut [f32]) {
        self.apply();
        let total = master.len() / 2;
        let mut done = 0;
        let mut peaks = [0f32; 6]; // deck A, deck B, master, cue, A before its fader, B before its fader
        while done < total {
            let frames = (total - done).min(BLOCK);
            let rate = self.rate;
            // A hit cued to a place in a deck's song starts in the block where the deck reaches it,
            // on the very frame: both are written side by side, so they are heard together.
            for slot in &mut self.hits {
                let Some(hit) = slot else { continue };
                let Some((d, seconds)) = hit.cue else { continue };
                let voice = &self.decks[d].voice;
                let speed = voice.speed();
                let ahead = if speed > 0.01 { (seconds - voice.position_seconds()) / speed * rate as f64 } else { f64::MAX };
                if ahead < frames as f64 {
                    // Already past by more than a moment (the deck jumped): not this time.
                    if ahead < -0.05 * rate as f64 { *slot = None; continue; }
                    hit.wait = ahead.max(0.0) as u64;
                    hit.cue = None;
                } else {
                    // The deck stopped or went elsewhere before getting there.
                    hit.life = hit.life.saturating_sub(frames as u64);
                    if hit.life == 0 { *slot = None; }
                }
            }
            for deck in &mut self.decks {
                deck.update_filters(frames, rate);
                let Channel { voice, block, .. } = deck;
                voice.render(&mut block[..frames * 2]);
            }
            for i in 0..frames {
                let (mut bus, mut cue_bus) = ([0f32; 2], [0f32; 2]);
                // The sampler first: a hit sent through a deck joins that deck before its fader.
                let mut sampled = [[0f32; 2]; 3];
                let sampler = self.sample_gain.next();
                for slot in &mut self.hits {
                    let Some(hit) = slot else { continue };
                    if hit.cue.is_some() { continue; }
                    if hit.wait > 0 { hit.wait -= 1; continue; }
                    let Some((_, sound)) = &self.sounds[hit.sound] else { *slot = None; continue };
                    // A loop restarts on its own clock, so it stays on the beat whatever the sound's length.
                    if hit.period > 0 {
                        if hit.elapsed >= hit.period { hit.elapsed = 0; hit.pos = 0.0; }
                        hit.elapsed += 1;
                    }
                    let at = hit.pos as usize * 2;
                    if at + 1 >= sound.samples.len() { if hit.period == 0 { *slot = None; } continue; }
                    // A few milliseconds of fade at the loop's seam, so it does not click.
                    let seam = if hit.period > 0 {
                        let left = hit.period.saturating_sub(hit.elapsed) as f32;
                        (left / (self.rate as f32 * 0.003)).min(1.0)
                    } else { 1.0 };
                    let level = sampler * seam * hit.gain;
                    sampled[hit.route][0] += sound.samples[at] * level;
                    sampled[hit.route][1] += sound.samples[at + 1] * level;
                    hit.pos += sound.rate as f64 / self.rate as f64;
                }
                for (d, deck) in self.decks.iter_mut().enumerate() {
                    let trim = deck.trim.next();
                    let mut signal = [deck.block[i * 2] * trim, deck.block[i * 2 + 1] * trim];
                    for band in &mut deck.bands { signal = band.process(signal); }
                    signal = deck.highpass.process(deck.lowpass.process(signal));
                    let (mut pre, mut dry) = ([0f32; 2], 1f32);
                    if let Some(fx) = &mut deck.fx {
                        let (wet, gain) = fx.process(signal);
                        pre = wet;
                        dry = gain;
                    }
                    if let Some(fx) = &mut deck.fading {
                        let (wet, gain) = fx.process(signal);
                        pre[0] += wet[0];
                        pre[1] += wet[1];
                        if deck.fx.is_none() { dry = gain; }
                    }
                    let (channel, output, send) = (deck.channel.next(), deck.output.next(), deck.cue.next());
                    for c in 0..2 {
                        let at_pre = signal[c] * dry + pre[c] + sampled[d][c];
                        peaks[4 + d] = peaks[4 + d].max(at_pre.abs());
                        let at_channel = at_pre * channel;
                        peaks[d] = peaks[d].max(at_channel.abs());
                        bus[c] += at_channel * output;
                        cue_bus[c] += at_pre * send;
                    }
                }
                bus[0] += sampled[TO_MASTER][0];
                bus[1] += sampled[TO_MASTER][1];
                let volume = self.master.next();
                let mut out = [bus[0] * volume, bus[1] * volume];
                if self.limiter_on { out = self.limiter.process(out); }
                let (phones_cue, phones_master, phones) = (self.headset_cue.next(), self.headset_master.next(), self.headset_out.next());
                let at = (done + i) * 2;
                for c in 0..2 {
                    master[at + c] = out[c];
                    peaks[2] = peaks[2].max(out[c].abs());
                    if !cue.is_empty() {
                        let value = (cue_bus[c] * phones_cue + out[c] * phones_master) * phones;
                        cue[at + c] = value;
                        peaks[3] = peaks[3].max(value.abs());
                    }
                }
            }
            for d in 0..2 {
                let quiet = self.decks[d].fading.as_ref().is_some_and(|fx| fx.silent());
                if quiet {
                    if let Some(fx) = self.decks[d].fading.take() { self.throw(Trash::Fx(fx)); }
                }
            }
            done += frames;
        }
        for (d, deck) in self.decks.iter().enumerate() {
            let meter = &self.meters.decks[d];
            meter.position.store(deck.voice.heard_seconds(self.lead_seconds).to_bits(), Relaxed);
            meter.seq.store(deck.voice.seq, Relaxed);
            meter.ended_seq.store(deck.voice.ended_seq, Relaxed);
            meter.playing.store(deck.voice.playing, Relaxed);
            hold_peak(&meter.peak, peaks[d]);
            hold_peak(&meter.pre_peak, peaks[4 + d]);
        }
        hold_peak(&self.meters.master_peak, peaks[2]);
        hold_peak(&self.meters.cue_peak, peaks[3]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn sine(hz: f64, rate: u32, seconds: f64) -> Arc<Pcm> {
        let mut samples = Vec::new();
        for i in 0..(seconds * rate as f64) as usize {
            let v = (i as f64 / rate as f64 * hz * std::f64::consts::TAU).sin() as f32 * 0.5;
            samples.extend([v, v]);
        }
        Arc::new(Pcm::from_track(&Track { samples, rate }))
    }

    fn rig() -> (Mixer, rtrb::Producer<Command>, Arc<Meters>, rtrb::Consumer<Trash>) {
        let (tx, rx) = rtrb::RingBuffer::new(64);
        let (back, trash) = rtrb::RingBuffer::new(8);
        let meters = Arc::new(Meters::default());
        let mut mixer = Mixer::new(RATE, rx, back, meters.clone());
        mixer.limiter_on = false;
        mixer.master = Smooth::new(1.0, 0.01, RATE);
        for deck in &mut mixer.decks { deck.channel = Smooth::new(1.0, 0.01, RATE); }
        (mixer, tx, meters, trash)
    }

    fn run(mixer: &mut Mixer, seconds: f64) -> (Vec<f32>, Vec<f32>) {
        let (mut m, mut c) = (Vec::new(), Vec::new());
        let (mut a, mut b) = (vec![0.0; 512], vec![0.0; 512]);
        for _ in 0..(seconds * RATE as f64 / 256.0) as usize {
            mixer.render(&mut a, &mut b);
            m.extend(a.iter().step_by(2));
            c.extend(b.iter().step_by(2));
        }
        (m, c)
    }

    /// A sampler hit cued to a place in a deck's song is heard on the same frame as the song's
    /// own sound there, at any tempo.
    #[test]
    fn a_cued_sample_lands_on_the_decks_beat() {
        let click_at = |seconds: f64, length: f64| {
            let mut samples = vec![0f32; (length * RATE as f64) as usize * 2];
            let at = (seconds * RATE as f64) as usize * 2;
            samples[at] = 0.9;
            samples[at + 1] = 0.9;
            Track { samples, rate: RATE }
        };
        let loudest = |signal: &[f32]| signal.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).map(|(i, _)| i as i64).unwrap();
        for rate in [1.0, 1.25, 0.8] {
            // The song's own click, a second in.
            let (mut mixer, mut tx, ..) = rig();
            tx.push(Command::Attach(0, Arc::new(Pcm::from_track(&click_at(1.0, 3.0))), 1)).ok();
            tx.push(Command::Rate(0, rate, false)).ok();
            tx.push(Command::Play(0, 2)).ok();
            let song = loudest(&run(&mut mixer, 2.0).0);
            // A silent song, and the sampler's click cued to the same place a moment before.
            let (mut mixer, mut tx, ..) = rig();
            tx.push(Command::Attach(0, Arc::new(Pcm::from_track(&Track { samples: vec![0.0; RATE as usize * 6], rate: RATE })), 1)).ok();
            tx.push(Command::Rate(0, rate, false)).ok();
            tx.push(Command::Play(0, 2)).ok();
            tx.push(Command::SampleLoad(7, Arc::new(click_at(0.0, 0.1)))).ok();
            let mut heard = run(&mut mixer, 0.6).0;
            tx.push(Command::SamplePlay(7, 0.0, None, None, Some((0, 1.0)))).ok();
            heard.extend(run(&mut mixer, 1.4).0);
            let sample = loudest(&heard);
            assert!((song - sample).abs() <= 8, "rate {rate}: song click at {song}, sample at {sample}");
        }
    }

    fn hz(signal: &[f32]) -> f64 {
        let tail = &signal[signal.len() / 2..];
        tail.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count() as f64 / (tail.len() as f64 / RATE as f64)
    }

    fn rms(signal: &[f32]) -> f32 {
        (signal.iter().map(|v| v * v).sum::<f32>() / signal.len().max(1) as f32).sqrt()
    }

    fn start(tx: &mut rtrb::Producer<Command>, d: usize, track: Arc<Pcm>, rate: f64, lock: bool) {
        tx.push(Command::Attach(d, track, 1)).ok();
        tx.push(Command::Rate(d, rate, lock)).ok();
        tx.push(Command::Play(d, 2)).ok();
    }

    fn position(meters: &Meters, d: usize) -> f64 {
        f64::from_bits(meters.decks[d].position.load(Relaxed))
    }

    #[test]
    fn plain_tempo_moves_pitch_and_position() {
        let (mut mixer, mut tx, meters, _t) = rig();
        start(&mut tx, 0, sine(440.0, RATE, 10.0), 1.25, false);
        let (master, _) = run(&mut mixer, 2.0);
        assert!((hz(&master) - 550.0).abs() < 5.0, "{}", hz(&master));
        assert!((position(&meters, 0) - 2.5).abs() < 0.03);
    }

    #[test]
    fn key_lock_keeps_pitch_at_other_tempo_and_other_sample_rate() {
        let (mut mixer, mut tx, meters, _t) = rig();
        start(&mut tx, 0, sine(440.0, 44_100, 10.0), 1.25, true);
        let (master, _) = run(&mut mixer, 3.0);
        assert!((hz(&master) - 440.0).abs() < 5.0, "{}", hz(&master));
        assert!((position(&meters, 0) - 3.75).abs() < 0.03);
    }

    #[test]
    fn pitcher_moves_pitch_without_moving_time() {
        let (mut mixer, mut tx, meters, _t) = rig();
        start(&mut tx, 0, sine(440.0, RATE, 10.0), 1.0, true);
        tx.push(Command::Pitch(0, 12.0)).ok();
        let (master, _) = run(&mut mixer, 3.0);
        assert!((hz(&master) - 880.0).abs() < 10.0, "{}", hz(&master));
        assert!((position(&meters, 0) - 3.0).abs() < 0.03);
    }

    #[test]
    fn pause_runs_down_like_a_motor_then_goes_silent() {
        let (mut mixer, mut tx, meters, _t) = rig();
        start(&mut tx, 0, sine(440.0, RATE, 20.0), 1.0, false);
        run(&mut mixer, 1.0);
        tx.push(Command::StopTime(0, 1.2)).ok();
        tx.push(Command::Pause(0, 3)).ok();
        let at_pause = position(&meters, 0);
        let (down, _) = run(&mut mixer, 1.6);
        let early = rms(&down[..RATE as usize / 10]);
        assert!(early > 0.1, "still sounding just after pause: {early}");
        assert!(rms(&down[down.len() - 2000..]) < 1e-3, "silent at the end");
        let travelled = position(&meters, 0) - at_pause;
        assert!(travelled > 0.15 && travelled < 0.5, "coasted {travelled}");
    }

    #[test]
    fn stop_time_zero_stops_at_once() {
        let (mut mixer, mut tx, _m, _t) = rig();
        start(&mut tx, 0, sine(440.0, RATE, 20.0), 1.0, false);
        run(&mut mixer, 0.5);
        tx.push(Command::StopTime(0, 0.0)).ok();
        tx.push(Command::Pause(0, 3)).ok();
        let (down, _) = run(&mut mixer, 0.1);
        assert!(rms(&down[1024..]) < 1e-3);
    }

    #[test]
    fn hand_on_the_platter_follows_it_and_lets_go() {
        let (mut mixer, mut tx, meters, _t) = rig();
        start(&mut tx, 0, sine(440.0, RATE, 20.0), 1.0, false);
        run(&mut mixer, 1.0);
        let from = position(&meters, 0);
        tx.push(Command::ScrubStart(0, from)).ok();
        // Pushed forward at double speed for a second.
        for step in 1..=40 {
            tx.push(Command::ScrubMove(0, from + step as f64 * 0.05)).ok();
            run(&mut mixer, 0.025);
        }
        let held = position(&meters, 0);
        assert!((held - (from + 2.0)).abs() < 0.2, "followed to {held}, wanted {}", from + 2.0);
        tx.push(Command::ScrubEnd(0, 3)).ok();
        run(&mut mixer, 1.0);
        let after = position(&meters, 0) - held;
        assert!(after > 0.8 && after < 1.3, "back to speed: {after}");
    }

    #[test]
    fn stems_play_at_their_own_volumes() {
        let (mut mixer, mut tx, _m, _t) = rig();
        start(&mut tx, 0, sine(440.0, RATE, 10.0), 1.0, false);
        run(&mut mixer, 0.5);
        let silent = Arc::new(Pcm { samples: vec![0; RATE as usize * 20], rate: RATE, scale: Pcm::SCALE });
        let stems = Box::new([sine(300.0, RATE, 10.0), sine(1000.0, RATE, 10.0), silent.clone(), silent]);
        tx.push(Command::Stems(0, sine(440.0, RATE, 10.0), stems)).ok();
        tx.push(Command::StemGains(0, [0.0, 1.0, 1.0, 1.0])).ok();
        let (master, _) = run(&mut mixer, 2.0);
        assert!((hz(&master) - 1000.0).abs() < 15.0, "vocals off leaves the 1 kHz stem: {}", hz(&master));
    }

    #[test]
    fn a_console_that_has_gone_leaves_silence_and_no_songs() {
        let (mut mixer, mut tx, meters, _t) = rig();
        start(&mut tx, 0, sine(440.0, RATE, 10.0), 1.0, false);
        run(&mut mixer, 0.5);
        // Asked for but not yet taken in: it must not start playing when the outputs reopen.
        start(&mut tx, 1, sine(300.0, RATE, 10.0), 1.0, false);
        mixer.unload_all();
        let (master, _) = run(&mut mixer, 0.5);
        // The filters ring out for a moment; after that there is nothing.
        let tail = &master[master.len() / 2..];
        assert!(rms(tail) < 1e-5, "{}", rms(tail));
        assert!(mixer.decks.iter().all(|deck| deck.voice.track.is_none()));
        assert!(!meters.decks[0].playing.load(Relaxed) && !meters.decks[1].playing.load(Relaxed));
    }

    #[test]
    fn a_beat_jump_moves_from_where_the_deck_is() {
        let (mut mixer, mut tx, meters, _t) = rig();
        start(&mut tx, 0, sine(440.0, RATE, 20.0), 1.0, false);
        run(&mut mixer, 1.0);
        tx.push(Command::SeekBy(0, 2.0, 3)).ok();
        run(&mut mixer, 0.5);
        assert!((position(&meters, 0) - 3.5).abs() < 0.03, "{}", position(&meters, 0));
    }

    #[test]
    fn loop_stays_inside() {
        let (mut mixer, mut tx, meters, _t) = rig();
        start(&mut tx, 0, sine(440.0, RATE, 20.0), 1.0, false);
        tx.push(Command::Loop(0, Some((0.5, 1.0)))).ok();
        run(&mut mixer, 3.0);
        let at = position(&meters, 0);
        assert!((0.5..=1.0).contains(&at), "{at}");
    }

    #[test]
    fn crossfader_and_cue_route_each_deck() {
        let (mut mixer, mut tx, _m, _t) = rig();
        start(&mut tx, 0, sine(300.0, RATE, 5.0), 1.0, false);
        start(&mut tx, 1, sine(1000.0, RATE, 5.0), 1.0, false);
        tx.push(Command::Output(0, 0.0)).ok();
        tx.push(Command::CueSend(0, 1.0)).ok();
        let (master, cue) = run(&mut mixer, 2.0);
        assert!((hz(&master) - 1000.0).abs() < 10.0, "{}", hz(&master));
        assert!((hz(&cue) - 300.0).abs() < 10.0, "{}", hz(&cue));
    }

    #[test]
    fn eq_kill_and_filter_take_out_their_bands() {
        let values = |low_db, lowpass| MixValues { trim: 1.0, high_db: 0.0, mid_db: 0.0, low_db, lowpass, highpass: 10.0, channel: 1.0 };
        for (track_hz, mix) in [(60.0, values(-40.0, 20_000.0)), (5_000.0, values(0.0, 200.0))] {
            let (mut mixer, mut tx, _m, _t) = rig();
            start(&mut tx, 0, sine(track_hz, RATE, 5.0), 1.0, false);
            tx.push(Command::Mix(0, mix)).ok();
            let (master, _) = run(&mut mixer, 2.0);
            assert!(rms(&master[master.len() / 2..]) < 0.06, "{track_hz} Hz: {}", rms(&master[master.len() / 2..]));
        }
    }

    #[test]
    fn limiter_holds_two_loud_decks_near_full_scale() {
        let (mut mixer, mut tx, _m, _t) = rig();
        mixer.limiter_on = true;
        start(&mut tx, 0, sine(300.0, RATE, 5.0), 1.0, false);
        start(&mut tx, 1, sine(310.0, RATE, 5.0), 1.0, false);
        tx.push(Command::Mix(0, MixValues { trim: 2.0, high_db: 0.0, mid_db: 0.0, low_db: 0.0, lowpass: 20_000.0, highpass: 10.0, channel: 1.0 })).ok();
        let (master, _) = run(&mut mixer, 3.0);
        let peak = master[master.len() / 2..].iter().fold(0f32, |a, v| a.max(v.abs()));
        assert!(peak < 1.15, "{peak}");
    }

    #[test]
    fn every_effect_makes_sound_stays_finite_and_lets_go() {
        for name in ["echo", "pingpong", "reverb", "flanger", "phaser", "vibrato", "crush", "slicer", "blast", "kick", "clap", "blower", "sweep"] {
            let (mut mixer, mut tx, _m, _t) = rig();
            start(&mut tx, 0, sine(440.0, RATE, 10.0), 1.0, false);
            let (plain, _) = run(&mut mixer, 1.0);
            let mut fx = Box::new(Fx::new(name, RATE).unwrap());
            fx.update(0.8, 0.6, 0.5);
            tx.push(Command::SetFx(0, Some(fx))).ok();
            let mut with = Vec::new();
            for _ in 0..8 {
                tx.push(Command::FxHit(0, 0.05)).ok();
                with.extend(run(&mut mixer, 0.25).0);
            }
            assert!(with.iter().all(|v| v.is_finite() && v.abs() < 8.0), "{name} blew up");
            let difference: f32 = with[RATE as usize / 2..].iter().zip(plain.iter().cycle()).map(|(a, b)| (a - b).abs()).sum();
            assert!(difference > 1.0, "{name} changed nothing");
            tx.push(Command::SetFx(0, None)).ok();
            run(&mut mixer, 0.5);
            assert!(mixer.decks[0].fading.is_none(), "{name} never finished fading");
        }
        assert!(Fx::new("brake", RATE).is_none(), "deck effects have no audio node");
    }

    /// Run with --release --nocapture: the heaviest realistic load, key lock and reverb on both decks.
    #[test]
    fn two_decks_cost() {
        let (mut mixer, mut tx, _m, _t) = rig();
        start(&mut tx, 0, sine(440.0, 44_100, 40.0), 1.08, true);
        start(&mut tx, 1, sine(660.0, 44_100, 40.0), 0.92, true);
        for d in 0..2 {
            let mut fx = Box::new(Fx::new("reverb", RATE).unwrap());
            fx.update(0.5, 0.5, 0.5);
            tx.push(Command::SetFx(d, Some(fx))).ok();
        }
        let (mut a, mut b) = (vec![0.0; 512], vec![0.0; 512]);
        let budget = std::time::Duration::from_secs_f64(256.0 / RATE as f64);
        let (mut worst, mut late, began) = (std::time::Duration::ZERO, 0, std::time::Instant::now());
        let blocks = RATE as usize * 20 / 256;
        for block in 0..blocks {
            let at = std::time::Instant::now();
            mixer.render(&mut a, &mut b);
            if block < 8 { continue; }
            let took = at.elapsed();
            worst = worst.max(took);
            if took > budget { late += 1; }
        }
        let share = began.elapsed().as_secs_f64() / blocks as f64 / budget.as_secs_f64();
        println!("average {:.1}% of realtime; worst {worst:?} of {budget:?}; {late}/{blocks} late", share * 100.0);
    }

    /// Cost of one 256-frame callback with both decks on key lock at +3% (5.3 ms of budget).
    #[test]
    #[ignore]
    fn bench_callback_cost() {
        let (mut mixer, mut tx, _meters, _t) = rig();
        let song = std::env::var("BENCH_SONG").ok().and_then(|p| std::fs::read(p).ok()).and_then(|b| crate::audio::decode::decode(b).ok()).map(|t| Arc::new(Pcm::from_track(&t)))
            .unwrap_or_else(|| sine(440.0, 44_100, 60.0));
        for (lock, label) in [(false, "plain"), (true, "key lock")] {
            start(&mut tx, 0, song.clone(), 1.03, lock);
            start(&mut tx, 1, song.clone(), 0.97, lock);
            let (mut master, mut cue) = (vec![0f32; 512], vec![0f32; 512]);
            let mut times = Vec::new();
            for _ in 0..20000 {
                let t = std::time::Instant::now();
                mixer.render(&mut master, &mut cue);
                times.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            times.sort_by(|a, b| a.total_cmp(b));
            let mean = times.iter().sum::<f64>() / times.len() as f64;
            let over = times.iter().filter(|t| **t > 5.333).count();
            eprintln!("{label:9} mean {mean:.3} ms  p99 {:.3} ms  p99.9 {:.3} ms  max {:.3} ms  over budget {over} of {}", times[times.len() * 99 / 100], times[times.len() * 999 / 1000], times[times.len() - 1], times.len());
        }
    }

}
