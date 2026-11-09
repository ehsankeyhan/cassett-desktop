import { useAuth } from '@/lib/context/authContext';
import { useFreeAccess } from '@/lib/free-access/FreeAccessProvider';
import { useToast } from '@/lib/context/toastContext';
import { resolveTrackDownloadUrl } from '@/lib/track-download/resolveTrackDownloadUrl';
import { addTrack, exportDownload, removeDownloads, useDownloads, withCover } from './store';

/** The web's download hooks, same shape, on the desktop's queue instead of IndexedDB. */
export function useSyncTrackDownload({ trackId, track, link }: { trackId: string; track: any; link?: string | null; variant?: string }) {
  const items = useDownloads();
  const { isAuthenticated } = useAuth();
  const access = useFreeAccess();
  const row = items.find(item => item.id === trackId);
  const active = row?.status === 'pending' || row?.status === 'downloading';
  return {
    progress: Math.round((row?.progress ?? 0) * 100),
    onDownload: active,
    isAuthenticated,
    canDownload: Boolean(resolveTrackDownloadUrl(track, link)),
    inTrackList: row?.status === 'completed',
    downloadAndSaveFile: (url: string) => {
      if (access.ensure('offlineDownloads')) void addTrack(track, url || link);
    },
    deleteFile: () => { void removeDownloads([trackId]); },
  };
}

export function useLocalDeviceTracks(trackId: string) {
  const items = useDownloads();
  const trackList = items.filter(item => item.status === 'completed').map(item => ({ id: item.id }));
  return { trackList, inTrackList: trackList.some(item => item.id === trackId) };
}

export function useDownloadedTracks(enabled: boolean) {
  const items = useDownloads();
  return { tracks: enabled ? items.filter(item => item.status === 'completed').map(withCover) : [], isLoading: false };
}

export function useSaveToDevice(_track: unknown) {
  const { showToast } = useToast();
  return {
    handleSave: async (trackId: string) => {
      await exportDownload(trackId).then(path => showToast(path, 'success'), () => showToast('Save failed', 'error'));
    },
  };
}
