import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { useSyncExternalStore } from 'react';
import type { DjDeck, DjEngine } from '@/lib/dj/engine';
import { crossfaderGains } from '@/lib/dj/music';
import { readJson, writeJson } from '@/lib/dj/storage';
import { sectionAt } from '@/lib/dj/structure';
import { post, run } from '../audio/web-audio';
import { knownSongs, onKnown } from './library';

/** The four parts of the song on each deck: being made, or playing in the song's place. Kept here, not in the bar that shows them, so they go on with the bar closed. */
export const PARTS = ['vocals', 'drums', 'bass', 'other'] as const;
export type Part = typeof PARTS[number];
export type StemState = {
  track: string | null;
  status: 'none' | 'downloading' | 'preparing' | 'working' | 'paused' | 'ready' | 'failed';
  progress: number; seconds: number | null; message: string | null;
  /** Where the needle is it plays already, while the rest is still being made. */
  live: boolean;
  /** How loud each part is, 0 to 1; whether it is muted; and the parts that play alone. */
  level: number[]; mute: boolean[]; solo: number[] | null;
  /** What waits for the next section, or the end of the loop. */
  armed: Armed[];
  /** The song itself plays, not its stems. */
  original: boolean;
};
export type Armed = { kind: 'mute' | 'solo'; parts: number[] };
const NONE: StemState = { track: null, status: 'none', progress: 0, seconds: null, message: null, live: false, level: [1, 1, 1, 1], mute: PARTS.map(() => false), solo: null, armed: [], original: false };

/** How the four parts stand in the bar: djay's two, three or four stems. */
export const GROUPS = {
  instrumental: { instrumental: [1, 2, 3], acapella: [0] }, percussive: { percussive: [1], tonal: [2, 3, 0] },
  harmonic: { drums: [1], harmonic: [2, 3], vocals: [0] }, melodic: { drums: [1], bass: [2], melodic: [3, 0] },
  four: { drums: [1], bass: [2], harmonic: [3], vocals: [0] },
} satisfies Record<string, Record<string, number[]>>;
export type Grouping = keyof typeof GROUPS;
export type StemMix = {
  grouping: Grouping;
  /** Mute FX: a part that is muted, or left out by a solo, goes out with an echo of so many beats. */
  echo: boolean; beats: number;
  /** A crossfader for each part, in the place of the one for the whole song; and where each stands. */
  apart: boolean; x: number[];
  /** The bar shows what can wait for the next section, in the place of the levels. */
  arming: boolean;
};
const KEPT = 'cassett:dj-stems:v1';
let mix: StemMix = { grouping: 'four', echo: false, beats: 1, apart: false, x: [0, 0, 0, 0], arming: false, ...readJson<Partial<StemMix>>(KEPT, {}) };
export const useStemMix = () => useSyncExternalStore(fn => { listeners.add(fn); return () => { listeners.delete(fn); }; }, () => mix);
let engine: DjEngine | null = null;
let decks: StemState[] = [];
const listeners = new Set<() => void>();
const patch = (deck: number, part: Partial<StemState>) => { decks = Object.assign([...decks], { [deck]: { ...(decks[deck] ?? NONE), ...part } }); listeners.forEach(fn => fn()); };
export const useStems = (deck: number) => useSyncExternalStore(fn => { listeners.add(fn); return () => { listeners.delete(fn); }; }, () => decks[deck] ?? NONE);

/** In its place behind the audio's own messages: the song it is about is on the deck by then. */
const call = (command: string, args: Record<string, unknown>) => run(() => invoke(command, args));

type News = { deck: number; track?: string | null; status: Exclude<StemState['status'], 'none'>; progress: number; seconds?: number | null; message: string | null; live: boolean };
// Only the work for the song that is on the deck now: another one goes on, is kept, and does not show.
void listen<News>('stems', ({ payload: p }) => { if (decks[p.deck]?.track && (!p.track || p.track === decks[p.deck].track)) {
  const was = isReady(decks[p.deck]);
  patch(p.deck, { status: p.status, progress: p.progress, seconds: p.seconds ?? null, message: p.message, live: p.live });
  if (mix.apart && was !== isReady(decks[p.deck])) fade();
} });

