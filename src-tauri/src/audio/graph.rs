//! Web Audio, as far as the console uses it, in Rust. The page builds the same graph of nodes it
//! builds in a browser (`src/rust-audio.ts` stands in for `AudioContext`), and it is worked out
//! here: gains, filters, delays, rooms, oscillators, the decks. So every effect, curve and glide
//! is the web's own, and the sound no longer depends on the web view.
//!
//! Two halves. `Wiring` lives with the commands: it knows what is connected to what and works out
//! the order to go through it (a `Plan`). `Graph` lives on the audio thread: it takes `Batch`es
//! whole at the start of a block, and neither allocates nor frees.

use super::decode::{Pcm, Stems};
use super::dsp::{Biquad, Convolver, Delay, Kind, Limiter, Resampler};
use super::voice::{Told, Voice, STEMS};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;

/// Frames worked out at a time, as in a browser.
pub const BLOCK: usize = 128;
/// The console's own rate. A device that wants another gets it converted on the way out.
pub const RATE: u32 = 48_000;
pub const DECKS: usize = 4;
/// Node 0 is what the room hears.
pub const DESTINATION: Id = 0;
pub type Id = u16;
const NODES: usize = 1 << 14;
/// Below this nothing is heard: an echo that has died away to it is over.
const NOTHING: f32 = 1e-8;

#[derive(Clone, Copy, PartialEq)]
pub struct Signal {
    pub s: [[f32; BLOCK]; 2],
    /// One channel, the same in both: a panner treats that differently.
    pub mono: bool,
    /// Nothing in it; `s` then holds anything.
    pub silent: bool,
}

impl Default for Signal {
    fn default() -> Self { Self { s: [[0.0; BLOCK]; 2], mono: false, silent: true } }
}

// ---- Parameters

#[derive(Clone, Copy, Debug, PartialEq)]
enum Move { Set(f32), Linear(f32), Exponential(f32), Toward(f32, f32) }

/// `AudioParam`: a value, and what is planned for it.
pub struct Param { value: f32, min: f32, max: f32, plan: Vec<(f64, Move)>, toward: Option<(f32, f32)>, from: (f64, f32) }

impl Param {
    fn new(value: f32, min: f32, max: f32) -> Self {
        Self { value, min, max, plan: Vec::with_capacity(32), toward: None, from: (0.0, value) }
    }

    fn add(&mut self, now: f64, time: f64, what: Move) {
        if self.plan.is_empty() && matches!(what, Move::Linear(_) | Move::Exponential(_)) { self.from = (now, self.value); }
        let at = self.plan.partition_point(|(t, _)| *t <= time);
        self.plan.insert(at, (time, what));
    }

    /// The value at one moment.
    #[inline]
    fn step(&mut self, now: f64) -> f32 {
        while let Some(&(time, what)) = self.plan.first() {
            if time > now {
                if let Move::Linear(to) | Move::Exponential(to) = what {
                    if self.toward.take().is_some() { self.from = (now, self.value); }
                    let (t0, v0) = self.from;
                    let k = ((now - t0) / (time - t0)).clamp(0.0, 1.0) as f32;
                    self.value = if matches!(what, Move::Linear(_)) { v0 + (to - v0) * k }
                        else if v0 * to > 0.0 { v0 * (to / v0).powf(k) } else { v0 };
                }
                break;
            }
            self.plan.remove(0);
            match what {
                Move::Set(v) | Move::Linear(v) | Move::Exponential(v) => { self.value = v; self.toward = None; }
                Move::Toward(target, tau) => self.toward = Some((target, 1.0 - (-1.0 / (tau.max(1e-6) * RATE as f32)).exp())),
            }
            self.from = (time, self.value);
        }
        let value = self.value;
        if let Some((target, share)) = self.toward {
            self.value += (target - value) * share;
            if (target - self.value).abs() <= 1e-6 * target.abs().max(1.0) { self.value = target; self.toward = None; }
        }
        value
    }

    /// A block of it, with whatever is connected to it added. True when it does not move.
    fn block(&mut self, now: f64, input: Option<&[f32; BLOCK]>, out: &mut [f32; BLOCK]) -> bool {
        let last = now + (BLOCK - 1) as f64 / RATE as f64;
        let still = self.toward.is_none() && self.plan.first().is_none_or(|(time, what)| *time > last && !matches!(what, Move::Linear(_) | Move::Exponential(_)));
        if still { out.fill(self.value); } else {
            for (i, v) in out.iter_mut().enumerate() { *v = self.step(now + i as f64 / RATE as f64); }
        }
        if let Some(input) = input { for (v, add) in out.iter_mut().zip(input) { *v += add; } }
        for v in out.iter_mut() { *v = v.clamp(self.min, self.max); }
        still && input.is_none()
    }
}

// ---- Nodes

