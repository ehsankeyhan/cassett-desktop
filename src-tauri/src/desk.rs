//! The controller's faders, knobs and platter, acted on here, on the MIDI thread, the moment they
//! move: hand to sound no longer waits for the page. The page still gets every message and runs
//! the same logic for what it shows, and still says what it wants the sound to be; this is where
//! the two meet.
//!
//! Every MIDI message has a number, counting up. Each thing the page asks for carries the number
//! of the last message the page had seen when it asked (`seen`). A control the hardware has moved
//! since then keeps the hardware's value: the page's is an older picture of the same control.
//! Everything else the page asks for goes through as before.
//!
//! Play, Cue, a jump to a hot cue and the tempo fader are done here too, from what the page has
//! told about each deck (is a song ready, where its cues are). The page then does the same press
//! itself and asks for the same thing: that echo, marked with the message it came from, is dropped,
//! so a jump is not made twice. Where the page decides otherwise, the page's word is carried out.
//!
//! Loops, beat jumps, a nudge of the platter and the headset button work the same way, from the
//! beat grid and loop the page has told. A loop set here is set again by the page a moment later,
//! at the place the page worked out: the same beat with Quantize on, a few milliseconds off
//! without it, and no jump either way, since only the loop's ends move.

use crate::audio::mixer::{Command, MixValues};
use crate::commands::Message;
use std::collections::HashMap;

/// One turn of a platter is about this many seconds of a 33⅓ record (`controller.ts`).
const SECONDS_PER_TURN: f64 = 1.8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Volume(usize), Gain(usize), EqHigh(usize), EqMid(usize), EqLow(usize), Filter(usize),
    Crossfader, Master, HeadsetVolume, HeadsetMix,
    JogTouch(usize), JogTurn(usize),
    Play(usize), Cue(usize), Tempo(usize),
    /// A pad, 0 to 7, doing what the tab on screen says: a jump to a hot cue that is set, or a loop.
    Pad(usize, usize),
    /// A pad of the hardware's own Loop mode.
    LoopPad(usize, usize),
    Loop(usize), LoopHalf(usize), LoopDouble(usize), LoopIn(usize), LoopOut(usize),
    /// By this many beats, from where the deck is.
    Jump(usize, i32),
    JogBend(usize), HeadsetCue(usize),
}

/// What the hardware's Jump pads jump by, in beats (`pads.ts`), and the Loop tab's sizes.
const JUMP_BEATS: [i32; 8] = [-32, -16, -4, -1, 1, 4, 16, 32];
const LOOP_SIZES: [f64; 6] = [1.0, 2.0, 4.0, 8.0, 16.0, 32.0];
/// A tick of a free platter bends the tempo by this much (`controller.ts`).
const BEND_PER_TICK: f64 = 0.004;

/// What only the moment knows: where each deck is heard to be, and the platter's ticks a turn.
pub struct Now {
    pub positions: [f64; 2],
    pub jog_ticks: f64,
}

impl Action {
    /// The console's own names: `volume:0` is deck A's, `crossfader` the mixer's.
    fn parse(key: &str) -> Option<Self> {
        let (id, deck) = match key.split_once(':') {
            Some((id, deck)) => (id, Some(deck.parse::<usize>().ok().filter(|d| *d < 2)?)),
            None => (key, None),
        };
        Some(match (id, deck) {
            ("volume", Some(d)) => Self::Volume(d), ("gain", Some(d)) => Self::Gain(d),
            ("eqHigh", Some(d)) => Self::EqHigh(d), ("eqMid", Some(d)) => Self::EqMid(d), ("eqLow", Some(d)) => Self::EqLow(d),
            ("loop", Some(d)) => Self::Loop(d), ("loopHalf", Some(d)) => Self::LoopHalf(d), ("loopDouble", Some(d)) => Self::LoopDouble(d),
            ("loopIn", Some(d)) => Self::LoopIn(d), ("loopOut", Some(d)) => Self::LoopOut(d),
            ("jumpBack", Some(d)) => Self::Jump(d, -4), ("jumpForward", Some(d)) => Self::Jump(d, 4),
            ("jogBend", Some(d)) => Self::JogBend(d), ("headsetCue", Some(d)) => Self::HeadsetCue(d),
            ("play", Some(d)) => Self::Play(d), ("cue", Some(d)) => Self::Cue(d), ("tempo", Some(d)) => Self::Tempo(d),
            (pad, Some(d)) if pad.len() == 4 && pad.starts_with("pad") && matches!(pad.as_bytes()[3], b'1'..=b'8') => Self::Pad(d, (pad.as_bytes()[3] - b'1') as usize),
            ("filter", Some(d)) => Self::Filter(d), ("jogTouch", Some(d)) => Self::JogTouch(d), ("jogTurn", Some(d)) => Self::JogTurn(d),
            ("crossfader", None) => Self::Crossfader, ("master", None) => Self::Master,
            ("headsetVolume", None) => Self::HeadsetVolume, ("headsetMix", None) => Self::HeadsetMix,
            _ => return None,
        })
    }
}

/// One line of the controller's map, as the page keeps it: status and data byte, the low byte of
/// a 14-bit fader, an encoder's way of counting, inverted or not, and what it does.
#[derive(serde::Deserialize)]
pub struct Binding {
    s: u8,
    n: u8,
    #[serde(default)]
    l: Option<u8>,
    #[serde(default)]
    r: Option<String>,
    #[serde(default)]
    i: Option<u8>,
    key: String,
}

struct Route { action: Action, coarse: (u8, u8), fine: bool, has_fine: bool, inverted: bool, relative: Relative }

#[derive(Clone, Copy)]
enum Relative { Auto, Center, Twos }

/// Hardware whose pads have modes of their own: each deck's pad status, and the first note of
/// its Hot Cue mode. `shift_note`: Shift moves a pad to the upper eight notes.
#[derive(serde::Deserialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub struct Pads {
    status: [u8; 2],
    cues: u8,
    /// The first notes of its Loop and Jump modes, where it has them.
    #[serde(default, rename = "loop")]
    loops: Option<u8>,
    #[serde(default)]
    jump: Option<u8>,
    #[serde(default)]
    shift_note: bool,
}

