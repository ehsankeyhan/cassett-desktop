import { Channel, invoke } from '@tauri-apps/api/core';
import { hardware } from './hardware';

/**
 * Web Audio as the DJ console uses it, with the sound made by Rust (src-tauri/src/audio/graph.rs).
 * The console's engine, effects, sampler and looper are the web app's own files: vite.config.ts
 * gives them these classes in place of the browser's. Each call here becomes one line of what
 * `audio_send` carries out; everything asked for in one turn takes effect together.
 */
export const RATE = 48000;

/* ── To Rust, strictly in order ── */

type Op = { t: string } & Record<string, unknown>;
type Batch = { messages: Op[]; seen: number[]; during: number[] };
const jobs: (Batch | (() => Promise<unknown>))[] = [];
let sending = false;

async function flush() {
  if (sending) return;
  sending = true;
  // The rest of this turn goes along.
  await null;
  for (let job = jobs.shift(); job; job = jobs.shift()) {
    try { await (typeof job === 'function' ? job() : invoke('audio_send', job)); } catch (error) { console.error('[dj] audio', error); }
  }
  sending = false;
}
export function post(op: Op) {
  let batch = jobs[jobs.length - 1];
  if (!batch || typeof batch === 'function') jobs.push(batch = { messages: [], seen: [], during: [] });
  batch.messages.push(op);
  batch.seen.push(hardware.seen);
  batch.during.push(hardware.during);
  void flush();
}
/** Something other than the graph's own messages, in its place between them. */
export function run<T>(job: () => Promise<T>): Promise<T> {
  return new Promise((resolve, reject) => { jobs.push(() => job().then(resolve, reject)); void flush(); });
}

/** Numbers and blobs in one answer (`pack` in commands.rs). */
export function unpack<T>(answer: ArrayBuffer): { head: T; rest: number } {
  const size = new DataView(answer).getUint32(0, true);
  return { head: JSON.parse(new TextDecoder().decode(new Uint8Array(answer, 4, size))) as T, rest: 4 + size };
}
const finite = (value: number) => { if (!Number.isFinite(value)) throw new TypeError('The value is not a finite number'); return value; };

/* ── Names for things ── */

// A name comes free when nothing in the page can reach its node any more, as in the browser.
let next = 1, period = 0;
let free: number[] = [];
const gone = new FinalizationRegistry<{ id: number; period: number; nodes: Set<number> }>(node => {
  if (node.period === period) { node.nodes.delete(node.id); release(node.id); }
});
function release(id: number) { post({ t: 'free', id }); free.push(id); }
/** Rust has places for 16384 nodes; the oldest free name goes first. */
function takeId() {
  const id = (free.length > 256 || next > 16000 ? free.shift() : undefined) ?? next++;
  if (id >= 16384) throw new Error('too many audio nodes');
  return id;
}

let sounds = 0, songs = 0, streams = 0;
const forgotten = { sounds: [] as number[], songs: [] as number[] };
function forget(kind: 'sounds' | 'songs', id: number) {
  if (!forgotten.sounds.length && !forgotten.songs.length) setTimeout(() => {
    const list = { sounds: forgotten.sounds.splice(0), songs: forgotten.songs.splice(0) };
    void run(() => invoke('sound_forget', list)).catch(() => undefined);
  }, 1000);
  forgotten[kind].push(id);
}
const unheard = new FinalizationRegistry<number>(id => forget('sounds', id));
const unplayed = new FinalizationRegistry<number>(id => forget('songs', id));

/* ── Nodes ── */

type Move = { kind: 'set' | 'linear' | 'exponential' | 'toward'; v: number; at: number; tau: number };