/** `processor`: once more on the processor, over the saved ones, for a graphics card that gets them wrong. */
export function separate(deck: number, processor = false) {
  patch(deck, { status: 'preparing', progress: 0, message: null, live: false });
  void call('stems_separate', { deck, model: 'htdemucs', track: decks[deck].track, processor }).catch(error => patch(deck, { status: 'failed', message: String(error) }));
}
export const pause = (deck: number) => void call('stems_pause', { deck, paused: decks[deck].status !== 'paused' });
export const cancel = (deck: number) => { void call('stems_cancel', { deck }); void call('stems_use', { deck, on: false, forget: true }).catch(() => undefined); patch(deck, { status: 'none', live: false }); fade(); };

export const isReady = (s: StemState) => s.status === 'ready' || s.live;
/** Whether this deck's parts have their own crossfaders now. */
const apart = (deck: number) => mix.apart && !!engine && !!decks[deck] && isReady(decks[deck]) && !decks[deck].original && engine.side(engine.decks[deck]) !== 'thru';
const said: string[] = [];
/** The levels as the audio engine is to play them. `echo`: what this takes out rings on, if Mute FX is on. */
function send(deck: number, echo = false) {
  const s = decks[deck] ?? NONE, own = engine?.decks[deck], side = apart(deck) ? engine!.side(own!) === 'left' ? 0 : 1 : null;
  const gains = PARTS.map((_, i) => s.mute[i] || s.solo && !s.solo.includes(i) ? 0 : s.level[i] * (side === null ? 1 : crossfaderGains(mix.x[i], engine!.state.settings.crossfaderCurve)[side]));
  const text = gains.join();
  if (said[deck] === text) return;
  said[deck] = text;
  post({ t: 'stemGains', deck, gains, echo: echo && mix.echo ? mix.beats * 60 / (own?.baseBpm() || 120) : null });
}
let fading: DjDeck[] = [];
function fade() {
  if (!engine) return;
  const now = engine.decks.filter((_, i) => apart(i));
  if (now.length !== fading.length || now.some(deck => !fading.includes(deck))) engine.fadeApart(fading = now);
  engine.decks.forEach((_, i) => send(i));
}
export function setMix(part: Partial<StemMix>) {
  // Taken over from the big one, so nothing jumps; the big one goes on from the same place after.
  if (part.apart && engine) part = { ...part, x: PARTS.map(() => engine!.state.crossfader) };
  mix = { ...mix, ...part };
  if ('grouping' in part || 'echo' in part || 'beats' in part) writeJson(KEPT, { grouping: mix.grouping, echo: mix.echo, beats: mix.beats });
  if (part.arming === false) decks.forEach((s, i) => { if (s.armed.length) patch(i, { armed: [] }); });
  if ('apart' in part || 'x' in part) fade();
  listeners.forEach(fn => fn());
}
/** One stem of the bar goes to this place between the decks. */
export const fadeParts = (parts: number[], x: number) => setMix({ x: mix.x.map((was, i) => parts.includes(i) ? x : was) });

/** A press on a stem is meant for the stems: they come back if the song itself was playing. */
function touch(deck: number, part: Partial<StemState>, echo = false) {
  patch(deck, part);
  if (decks[deck].original) playOriginal(deck, false);
  send(deck, echo);
}
const same = (a: number[] | null, b: number[]) => !!a && a.length === b.length && a.every(part => b.includes(part));
export const isMuted = (s: StemState, parts: number[]) => parts.every(i => s.mute[i]);
export const isSolo = (s: StemState, parts: number[]) => same(s.solo, parts);
/** Heard, or silent because it is muted or another one plays alone. */
export const isHeard = (s: StemState, parts: number[]) => !isMuted(s, parts) && (!s.solo || parts.some(i => s.solo!.includes(i)));
export function mute(deck: number, parts: number[]) { const s = decks[deck], on = !isMuted(s, parts); touch(deck, { mute: s.mute.map((was, i) => parts.includes(i) ? on : was) }, true); }
export function solo(deck: number, parts: number[]) { const s = decks[deck]; touch(deck, isSolo(s, parts) ? { solo: null } : { solo: parts, mute: s.mute.map((was, i) => parts.includes(i) ? false : was) }, true); }
export const setLevel = (deck: number, parts: number[], level: number) => touch(deck, { level: decks[deck].level.map((was, i) => parts.includes(i) ? level : was) });
export const resetParts = (deck: number) => touch(deck, { level: NONE.level, mute: NONE.mute, solo: null, armed: [] });
export const isFlat = (s: StemState) => !s.solo && s.level.every(l => l === 1) && !s.mute.some(Boolean);

