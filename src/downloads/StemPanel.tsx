import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { useEffect, useRef, useState } from 'react';
import { useLocale } from '@/lib/i18n';
import { useKnown } from '../dj/library';

/**
 * Stems on a deck: one button to separate, a thin progress bar while it works, then the four
 * parts to mute or turn down, as in VirtualDJ. Folds away like the console's own sections.
 */
type Event = { deck: number; track?: string | null; status: 'downloading' | 'preparing' | 'working' | 'paused' | 'ready' | 'failed'; progress: number; seconds?: number | null; message: string | null };

const PARTS = ['vocals', 'drums', 'bass', 'other'] as const;
const WORDS = {
  en: { title: 'Stems', hint: 'Vocal, drums, bass and melody on their own', empty: 'Load a song first', separate: 'Separate', again: 'Try again', getting: 'Getting ready…', working: 'Separating', steps: ['Downloading model (one time)', 'Loading model', 'Separating'], failed: 'Could not separate this song',
    parts: { vocals: 'Vocal', drums: 'Drums', bass: 'Bass', other: 'Melody' }, save: 'Save to this computer', saveAll: 'Save all', saved: 'Saved', saveFailed: 'Could not save', redo: 'Stems sound wrong? Redo this song on the processor (slower, always right)', open: 'Open', minimize: 'Minimize', pause: 'Pause', resume: 'Resume', cancel: 'Cancel', paused: 'Paused', original: 'Original', stems: 'Stems', toOriginal: 'Playing the stems. Click for the original song', toStems: 'Playing the original song. Click for the stems', clear: 'Delete this song\'s stems', clearSure: 'Click again to delete' },
  fa: { title: 'استم', hint: 'وکال، درامز، بیس و ملودی جدا', empty: 'اول یه آهنگ لود کن', separate: 'جدا کردن', again: 'دوباره', getting: 'در حال آماده شدن…', working: 'در حال جدا کردن', steps: ['دانلود مدل (فقط یک بار)', 'آماده کردن مدل', 'در حال جدا کردن'], failed: 'جدا کردن این آهنگ انجام نشد',
    parts: { vocals: 'وکال', drums: 'درامز', bass: 'بیس', other: 'ملودی' }, save: 'ذخیره روی این کامپیوتر', saveAll: 'ذخیره همه', saved: 'ذخیره شد', saveFailed: 'ذخیره نشد', redo: 'استم‌ها خراب‌اند؟ این آهنگ رو با پردازنده دوباره جدا کن (کندتر، همیشه درست)', open: 'باز کردن', minimize: 'کوچک کردن', pause: 'توقف', resume: 'ادامه', cancel: 'لغو', paused: 'متوقف', original: 'اصلی', stems: 'استم', toOriginal: 'استم‌ها پخش می‌شن. بزن تا آهنگ اصلی پخش بشه', toStems: 'آهنگ اصلی پخش می‌شه. بزن تا استم‌ها پخش بشن', clear: 'پاک کردن استم این آهنگ', clearSure: 'دوباره بزن تا پاک بشه' },
};
const SHUT_KEY = 'cassett:dj-stems-shut';
const readShut = () => { try { return localStorage.getItem(SHUT_KEY) === '1'; } catch { return false; } };

