import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { useSyncExternalStore } from 'react';
import { CUES } from '@/lib/dj/cues';
import type { DjDeck, DjEngine, DjTrack } from '@/lib/dj/engine';

/**
 * Analysis done on this computer, with the same models and the same result shape as Cassett's
 * own (`/api/playback/analysis`): tempo and beats, key, energy, loudness and where the vocals are.
 */
type Saved = { features: DjTrack['features'] };

/** Adds what this computer has worked out to songs the catalog knows nothing about. */
export async function withAnalysis(list: DjTrack[]): Promise<DjTrack[]> {
  const ids = list.filter(track => !track.features?.bpm).map(track => track.id);
  if (!ids.length) return list;
  const found = await invoke<Record<string, Saved>>('library_analysis', { ids }).catch(() => ({} as Record<string, Saved>));
  return list.map(track => (found[track.id]?.features ? { ...track, features: found[track.id].features } : track));
}

/** Queues songs for analysis, one at a time, in the background. */
export const analyse = (tracks: DjTrack[]) =>
  invoke('analysis_queue', { items: tracks.map(track => ({ id: track.id, source: track.link })) });

/** Songs being analysed now or waiting, with how far along each is. */
let runs = new Map<string, number>();
const listeners = new Set<() => void>();
const publish = () => listeners.forEach(fn => fn());
void listen<{ id: string; status: 'waiting' | 'working' | 'done' | 'failed'; progress: number }>('analysis', event => {
  const next = new Map(runs);
  if (event.payload.status === 'done' || event.payload.status === 'failed') next.delete(event.payload.id);
  else next.set(event.payload.id, event.payload.progress);
  runs = next;
  listeners.forEach(fn => fn());
});
export const useAnalysisRuns = () => useSyncExternalStore(fn => { listeners.add(fn); return () => { listeners.delete(fn); }; }, () => runs);

/** The whole queue held or let go: the song being worked on stops at its next step. */
let paused = false;
void invoke<boolean>('analysis_pause').then(now => { paused = now; publish(); }).catch(() => undefined);
void listen<boolean>('analysis-paused', event => { paused = event.payload; publish(); });
export const pauseAnalysis = (on: boolean) => invoke('analysis_pause', { paused: on });
export const useAnalysisPaused = () => useSyncExternalStore(fn => { listeners.add(fn); return () => { listeners.delete(fn); }; }, () => paused);

/**
 * The analysis's hot cues go on a song whose pads are still empty, as soon as it is loaded or
 * analysed. Analysed while on a deck, its grid, key, vocals and loudness change under the music.
 */
export function watchCues(engine: DjEngine) {
  type Inner = { patch: (next: Partial<DjDeck['state']>) => void; refreshAnalysis: () => Promise<void> };
  const last = new Map<DjDeck, string>();
  const fill = async (deck: DjDeck, id: string) => {
    const found = await invoke<Record<string, { hotCues?: { ms: number }[] }>>('library_analysis', { ids: [id] }).catch(() => ({} as Record<string, { hotCues?: { ms: number }[] }>));
    const cues = found[id]?.hotCues;
    if (!cues?.length || deck.state.track?.id !== id || deck.state.hotCues.some(cue => cue != null)) return;
    (deck as unknown as Inner).patch({ hotCues: Array.from({ length: CUES }, (_, i) => cues[i] ? cues[i].ms / 1000 : null) });
  };
  const look = () => engine.decks.forEach(deck => {
    if (!last.has(deck)) { last.set(deck, ''); deck.subscribe(look); }
    const id = deck.state.status === 'ready' ? deck.state.track?.id ?? '' : '';
    if (id === last.get(deck)) return;
    last.set(deck, id);
    if (id) void fill(deck, id);
  });
  engine.subscribe(look);
  look();
  const off = listen<{ id: string; status: string }>('analysis', ({ payload: { id, status } }) => {
    if ((engine.context.state as string) === 'closed') { void off.then(stop => stop()); return; }
    if (status === 'done') engine.decks.filter(deck => deck.state.track?.id === id).forEach(deck => { void (deck as unknown as Inner).refreshAnalysis().then(() => fill(deck, id)); });
  });
}
