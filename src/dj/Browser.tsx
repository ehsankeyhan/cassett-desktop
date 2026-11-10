import { listen } from '@tauri-apps/api/event';
import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { clock } from '@/components/dj/controls';
import CircleProgress from '@/components/ui/CircleProgress';
import { useFavorite } from '@/lib/actions/favorites';
import { useAuth } from '@/lib/context/authContext';
import type { DjController } from '@/lib/dj/control/controller';
import type { DjEngine, DjTrack } from '@/lib/dj/engine';
import { harmony } from '@/lib/dj/music';
import { fetchCollection, fetchFeatures, fetchLibrary, searchTracks, type DjCollection, type DjLibrary } from '@/lib/dj/tracks';
import { useFreeAccess } from '@/lib/free-access/FreeAccessProvider';
import { useLocale, useMessages } from '@/lib/i18n';
import { djMessages } from '@/lib/i18n/messages/dj';
import { isFavorited, resolveFavoriteTarget } from '@/lib/library/favorites';
import { trackKey } from '@/lib/media/trackColumns';
import FavoriteFill from '@/public/icons/favorite-fill.svg';
import FavoriteIcon from '@/public/icons/favorite.svg';
import DownloadedIcon from '@/public/icons/downloaded.svg';
import SongIcon from '@/public/icons/song.svg';
import { addTrack, addTracks, pauseDownloads, resumeDownloads, useDownloads, type DownloadItem } from '../downloads/store';
import { toLocalTrack, type LocalRow } from './library';
import { addFolder, folderTracks, folders as listFolders, isLocal, pickFolder, removeFolder, rescanFolder, searchLocal, useKnown, useScan, type Folder } from './library';
import { analyse, pauseAnalysis, useAnalysisPaused, useAnalysisRuns, withAnalysis } from './analysis';
import { addToPlaylist, createPlaylist, deletePlaylist, lastPlaylist, playlistTracks, removeFromPlaylist, renamePlaylist, usePlaylists, type LocalPlaylist } from './playlists';
import ContextMenu, { type MenuItem, type MenuState } from './ContextMenu';
import { clearQueue, dequeue, enqueue, enqueueAt, moveInQueue, useQueue } from './queue';
import { dragRow, light, targetAt } from './drag';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { invoke } from '@tauri-apps/api/core';
import './browser.css';

export const DRAG_TYPE = 'application/x-cassett-dj-track';

type Source =
  | { kind: 'search' } | { kind: 'queue' } | { kind: 'liked' } | { kind: 'downloaded' }
  | { kind: 'folder'; folder: Folder } | { kind: 'local-playlist'; playlist: LocalPlaylist } | { kind: 'playlist'; collection: DjCollection; own: boolean };

const WORDS = {
  en: {
    songs: 'Songs',
    queue: 'Queue', addAllToQueue: 'Add all to queue', allQueued: 'All in the queue', addToQueue: 'Add to queue', playNext: 'Play next (Shift-click)', queued: 'In the queue', removeFromQueue: 'Remove from queue', clearQueue: 'Clear queue', queueEmpty: 'Press + on any song to line it up. AutoMix plays the queue first.', dragToReorder: 'Drag to reorder',
    downloaded: 'Downloaded', folders: 'Folders on this Mac', addFolder: 'Add folder', rescan: 'Rescan', remove: 'Remove from list',
    saved: 'Saved playlists', onThisMac: 'On this Mac', downloadAll: 'Download all', downloadingAll: 'Downloading…', allDownloaded: 'All downloaded',
    download: 'Download', downloading: 'Downloading', inDownloads: 'Downloaded', favorite: 'Add to favorites', unfavorite: 'Remove from favorites',
    sortBy: 'Sort by', filters: { fav: 'Favorites only', analysed: 'Analysed only', stems: 'With stems only' }, nothingMatches: 'Nothing matches these filters',
    stems: 'Stems ready', analysed: 'Analysed', analyse: 'Analyse', analyseAll: 'Analyse all', analysing: 'Analysing…', offline: 'Offline: your downloads and folders still work.',
    localPlaylists: 'Local playlists', newPlaylist: 'New playlist', playlistName: 'Playlist name', rename: 'Rename', deletePlaylist: 'Delete playlist', emptyPlaylist: 'Right-click a song, or drag it here, to add it to this playlist.',
    addToLast: (name: string) => `Add to “${name}”`, addToPlaylist: 'Add to playlist', removeFromPlaylist: 'Remove from playlist', loadA: 'Load on deck A', loadB: 'Load on deck B', playNextItem: 'Play next',
    analyseAgain: 'Analyse again', clearStems: 'Clear stems', pauseDownload: 'Pause download', resumeDownload: 'Resume download', pause: 'Pause', resume: 'Resume', paused: 'Paused',
    missing: 'This folder is not there any more', scanning: (d: number, t: number) => `Reading ${d} of ${t}…`, emptyFolder: 'No music in this folder yet', noDownloads: 'Songs you download show up here, also offline.',
  },
  fa: {
    songs: 'آهنگ‌ها',
    queue: 'صف پخش', addAllToQueue: 'همه به صف', allQueued: 'همه توی صف هستن', addToQueue: 'افزودن به صف', playNext: 'پخش بعدی (Shift-کلیک)', queued: 'توی صف هست', removeFromQueue: 'حذف از صف', clearQueue: 'پاک کردن صف', queueEmpty: 'روی + هر آهنگ بزن تا بره توی صف. AutoMix اول صف رو پخش می‌کنه.', dragToReorder: 'بکش تا جابجا بشه',
    downloaded: 'دانلود شده‌ها', folders: 'پوشه‌های این مک', addFolder: 'افزودن پوشه', rescan: 'بازخوانی', remove: 'حذف از لیست',
    saved: 'پلی‌لیست‌های ذخیره‌شده', onThisMac: 'روی این مک', downloadAll: 'دانلود همه', downloadingAll: 'در حال دانلود…', allDownloaded: 'همه دانلود شده',
    download: 'دانلود', downloading: 'در حال دانلود', inDownloads: 'دانلود شده', favorite: 'افزودن به علاقه‌مندی‌ها', unfavorite: 'حذف از علاقه‌مندی‌ها',
    sortBy: 'مرتب‌سازی با', filters: { fav: 'فقط علاقه‌مندی‌ها', analysed: 'فقط آنالیز شده‌ها', stems: 'فقط با استم' }, nothingMatches: 'چیزی با این فیلترها پیدا نشد',
    stems: 'استم آماده است', analysed: 'آنالیز شده', analyse: 'آنالیز', analyseAll: 'آنالیز همه', analysing: 'در حال آنالیز…', offline: 'آفلاین هستی: دانلودها و پوشه‌ها کار می‌کنن.',
    localPlaylists: 'پلی‌لیست‌های لوکال', newPlaylist: 'پلی‌لیست جدید', playlistName: 'اسم پلی‌لیست', rename: 'تغییر نام', deletePlaylist: 'حذف پلی‌لیست', emptyPlaylist: 'روی یه آهنگ راست‌کلیک کن، یا بکشش اینجا، تا به این پلی‌لیست اضافه بشه.',
    addToLast: (name: string) => `افزودن به «${name}»`, addToPlaylist: 'افزودن به پلی‌لیست', removeFromPlaylist: 'حذف از پلی‌لیست', loadA: 'لود روی دک A', loadB: 'لود روی دک B', playNextItem: 'پخش بعدی',
    analyseAgain: 'آنالیز دوباره', clearStems: 'پاک کردن استم', pauseDownload: 'توقف دانلود', resumeDownload: 'ادامه دانلود', pause: 'توقف', resume: 'ادامه', paused: 'متوقف',
    missing: 'این پوشه دیگه وجود نداره', scanning: (d: number, t: number) => `خوندن ${d} از ${t}…`, emptyFolder: 'هنوز آهنگی توی این پوشه نیست', noDownloads: 'آهنگ‌هایی که دانلود می‌کنی اینجا میان، آفلاین هم.',
  },
};

