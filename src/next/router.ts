import { useSyncExternalStore } from 'react';

/** Client-side navigation for the shared pages, in place of Next's router. */
const listeners = new Set<() => void>();
const notify = () => listeners.forEach(fn => fn());
window.addEventListener('popstate', notify);

const subscribe = (fn: () => void) => { listeners.add(fn); return () => { listeners.delete(fn); }; };
const href = () => location.pathname + location.search;

/** The console and the player each drive audio: like the web app, moving between them reloads. */
const crossesDj = (to: string) => (to.split(/[?#]/)[0] === '/dj') !== (location.pathname === '/dj');

export function go(to: string, replace = false) {
  const target = new URL(to, location.href);
  if (target.origin !== location.origin) { window.open(target.href, '_blank'); return; }
  // These Next pages require server composition without a desktop API.
  if (/^\/(?:affiliate|section|latest-dj-mixes|new-albums|what-people-are-listening-to)(?:\/|$)/.test(target.pathname)) {
    window.open('https://cassett.app' + target.pathname + target.search + target.hash, '_blank');
    return;
  }
  if (crossesDj(target.pathname)) { location.assign(target.pathname + target.search); return; }
  history[replace ? 'replaceState' : 'pushState'](null, '', target.pathname + target.search + target.hash);
  notify();
}

export const useHref = () => useSyncExternalStore(subscribe, href);