class Param {
  private moves: Move[] = [];
  private aim: { v: number; tau: number } | null = null;
  private since = 0;
  constructor(readonly node: RustNode, readonly p: number, private from: number) {}
  private glided(time: number, from = this.from, aim = this.aim, since = this.since) {
    return aim ? aim.v + (from - aim.v) * Math.exp(-Math.max(0, time - since) / aim.tau) : from;
  }
  /** The value at a moment, by the specification's rules; `keep` makes that moment the new start. */
  private at(time: number, keep = false) {
    let { from, aim, since } = this, passed = 0;
    for (const move of this.moves) {
      const ramp = move.kind === 'linear' || move.kind === 'exponential';
      if (move.at > time) {
        if (!ramp) break;
        const x = (time - since) / (move.at - since);
        if (keep) break;
        return move.kind === 'linear' ? from + (move.v - from) * x : from * (move.v / from) ** x;
      }
      from = ramp || move.kind === 'set' ? move.v : this.glided(move.at, from, aim, since);
      aim = move.kind === 'toward' ? { v: move.v, tau: Math.max(move.tau, 1e-6) } : null;
      since = move.at;
      passed++;
    }
    if (keep) { this.moves.splice(0, passed); Object.assign(this, { from, aim, since }); }
    return this.glided(time, from, aim, since);
  }
  private plan(kind: Move['kind'], v: number, at: number, tau = 0) {
    const now = this.node.context.currentTime, time = Math.max(now, finite(at));
    this.at(now, true);
    const place = this.moves.findIndex(move => move.at > time);
    this.moves.splice(place < 0 ? this.moves.length : place, 0, { kind, v: finite(v), at: time, tau });
    this.node.tell({ t: kind === 'set' ? 'setAt' : kind, p: this.p, v, at: time, ...(kind === 'toward' && { tau: finite(tau) }) });
    return this;
  }
  get value() { return this.at(this.node.context.currentTime); }
  set value(v: number) {
    this.at(this.node.context.currentTime, true);
    this.from = finite(v); this.aim = null; this.since = this.node.context.currentTime;
    this.node.tell({ t: 'set', p: this.p, v });
  }
  setValueAtTime(v: number, at: number) { return this.plan('set', v, at); }
  linearRampToValueAtTime(v: number, at: number) { return this.plan('linear', v, at); }
  exponentialRampToValueAtTime(v: number, at: number) { return this.plan('exponential', v, at); }
  setTargetAtTime(v: number, at: number, tau: number) { return this.plan('toward', v, at, tau); }
  cancelScheduledValues(at: number) {
    this.at(this.node.context.currentTime, true);
    this.moves = this.moves.filter(move => move.at < at);
    this.node.tell({ t: 'cancel', p: this.p, at: finite(at) });
    return this;
  }
}

export class RustNode extends EventTarget {
  id: number;
  /** What it plays into: held, so that a chain lives as long as its start. */
  private outs: { to: RustNode; p?: number }[] = [];
  private channels = 2;
  private mode = 'max';
  /** Over for good: its place in the graph is given back at once. */
  protected spent = false;
  constructor(readonly context: RustContext, kind: string | null, size = 0) {
    super();
    this.id = kind ? takeId() : 0;
    if (!kind) return;
    context.nodes.add(this.id);
    gone.register(this, { id: this.id, period, nodes: context.nodes }, this);
    this.tell({ t: 'node', kind, size });
  }
  tell(op: Op) { if (!this.spent && this.context.state !== 'closed') post({ ...op, id: this.id }); }
  connect(to: RustNode | Param, side = 0, input = 0) {
    if (to instanceof Param) {
      this.outs.push({ to: to.node, p: to.p });
      this.tell({ t: 'drive', side, to: to.node.id, p: to.p });
      return undefined;
    }
    this.outs.push({ to });
    this.tell({ t: 'connect', side, to: to.id, input });
    return to;
  }
  disconnect(to?: RustNode | Param) {
    const node = to instanceof Param ? to.node : to, p = to instanceof Param ? to.p : undefined;
    this.outs = node ? this.outs.filter(out => out.to !== node || out.p !== p) : [];
    this.tell({ t: 'disconnect', ...(node && { to: node.id }), ...(p !== undefined && { p }) });
  }
  protected end() {
    if (this.spent) return;
    this.spent = true;
    gone.unregister(this);
    this.context.nodes.delete(this.id);
    release(this.id);
  }
  get channelCount() { return this.channels; }
  set channelCount(count) { this.channels = count; this.tell({ t: 'mono', on: this.mode === 'explicit' && count === 1 }); }
  get channelCountMode() { return this.mode; }
  set channelCountMode(mode) { this.mode = mode; this.tell({ t: 'mono', on: mode === 'explicit' && this.channels === 1 }); }
}

