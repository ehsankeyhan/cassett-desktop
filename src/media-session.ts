import { invoke, isTauri } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

/**
 * `navigator.mediaSession`, carried to the system's Now Playing by `media_session.rs`. The web
 * view's own session does not reach macOS or Windows, so the player's code (local playback and
 * Playback Connect alike) talks to this one instead, unchanged.
 */
type Handler = (details: { action: string; seekTime?: number; seekOffset?: number }) => void;
type Artwork = { src: string; sizes?: string };
type Metadata = { title?: string; artist?: string; album?: string; artwork?: readonly Artwork[] };

class DesktopMediaMetadata {
  title: string; artist: string; album: string; artwork: Artwork[];
  constructor(init: Metadata = {}) {
    this.title = init.title ?? ''; this.artist = init.artist ?? ''; this.album = init.album ?? '';
    this.artwork = [...(init.artwork ?? [])];
  }
}

const biggest = (artwork: readonly Artwork[] = []) => {
  const size = (a: Artwork) => Math.max(0, ...(a.sizes ?? '').split(/\s+/).map(s => Number.parseInt(s, 10) || 0));
  const best = [...artwork].sort((a, b) => size(b) - size(a))[0];
  if (!best?.src) return undefined;
  try {
    const url = new URL(best.src, 'https://cassett.app/');
    return /^https?:$/.test(url.protocol) ? url.href : undefined;
  } catch { return undefined; }
};

export function installDesktopMediaSession() {
  if (!isTauri()) return;
  const handlers = new Map<string, Handler>();
  let metadata: Metadata | null = null;
  let playbackState: MediaSessionPlaybackState = 'none';
  let position: { duration?: number; position?: number } = {};
  let queued = false;
  let positionAt = 0;

  const send = () => {
    if (queued) return;
    queued = true;
    queueMicrotask(() => {
      queued = false;
      const duration = position.duration;
      void invoke('media_session_update', { now: {
        title: metadata?.title || null,
        artist: metadata?.artist || null,
        album: metadata?.album || null,
        artwork: biggest(metadata?.artwork) ?? null,
        duration: Number.isFinite(duration) ? duration : null,
        state: metadata ? playbackState : 'none',
        position: Number.isFinite(position.position) ? position.position : null,
      } }).catch(() => undefined);
    });
  };

  const session = {
    get metadata() { return metadata; },
    set metadata(value: Metadata | null) { metadata = value; send(); },
    get playbackState() { return playbackState; },
    set playbackState(value: MediaSessionPlaybackState) { playbackState = value; send(); },
    setPositionState(state?: { duration?: number; position?: number }) { position = state ? { ...state } : {}; positionAt = performance.now(); send(); },
    setActionHandler(action: string, handler: Handler | null) {
      if (handler) handlers.set(action, handler); else handlers.delete(action);
    },
    setMicrophoneActive() {}, setCameraActive() {},
  };

  Object.defineProperty(navigator, 'mediaSession', { value: session, configurable: true });
  Object.defineProperty(window, 'MediaMetadata', { value: DesktopMediaMetadata, configurable: true, writable: true });

  const projected = () => (position.position ?? 0) + (playbackState === 'playing' ? (performance.now() - positionAt) / 1000 : 0);
  void listen<{ action: string; seconds: number | null }>('media-session-action', ({ payload }) => {
    let action = payload.action;
    if (action === 'toggle') action = playbackState === 'playing' ? 'pause' : 'play';
    if (action === 'stop' && !handlers.has('stop')) action = 'pause';
    const seconds = payload.seconds ?? undefined;
    if ((action === 'seekforward' || action === 'seekbackward') && !handlers.has(action) && handlers.has('seekto')) {
      const by = (seconds ?? 10) * (action === 'seekforward' ? 1 : -1);
      handlers.get('seekto')!({ action: 'seekto', seekTime: Math.max(0, projected() + by) });
      return;
    }
    const handler = handlers.get(action);
    if (!handler) return;
    if (action === 'seekto') handler({ action, seekTime: seconds });
    else if (action === 'seekforward' || action === 'seekbackward') handler({ action, seekOffset: seconds });
    else handler({ action });
  });
}
