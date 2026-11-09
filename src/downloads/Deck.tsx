import type { ComponentProps } from 'react';
import { useEffect, useSyncExternalStore } from 'react';
import type { DjDeck } from '@/lib/dj/engine';
import { wrapSamplePads } from '../dj/sample-loop';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import Original from '@/components/dj/Deck.tsx?original';
import type { DjTrack } from '@/lib/dj/engine';
import StemPanel from './StemPanel';

type LiveDeck = { index: number; state: { track: DjTrack | null; status: string; hotCues: (number | null)[] }; subscribe: (fn: () => void) => () => void };

/** Puts the analysis's hot cues on a song whose pads are still empty, as soon as it loads or is analysed. */
function useSavedCues(deck: LiveDeck, trackId: string, ready: boolean) {
  useEffect(() => {
    if (!ready || !trackId) return;
    let live = true;
    const apply = async () => {
      const found = await invoke<Record<string, { hotCues?: { ms: number }[] }>>('library_analysis', { ids: [trackId] }).catch(() => ({}));
      const cues = found[trackId]?.hotCues;
      if (!live || !cues?.length || deck.state.track?.id !== trackId || deck.state.hotCues.some(c => c != null)) return;
      // The engine's own setter is private; the field is the same one its pads and Auto write.
      (deck as unknown as { patch: (next: object) => void }).patch({ hotCues: Array.from({ length: 8 }, (_, i) => (cues[i] ? cues[i].ms / 1000 : null)) });
    };
    void apply();
    const stop = listen<{ id: string; status: string }>('analysis', e => { if (e.payload.id === trackId && e.payload.status === 'done') void apply(); });
    return () => { live = false; void stop.then(off => off()); };
  }, [deck, trackId, ready]);
}

/** The web's deck, with the desktop's offline button and stems under it. */
export default function Deck(props: ComponentProps<typeof Original>) {
  const deck = props.deck as unknown as LiveDeck;
  const key = useSyncExternalStore(deck.subscribe, () => `${deck.state.track?.id ?? ''}:${deck.state.status}`);
  const [trackId, status] = [key.slice(0, key.lastIndexOf(':')), key.slice(key.lastIndexOf(':') + 1)];
  const track = deck.state.track;
  useSavedCues(deck, trackId, status === 'ready');
  const live = props.deck as unknown as DjDeck;
  useEffect(() => { wrapSamplePads(live); }, [live]);
  return (
    <div className="dj-deck-stack" data-deck-drop={live.index}>
      <Original {...props} />
      <StemPanel deck={deck.index} title={track ? `${track.artist} - ${track.name}` : ''} trackId={trackId || null} hasTrack={status === 'ready'} key={trackId} />
    </div>
  );
}
