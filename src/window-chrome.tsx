import { invoke } from '@tauri-apps/api/core';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { useEffect, useState, useSyncExternalStore } from 'react';
import { createPortal } from 'react-dom';
import { useLocale } from '@/lib/i18n';
import DjStudioCta from '@/components/sections/DjStudioHeaderCta.tsx?original';
import './window-chrome.css';

/**
 * The window's own top bar, as Spotify draws it: no system title bar on either system. On macOS
 * the red, yellow and green buttons sit inside the sidebar's box with Back and Forward beside them;
 * on Windows Back and Forward sit there too, and minimise, maximise and close go top right.
 * The strip across the top drags the window.
 */
const MAC = /Mac/.test(navigator.userAgent);
document.documentElement.dataset.chrome = MAC ? 'mac' : 'windows';

/** Where we are in this window's history, so Back and Forward know when there is nowhere to go. */
let at = 0, furthest = 0;
const listeners = new Set<() => void>();
// The DJ console is a full page load, so the place in history is kept across loads in this tab:
// coming back to an entry reads its own number, and a new entry follows the last one.
const KEY = 'cassett:chrome-history';
const save = () => { try { sessionStorage.setItem(KEY, JSON.stringify({ at, furthest })); } catch { /* Private storage. */ } };
const changed = () => { save(); listeners.forEach(fn => fn()); };
{
  const stamp = (state: unknown, i: number) => ({ ...(state && typeof state === 'object' ? state : {}), __chrome: i });
  const push = history.pushState.bind(history), replace = history.replaceState.bind(history);
  let saved: { at: number; furthest: number } | null = null;
  try { saved = JSON.parse(sessionStorage.getItem(KEY) ?? 'null'); } catch { /* None yet. */ }
  const own = (history.state as { __chrome?: number } | null)?.__chrome;
  if (typeof own === 'number') { at = own; furthest = Math.max(own, saved?.furthest ?? own); }
  else if (saved && history.length > 1) { at = saved.at + 1; furthest = at; }
  history.pushState = (state, title, url) => { at += 1; furthest = at; push(stamp(state, at), title, url); changed(); };
  history.replaceState = (state, title, url) => { replace(stamp(state, at), title, url); listeners.forEach(fn => fn()); };
  replace(stamp(history.state, at), '');
  save();
  window.addEventListener('popstate', event => {
    const i = (event.state as { __chrome?: number } | null)?.__chrome;
    if (typeof i === 'number') at = i;
    changed();
  });
}
/** The page we are on, through every kind of move. */
const usePath = () => useSyncExternalStore(fn => { listeners.add(fn); return () => { listeners.delete(fn); }; }, () => location.pathname);
const useHistory = () => useSyncExternalStore(fn => { listeners.add(fn); return () => { listeners.delete(fn); }; }, () => `${at}:${furthest}`);

// Spotify's own chevrons, as the page header drew them.
const BACK = 'M11.03.47a.75.75 0 0 1 0 1.06L4.56 8l6.47 6.47a.75.75 0 1 1-1.06 1.06L2.44 8 9.97.47a.75.75 0 0 1 1.06 0z';
const FORWARD = 'M4.97.47a.75.75 0 0 0 0 1.06L11.44 8l-6.47 6.47a.75.75 0 1 0 1.06 1.06L13.56 8 6.03.47a.75.75 0 0 0-1.06 0z';

function Arrows() {
  useHistory();
  const fa = useLocale() === 'fa';
  return (
    <span className="window-chrome__arrows" dir="ltr">
      <button type="button" disabled={at <= 0} aria-label={fa ? 'برگشت' : 'Go back'} title={fa ? 'برگشت' : 'Go back'} onClick={() => history.back()}>
        <svg viewBox="0 0 16 16" aria-hidden="true"><path d={BACK} /></svg>
      </button>
      <button type="button" disabled={at >= furthest} aria-label={fa ? 'جلو' : 'Go forward'} title={fa ? 'جلو' : 'Go forward'} onClick={() => history.forward()}>
        <svg viewBox="0 0 16 16" aria-hidden="true"><path d={FORWARD} /></svg>
      </button>
    </span>
  );
}