/// A sound to be played from memory (`AudioBuffer`).
pub struct Sound { pub channels: Vec<Vec<f32>>, pub rate: u32 }

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Wave { #[default] Sine, Square, Sawtooth }

/// When something plays from and to, on the audio clock.
#[derive(Clone, Copy)]
struct Span { start: f64, stop: f64, done: bool }
impl Span {
    const NEVER: Self = Self { start: f64::INFINITY, stop: f64::INFINITY, done: false };
}

pub struct Player { sound: Option<Arc<Sound>>, looped: bool, offset: f64, length: f64, span: Span, at: f64, played: f64, begun: bool }

pub struct Tone { wave: Wave, phase: f64, span: Span }

/// Sound from outside: the microphone's own thread fills `ring`.
pub struct Mic { ring: rtrb::Consumer<[f32; 2]>, reader: Resampler, step: f64, running: bool }

impl Mic {
    pub fn new(ring: rtrb::Consumer<[f32; 2]>, rate: u32) -> Self {
        let step = rate as f64 / RATE as f64;
        Self { ring, reader: Resampler::new(step), step, running: false }
    }
}

pub enum Body {
    Gain, Biquad(Biquad), Delay(Delay), Convolver(Option<Box<Convolver>>), Shaper(Option<Vec<f32>>), Panner, Limiter(Limiter),
    Tone(Tone), Player(Player), Deck(Box<Voice>), Mic(Box<Mic>),
    /// Two channels apart, and two joined into one signal.
    Splitter, Merger,
    /// Remembers the loudest sample since it was last asked.
    Meter(Arc<AtomicU32>),
    /// Where sound leaves the graph: the room, the headset, a recording.
    Out(Option<rtrb::Producer<[f32; 2]>>),
}

pub struct Node { body: Body, params: Vec<Param>, mono: bool, out: Signal }

/// What a node is to the wiring.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Role { Plain, Delay, Source, Splitter, Merger, Sink }

const ANY: f32 = f32::MAX;

impl Node {
    fn with(body: Body, params: Vec<Param>) -> Self { Self { body, params, mono: false, out: Signal::default() } }

    /// By the name the page's own `create…` has for it. `size`: a delay's longest time.
    pub fn new(kind: &str, size: f32) -> Option<Self> {
        let p = Param::new;
        let nyquist = RATE as f32 / 2.0;
        let span = Span::NEVER;
        Some(match kind {
            "gain" => Self::with(Body::Gain, vec![p(1.0, -ANY, ANY)]),
            "biquad" => Self::with(Body::Biquad(Biquad::new()), vec![p(350.0, 0.0, nyquist), p(0.0, -153_600.0, 153_600.0), p(1.0, -ANY, ANY), p(0.0, -ANY, 1541.0)]),
            "delay" => Self::with(Body::Delay(Delay::new(size, RATE)), vec![p(0.0, 0.0, size)]),
            "convolver" => Self::with(Body::Convolver(None), vec![]),
            "shaper" => Self::with(Body::Shaper(None), vec![]),
            "panner" => Self::with(Body::Panner, vec![p(0.0, -1.0, 1.0)]),
            "compressor" => Self::with(Body::Limiter(Limiter::new()), vec![p(-24.0, -100.0, 0.0), p(30.0, 0.0, 40.0), p(12.0, 1.0, 20.0), p(0.003, 0.0, 1.0), p(0.25, 0.0, 1.0)]),
            "oscillator" => Self::with(Body::Tone(Tone { wave: Wave::Sine, phase: 0.0, span }), vec![p(440.0, -nyquist, nyquist), p(0.0, -153_600.0, 153_600.0)]),
            "source" => Self::with(Body::Player(Player { sound: None, looped: false, offset: 0.0, length: f64::INFINITY, span, at: 0.0, played: 0.0, begun: false }),
                vec![p(1.0, -ANY, ANY), p(0.0, -ANY, ANY)]),
            "deck" => Self::with(Body::Deck(Box::new(Voice::new(RATE))), vec![]),
            "splitter" => Self::with(Body::Splitter, vec![]),
            "merger" => Self::with(Body::Merger, vec![]),
            "analyser" => Self::with(Body::Meter(Arc::default()), vec![]),
            "out" => Self::with(Body::Out(None), vec![]),
            _ => return None,
        })
    }
    pub fn mic(mic: Mic) -> Self { Self::with(Body::Mic(Box::new(mic)), vec![]) }
    pub fn meter(&self) -> Option<Arc<AtomicU32>> { if let Body::Meter(peak) = &self.body { Some(peak.clone()) } else { None } }

    fn role(&self) -> Role {
        match self.body {
            Body::Delay(_) => Role::Delay,
            Body::Tone(_) | Body::Player(_) | Body::Deck(_) | Body::Mic(_) => Role::Source,
            Body::Splitter => Role::Splitter,
            Body::Merger => Role::Merger,
            Body::Meter(_) | Body::Out(_) => Role::Sink,
            _ => Role::Plain,
        }
    }
}

// ---- What the page asks for

pub type Songs = (Option<Arc<Pcm>>, Option<Arc<Stems>>);

pub enum DeckOp {
    Attach(Songs, u64), Exchange(Songs), Unload(Songs),
    /// When the page asked for the Play or Seek that comes next.
    Asked(f64),
    Play(u64, f64), Pause(u64), Seek(f64, u64), SeekBy(f64, u64),
    Rate(f64, bool), Motor(f64, f64), Reverse(bool), Pitch(f64, f64), Loop(Option<(f64, f64)>),
    Ahead(Option<(f64, f64, bool, Option<(f64, f64)>)>),
    ScrubStart(f64), ScrubMove(f64), ScrubEnd(u64), Stems([f32; STEMS], Option<f64>),
}

/// One thing to do at the start of a block. What it takes out of the graph is left in it, to be
/// freed where that costs nothing.
pub enum Op {
    /// A node in its place, or none.
    Put(Id, Option<Box<Node>>),
    Set(Id, u8, f32), SetAt(Id, u8, f32, f64), Linear(Id, u8, f32, f64), Exponential(Id, u8, f32, f64), Toward(Id, u8, f32, f64, f32), Cancel(Id, u8, f64),
    Filter(Id, Kind), Wave(Id, Wave), Mono(Id, bool), Looped(Id, bool),
    Sound(Id, Option<Arc<Sound>>), Room(Id, Option<Box<Convolver>>), Curve(Id, Option<Vec<f32>>),
    /// At a time, from an offset, for so long.
    Start(Id, f64, f64, f64), Stop(Id, f64),
    Tap(Id, Option<rtrb::Producer<[f32; 2]>>),
    Headset(Option<Id>),
    Deck(Id, DeckOp),
}

/// Everything asked for in one go, done between one block and the next.
pub struct Batch { pub ops: Vec<Op>, pub plan: Option<Box<Plan>> }

/// What comes back, with the moment it is true of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event { Ended(Id), Deck(Id, u64, Told) }

// ---- The wiring

#[derive(Clone, Copy, Debug, PartialEq)]
enum To { Input(u8), Param(u8) }
#[derive(Clone, Copy, Debug, PartialEq)]
struct Wire { from: Id, side: u8, to: Id, at: To }

#[derive(Clone, Copy, PartialEq, Debug)]
enum Part {
    Whole,
    /// A delay inside a circle gives first, and takes when its input is there.
    Give, Take,
}
struct Step { node: Id, part: Part, inputs: (u32, u32), params: (u32, u32) }

/// The order to go through the nodes that are heard, measured or running.
#[derive(Default)]
pub struct Plan { steps: Vec<Step>, inputs: Vec<(Id, Option<u8>, u8)>, params: Vec<(Id, Option<u8>, u8)> }

#[derive(Default)]
pub struct Wiring { roles: Vec<Option<Role>>, wires: Vec<Wire>, changed: bool }

impl Wiring {
    pub fn put(&mut self, id: Id, node: &Node) {
        self.cut(id);
        if self.roles.len() <= id as usize { self.roles.resize(id as usize + 1, None); }
        self.roles[id as usize] = Some(node.role());
        self.changed = true;
    }
    pub fn cut(&mut self, id: Id) {
        if let Some(slot) = self.roles.get_mut(id as usize) { *slot = None; }
        self.wires.retain(|w| w.from != id && w.to != id);
        self.changed = true;
    }
    fn add(&mut self, wire: Wire) { if !self.wires.contains(&wire) { self.wires.push(wire); self.changed = true; } }
    pub fn connect(&mut self, from: Id, side: u8, to: Id, input: u8) { self.add(Wire { from, side, to, at: To::Input(input) }); }
    pub fn connect_param(&mut self, from: Id, side: u8, to: Id, param: u8) { self.add(Wire { from, side, to, at: To::Param(param) }); }
    /// From everything, or from one node, or from one of its parameters.
    pub fn disconnect(&mut self, from: Id, to: Option<Id>, param: Option<u8>) {
        self.wires.retain(|w| w.from != from || to.is_some_and(|to| w.to != to || param.is_some_and(|p| w.at != To::Param(p))));
        self.changed = true;
    }

    /// A new plan, if anything changed since the last.
    pub fn plan(&mut self) -> Option<Box<Plan>> {
        if !std::mem::take(&mut self.changed) { return None; }
        let n = self.roles.len();
        let role = |id: Id| self.roles[id as usize];
        let (mut into, mut out_of) = (vec![Vec::new(); n], vec![Vec::new(); n]);
        for wire in &self.wires {
            if role(wire.from).is_none() || role(wire.to).is_none() { continue; }
            into[wire.to as usize].push(*wire);
            out_of[wire.from as usize].push(*wire);
        }
        // What leads to somewhere that counts.
        let mut live = vec![false; n];
        let mut open: Vec<Id> = (0..n).filter(|i| matches!(self.roles[*i], Some(Role::Sink | Role::Source))).map(|i| i as Id).collect();
        while let Some(id) = open.pop() {
            if std::mem::replace(&mut live[id as usize], true) { continue; }
            open.extend(into[id as usize].iter().map(|w| w.from));
        }
        let group = circles(n, &out_of);
        let mut size = vec![0u32; n];
        for id in 0..n { size[group[id]] += 1; }
        let own = |id: usize| out_of[id].iter().any(|w| w.to as usize == id);
        let split = |id: usize| role(id as Id) == Some(Role::Delay) && (size[group[id]] > 1 || own(id));
        // Depth first from every node: what it needs, then itself. A split delay needs nothing to
        // give, but what moves its time.
        let mut plan = Plan::default();
        #[derive(Clone, Copy, PartialEq)]
        enum Seen { No, Open, Done }
        let mut seen = vec![Seen::No; n];
        let mut takes = Vec::new();
        for root in (0..n).filter(|i| live[*i]) {
            let mut stack = vec![(root, 0usize)];
            while let Some((id, next)) = stack.pop() {
                if next == 0 {
                    if seen[id] != Seen::No { continue; }
                    seen[id] = Seen::Open;
                }
                let needs = |w: &&Wire| !split(id) || matches!(w.at, To::Param(_));
                if let Some((skip, wire)) = into[id].iter().enumerate().skip(next).find(|(_, w)| needs(w)) {
                    stack.push((id, skip + 1));
                    // A circle with no delay in it: left open where it was found.
                    if seen[wire.from as usize] == Seen::No { stack.push((wire.from as usize, 0)); }
                    continue;
                }
                seen[id] = Seen::Done;
                let whole = !split(id);
                self.push(&mut plan, id as Id, if whole { Part::Whole } else { takes.push(id as Id); Part::Give }, &into[id]);
            }
        }
        for id in takes { self.push(&mut plan, id, Part::Take, &into[id as usize]); }
        Some(Box::new(plan))
    }

    fn push(&self, plan: &mut Plan, node: Id, part: Part, wires: &[Wire]) {
        let (inputs, params) = (plan.inputs.len() as u32, plan.params.len() as u32);
        for wire in wires {
            let side = (self.roles[wire.from as usize] == Some(Role::Splitter)).then_some(wire.side);
            match wire.at {
                To::Input(input) if part != Part::Give => plan.inputs.push((wire.from, side, input)),
                To::Param(param) if part != Part::Take => plan.params.push((wire.from, side, param)),
                _ => {}
            }
        }
        plan.steps.push(Step { node, part, inputs: (inputs, plan.inputs.len() as u32), params: (params, plan.params.len() as u32) });
    }
}

/// Tarjan's strongly connected components, without recursion: which circle each node is in.
fn circles(n: usize, out_of: &[Vec<Wire>]) -> Vec<usize> {
    let (mut index, mut low, mut group) = (vec![usize::MAX; n], vec![0; n], vec![usize::MAX; n]);
    let (mut count, mut path, mut held) = (0, Vec::new(), vec![false; n]);
    for root in 0..n {
        if index[root] != usize::MAX { continue; }
        let mut calls = vec![(root, 0)];
        while let Some((id, next)) = calls.pop() {
            if next == 0 { index[id] = count; low[id] = count; count += 1; path.push(id); held[id] = true; }
            else { let child = out_of[id][next - 1].to as usize; if held[child] { low[id] = low[id].min(low[child]); } }
            if let Some(wire) = out_of[id].get(next) {
                calls.push((id, next + 1));
                if index[wire.to as usize] == usize::MAX { calls.push((wire.to as usize, 0)); }
                continue;
            }
            if low[id] == index[id] {
                while let Some(member) = path.pop() { held[member] = false; group[member] = id; if member == id { break; } }
            }
        }
    }
    group
}

// ---- On the audio thread

/// Where the graph has got to, for threads that cannot wait for a report.
#[derive(Default)]
pub struct Clock { pub frame: AtomicU64 }

pub struct Graph {
    nodes: Vec<Option<Box<Node>>>,
    plan: Option<Box<Plan>>,
    headset: Option<Id>,
    frame: u64,
    batches: rtrb::Consumer<Box<Batch>>,
    spent: rtrb::Producer<Box<Batch>>,
    events: rtrb::Producer<(f64, Event)>,
    clock: Arc<Clock>,
    values: [[f32; BLOCK]; 5],
    modulation: [f32; BLOCK],
    input: Signal,
    interleaved: [f32; BLOCK * 2],
}

fn pair(nodes: &mut [Option<Box<Node>>], id: Id) -> Option<&mut Node> { nodes.get_mut(id as usize)?.as_deref_mut() }

impl Graph {
    pub fn new(batches: rtrb::Consumer<Box<Batch>>, spent: rtrb::Producer<Box<Batch>>, events: rtrb::Producer<(f64, Event)>, clock: Arc<Clock>) -> Self {
        let mut nodes: Vec<Option<Box<Node>>> = (0..NODES).map(|_| None).collect();
        nodes[DESTINATION as usize] = Node::new("out", 0.0).map(Box::new);
        Self {
            nodes, plan: None, headset: None, frame: 0, batches, spent, events, clock,
            values: [[0.0; BLOCK]; 5], modulation: [0.0; BLOCK], input: Signal::default(), interleaved: [0.0; BLOCK * 2],
        }
    }

    /// Everything goes, and the clock starts again. Not while the outputs are open.
    pub fn clear(&mut self) {
        while self.batches.pop().is_ok() {}
        for node in self.nodes.iter_mut().skip(1) { *node = None; }
        self.plan = None;
        self.headset = None;
        self.frame = 0;
        self.clock.frame.store(0, Relaxed);
    }

    fn apply(&mut self, op: &mut Op, now: f64) {
        let nodes = &mut self.nodes[..];
        let mut param = |id: Id, which: u8, time: f64, what: Move| {
            if let Some(param) = pair(nodes, id).and_then(|n| n.params.get_mut(which as usize)) { param.add(now, time, what); }
        };
        match op {
            Op::Put(id, node) => { if let Some(slot) = self.nodes.get_mut(*id as usize) { std::mem::swap(slot, node); } }
            Op::Set(id, p, v) => param(*id, *p, 0.0, Move::Set(*v)),
            Op::SetAt(id, p, v, at) => param(*id, *p, *at, Move::Set(*v)),
            Op::Linear(id, p, v, at) => param(*id, *p, *at, Move::Linear(*v)),
            Op::Exponential(id, p, v, at) => param(*id, *p, *at, Move::Exponential(*v)),
            Op::Toward(id, p, v, at, tau) => param(*id, *p, *at, Move::Toward(*v, *tau)),
            Op::Cancel(id, p, at) => { if let Some(param) = pair(nodes, *id).and_then(|n| n.params.get_mut(*p as usize)) { param.plan.retain(|(time, _)| time < at); } }
            Op::Headset(id) => self.headset = *id,
            Op::Mono(id, on) => { if let Some(node) = pair(nodes, *id) { node.mono = *on; } }
            Op::Filter(id, kind) => { if let Some(Node { body: Body::Biquad(filter), .. }) = pair(nodes, *id) { filter.turn(*kind); } }
            Op::Wave(id, wave) => { if let Some(Node { body: Body::Tone(tone), .. }) = pair(nodes, *id) { tone.wave = *wave; } }
            Op::Looped(id, on) => { if let Some(Node { body: Body::Player(player), .. }) = pair(nodes, *id) { player.looped = *on; } }
            Op::Sound(id, sound) => { if let Some(Node { body: Body::Player(player), .. }) = pair(nodes, *id) { std::mem::swap(&mut player.sound, sound); } }
            Op::Room(id, room) => { if let Some(Node { body: Body::Convolver(slot), .. }) = pair(nodes, *id) { std::mem::swap(slot, room); } }
            Op::Curve(id, curve) => { if let Some(Node { body: Body::Shaper(slot), .. }) = pair(nodes, *id) { std::mem::swap(slot, curve); } }
            Op::Tap(id, ring) => { if let Some(Node { body: Body::Out(slot), .. }) = pair(nodes, *id) { std::mem::swap(slot, ring); } }
            Op::Start(id, when, offset, length) => match pair(nodes, *id).map(|n| &mut n.body) {
                Some(Body::Player(player)) => { player.span.start = *when; player.offset = *offset; player.length = *length; }
                Some(Body::Tone(tone)) => tone.span.start = *when,
                _ => {}
            },
            Op::Stop(id, when) => match pair(nodes, *id).map(|n| &mut n.body) {
                Some(Body::Player(Player { span, .. }) | Body::Tone(Tone { span, .. })) => span.stop = *when,
                _ => {}
            },
            Op::Deck(id, op) => {
                let Some(Node { body: Body::Deck(deck), .. }) = pair(nodes, *id) else { return };
                match op {
                    DeckOp::Attach((track, stems), seq) => deck.attach(track, stems, *seq),
                    DeckOp::Exchange((track, stems)) => deck.exchange(track, stems),
                    DeckOp::Unload((track, stems)) => deck.unload(track, stems),
                    DeckOp::Asked(since) => deck.asked = Some(*since),
                    DeckOp::Play(seq, when) => deck.play(*seq, *when, now),
                    DeckOp::Pause(seq) => deck.pause(*seq),
                    DeckOp::Seek(at, seq) => deck.seek(*at, *seq, now),
                    DeckOp::SeekBy(by, seq) => deck.seek_by(*by, *seq),
                    DeckOp::Rate(rate, lock) => deck.set_rate(*rate, *lock),
                    DeckOp::Motor(stop, start) => deck.set_motor(*stop, *start),
                    DeckOp::Reverse(on) => deck.set_reverse(*on),
                    DeckOp::Pitch(semitones, glide) => deck.set_pitch(*semitones, *glide),
                    DeckOp::Loop(looped) => deck.set_loop(*looped),
                    DeckOp::Ahead(ahead) => deck.set_ahead(*ahead),
                    DeckOp::ScrubStart(at) => deck.scrub_start(*at),
                    DeckOp::ScrubMove(at) => deck.scrub_move(*at),
                    DeckOp::ScrubEnd(seq) => deck.scrub_end(*seq),
                    DeckOp::Stems(gains, echo) => deck.set_stem_gains(*gains, *echo),
                }
            }
        }
    }

    /// The next block for the room and for the headset, interleaved stereo.
    pub fn render(&mut self, room: &mut [f32], headset: &mut [f32]) {
        let now = self.frame as f64 / RATE as f64;
        while let Ok(mut batch) = self.batches.pop() {
            for op in &mut batch.ops { self.apply(op, now); }
            if batch.plan.is_some() { std::mem::swap(&mut self.plan, &mut batch.plan); }
            // Full only if nobody has looked for a long time: then it is freed here after all.
            let _ = self.spent.push(batch);
        }
        let plan = self.plan.take();
        for (plan, step) in plan.iter().flat_map(|plan| plan.steps.iter().map(move |step| (plan, step))) {
            // Out of its place while it works, so it can read the others.
            let Some(mut node) = self.nodes.get_mut(step.node as usize).and_then(Option::take) else { continue };
            self.work(plan, step, &mut node, now);
            self.nodes[step.node as usize] = Some(node);
        }
        self.plan = plan;
        for (out, id) in [(room, Some(DESTINATION)), (headset, self.headset)] {
            match id.and_then(|id| pair(&mut self.nodes, id)).filter(|n| !n.out.silent) {
                Some(node) => for (i, frame) in out.chunks_exact_mut(2).enumerate() { frame[0] = node.out.s[0][i]; frame[1] = node.out.s[1][i]; }
                None => out.fill(0.0),
            }
        }
        self.frame += BLOCK as u64;
        self.clock.frame.store(self.frame, Relaxed);
    }

    /// What is connected, added up.
    fn gather(&mut self, wires: &[(Id, Option<u8>, u8)], merger: bool, mono: bool) {
        let input = &mut self.input;
        (input.silent, input.mono) = (true, true);
        input.s = [[0.0; BLOCK]; 2];
        for (from, side, to) in wires {
            let Some(source) = self.nodes[*from as usize].as_deref().map(|n| &n.out).filter(|s| !s.silent) else { continue };
            input.silent = false;
            if merger {
                // Each input is one channel.
                let Some(channel) = input.s.get_mut(*to as usize) else { continue };
                for (i, v) in channel.iter_mut().enumerate() { *v += (source.s[0][i] + source.s[1][i]) * 0.5; }
                input.mono = false;
                continue;
            }
            input.mono &= source.mono || side.is_some();
            for (c, channel) in input.s.iter_mut().enumerate() {
                for (v, add) in channel.iter_mut().zip(&source.s[side.map_or(c, |side| side as usize & 1)]) { *v += add; }
            }
        }
        if mono && !input.mono {
            let [left, right] = &mut input.s;
            for (l, r) in left.iter_mut().zip(right.iter_mut()) { *l = (*l + *r) * 0.5; *r = *l; }
            input.mono = true;
        }
    }

    fn work(&mut self, plan: &Plan, step: &Step, node: &mut Node, now: f64) {
        let Node { body, params, mono, out } = node;
        // Its parameters over this block.
        let wires = &plan.params[step.params.0 as usize..step.params.1 as usize];
        let mut steady = true;
        if step.part != Part::Take {
            for (index, param) in params.iter_mut().enumerate() {
                let mut moved = false;
                for (from, side, _) in wires.iter().filter(|(.., to)| *to as usize == index) {
                    let Some(source) = self.nodes[*from as usize].as_deref().map(|n| &n.out).filter(|s| !s.silent) else { continue };
                    if !std::mem::replace(&mut moved, true) { self.modulation.fill(0.0); }
                    for (i, v) in self.modulation.iter_mut().enumerate() {
                        *v += match side { Some(side) => source.s[*side as usize & 1][i], None => (source.s[0][i] + source.s[1][i]) * 0.5 };
                    }
                }
                steady &= param.block(now, moved.then_some(&self.modulation), &mut self.values[index]);
            }
        }
        if step.part != Part::Give && !matches!(body, Body::Tone(_) | Body::Player(_) | Body::Deck(_) | Body::Mic(_)) {
            self.gather(&plan.inputs[step.inputs.0 as usize..step.inputs.1 as usize], matches!(body, Body::Merger), *mono);
        }
        let (input, values) = (&self.input, &self.values);
        out.silent = input.silent;
        out.mono = input.mono;
        match body {
            Body::Splitter | Body::Merger => if !input.silent { *out = *input },
            Body::Gain => {
                if input.silent || (steady && values[0][0] == 0.0) { out.silent = true; return; }
                let mut loudest = 0f32;
                for c in 0..2 {
                    for ((o, i), g) in out.s[c].iter_mut().zip(&input.s[c]).zip(&values[0]) { *o = i * g; loudest = loudest.max(o.abs()); }
                }
                out.silent = loudest < NOTHING;
            }
            Body::Biquad(filter) => {
                if input.silent && filter.still() { filter.clear(); return; }
                out.silent = false;
                let [frequency, detune, q, gain, _] = values;
                filter.block(RATE, steady, |i| [if detune[i] == 0.0 { frequency[i] } else { (frequency[i] * 2f32.powf(detune[i] / 1200.0)).min(RATE as f32 / 2.0) }, q[i], gain[i]], input, out);
            }
            Body::Delay(delay) => {
                if step.part != Part::Give { delay.take(input); }
                if step.part != Part::Take {
                    out.silent = delay.empty();
                    // What goes round a circle comes back a block later at the earliest.
                    let least = if step.part == Part::Give { BLOCK as f32 } else { 0.0 };
                    if !out.silent { delay.give(|i| (values[0][i] * RATE as f32).max(least), out); }
                    out.mono = false;
                }
                if step.part != Part::Give { delay.turn(); }
            }
            Body::Convolver(room) => {
                out.silent = true;
                let Some(room) = room else { return };
                if input.silent && room.empty() { return; }
                (out.silent, out.mono) = (false, false);
                room.block(input, out);
            }
            Body::Shaper(curve) => {
                let Some(curve) = curve.as_ref().filter(|c| c.len() > 1) else { if !input.silent { *out = *input; } return };
                let last = (curve.len() - 1) as f32;
                let shape = |x: f32| {
                    let place = ((x + 1.0) * 0.5 * last).clamp(0.0, last);
                    let at = (place as usize).min(curve.len() - 2);
                    curve[at] + (curve[at + 1] - curve[at]) * (place - at as f32)
                };
                if input.silent && shape(0.0) == 0.0 { return; }
                out.silent = false;
                for c in 0..2 { for (o, i) in out.s[c].iter_mut().zip(&input.s[c]) { *o = shape(*i); } }
            }
            Body::Panner => {
                if input.silent { return; }
                out.mono = false;
                for i in 0..BLOCK {
                    let (l, r, pan) = (input.s[0][i], input.s[1][i], values[0][i]);
                    let turn = |x: f32| (x * std::f32::consts::FRAC_PI_2).sin_cos();
                    let (left, right) = if input.mono {
                        let (sin, cos) = turn((pan + 1.0) * 0.5);
                        (l * cos, l * sin)
                    } else if pan <= 0.0 {
                        let (sin, cos) = turn(pan + 1.0);
                        (l + r * cos, r * sin)
                    } else {
                        let (sin, cos) = turn(pan);
                        (l * cos, r + l * sin)
                    };
                    (out.s[0][i], out.s[1][i]) = (left, right);
                }
            }
            Body::Limiter(limiter) => {
                if input.silent && limiter.still() { return; }
                *out = *input;
                out.silent = false;
                limiter.block(RATE, std::array::from_fn(|p| values[p][0]), out);
            }
            Body::Meter(peak) => {
                if input.silent { return; }
                *out = *input;
                let loudest = out.s.iter().flatten().fold(0f32, |m, v| m.max(v.abs()));
                // Floats above zero are in order as whole numbers too.
                peak.fetch_max(loudest.to_bits(), Relaxed);
            }
            Body::Out(tap) => {
                if !input.silent { *out = *input; }
                if let Some(ring) = tap {
                    for i in 0..BLOCK { let _ = ring.push([input.s[0][i], input.s[1][i]]); }
                }
            }
            Body::Tone(tone) => {
                (out.silent, out.mono) = (true, true);
                if tone.span.done || now + BLOCK as f64 / RATE as f64 <= tone.span.start { return; }
                out.silent = false;
                let [frequency, detune, ..] = values;
                for i in 0..BLOCK {
                    let t = now + i as f64 / RATE as f64;
                    out.s[0][i] = if t < tone.span.start || t >= tone.span.stop { 0.0 } else {
                        let step = frequency[i] as f64 * if detune[i] == 0.0 { 1.0 } else { 2f64.powf(detune[i] as f64 / 1200.0) } / RATE as f64;
                        let value = tone.wave.at(tone.phase, step.abs());
                        tone.phase = (tone.phase + step).rem_euclid(1.0);
                        value
                    };
                }
                out.s[1] = out.s[0];
                if now + BLOCK as f64 / RATE as f64 > tone.span.stop { tone.span.done = true; let _ = self.events.push((now, Event::Ended(step.node))); }
            }
            Body::Player(player) => {
                (out.silent, out.mono) = (true, true);
                let end = now + BLOCK as f64 / RATE as f64;
                if player.span.done || end <= player.span.start { return; }
                if let Some(sound) = player.sound.take() {
                    (out.silent, out.mono) = (false, sound.channels.len() == 1);
                    player.fill(&sound, now, values, out);
                    player.sound = Some(sound);
                }
                if player.span.done || end > player.span.stop || player.sound.is_none() {
                    player.span.done = true;
                    let _ = self.events.push((now, Event::Ended(step.node)));
                }
            }
            Body::Deck(deck) => {
                (out.mono, out.silent) = (false, true);
                let (events, id, end) = (&mut self.events, step.node, now + BLOCK as f64 / RATE as f64);
                let mut told = [None; 3];
                if deck.render(&mut self.interleaved, now, |what| { if let Some(slot) = told.iter_mut().find(|t| t.is_none()) { *slot = Some(what); } }) {
                    out.silent = false;
                    for (i, frame) in self.interleaved.chunks_exact(2).enumerate() { out.s[0][i] = frame[0]; out.s[1][i] = frame[1]; }
                }
                for what in told.into_iter().flatten() { let _ = events.push((end, Event::Deck(id, deck.seq, what))); }
            }
            Body::Mic(mic) => {
                (out.mono, out.silent) = (false, true);
                // Two blocks in hand before it is let through, and never far behind the voice.
                let waiting = mic.ring.slots();
                if !mic.running && waiting < BLOCK * 4 { return; }
                mic.running = true;
                if waiting > BLOCK * 24 { for _ in 0..waiting - BLOCK * 6 { let _ = mic.ring.pop(); } }
                out.silent = false;
                for i in 0..BLOCK {
                    let frame = mic.reader.pull(mic.step, || mic.ring.pop().ok()).unwrap_or_else(|| { mic.running = false; [0.0; 2] });
                    (out.s[0][i], out.s[1][i]) = (frame[0], frame[1]);
                }
            }
        }
    }
}

impl Wave {
    /// Without the folding a plain edge would bring, and as loud as a browser's (which brings the
    /// overshoot of a square's edges down to 1, and the rest with it).
    fn at(self, phase: f64, step: f64) -> f32 {
        const LEVEL: f64 = 0.848_54;
        // The edge at phase 0, rounded over the sample either side of it.
        let edge = |phase: f64| {
            if phase < step { let t = phase / step; t + t - t * t - 1.0 } else if phase > 1.0 - step { let t = (phase - 1.0) / step; t * t + t + t + 1.0 } else { 0.0 }
        };
        let half = (phase + 0.5).fract();
        (match self {
            Self::Sine => (phase * std::f64::consts::TAU).sin(),
            Self::Square => LEVEL * (if phase < 0.5 { 1.0 } else { -1.0 } + edge(phase) - edge(half)),
            Self::Sawtooth => LEVEL * (2.0 * half - 1.0 - edge(half)),
        }) as f32
    }
}

impl Player {
    fn fill(&mut self, sound: &Sound, now: f64, values: &[[f32; BLOCK]; 5], out: &mut Signal) {
        let frames = sound.channels[0].len();
        let (left, right) = (&sound.channels[0], sound.channels.last().unwrap_or(&sound.channels[0]));
        let own = sound.rate as f64 / RATE as f64;
        for i in 0..BLOCK {
            let t = now + i as f64 / RATE as f64;
            (out.s[0][i], out.s[1][i]) = (0.0, 0.0);
            // Half a frame early is nearer than half a frame late.
            if t + 0.5 / (RATE as f64) < self.span.start || t >= self.span.stop || self.span.done { continue; }
            if !self.begun { self.begun = true; self.at = (self.offset * sound.rate as f64).min(frames as f64); }
            if self.looped && frames > 0 { self.at %= frames as f64; }
            if self.at >= frames as f64 || self.played >= self.length { self.span.done = true; continue; }
            let (at, t) = (self.at as usize, self.at.fract() as f32);
            let next = if at + 1 < frames { at + 1 } else if self.looped { 0 } else { at };
            out.s[0][i] = left[at] + (left[next] - left[at]) * t;
            out.s[1][i] = right[at] + (right[next] - right[at]) * t;
            let mut step = values[0][i].max(0.0) as f64 * own;
            if values[1][i] != 0.0 { step *= 2f64.powf(values[1][i] as f64 / 1200.0); }
            self.at += step;
            self.played += step / sound.rate as f64;
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A graph with its other half, driven without a device.
    pub struct Rig { pub graph: Graph, pub wiring: Wiring, tx: rtrb::Producer<Box<Batch>>, _spent: rtrb::Consumer<Box<Batch>>, pub events: rtrb::Consumer<(f64, Event)> }

    impl Rig {
        pub fn new() -> Self {
            let (tx, rx) = rtrb::RingBuffer::new(1024);
            let (spent, _spent) = rtrb::RingBuffer::new(1024);
            let (events_tx, events) = rtrb::RingBuffer::new(4096);
            let mut wiring = Wiring::default();
            wiring.put(DESTINATION, &Node::new("out", 0.0).unwrap());
            Self { graph: Graph::new(rx, spent, events_tx, Arc::default()), wiring, tx, _spent, events }
        }
        pub fn node(&mut self, id: Id, kind: &str) -> Op {
            let node = Node::new(kind, 1.0).unwrap();
            self.wiring.put(id, &node);
            Op::Put(id, Some(Box::new(node)))
        }
        pub fn send(&mut self, ops: Vec<Op>) {
            let plan = self.wiring.plan();
            assert!(self.tx.push(Box::new(Batch { ops, plan })).is_ok());
        }
        pub fn run(&mut self, seconds: f64) -> Vec<f32> {
            let (mut room, mut cue, mut out) = ([0.0; BLOCK * 2], [0.0; BLOCK * 2], Vec::new());
            for _ in 0..(seconds * RATE as f64 / BLOCK as f64).round() as usize {
                self.graph.render(&mut room, &mut cue);
                out.extend(room.iter().step_by(2));
            }
            out
        }
    }

    fn noise(seconds: f64) -> Arc<Sound> {
        let mut seed = 1u32;
        let channel = (0..(seconds * RATE as f64) as usize).map(|_| { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; seed as f32 / u32::MAX as f32 - 0.5 }).collect();
        Arc::new(Sound { channels: vec![channel], rate: RATE })
    }

    #[test]
    fn a_source_starts_on_its_frame_and_says_when_it_is_over() {
        let mut rig = Rig::new();
        let sound = noise(0.1);
        let make = rig.node(1, "source");
        rig.wiring.connect(1, 0, DESTINATION, 0);
        let at = 1000.0 / RATE as f64;
        rig.send(vec![make, Op::Sound(1, Some(sound.clone())), Op::Start(1, at, 0.0, f64::INFINITY)]);
        let out = rig.run(0.5);
        assert!(out[..1000].iter().all(|v| *v == 0.0));
        assert_eq!(out[1000..1000 + 4800], sound.channels[0][..]);
        assert!(out[5800..].iter().all(|v| *v == 0.0));
        assert!(matches!(rig.events.pop(), Ok((_, Event::Ended(1)))));
        assert!(rig.events.pop().is_err());
    }

    #[test]
    fn parameters_glide_ramp_and_are_cancelled_as_the_specification_says() {
        let mut p = Param::new(1.0, -ANY, ANY);
        let at = |p: &mut Param, from: f64, to: f64| { let mut v = 0.0; for i in (from * RATE as f64) as usize..(to * RATE as f64) as usize + 1 { v = p.step(i as f64 / RATE as f64); } v };
        p.add(0.0, 0.0, Move::Toward(0.0, 0.1));
        assert!((at(&mut p, 0.0, 0.1) - (-1f32).exp()).abs() < 1e-3);
        p.add(0.1, 0.1, Move::Set(0.5));
        p.add(0.1, 0.3, Move::Linear(1.5));
        p.add(0.1, 0.5, Move::Exponential(6.0));
        assert!((at(&mut p, 0.1, 0.2) - 1.0).abs() < 1e-3);
        assert!((at(&mut p, 0.2, 0.4) - 3.0).abs() < 1e-3);
        p.plan.retain(|(t, _)| *t < 0.45);
        assert!((at(&mut p, 0.4, 0.8) - 3.0).abs() < 1e-3);
    }

    #[test]
    fn an_echo_goes_round_and_a_short_delay_is_exact() {
        // noise -> delay (3 ms) -> out, no circle: to the frame.
        let mut rig = Rig::new();
        let sound = noise(0.05);
        let ops = vec![rig.node(1, "source"), rig.node(2, "delay"), Op::Set(2, 0, 48.0 / RATE as f32), Op::Sound(1, Some(sound.clone())), Op::Start(1, 0.0, 0.0, f64::INFINITY)];
        rig.wiring.connect(1, 0, 2, 0);
        rig.wiring.connect(2, 0, DESTINATION, 0);
        rig.send(ops);
        let out = rig.run(0.1);
        assert!(out[48..48 + 2400].iter().zip(&sound.channels[0]).all(|(a, b)| (a - b).abs() < 1e-5));

        // An echo with half fed back: each return half as loud as the one before, then silence.
        let mut rig = Rig::new();
        let click = Arc::new(Sound { channels: vec![vec![1.0]], rate: RATE });
        let ops = vec![rig.node(1, "source"), rig.node(2, "delay"), rig.node(3, "gain"), Op::Set(2, 0, 0.1), Op::Set(3, 0, 0.5), Op::Sound(1, Some(click)), Op::Start(1, 0.0, 0.0, f64::INFINITY)];
        rig.wiring.connect(1, 0, 2, 0);
        rig.wiring.connect(2, 0, 3, 0);
        rig.wiring.connect(3, 0, 2, 0);
        rig.wiring.connect(2, 0, DESTINATION, 0);
        rig.send(ops);
        let out = rig.run(8.0);
        for n in 1..6 { assert!((out[n * 4800] - 0.5f32.powi(n as i32 - 1)).abs() < 1e-3, "{n}: {}", out[n * 4800]); }
        assert!(out[7 * 48_000..].iter().all(|v| *v == 0.0), "the tail must end");
        // Let go of the way back: nothing left in the plan but the straight line.
        rig.wiring.disconnect(3, None, None);
        assert_eq!(rig.wiring.plan().unwrap().steps.iter().filter(|s| s.part != Part::Whole).count(), 0);
    }

    #[test]
    fn a_wave_on_a_gain_moves_it_sample_by_sample() {
        let mut rig = Rig::new();
        let ones = Arc::new(Sound { channels: vec![vec![1.0; RATE as usize]], rate: RATE });
        let ops = vec![rig.node(1, "source"), rig.node(2, "gain"), rig.node(3, "oscillator"), Op::Set(2, 0, 0.0), Op::Set(3, 0, 10.0),
            Op::Sound(1, Some(ones)), Op::Start(1, 0.0, 0.0, f64::INFINITY), Op::Start(3, 0.0, 0.0, 0.0)];
        rig.wiring.connect(1, 0, 2, 0);
        rig.wiring.connect_param(3, 0, 2, 0);
        rig.wiring.connect(2, 0, DESTINATION, 0);
        rig.send(ops);
        let out = rig.run(0.5);
        for i in [0usize, 1200, 2400, 3600, 7777] { assert!((out[i] - (i as f32 / 4800.0 * std::f32::consts::TAU).sin()).abs() < 2e-3, "{i}: {}", out[i]); }
    }

    #[test]
    fn what_nobody_hears_is_not_worked_out() {
        let mut rig = Rig::new();
        for id in 1..6 { let _ = rig.node(id, "gain"); }
        rig.wiring.connect(1, 0, 2, 0);
        rig.wiring.connect(2, 0, DESTINATION, 0);
        rig.wiring.connect(3, 0, 4, 0);
        let plan = rig.wiring.plan().unwrap();
        assert_eq!(plan.steps.iter().map(|s| s.node).collect::<Vec<_>>(), [1, 2, 0]);
        assert!(rig.wiring.plan().is_none());
    }

    fn song(hz: f64, rate: u32, seconds: f64) -> Arc<Pcm> {
        let samples = (0..(seconds * rate as f64) as usize).flat_map(|i| { let v = (i as f64 / rate as f64 * hz * std::f64::consts::TAU).sin() as f32 * 0.5; [v, v] }).collect();
        Arc::new(Pcm::from_track(&super::super::decode::Track { samples, rate }))
    }
    fn hz(signal: &[f32]) -> f64 {
        let tail = &signal[signal.len() / 2..];
        tail.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count() as f64 / (tail.len() as f64 / RATE as f64)
    }
    fn deck(track: Arc<Pcm>, ops: Vec<DeckOp>) -> Rig {
        let mut rig = Rig::new();
        let make = rig.node(1, "deck");
        rig.wiring.connect(1, 0, DESTINATION, 0);
        let mut all = vec![make, Op::Deck(1, DeckOp::Attach((Some(track), None), 1))];
        all.extend(ops.into_iter().map(|op| Op::Deck(1, op)));
        rig.send(all);
        rig
    }
    fn position(rig: &mut Rig) -> f64 {
        let mut last = f64::NAN;
        while let Ok((_, event)) = rig.events.pop() { if let Event::Deck(_, _, Told::Position(at)) = event { last = at; } }
        last
    }

    #[test]
    fn a_deck_plays_at_its_tempo_in_its_key() {
        for (rate, lock, pitch, want) in [(1.25, false, 0.0, 550.0), (1.25, true, 0.0, 440.0), (1.0, true, 12.0, 880.0), (1.25, false, 12.0, 1100.0)] {
            let mut rig = deck(song(440.0, 44_100, 10.0), vec![DeckOp::Rate(rate, lock), DeckOp::Pitch(pitch, 0.0), DeckOp::Play(2, 0.0)]);
            let out = rig.run(3.0);
            assert!((hz(&out) - want).abs() < 6.0, "{rate} {lock} {pitch}: {}", hz(&out));
            let at = position(&mut rig);
            assert!((at - 3.0 * rate).abs() < 0.03, "{at}");
        }
    }

    #[test]
    fn a_deck_waits_for_its_moment_loops_and_jumps_ahead() {
        let mut rig = deck(song(440.0, RATE, 10.0), vec![DeckOp::Play(2, 0.5)]);
        let out = rig.run(1.0);
        assert!(out[..23_800].iter().all(|v| v.abs() < 1e-6) && out[24_300..].iter().any(|v| v.abs() > 0.4));
        // At 1.0 s of song (half a second on) to 5.0 s, into a loop there; also with the stretcher at work.
        for (rate, lock) in [(1.0, true), (1.1, true)] {
            let mut rig = deck(song(440.0, RATE, 10.0), vec![DeckOp::Rate(rate, lock), DeckOp::Ahead(Some((1.0, 5.0, false, Some((5.0, 5.5))))), DeckOp::Play(2, 0.0)]);
            rig.run(4.0);
            let mut ahead = 0;
            let mut last = 0.0;
            while let Ok((_, event)) = rig.events.pop() {
                match event { Event::Deck(1, 2, Told::Ahead(_)) => ahead += 1, Event::Deck(1, 2, Told::Position(at)) => last = at, _ => {} }
            }
            assert_eq!(ahead, 1);
            assert!((5.0..5.5).contains(&last), "{last}");
        }
        // To the end, and it says so.
        let mut rig = deck(song(440.0, RATE, 1.0), vec![DeckOp::Play(7, 0.0)]);
        rig.run(1.5);
        let mut ended = 0;
        while let Ok((_, event)) = rig.events.pop() { if matches!(event, Event::Deck(1, 7, Told::Ended)) { ended += 1; } }
        assert_eq!(ended, 1);
    }

    #[test]
    fn a_deck_in_a_mix_makes_up_for_the_way_a_message_took() {
        for (rate, lock) in [(1.0, true), (1.1, true), (1.1, false)] {
            let mut rig = deck(song(440.0, RATE, 10.0), vec![DeckOp::Rate(rate, lock), DeckOp::Play(2, 0.0)]);
            rig.run(1.0);
            // Asked for 50 ms ago, then half a second more.
            rig.send(vec![Op::Deck(1, DeckOp::Asked(0.95)), Op::Deck(1, DeckOp::Seek(5.0, 3))]);
            rig.run(0.5);
            let at = position(&mut rig);
            assert!((at - (5.0 + 0.55 * rate)).abs() < 0.02, "{at}");
        }
    }
}