export default function StemPanel({ deck, hasTrack, trackId, title }: { deck: number; hasTrack: boolean; trackId: string | null; title: string }) {
  const t = useLocale() === 'fa' ? WORDS.fa : WORDS.en;
  const [run, setRun] = useState<Event | null>(null);
  const [gains, setGains] = useState([1, 1, 1, 1]);
  const [shut, setShut] = useState(readShut);
  const [note, setNote] = useState('');
  // The deck plays its stems, or the song as it was loaded.
  const [original, setOriginal] = useState(false);
  const [sure, setSure] = useState(false);
  // Each part, or all four, as WAV files in a folder the user picks.
  const exportParts = async (parts: readonly string[]) => {
    if (!trackId) return;
    const dest = await invoke<string | null>('plugin:dialog|open', { options: { directory: true, multiple: false, title: t.save } }).catch(() => null);
    if (!dest) return;
    try {
      await invoke('stems_export', { track: trackId, parts, dest, title: title || 'Cassett' });
      setNote(t.saved);
    } catch { setNote(t.saveFailed); }
    window.setTimeout(() => setNote(''), 2500);
  };

  useEffect(() => { void invoke('stems_warm').catch(() => undefined); }, []);
  useEffect(() => {
    // Only this deck's work, and only for the song on it now: a song changed mid-separation keeps
    // working in the background (and is saved for later) without showing here.
    const stop = listen<Event>('stems', event => {
      const p = event.payload;
      if (p.deck === deck && (!p.track || !trackId || p.track === trackId)) setRun(p);
    });
    return () => { void stop.then(off => off()); };
  }, [deck, trackId]);
  // Both decks fold and unfold together, and remember it.
  useEffect(() => {
    const sync = () => setShut(readShut());
    window.addEventListener('cassett-stems-shut', sync);
    return () => window.removeEventListener('cassett-stems-shut', sync);
  }, []);
  const toggle = () => {
    try { localStorage.setItem(SHUT_KEY, shut ? '0' : '1'); } catch { /* Private storage: this session only. */ }
    window.dispatchEvent(new Event('cassett-stems-shut'));
    setShut(!shut);
  };

  // A new song plays whole until it is separated; one separated before comes back with its stems.
  useEffect(() => { setRun(null); setGains([1, 1, 1, 1]); }, [hasTrack]);
  const known = useKnown();
  const saved = hasTrack && !!trackId && known.stems.has(trackId);
  // `processor`: redo on the processor, over the saved stems (for a GPU that gets them wrong).
  const separate = (processor = false) => {
    setRun({ deck, status: 'preparing', progress: 0, message: null });
    void invoke('stems_separate', { deck, model: 'htdemucs', track: trackId, processor })
      .catch(error => setRun({ deck, status: 'failed', progress: 0, message: String(error) }));
  };
  useEffect(() => { if (saved) void invoke('stems_separate', { deck, model: 'htdemucs', track: trackId }).catch(() => undefined); }, [saved, deck, trackId]);
  // Stems cleared (here, from the list or in Settings) while on the deck: back to the song itself.
  const wasSaved = useRef(saved);
  useEffect(() => {
    if (wasSaved.current && !saved) {
      void invoke('stems_use', { deck, on: false, forget: true }).catch(() => undefined);
      setRun(null); setGains([1, 1, 1, 1]); setOriginal(false);
    }
    wasSaved.current = saved;
  }, [saved, deck]);
  const useOriginal = (on: boolean) => {
    setOriginal(on);
    void invoke('stems_use', { deck, on: !on }).catch(() => setOriginal(!on));
  };
  const clear = () => {
    if (!sure) { setSure(true); window.setTimeout(() => setSure(false), 2500); return; }
    setSure(false);
    if (trackId) void invoke('stems_clear', { track: trackId });
  };
  const paused = run?.status === 'paused';
  const pause = () => void invoke('stems_pause', { deck, paused: !paused });
  const cancel = () => { void invoke('stems_cancel', { deck }); setRun(null); };

  const send = (next: number[]) => {
    setGains(next);
    void invoke('audio_send', { message: { type: 'stemGains', deck, gains: next } });
  };
  const ready = run?.status === 'ready';
  const working = !!run && !ready && run.status !== 'failed';
  const share = run?.status === 'working' || paused ? run!.progress : 0;
  const status = run?.status === 'failed' ? t.failed : '';
  // Which of the three steps is running: download (first time only), load, separate.
  const step = !working ? -1 : run.status === 'downloading' ? 0 : run.status === 'preparing' ? 1 : 2;
  const stepNote = (i: number) => i !== step ? ''
    : i === 0 ? `${Math.round(run!.progress * 100)}%`
    : i === 1 ? (run!.seconds ? `${Math.round(run!.seconds)}s` : '')
    : `${Math.round(share * 100)}%`;

  const failed = run?.status === 'failed';
  const shown = step === 0 ? run!.progress : share;
  const toggleTitle = `${shut ? t.open : t.minimize}: ${t.title}`;

  // One bar under the deck: a label that folds it, then what the song needs right now.
  return (
    <section className="dj-stems" dir="ltr" data-shut={shut || undefined}
      data-state={ready ? 'ready' : working ? 'working' : failed ? 'failed' : hasTrack ? 'idle' : 'empty'}>
      <button type="button" className="dj-stems__label" aria-expanded={!shut} title={toggleTitle} onClick={toggle}>
        <span aria-hidden="true">{shut ? '▸' : '▾'}</span>{t.title}
      </button>
      {shut ? (
        <span className="dj-stems__folded">
          {ready && <b className="dj-stems__badge">S</b>}
          {working && <span className="dj-stems__track"><span style={{ width: `${Math.max(4, shown * 100)}%` }} /></span>}
        </span>
      ) : ready ? (
        <>
          <button type="button" className="dj-stems__switch" data-original={original || undefined} aria-pressed={!original}
            title={original ? t.toStems : t.toOriginal} onClick={() => useOriginal(!original)}>{original ? t.original : t.stems}</button>
          <div className="dj-stems__parts" data-off={original || undefined}>
            {PARTS.map((part, i) => (
              <div key={part} className="dj-stems__part" data-part={part} data-on={gains[i] > 0}>
                <button type="button" className="dj-stems__toggle" aria-pressed={gains[i] > 0}
                  onClick={() => send(gains.map((g, k) => (k === i ? (g > 0 ? 0 : 1) : g)))}>{t.parts[part]}</button>
                <input type="range" min={0} max={1} step={0.01} value={gains[i]} aria-label={`${t.parts[part]} level`}
                  style={{ '--level': `${gains[i] * 100}%` } as React.CSSProperties}
                  onChange={e => send(gains.map((g, k) => (k === i ? Number(e.target.value) : g)))} />
                <button type="button" className="dj-stems__save" title={`${t.save}: ${t.parts[part]}`} aria-label={`${t.save}: ${t.parts[part]}`}
                  onClick={() => void exportParts([part])}>
                  <svg viewBox="0 0 12 12" aria-hidden="true"><path d="M6 1.5v6.5M3.2 5.4 6 8.2l2.8-2.8M2 10.5h8" /></svg>
                </button>
              </div>
            ))}
          </div>
          <button type="button" className="dj-stems__all" title={t.redo} aria-label={t.redo} onClick={() => separate(true)}>
            <svg viewBox="0 0 12 12" aria-hidden="true"><path d="M10 6a4 4 0 1 1-1.2-2.9M10 1.8v2.4H7.6" /></svg>
          </button>
          <button type="button" className="dj-stems__all" data-danger={sure || undefined} title={sure ? t.clearSure : t.clear} aria-label={t.clear} onClick={clear}>
            <svg viewBox="0 0 12 12" aria-hidden="true"><path d="M2 3.2h8M4.6 3.2V2h2.8v1.2M3.2 3.2l.5 6.8h4.6l.5-6.8M5 5.2v3M7 5.2v3" /></svg>
          </button>
          <button type="button" className="dj-stems__all" title={note || t.saveAll} aria-label={t.saveAll} data-note={note || undefined}
            onClick={() => void exportParts(PARTS)}>
            {note ? '✓' : <svg viewBox="0 0 12 12" aria-hidden="true"><path d="M6 1.5v6.5M3.2 5.4 6 8.2l2.8-2.8M2 10.5h8" /></svg>}
          </button>
        </>
      ) : working ? (
        <div className="dj-stems__progress">
          <span className="dj-stems__status">{paused ? t.paused : t.steps[step]}</span>
          <span className="dj-stems__track" data-paused={paused || undefined}><span style={{ width: `${Math.max(3, shown * 100)}%` }} /></span>
          <span className="dj-stems__note">{paused ? `${Math.round(share * 100)}%` : stepNote(step)}</span>
          {(step === 2 || paused) && (
            <button type="button" className="dj-stems__all" title={paused ? t.resume : t.pause} aria-label={paused ? t.resume : t.pause} onClick={pause}>{paused ? '▶' : '❚❚'}</button>
          )}
          <button type="button" className="dj-stems__all" title={t.cancel} aria-label={t.cancel} onClick={cancel}>×</button>
        </div>
      ) : (
        <div className="dj-stems__start">
          <span className="dj-stems__status" data-failed={failed || undefined} title={run?.message ?? undefined}>
            {failed ? t.failed : hasTrack ? t.hint : t.empty}
          </span>
          <button type="button" className="dj-stems__go" disabled={!hasTrack} onClick={() => separate()}>{failed ? t.again : t.separate}</button>
        </div>
      )}
    </section>
  );
}
