import { invoke } from '@tauri-apps/api/core';
import type { CSSProperties, ReactNode } from 'react';
import { useEffect, useRef } from 'react';
import { mouseMenu, type MenuItem } from '@/components/dj/ContextMenu';
import { Chevron, Popup } from '@/components/dj/samplerBar';
import { StemSign } from '@/components/dj/ToolsBar';
import type { DjDeck } from '@/lib/dj/engine';
import { DECK_NAMES } from '@/lib/dj/engine';
import { useLocale } from '@/lib/i18n';
import { arm, cancel, fadeParts, type Grouping, GROUPS, isArmed, isFlat, isHeard, isMuted, isReady, isSolo, mute, PARTS, type Part, pause, playOriginal, remove, resetParts, separate, setLevel, setMix, solo, useStemMix, useStems } from './stem-state';

/** djay's Neural Mix bar: the parts of the song on each deck, and between them how they are grouped, faded and echoed. */
export const STEMS_HEIGHT = 50;

const WORDS = {
  en: { empty: 'Load a song', steps: { downloading: 'Downloading the model, once', preparing: 'Loading the model', working: 'Separating', paused: 'Paused' }, failed: 'This song could not be separated', none: 'Not separated', separate: 'Separate', again: 'Try again',
    names: { drums: 'Drums', bass: 'Bass', harmonic: 'Harmonic', vocals: 'Vocals', instrumental: 'Instrumental', acapella: 'Acapella', percussive: 'Percussive', tonal: 'Tonal', melodic: 'Melodic' },
    mute: 'Mute', solo: 'Solo', level: 'Level', original: 'Play the original song', reset: 'Reset', save: 'Save…', saveAll: 'Save all stems…', redo: 'Separate again on the processor', remove: 'Delete stems', pause: 'Pause', resume: 'Resume', cancel: 'Cancel',
    choose: 'Stems', apart: 'Stem crossfaders', arming: 'Mute or solo at the next section', echo: 'Mute FX', beats: { 1: 'Echo Out - 1 Beat', .75: 'Echo Out - 3/4 Beat', .5: 'Echo Out - 1/2 Beat' } },
  fa: { empty: 'یک آهنگ روی دک بگذار', steps: { downloading: 'دانلود مدل، فقط یک بار', preparing: 'آماده کردن مدل', working: 'در حال جدا کردن', paused: 'متوقف شده' }, failed: 'جدا کردن این آهنگ انجام نشد', none: 'جدا نشده', separate: 'جدا کردن', again: 'دوباره',
    names: { drums: 'درام', bass: 'بیس', harmonic: 'هارمونی', vocals: 'وکال', instrumental: 'بی‌کلام', acapella: 'آکاپلا', percussive: 'کوبه‌ای', tonal: 'تونال', melodic: 'ملودی' },
    mute: 'بی‌صدا', solo: 'فقط همین', level: 'بلندی', original: 'پخش آهنگ اصلی', reset: 'برگشت به حالت اول', save: 'ذخیره…', saveAll: 'ذخیره همه استم‌ها…', redo: 'جدا کردن دوباره با پردازنده', remove: 'حذف استم‌ها', pause: 'توقف', resume: 'ادامه', cancel: 'لغو',
    choose: 'استم‌ها', apart: 'کراس‌فیدر هر استم', arming: 'بی‌صدا یا فقط همین، از بخش بعدی', echo: 'افکت بی‌صدا کردن', beats: { 1: 'اکو، ۱ ضرب', .75: 'اکو، ۳/۴ ضرب', .5: 'اکو، ۱/۲ ضرب' } },
};
const useWords = () => WORDS[useLocale() === 'fa' ? 'fa' : 'en'];
type Name = keyof typeof WORDS.en.names;
const stemsOf = (grouping: Grouping) => Object.entries(GROUPS[grouping]) as [Name, number[]][];

