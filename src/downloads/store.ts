import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { useSyncExternalStore } from 'react';
import { formatPlaybackArtistNames } from '@/lib/playback/artists';
import { localizedName } from '@/lib/media/localizedNames';
import { getAppLocale } from '@/lib/i18n/locale';
import { resolveTrackDownloadUrl } from '@/lib/track-download/resolveTrackDownloadUrl';

export type DownloadItem = {
  id: string; title: string; artist: string; source: string;
  track: Record<string, unknown>;
  status: 'pending' | 'downloading' | 'paused' | 'failed' | 'completed';
  progress: number; error: string | null; has_art?: boolean;
};

/** The web's own default cover, for songs with no picture anywhere. */
export const FALLBACK_COVER = '/playlist/default-playlist.png';

/** A downloaded song's cover: the one inside the file, else the catalog's, else the default. */
export function coverOf(item: DownloadItem): string {
  if (item.has_art) return `/api/local-art/${encodeURIComponent(item.id)}`;
  const track = item.track as Record<string, any>;
  const own = track.images ?? track.image ?? track.imageUrl ?? track.album?.images?.[0]?.url;
  return typeof own === 'string' && own ? own : FALLBACK_COVER;
}

/** The track as the shelf and the player see it, with a cover that works offline. */
export function withCover(item: DownloadItem) {
  const cover = coverOf(item);
  return { ...item.track, images: cover, image: cover, imageUrl: cover };
}

let items: DownloadItem[] = [];
const listeners = new Set<() => void>();
const publish = (next: DownloadItem[]) => { items = next; listeners.forEach(fn => fn()); };
void invoke<DownloadItem[]>('downloads_list').then(publish).catch(() => undefined);
void listen<DownloadItem[]>('downloads', event => publish(event.payload));

const subscribe = (fn: () => void) => { listeners.add(fn); return () => { listeners.delete(fn); }; };
export const useDownloads = () => useSyncExternalStore(subscribe, () => items);

const API_PATH = /^https?:\/\/[^/]+(\/api\/.*)$/;

/** Rows carry the audio link under several names; rows with none cannot be queued. */
export function toNewItem(track: Record<string, any>, link?: string | null) {
  const found = resolveTrackDownloadUrl(track, link);
  const source = found.replace(API_PATH, '$1');
  const id = String(track.id ?? track.trackId ?? '');
  if (!source.startsWith('/api/') || !id) return null;
  const locale = getAppLocale();
  return { id, title: localizedName(track, track.trackName ?? track.name ?? id, locale), artist: formatPlaybackArtistNames(track.artists) ?? '', source, track };
}

const queue = (added: ReturnType<typeof toNewItem>[]) => invoke('downloads_add', { items: added.filter(Boolean) });
export const addTracks = (tracks: Record<string, any>[]) => queue(tracks.map(track => toNewItem(track)));
export const addTrack = (track: Record<string, any>, link?: string | null) => queue([toNewItem(track, link)]);
export const pauseDownloads = (ids?: string[]) => invoke('downloads_pause', { ids });
export const resumeDownloads = (ids?: string[]) => invoke('downloads_resume', { ids });
export const removeDownloads = (ids?: string[]) => invoke('downloads_remove', { ids });
export const exportDownload = (id: string) => invoke<string>('downloads_export', { id });