/// What one input's messages do without asking the page. Empty until the page sends the map.
#[derive(Default)]
pub struct Routes {
    table: HashMap<(u8, u8), Route>,
    high: HashMap<(u8, u8), u8>,
    jog_ticks: f64,
    pads: Option<Pads>,
}

impl Routes {
    pub fn new(bindings: Vec<Binding>, jog_ticks: f64, pads: Option<Pads>) -> Self {
        let mut table = HashMap::new();
        for binding in bindings {
            let Some(action) = Action::parse(&binding.key) else { continue };
            let relative = match binding.r.as_deref() { Some("center") => Relative::Center, Some("twos") => Relative::Twos, _ => Relative::Auto };
            let coarse = (binding.s, binding.n);
            let route = |fine| Route { action, coarse, fine, has_fine: binding.l.is_some(), inverted: binding.i == Some(1), relative };
            table.insert(coarse, route(false));
            if let Some(low) = binding.l { table.insert((binding.s, low), route(true)); }
        }
        Self { table, high: HashMap::new(), jog_ticks: if jog_ticks > 0.0 { jog_ticks } else { 720.0 }, pads }
    }

    /// A message this input acts on itself: the action, and a fader's place in 0..1, a platter's
    /// turn in seconds of record, or 1 and 0 for a hand on and off the platter.
    pub fn jog_ticks(&self) -> f64 { self.jog_ticks }

