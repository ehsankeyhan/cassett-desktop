import { invoke } from '@tauri-apps/api/core';
import type { DjDeck } from '@/lib/dj/engine';
import { idOf } from '../rust-sampler';

/**
 * LOOP on the sampler (the deck's own Loop switch): a pad starts its sound on the next beat and repeats it every 1, 2, 4… beats
 * (whatever the sound fits in) until it is pressed again. The repeat is clocked in Rust, so it
 * stays on the beat.
 */
type Bank = { buffers: (AudioBuffer | null)[]; change: (slot: number, next: { playing: boolean }) => void };
type LoopDeck = DjDeck & { __loopWrapped?: boolean };

const running = new Map<number, number>(); // slot → sound id; the bank is shared by both decks

function stop(bank: Bank, slot: number) {
  const id = running.get(slot);
  if (id == null) return;
  running.delete(slot);
  void invoke('sampler_stop', { id });
  bank.change(slot, { playing: false });
}

function start(deck: DjDeck, bank: Bank, slot: number) {
  const buffer = bank.buffers[slot];
  const bpm = deck.effectiveBpm();
  if (!buffer || !bpm) return false;
  const beat = 60 / bpm;
  // Over the deck's loop length (the rhythm under the pads, one bar unless changed).
  const beats = deck.state.loopSize > 0 ? deck.state.loopSize
    : Math.min(16, 2 ** Math.max(0, Math.ceil(Math.log2(buffer.duration / beat - 0.02))));
  const id = idOf(buffer);
  running.set(slot, id);
  void invoke('sampler_play', { id, delay: deck.secondsToBeat() ?? 0, period: beats * beat });
  bank.change(slot, { playing: true });
  return true;
}

/** Pads go through Loop when it is on for this deck; otherwise they play once, as before. */
export function wrapSamplePads(deck: DjDeck) {
  const target = deck as LoopDeck;
  if (target.__loopWrapped) return;
  const once = deck.playSample.bind(deck);
  target.playSample = (slot: number) => {
    const bank = (deck as unknown as { samples: Bank | null }).samples;
    if (!bank) return;
    if (running.has(slot)) { stop(bank, slot); return; }
    if (!deck.state.sampleLoop || !start(deck, bank, slot)) once(slot);
  };
  target.__loopWrapped = true;
}
