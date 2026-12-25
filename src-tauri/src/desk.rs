//! The controller's faders, knobs and platter, acted on here, on the MIDI thread, the moment they
//! move: hand to sound does not wait for the page. The page still gets every message and runs
//! the same logic for what it shows, and still says what it wants the sound to be; this is where
//! the two meet.
//!
//! Every MIDI message has a number, counting up. Each thing the page asks for carries the number
//! of the last message the page had seen when it asked (`seen`). A parameter the hardware has moved
//! since then keeps the hardware's value: the page's is an older picture of the same control.
//! Everything else the page asks for goes through as it is.
//!
//! Play, Cue, a jump to a hot cue, a beat jump and the tempo fader are done here too, from what the
//! page has told about each deck (`Strip`: is a song ready, where its cues are, whether a press
//! means just that now). The page then does the same press itself and asks for the same thing: that
//! echo, marked with the message it came from, is dropped, so a jump is not made twice. Where the
//! page decides otherwise, the page's word is carried out. What makes no jump of its own (loops,
//! the headset buttons, effects) is the page's alone.

use crate::audio::graph::{DeckOp, Id, Op, DECKS};
use crate::commands::Message;
use serde::Deserialize;
use std::collections::HashMap;
use std::f64::consts::FRAC_PI_2;

/// One turn of a platter is about this many seconds of a 33⅓ record (`controller.ts`).
const SECONDS_PER_TURN: f64 = 1.8;
/// A tick of a free platter bends the tempo by this much (`controller.ts`).
const BEND_PER_TICK: f64 = 0.004;
/// How fast a level moves to its new place: as the page's own `ramp`, and its mixer's.
const GLIDE: f32 = 0.012;
const FADE: f32 = 0.008;
/// The graph's parameters, in its order (`graph.rs`).
const GAIN: u8 = 0;
const FREQUENCY: u8 = 0;
const Q: u8 = 2;
const SHELF: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Volume(usize), Gain(usize), EqHigh(usize), EqMid(usize), EqLow(usize), Filter(usize),
    Crossfader, Master, HeadsetVolume, HeadsetMix,
    JogTouch(usize), JogTurn(usize), JogBend(usize),
    Play(usize), Cue(usize), Tempo(usize),
    /// A pad, 0 to 7, doing what the tab on screen says: here only the Cues tab.
    Pad(usize, usize),
    /// A pad of the hardware's own Hot Cue mode, whatever is on screen.
    CuePad(usize, usize),
    /// By this many beats, from where the deck is.
    Jump(usize, f64),
}

/// What only the moment knows: where each deck is heard to be, and the platter's ticks a turn.
pub struct Now {
    pub positions: [f64; DECKS],
    pub jog_ticks: f64,
}

impl Action {
    /// The console's own names: `volume:0` is deck A's, `crossfader` the mixer's.
    fn parse(key: &str) -> Option<Self> {
        let (id, deck) = match key.split_once(':') {
            Some((id, deck)) => (id, Some(deck.parse::<usize>().ok().filter(|d| *d < DECKS)?)),
            None => (key, None),
        };
        Some(match (id, deck) {
            ("volume", Some(d)) => Self::Volume(d), ("gain", Some(d)) => Self::Gain(d),
            ("eqHigh", Some(d)) => Self::EqHigh(d), ("eqMid", Some(d)) => Self::EqMid(d), ("eqLow", Some(d)) => Self::EqLow(d),
            ("filter", Some(d)) => Self::Filter(d), ("tempo", Some(d)) => Self::Tempo(d),
            ("jogTouch", Some(d)) => Self::JogTouch(d), ("jogTurn", Some(d)) => Self::JogTurn(d), ("jogBend", Some(d)) => Self::JogBend(d),
            ("play", Some(d)) => Self::Play(d), ("cue", Some(d)) => Self::Cue(d),
            ("jumpBack", Some(d)) => Self::Jump(d, -4.0), ("jumpForward", Some(d)) => Self::Jump(d, 4.0),
            (pad, Some(d)) if pad.len() == 4 && pad.starts_with("pad") && matches!(pad.as_bytes()[3], b'1'..=b'8') => Self::Pad(d, (pad.as_bytes()[3] - b'1') as usize),
            ("crossfader", None) => Self::Crossfader, ("master", None) => Self::Master,
            ("headsetVolume", None) => Self::HeadsetVolume, ("headsetMix", None) => Self::HeadsetMix,
            _ => return None,
        })
    }
}

/// One line of the controller's map, as the page keeps it: status and data byte, a second status
/// for the same control, the low byte of a 14-bit fader, an encoder's way of counting, inverted or
/// not, and what it does.
#[derive(Deserialize)]
pub struct Binding {
    s: u8,
    n: u8,
    #[serde(default)]
    a: Option<u8>,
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

/// Hardware whose pads have modes of their own, each with its first note (`layers.ts`). `shift_note`:
/// Shift moves a pad to the upper eight notes; other hardware moves it to another status.
#[derive(Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Pads {
    status: [u8; 2],
    #[serde(default)]
    shift_status: Option<[u8; 2]>,
    #[serde(default)]
    shift_note: bool,
    layers: HashMap<u8, Layer>,
}
#[derive(Deserialize, Clone)]
pub struct Bank { job: String, #[serde(default)] sizes: Option<Vec<f64>> }
#[derive(Deserialize, Clone)]
pub struct Layer { #[serde(flatten)] plain: Bank, #[serde(default)] shift: Option<Bank> }

/// What one input's messages do without asking the page. Empty until the page sends the map.
#[derive(Default)]
pub struct Routes {
    table: HashMap<(u8, u8), Route>,
    high: HashMap<(u8, u8), u8>,
    low: HashMap<(u8, u8), u8>,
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
            if let Some(other) = binding.a { table.insert((other, binding.n), route(false)); }
            if let Some(low) = binding.l { table.insert((binding.s, low), route(true)); }
        }
        Self { table, jog_ticks: if jog_ticks > 0.0 { jog_ticks } else { 720.0 }, pads, ..Self::default() }
    }