class Gain extends RustNode {
  readonly gain = new Param(this, 0, 1);
  constructor(context: RustContext) { super(context, 'gain'); }
}
class Biquad extends RustNode {
  readonly frequency = new Param(this, 0, 350);
  readonly detune = new Param(this, 1, 0);
  readonly Q = new Param(this, 2, 1);
  readonly gain = new Param(this, 3, 0);
  private kind = 'lowpass';
  constructor(context: RustContext) { super(context, 'biquad'); }
  get type() { return this.kind; }
  set type(kind) { this.kind = kind; this.tell({ t: 'type', kind }); }
}
class Delay extends RustNode {
  readonly delayTime = new Param(this, 0, 0);
  constructor(context: RustContext, seconds: number) { super(context, 'delay', seconds); }
}
class Panner extends RustNode {
  readonly pan = new Param(this, 0, 0);
  constructor(context: RustContext) { super(context, 'panner'); }
}
class Compressor extends RustNode {
  readonly threshold = new Param(this, 0, -24);
  readonly knee = new Param(this, 1, 30);
  readonly ratio = new Param(this, 2, 12);
  readonly attack = new Param(this, 3, .003);
  readonly release = new Param(this, 4, .25);
  constructor(context: RustContext) { super(context, 'compressor'); }
}
class Shaper extends RustNode {
  private shape: Float32Array | null = null;
  constructor(context: RustContext) { super(context, 'shaper'); }
  get curve() { return this.shape; }
  set curve(curve) { this.shape = curve; this.tell({ t: 'curve', curve: curve && [...curve] }); }
}
class Reverb extends RustNode {
  private sound: RustBuffer | null = null;
  constructor(context: RustContext) { super(context, 'convolver'); }
  get buffer() { return this.sound; }
  set buffer(sound) { this.sound = sound; this.tell({ t: 'room', sound: sound?.upload() ?? null }); }
}

/** The loudest sample since the last report stands for the whole window: the console reads only its peak. */
class Analyser extends RustNode {
  fftSize = 2048;
  smoothingTimeConstant = .8;
  peak = 0;
  constructor(context: RustContext) { super(context, 'analyser'); context.meters.set(this.id, new WeakRef(this)); }
  getFloatTimeDomainData(data: Float32Array) { data.fill(0); data[0] = this.peak; }
}

/** What starts at a moment and is over at another. While it plays it is held, as the browser does. */
class Scheduled extends RustNode {
  onended: ((event: Event) => void) | null = null;
  private started = false;
  protected begin(at: number, offset = 0, length?: number) {
    if (this.started) throw new DOMException('Already started', 'InvalidStateError');
    this.started = true;
    this.context.playing.set(this.id, this);
    this.tell({ t: 'start', at: finite(at), offset, ...(length !== undefined && { length }) });
  }
  stop(at = 0) {
    if (!this.started) throw new DOMException('Not started', 'InvalidStateError');
    this.tell({ t: 'stop', at: finite(at) });
  }
  /** Rust says it is over. */
  over() {
    this.context.playing.delete(this.id);
    this.end();
    const event = new Event('ended');
    this.onended?.(event);
    this.dispatchEvent(event);
  }
}
class Oscillator extends Scheduled {
  readonly frequency = new Param(this, 0, 440);
  readonly detune = new Param(this, 1, 0);
  private wave = 'sine';
  constructor(context: RustContext) { super(context, 'oscillator'); }
  get type() { return this.wave; }
  set type(kind) { this.wave = kind; this.tell({ t: 'type', kind }); }
  start(at = 0) { this.begin(at); }
}
class Source extends Scheduled {
  readonly playbackRate = new Param(this, 0, 1);
  readonly detune = new Param(this, 1, 0);
  private sound: RustBuffer | null = null;
  private looped = false;
  constructor(context: RustContext) { super(context, 'source'); }
  get buffer() { return this.sound; }
  set buffer(sound) { this.sound = sound; this.tell({ t: 'sound', sound: sound?.upload() ?? null }); }
  get loop() { return this.looped; }
  set loop(on) { this.looped = on; this.tell({ t: 'looped', on }); }
  start(at = 0, offset = 0, length?: number) { this.begin(at, offset, length); }
}

/* ── Sounds ── */

