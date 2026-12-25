import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { useSyncExternalStore } from 'react';
import type { DjTrack } from '@/lib/dj/engine';

/** The DJ's library on this computer: folders, their songs, and what is known about each song. */
export type Folder = { id: number; path: string; name: string; tracks: number; missing: boolean };
export type LocalRow = { id: string; path: string; title: string; artist: string; album: string; duration_ms: number | null; folder_id: number };

export const toLocalTrack = (row: LocalRow): DjTrack => ({
  id: row.id, name: row.title, artist: row.artist, link: `local-track:${row.id}`,
  image: `/api/local-art/${encodeURIComponent(row.id)}`, durationMs: row.duration_ms ?? undefined, features: null,
});

export const isLocal = (track: Pick<DjTrack, 'id'>) => track.id.startsWith('local:');

export const folders = () => invoke<Folder[]>('library_folders').catch(() => [] as Folder[]);
export const folderTracks = (folderId: number) => invoke<LocalRow[]>('library_tracks', { folderId }).then(rows => rows.map(toLocalTrack));
export const searchLocal = (query: string) => invoke<LocalRow[]>('library_tracks', { query }).then(rows => rows.map(toLocalTrack)).catch(() => []);
export const addFolder = (path: string) => invoke<number>('library_add_folder', { path });
export const rescanFolder = (folderId: number) => invoke('library_rescan', { folderId });
export const removeFolder = (folderId: number) => invoke('library_remove_folder', { folderId });

/** Opens the system's folder picker. */
export async function pickFolder(): Promise<string | null> {
  const picked = await invoke<string | null>('plugin:dialog|open', { options: { directory: true, multiple: false, recursive: true } });
  return typeof picked === 'string' ? picked : null;
}

/** Which songs have stems ready and which are analysed, kept current as either changes. */
type Known = { stems: Set<string>; analysed: Set<string> };
let known: Known = { stems: new Set(), analysed: new Set() };
const listeners = new Set<() => void>();
const refresh = () => invoke<{ stems: string[]; analysed: string[] }>('library_known')
  .then(next => { known = { stems: new Set(next.stems), analysed: new Set(next.analysed) }; listeners.forEach(fn => fn()); })
  .catch(() => undefined);
void refresh();
void listen('library-known', () => void refresh());
export const knownSongs = () => known;
export const onKnown = (fn: () => void) => { listeners.add(fn); };
export const useKnown = () => useSyncExternalStore(fn => { listeners.add(fn); return () => { listeners.delete(fn); }; }, () => known);

/** The folders being read now, and how far along each is. */
let scans = new Map<number, { done: number; total: number }>();
void listen<{ folder_id: number; done: number; total: number; finished: boolean }>('library-scan', ({ payload }) => {
  scans = new Map(scans);
  if (payload.finished) scans.delete(payload.folder_id); else scans.set(payload.folder_id, payload);
  listeners.forEach(fn => fn());
});
export const useScans = () => useSyncExternalStore(fn => { listeners.add(fn); return () => { listeners.delete(fn); }; }, () => scans);