    pub fn jog_ticks(&self) -> f64 { self.jog_ticks }

    /// A message this input acts on itself: the action, and a fader's place in 0..1, a platter's
    /// turn in seconds of record, or 1 and 0 for a hand on and off the platter.
    pub fn read(&mut self, bytes: &[u8]) -> Option<(Action, f64)> {
        let (mut status, number, mut value) = (*bytes.first()?, *bytes.get(1)?, bytes.get(2).copied().unwrap_or(0));
        if (0x80..0x90).contains(&status) { status += 0x10; value = 0; }
        if !matches!(status & 0xF0, 0x90 | 0xB0) { return None; }
        // The hardware's own pad modes, as `padLayer` in controller.ts reads them.
        if let Some(pads) = &self.pads {
            let plain = pads.status.iter().position(|s| *s == status);
            let shifted = pads.shift_status.and_then(|list| list.iter().position(|s| *s == status));
            if let Some((deck, layer)) = plain.or(shifted).and_then(|deck| Some((deck, pads.layers.get(&(number & 0xF0))?))) {
                let shift = plain.is_none() || (pads.shift_note && number & 0x08 != 0);
                let (bank, pad) = (if shift { layer.shift.as_ref()? } else { &layer.plain }, (number & 0x07) as usize);
                if value == 0 { return None; }
                return match bank.job.as_str() {
                    "cues" => Some((Action::CuePad(deck, pad), 1.0)),
                    "jump" => Some((Action::Jump(deck, *bank.sizes.as_ref()?.get(pad)?), 1.0)),
                    _ => None,
                };
            }
        }
        let route = self.table.get(&(status, number))?;
        Some((route.action, match route.action {
            // A button acts when it goes down; what its release does is the page's.
            Action::Play(_) | Action::Cue(_) | Action::Pad(..) | Action::CuePad(..) | Action::Jump(..) => if value > 0 { 1.0 } else { return None },
            Action::JogTouch(_) => if value > 0 { 1.0 } else { 0.0 },
            Action::JogTurn(_) | Action::JogBend(_) => {
                let value = value as i32;
                let centre = matches!(route.relative, Relative::Center) || (matches!(route.relative, Relative::Auto) && (44..=84).contains(&value));
                let ticks = if centre { value - 64 } else if value >= 64 { value - 128 } else { value };
                ticks as f64 / self.jog_ticks * SECONDS_PER_TURN
            }
            _ => {
                let whole = |high: u8, low: u8| (((high as u32) << 7) | low as u32) as f64 / 16383.0;
                let amount = if !route.has_fine { value as f64 / 127.0 }
                    else if route.fine {
                        self.low.insert(route.coarse, value);
                        whole(self.high.get(&route.coarse).copied().unwrap_or(0), value)
                    } else {
                        // With the low byte it had, not on its own scale: a slow fader would tremble.
                        self.high.insert(route.coarse, value);
                        self.low.get(&route.coarse).map_or(value as f64 / 127.0, |low| whole(value, *low))
                    };
                if route.inverted { 1.0 - amount } else { amount }
            }
        }))
    }
}

/// One deck as the page has it: the nodes its controls turn, the settings that shape them, and
/// what its buttons would do now. Sent whenever any of it changes.
#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Strip {
    deck: usize,
    node: Id,
    trim: Id, high: Id, mid: Id, low: Id, lowpass: Id, highpass: Id,
    /// The channel fader before the effects and after them: one of them is the fader (`post`).
    early: Id, channel: Id, post: bool,
    output: Id,
    /// Which end of the crossfader it is on: -1, 1, or 0 for past it.
    side: i8,
    isolator: bool,
    line: Law,
    /// The filter's peak at full reach, in decibels, and what the XY pad adds to its knob.
    resonance: f64,
    pad_filter: f64,
    /// While AutoMix swaps the bass it holds the level: the knob is only remembered, by the page.
    low_held: bool,
    /// The tempo fader's reach, in percent.
    tempo_range: f64,
    vinyl: bool,
    ready: bool,
    /// Play means just that now: no other deck to come in with, nothing to start over.
    plain: bool,
    cue: f64,
    /// The bank's hot cues; whether the Cues tab is up; whether one starts a stopped deck.
    hot_cues: [Option<f64>; 8],
    cue_tab: bool,
    play_on_cue: bool,
    /// Cues land where they are, or in step with the beat; the page's own when it is neither.
    snap: Option<bool>,
    /// Seconds a beat lasts.
    beat: f64,
}

/// The mixer's shared part.
#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Console {
    master: Id, headset_out: Id, headset_cue: Id, headset_master: Id,
    /// The mix's headroom, as a factor.
    headroom: f64,
    curve: Law,
    inverted: bool,
}

/// How a fader's way becomes a level.
#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Law { #[default] Default, Linear, Power, Dipped, Cut }