const Line = ({ d, children }: { d: string; children?: ReactNode }) => <svg className="dj-line" viewBox="0 0 20 16" aria-hidden><path d={d} />{children}</svg>;
const DRUM = <Line d="M3 6.500c0-1.400 3.100-2.500 7-2.500s7 1.100 7 2.500S13.900 9 10 9 3 7.900 3 6.500zv5.500C3 13.400 6.100 14.500 10 14.500s7-1.100 7-2.500V6.500M6.500 8.700v5.300M13.500 8.700v5.300M2 1.500l6.500 4M18 1.500l-6.500 4" />;
const GUITAR = <Line d="M11 7.500 16.500 2m-1.300-.7L18 4.100M11.300 7.700c1.300 1.300.5 2.400-.4 2.800-.9.500-.7 1.200-1.200 2.300-.7 1.600-3.100 2-4.800.3s-1.300-4.100.3-4.800c1.100-.5 1.800-.3 2.300-1.200.4-.9 1.500-1.700 2.800-.4z"><circle cx="7.400" cy="10.600" r=".8" /></Line>;
const BAND = <Line d="M2.500 14.500h15v-5h-15zM6 9.500v2.800M9.500 9.500v2.800M13 9.500v2.800M5 6.500V2l5-1v4.500"><circle cx="3.800" cy="6.500" r="1.200" /><circle cx="8.800" cy="5.500" r="1.200" /><path d="M15 6.500V1.500c0 1.500 2.500 1.500 2.500 3.300" /></Line>;
const MIC = <Line d="m10.700 8.300-6.200 5.900-.9-.9 5.900-6.200M9.300 5.200a3.300 3.300 0 1 1 5.500 3.600c-1.300 1.300-3.200 1-4.300-.2-1-1-1.800-2.200-1.200-3.400zM10 4.800l4.500 4.600" />;
const ICONS: Record<Name, ReactNode> = { drums: DRUM, percussive: DRUM, bass: GUITAR, harmonic: BAND, instrumental: BAND, tonal: BAND, melodic: BAND, vocals: MIC, acapella: MIC };
const Speaker = ({ on }: { on: boolean }) => <svg className="dj-line" viewBox="0 0 16 14" aria-hidden><path d="M1.500 5v4H4l3.500 3V2L4 5z" fill="currentColor" />{on && <path d="M10 4.800a3 3 0 0 1 0 4.400M12 2.800a6 6 0 0 1 0 8.400" />}</svg>;
const Next = () => <svg className="dj-line" viewBox="0 0 12 10" aria-hidden><path d="m1.500 1.500 3.500 3.500-3.500 3.500M6.500 1.500 10 5 6.500 8.500" /></svg>;
const Bars = ({ count }: { count: number }) => <svg viewBox="0 0 16 12" aria-hidden>{Array.from({ length: count }, (_, i) => <rect key={i} x={8 - count * 2 + i * 4 + .8} width="2.400" height="12" rx=".6" fill="currentColor" />)}</svg>;

