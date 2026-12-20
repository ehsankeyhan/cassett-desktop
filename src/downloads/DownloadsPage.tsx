import Button from '@/components/ui/Button';
import { Sheet } from '@/components/ui/sheet';
import { useState } from 'react';
import { useLocale } from '@/lib/i18n';
import { coverOf, FALLBACK_COVER, pauseDownloads, removeDownloads, resumeDownloads, useDownloads, type DownloadItem } from './store';

const ACCENT = 'var(--color-brand)', DANGER = 'var(--color-danger)';
const WORDS = {
  en: { title: 'Downloads Queue', done: 'done', downloading: 'downloading', waiting: 'waiting', paused: 'paused', failed: 'failed', inQueue: 'in queue', queuePaused: 'Queue paused', nothing: 'Nothing downloading', pauseAll: 'Pause all', resumeAll: 'Resume all', clear: 'Clear queue', clearDone: 'Clear finished items', empty: 'Your queue is empty', emptyBody: 'Downloads you start from a song, album or playlist show up here.', confirm: 'Clear download queue?', confirmBody: 'Pending and paused downloads will be removed from the queue. Songs already downloaded stay.', cancel: 'Cancel', clearNow: 'Clear', pause: 'Pause', resume: 'Resume', remove: 'Remove', downloaded: 'Downloaded' },
  fa: { title: 'صف دانلود', done: 'تمام‌شده', downloading: 'در حال دانلود', waiting: 'در انتظار', paused: 'متوقف', failed: 'ناموفق', inQueue: 'در صف', queuePaused: 'صف متوقف شده', nothing: 'دانلودی در جریان نیست', pauseAll: 'توقف همه', resumeAll: 'ادامه همه', clear: 'پاک کردن صف', clearDone: 'پاک کردن تمام‌شده‌ها', empty: 'صف خالیه', emptyBody: 'دانلودهایی که از آهنگ، آلبوم یا پلی‌لیست شروع می‌کنی اینجا نشون داده می‌شن.', confirm: 'صف دانلود پاک بشه؟', confirmBody: 'دانلودهای منتظر و متوقف از صف حذف می‌شن. آهنگ‌های دانلودشده می‌مونن.', cancel: 'لغو', clearNow: 'پاک کن', pause: 'توقف', resume: 'ادامه', remove: 'حذف', downloaded: 'دانلود شد' },
};

function Bar({ value, height, color }: { value: number; height: number; color: string }) {
  return (
    <div style={{ height, background: '#2f2f2f', borderRadius: 999, overflow: 'hidden' }}>
      <div style={{ height: '100%', width: `${Math.min(100, value * 100)}%`, background: color, borderRadius: 999 }} />
    </div>
  );
}

function Circle({ label, onClick, children }: { label: string; onClick: () => void; children: React.ReactNode }) {
  return (
    <button type="button" aria-label={label} title={label} onClick={onClick}
      style={{ width: 34, height: 34, borderRadius: 999, background: '#262626', display: 'inline-flex', alignItems: 'center', justifyContent: 'center', flexShrink: 0 }}>
      <svg width="14" height="14" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">{children}</svg>
    </button>
  );
}
const PAUSE = <path d="M4 2h3v12H4zM9 2h3v12H9z" />;
const PLAY = <path d="M4 2l10 6-10 6z" />;
const CROSS = <path d="M3.5 2.1 8 6.6l4.5-4.5 1.4 1.4L9.4 8l4.5 4.5-1.4 1.4L8 9.4l-4.5 4.5-1.4-1.4L6.6 8 2.1 3.5z" />;