/// `crossfaderGains` in `music.ts`.
fn crossfade(x: f64, law: Law) -> (f64, f64) {
    let p = (x.clamp(-1.0, 1.0) + 1.0) / 2.0;
    match law {
        Law::Default => ((2.0 - 2.0 * p).min(1.0), (2.0 * p).min(1.0)),
        Law::Linear => (1.0 - p, p),
        Law::Cut => (((1.0 - p) * 12.0).min(1.0), (p * 12.0).min(1.0)),
        Law::Dipped => ((1.0 - p).powi(2), p * p),
        Law::Power => ((p * FRAC_PI_2).cos(), (p * FRAC_PI_2).sin()),
    }
}

/// A knob's travel has a dead spot at the middle, so a centred knob really is centred (`actions.ts`).
fn centered(value: f64) -> f64 { if (value - 0.5).abs() < 0.012 { 0.0 } else { value * 2.0 - 1.0 } }
fn db(value: f64) -> f64 { 10f64.powf(value / 20.0) }

/// What the engine was told for a press, to know the page's echo of it by.
#[derive(Clone, Copy, Debug)]
enum Did { Play, Pause, Seek(f64) }

/// A deck: what the page has told, and what was last done to it from the hardware.
#[derive(Default)]
struct Facts {
    strip: Strip,
    /// The beat grid, in milliseconds.
    beats: Vec<f64>,
    looped: bool,
    playing: bool,
    seq: u64,
    transport_moved: u64,
    done: Vec<Did>,
    /// What the rate is made of: where the tempo fader stands (1 at the middle), the platter's
    /// nudge, the beat lock's correction, what a brake or the speed effect multiplies it by, and Key
    /// lock. From the page's last rate, and from the hardware.
    rated: bool,
    base: f64,
    nudge: f64,
    correction: f64,
    scale: f64,
    lock: bool,
    base_moved: u64,
    nudge_moved: u64,
    platter: Platter,
}

impl Facts {
    /// `liveRate` in `engine.ts`.
    fn rate(&self) -> DeckOp { DeckOp::Rate(((self.base + self.nudge + self.correction) * self.scale).clamp(0.07, 4.0), self.lock && self.scale == 1.0) }