function Side({ deck, grouping, arming }: { deck: DjDeck; grouping: Grouping; arming: boolean }) {
  const t = useWords(), { index } = deck, s = useStems(index), name = DECK_NAMES[index], busy = !['none', 'failed', 'ready'].includes(s.status);
  // As in djay, a song on the deck is all it takes: the bar is open because its parts are wanted.
  const asked = useRef<string | null>(null);
  useEffect(() => { if (s.track && s.status === 'none' && asked.current !== s.track) separate(index); asked.current = s.track; }, [s.track, s.status, index]);
  const save = async (parts: readonly Part[]) => {
    const dest = await invoke<string | null>('plugin:dialog|open', { options: { directory: true, multiple: false } }).catch(() => null), song = deck.state.track;
    if (dest && song) await invoke('stems_export', { track: song.id, parts, dest, title: [song.artist, song.name].filter(Boolean).join(' - ') || 'Cassett' }).catch(error => console.error('[dj] stems', error));
  };
  const options = (): MenuItem[] => [
    { label: t.original, checked: s.original, disabled: s.status !== 'ready', onSelect: () => playOriginal(index, !s.original) }, { label: t.reset, disabled: isFlat(s), onSelect: () => resetParts(index) }, '-',
    ...s.live ? [{ label: s.status === 'paused' ? t.resume : t.pause, onSelect: () => pause(index) }, { label: t.cancel, onSelect: () => cancel(index) }, '-' as const] : [],
    { label: t.saveAll, disabled: s.status !== 'ready', onSelect: () => void save(PARTS) }, { label: t.redo, disabled: s.status !== 'ready', onSelect: () => separate(index, true) }, { label: t.remove, disabled: s.status !== 'ready', onSelect: () => remove(index) },
  ];
  return <section className="dj-stemside" data-deck={index % 2 ? 'B' : 'A'} data-state={s.live ? 'ready' : s.status} data-original={s.original || undefined} aria-label={`${t.choose} ${name}`} {...mouseMenu(options)}>
    {stemsOf(grouping).map(([id, parts]) => {
      const label = t.names[id], level = s.level[parts[0]];
      return <div key={id} className="dj-stem" data-on={isHeard(s, parts)} data-solo={isSolo(s, parts) || undefined}
        {...mouseMenu(() => [{ heading: label }, { label: t.mute, checked: isMuted(s, parts), onSelect: () => mute(index, parts) }, { label: t.solo, checked: isSolo(s, parts), onSelect: () => solo(index, parts) },
          { label: t.save, disabled: s.status !== 'ready', onSelect: () => void save(parts.map(i => PARTS[i])) }, '-', ...options()])}>
        <button type="button" className="dj-stem__name" disabled={!s.track} aria-pressed={isMuted(s, parts)} aria-label={`${t.mute} ${label} ${name}`} title={`${t.mute} ${label}`} onClick={() => mute(index, parts)}><Speaker on={isHeard(s, parts)} /><span>{label}</span></button>
        <button type="button" className="dj-stem__solo" disabled={!s.track} aria-pressed={isSolo(s, parts)} aria-label={`${t.solo} ${label} ${name}`} title={`${t.solo} ${label}`} onClick={() => solo(index, parts)}>{ICONS[id]}</button>
        {arming ? <div className="dj-stem__arm">
          <button type="button" disabled={!s.track} aria-pressed={isArmed(s, 'mute', parts)} aria-label={`${t.mute} ${label} ${name}: ${t.arming}`} onClick={() => arm(index, 'mute', parts)}><Next />{t.mute}</button>
          <button type="button" disabled={!s.track} aria-pressed={isArmed(s, 'solo', parts)} aria-label={`${t.solo} ${label} ${name}: ${t.arming}`} title={t.solo} onClick={() => arm(index, 'solo', parts)}><Next /></button>
        </div> : <input type="range" min={0} max={1} step={.01} value={level} disabled={!s.track} aria-label={`${t.level} ${label} ${name}`} style={{ '--level': `${level * 100}%` } as CSSProperties}
          onChange={e => setLevel(index, parts, Number(e.target.value))} onDoubleClick={() => setLevel(index, parts, 1)} />}
      </div>;
    })}
    {/* Where the levels are, until there is something to turn. */}
    {!isReady(s) && s.track && <div className="dj-stemside__work" role="status">
      <span dir="auto" title={s.message ?? undefined}>{busy ? <>{t.steps[s.status as keyof typeof t.steps]} <b>{s.status === 'preparing' ? s.seconds ? `${Math.round(s.seconds)}s` : '' : `${Math.round(s.progress * 100)}%`}</b></> : s.status === 'failed' ? t.failed : t.none}</span>
      {busy ? <>
        <i data-waiting={s.status === 'preparing' || undefined}><i style={{ width: s.status === 'preparing' ? undefined : `${s.progress * 100}%` }} /></i>
        {(s.status === 'working' || s.status === 'paused') && <button type="button" aria-label={`${s.status === 'paused' ? t.resume : t.pause} ${name}`} title={s.status === 'paused' ? t.resume : t.pause} onClick={() => pause(index)}><svg viewBox="0 0 10 10" aria-hidden><path d={s.status === 'paused' ? 'M2 1v8l7-4z' : 'M2 1h2v8H2zM6 1h2v8H6z'} fill="currentColor" /></svg></button>}
        <button type="button" aria-label={`${t.cancel} ${name}`} title={t.cancel} onClick={() => cancel(index)}><svg className="dj-line" viewBox="0 0 10 10" aria-hidden><path d="M2 2l6 6M8 2 2 8" /></svg></button>
      </> : <button type="button" className="dj-stemside__go" onClick={() => separate(index)}>{s.status === 'failed' ? t.again : t.separate}</button>}
    </div>}
    {s.live && <div className="dj-stemside__rest" role="progressbar" aria-label={`${t.steps.working} ${name}`} aria-valuenow={Math.round(s.progress * 100)}><i style={{ width: `${s.progress * 100}%` }} /></div>}
  </section>;
}

