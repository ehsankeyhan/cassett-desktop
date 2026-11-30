import { pauseDownloads, useDownloads } from './store';

/**
 * Replaces the web's `lib/offline/useTrackOffline.ts`: a list row's download
 * state from the Rust queue, so the row's ring and tick follow the desktop's
 * own downloads rather than the web's IndexedDB/OPFS store.
 */
export function useTrackOffline(trackId: string) {
  const row = useDownloads().find(item => item.id === String(trackId));
  const downloading = row?.status === 'pending' || row?.status === 'downloading';
  return {
    downloaded: row?.status === 'completed',
    downloading,
    progress: downloading ? Math.round((row?.progress ?? 0) * 100) : 0,
    // The queue's own pause, as the Downloads page's row control does.
    cancel: () => void pauseDownloads([String(trackId)]),
  };
}