/** Samples the page can read and write, sent to Rust when something first plays them. */
export class RustBuffer {
  private sound = 0;
  constructor(private data: Float32Array<ArrayBuffer>[], readonly sampleRate: number, sound = 0) { if (sound) this.known(sound); }
  private known(sound: number) { this.sound = sound; unheard.register(this, sound); }
  get numberOfChannels() { return this.data.length; }
  get length() { return this.data[0].length; }
  get duration() { return this.length / this.sampleRate; }
  getChannelData(channel: number) { return this.data[channel]; }
  copyToChannel(from: Float32Array, channel: number, start = 0) { this.data[channel].set(from.subarray(0, this.length - start), start); }
  upload() {
    if (!this.sound) {
      this.known(++sounds);
      const { sound } = this;
      // Read when its turn comes: what the page still writes to it in this turn is in it.
      void run(() => {
        const bytes = new Float32Array(this.length * this.data.length);
        this.data.forEach((channel, i) => bytes.set(channel, i * this.length));
        return invoke('sound_make', new Uint8Array(bytes.buffer), { headers: { sound: `${sound}`, rate: `${this.sampleRate}`, channels: `${this.data.length}` } });
      }).catch(error => console.error('[dj] sound', error));
    }
    return this.sound;
  }
}

/** A song's file, which stays in Rust: the page only passes it on (`song.ts`). */
export class SongBytes {
  /** Decoded and waiting for a deck. */
  waiting = false;
  seconds = 0;
  constructor(readonly song: number, readonly byteLength: number) { unplayed.register(this, song); }
  static claim() { return ++songs; }
  slice() { return this; }
}
/** What a deck is given to play. */
export class SongBuffer {
  constructor(readonly bytes: SongBytes) {}
  get duration() { return this.bytes.seconds; }
}

/* ── Streams: the microphone, the headset and recordings ── */

export class RustStream {
  private track = Object.assign(new EventTarget(), { stop: () => undefined });
  /** `node`: what plays into it. Without one it is the microphone `id`. */
  constructor(readonly id: number, readonly node: RustNode | null) {}
  getTracks() { return [this.track]; }
  getAudioTracks() { return [this.track]; }
}
class StreamOut extends RustNode {
  readonly stream = new RustStream(0, this);
  constructor(context: RustContext) { super(context, 'out'); }
}
class StreamIn extends RustNode {
  constructor(context: RustContext, stream: RustStream) {
    super(context, 'gain');
    // In the place of the node just made: the microphone itself.
    this.tell({ t: 'microphone', stream: stream.id });
  }
}
export async function openMicrophone(device?: string) {
  const stream = new RustStream(++streams, null);
  await invoke('microphone_open', { stream: stream.id, device: device || null });
  return { stream, close: () => void run(() => invoke('microphone_close', { stream: stream.id })).catch(() => undefined) };
}

const mac = /Mac/.test(navigator.userAgent);
class RustRecorder {
  state: 'inactive' | 'recording' = 'inactive';
  ondataavailable: ((event: { data: Blob }) => void) | null = null;
  onstop: (() => void) | null = null;
  private out: RustNode;
  /** macOS writes AAC by itself; elsewhere a recording is a WAV. */
  static isTypeSupported(type: string) { return mac && type.startsWith('audio/mp4'); }
  constructor(stream: RustStream, private options: { mimeType?: string } = {}) {
    if (stream.node) { this.out = stream.node; return; }
    const context = current!;
    this.out = new StreamOut(context);
    new StreamIn(context, stream).connect(this.out);
  }
  start() {
    this.state = 'recording';
    const small = !!this.options.mimeType, onFile = new Channel<ArrayBuffer>(file => {
      this.ondataavailable?.({ data: new Blob([new Uint8Array(file)], { type: small ? 'audio/mp4' : 'audio/wav' }) });
      this.onstop?.();
    });
    void run(() => invoke('record_file', { node: this.out.id, small, onFile })).catch(error => console.error('[dj] recording', error));
  }
  stop() {
    if (this.state === 'inactive') return;
    this.state = 'inactive';
    void run(() => invoke('record_stop', { node: this.out.id })).catch(() => undefined);
  }
}

/** The headset: the one element the console plays a stream into. */
class HeadsetElement {
  private stream: RustStream | null = null;
  private on = false;
  private device = '';
  get srcObject() { return this.stream; }
  set srcObject(stream) { this.stream = stream; if (!stream) this.pause(); }
  play() { if (!this.on) { this.on = true; this.apply(); } return Promise.resolve(); }
  pause() { if (this.on) { this.on = false; this.apply(); } }
  setSinkId(device: string) { this.device = device; if (this.on) this.apply(); return Promise.resolve(); }
  private apply() {
    const context = this.stream?.node?.context ?? current;
    if (!context || context.state === 'closed') return;
    post({ t: 'headset', id: this.on ? this.stream?.node?.id ?? null : null });
    context.route({ headset: this.on ? this.device : null });
  }
}

