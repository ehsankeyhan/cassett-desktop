import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { useSyncExternalStore } from 'react';
import type { DjTrack } from '@/lib/dj/engine';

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
