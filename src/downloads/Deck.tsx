import type { ComponentProps } from 'react';
import { useEffect, useSyncExternalStore } from 'react';
import type { DjDeck } from '@/lib/dj/engine';
import { wrapSamplePads } from '../dj/sample-loop';
import { analyse, useAnalysisRuns } from '../dj/analysis';
import { useKnown } from '../dj/library';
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
    // Analysed while on the deck (here or from the list): the grid, key, vocals and loudness
    // change under the music without reloading it, and the cues follow.
    const stop = listen<{ id: string; status: string }>('analysis', e => {
      if (e.payload.id !== trackId || e.payload.status !== 'done') return;
      void (deck as unknown as { refreshAnalysis?: () => Promise<void> }).refreshAnalysis?.();
      void apply();
    });
    return () => { live = false; void stop.then(off => off()); };
  }, [deck, trackId, ready]);
}

/**
 * Beside Sync and Master: analyse the song on the deck here, when Cassett has no analysis of it
 * (no tempo, or one guessed from the audio). Shows its progress, then "A" once done.
 */
function AnalyseButton({ deck }: { deck: DjDeck }) {
  const key = useSyncExternalStore(deck.subscribe, () => `${deck.state.track?.id ?? ''}|${deck.state.status}|${deck.state.listedBpm ?? ''}|${deck.state.estimated}`);
  const runs = useAnalysisRuns();
  const known = useKnown();
  const track = deck.state.track;
  void key;
  if (!track || deck.state.status !== 'ready') return null;
  const running = runs.get(track.id);
  const done = known.analysed.has(track.id) || (deck.state.listedBpm != null && !deck.state.estimated);
  if (running != null) {
    return <button type="button" className="dj-btn dj-btn--lead dj-analyse" data-running disabled title="Analysing">{Math.round(running * 100)}%</button>;
  }
  return (
    <button type="button" className="dj-btn dj-btn--lead dj-analyse" data-done={done || undefined}
      title={done ? 'Analysed: tempo, key, loudness and vocals. Click to analyse again.' : 'Analyse: tempo, beat grid, key, loudness and vocals'}
      onClick={() => void analyse([track])}>
      {done ? 'Analysed ✓' : 'Analyse'}
    </button>
  );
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
      <Original {...props} extraLead={<AnalyseButton deck={live} />}
        extraModes={<StemPanel deck={deck.index} title={track ? `${track.artist} - ${track.name}` : ''} trackId={trackId || null} hasTrack={status === 'ready'} key={trackId} />} />
    </div>
  );
}
