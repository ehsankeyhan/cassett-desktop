import type { DjDeck, DjEngine } from '@/lib/dj/engine';
import { cueSlot } from '@/lib/dj/pads';
import type { RustNode } from './web-audio';
import { post } from './web-audio';

/**
 * Tells Rust what a controller's faders, knobs and buttons mean on each deck just now, so it can
 * act on them the moment they move (src-tauri/src/desk.rs has the other half, and the same
 * formulas). The page still handles every message itself, for the screen and for all the rest.
 */
type Parts = {
  node: (RustNode & { parts: unknown; inStep: unknown }) | null;
  trim: RustNode; bands: Record<'high' | 'mid' | 'low', RustNode>; lowpass: RustNode; highpass: RustNode; early: RustNode; channel: RustNode; output: RustNode;
  autoEq: number | null; preview: number | null; scrub: unknown; nudge: number; correction: number; brake: number; speed: number;
  settings: DjEngine['state']['settings'];
};
const RESONANCE = { low: 8.4, medium: 13.4, high: 18.4 };

function strip(engine: DjEngine, deck: DjDeck) {
  const own = deck as unknown as Parts, { state: s } = deck, { settings } = engine.state;
  const synced = s.synced && deck.peer?.state.playing;
  return {
    deck: deck.index, node: own.node?.id ?? 0,
    trim: own.trim.id, high: own.bands.high.id, mid: own.bands.mid.id, low: own.bands.low.id, lowpass: own.lowpass.id, highpass: own.highpass.id,
    early: own.early.id, channel: own.channel.id, post: settings.fxRouting === 'post', output: own.output.id,
    side: { left: -1, right: 1, thru: 0 }[engine.fadingSide(deck)], isolator: settings.eqType === 'isolator', line: settings.lineCurve,
    resonance: RESONANCE[settings.resonance], padFilter: s.padFilter, lowHeld: own.autoEq !== null, tempoRange: s.tempoRange, vinyl: s.vinyl,
    ready: s.status === 'ready',
    // Play and Cue mean just that: nobody to come in with, nothing held, reversed or run out.
    plain: own.preview == null && !own.scrub && s.effect !== 'reverse' && (s.playing || (!synced && deck.position() < s.duration - .1)),
    cue: s.cue, hotCues: Array.from({ length: 8 }, (_, pad) => s.hotCues[cueSlot(deck, pad)] ?? null), cueTab: s.padMode === 'cues',
    playOnCue: settings.playOnCue, snap: !s.quant || !settings.quantCues ? false : settings.quantCues === 1 ? true : null, beat: s.bpm ? 60 / s.bpm : 0,
  };
}

export function watchDesk(engine: DjEngine) {
  const said = new Map<string, string>(), grids = new Map<number, readonly number[]>(), watched = new Set<DjDeck>();
  let waiting = false;
  const tell = () => {
    waiting = false;
    if ((engine.context.state as string) === 'closed') return;
    const say = (name: string, message: object) => {
      const text = JSON.stringify(message);
      if (said.get(name) === text) return;
      said.set(name, text);
      post({ t: name.split(':')[0], ...message });
    };
    for (const deck of engine.decks) {
      if (!watched.has(deck)) { watched.add(deck); deck.subscribe(later); }
      const own = deck as unknown as Parts;
      if (own.node) own.node.inStep ??= () => !!deck.peer?.state.playing || !!deck.state.effect;
      if (own.node) own.node.parts ??= () => ({ base: deck.rate(), nudge: own.nudge, correction: own.correction, scale: own.brake * own.speed, lock: deck.state.keyLock });
      say(`strip:${deck.index}`, strip(engine, deck));
      if (grids.get(deck.index) !== deck.state.beatsMs) { grids.set(deck.index, deck.state.beatsMs); post({ t: 'grid', deck: deck.index, beats: deck.state.beatsMs }); }
    }
    const { master, headsetOut, headsetCue, headsetMaster } = engine as unknown as Record<string, RustNode>, { settings } = engine.state;
    say('console', { master: master.id, headsetOut: headsetOut.id, headsetCue: headsetCue.id, headsetMaster: headsetMaster.id,
      headroom: 10 ** (settings.headroom / 20), curve: settings.crossfaderCurve, inverted: settings.invertCrossfader });
  };
  const later = () => { if (!waiting) { waiting = true; queueMicrotask(tell); } };
  engine.subscribe(later);
  later();
}
