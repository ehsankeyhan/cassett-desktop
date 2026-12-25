import { Channel, invoke } from '@tauri-apps/api/core';
import type { DjTrack } from '@/lib/dj/engine';
import type { TrackSource } from '@/lib/dj/load-cache';
import type { Tones } from '@/lib/dj/tones';
import type { Peaks } from '@/lib/dj/waveform';
import { SongBuffer, SongBytes, unpack } from './web-audio';

/**
 * Songs, loaded in Rust: it fetches the file (from Cassett, a download or a folder), decodes it and
 * works out the waveform and the tones, all without the page holding a single sample. A song of
 * four minutes takes a fraction of a second, and neither the screen nor the other deck feels it.
 */
type Report = (progress: number) => void;

/** Cassett's own songs by their path, as Rust asks for them; anything else as it is. */
function sourceOf(url: string) {
  try {
    const { protocol, pathname, search } = new URL(url, location.href);
    return /^https?:$/.test(protocol) && pathname.startsWith('/api/') ? pathname + search : url;
  } catch { return url; }
}

/** The whole file, or null when it is not there (yet): what `read` in the web's engine answers. */
export async function read(url: string, signal: AbortSignal, alive: () => void, report: Report): Promise<SongBytes | null> {
  signal.throwIfAborted();
  const song = SongBytes.claim();
  const cancel = () => void invoke('song_cancel', { song });
  signal.addEventListener('abort', cancel, { once: true });
  try {
    const onProgress = new Channel<number>(progress => { alive(); report(progress); });
    const size = await invoke<number | null>('song_fetch', { song, source: sourceOf(url), onProgress });
    signal.throwIfAborted();
    return size === null ? null : new SongBytes(song, size);
  } finally { signal.removeEventListener('abort', cancel); }
}

type Head = { seconds: number; columns: number; tones: number; toneSeconds: number };
const NOTES = 12, BANDS = 7;

/** Decodes what was fetched and fills in what the web's engine would work out from the samples. */
export async function prepare(source: TrackSource) {
  const bytes = source.bytes as unknown as SongBytes;
  if (source.peaks && source.tones) return;
  const answer = await invoke<ArrayBuffer>('song_decode', { song: bytes.song, again: false });
  const { head, rest } = unpack<Head>(answer), { columns, tones } = head;
  bytes.seconds = head.seconds;
  bytes.waiting = true;
  const band = (i: number) => new Uint8Array(answer, rest + i * columns, columns);
  source.peaks = { low: band(0), mid: band(1), high: band(2), seconds: head.seconds } satisfies Peaks;
  const notes = rest + Math.ceil(columns * 3 / 4) * 4;
  source.tones = { notes: new Float32Array(answer, notes, tones * NOTES), bands: new Float32Array(answer, notes + tones * NOTES * 4, tones * BANDS), frames: tones, seconds: head.toneSeconds } satisfies Tones;
}

/** The deck's own steps that differ here, by their names in `lib/dj/engine.ts`. */
export const deckSteps = (source: (track: DjTrack, signal?: AbortSignal) => Promise<TrackSource>) => ({
  read,
  async source(this: unknown, track: DjTrack, signal?: AbortSignal) {
    const found = await source.call(this, track, signal);
    // A song fetched ahead of time is decoded when a deck wants it.
    if (signal) await prepare(found);
    return found;
  },
  prepareTrack: async (decoded: SongBuffer) => ({ left: decoded, right: decoded }),
});