    /// The nearest beat (`nearestBeatMs`).
    fn snapped(&self, seconds: f64) -> f64 {
        let ms = seconds * 1000.0;
        let after = self.beats.partition_point(|beat| *beat <= ms);
        let (before, next) = (after.checked_sub(1).map(|i| self.beats[i]), self.beats.get(after).copied());
        match (before, next) {
            (Some(a), Some(b)) => (if ms - a <= b - ms { a } else { b }) / 1000.0,
            (Some(only), None) | (None, Some(only)) => only / 1000.0,
            (None, None) => seconds,
        }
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

#[derive(Default)]
pub struct Desk {
    decks: [Facts; DECKS],
    console: Console,
    /// The message that last moved each parameter.
    moved: HashMap<(Id, u8), u64>,
}

impl Desk {
    fn deck(&mut self, node: Id) -> Option<&mut Facts> { self.decks.iter_mut().find(|deck| deck.strip.node == node && node != 0) }

    /// Play, Pause or a Seek from the page. Dropped when it is the echo of a press already carried
    /// out here (`during` is that press), or older than one; the deck then only takes the page's
    /// count (`seq`), so its reports are still the ones the page is waiting for.
    fn transport(&mut self, id: Id, seq: u64, did: Did, seen: u64, during: u64, message: Message) -> Vec<Message> {
        let Some(facts) = self.deck(id) else { return vec![message] };
        facts.seq = facts.seq.max(seq);
        let same = |a: &Did| match (a, did) { (Did::Play, Did::Play) | (Did::Pause, Did::Pause) => true, (Did::Seek(a), Did::Seek(b)) => (a - b).abs() < 0.06, _ => false };
        let echo = during != 0 && during == facts.transport_moved && facts.done.iter().position(same).map(|at| facts.done.remove(at)).is_some();
        if echo || facts.transport_moved > seen {
            return vec![if facts.playing { Message::Play { id, seq: facts.seq, when: 0.0, since: None } } else { Message::Pause { id, seq: facts.seq } }];
        }
        match did { Did::Play => facts.playing = true, Did::Pause => facts.playing = false, Did::Seek(_) => {} }
        vec![message]
    }

    /// What the page asks for, with the hardware's newer moves kept: the messages to carry out.
    /// `during`: the controller message the page was handling when it asked, or 0.
    pub fn page(&mut self, message: Message, seen: u64, during: u64) -> Vec<Message> {
        match message {
            Message::Set { id, p, .. } | Message::Toward { id, p, .. } if self.moved.get(&(id, p)).is_some_and(|moved| *moved > seen) => Vec::new(),
            Message::Strip(strip) => {
                if let Some(facts) = self.decks.get_mut(strip.deck) { facts.strip = strip; }
                Vec::new()
            }
            Message::Console(console) => { self.console = console; Vec::new() }
            Message::Grid { deck, beats } => {
                if let Some(facts) = self.decks.get_mut(deck) { facts.beats = beats; }
                Vec::new()
            }
            Message::Play { id, seq, .. } => self.transport(id, seq, Did::Play, seen, during, message),
            Message::Pause { id, seq } => self.transport(id, seq, Did::Pause, seen, during, message),
            Message::Seek { id, seconds, seq, .. } => self.transport(id, seq, Did::Seek(seconds), seen, during, message),
            Message::Song { id, seq, .. } => {
                if let Some(facts) = self.deck(id) { facts.seq = seq; facts.playing = false; facts.looped = false; facts.done.clear(); }
                vec![message]
            }
            Message::Unload { id } => {
                if let Some(facts) = self.deck(id) { facts.strip.ready = false; facts.playing = false; facts.looped = false; facts.beats.clear(); facts.done.clear(); }
                vec![message]
            }
            Message::Loop { id, start, .. } => {
                if let Some(facts) = self.deck(id) { facts.looped = start.is_some(); }
                vec![message]
            }
            Message::Rate { id, mut rate, mut key_lock, base: Some(base), nudge: Some(nudge), correction: Some(correction), scale: Some(scale), lock: Some(lock) } => {
                if let Some(facts) = self.deck(id) {
                    facts.rated = true; facts.correction = correction; facts.scale = scale; facts.lock = lock;
                    // The fader and the platter keep what the hardware last gave them; the rest is the page's.
                    let (fader, platter) = (facts.base_moved <= seen, facts.nudge_moved <= seen);
                    if fader { facts.base = base; }
                    if platter { facts.nudge = nudge; }
                    if let (false, DeckOp::Rate(own, locked)) = (fader && platter, facts.rate()) { (rate, key_lock) = (own, locked); }
                }
                vec![Message::Rate { id, rate, key_lock, base: None, nudge: None, correction: None, scale: None, lock: None }]
            }
            Message::ScrubStart { id, seconds } => {
                let Some(facts) = self.deck(id) else { return vec![message] };
                let platter = &mut facts.platter;
                platter.following = true;
                platter.base = seconds;
                // Turns that came in before the page had put the hand down are not lost.
                let ahead = (platter.touched && platter.turned != 0.0).then_some(Message::ScrubMove { id, seconds: seconds + platter.turned });
                std::iter::once(message).chain(ahead).collect()
            }
            Message::ScrubMove { id, seconds } => {
                let Some(facts) = self.deck(id) else { return vec![message] };
                let platter = &mut facts.platter;
                if platter.moved > seen { return Vec::new(); }
                // The page has caught up with the platter: its place is the one both go on from.
                platter.base = seconds - if platter.touched { platter.turned } else { 0.0 };
                vec![message]
            }
            Message::ScrubEnd { id, seq } => {
                if let Some(facts) = self.deck(id) { facts.seq = facts.seq.max(seq); facts.platter.following = false; }
                vec![message]
            }
            other => vec![other],
        }
    }

    /// A free platter: the tempo leans with the turn. The page lets go of it when the turning stops.
    fn bend(&mut self, deck: usize, id: u64, seconds: f64, now: &Now) -> Vec<Op> {
        let facts = &mut self.decks[deck];
        if !facts.rated { return Vec::new(); }
        facts.nudge = (seconds * now.jog_ticks / SECONDS_PER_TURN * BEND_PER_TICK).clamp(-0.2, 0.2);
        facts.nudge_moved = id;
        vec![Op::Deck(facts.strip.node, facts.rate())]
    }

    fn turn(&mut self, id: u64, tau: f32, to: &[(Id, u8, f64)]) -> Vec<Op> {
        to.iter().map(|(node, p, value)| {
            self.moved.insert((*node, *p), id);
            Op::Toward(*node, *p, *value as f32, 0.0, tau)
        }).collect()
    }

    /// A control moved on the hardware (message number `id`): what the engine does about it, now.
    /// The formulas are `applyMix`, `applyFilter` and `applyFader` in `engine.ts`.
    pub fn hardware(&mut self, id: u64, action: Action, amount: f64, now: &Now) -> Vec<Op> {
        let of = |d: usize| self.decks[d].strip.clone();
        match action {
            Action::Volume(d) | Action::Gain(d) | Action::EqHigh(d) | Action::EqMid(d) | Action::EqLow(d) | Action::Filter(d)
                | Action::JogTouch(d) | Action::JogTurn(d) | Action::JogBend(d) | Action::Tempo(d) if self.decks[d].strip.node == 0 => Vec::new(),
            Action::Play(d) | Action::Cue(d) | Action::Pad(d, _) | Action::CuePad(d, _) | Action::Jump(d, _) if !self.decks[d].strip.ready => Vec::new(),
            Action::Volume(d) => {
                let s = of(d);
                let level = match s.line { Law::Linear => amount, Law::Cut => (amount * 12.0).min(1.0), _ => amount * amount };
                self.turn(id, GLIDE, &[(if s.post { s.early } else { s.channel }, GAIN, level)])
            }
            Action::Gain(d) => { let s = of(d); self.turn(id, GLIDE, &[(s.trim, GAIN, db(centered(amount) * 12.0))]) }
            Action::EqLow(d) if self.decks[d].strip.low_held => Vec::new(),
            Action::EqHigh(d) | Action::EqMid(d) | Action::EqLow(d) => {
                let (s, v) = (of(d), centered(amount));
                let level = if v > 0.0 { v * 6.0 } else if s.isolator { v * 26.0 - 14.0 * v.powi(8) } else { v * 24.0 };
                let node = match action { Action::EqHigh(_) => s.high, Action::EqMid(_) => s.mid, _ => s.low };
                self.turn(id, GLIDE, &[(node, SHELF, level)])
            }
            Action::Filter(d) => {
                let (s, v) = (of(d), centered(amount));
                let x = (if v.abs() < 0.02 { 0.0 } else { v } + s.pad_filter).clamp(-1.0, 1.0);
                let near = (x.abs() / 0.2).min(1.0);
                let q = -3.0 + s.resonance * near * near * (3.0 - 2.0 * near);
                self.turn(id, GLIDE, &[
                    (s.lowpass, FREQUENCY, if x < 0.0 { 20_000.0 * (68.0f64 / 20_000.0).powf(-x) } else { crate::audio::graph::RATE as f64 / 2.0 }),
                    (s.highpass, FREQUENCY, if x > 0.0 { 20.0 * (7_000.0f64 / 20.0).powf(x) } else { 0.0 }),
                    (s.lowpass, Q, if x < 0.0 { q } else { -3.0 }), (s.highpass, Q, if x > 0.0 { q } else { -3.0 }),
                ])
            }
            Action::Crossfader => {
                let x = centered(amount) * if self.console.inverted { -1.0 } else { 1.0 };
                let (left, right) = crossfade(x, self.console.curve);
                let to: Vec<_> = self.decks.iter().filter(|deck| deck.strip.node != 0)
                    .map(|deck| (deck.strip.output, GAIN, match deck.strip.side { -1 => left, 1 => right, _ => 1.0 })).collect();
                self.turn(id, FADE, &to)
            }
            Action::Master | Action::HeadsetVolume | Action::HeadsetMix if self.console.master == 0 => Vec::new(),
            Action::Master => { let (node, room) = (self.console.master, self.console.headroom); self.turn(id, 0.01, &[(node, GAIN, amount * amount * room)]) }
            Action::HeadsetVolume => { let node = self.console.headset_out; self.turn(id, 0.01, &[(node, GAIN, amount * amount)]) }
            Action::HeadsetMix => {
                let (cue, master, turn) = (self.console.headset_cue, self.console.headset_master, amount * FRAC_PI_2);
                self.turn(id, 0.01, &[(cue, GAIN, turn.cos()), (master, GAIN, turn.sin())])
            }
            Action::Play(d) => {
                let facts = &mut self.decks[d];
                if !facts.strip.plain { return Vec::new(); }
                facts.playing = !facts.playing;
                facts.transport_moved = id;
                facts.done = vec![if facts.playing { Did::Play } else { Did::Pause }];
                vec![Op::Deck(facts.strip.node, if facts.playing { DeckOp::Play(facts.seq, 0.0) } else { DeckOp::Pause(facts.seq) })]
            }
            // Playing: back to the cue and stop. Stopped, what Cue does is the page's.
            Action::Cue(d) => {
                let facts = &mut self.decks[d];
                if !facts.playing || !facts.strip.plain { return Vec::new(); }
                let (node, cue) = (facts.strip.node, facts.strip.cue);
                facts.playing = false;
                facts.transport_moved = id;
                facts.done = vec![Did::Pause, Did::Seek(cue)];
                vec![Op::Deck(node, DeckOp::Pause(facts.seq)), Op::Deck(node, DeckOp::Seek(cue, facts.seq))]
            }
            // Whole beats from where the deck is, so a playing mix stays in phase. A loop goes along: the page's.
            Action::Jump(d, beats) => {
                let facts = &mut self.decks[d];
                if facts.looped || facts.strip.beat <= 0.0 { return Vec::new(); }
                let by = beats * facts.strip.beat;
                facts.transport_moved = id;
                facts.done = vec![Did::Seek((now.positions[d] + by).max(0.0))];
                vec![Op::Deck(facts.strip.node, DeckOp::SeekBy(by, facts.seq))]
            }
            // A hot cue that is set. An empty pad sets one, and a loop that is running may end: the page's.
            Action::Pad(d, _) if !self.decks[d].strip.cue_tab => Vec::new(),
            Action::Pad(d, pad) | Action::CuePad(d, pad) => {
                let facts = &mut self.decks[d];
                let (Some(cue), false) = (facts.strip.hot_cues.get(pad).copied().flatten(), facts.looped) else { return Vec::new() };
                let node = facts.strip.node;
                if facts.playing {
                    // In step with the beat it leaves (`land`).
                    let Some(snap) = facts.strip.snap else { return Vec::new() };
                    let here = now.positions[d];
                    let at = if snap { (cue + here - facts.snapped(here)).max(0.0) } else { cue };
                    facts.transport_moved = id;
                    facts.done = vec![Did::Seek(at)];
                    return vec![Op::Deck(node, DeckOp::Seek(at, facts.seq))];
                }
                if !facts.strip.plain { return Vec::new(); }
                facts.transport_moved = id;
                facts.done = vec![Did::Seek(cue)];
                let mut ops = vec![Op::Deck(node, DeckOp::Seek(cue, facts.seq))];
                if facts.strip.play_on_cue {
                    facts.playing = true;
                    facts.done.push(Did::Play);
                    ops.push(Op::Deck(node, DeckOp::Play(facts.seq, 0.0)));
                }
                ops
            }
            Action::Tempo(d) => {
                let facts = &mut self.decks[d];
                if !facts.rated { return Vec::new(); }
                facts.base_moved = id;
                facts.base = 1.0 + centered(amount) * facts.strip.tempo_range / 100.0;
                vec![Op::Deck(facts.strip.node, facts.rate())]
            }
            Action::JogBend(d) => self.bend(d, id, amount, now),
            Action::JogTouch(d) => {
                let facts = &mut self.decks[d];
                // VINYL off: the platter's top only bends the tempo, like a CDJ's jog side.
                if !facts.strip.vinyl { return Vec::new(); }
                facts.platter.touched = amount > 0.0;
                // A new touch waits for the page to put the hand down where the record is.
                if facts.platter.touched { facts.platter.turned = 0.0; facts.platter.following = false; }
                Vec::new()
            }
            Action::JogTurn(d) => {
                let facts = &mut self.decks[d];
                // Not held, a turn nudges the tempo for as long as it goes on.
                if !facts.platter.touched { return self.bend(d, id, amount, now); }
                facts.platter.turned += amount;
                if !facts.platter.following { return Vec::new(); }
                facts.platter.moved = id;
                vec![Op::Deck(facts.strip.node, DeckOp::ScrubMove(facts.platter.base + facts.platter.turned))]
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Now = Now { positions: [10.0, 0.0, 0.0, 0.0], jog_ticks: 720.0 };

    fn strip(deck: usize) -> Strip {
        let base = 10 + deck as Id * 20;
        Strip {
            deck, node: base, trim: base + 1, high: base + 2, mid: base + 3, low: base + 4, lowpass: base + 5, highpass: base + 6, early: base + 7, channel: base + 8,
            output: base + 9, side: if deck % 2 == 0 { -1 } else { 1 }, isolator: true, resonance: 13.4, tempo_range: 8.0, vinyl: true, ready: true, plain: true,
            cue: 1.5, hot_cues: [Some(30.0), None, None, None, None, None, None, None], cue_tab: true, play_on_cue: true, snap: Some(false), beat: 0.5, ..Default::default()
        }
    }
    fn desk() -> Desk {
        let mut desk = Desk::default();
        for deck in 0..2 { desk.page(Message::Strip(strip(deck)), 0, 0); }
        desk.page(Message::Song { id: 10, song: 1, seq: 4 }, 0, 0);
        desk.page(Message::Console(Console { master: 90, headset_out: 91, headset_cue: 92, headset_master: 93, headroom: 1.0, ..Default::default() }), 0, 0);
        desk
    }
    /// Where a control sent each parameter.
    fn aims(ops: &[Op]) -> Vec<(Id, u8, f64)> {
        ops.iter().map(|op| match op { Op::Toward(id, p, v, ..) => (*id, *p, *v as f64), _ => panic!("a parameter expected") }).collect()
    }
    fn near(a: f64, b: f64) -> bool { (a - b).abs() < 1e-3 * b.abs().max(1.0) }
    fn toward(id: Id, p: u8, v: f32) -> Message { Message::Toward { id, p, v, at: 0.0, tau: 0.01 } }

    #[test]
    fn a_fader_moved_on_the_hardware_outlives_the_pages_older_picture_of_it() {
        let mut desk = desk();
        assert_eq!(aims(&desk.hardware(7, Action::Volume(0), 0.5, &NOW)), [(18, 0, 0.25)]);
        // Asked before message 7 was seen: the high EQ is taken, the volume is not.
        assert_eq!(desk.page(toward(12, 3, -3.0), 6, 0).len(), 1);
        assert!(desk.page(toward(18, 0, 0.9), 6, 0).is_empty());
        // Having seen it, the page's volume is the newer one (a reset on screen, say).
        assert_eq!(desk.page(toward(18, 0, 0.9), 7, 0).len(), 1);
        // The other deck was never touched on the hardware.
        assert_eq!(desk.page(toward(38, 0, 0.9), 0, 0).len(), 1);
    }

    #[test]
    fn knobs_follow_the_consoles_curves() {
        let mut desk = desk();
        let mut one = |action, amount| aims(&desk.hardware(1, action, amount, &NOW))[0].2;
        assert!(near(one(Action::EqLow(0), 0.0), -40.0) && one(Action::EqLow(0), 0.5) == 0.0 && near(one(Action::EqHigh(0), 1.0), 6.0));
        assert!(near(one(Action::Gain(0), 1.0), 3.981));
        assert!(near(one(Action::Filter(0), 0.0), 68.0));
        let right = aims(&desk.hardware(2, Action::Filter(0), 1.0, &NOW));
        assert!(near(right[0].2, 24_000.0) && near(right[1].2, 7_000.0) && near(right[2].2, -3.0) && near(right[3].2, 10.4));
        // AutoMix holds the bass: the knob does not reach the sound.
        desk.page(Message::Strip(Strip { low_held: true, isolator: false, post: true, ..strip(1) }), 6, 0);
        assert!(desk.hardware(7, Action::EqLow(1), 1.0, &NOW).is_empty());
        assert!(near(aims(&desk.hardware(8, Action::EqMid(1), 0.0, &NOW))[0].2, -24.0));
        // Post-fader effects: the fader is the one ahead of them.
        assert_eq!(aims(&desk.hardware(9, Action::Volume(1), 1.0, &NOW)), [(37, 0, 1.0)]);
    }

    #[test]
    fn crossfader_uses_the_curve_and_the_sides() {
        let mut desk = desk();
        assert_eq!(aims(&desk.hardware(3, Action::Crossfader, 0.75, &NOW)), [(19, 0, 0.5), (39, 0, 1.0)]);
        desk.page(Message::Strip(Strip { side: 0, ..strip(0) }), 3, 0);
        desk.page(Message::Console(Console { curve: Law::Cut, inverted: true, ..Default::default() }), 3, 0);
        assert_eq!(aims(&desk.hardware(4, Action::Crossfader, 1.0, &NOW)), [(19, 0, 1.0), (39, 0, 0.0)]);
    }

    #[test]
    fn platter_turns_reach_the_deck_at_once_and_none_are_lost_before_the_page_starts() {
        let mut desk = desk();
        // Free platter, and the page has not said what the rate is made of: the bend is the page's.
        assert!(desk.hardware(1, Action::JogTurn(0), 0.01, &NOW).is_empty());
        desk.hardware(2, Action::JogTouch(0), 1.0, &NOW);
        // Two turns before the page has put the hand down.
        for id in [3, 4] { assert!(desk.hardware(id, Action::JogTurn(0), 0.01, &NOW).is_empty()); }
        let started = desk.page(Message::ScrubStart { id: 10, seconds: 10.0 }, 2, 0);
        assert!(matches!(started[..], [Message::ScrubStart { .. }, Message::ScrubMove { seconds, .. }] if (seconds - 10.02).abs() < 1e-9));
        // From here each turn goes straight to the deck.
        assert!(matches!(desk.hardware(5, Action::JogTurn(0), 0.01, &NOW)[..], [Op::Deck(10, DeckOp::ScrubMove(s))] if (s - 10.03).abs() < 1e-9));
        // The page's own count of an earlier turn is behind: not sent to the deck.
        assert!(desk.page(Message::ScrubMove { id: 10, seconds: 10.01 }, 3, 0).is_empty());
        // Caught up, its place is taken, and the next turn goes on from it.
        assert_eq!(desk.page(Message::ScrubMove { id: 10, seconds: 10.03 }, 5, 0).len(), 1);
        assert!(matches!(desk.hardware(6, Action::JogTurn(0), 0.01, &NOW)[..], [Op::Deck(10, DeckOp::ScrubMove(s))] if (s - 10.04).abs() < 1e-9));
        // Hand off: turns are the page's again.
        desk.hardware(7, Action::JogTouch(0), 0.0, &NOW);
        assert!(desk.hardware(8, Action::JogTurn(0), 0.01, &NOW).is_empty());
    }

    #[test]
    fn a_map_reads_faders_fine_faders_encoders_and_pads() {
        let bind = |s, n, l, r: Option<&str>, i, key: &str| Binding { s, n, a: None, l, r: r.map(str::to_owned), i, key: key.to_owned() };
        let bank = |job: &str, sizes: Option<Vec<f64>>| Bank { job: job.into(), sizes };
        let pads = Pads { status: [0x97, 0x99], shift_status: Some([0x98, 0x9A]), shift_note: false, layers: HashMap::from([
            (0x00, Layer { plain: bank("cues", None), shift: Some(bank("clearCues", None)) }),
            (0x20, Layer { plain: bank("jump", Some(vec![-1.0, 1.0, -2.0, 2.0, -4.0, 4.0, -8.0, 8.0])), shift: Some(bank("jump", Some(vec![-0.125; 8]))) }),
            (0x60, Layer { plain: bank("loop", None), shift: None }),
        ]) };
        let mut routes = Routes::new(vec![
            bind(0xB0, 0x13, None, None, None, "volume:0"),
            bind(0xB1, 0x00, Some(0x20), None, Some(1), "crossfader"),
            bind(0xB0, 0x21, None, Some("twos"), None, "jogTurn:0"),
            bind(0x90, 0x36, None, None, None, "jogTouch:0"),
            Binding { a: Some(0x91), ..bind(0x90, 0x0B, None, None, None, "play:2") },
        ], 720.0, Some(pads));
        assert_eq!(routes.read(&[0xB0, 0x13, 127]), Some((Action::Volume(0), 1.0)));
        // Coarse then fine byte of a 14-bit fader, inverted.
        assert_eq!(routes.read(&[0xB1, 0x00, 127]), Some((Action::Crossfader, 0.0)));
        assert_eq!(routes.read(&[0xB1, 0x20, 127]), Some((Action::Crossfader, 0.0)));
        assert!(matches!(routes.read(&[0xB0, 0x21, 127]), Some((Action::JogTurn(0), s)) if (s + 1.8 / 720.0).abs() < 1e-12));
        assert_eq!(routes.read(&[0x90, 0x36, 127]), Some((Action::JogTouch(0), 1.0)));
        assert_eq!(routes.read(&[0x80, 0x36, 64]), Some((Action::JogTouch(0), 0.0)));
        // A button acts on the press, not the release, by either of its messages.
        assert_eq!(routes.read(&[0x91, 0x0B, 127]), Some((Action::Play(2), 1.0)));
        assert_eq!(routes.read(&[0x90, 0x0B, 0]), None);
        // The hardware's own pad modes: cues and jumps here, the rest and what Shift clears are the page's.
        assert_eq!(routes.read(&[0x99, 0x03, 127]), Some((Action::CuePad(1, 3), 1.0)));
        assert_eq!(routes.read(&[0x9A, 0x03, 127]), None);
        assert_eq!(routes.read(&[0x99, 0x25, 127]), Some((Action::Jump(1, 4.0), 1.0)));
        assert_eq!(routes.read(&[0x98, 0x25, 127]), Some((Action::Jump(0, -0.125), 1.0)));
        assert_eq!(routes.read(&[0x99, 0x63, 127]), None);
    }

    #[test]
    fn play_is_carried_out_at_once_and_the_pages_echo_only_brings_its_count() {
        let mut desk = desk();
        assert!(matches!(desk.hardware(9, Action::Play(0), 1.0, &NOW)[..], [Op::Deck(10, DeckOp::Play(4, _))]));
        // The page handles message 9 and asks for the same: not played twice, its count taken.
        assert!(matches!(desk.page(Message::Play { id: 10, seq: 5, when: 0.0, since: None }, 9, 9)[..], [Message::Play { id: 10, seq: 5, .. }]));
        // A click on screen afterwards is no echo.
        assert!(matches!(desk.page(Message::Pause { id: 10, seq: 6 }, 9, 0)[..], [Message::Pause { seq: 6, .. }]));
        // The other deck is playing and this one is synced: how it comes in is the page's.
        desk.page(Message::Strip(Strip { plain: false, ..strip(0) }), 9, 0);
        assert!(desk.hardware(10, Action::Play(0), 1.0, &NOW).is_empty());
    }

    #[test]
    fn where_the_page_decides_otherwise_the_page_is_followed() {
        let mut desk = desk();
        desk.page(Message::Play { id: 10, seq: 5, when: 0.0, since: None }, 0, 0);
        // The song ran out, which only the page knows: here the press pauses, there it plays.
        assert!(matches!(desk.hardware(3, Action::Play(0), 1.0, &NOW)[..], [Op::Deck(10, DeckOp::Pause(5))]));
        assert!(matches!(desk.page(Message::Play { id: 10, seq: 6, when: 0.0, since: None }, 3, 3)[..], [Message::Play { seq: 6, .. }]));
        assert!(matches!(desk.hardware(4, Action::Play(0), 1.0, &NOW)[..], [Op::Deck(10, DeckOp::Pause(6))]));
    }

    #[test]
    fn cue_and_hot_cues_jump_once_and_older_requests_do_not_undo_them() {
        let mut desk = desk();
        // Stopped: the hot cue starts the deck there. The empty pad sets a cue: the page's.
        assert!(matches!(desk.hardware(2, Action::Pad(0, 0), 1.0, &NOW)[..], [Op::Deck(10, DeckOp::Seek(at, 4)), Op::Deck(10, DeckOp::Play(4, _))] if at == 30.0));
        assert!(desk.hardware(3, Action::Pad(0, 1), 1.0, &NOW).is_empty());
        // A seek the page asked for before it knew of the press (seen 1) would undo the jump.
        assert!(matches!(desk.page(Message::Seek { id: 10, seconds: 80.0, seq: 5, since: None }, 1, 0)[..], [Message::Play { seq: 5, .. }]));
        // The echo: seek and play, neither done again.
        assert!(matches!(desk.page(Message::Seek { id: 10, seconds: 30.0, seq: 6, since: None }, 2, 2)[..], [Message::Play { seq: 6, .. }]));
        assert!(matches!(desk.page(Message::Play { id: 10, seq: 7, when: 0.0, since: None }, 2, 2)[..], [Message::Play { seq: 7, .. }]));
        // Playing, with Quantize: as far past the beat as it was (10.04 is .04 past one).
        desk.page(Message::Strip(Strip { snap: Some(true), ..strip(0) }), 2, 0);
        desk.page(Message::Grid { deck: 0, beats: (0..200).map(|i| i as f64 * 500.0).collect() }, 2, 0);
        let late = Now { positions: [10.04, 0.0, 0.0, 0.0], jog_ticks: 720.0 };
        assert!(matches!(desk.hardware(5, Action::CuePad(0, 0), 1.0, &late)[..], [Op::Deck(10, DeckOp::Seek(at, 7))] if (at - 30.04).abs() < 1e-9));
        // Playing: Cue stops at the cue point. Stopped, Cue is the page's.
        assert!(matches!(desk.hardware(8, Action::Cue(0), 1.0, &NOW)[..], [Op::Deck(10, DeckOp::Pause(7)), Op::Deck(10, DeckOp::Seek(at, 7))] if at == 1.5));
        assert!(desk.hardware(9, Action::Cue(0), 1.0, &NOW).is_empty());
        // Another tab on screen: the pads are not hot cues, but the hardware's own mode still is.
        desk.page(Message::Strip(Strip { cue_tab: false, ..strip(0) }), 9, 0);
        assert!(desk.hardware(10, Action::Pad(0, 0), 1.0, &NOW).is_empty());
        assert_eq!(desk.hardware(11, Action::CuePad(0, 0), 1.0, &NOW).len(), 2);
    }

    #[test]
    fn tempo_fader_sets_the_rate_from_the_parts_the_page_gave() {
        let mut desk = desk();
        // Before the page has said what the rate is made of, it is the page's.
        assert!(desk.hardware(1, Action::Tempo(0), 1.0, &NOW).is_empty());
        let rate = |rate| Message::Rate { id: 10, rate, key_lock: true, base: Some(1.0), nudge: Some(0.0), correction: Some(0.01), scale: Some(1.0), lock: Some(true) };
        assert_eq!(desk.page(rate(1.0), 0, 0).len(), 1);
        assert!(matches!(desk.hardware(5, Action::Tempo(0), 1.0, &NOW)[..], [Op::Deck(10, DeckOp::Rate(r, true))] if (r - 1.09).abs() < 1e-9));
        // A beat-lock correction worked out before the page knew of the move keeps the fader's place.
        assert!(matches!(desk.page(rate(1.01), 4, 0)[..], [Message::Rate { rate, .. }] if (rate - 1.09).abs() < 1e-9));
        // A free platter leans on the tempo; the page's own rate, once it has caught up, lets go.
        assert!(matches!(desk.hardware(6, Action::JogTurn(0), 10.0 * 1.8 / 720.0, &NOW)[..], [Op::Deck(10, DeckOp::Rate(r, true))] if (r - 1.13).abs() < 1e-9));
        assert!(matches!(desk.page(rate(1.01), 6, 0)[..], [Message::Rate { rate, .. }] if rate == 1.01));
    }

    #[test]
    fn a_beat_jump_goes_from_where_the_deck_is_but_not_out_of_a_loop() {
        let mut desk = desk();
        assert!(matches!(desk.hardware(1, Action::Jump(0, 4.0), 1.0, &NOW)[..], [Op::Deck(10, DeckOp::SeekBy(by, 4))] if by == 2.0));
        // The page's echo lands within a few milliseconds of the same place: not jumped twice.
        assert!(matches!(desk.page(Message::Seek { id: 10, seconds: 12.01, seq: 5, since: None }, 1, 1)[..], [Message::Pause { seq: 5, .. }]));
        desk.page(Message::Loop { id: 10, start: Some(1.0), end: Some(2.0) }, 1, 0);
        assert!(desk.hardware(2, Action::Jump(0, 4.0), 1.0, &NOW).is_empty());
    }
}
