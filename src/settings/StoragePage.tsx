import Button from '@/components/ui/Button';
import { Sheet } from '@/components/ui/sheet';
import { invoke } from '@tauri-apps/api/core';
import { useCallback, useEffect, useState } from 'react';
import ProfileScreen from '@/components/profile/ProfileScreen';
import { useLocale } from '@/lib/i18n';
import { toPersianDigits } from '@/lib/i18n/messages';

/** Settings → Storage: what this app keeps on this computer, kind by kind, and a way to clear each. */
type Kind = 'downloads' | 'stems' | 'analysis' | 'models' | 'images';
type Usage = { kind: Kind; bytes: number; items: number };

const WORDS = {
  en: {
    title: 'Storage', total: 'Used on this device', clear: 'Clear', clearing: 'Clearing…', cancel: 'Cancel', empty: 'Nothing stored',
    kinds: {
      downloads: { name: 'Downloaded songs', note: 'Play offline in the player and the DJ.', unit: 'songs', confirm: 'Remove every downloaded song from this device? They stay in your library and can be downloaded again.' },
      stems: { name: 'Stems', note: 'Separated vocals, drums, bass and melody, ready on load.', unit: 'songs', confirm: 'Remove every saved stem? Songs can be separated again in the DJ.' },
      analysis: { name: 'Track analysis', note: 'Tempo, key, energy and vocals worked out on this device.', unit: 'songs', confirm: 'Forget the analysis of every song? It can be run again.' },
      models: { name: 'Model files', note: 'Downloaded once for stems and analysis.', unit: 'files', confirm: 'Remove the model files? They download again the next time they are needed.' },
      images: { name: 'Image cache', note: 'Covers kept so they show at once instead of loading again.', unit: 'images', confirm: 'Clear the image cache? Covers load again from the internet as you browse.' },
    },
  },
  fa: {
    title: 'فضای ذخیره‌سازی', total: 'فضای استفاده‌شده روی این دستگاه', clear: 'پاک کردن', clearing: 'در حال پاک کردن…', cancel: 'انصراف', empty: 'چیزی ذخیره نشده',
    kinds: {
      downloads: { name: 'آهنگ‌های دانلودشده', note: 'برای پخش آفلاین در پلیر و DJ.', unit: 'آهنگ', confirm: 'همه‌ی آهنگ‌های دانلودشده از این دستگاه حذف بشن؟ توی کتابخونه‌ت می‌مونن و دوباره می‌شه دانلودشون کرد.' },
      stems: { name: 'استم‌ها', note: 'وکال، درامز، بیس و ملودیِ جداشده، آماده موقع لود.', unit: 'آهنگ', confirm: 'همه‌ی استم‌های ذخیره‌شده حذف بشن؟ دوباره می‌شه توی DJ جداشون کرد.' },
      analysis: { name: 'آنالیز آهنگ‌ها', note: 'تمپو، کلید، انرژی و وکال که روی این دستگاه محاسبه شده.', unit: 'آهنگ', confirm: 'آنالیز همه‌ی آهنگ‌ها پاک بشه؟ دوباره می‌شه آنالیز کرد.' },
      models: { name: 'فایل‌های مدل', note: 'یک بار برای استم و آنالیز دانلود می‌شن.', unit: 'فایل', confirm: 'فایل‌های مدل حذف بشن؟ دفعه‌ی بعد که لازم باشن دوباره دانلود می‌شن.' },
      images: { name: 'کش تصاویر', note: 'کاورها نگه داشته می‌شن تا فوری نمایش داده بشن و دوباره لود نشن.', unit: 'تصویر', confirm: 'کش تصاویر پاک بشه؟ کاورها موقع گشتن دوباره از اینترنت لود می‌شن.' },
    },
  },
};

function bytes(n: number, fa: boolean) {
  const units = fa ? ['بایت', 'کیلوبایت', 'مگابایت', 'گیگابایت'] : ['B', 'KB', 'MB', 'GB'];
  let value = n, unit = 0;
  while (value >= 1000 && unit < units.length - 1) { value /= 1000; unit++; }
  const text = `${value >= 100 || unit === 0 ? Math.round(value) : value.toFixed(1)} ${units[unit]}`;
  return fa ? toPersianDigits(text) : text;
}

function Storage() {
  const fa = useLocale() === 'fa';
  const t = fa ? WORDS.fa : WORDS.en;
  const [usage, setUsage] = useState<Usage[] | null>(null);
  const [asking, setAsking] = useState<Kind | null>(null);
  const [clearing, setClearing] = useState<Kind | null>(null);
  const load = useCallback(() => { void invoke<Usage[]>('storage_usage').then(setUsage).catch(() => setUsage([])); }, []);
  useEffect(() => { load(); }, [load]);
  const total = usage?.reduce((sum, u) => sum + u.bytes, 0) ?? 0;
  const clear = async (kind: Kind) => {
    setAsking(null); setClearing(kind);
    await invoke('storage_clear', { kind }).catch(() => undefined);
    setClearing(null); load();
  };
  const count = (n: number) => (fa ? toPersianDigits(String(n)) : String(n));

  return (
    <ProfileScreen title={t.title}>
      <div className="flex flex-col gap-3">
        <div className="rounded-2xl bg-white/5 p-4">
          <p className="text-sm text-font-secondary">{t.total}</p>
          <p className="mt-1 text-2xl font-bold text-font">{usage ? bytes(total, fa) : '…'}</p>
          {usage && total > 0 && (
            <div className="mt-3 flex h-2 overflow-hidden rounded-full bg-white/10" aria-hidden="true">
              {usage.filter(u => u.bytes).map((u, i) => (
                <span key={u.kind} style={{ width: `${(u.bytes / total) * 100}%`, background: storageColors[i % storageColors.length] }} />
              ))}
            </div>
          )}
        </div>
        {(usage ?? []).map((u, i) => {
          const words = t.kinds[u.kind];
          return (
            <div key={u.kind} className="flex items-center gap-4 rounded-2xl bg-white/5 p-4">
              <span className="size-2.5 shrink-0 rounded-full" style={{ background: storageColors[i % storageColors.length] }} aria-hidden="true" />
              <div className="min-w-0 flex-1">
                <p className="font-semibold text-font">{words.name}</p>
                <p className="text-xs text-font-secondary">{words.note}</p>
                <p className="mt-1 text-sm text-font">{u.bytes ? `${bytes(u.bytes, fa)} · ${count(u.items)} ${words.unit}` : t.empty}</p>
              </div>
              <Button variant="secondary" disabled={!u.bytes || clearing !== null} onClick={() => setAsking(u.kind)}>{clearing === u.kind ? t.clearing : t.clear}</Button>
            </div>
          );
        })}
      </div>
      {asking && (
        <Sheet variant="confirmation" open onClose={() => setAsking(null)} ariaLabel={t.kinds[asking].name}>
          <div className="p-5">
            <p className="font-bold text-font">{t.kinds[asking].name}</p>
            <p className="mt-2 text-sm text-font-secondary">{t.kinds[asking].confirm}</p>
            <div className="mt-5 flex justify-end gap-3">
              <Button variant="secondary" onClick={() => setAsking(null)}>{t.cancel}</Button>
              <Button variant="danger" onClick={() => void clear(asking)}>{t.clear}</Button>
            </div>
          </div>
        </Sheet>
      )}
    </ProfileScreen>
  );
}

/** A page the router calls: it renders the screen rather than running its hooks itself. */
const storageColors = ['brand', 'secondary', 'info', 'warning', 'success'].map(name => `var(--color-${name})`);

export default function StoragePage() {
  return <Storage />;
}
