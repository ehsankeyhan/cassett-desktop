import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { useEffect, useRef } from 'react';
import { useAuth } from '@/lib/context/authContext';
import { setLocalePreference, useLocale } from '@/lib/i18n';
import { useOpenDjStudio } from '@/components/sections/DjStudioHeaderCta';
import usePlayback from '@/lib/playback/hooks/usePlayback';
import { addFolder, pickFolder } from './dj/library';
import { go } from './next/router';

/**
 * The menu bar's page side: the menu (src-tauri/src/menu.rs) sends an item's id, and this does
 * it with the player and router the page already has. Also Space for play/pause, as in Spotify.
 */
const SEEK_SECONDS = 10;
const VOLUME_STEP = 0.1;

const typing = (target: EventTarget | null) =>
  target instanceof HTMLElement && (target.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(target.tagName));

export default function MenuBridge() {
  const playback = usePlayback();
  const openDj = useOpenDjStudio();
  useEffect(() => {
    const shortcut = (event: KeyboardEvent) => {
      if (!(event.metaKey || event.ctrlKey) || event.altKey || event.shiftKey || typing(event.target)) return;
      if (event.code !== 'KeyD' && event.key.toLowerCase() !== 'd') return;
      if (event.defaultPrevented || ['/auth', '/dj'].includes(location.pathname)) return;
      event.preventDefault();
      if (!event.repeat) openDj();
    };
    window.addEventListener('keydown', shortcut);
    return () => window.removeEventListener('keydown', shortcut);
  }, [openDj]);
  const { logout } = useAuth();
  const locale = useLocale();
  // The listener is set once; it reads the player as it is now.
  const live = useRef({ playback, logout });
  live.current = { playback, logout };

  // The menu and the update dialogs speak the page's language.
  useEffect(() => { void invoke('menu_language', { locale }).catch(() => undefined); }, [locale]);

  useEffect(() => {
    const stop = listen<string>('menu', event => {
      const id = event.payload;
      const { playback: p, logout: signOut } = live.current;
      const volume = p.muted ? 0 : (p.volume ?? 0);
      if (id.startsWith('lang:')) { setLocalePreference(id.slice(5) as 'en' | 'fa'); return; }
      switch (id) {
        case 'settings': go('/profile'); break;
        case 'log-out': signOut(); break;
        case 'search': go('/search'); break;
        case 'downloads': go('/downloads'); break;
        case 'add-folder':
          void pickFolder().then(path => path && addFolder(path)).then(id => { if (id != null) go('/dj'); });
          break;
        case 'back': history.back(); break;
        case 'forward': history.forward(); break;
        case 'play': p.togglePlay(); break;
        case 'next': p.next(); break;
        case 'previous': p.previous(); break;
        case 'seek-forward': p.seek(Math.min(p.duration || Infinity, (p.position ?? 0) + SEEK_SECONDS)); break;
        case 'seek-backward': p.seek(Math.max(0, (p.position ?? 0) - SEEK_SECONDS)); break;
        case 'shuffle': p.toggleShuffle(); break;
        case 'repeat': p.toggleRepeat(); break;
        case 'volume-up': if (p.muted) p.toggleMute(); p.setVolume(Math.min(1, volume + VOLUME_STEP)); break;
        case 'volume-down': p.setVolume(Math.max(0, volume - VOLUME_STEP)); break;
        case 'mute': p.toggleMute(); break;
      }
    });
    return () => { void stop.then(off => off()); };
  }, []);

  // Windows has no menu bar to catch the shortcuts, so the page does, with the same ids.
  useEffect(() => {
    if (/Mac/.test(navigator.userAgent)) return;
    const onKey = (event: KeyboardEvent) => {
      if (!event.ctrlKey && !event.altKey) return;
      const key = event.key.length === 1 ? event.key.toLowerCase() : event.key;
      const ctrl = event.ctrlKey && !event.altKey, shift = event.shiftKey;
      const id =
        ctrl && !shift && key === ',' ? 'settings' :
        ctrl && shift && key === 'w' ? 'log-out' :
        ctrl && !shift && key === 'l' ? 'search' :
        ctrl && shift && key === 'd' ? 'downloads' :
        ctrl && !shift && key === 'o' ? 'add-folder' :
        ctrl && !shift && key === '0' ? 'zoom-reset' :
        ctrl && !shift && (key === '=' || key === '+') ? 'zoom-in' :
        ctrl && !shift && key === '-' ? 'zoom-out' :
        event.altKey && !event.ctrlKey && key === 'ArrowLeft' ? 'back' :
        event.altKey && !event.ctrlKey && key === 'ArrowRight' ? 'forward' :
        // Arrow and letter shortcuts are the player's only outside text boxes.
        typing(event.target) ? null :
        ctrl && shift && key === 'ArrowRight' ? 'seek-forward' :
        ctrl && shift && key === 'ArrowLeft' ? 'seek-backward' :
        ctrl && !shift && key === 'ArrowRight' ? 'next' :
        ctrl && !shift && key === 'ArrowLeft' ? 'previous' :
        ctrl && !shift && key === 's' ? 'shuffle' :
        ctrl && !shift && key === 'r' ? 'repeat' :
        ctrl && !shift && key === 'ArrowUp' ? 'volume-up' :
        ctrl && shift && key === 'ArrowDown' ? 'mute' :
        ctrl && !shift && key === 'ArrowDown' ? 'volume-down' : null;
      if (!id) return;
      event.preventDefault();
      void invoke('menu_action', { id });
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  // Space plays and pauses, except while typing; the DJ console keeps Space for itself.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.code !== 'Space' || event.repeat || event.metaKey || event.ctrlKey || event.altKey) return;
      if (typing(event.target) || location.pathname === '/dj') return;
      if ((event.target as HTMLElement | null)?.closest?.('button, [role="button"], [role="slider"]')) return;
      event.preventDefault();
      live.current.playback.togglePlay();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  return null;
}
