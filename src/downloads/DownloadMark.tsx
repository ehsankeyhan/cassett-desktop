import DownloadedIcon from '@/public/icons/circle-dawnloaded.svg';
import CircleProgress from '@/components/ui/CircleProgress';
import { useDownloads } from './store';

/** Beside the artist on a song's row: a tick once it is here, the ring while it is on its way. */
export default function DownloadMark({ id }: { id?: unknown }) {
  const row = useDownloads().find(item => item.id === String(id));
  const style = { display: 'inline-flex', verticalAlign: 'middle', marginInlineEnd: 4, flexShrink: 0 };
  if (row?.status === 'completed') {
    return (
      <span aria-label="Downloaded" title="Downloaded" style={style}>
        <DownloadedIcon width="14" height="14" aria-hidden="true" />
      </span>
    );
  }
  if (row?.status === 'pending' || row?.status === 'downloading') {
    return <span aria-label="Downloading" style={style}><CircleProgress size={14} progress={row.progress * 100} strokeWidth={2} /></span>;
  }
  return null;
}