function WindowsButtons() {
  const win = getCurrentWindow();
  const [maximized, setMaximized] = useState(false);
  useEffect(() => {
    const read = () => void win.isMaximized().then(setMaximized).catch(() => undefined);
    read();
    const stop = win.onResized(read);
    return () => { void stop.then(off => off()); };
  }, [win]);
  return (
    <span className="window-chrome__system">
      <button type="button" aria-label="Minimize" onClick={() => void win.minimize()}>
        <svg viewBox="0 0 10 10" aria-hidden="true"><path d="M0 5h10" /></svg>
      </button>
      <button type="button" aria-label={maximized ? 'Restore' : 'Maximize'} onClick={() => void win.toggleMaximize()}>
        <svg viewBox="0 0 10 10" aria-hidden="true">{maximized
          ? <path d="M2.5 2.5V.5h7v7h-2M.5 2.5h7v7h-7z" />
          : <path d="M.5.5h9v9h-9z" />}</svg>
      </button>
      <button type="button" className="window-chrome__close" aria-label="Close" onClick={() => void win.close()}>
        <svg viewBox="0 0 10 10" aria-hidden="true"><path d="m0 0 10 10M10 0 0 10" /></svg>
      </button>
    </span>
  );
}

/** Windows: the whole menu (File, Edit, View, Playback, Help) from one button, as Spotify has it. */
function MenuButton() {
  const fa = useLocale() === 'fa';
  return (
    <button type="button" className="window-chrome__menu" aria-label={fa ? 'منو' : 'Menu'} title={fa ? 'منو' : 'Menu'}
      onClick={event => {
        const box = event.currentTarget.getBoundingClientRect();
        void invoke('menu_popup', { x: box.left, y: box.bottom + 4 }).catch(() => undefined);
      }}>
      <svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="3" cy="8" r="1.5" /><circle cx="8" cy="8" r="1.5" /><circle cx="13" cy="8" r="1.5" /></svg>
    </button>
  );
}

/**
 * The window moves by its top, as a system title bar would let it: the empty parts of the
 * sidebar's top row (window buttons and logo), of the page header and of the DJ console's top bar
 * are drag areas. Only a press on the area itself drags; its buttons and links still click.
 */
const DRAG_AREAS = ['.navigation__header', '[class*="h-[64px]"].absolute', '.dj__top'];

function useDragAreas() {
  useEffect(() => {
    const mark = () => {
      for (const el of document.querySelectorAll<HTMLElement>(DRAG_AREAS.join(','))) {
        if (!el.hasAttribute('data-tauri-drag-region')) el.setAttribute('data-tauri-drag-region', '');
      }
      // The sidebar's top padding (where the window buttons sit) is the sidebar itself: a strip
      // of its own over it takes the drag there.
      const sidebar = document.querySelector<HTMLElement>('.navigation-rail .navigation');
      if (sidebar && !sidebar.querySelector(':scope > .window-chrome__grip')) {
        const grip = document.createElement('div');
        grip.className = 'window-chrome__grip';
        grip.setAttribute('data-tauri-drag-region', '');
        grip.setAttribute('aria-hidden', 'true');
        sidebar.appendChild(grip);
      }
    };
    // Pages change a few times a minute; the DJ console changes the page hundreds of times a
    // second, so a DOM observer would run all the time. A look on navigation and once a second
    // is enough.
    mark();
    const timer = setInterval(mark, 1000);
    const onNavigate = () => requestAnimationFrame(mark);
    window.addEventListener('popstate', onNavigate);
    listeners.add(onNavigate);
    return () => { clearInterval(timer); window.removeEventListener('popstate', onNavigate); listeners.delete(onNavigate); };
  }, []);
}

export default function WindowChrome() {
  useDragAreas();
  // The way into the DJ console, here rather than in a page's header: pages come from the network,
  // the console and downloaded songs do not. Not on the console itself, nor before sign-in.
  const path = usePath();
  const dj = path !== '/dj' && path !== '/auth';
  // Straight into <body>, above every wrapper the app's providers draw (some make their own layer).
  return createPortal(
    <>
      {/* A thin strip along the whole top for dragging the window (and, on Windows, its buttons). */}
      <div className="window-chrome" data-tauri-drag-region>
        {!MAC && <WindowsButtons />}
      </div>
      {/* Top left, on the line of the macOS window buttons: Back and Forward. */}
      <div className="window-chrome__lead" data-tauri-drag-region dir="ltr">
        {!MAC && <MenuButton />}
        <Arrows />
        {dj && <span className="window-chrome__dj"><DjStudioCta /></span>}
      </div>
    </>,
    document.body,
  );
}
