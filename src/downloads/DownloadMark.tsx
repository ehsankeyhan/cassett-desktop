import CircleProgress from '@/components/ui/CircleProgress';
import { useDownloads } from './store';

/** Beside the artist on a song's row: a tick once it is here, the ring while it is on its way. */
export default function DownloadMark({ id }: { id?: unknown }) {
  const row = useDownloads().find(item => item.id === String(id));
  const style = { display: 'inline-flex', verticalAlign: 'middle', marginInlineEnd: 4, flexShrink: 0 };
  if (row?.status === 'completed') {
    return (
      <span aria-label="Downloaded" title="Downloaded" style={style}>
        <svg width="14" height="14" viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="8" fill="#afff00" /><path d="M4.5 8.3 7 10.7l4.6-5" fill="none" stroke="#111" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" /></svg>
      </span>
    );
  }
  if (row?.status === 'pending' || row?.status === 'downloading') {
    return <span aria-label="Downloading" style={style}><CircleProgress size={14} progress={row.progress * 100} strokeWidth={2} /></span>;
  }
  return null;
}