/* ── Worklets: the deck's player and the recorder, both of them Rust's own ── */

type DeckNews = { id: number; seq: number; at: number; seconds: number; what: 'pos' | 'ahead' | 'ended' };
const DECK_WORDS: Record<string, string> = { 'stop-time': 'stopTime', 'scrub-start': 'scrubStart', 'scrub-move': 'scrubMove', 'scrub-end': 'scrubEnd' };

class Worklet extends RustNode {
  readonly port: { onmessage: ((event: { data: any }) => void) | null; postMessage: (message: any) => void };
  /** What the deck's rate is made of, for a tempo fader moved on the controller (`desk.ts`). */
  parts: (() => Record<string, unknown>) | null = null;
  /** Whether where it goes has to agree with something that is playing: another deck, or an effect of its own. */
  inStep: (() => boolean) | null = null;
  constructor(context: RustContext, readonly name: string) {
    super(context, name === 'dj-deck' ? 'deck' : 'out');
    this.port = { onmessage: null, postMessage: message => this.take(message) };
    if (name === 'dj-deck') { context.decks.set(this.id, new WeakRef(this)); return; }
    const onBlock = new Channel<ArrayBuffer>(block => this.port.onmessage?.({ data: block.byteLength ? new Int16Array(block) : null }));
    void run(() => invoke('record_blocks', { node: this.id, onBlock })).catch(error => console.error('[dj] recording', error));
  }
  private take(message: any) {
    if (this.name !== 'dj-deck') { void run(() => invoke('record_stop', { node: this.id })).catch(() => undefined); return; }
    if (message.type === 'buffer') {
      const { bytes } = message.left as SongBuffer;
      bytes.waiting = false;
      this.tell({ t: 'song', song: bytes.song, seq: message.seq });
      return;
    }
    const { type, ...rest } = message;
    this.tell({ t: DECK_WORDS[type] ?? type, ...rest, ...(type === 'rate' && this.parts?.()), ...((type === 'seek' || type === 'play') && this.inStep?.() && { since: this.context.currentTime }) });
  }
  hear(news: DeckNews) { this.port.onmessage?.({ data: { type: news.what, frame: news.seconds * RATE, time: news.at, seq: news.seq } }); }
}

/* ── The context ── */

type Report = { clock: number; ended: number[]; decks: DeckNews[]; peaks: [number, number][] };
let current: RustContext | null = null;
const open = new Set<RustContext>();

export class RustContext extends EventTarget {
  readonly sampleRate = RATE;
  readonly destination: RustNode;
  readonly audioWorklet = { addModule: () => Promise.resolve() };
  state: 'running' | 'closed' = 'running';
  readonly nodes = new Set<number>();
  readonly playing = new Map<number, Scheduled>();
  readonly meters = new Map<number, WeakRef<Analyser>>();
  readonly decks = new Map<number, WeakRef<Worklet>>();
  private outputs: { master: string; headset: string | null } = { master: '', headset: null };
  private routing = false;
  private moved = performance.now();
  private watch: ReturnType<typeof setInterval>;

  constructor() {
    super();
    this.destination = new RustNode(this, null);
    current = this;
    open.add(this);
    this.route({});
    const onReport = new Channel<Report>(report => { if (this.state !== 'closed') this.hear(report); });
    void run(() => invoke('audio_subscribe', { onReport })).catch(error => console.error('[dj] reports', error));
    // The device went (a headset pulled out, a sound card switched off): the sound comes back on
    // what is there now.
    this.watch = setInterval(() => { if (performance.now() - this.moved > 2000 && !this.routing) { this.moved = performance.now(); this.route({}); } }, 1000);
  }