type SortKey = 'name' | 'artist' | 'bpm' | 'key' | 'time';
type Sort = { by: SortKey; up: boolean } | null;
type Filters = { fav: boolean; analysed: boolean; stems: boolean };
const VIEW_KEY = 'cassett:dj-browser-view';
const readView = (): { sort: Sort; filters: Filters } => {
  const none = { sort: null, filters: { fav: false, analysed: false, stems: false } };
  try { return { ...none, ...JSON.parse(localStorage.getItem(VIEW_KEY) ?? '{}') }; } catch { return none; }
};
// Keys sort round the Camelot wheel (1A, 1B, 2A…), so neighbours that mix well sit together.
const camelotRank = (label: string | undefined) => {
  const m = label?.match(/^(\d+)([AB])$/);
  return m ? Number(m[1]) * 2 + (m[2] === 'B' ? 1 : 0) : null;
};
const sortValue = (track: DjTrack, by: SortKey): string | number | null => {
  switch (by) {
    case 'name': return track.name.toLocaleLowerCase();
    case 'artist': return track.artist?.toLocaleLowerCase() || null;
    case 'bpm': return track.features?.bpm ?? null;
    case 'key': return camelotRank(trackKey(track.features)?.label);
    case 'time': return track.durationMs ?? null;
  }
};

const sourceKey = (s: Source) => s.kind === 'folder' ? `folder:${s.folder.id}` : s.kind === 'local-playlist' ? `local-playlist:${s.playlist.id}` : s.kind === 'playlist' ? `playlist:${s.collection.id}` : s.kind;

/** A catalog song's star, the web's own favourite control. */
function Star({ track, label }: { track: DjTrack; label: { on: string; off: string } }) {
  const data = useMemo(() => ({ id: track.id, type: 'track' }), [track.id]);
  const { isFavorite, toggle, target } = useFavorite(data);
  if (!target) return <span />;
  return (
    <button type="button" className="dj-row-star" data-on={isFavorite} aria-pressed={isFavorite}
      aria-label={isFavorite ? label.on : label.off} title={isFavorite ? label.on : label.off}
      onClick={event => { event.stopPropagation(); void toggle(); }}>
      {isFavorite ? <FavoriteFill /> : <FavoriteIcon />}
    </button>
  );
}

/** Download state of one catalog song, with the button that starts it. */
function DownloadCell({ track, row, t }: { track: DjTrack; row: DownloadItem | undefined; t: typeof WORDS.en }) {
  const access = useFreeAccess();
  if (row?.status === 'completed') return <span className="dj-row-tag dj-row-tag--done" title={t.inDownloads}>✓</span>;
  if (row?.status === 'pending' || row?.status === 'downloading') {
    return (
      <button type="button" className="dj-row-progress" title={`${t.downloading} · ${t.pauseDownload}`} aria-label={`${t.pauseDownload}: ${track.name}`}
        onClick={event => { event.stopPropagation(); void pauseDownloads([track.id]); }}>
        <CircleProgress size={16} progress={row.progress * 100} strokeWidth={2} />
      </button>
    );
  }
  if (row?.status === 'paused') {
    return (
      <button type="button" className="dj-row-download" data-paused title={`${t.paused} ${Math.round(row.progress * 100)}% · ${t.resumeDownload}`} aria-label={`${t.resumeDownload}: ${track.name}`}
        onClick={event => { event.stopPropagation(); void resumeDownloads([track.id]); }}>
        ▶
      </button>
    );
  }
  return (
    <button type="button" className="dj-row-download" aria-label={`${t.download}: ${track.name}`} title={t.download}
      onClick={event => { event.stopPropagation(); if (access.ensure('offlineDownloads')) void addTrack({ id: track.id, trackName: track.name, artists: [{ name: track.artist }], images: track.image, downloadLink: track.link }); }}>
      ↓
    </button>
  );
}