/** `STEMS ⌄`: how many stems, and which. */
function Choose({ grouping, button }: { grouping: Grouping; button: ReactNode }) {
  const t = useWords(), count = stemsOf(grouping).length, all = Object.keys(GROUPS) as Grouping[], first = (n: number) => all.find(id => stemsOf(id).length === n)!;
  const sets = all.filter(id => stemsOf(id).length === count);
  return <Popup label={t.choose} className="dj-stembar__choose" button={<>{button}<Chevron /></>}>{close => <div className="dj-stembar__menu">
    <div className="dj-pop__choice" role="radiogroup" aria-label={t.choose}>{[2, 3, 4].map(n => <button key={n} type="button" role="radio" aria-checked={n === count} aria-label={String(n)} onClick={() => { if (n !== count) setMix({ grouping: first(n) }); }}><Bars count={n} /></button>)}</div>
    {sets.length > 1 && sets.map(id => <button key={id} type="button" role="menuitemradio" aria-checked={id === grouping} onClick={() => { setMix({ grouping: id }); close(); }}>{stemsOf(id).map(([stem]) => t.names[stem]).join(' - ')}</button>)}
  </div>}</Popup>;
}

export default function StemsBar({ decks, bank }: { decks: DjDeck[]; bank?: ReactNode }) {
  const t = useWords(), mix = useStemMix(), stems = stemsOf(mix.grouping);
  useEffect(() => { void invoke('stems_warm').catch(() => undefined); }, []);
  return <div className="dj-stembar">
    <Side key={decks[0].index} deck={decks[0]} grouping={mix.grouping} arming={mix.arming} />
    <div className="dj-stembar__center" role="group" aria-label={t.choose} data-apart={mix.apart || undefined}>
      {mix.apart ? <div className="dj-stembar__faders">{[...stems].reverse().map(([id, parts]) => <label key={id}>{ICONS[id]}
        <input type="range" min={-1} max={1} step={.01} value={mix.x[parts[0]]} aria-label={`${t.apart}: ${t.names[id]}`} onChange={e => fadeParts(parts, Number(e.target.value))} onDoubleClick={() => fadeParts(parts, 0)} /></label>)}</div> : <>
        <button type="button" className="dj-stembar__key dj-stembar__next" aria-label={t.arming} title={t.arming} aria-pressed={mix.arming} onClick={() => setMix({ arming: !mix.arming })}><Next /></button>
        <Choose grouping={mix.grouping} button={<><StemSign /><b>STEMS</b></>} />
        <Popup label={t.echo} className="dj-stembar__echo" button={<><svg className="dj-line" data-on={mix.echo || undefined} viewBox="0 0 12 14" aria-hidden><path d="M2 5.500a2 2 0 0 1 0 3M4.500 3.500a5 5 0 0 1 0 7M7 1.500a8 8 0 0 1 0 11" /></svg><Chevron /></>}>{close => <div className="dj-stembar__menu">
          <button type="button" className="dj-pop__row dj-pop__switch" role="switch" aria-checked={mix.echo} onClick={() => setMix({ echo: !mix.echo })}>{t.echo}<i aria-hidden /></button>
          {([1, .75, .5] as const).map(beats => <button key={beats} type="button" role="menuitemradio" aria-checked={mix.beats === beats} onClick={() => { setMix({ beats, echo: true }); close(); }}>{t.beats[beats]}</button>)}
        </div>}</Popup>
        {bank}
      </>}
      <button type="button" className="dj-stembar__key dj-stembar__apart" aria-label={t.apart} title={t.apart} aria-pressed={mix.apart} onClick={() => setMix({ apart: !mix.apart, arming: false })}><svg className="dj-line" viewBox="0 0 14 12" aria-hidden><path d="M5 3.500h7m0 0L9.500 1M12 3.500 9.500 6M9 8.500H2m0 0L4.500 6M2 8.500 4.500 11" /></svg></button>
      {mix.apart && <Choose grouping={mix.grouping} button={<Bars count={stems.length} />} />}
    </div>
    <Side key={decks[1].index} deck={decks[1]} grouping={mix.grouping} arming={mix.arming} />
  </div>;
}
