import type { ComponentProps } from 'react';
import Original from '@/components/media/header/HeaderActions.tsx?original';
import { Button } from '@/components/ui';
import CircleProgress from '@/components/ui/CircleProgress';
import { useFreeAccess } from '@/lib/free-access/FreeAccessProvider';
import CircleCheckIcon from '@/public/icons/circle-dawnloaded.svg';
import CircleDownloadIcon from '@/public/icons/circle-dawnload.svg';
import { go } from '../next/router';
import { addTracks, toNewItem, useDownloads } from './store';

/** The media header, with Download All among its own icons. */
export default function HeaderActions(props: ComponentProps<typeof Original>) {
  const items = useDownloads();
  const access = useFreeAccess();
  const data = props.playData as { tracks?: unknown; items?: unknown } | null | undefined;
  const list = (Array.isArray(data?.tracks) ? data.tracks : Array.isArray(data?.items) ? data.items : []) as Record<string, unknown>[];
  const usable = list.filter(track => toNewItem(track));
  const rows = usable.map(track => items.find(item => item.id === String(track.id ?? track.trackId)));
  const done = usable.length > 0 && rows.every(row => row?.status === 'completed');
  const busy = rows.some(row => row?.status === 'pending' || row?.status === 'downloading');
  const progress = rows.reduce((sum, row) => sum + (row?.progress ?? 0), 0) / Math.max(1, rows.length) * 100;
  const start = () => {
    if (!access.ensure('offlineDownloads')) return;
    void addTracks(usable);
    go('/downloads');
  };
  const button = !usable.length ? null : (
    <Button type="button" variant="ghost" size="md" aria-label="Download all" title="Download all"
      onClick={busy || done ? () => go('/downloads') : start}>
      {busy ? <CircleProgress size={28} progress={progress} strokeWidth={2} />
        : done ? <CircleCheckIcon className="size-7" />
        : <CircleDownloadIcon className="size-7" />}
    </Button>
  );
  return <Original {...props} ownerActions={<>{button}{props.ownerActions}</>} />;
}
