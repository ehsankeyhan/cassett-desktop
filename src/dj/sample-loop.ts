import { invoke } from '@tauri-apps/api/core';
import type { DjDeck } from '@/lib/dj/engine';
import { idOf } from '../rust-sampler';

/**
 * A repeating pad on the desktop (the sampler's Loop, and each hit Manual records): the web's bank
 * repeats a sound with a looping Web Audio source, which Rust's sampler does not have. Here the
 * repeat is clocked in Rust instead, so it stays on the beat. The deck's own logic (which pad,
 * when, over how many beats) is the web's, unchanged.
 */
type Bank = {
  buffers: (AudioBuffer | null)[];
  change: (slot: number, next: { playing: boolean }) => void;
  loop: (slot: number, at: number, beatSeconds: number, loopBeats?: number, deck?: number) => void;
  looping: (slot: number) => boolean;
  stop: (slot?: number) => void;
  play: (slot: number, at?: number, deck?: number, cue?: { deck: number; seconds: number }) => void;
  held: Set<number>;
  playing: Set<unknown>[];
  level: (slot: number, deck?: number) => { carry?: (id: number) => void };
  __rustLoops?: boolean;
};

/** Sends the bank's repeats to Rust. The bank is shared by both decks: wrapped once. */
export function wrapSamplePads(deck: DjDeck) {
  const bank = (deck as unknown as { samples: Bank | null }).samples;
  if (!bank || bank.__rustLoops) return;
  bank.__rustLoops = true;
  const repeating = new Map<number, number>(); // slot → sound id
  const once = bank.stop.bind(bank);
  // `at` is on the sampler's clock (rust-sampler.ts): seconds of performance.now().
  bank.loop = (slot, at, beatSeconds, loopBeats, deck) => {
    const buffer = bank.buffers[slot];
    if (!buffer) return;
    const beats = loopBeats && loopBeats > 0 ? loopBeats
      : Math.min(16, 2 ** Math.max(0, Math.ceil(Math.log2(buffer.duration / beatSeconds - 0.02))));
    const id = idOf(buffer);
    repeating.set(slot, id);
    bank.level(slot, deck).carry?.(id); // the pad's own level, as a one-shot gets it
    void invoke('sampler_play', { id, delay: Math.max(0, at - performance.now() / 1000), period: beats * beatSeconds, deck: deck ?? null });
    bank.change(slot, { playing: true });
  };
  bank.looping = slot => repeating.has(slot);
  // A hit meant for a beat of a deck's song: Rust fires it when that deck gets there, to the
  // sample, whatever the tempo does on the way. A time counted here would be a few milliseconds off.
  const timed = bank.play.bind(bank);
  bank.play = (slot, at = 0, deck, cue) => {
    const buffer = bank.buffers[slot];
    if (!cue || !buffer) { timed(slot, at, deck); return; }
    const id = idOf(buffer);
    bank.level(slot, deck).carry?.(id);
    void invoke('sampler_play', { id, delay: 0, deck: deck ?? null, cue });
    bank.change(slot, { playing: true });
    setTimeout(() => {
      if (!bank.held.has(slot) && !bank.playing[slot].size && !repeating.has(slot)) bank.change(slot, { playing: false });
    }, (Math.max(0, at - performance.now() / 1000) + buffer.duration) * 1000);
  };
  bank.stop = slot => {
    for (const [at, id] of [...repeating]) {
      if (slot !== undefined && at !== slot) continue;
      repeating.delete(at);
      void invoke('sampler_stop', { id });
      bank.change(at, { playing: false });
    }
    once(slot);
  };
}
