import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { useSyncExternalStore } from 'react';
import type { DjTrack } from '@/lib/dj/engine';

/** Playlists kept on this computer: any song the console shows, catalog or local, in the order added. */
export type LocalPlaylist = { id: number; name: string; tracks: number };

let list: LocalPlaylist[] = [];
const listeners = new Set<() => void>();
const refresh = () => invoke<LocalPlaylist[]>('playlists_list')
  .then(next => { list = next; listeners.forEach(fn => fn()); })
  .catch(() => undefined);
void refresh();
void listen('playlists', () => void refresh());
export const usePlaylists = () => useSyncExternalStore(fn => { listeners.add(fn); return () => { listeners.delete(fn); }; }, () => list);

/** What a row needs to come back as it was: analysis is looked up again when the playlist opens. */
const slim = (track: DjTrack) => ({ id: track.id, name: track.name, artist: track.artist, link: track.link, image: track.image, durationMs: track.durationMs, features: track.features ?? null });

const LAST_KEY = 'cassett:dj-last-playlist';
/** The playlist songs were last added to, for "Add to last playlist". */
export const lastPlaylist = (all: LocalPlaylist[]) => {
  try { const id = Number(localStorage.getItem(LAST_KEY)); return all.find(p => p.id === id) ?? null; } catch { return null; }
};

export const createPlaylist = (name: string) => invoke<number>('playlist_create', { name });
export const renamePlaylist = (id: number, name: string) => invoke('playlist_rename', { id, name });
export const deletePlaylist = (id: number) => invoke('playlist_delete', { id });
export const playlistTracks = (id: number) => invoke<DjTrack[]>('playlist_tracks', { id });
export const removeFromPlaylist = (id: number, trackIds: string[]) => invoke('playlist_remove', { id, trackIds });
export async function addToPlaylist(id: number, tracks: DjTrack[]) {
  try { localStorage.setItem(LAST_KEY, String(id)); } catch { /* Private storage: this session only. */ }
  return invoke<number>('playlist_add', { id, tracks: tracks.map(slim) });
}