/** The queue, laid out as cassett-ios's Downloads screen. */
export default function DownloadsPage() {
  const items = useDownloads();
  const locale = useLocale();
  const t = locale === 'fa' ? WORDS.fa : WORDS.en;
  const [confirming, setConfirming] = useState(false);
  const count = (status: DownloadItem['status']) => items.filter(item => item.status === status).length;
  const [done, running, waiting, paused, failed] = (['completed', 'downloading', 'pending', 'paused', 'failed'] as const).map(count);
  const active = running + waiting;
  const overall = items.reduce((sum, item) => sum + (item.status === 'completed' ? 1 : item.progress), 0) / Math.max(1, items.length);
  const isPaused = active === 0 && paused + failed > 0;
  const title = active > 0 ? `${active} ${t.inQueue}` : isPaused ? t.queuePaused : t.nothing;
  const status = (item: DownloadItem) => ({
    completed: [t.downloaded, ACCENT], downloading: [`${t.downloading} · ${Math.round(item.progress * 100)}%`, '#8a8a8a'],
    pending: [t.waiting, '#8a8a8a'], paused: [t.paused, '#8a8a8a'], failed: [t.failed, DANGER],
  } as const)[item.status];
  // What is moving comes first, as on iOS.
  const weight = { downloading: 0, pending: 1, paused: 2, failed: 3, completed: 4 };
  const ordered = [...items].sort((a, b) => weight[a.status] - weight[b.status]);

  return (
    <section style={{ maxWidth: 720, width: '100%', margin: '0 auto', padding: '24px 20px 120px', color: '#fff' }}>
      <h1 style={{ fontSize: 18, fontWeight: 700, textAlign: 'center', marginBottom: 16 }}>{t.title}</h1>

      <div style={{ background: '#1c1c1c', borderRadius: 12, padding: 16, display: 'grid', gap: 12 }}>
        <div style={{ display: 'flex', justifyContent: 'space-between', gap: 12 }}>
          <strong style={{ fontSize: 16 }}>{title}</strong>
          <strong style={{ fontSize: 15, color: ACCENT }}>{items.length ? `${Math.round(overall * 100)}%` : '—'}</strong>
        </div>
        <Bar value={overall} height={6} color={ACCENT} />
        <span style={{ fontSize: 12, color: '#8a8a8a' }}>
          {[`${done} ${t.done}`, `${running} ${t.downloading}`, `${waiting} ${t.waiting}`, `${paused} ${t.paused}`, `${failed} ${t.failed}`].join(' • ')}
        </span>
      </div>

      <div style={{ display: 'flex', gap: 10, marginTop: 14 }}>
        <Button variant="inverted" className="flex-1" disabled={active + paused + failed === 0} onClick={() => void (isPaused ? resumeDownloads() : pauseDownloads())}>{isPaused ? t.resumeAll : t.pauseAll}</Button>
        <Button variant="secondary" className="flex-1" disabled={!items.length} onClick={() => setConfirming(true)}>{t.clear}</Button>
      </div>
      {done + failed > 0 && (
        <button type="button" onClick={() => void removeDownloads(items.filter(i => i.status === 'failed').map(i => i.id))}
          style={{ marginTop: 10, fontSize: 13, color: '#8a8a8a', textDecoration: 'underline', display: failed ? 'block' : 'none' }}>{t.clearDone}</button>
      )}

      {!items.length ? (
        <div style={{ textAlign: 'center', padding: '60px 20px' }}>
          <strong style={{ fontSize: 16 }}>{t.empty}</strong>
          <p style={{ fontSize: 13, lineHeight: '19px', color: '#8a8a8a', marginTop: 10 }}>{t.emptyBody}</p>
        </div>
      ) : (
        <ul style={{ marginTop: 18, listStyle: 'none', padding: 0 }}>
          {ordered.map(item => {
            const [word, colour] = status(item);
            return (
              <li key={item.id} style={{ display: 'flex', alignItems: 'center', gap: 10, padding: '12px 0', borderBottom: '1px solid #262626' }}>
                <img src={coverOf(item)} alt="" width={48} height={48} style={{ borderRadius: 6, objectFit: 'cover', flexShrink: 0, background: '#262626' }}
                  onError={event => { if (!event.currentTarget.src.endsWith(FALLBACK_COVER)) event.currentTarget.src = FALLBACK_COVER; }} />
                <div style={{ minWidth: 0, flex: 1, display: 'grid', gap: 4 }}>
                  <span dir="auto" style={{ fontSize: 15, fontWeight: 600, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{item.title}</span>
                  <span dir="auto" style={{ fontSize: 12, color: '#8a8a8a', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{item.artist}</span>
                  <span title={item.error ?? undefined} style={{ fontSize: 12, color: colour }}>{word}</span>
                  {item.status !== 'completed' && <Bar value={item.progress} height={3} color={item.status === 'failed' ? DANGER : ACCENT} />}
                </div>
                {(item.status === 'pending' || item.status === 'downloading') && <Circle label={t.pause} onClick={() => void pauseDownloads([item.id])}>{PAUSE}</Circle>}
                {(item.status === 'paused' || item.status === 'failed') && <Circle label={t.resume} onClick={() => void resumeDownloads([item.id])}>{PLAY}</Circle>}
                <Circle label={t.remove} onClick={() => void removeDownloads([item.id])}>{CROSS}</Circle>
              </li>
            );
          })}
        </ul>
      )}

      {confirming && (
        <Sheet variant="confirmation" open onClose={() => setConfirming(false)} ariaLabel={t.confirm}>
          <div className="p-5">
            <p className="font-bold text-font">{t.confirm}</p>
            <p className="mt-2 text-sm text-font-secondary">{t.confirmBody}</p>
            <div className="mt-5 flex justify-end gap-3">
              <Button variant="secondary" onClick={() => setConfirming(false)}>{t.cancel}</Button>
              <Button variant="danger" onClick={() => { void removeDownloads(); setConfirming(false); }}>{t.clearNow}</Button>
            </div>
          </div>
        </Sheet>
      )}
    </section>
  );
}