/**
 * The console's library, for the desktop: the web's sources plus downloads that play offline and
 * folders on this computer, a favourite star and download control on catalog rows, and tags for
 * songs that have stems or an analysis ready.
 */
export default function Browser({ engine, control, token, onLoad, onListChange }: {
  engine: DjEngine; control: DjController; token: string | undefined;
  onLoad: (deck: 0 | 1, track: DjTrack) => void; onListChange: (tracks: DjTrack[]) => void;
}) {
  const m = useMessages(djMessages);
  const locale = useLocale();
  const t = locale === 'fa' ? WORDS.fa : WORDS.en;
  const { userData } = useAuth();
  const access = useFreeAccess();
  const downloads = useDownloads();
  const knownSongs = useKnown();
  const queue = useQueue();
  const queuedIds = useMemo(() => new Set(queue.map(x => x.id)), [queue]);
  const analysing = useAnalysisRuns();
  const analysisPaused = useAnalysisPaused();
  const playlists = usePlaylists();
  const [menu, setMenu] = useState<MenuState>(null);
  const closeMenu = useCallback(() => setMenu(null), []);
  // The name box in the tree: a new playlist (with the songs waiting to go in it), or a rename.
  const [naming, setNaming] = useState<{ id?: number; name: string; pending?: DjTrack[] } | null>(null);
  const [source, setSource] = useState<Source>({ kind: 'search' });
  const [query, setQuery] = useState('');
  const [library, setLibrary] = useState<DjLibrary | null>(null);
  const [offline, setOffline] = useState(false);
  const [localFolders, setLocalFolders] = useState<Folder[]>([]);
  const [tracks, setTracks] = useState<DjTrack[]>([]);
  const [localHits, setLocalHits] = useState<DjTrack[]>([]);
  const [status, setStatus] = useState<'idle' | 'loading' | 'error'>('idle');
  const [compatibleOnly, setCompatibleOnly] = useState(false);
  const [view, setView] = useState(readView);
  useEffect(() => { try { localStorage.setItem(VIEW_KEY, JSON.stringify(view)); } catch { /* Private storage: this session only. */ } }, [view]);
  const sortBy = (by: SortKey) => setView(v => ({ ...v, sort: v.sort?.by !== by ? { by, up: true } : v.sort.up ? { by, up: false } : null }));
  const flip = (name: keyof Filters) => setView(v => ({ ...v, filters: { ...v.filters, [name]: !v.filters[name] } }));
  // Only the key of the deck on air matters here. Following whole deck and mixer state re-drew every
  // row on each fader move and tick (fifty times a second in a mix); this re-draws when the key does.
  const subscribeKey = useCallback((changed: () => void) => {
    const off = [engine.decks[0].subscribe(changed), engine.decks[1].subscribe(changed), engine.subscribe(changed)];
    return () => off.forEach(stop => stop());
  }, [engine]);
  const masterKey = useSyncExternalStore(subscribeKey, () => engine.liveDeck()?.displayKey() ?? null, () => null);
  // Which songs sit on the decks, so their rows light A or B.
  const onDecks = useSyncExternalStore(subscribeKey, () => `${engine.decks[0].state.track?.id ?? ''}|${engine.decks[1].state.track?.id ?? ''}`, () => '|');
  const [onA, onB] = onDecks.split('|');
  const relationOf = (track: DjTrack) => harmony(masterKey, trackKey(track.features)?.label);
  const scan = useScan(source.kind === 'folder' ? source.folder.id : null);

  const refreshFolders = useCallback(() => { void listFolders().then(setLocalFolders); }, []);
  useEffect(() => { refreshFolders(); }, [refreshFolders]);
  useEffect(() => {
    const stop = listen<{ finished: boolean }>('library-scan', event => { if (event.payload.finished) refreshFolders(); });
    return () => { void stop.then(off => off()); };
  }, [refreshFolders]);

  useEffect(() => {
    const abort = new AbortController();
    fetchLibrary(token, locale, abort.signal)
      .then(next => { setLibrary(next); setOffline(false); })
      .catch(() => { if (!abort.signal.aborted) { setOffline(true); setSource(s => (s.kind === 'search' ? { kind: 'downloaded' } : s)); } });
    return () => abort.abort();
  }, [token, locale]);

  const downloadedTracks = useMemo(() => downloads.filter(d => d.status === 'completed').map(d => {
    const raw = d.track as Record<string, unknown>;
    return { id: d.id, name: d.title, artist: d.artist, link: d.source, image: d.has_art ? `/api/local-art/${encodeURIComponent(d.id)}` : (raw.images as string | undefined), durationMs: (raw.durationMs as number | undefined) ?? undefined, features: (raw.audioFeatures as DjTrack['features']) ?? null };
  }), [downloads]);

  // Each source's songs. The downloaded list follows the downloads as they finish.
  const downloadedKey = downloadedTracks.map(d => d.id).join(',');
  useEffect(() => {
    const abort = new AbortController();
    let run: Promise<DjTrack[]>;
    const start = () => {
      if (source.kind === 'search') {
        const q = query.trim();
        run = q ? searchTracks(q, locale, abort.signal) : Promise.resolve([]);
        void (q ? searchLocal(q) : Promise.resolve([])).then(hits => { if (!abort.signal.aborted) setLocalHits(hits); });
      } else {
        setLocalHits([]);
        if (source.kind === 'queue') run = Promise.resolve(queue);
        else if (source.kind === 'liked') run = Promise.resolve(library?.liked ?? []);
        else if (source.kind === 'downloaded') run = Promise.resolve(downloadedTracks);
        else if (source.kind === 'folder') run = folderTracks(source.folder.id);
        else if (source.kind === 'local-playlist') run = playlistTracks(source.playlist.id);
        else run = fetchCollection(source.collection, token, locale, abort.signal);
      }
      setStatus('loading');
      run.then(async list => {
        if (abort.signal.aborted) return;
        list = await withAnalysis(list);
        if (abort.signal.aborted) return;
        setTracks(list); setStatus('idle');
        // Every row without a tempo gets Cassett's analysis (or this computer's, through the
        // proxy), a few at a time down the list.
        const unknown = list.filter(x => !x.features?.bpm && !isLocal(x)).map(x => x.id);
        for (let i = 0; i < unknown.length && !offline && !abort.signal.aborted; i += 24) {
          const features = await fetchFeatures(unknown.slice(i, i + 24), abort.signal).catch(() => ({} as Record<string, DjTrack['features']>));
          if (!abort.signal.aborted) setTracks(current => current.map(x => features[x.id] ? { ...x, features: features[x.id] } : x));
        }
      }).catch(() => { if (!abort.signal.aborted) setStatus('error'); });
    };
    const timer = setTimeout(start, source.kind === 'search' ? 350 : 0);
    return () => { clearTimeout(timer); abort.abort(); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [source, query, library, token, locale, source.kind === 'downloaded' ? downloadedKey : '', source.kind === 'queue' ? queue : null, source.kind === 'local-playlist' ? playlists : null, scan === null, knownSongs.analysed.size]);

  const all = useMemo(() => [...localHits, ...tracks.filter(x => !localHits.some(h => h.id === x.id))], [localHits, tracks]);
  const { userData: favoritesOf } = useAuth();
  const visible = useMemo(() => {
    const { sort, filters } = view;
    let list = compatibleOnly && masterKey ? all.filter(x => ['same', 'compatible'].includes(relationOf(x))) : all;
    if (filters.fav) list = list.filter(x => !isLocal(x) && isFavorited(favoritesOf, resolveFavoriteTarget({ id: x.id, type: 'track' })));
    if (filters.analysed) list = list.filter(x => !!x.features?.bpm || knownSongs.analysed.has(x.id));
    if (filters.stems) list = list.filter(x => knownSongs.stems.has(x.id));
    if (!sort) return list;
    // Songs missing the value go last either way; ties keep the source's order.
    return list.map((x, i) => ({ x, i, v: sortValue(x, sort.by) })).sort((a, b) => {
      if (a.v == null || b.v == null) return a.v == null ? (b.v == null ? a.i - b.i : 1) : -1;
      const d = typeof a.v === 'string' ? a.v.localeCompare(b.v as string) : a.v - (b.v as number);
      return (sort.up ? d : -d) || a.i - b.i;
    }).map(r => r.x);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [all, view, compatibleOnly, masterKey, favoritesOf, knownSongs]);
  const filtering = view.filters.fav || view.filters.analysed || view.filters.stems;
  useEffect(() => { onListChange(visible); }, [visible, onListChange]);

  // Sources in the order the listener reaches for them.
  const userId = String(userData?.id ?? '');
  const localPlaylists = playlists;
  const sources: Source[] = useMemo(() => {
    const playlists = (library?.playlists ?? []).map(collection => {
      const id = String(collection.raw.originalId ?? collection.id);
      return { kind: 'playlist' as const, collection, own: /playlistCassett/.test(id) && !!userId && id.includes(`${userId}_`) };
    });
    return [{ kind: 'search' }, { kind: 'queue' }, { kind: 'liked' }, { kind: 'downloaded' },
      ...localFolders.map(folder => ({ kind: 'folder' as const, folder })),
      ...localPlaylists.map(playlist => ({ kind: 'local-playlist' as const, playlist })),
      ...playlists.filter(p => p.own), ...playlists.filter(p => !p.own)];
  }, [library, localFolders, localPlaylists, userId]);
  useEffect(() => {
    setSource(current => {
      if (current.kind !== 'local-playlist') return current;
      const now = localPlaylists.find(p => p.id === current.playlist.id);
      if (!now) return { kind: 'downloaded' };
      return now.name === current.playlist.name && now.tracks === current.playlist.tracks ? current : { kind: 'local-playlist', playlist: now };
    });
  }, [localPlaylists]);
  const isFavoritePlaylist = (collection: DjCollection) => isFavorited(userData, resolveFavoriteTarget(collection.raw));

  // The controller's browse knob and load buttons work on this selection.
  const [selected, setSelected] = useState(0);
  const listRef = useRef<HTMLDivElement>(null);
  const shown = useRef<DjTrack[]>([]);
  shown.current = visible;
  const selectedRef = useRef(selected);
  selectedRef.current = selected;
  useEffect(() => { setSelected(0); }, [tracks]);
  const [focus, setFocus] = useState<'sources' | 'tracks'>('tracks');
  const [sourceCursor, setSourceCursor] = useState(0);
  const state = useRef({ focus, sourceCursor, sources });
  state.current = { focus, sourceCursor, sources };
  useEffect(() => {
    control.library = {
      move: step => {
        if (state.current.focus === 'sources') setSourceCursor(c => Math.max(0, Math.min(state.current.sources.length - 1, c + step)));
        else setSelected(current => Math.max(0, Math.min(shown.current.length - 1, current + step)));
      },
      load: deck => { const track = shown.current[selectedRef.current]; if (track) onLoad(deck, track); },
      push: () => {
        if (state.current.focus === 'sources') {
          const next = state.current.sources[state.current.sourceCursor];
          if (next) setSource(next);
          setFocus('tracks');
          return;
        }
        const track = shown.current[selectedRef.current];
        if (!track) return;
        const live = engine.liveDeck();
        onLoad(live?.state.playing ? (live.index === 0 ? 1 : 0) : 0, track);
      },
      back: () => setFocus('sources'),
    };
    return () => { control.library = null; };
  }, [control, engine, onLoad]);
  useEffect(() => { listRef.current?.querySelector('[data-selected="true"]')?.scrollIntoView({ block: 'nearest' }); }, [selected]);

  const downloadOf = (id: string) => downloads.find(d => d.id === id);
  const catalogRows = visible.filter(x => !isLocal(x));
  const missingDownloads = catalogRows.filter(x => downloadOf(x.id)?.status !== 'completed');
  const downloadingAny = catalogRows.some(x => ['pending', 'downloading'].includes(downloadOf(x.id)?.status ?? ''));
  const pausedDownloads = catalogRows.filter(x => downloadOf(x.id)?.status === 'paused').map(x => x.id);
  const activeDownloads = catalogRows.filter(x => ['pending', 'downloading'].includes(downloadOf(x.id)?.status ?? '')).map(x => x.id);
  const canDownloadAll = (source.kind === 'liked' || source.kind === 'playlist' || source.kind === 'local-playlist' || source.kind === 'queue') && catalogRows.length > 0;
  const unanalysed = visible.filter(x => !x.features?.bpm && !knownSongs.analysed.has(x.id));
  const analysingAny = visible.some(x => analysing.has(x.id));
  const analysingCount = visible.filter(x => analysing.has(x.id)).length;

  const queueDownload = (track: DjTrack) => {
    if (access.ensure('offlineDownloads')) void addTrack({ id: track.id, trackName: track.name, artists: [{ name: track.artist }], images: track.image, downloadLink: track.link });
  };
  const commitName = async () => {
    const named = naming;
    setNaming(null);
    const name = named?.name.trim();
    if (!named || !name) return;
    if (named.id != null) { await renamePlaylist(named.id, name).catch(() => undefined); return; }
    const id = await createPlaylist(name).catch(() => null);
    if (id == null) return;
    if (named.pending?.length) await addToPlaylist(id, named.pending).catch(() => undefined);
    else setSource({ kind: 'local-playlist', playlist: { id, name, tracks: 0 } });
  };
  const trackMenu = (track: DjTrack): MenuItem[] => {
    const last = lastPlaylist(localPlaylists);
    const here = source.kind === 'local-playlist' ? source.playlist.id : null;
    const download = downloadOf(track.id);
    const analysed = !!track.features?.bpm || knownSongs.analysed.has(track.id);
    const items: MenuItem[] = [];
    if (last && last.id !== here) items.push({ label: t.addToLast(last.name), onSelect: () => void addToPlaylist(last.id, [track]) });
    items.push({ label: t.addToPlaylist, items: [
      ...localPlaylists.filter(p => p.id !== here).map(p => ({ label: p.name, hint: String(p.tracks), onSelect: () => void addToPlaylist(p.id, [track]) })),
      ...(localPlaylists.some(p => p.id !== here) ? ['-' as const] : []),
      { label: `+ ${t.newPlaylist}…`, onSelect: () => setNaming({ name: '', pending: [track] }) },
    ] });
    items.push('-', { label: t.loadA, onSelect: () => onLoad(0, track) }, { label: t.loadB, onSelect: () => onLoad(1, track) }, '-');
    if (queuedIds.has(track.id)) items.push({ label: t.removeFromQueue, onSelect: () => dequeue(track.id) });
    else items.push({ label: t.playNextItem, onSelect: () => enqueue(track, true) }, { label: t.addToQueue, onSelect: () => enqueue(track) });
    items.push('-', { label: analysed ? t.analyseAgain : t.analyse, disabled: analysing.has(track.id), onSelect: () => void analyse([track]) });
    if (!isLocal(track)) {
      if (download?.status === 'pending' || download?.status === 'downloading') items.push({ label: t.pauseDownload, onSelect: () => void pauseDownloads([track.id]) });
      else if (download?.status === 'paused') items.push({ label: t.resumeDownload, onSelect: () => void resumeDownloads([track.id]) });
      else if (download?.status !== 'completed') items.push({ label: t.download, onSelect: () => queueDownload(track) });
    }
    if (knownSongs.stems.has(track.id)) items.push({ label: t.clearStems, danger: true, onSelect: () => void invoke('stems_clear', { track: track.id }) });
    if (here != null) items.push('-', { label: t.removeFromPlaylist, danger: true, onSelect: () => void removeFromPlaylist(here, [track.id]) });
    return items;
  };

  const startDownloadAll = () => {
    if (!access.ensure('offlineDownloads')) return;
    void addTracks(missingDownloads.map(x => ({ id: x.id, trackName: x.name, artists: [{ name: x.artist }], images: x.image, downloadLink: x.link })));
  };
  const showFolder = async (id: number) => {
    const next = await listFolders();
    setLocalFolders(next);
    const added = next.find(f => f.id === id);
    if (added) setSource({ kind: 'folder', folder: added });
  };

  // From Finder: folders join the library wherever they land; songs go onto the deck or into
  // the queue they are dropped on, or into the queue when they land on the library.
  const dropRef = useRef({ onLoad, showFolder });
  dropRef.current = { onLoad, showFolder };
  useEffect(() => {
    const stop = getCurrentWebview().onDragDropEvent(async event => {
      const p = event.payload;
      if (p.type === 'leave') { light(null); return; }
      const ratio = window.devicePixelRatio || 1;
      const x = p.position.x / ratio, y = p.position.y / ratio;
      if (p.type === 'over' || p.type === 'enter') { light(x, y); return; }
      light(null);
      const target = targetAt(x, y);
      const dropped = await invoke<{ folders: string[]; tracks: LocalRow[] }>('library_drop', { paths: p.paths }).catch(() => null);
      if (!dropped) return;
      let lastFolder: number | null = null;
      for (const folder of dropped.folders) lastFolder = await addFolder(folder).catch(() => null);
      const songs = dropped.tracks.map(toLocalTrack);
      if (target?.kind === 'deck' && songs[0]) dropRef.current.onLoad(target.deck, songs[0]);
      else if (target?.kind === 'queue-row') songs.forEach((song, i) => enqueueAt(song, target.index + i));
      else if (target && songs.length) songs.forEach(song => enqueue(song));
      if (lastFolder != null) await dropRef.current.showFolder(lastFolder);
      else if (songs.length && target?.kind !== 'deck') setSource({ kind: 'queue' });
    });
    return () => { void stop.then(off => off()); };
  }, []);

  const onAddFolder = async () => {
    const path = await pickFolder();
    if (!path) return;
    const id = await addFolder(path);
    const next = await listFolders();
    setLocalFolders(next);
    const added = next.find(f => f.id === id);
    if (added) setSource({ kind: 'folder', folder: added });
  };

  const label = (s: Source) => s.kind === 'search' ? m.browser.search : s.kind === 'queue' ? t.queue : s.kind === 'liked' ? t.songs
    : s.kind === 'downloaded' ? t.downloaded : s.kind === 'folder' ? s.folder.name : s.kind === 'local-playlist' ? s.playlist.name : s.collection.name;
  const heading = (s: Source, i: number) => {
    const previous = sources[i - 1];
    if (s.kind === 'folder' && previous?.kind !== 'folder') return t.folders;
    if (s.kind === 'local-playlist' && previous?.kind !== 'local-playlist') return t.localPlaylists;
    if (s.kind === 'playlist' && s.own && !(previous?.kind === 'playlist' && previous.own)) return m.browser.playlists;
    if (s.kind === 'playlist' && !s.own && !(previous?.kind === 'playlist' && !previous.own)) return t.saved;
    return null;
  };
  const empty = source.kind === 'queue' ? t.queueEmpty : source.kind === 'downloaded' ? t.noDownloads : source.kind === 'folder' ? (source.folder.missing ? t.missing : t.emptyFolder) : source.kind === 'local-playlist' ? t.emptyPlaylist : m.browser.empty;
  const stars = { on: t.unfavorite, off: t.favorite };

  return (
    <section className="dj-browser dj-browser--desktop" aria-label={m.browser.search}>
      <nav className="dj-browser__tree">
        {sources.map((next, i) => {
          const title = heading(next, i);
          const favorite = next.kind === 'playlist' && isFavoritePlaylist(next.collection);
          return (
            <span key={sourceKey(next)}>
              {title && <h3>{title}</h3>}
              <button type="button" dir="auto" data-queue-drop={next.kind === 'queue' || undefined} data-on={sourceKey(next) === sourceKey(source)} data-cursor={focus === 'sources' && i === sourceCursor}
                data-missing={next.kind === 'folder' && next.folder.missing}
                data-playlist-drop={next.kind === 'local-playlist' ? next.playlist.id : undefined}
                onContextMenu={next.kind !== 'local-playlist' ? undefined : e => {
                  e.preventDefault();
                  const playlist = next.playlist;
                  setMenu({ x: e.clientX, y: e.clientY, items: [
                    { label: t.rename, onSelect: () => setNaming({ id: playlist.id, name: playlist.name }) },
                    { label: t.deletePlaylist, danger: true, onSelect: () => void deletePlaylist(playlist.id) },
                  ] });
                }}
                onClick={() => { setSource(next); setSourceCursor(i); setFocus('tracks'); }}>
                {next.kind === 'queue' && (
                  <svg className="dj-source-icon dj-source-icon--line" viewBox="0 0 16 16" aria-hidden="true">
                    <path d="M2 4h9M2 8h9M2 12h5.5M12.5 9.5v5M10 12h5" strokeWidth="1.4" strokeLinecap="round" />
                  </svg>
                )}
                {next.kind === 'liked' && <SongIcon className="dj-source-icon" aria-hidden="true" />}
                {next.kind === 'downloaded' && <DownloadedIcon className="dj-source-icon" aria-hidden="true" />}
                {next.kind === 'folder' && (
                  <svg className="dj-source-icon dj-source-icon--line" viewBox="0 0 16 16" aria-hidden="true">
                    <path d="M1.75 4.25a1 1 0 0 1 1-1h3.4l1.5 1.6h5.6a1 1 0 0 1 1 1v6.9a1 1 0 0 1-1 1H2.75a1 1 0 0 1-1-1z" strokeWidth="1.3" strokeLinejoin="round" />
                  </svg>
                )}
                <span className="dj-source-label">{label(next)}</span>
                {favorite && <FavoriteFill className="dj-source-star" aria-label={t.unfavorite} />}
                {next.kind === 'queue' && queue.length > 0 && <span className="dj-source-count">{queue.length}</span>}
                {next.kind === 'downloaded' && downloadedTracks.length > 0 && <span className="dj-source-count">{downloadedTracks.length}</span>}
                {next.kind === 'folder' && <span className="dj-source-count">{next.folder.tracks}</span>}
                {next.kind === 'local-playlist' && (
                  <svg className="dj-source-icon dj-source-icon--line" viewBox="0 0 16 16" aria-hidden="true" style={{ order: -1 }}>
                    <path d="M2 4h12M2 8h8M2 12h6M12.5 8.5v5.2M12.5 8.5l2.2.9" strokeWidth="1.4" strokeLinecap="round" />
                  </svg>
                )}
                {next.kind === 'local-playlist' && <span className="dj-source-count">{next.playlist.tracks}</span>}
              </button>
              {next.kind === 'downloaded' && !localFolders.length && <h3>{t.folders}</h3>}
            </span>
          );
        })}
        <button type="button" className="dj-source-add" onClick={() => void onAddFolder()}>+ {t.addFolder}</button>
        {naming ? (
          <input className="dj-source-name" autoFocus dir="auto" value={naming.name} placeholder={t.playlistName} aria-label={t.playlistName} maxLength={120}
            onChange={e => setNaming({ ...naming, name: e.target.value })}
            onKeyDown={e => { e.stopPropagation(); if (e.key === 'Enter') void commitName(); else if (e.key === 'Escape') setNaming(null); }}
            onBlur={() => void commitName()} />
        ) : (
          <button type="button" className="dj-source-add" onClick={() => setNaming({ name: '' })}>+ {t.newPlaylist}</button>
        )}
      </nav>
      <div className="dj-browser__list" data-queue-drop={source.kind === 'queue' || undefined}>
        <div className="dj-browser__bar">
          <button type="button" className="dj-btn" aria-label={m.browser.back} onClick={() => setFocus('sources')}>‹ {m.browser.back}</button>
          {source.kind === 'search' && (
            <input type="search" value={query} placeholder={m.browser.searchPlaceholder} aria-label={m.browser.search} onChange={e => setQuery(e.target.value)} />
          )}
          <button type="button" className="dj-btn" data-on={compatibleOnly} disabled={!masterKey} title={m.browser.compatibleHint} onClick={() => setCompatibleOnly(on => !on)}>{m.browser.compatible}</button>
          {source.kind === 'queue' && queue.length > 0 && <button type="button" className="dj-btn" onClick={clearQueue}>{t.clearQueue}</button>}
          {source.kind !== 'queue' && visible.length > 0 && (() => {
            const missing = visible.filter(x => !queuedIds.has(x.id));
            return (
              <button type="button" className="dj-btn" disabled={!missing.length} onClick={() => missing.forEach(x => enqueue(x))}>
                {missing.length ? `+ ${t.addAllToQueue} (${missing.length})` : `✓ ${t.allQueued}`}
              </button>
            );
          })()}
          <span className="dj-filters" role="group">
            <button type="button" data-on={view.filters.fav} aria-pressed={view.filters.fav} title={t.filters.fav} aria-label={t.filters.fav} onClick={() => flip('fav')}><FavoriteFill aria-hidden="true" /></button>
            <button type="button" data-on={view.filters.analysed} aria-pressed={view.filters.analysed} title={t.filters.analysed} aria-label={t.filters.analysed} onClick={() => flip('analysed')}>A</button>
            <button type="button" data-on={view.filters.stems} aria-pressed={view.filters.stems} title={t.filters.stems} aria-label={t.filters.stems} onClick={() => flip('stems')}>S</button>
          </span>
          {downloadingAny ? (
            <button type="button" className="dj-btn" title={t.pauseDownload} onClick={() => void pauseDownloads(activeDownloads)}>❚❚ {t.downloadingAll} ({activeDownloads.length})</button>
          ) : pausedDownloads.length ? (
            <button type="button" className="dj-btn" onClick={() => void resumeDownloads(pausedDownloads)}>▶ {t.resumeDownload} ({pausedDownloads.length})</button>
          ) : canDownloadAll && (
            <button type="button" className="dj-btn" disabled={!missingDownloads.length} onClick={startDownloadAll}>
              {missingDownloads.length ? `↓ ${t.downloadAll} (${missingDownloads.length})` : `✓ ${t.allDownloaded}`}
            </button>
          )}
          {analysingAny || (analysisPaused && analysing.size > 0) ? (
            <button type="button" className="dj-btn" data-on={analysisPaused} title={analysisPaused ? t.resume : t.pause} onClick={() => void pauseAnalysis(!analysisPaused)}>
              {analysisPaused ? `▶ ${t.resume}: ${t.analyse} (${analysing.size})` : `❚❚ ${t.analysing} (${analysingCount})`}
            </button>
          ) : visible.length > 0 && (
            <button type="button" className="dj-btn" disabled={!unanalysed.length} onClick={() => void analyse(unanalysed)}>
              {`${t.analyseAll}${unanalysed.length ? ` (${unanalysed.length})` : ''}`}
            </button>
          )}
          {source.kind === 'folder' && <>
            <button type="button" className="dj-btn" disabled={!!scan} onClick={() => void rescanFolder(source.folder.id)}>{t.rescan}</button>
            <button type="button" className="dj-btn" onClick={() => { void removeFolder(source.folder.id).then(() => { refreshFolders(); setSource({ kind: 'downloaded' }); }); }}>{t.remove}</button>
          </>}
          <span className="muted" dir="auto">
            {offline ? t.offline : scan ? t.scanning(scan.done, scan.total) : status === 'loading' ? m.browser.loading : status === 'error' ? m.browser.failed : m.browser.hint}
          </span>
        </div>
        <div className="dj-table dj-table--desktop" role="table" ref={listRef} data-focus={focus === 'tracks'}>
          <div className="dj-table__head" role="row">
            <span /><span /><span><button type="button" className="dj-sort" data-on={view.sort?.by === 'name' || undefined} title={`${t.sortBy} ${m.browser.name}`} onClick={() => sortBy('name')}>{m.browser.name}{view.sort?.by === 'name' ? (view.sort.up ? ' ↑' : ' ↓') : ''}</button></span><span><button type="button" className="dj-sort" data-on={view.sort?.by === 'artist' || undefined} title={`${t.sortBy} ${m.browser.artist}`} onClick={() => sortBy('artist')}>{m.browser.artist}{view.sort?.by === 'artist' ? (view.sort.up ? ' ↑' : ' ↓') : ''}</button></span><span><button type="button" className="dj-sort" data-on={view.sort?.by === 'bpm' || undefined} title={`${t.sortBy} ${m.browser.bpm}`} onClick={() => sortBy('bpm')}>{m.browser.bpm}{view.sort?.by === 'bpm' ? (view.sort.up ? ' ↑' : ' ↓') : ''}</button></span><span><button type="button" className="dj-sort" data-on={view.sort?.by === 'key' || undefined} title={`${t.sortBy} ${m.browser.key}`} onClick={() => sortBy('key')}>{m.browser.key}{view.sort?.by === 'key' ? (view.sort.up ? ' ↑' : ' ↓') : ''}</button></span><span><button type="button" className="dj-sort" data-on={view.sort?.by === 'time' || undefined} title={`${t.sortBy} ${m.browser.time}`} onClick={() => sortBy('time')}>{m.browser.time}{view.sort?.by === 'time' ? (view.sort.up ? ' ↑' : ' ↓') : ''}</button></span><span />
          </div>
          {visible.map((track, rowIndex) => {
            const key = trackKey(track.features);
            const relation = relationOf(track);
            const local = isLocal(track);
            const firstLocal = source.kind === 'search' && rowIndex === 0 && localHits.length > 0;
            return (
              <div key={track.id}>
                {firstLocal && <div className="dj-table__group">{t.onThisMac}</div>}
                {source.kind === 'search' && rowIndex === localHits.length && localHits.length > 0 && rowIndex < visible.length && <div className="dj-table__group">Cassett</div>}
                <div className="dj-table__row" role="row" data-selected={rowIndex === selected}
                  data-queue-row={source.kind === 'queue' ? rowIndex : undefined}
                  title={source.kind === 'queue' ? t.dragToReorder : undefined}
                  onDragStart={e => e.preventDefault()}
                  onContextMenu={e => { e.preventDefault(); setSelected(rowIndex); setFocus('tracks'); setMenu({ x: e.clientX, y: e.clientY, items: trackMenu(track) }); }}
                  onPointerDown={e => dragRow(e, track, target => {
                    if (target?.kind === 'deck') onLoad(target.deck, track);
                    else if (target?.kind === 'playlist') void addToPlaylist(target.id, [track]);
                    else if (target?.kind === 'queue-row') {
                      if (source.kind === 'queue') moveInQueue(rowIndex, target.index); else enqueueAt(track, target.index);
                    } else if (target?.kind === 'queue') enqueue(track);
                  })}>
                  <span className="dj-table__load">
                    <button type="button" data-loaded={track.id === onA || undefined} onClick={() => onLoad(0, track)} aria-label={`Load ${track.name} on deck A`}>A</button>
                    <button type="button" data-loaded={track.id === onB || undefined} onClick={() => onLoad(1, track)} aria-label={`Load ${track.name} on deck B`}>B</button>
                  </span>
                  {local ? <span /> : <Star track={track} label={stars} />}
                  <span dir="auto" className="dj-table__name">
                    {track.name}
                    {knownSongs.stems.has(track.id) && <b className="dj-row-tag" title={t.stems}>S</b>}
                  </span>
                  <span dir="auto" className="muted">{track.artist}</span>
                  <span>{track.features?.bpm ? track.features.bpm.toFixed(0) : '—'}</span>
                  <span style={key ? { color: `hsl(${key.hue} 80% 70%)` } : undefined}>
                    {relation === 'same' || relation === 'compatible' ? <b className={`dj-match dj-match--${relation}`} aria-hidden="true">✓</b> : null}
                    {key?.label ?? '—'}
                  </span>
                  <span className="muted">{track.durationMs ? clock(track.durationMs / 1000) : '—'}</span>
                  <span className="dj-row-actions">
                    {analysing.has(track.id)
                      ? <span className="dj-row-progress" title={t.analysing}><CircleProgress size={16} progress={(analysing.get(track.id) ?? 0) * 100} strokeWidth={2} /></span>
                      : !track.features?.bpm && !knownSongs.analysed.has(track.id)
                        ? <button type="button" className="dj-row-analyse" title={t.analyse} aria-label={`${t.analyse}: ${track.name}`} onClick={event => { event.stopPropagation(); void analyse([track]); }}>A</button>
                        : knownSongs.analysed.has(track.id) ? <span className="dj-row-tag dj-row-tag--muted" title={t.analysed}>A</span> : null}
                    {!local && <DownloadCell track={track} row={downloadOf(track.id)} t={t} />}
                    {source.kind === 'queue'
                      ? <button type="button" className="dj-row-queue" title={t.removeFromQueue} aria-label={`${t.removeFromQueue}: ${track.name}`} onClick={event => { event.stopPropagation(); dequeue(track.id); }}>×</button>
                      : queuedIds.has(track.id)
                        ? <button type="button" className="dj-row-queue" data-on title={t.removeFromQueue} aria-label={`${t.removeFromQueue}: ${track.name}`} onClick={event => { event.stopPropagation(); dequeue(track.id); }}>✓</button>
                        : <button type="button" className="dj-row-queue" title={`${t.addToQueue} · ${t.playNext}`} aria-label={`${t.addToQueue}: ${track.name}`} onClick={event => { event.stopPropagation(); enqueue(track, event.shiftKey); }}>+</button>}
                  </span>
                </div>
              </div>
            );
          })}
          {!visible.length && status === 'idle' && <p className="dj-browser__empty" dir="auto">{filtering && all.length ? t.nothingMatches : empty}</p>}
        </div>
      </div>
      <ContextMenu menu={menu} onClose={closeMenu} />
    </section>
  );
}