    pub fn read(&mut self, bytes: &[u8]) -> Option<(Action, f64)> {
        let (mut status, number, mut value) = (*bytes.first()?, *bytes.get(1)?, bytes.get(2).copied().unwrap_or(0));
        if (0x80..0x90).contains(&status) { status += 0x10; value = 0; }
        if !matches!(status & 0xF0, 0x90 | 0xB0) { return None; }
        // The hardware's Hot Cue pads, as `padLayer` in controller.ts reads them: a plain press.
        if let Some(pads) = self.pads {
            if let Some(deck) = pads.status.iter().position(|s| *s == status) {
                if value == 0 || (pads.shift_note && number & 0x08 != 0) { return None; }
                let (mode, pad) = (number & 0xF0, (number & 0x07) as usize);
                let action = if Some(mode) == pads.jump { Action::Jump(deck, JUMP_BEATS[pad]) }
                    else if mode == pads.cues { Action::Pad(deck, pad) }
                    else if Some(mode) == pads.loops { Action::LoopPad(deck, pad) }
                    else { return None };
                return Some((action, 1.0));
            }
        }
        let route = self.table.get(&(status, number))?;
        Some((route.action, match route.action {
            // A button acts when it goes down; its release is nothing.
            Action::Play(_) | Action::Cue(_) | Action::Pad(..) | Action::LoopPad(..) | Action::Loop(_) | Action::LoopHalf(_) | Action::LoopDouble(_)
            | Action::LoopIn(_) | Action::LoopOut(_) | Action::Jump(..) | Action::HeadsetCue(_) => if value > 0 { 1.0 } else { return None },
            Action::JogTouch(_) => if value > 0 { 1.0 } else { 0.0 },
            Action::JogTurn(_) | Action::JogBend(_) => {
                let value = value as i32;
                let centre = matches!(route.relative, Relative::Center) || (matches!(route.relative, Relative::Auto) && (44..=84).contains(&value));
                let ticks = if centre { value - 64 } else if value >= 64 { value - 128 } else { value };
                ticks as f64 / self.jog_ticks * SECONDS_PER_TURN
            }
            _ => {
                let amount = if !route.has_fine { value as f64 / 127.0 }
                    else if route.fine { (((*self.high.get(&route.coarse).unwrap_or(&0) as u32) << 7) | value as u32) as f64 / 16383.0 }
                    else { self.high.insert(route.coarse, value); value as f64 / 127.0 };
                if route.inverted { 1.0 - amount } else { amount }
            }
        }))
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Curve { #[default] Smooth, Linear, Cut }

/// A knob's travel has a dead spot at the middle, so a centred knob really is centred (`actions.ts`).
fn centered(value: f64) -> f64 { if (value - 0.5).abs() < 0.012 { 0.0 } else { value * 2.0 - 1.0 } }
/// An EQ knob in -1..1 as decibels: a full cut on the left, 6 dB on the right (`applyMix`).
fn eq_db(v: f64) -> f32 { (if v <= -1.0 { -40.0 } else if v < 0.0 { v * 26.0 } else { v * 6.0 }) as f32 }

/// The parts of a deck's channel strip that a single control turns.
#[derive(Clone, Copy)]
enum Part { Trim, High, Mid, Low, Filter, Channel }

/// What the engine was told for a press, to know the page's echo of it by.
#[derive(Clone, Copy, Debug)]
enum Did { Play, Pause, Seek(f64) }

/// What the page has told about a deck, and what was last done to it from the hardware.
#[derive(Default)]
#[derive(Clone, Copy, PartialEq)]
struct Looped { start: f64, end: f64, beats: Option<f64> }

#[derive(Clone, Copy, Default, PartialEq)]
enum PadMode { #[default] Other, Cues, Loop }

#[derive(Default)]
struct Facts {
    ready: bool,
    pad_mode: PadMode,
    vinyl: bool,
    quant: bool,
    bpm: Option<f64>,
    /// The beat grid, in milliseconds.
    beats: Vec<f64>,
    looped: Option<Looped>,
    loop_size: f64,
    loop_in: Option<f64>,
    loop_moved: u64,
    pfl: bool,
    pfl_moved: u64,
    cue: f64,
    hot_cues: [Option<f64>; 8],
    playing: bool,
    seq: u64,
    transport_moved: u64,
    done: Vec<Did>,
    /// What the rate is made of: the tempo fader's reach in percent and where it stands (`base`,
    /// 1 at the middle), the platter's nudge, the beat lock's correction, what a brake or the speed
    /// effect multiplies it by, and Key lock. From the page's last rate, and from the hardware.
    tempo_range: Option<f64>,
    base: f64,
    nudge: f64,
    correction: f64,
    scale: f64,
    lock: bool,
    base_moved: u64,
    nudge_moved: u64,
}

impl Facts {
    fn rate(&self) -> f64 { ((self.base + self.nudge + self.correction) * self.scale).clamp(0.07, 4.0) }
    fn beat(&self) -> f64 { self.bpm.filter(|bpm| *bpm > 0.0).map_or(0.5, |bpm| 60.0 / bpm) }

    /// With Quantize on, the nearest beat (`nearestBeatMs`).
    fn snap(&self, seconds: f64) -> f64 {
        if !self.quant || self.beats.is_empty() { return seconds; }
        let ms = seconds * 1000.0;
        let after = self.beats.partition_point(|beat| *beat <= ms);
        let nearest = if after == 0 { self.beats[0] } else if after == self.beats.len() { self.beats[after - 1] }
            else if ms - self.beats[after - 1] <= self.beats[after] - ms { self.beats[after - 1] } else { self.beats[after] };
        nearest / 1000.0
    }

    fn set_loop(&mut self, deck: usize, id: u64, looped: Option<Looped>) -> Vec<Command> {
        self.looped = looped;
        self.loop_moved = id;
        vec![Command::Loop(deck, looped.map(|l| (l.start, l.end)))]
    }

    /// The Loop tab's pads: six sizes, then half and double (`pressPad`).
    fn loop_pad(&mut self, deck: usize, id: u64, pad: usize, position: f64) -> Vec<Command> {
        if let Some(beats) = LOOP_SIZES.get(pad).copied() {
            if !self.ready { return Vec::new(); }
            if self.looped.is_some_and(|l| l.beats == Some(beats)) {
                self.loop_in = None;
                return self.set_loop(deck, id, None);
            }
            let start = self.looped.map_or_else(|| self.snap(position), |l| l.start);
            return self.set_loop(deck, id, Some(Looped { start, end: start + beats * self.beat(), beats: Some(beats) }));
        }
        let Some(looped) = self.looped else { return Vec::new() };
        let factor = if pad == 6 { 0.5 } else { 2.0 };
        let length = ((looped.end - looped.start) * factor).clamp(0.02, 120.0);
        self.set_loop(deck, id, Some(Looped { start: looped.start, end: looped.start + length, beats: looped.beats.map(|b| b * factor) }))
    }
}

#[derive(Default)]
struct Platter {
    /// A hand is on it, as the hardware says.
    touched: bool,
    /// The deck is following a hand (the page started it).
    following: bool,
    /// Where the page put the hand down, and how far the platter has turned under it since.
    base: f64,
    turned: f64,
    moved: u64,
}

pub struct Desk {
    mix: [MixValues; 2],
    mix_moved: [[u64; 6]; 2],
    bass_held: [bool; 2],
    fader_moved: u64,
    curve: Curve,
    master_moved: u64,
    headset_volume_moved: u64,
    headset_mix_moved: u64,
    platters: [Platter; 2],
    decks: [Facts; 2],
}

impl Default for Desk {
    fn default() -> Self {
        let flat = MixValues { trim: 1.0, high_db: 0.0, mid_db: 0.0, low_db: 0.0, lowpass: 20_000.0, highpass: 10.0, channel: 0.7225 };
        Self {
            mix: [flat; 2], mix_moved: [[0; 6]; 2], bass_held: [false; 2], fader_moved: 0, curve: Curve::Smooth,
            master_moved: 0, headset_volume_moved: 0, headset_mix_moved: 0, platters: Default::default(), decks: Default::default(),
        }
    }
}

impl Desk {
    /// Play, Pause or a Seek from the page. Dropped when it is the echo of a press already carried
    /// out here (`during` is that press), or older than one; the deck then only takes the page's
    /// count (`seq`), so its reports are still the ones the page is waiting for.
    fn transport(&mut self, deck: usize, seq: u64, did: Did, seen: u64, during: u64, message: Message) -> Vec<Message> {
        let facts = &mut self.decks[deck];
        facts.seq = facts.seq.max(seq);
        let same = |a: &Did| match (a, did) { (Did::Play, Did::Play) | (Did::Pause, Did::Pause) => true, (Did::Seek(a), Did::Seek(b)) => (a - b).abs() < 0.06, _ => false };
        let echo = during != 0 && during == facts.transport_moved && facts.done.iter().position(same).map(|at| facts.done.remove(at)).is_some();
        if echo || facts.transport_moved > seen {
            return vec![if facts.playing { Message::Play { deck, seq: facts.seq } } else { Message::Pause { deck, seq: facts.seq } }];
        }
        match did { Did::Play => facts.playing = true, Did::Pause => facts.playing = false, Did::Seek(_) => {} }
        vec![message]
    }

    /// What the page asks for, with the hardware's newer moves kept: the messages to carry out.
    /// `during`: the controller message the page was handling when it asked, or 0.
    pub fn page(&mut self, message: Message, seen: u64, during: u64) -> Vec<Message> {
        match message {
            Message::Play { deck, seq } if deck < 2 => self.transport(deck, seq, Did::Play, seen, during, Message::Play { deck, seq }),
            Message::Pause { deck, seq } if deck < 2 => self.transport(deck, seq, Did::Pause, seen, during, Message::Pause { deck, seq }),
            Message::Seek { deck, seconds, seq } if deck < 2 => self.transport(deck, seq, Did::Seek(seconds), seen, during, Message::Seek { deck, seconds, seq }),
            Message::DeckInfo { deck, ready, pad_mode, cue, hot_cues, vinyl, quant, bpm, loop_size, loop_in } => {
                if let Some(facts) = self.decks.get_mut(deck) {
                    facts.ready = ready; facts.cue = cue; facts.vinyl = vinyl; facts.quant = quant; facts.bpm = bpm;
                    facts.pad_mode = match pad_mode.as_str() { "cues" => PadMode::Cues, "loop" => PadMode::Loop, _ => PadMode::Other };
                    facts.hot_cues = std::array::from_fn(|i| hot_cues.get(i).copied().flatten());
                    // A loop button pressed since the page last looked has the newer size and In point.
                    if facts.loop_moved <= seen { facts.loop_size = loop_size; facts.loop_in = loop_in; }
                }
                Vec::new()
            }
            Message::Grid { deck, beats } => {
                if let Some(facts) = self.decks.get_mut(deck) { facts.beats = beats; }
                Vec::new()
            }
            Message::Loop { deck, start, end, beats } if deck < 2 => {
                let facts = &mut self.decks[deck];
                if facts.loop_moved > seen { return Vec::new(); }
                facts.looped = start.zip(end).map(|(start, end)| Looped { start, end, beats });
                vec![Message::Loop { deck, start, end, beats }]
            }
            Message::CueSend { deck, gain } if deck < 2 => {
                let facts = &mut self.decks[deck];
                if facts.pfl_moved > seen { return Vec::new(); }
                facts.pfl = gain > 0.0;
                vec![Message::CueSend { deck, gain }]
            }
            Message::Attach { deck, seq } if deck < 2 => {
                self.decks[deck].seq = seq;
                vec![Message::Attach { deck, seq }]
            }
            Message::Unload { deck } if deck < 2 => {
                let facts = &mut self.decks[deck];
                facts.ready = false; facts.playing = false; facts.hot_cues = [None; 8]; facts.done.clear();
                facts.beats.clear(); facts.looped = None; facts.loop_in = None;
                vec![Message::Unload { deck }]
            }
            Message::Rate { deck, mut rate, mut key_lock, tempo_range, base, nudge, correction, scale, lock } if deck < 2 => {
                let facts = &mut self.decks[deck];
                if let (Some(range), Some(base), Some(nudge), Some(correction), Some(scale), Some(lock)) = (tempo_range, base, nudge, correction, scale, lock) {
                    facts.tempo_range = Some(range); facts.correction = correction; facts.scale = scale; facts.lock = lock;
                    // The fader and the platter keep what the hardware last gave them; the rest is the page's.
                    let (fader, platter) = (facts.base_moved <= seen, facts.nudge_moved <= seen);
                    if fader { facts.base = base; }
                    if platter { facts.nudge = nudge; }
                    if !fader || !platter { rate = facts.rate(); key_lock = facts.lock && facts.scale == 1.0; }
                }
                vec![Message::Rate { deck, rate, key_lock, tempo_range, base, nudge, correction, scale, lock }]
            }
            Message::Mix { deck, trim, high_db, mid_db, low_db, lowpass, highpass, channel, bass_held } if deck < 2 => {
                self.bass_held[deck] = bass_held;
                let (held, moved) = (&mut self.mix[deck], &self.mix_moved[deck]);
                let page = |part: Part| moved[part as usize] <= seen;
                if page(Part::Trim) { held.trim = trim; }
                if page(Part::High) { held.high_db = high_db; }
                if page(Part::Mid) { held.mid_db = mid_db; }
                if page(Part::Low) { held.low_db = low_db; }
                if page(Part::Filter) { held.lowpass = lowpass; held.highpass = highpass; }
                if page(Part::Channel) { held.channel = channel; }
                let m = *held;
                vec![Message::Mix { deck, trim: m.trim, high_db: m.high_db, mid_db: m.mid_db, low_db: m.low_db, lowpass: m.lowpass, highpass: m.highpass, channel: m.channel, bass_held }]
            }
            Message::FaderCurve { curve } => {
                self.curve = match curve.as_str() { "linear" => Curve::Linear, "cut" => Curve::Cut, _ => Curve::Smooth };
                Vec::new()
            }
            Message::Output { .. } if self.fader_moved > seen => Vec::new(),
            Message::Volume { .. } if self.master_moved > seen => Vec::new(),
            Message::HeadsetVolume { .. } if self.headset_volume_moved > seen => Vec::new(),
            Message::HeadsetMix { .. } if self.headset_mix_moved > seen => Vec::new(),
            Message::ScrubStart { deck, seconds } if deck < 2 => {
                let platter = &mut self.platters[deck];
                platter.following = true;
                platter.base = seconds;
                // Turns that came in before the page had put the hand down are not lost.
                let ahead = platter.touched && platter.turned != 0.0;
                let target = platter.base + platter.turned;
                let mut out = vec![Message::ScrubStart { deck, seconds }];
                if ahead { out.push(Message::ScrubMove { deck, seconds: target }); }
                out
            }
            Message::ScrubMove { deck, seconds } if deck < 2 => {
                let platter = &mut self.platters[deck];
                if platter.moved > seen { return Vec::new(); }
                // The page has caught up with the platter: its place is the one both go on from.
                platter.base = seconds - if platter.touched { platter.turned } else { 0.0 };
                vec![Message::ScrubMove { deck, seconds }]
            }
            Message::ScrubEnd { deck, seq } if deck < 2 => {
                self.decks[deck].seq = self.decks[deck].seq.max(seq);
                self.platters[deck].following = false;
                vec![Message::ScrubEnd { deck, seq }]
            }
            other => vec![other],
        }
    }

    /// A free platter: the tempo leans with the turn. The page lets go of it when the turning stops.
    fn bend(&mut self, deck: usize, id: u64, seconds: f64, now: &Now) -> Vec<Command> {
        let facts = &mut self.decks[deck];
        if facts.tempo_range.is_none() { return Vec::new(); }
        let ticks = seconds * now.jog_ticks / SECONDS_PER_TURN;
        facts.nudge = (ticks * BEND_PER_TICK).clamp(-0.2, 0.2);
        facts.nudge_moved = id;
        vec![Command::Rate(deck, facts.rate(), facts.lock && facts.scale == 1.0)]
    }

    fn strip(&mut self, id: u64, deck: usize, part: Part, set: impl FnOnce(&mut MixValues)) -> Vec<Command> {
        set(&mut self.mix[deck]);
        self.mix_moved[deck][part as usize] = id;
        vec![Command::Mix(deck, self.mix[deck])]
    }

    /// A control moved on the hardware (message number `id`): what the engine does about it, now.
    pub fn hardware(&mut self, id: u64, action: Action, amount: f64, now: &Now) -> Vec<Command> {
        match action {
            Action::Volume(d) => self.strip(id, d, Part::Channel, |m| m.channel = (amount * amount) as f32),
            Action::Gain(d) => self.strip(id, d, Part::Trim, |m| m.trim = 10f64.powf(centered(amount) * 12.0 / 20.0) as f32),
            Action::EqHigh(d) => self.strip(id, d, Part::High, |m| m.high_db = eq_db(centered(amount))),
            Action::EqMid(d) => self.strip(id, d, Part::Mid, |m| m.mid_db = eq_db(centered(amount))),
            // While AutoMix swaps the bass it holds the level: the knob is only remembered, by the page.
            Action::EqLow(d) if self.bass_held[d] => Vec::new(),
            Action::EqLow(d) => self.strip(id, d, Part::Low, |m| m.low_db = eq_db(centered(amount))),
            Action::Filter(d) => self.strip(id, d, Part::Filter, |m| {
                let x = centered(amount);
                let x = if x.abs() < 0.02 { 0.0 } else { x };
                m.lowpass = if x < 0.0 { (20_000.0 * (200.0f64 / 20_000.0).powf(-x)) as f32 } else { 20_000.0 };
                m.highpass = if x > 0.0 { (10.0 * (8000.0f64 / 10.0).powf(x)) as f32 } else { 10.0 };
            }),
            Action::Crossfader => {
                self.fader_moved = id;
                let p = (centered(amount).clamp(-1.0, 1.0) + 1.0) / 2.0;
                let (a, b) = match self.curve {
                    Curve::Linear => (1.0 - p, p),
                    Curve::Cut => (((1.0 - p) * 12.0).min(1.0), (p * 12.0).min(1.0)),
                    Curve::Smooth => ((p * std::f64::consts::FRAC_PI_2).cos(), (p * std::f64::consts::FRAC_PI_2).sin()),
                };
                vec![Command::Output(0, a as f32), Command::Output(1, b as f32)]
            }
            Action::Master => { self.master_moved = id; vec![Command::Volume((amount * amount) as f32)] }
            Action::HeadsetVolume => { self.headset_volume_moved = id; vec![Command::HeadsetVolume((amount * amount) as f32)] }
            Action::HeadsetMix => {
                self.headset_mix_moved = id;
                let turn = amount * std::f64::consts::FRAC_PI_2;
                vec![Command::HeadsetMix(turn.cos() as f32, turn.sin() as f32)]
            }
            Action::Play(d) | Action::Cue(d) | Action::Pad(d, _) | Action::Jump(d, _) | Action::Loop(d) | Action::LoopIn(d) if !self.decks[d].ready => Vec::new(),
            Action::Play(d) => {
                let facts = &mut self.decks[d];
                facts.playing = !facts.playing;
                facts.transport_moved = id;
                facts.done = vec![if facts.playing { Did::Play } else { Did::Pause }];
                vec![if facts.playing { Command::Play(d, facts.seq) } else { Command::Pause(d, facts.seq) }]
            }
            // Playing: back to the cue and stop. Stopped, Cue only moves the cue: the page's, and silent.
            Action::Cue(d) => {
                let facts = &mut self.decks[d];
                if !facts.playing { return Vec::new(); }
                facts.playing = false;
                facts.transport_moved = id;
                facts.done = vec![Did::Pause, Did::Seek(facts.cue)];
                vec![Command::Pause(d, facts.seq), Command::Seek(d, facts.cue, facts.seq)]
            }
            Action::Pad(d, pad) if self.decks[d].pad_mode == PadMode::Loop => self.decks[d].loop_pad(d, id, pad, now.positions[d]),
            Action::LoopPad(d, pad) => self.decks[d].loop_pad(d, id, pad, now.positions[d]),
            // The deck's loop button: on at the current size from here, or off.
            Action::Loop(d) => {
                let facts = &mut self.decks[d];
                if facts.looped.is_some() {
                    facts.loop_in = None;
                    return facts.set_loop(d, id, None);
                }
                let start = facts.snap(now.positions[d]);
                facts.set_loop(d, id, Some(Looped { start, end: start + facts.loop_size * facts.beat(), beats: Some(facts.loop_size) }))
            }
            Action::LoopHalf(d) | Action::LoopDouble(d) => {
                let facts = &mut self.decks[d];
                let size = (facts.loop_size * if matches!(action, Action::LoopHalf(_)) { 0.5 } else { 2.0 }).clamp(1.0 / 16.0, 64.0);
                if size == facts.loop_size || facts.loop_size == 0.0 { return Vec::new(); }
                facts.loop_size = size;
                facts.loop_moved = id;
                let Some(looped) = facts.looped else { return Vec::new() };
                facts.set_loop(d, id, Some(Looped { start: looped.start, end: looped.start + size * facts.beat(), beats: Some(size) }))
            }
            Action::LoopIn(d) => {
                let facts = &mut self.decks[d];
                facts.loop_in = Some(facts.snap(now.positions[d]));
                facts.set_loop(d, id, None)
            }
            Action::LoopOut(d) => {
                let facts = &mut self.decks[d];
                let Some(start) = facts.loop_in.or(facts.looped.map(|l| l.start)) else { return Vec::new() };
                let end = facts.snap(now.positions[d]);
                if end - start < 0.02 { return Vec::new(); }
                facts.loop_in = None;
                facts.set_loop(d, id, Some(Looped { start, end, beats: None }))
            }
            // Whole beats from where the deck is, so a playing mix stays in phase.
            Action::Jump(d, beats) => {
                let facts = &mut self.decks[d];
                let by = beats as f64 * facts.beat();
                facts.transport_moved = id;
                facts.done = vec![Did::Seek((now.positions[d] + by).max(0.0))];
                vec![Command::SeekBy(d, by, facts.seq)]
            }
            Action::HeadsetCue(d) => {
                let facts = &mut self.decks[d];
                facts.pfl = !facts.pfl;
                facts.pfl_moved = id;
                vec![Command::CueSend(d, if facts.pfl { 1.0 } else { 0.0 })]
            }
            // A hot cue that is set, with the Hot Cue tab on screen: there, playing.
            Action::Pad(d, pad) => {
                let facts = &mut self.decks[d];
                let Some(at) = facts.hot_cues.get(pad).copied().flatten().filter(|_| facts.pad_mode == PadMode::Cues) else { return Vec::new() };
                facts.transport_moved = id;
                facts.done = vec![Did::Seek(at)];
                let mut commands = vec![Command::Seek(d, at, facts.seq)];
                if !facts.playing {
                    facts.playing = true;
                    facts.done.push(Did::Play);
                    commands.push(Command::Play(d, facts.seq));
                }
                commands
            }
            Action::Tempo(d) => {
                let facts = &mut self.decks[d];
                let Some(range) = facts.tempo_range else { return Vec::new() };
                facts.base_moved = id;
                facts.base = 1.0 + centered(amount) * range / 100.0;
                vec![Command::Rate(d, facts.rate(), facts.lock && facts.scale == 1.0)]
            }
            Action::JogBend(d) => self.bend(d, id, amount, now),
            Action::JogTouch(d) => {
                // VINYL off: the platter's top only bends the tempo, like a CDJ's jog side.
                if !self.decks[d].vinyl { return Vec::new(); }
                let platter = &mut self.platters[d];
                platter.touched = amount > 0.0;
                // A new touch waits for the page to put the hand down where the record is.
                if platter.touched { platter.turned = 0.0; platter.following = false; }
                Vec::new()
            }
            Action::JogTurn(d) => {
                let platter = &mut self.platters[d];
                // Not held, a turn nudges the tempo for as long as it goes on.
                if !platter.touched { return self.bend(d, id, amount, now); }
                platter.turned += amount;
                if !platter.following { return Vec::new(); }
                platter.moved = id;
                vec![Command::ScrubMove(d, platter.base + platter.turned)]
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Now = Now { positions: [10.0, 0.0], jog_ticks: 720.0 };

    fn mix(deck: usize, channel: f32, high_db: f32) -> Message {
        Message::Mix { deck, trim: 1.0, high_db, mid_db: 0.0, low_db: 0.0, lowpass: 20_000.0, highpass: 10.0, channel, bass_held: false }
    }
    fn channel_of(messages: &[Message]) -> (f32, f32) {
        match messages { [Message::Mix { channel, high_db, .. }] => (*channel, *high_db), _ => panic!("one mix expected") }
    }

    #[test]
    fn a_fader_moved_on_the_hardware_outlives_the_pages_older_picture_of_it() {
        let mut desk = Desk::default();
        let commands = desk.hardware(7, Action::Volume(0), 0.5, &NOW);
        assert!(matches!(commands[..], [Command::Mix(0, MixValues { channel, .. })] if (channel - 0.25).abs() < 1e-6));
        // The page turns the high EQ before it has seen message 7: the EQ is taken, the volume is not.
        let (channel, high) = channel_of(&desk.page(mix(0, 0.9, -3.0), 6, 0));
        assert!((channel - 0.25).abs() < 1e-6 && high == -3.0, "{channel} {high}");
        // Having seen it, the page's volume is the newer one (a reset on screen, say).
        assert_eq!(channel_of(&desk.page(mix(0, 0.9, -3.0), 7, 0)).0, 0.9);
        // The other deck was never touched on the hardware.
        assert_eq!(channel_of(&desk.page(mix(1, 0.4, 0.0), 0, 0)).0, 0.4);
    }

    #[test]
    fn knobs_follow_the_consoles_curves() {
        let mut desk = Desk::default();
        let strip = |commands: Vec<Command>| match commands.into_iter().next() { Some(Command::Mix(_, m)) => m, _ => panic!("mix expected") };
        assert_eq!(strip(desk.hardware(1, Action::EqLow(0), 0.0, &NOW)).low_db, -40.0);
        assert_eq!(strip(desk.hardware(2, Action::EqLow(0), 0.5, &NOW)).low_db, 0.0);
        assert!((strip(desk.hardware(3, Action::EqHigh(0), 1.0, &NOW)).high_db - 6.0).abs() < 1e-5);
        assert!((strip(desk.hardware(4, Action::Gain(0), 1.0, &NOW)).trim - 3.981).abs() < 1e-3);
        let low = strip(desk.hardware(5, Action::Filter(0), 0.0, &NOW));
        assert!((low.lowpass - 200.0).abs() < 0.5 && low.highpass == 10.0);
        let high = strip(desk.hardware(6, Action::Filter(0), 1.0, &NOW));
        assert!((high.highpass - 8000.0).abs() < 1.0 && high.lowpass == 20_000.0);
        // AutoMix holds the bass: the knob does not reach the sound.
        desk.page(Message::Mix { deck: 1, trim: 1.0, high_db: 0.0, mid_db: 0.0, low_db: -40.0, lowpass: 20_000.0, highpass: 10.0, channel: 1.0, bass_held: true }, 6, 0);
        assert!(desk.hardware(7, Action::EqLow(1), 1.0, &NOW).is_empty());
    }

    #[test]
    fn crossfader_uses_the_curve_and_ignores_a_mix_still_gliding_on_the_page() {
        let mut desk = Desk::default();
        desk.page(Message::FaderCurve { curve: "cut".into() }, 0, 0);
        assert!(matches!(desk.hardware(3, Action::Crossfader, 1.0, &NOW)[..], [Command::Output(0, a), Command::Output(1, b)] if a == 0.0 && b == 1.0));
        assert!(desk.page(Message::Output { deck: 0, gain: 0.7 }, 2, 0).is_empty());
        assert_eq!(desk.page(Message::Output { deck: 0, gain: 0.7 }, 3, 0).len(), 1);
    }

    #[test]
    fn platter_turns_reach_the_deck_at_once_and_none_are_lost_before_the_page_starts() {
        let mut desk = Desk::default();
        desk.page(info(0, "cues"), 0, 0);
        // Free platter, and the page has not said what the rate is made of: the bend is the page's.
        assert!(desk.hardware(1, Action::JogTurn(0), 0.01, &NOW).is_empty());
        desk.hardware(2, Action::JogTouch(0), 1.0, &NOW);
        // Two turns before the page has put the hand down.
        assert!(desk.hardware(3, Action::JogTurn(0), 0.01, &NOW).is_empty());
        assert!(desk.hardware(4, Action::JogTurn(0), 0.01, &NOW).is_empty());
        let started = desk.page(Message::ScrubStart { deck: 0, seconds: 10.0 }, 2, 0);
        assert!(matches!(started[..], [Message::ScrubStart { .. }, Message::ScrubMove { seconds, .. }] if (seconds - 10.02).abs() < 1e-9));
        // From here each turn goes straight to the deck.
        assert!(matches!(desk.hardware(5, Action::JogTurn(0), 0.01, &NOW)[..], [Command::ScrubMove(0, s)] if (s - 10.03).abs() < 1e-9));
        // The page's own count of an earlier turn is behind: not sent to the deck.
        assert!(desk.page(Message::ScrubMove { deck: 0, seconds: 10.01 }, 3, 0).is_empty());
        // Caught up, its place is taken, and the next turn goes on from it.
        assert_eq!(desk.page(Message::ScrubMove { deck: 0, seconds: 10.03 }, 5, 0).len(), 1);
        assert!(matches!(desk.hardware(6, Action::JogTurn(0), 0.01, &NOW)[..], [Command::ScrubMove(0, s)] if (s - 10.04).abs() < 1e-9));
        // Hand off: turns are the page's again.
        desk.hardware(7, Action::JogTouch(0), 0.0, &NOW);
        assert!(desk.hardware(8, Action::JogTurn(0), 0.01, &NOW).is_empty());
    }

    #[test]
    fn a_map_reads_faders_fine_faders_encoders_and_note_offs() {
        let bind = |s, n, l, r: Option<&str>, i, key: &str| Binding { s, n, l, r: r.map(str::to_owned), i, key: key.to_owned() };
        let mut routes = Routes::new(vec![
            bind(0xB0, 0x13, None, None, None, "volume:0"),
            bind(0xB1, 0x00, Some(0x20), None, Some(1), "crossfader"),
            bind(0xB0, 0x21, None, Some("twos"), None, "jogTurn:0"),
            bind(0x90, 0x36, None, None, None, "jogTouch:0"),
            bind(0x90, 0x0B, None, None, None, "play:0"),
        ], 720.0, Some(Pads { status: [0x97, 0x99], cues: 0x00, loops: Some(0x60), jump: Some(0x20), shift_note: false }));
        assert_eq!(routes.read(&[0xB0, 0x13, 127]), Some((Action::Volume(0), 1.0)));
        // Coarse then fine byte of a 14-bit fader, inverted.
        assert!(matches!(routes.read(&[0xB1, 0x00, 127]), Some((Action::Crossfader, v)) if v == 0.0));
        assert!(matches!(routes.read(&[0xB1, 0x20, 127]), Some((Action::Crossfader, v)) if v == 0.0));
        assert!(matches!(routes.read(&[0xB0, 0x21, 127]), Some((Action::JogTurn(0), s)) if (s + 1.8 / 720.0).abs() < 1e-12));
        assert_eq!(routes.read(&[0x90, 0x36, 127]), Some((Action::JogTouch(0), 1.0)));
        assert_eq!(routes.read(&[0x80, 0x36, 64]), Some((Action::JogTouch(0), 0.0)));
        // A button acts on the press, not the release.
        assert_eq!(routes.read(&[0x90, 0x0B, 127]), Some((Action::Play(0), 1.0)));
        assert_eq!(routes.read(&[0x90, 0x0B, 0]), None);
        // The hardware's Hot Cue pads: the fourth pad of deck B. Its other pad modes are the page's.
        assert_eq!(routes.read(&[0x99, 0x03, 127]), Some((Action::Pad(1, 3), 1.0)));
        assert_eq!(routes.read(&[0x99, 0x63, 127]), Some((Action::LoopPad(1, 3), 1.0)));
        assert_eq!(routes.read(&[0x99, 0x25, 127]), Some((Action::Jump(1, 4), 1.0)));
        assert_eq!(routes.read(&[0x99, 0x33, 127]), None);
    }

    fn info(deck: usize, pad_mode: &str) -> Message {
        Message::DeckInfo { deck, ready: true, pad_mode: pad_mode.into(), cue: 1.5, hot_cues: vec![Some(30.0), None], vinyl: true, quant: true, bpm: Some(120.0), loop_size: 4.0, loop_in: None }
    }

    fn ready(desk: &mut Desk, deck: usize) {
        desk.page(Message::Attach { deck, seq: 4 }, 0, 0);
        desk.page(info(deck, "cues"), 0, 0);
    }

    #[test]
    fn play_is_carried_out_at_once_and_the_pages_echo_only_brings_its_count() {
        let mut desk = Desk::default();
        // No song: the press is the page's to refuse.
        assert!(desk.hardware(1, Action::Play(0), 1.0, &NOW).is_empty());
        ready(&mut desk, 0);
        assert!(matches!(desk.hardware(9, Action::Play(0), 1.0, &NOW)[..], [Command::Play(0, 4)]));
        // The page handles message 9 and asks for the same: not played twice, its count taken.
        assert!(matches!(desk.page(Message::Play { deck: 0, seq: 5 }, 9, 9)[..], [Message::Play { deck: 0, seq: 5 }]));
        // A click on screen afterwards is no echo.
        assert!(matches!(desk.page(Message::Pause { deck: 0, seq: 6 }, 9, 0)[..], [Message::Pause { deck: 0, seq: 6 }]));
        assert!(matches!(desk.hardware(10, Action::Play(0), 1.0, &NOW)[..], [Command::Play(0, 6)]));
    }

    #[test]
    fn where_the_page_decides_otherwise_the_page_is_followed() {
        let mut desk = Desk::default();
        ready(&mut desk, 0);
        desk.page(Message::Play { deck: 0, seq: 5 }, 0, 0);
        // The song ran out, which only the page knows: here the press pauses, there it plays.
        assert!(matches!(desk.hardware(3, Action::Play(0), 1.0, &NOW)[..], [Command::Pause(0, 5)]));
        assert!(matches!(desk.page(Message::Play { deck: 0, seq: 6 }, 3, 3)[..], [Message::Play { deck: 0, seq: 6 }]));
        assert!(matches!(desk.hardware(4, Action::Play(0), 1.0, &NOW)[..], [Command::Pause(0, 6)]));
    }

    #[test]
    fn cue_and_hot_cues_jump_once_and_older_requests_do_not_undo_them() {
        let mut desk = Desk::default();
        ready(&mut desk, 0);
        // Stopped: the hot cue starts the deck there. The empty pad sets a cue: the page's.
        assert!(matches!(desk.hardware(2, Action::Pad(0, 0), 1.0, &NOW)[..], [Command::Seek(0, at, 4), Command::Play(0, 4)] if at == 30.0));
        assert!(desk.hardware(3, Action::Pad(0, 1), 1.0, &NOW).is_empty());
        // A seek the page asked for before it knew of the press (seen 1) would undo the jump.
        assert!(matches!(desk.page(Message::Seek { deck: 0, seconds: 80.0, seq: 5 }, 1, 0)[..], [Message::Play { seq: 5, .. }]));
        // The echo: seek and play, neither done again.
        assert!(matches!(desk.page(Message::Seek { deck: 0, seconds: 30.0, seq: 6 }, 2, 2)[..], [Message::Play { seq: 6, .. }]));
        assert!(matches!(desk.page(Message::Play { deck: 0, seq: 7 }, 2, 2)[..], [Message::Play { seq: 7, .. }]));
        // Playing: Cue stops at the cue point.
        assert!(matches!(desk.hardware(8, Action::Cue(0), 1.0, &NOW)[..], [Command::Pause(0, 7), Command::Seek(0, at, 7)] if at == 1.5));
        // Stopped, Cue is the page's.
        assert!(desk.hardware(9, Action::Cue(0), 1.0, &NOW).is_empty());
        // Another tab on screen: the pads are not hot cues.
        desk.page(info(0, "sample"), 9, 0);
        assert!(desk.hardware(10, Action::Pad(0, 0), 1.0, &NOW).is_empty());
    }

    #[test]
    fn tempo_fader_sets_the_rate_from_the_parts_the_page_gave() {
        let mut desk = Desk::default();
        // Before the page has said what the fader's reach is, it is the page's.
        assert!(desk.hardware(1, Action::Tempo(0), 1.0, &NOW).is_empty());
        let rate = |rate, seen| Message::Rate { deck: 0, rate, key_lock: true, tempo_range: Some(8.0), base: Some(1.0), nudge: Some(0.0), correction: Some(0.01), scale: Some(1.0), lock: Some(true) };
        assert_eq!(desk.page(rate(1.0, 0), 0, 0).len(), 1);
        assert!(matches!(desk.hardware(5, Action::Tempo(0), 1.0, &NOW)[..], [Command::Rate(0, r, true)] if (r - 1.09).abs() < 1e-9));
        // A beat-lock correction worked out before the page knew of the move keeps the fader's place.
        assert!(matches!(desk.page(rate(1.01, 4), 4, 0)[..], [Message::Rate { rate, .. }] if (rate - 1.09).abs() < 1e-9));
        // A free platter leans on the tempo; the page's own rate, once it has caught up, lets go.
        assert!(matches!(desk.hardware(6, Action::JogTurn(0), 10.0 * 1.8 / 720.0, &NOW)[..], [Command::Rate(0, r, true)] if (r - 1.13).abs() < 1e-9));
        assert!(matches!(desk.page(rate(1.01, 6), 6, 0)[..], [Message::Rate { rate, .. }] if rate == 1.01));
    }

    #[test]
    fn loops_start_on_the_beat_and_follow_the_buttons() {
        let mut desk = Desk::default();
        ready(&mut desk, 0);
        desk.page(Message::Grid { deck: 0, beats: (0..200).map(|i| 100.0 + i as f64 * 500.0).collect() }, 0, 0);
        // The deck is at 10.0 s; the nearest beat is at 10.1.
        assert!(matches!(desk.hardware(1, Action::Loop(0), 1.0, &NOW)[..], [Command::Loop(0, Some((s, e)))] if (s - 10.1).abs() < 1e-9 && (e - 12.1).abs() < 1e-9));
        assert!(matches!(desk.hardware(2, Action::LoopHalf(0), 1.0, &NOW)[..], [Command::Loop(0, Some((_, e)))] if (e - 11.1).abs() < 1e-9));
        // The page's own loop for the first press, worked out before the halving, does not undo it.
        assert!(desk.page(Message::Loop { deck: 0, start: Some(10.1), end: Some(12.1), beats: Some(4.0) }, 1, 1).is_empty());
        assert!(matches!(desk.hardware(3, Action::Loop(0), 1.0, &NOW)[..], [Command::Loop(0, None)]));
        // The Loop tab's pads: a size, the same size again to leave, and the halving pad.
        desk.page(info(0, "loop"), 3, 0);
        assert!(matches!(desk.hardware(4, Action::Pad(0, 0), 1.0, &NOW)[..], [Command::Loop(0, Some((s, e)))] if (e - s - 0.5).abs() < 1e-9));
        assert!(matches!(desk.hardware(5, Action::Pad(0, 6), 1.0, &NOW)[..], [Command::Loop(0, Some((s, e)))] if (e - s - 0.25).abs() < 1e-9));
        assert!(matches!(desk.hardware(6, Action::Pad(0, 0), 1.0, &NOW)[..], [Command::Loop(0, Some(_))]));
        assert!(matches!(desk.hardware(7, Action::Pad(0, 0), 1.0, &NOW)[..], [Command::Loop(0, None)]));
        // In and Out by hand.
        assert!(matches!(desk.hardware(8, Action::LoopIn(0), 1.0, &NOW)[..], [Command::Loop(0, None)]));
        let later = Now { positions: [13.05, 0.0], jog_ticks: 720.0 };
        assert!(matches!(desk.hardware(9, Action::LoopOut(0), 1.0, &later)[..], [Command::Loop(0, Some((s, e)))] if (s - 10.1).abs() < 1e-9 && (e - 13.1).abs() < 1e-9));
    }

    #[test]
    fn a_beat_jump_goes_from_where_the_deck_is_and_the_headset_button_switches() {
        let mut desk = Desk::default();
        ready(&mut desk, 0);
        assert!(matches!(desk.hardware(1, Action::Jump(0, 4), 1.0, &NOW)[..], [Command::SeekBy(0, by, 4)] if by == 2.0));
        // The page's echo lands within a few milliseconds of the same place: not jumped twice.
        assert!(matches!(desk.page(Message::Seek { deck: 0, seconds: 12.01, seq: 5 }, 1, 1)[..], [Message::Pause { seq: 5, .. }]));
        assert!(matches!(desk.hardware(2, Action::HeadsetCue(0), 1.0, &NOW)[..], [Command::CueSend(0, g)] if g == 1.0));
        assert!(desk.page(Message::CueSend { deck: 0, gain: 0.0 }, 1, 0).is_empty());
        assert!(matches!(desk.hardware(3, Action::HeadsetCue(0), 1.0, &NOW)[..], [Command::CueSend(0, g)] if g == 0.0));
    }
}