  /** Opens the outputs again where one of them is another. */
  route(change: Partial<typeof this.outputs>) {
    this.outputs = { ...this.outputs, ...change };
    if (this.routing) return;
    this.routing = true;
    void run(async () => {
      this.routing = false;
      if (this.state === 'closed') return;
      const { master, headset } = this.outputs;
      const set = (to: typeof this.outputs) => invoke('audio_set_devices', to);
      // One that is not there now: the system's own until it is.
      await set({ master, headset }).catch(() => set({ master, headset: null })).catch(() => set({ master: '', headset: null }));
      this.moved = performance.now();
    }).catch(error => console.error('[dj] outputs', error));
  }
  setSinkId(master: string) { if (master !== this.outputs.master) this.route({ master }); return Promise.resolve(); }

  /* The clock: Rust says how far the sound is worked out, about 30 times a second, and this page's
     own clock carries it on from there. A report is only ever late, so the furthest is the truest. */
  private ahead: number[] = [];
  private offset: number | null = null;
  private shown = 0;
  get currentTime() {
    // Standing still when the sound does.
    const now = Math.min(performance.now(), this.moved + 250) / 1000;
    if (this.offset !== null) this.shown = Math.max(this.shown, now + this.offset);
    return this.shown;
  }
  private hear(report: Report) {
    const now = performance.now(), offset = report.clock - now / 1000;
    this.moved = now;
    if (this.offset === null || Math.abs(offset - this.offset) > .1) { this.ahead = [offset]; this.offset = offset; if (report.clock < this.shown - 1) this.shown = report.clock; }
    else {
      this.ahead.push(offset);
      if (this.ahead.length > 60) this.ahead.shift();
      this.offset += (Math.max(...this.ahead) - this.offset) * .2;
    }
    for (const [id, peak] of report.peaks) { const meter = this.meters.get(id)?.deref(); if (meter) meter.peak = peak; else this.meters.delete(id); }
    for (const id of report.ended) this.playing.get(id)?.over();
    for (const news of report.decks) this.decks.get(news.id)?.deref()?.hear(news);
  }

  resume() { return Promise.resolve(); }
  suspend() { return Promise.resolve(); }
  close() {
    if (this.state === 'closed') return Promise.resolve();
    clearInterval(this.watch);
    this.nodes.forEach(id => post({ t: 'disconnect', id }));
    this.playing.clear();
    this.state = 'closed';
    open.delete(this);
    if (current === this) current = [...open].pop() ?? null;
    // Another console is open already: this one is silent, and its nodes go as the page lets go of them.
    if (open.size) return Promise.resolve();
    period++; next = 1; free = [];
    return run(() => invoke('audio_release')).then(() => undefined, () => undefined);
  }

  createGain() { return new Gain(this); }
  createBiquadFilter() { return new Biquad(this); }
  createDelay(seconds = 1) { return new Delay(this, seconds); }
  createConvolver() { return new Reverb(this); }
  createWaveShaper() { return new Shaper(this); }
  createStereoPanner() { return new Panner(this); }
  createDynamicsCompressor() { return new Compressor(this); }
  createOscillator() { return new Oscillator(this); }
  createBufferSource() { return new Source(this); }
  createAnalyser() { return new Analyser(this); }
  createChannelSplitter(count = 6) { return new RustNode(this, 'splitter', count); }
  createChannelMerger(count = 6) { return new RustNode(this, 'merger', count); }
  createMediaStreamDestination() { return new StreamOut(this); }
  createMediaStreamSource(stream: RustStream) { return new StreamIn(this, stream); }
  createBuffer(channels: number, length: number, rate: number) {
    return new RustBuffer(Array.from({ length: channels }, () => new Float32Array(Math.floor(length))), rate);
  }
  async decodeAudioData(file: ArrayBuffer | SongBytes) {
    if (file instanceof SongBytes) {
      // Its decoded sound went to a deck and is asked for again.
      if (!file.waiting) { await invoke('song_decode', { song: file.song, again: true }); file.waiting = true; }
      return new SongBuffer(file);
    }
    const sound = ++sounds, answer = await invoke<ArrayBuffer>('sound_decode', new Uint8Array(file), { headers: { sound: `${sound}` } });
    const { head, rest } = unpack<{ channels: number; frames: number; rate: number }>(answer);
    return new RustBuffer(Array.from({ length: head.channels }, (_, i) => new Float32Array(answer, rest + i * head.frames * 4, head.frames)), head.rate, sound);
  }
}

/* ── In place of the browser's own, in the console's files ── */
export { RustContext as AudioContext, Worklet as AudioWorkletNode, HeadsetElement as Audio, RustRecorder as MediaRecorder };