/** Pre-trigger: this waits for the next section, or for the end of the loop. Once more takes it back. */
export function arm(deck: number, kind: Armed['kind'], parts: number[]) {
  const s = decks[deck], was = s.armed.some(a => a.kind === kind && same(a.parts, parts));
  const rest = s.armed.filter(a => !same(a.parts, parts) && !(kind === 'solo' && a.kind === 'solo'));
  patch(deck, { armed: was ? rest : [...rest, { kind, parts }] });
  wait();
}
export const isArmed = (s: StemState, kind: Armed['kind'], parts: number[]) => s.armed.some(a => a.kind === kind && same(a.parts, parts));
/** Fired this long ahead: what the frame and the audio's own queue take. */
const AHEAD = .025;
const last: { at: number; section: number }[] = [];
let waiting = false;
function wait() {
  if (waiting || !decks.some(s => s?.armed.length)) return;
  waiting = true;
  requestAnimationFrame(() => {
    waiting = false;
    engine?.decks.forEach((deck, i) => {
      const s = decks[i], { loop, sections, playing } = deck.state;
      if (!s?.armed.length || !playing) { delete last[i]; return; }
      const at = deck.position() + AHEAD * deck.rate(), section = sectionAt(sections, at * 1000), was = last[i];
      last[i] = { at, section };
      // Around the loop, or over a section's edge.
      if (!was || (loop ? at < loop.end && was.at <= at : was.section === section)) return;
      delete last[i];
      const now = s.armed;
      patch(i, { armed: [] });
      now.forEach(({ kind, parts }) => (kind === 'mute' ? mute : solo)(i, parts));
    });
    wait();
  });
}
export function playOriginal(deck: number, original: boolean) {
  patch(deck, { original });
  fade();
  void call('stems_use', { deck, on: !original }).catch(() => { patch(deck, { original: !original }); fade(); });
}
export const remove = (deck: number) => void invoke('stems_clear', { track: decks[deck].track });

/** Follows the songs on the decks: one that was separated before plays from its stems at once. */
export function watchStems(desk: DjEngine) {
  engine = desk;
  said.length = fading.length = 0;
  const watched = new Set<DjDeck>();
  let big = desk.state.crossfader;
  const look = () => desk.decks.forEach(deck => {
    if (!watched.has(deck)) { watched.add(deck); deck.subscribe(look); }
    const { index, state } = deck, track = state.status === 'ready' ? state.track?.id ?? null : null, now = decks[index] ?? NONE;
    if (track !== now.track) {
      patch(index, { ...NONE, track });
      if (mix.apart) fade();
      if (track) { delete said[index]; send(index); if (knownSongs().stems.has(track)) separate(index); }
    }
  });
  desk.subscribe(() => {
    look();
    // The big crossfader takes all of them along.
    if (big === desk.state.crossfader) return;
    big = desk.state.crossfader;
    if (mix.apart) setMix({ x: PARTS.map(() => big) });
  });
  look();
}
// Stems deleted here, from the list or in Settings: the song itself again.
onKnown(() => decks.forEach((now, deck) => {
  if (now?.status === 'ready' && now.track && !knownSongs().stems.has(now.track)) {
    void call('stems_use', { deck, on: false, forget: true }).catch(() => undefined);
    patch(deck, { ...NONE, track: now.track });
    fade();
  }
}));
