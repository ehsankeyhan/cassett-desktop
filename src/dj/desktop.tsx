import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { useEffect, useMemo, useSyncExternalStore } from 'react';
import type { MenuItem } from '@/components/dj/ContextMenu';
import type { LocalLibrary, LocalList } from '../../../cassett-iran/components/dj/desktop';
import { askName } from '@/components/dj/Pads';
import CircleProgress from '@/components/ui/CircleProgress';
import type { DjTrack } from '@/lib/dj/engine';
import type { DjResults } from '@/lib/dj/tracks';
import { useFreeAccess } from '@/lib/free-access/FreeAccessProvider';
import { useLocale } from '@/lib/i18n';
import DownloadedIcon from '@/public/icons/circle-dawnloaded.svg';
import { addTracks, pauseDownloads, removeDownloads, resumeDownloads, useDownloads } from '../downloads/store';
import { analyse, pauseAnalysis, useAnalysisPaused, useAnalysisRuns, withAnalysis } from './analysis';
import { addFolder, folderTracks, folders as listFolders, isLocal, pickFolder, removeFolder, rescanFolder, searchLocal, useKnown, useScans, type Folder } from './library';
import { addToPlaylist, createPlaylist, deletePlaylist, playlistTracks, removeFromPlaylist, renamePlaylist, usePlaylists } from './playlists';
import './desktop.css';

/**
 * The desktop's half of `components/dj/desktop.tsx` in the web app: what this computer adds to
 * the console's library. The library itself, its look and its menus are the web's own.
 */
export { isLocal };
export { default as StemsBar, STEMS_HEIGHT } from './Stems';

const mac = document.documentElement.dataset.chrome !== 'windows';
const WORDS = {
  en: {
    heading: mac ? 'On this Mac' : 'On this PC', downloaded: 'Downloads', addFolder: 'Add Folder…', newPlaylist: 'New Playlist on This Computer…', playlistName: 'Playlist name',
    rescan: 'Read Again', remove: 'Remove from the List', rename: 'Rename…', deletePlaylist: 'Delete Playlist', addTo: 'Add to Playlist on This Computer', removeFrom: 'Remove from This Playlist',
    download: 'Download', downloadAll: 'Download All', pauseDownload: 'Pause Download', resumeDownload: 'Resume Download', removeDownload: 'Remove Download',
    analyse: 'Analyze', analyseAgain: 'Analyze Again', analyseAll: 'Analyze All', pauseAnalysis: 'Pause Analysis', resumeAnalysis: 'Resume Analysis', clearStems: 'Delete Stems',
    stems: 'Only songs with stems', isDownloaded: 'Downloaded', inFolder: 'On this computer', hasStems: 'Stems ready',
    downloading: (n: number) => `Downloading ${n}`, analysing: (n: number) => `Analyzing ${n}`, reading: (done: number, total: number) => `Reading ${done} of ${total}`,
    noDownloads: 'Songs you download are here, also without internet.', emptyFolder: 'There is no music in this folder yet.', missing: 'This folder is not there any more.', emptyPlaylist: 'Drag a song onto this playlist to add it.',
  },
  fa: {
    heading: mac ? 'روی این مک' : 'روی این کامپیوتر', downloaded: 'دانلودها', addFolder: 'افزودن پوشه…', newPlaylist: 'پلی‌لیست جدید روی این کامپیوتر…', playlistName: 'اسم پلی‌لیست',
    rescan: 'خواندن دوباره', remove: 'حذف از لیست', rename: 'تغییر نام…', deletePlaylist: 'حذف پلی‌لیست', addTo: 'افزودن به پلی‌لیست این کامپیوتر', removeFrom: 'حذف از این پلی‌لیست',
    download: 'دانلود', downloadAll: 'دانلود همه', pauseDownload: 'توقف دانلود', resumeDownload: 'ادامه دانلود', removeDownload: 'حذف دانلود',
    analyse: 'آنالیز', analyseAgain: 'آنالیز دوباره', analyseAll: 'آنالیز همه', pauseAnalysis: 'توقف آنالیز', resumeAnalysis: 'ادامه آنالیز', clearStems: 'حذف استم‌ها',
    stems: 'فقط آهنگ‌های دارای استم', isDownloaded: 'دانلود شده', inFolder: 'روی این کامپیوتر', hasStems: 'استم آماده است',
    downloading: (n: number) => `در حال دانلود ${n} آهنگ`, analysing: (n: number) => `در حال آنالیز ${n} آهنگ`, reading: (done: number, total: number) => `خواندن ${done} از ${total}`,
    noDownloads: 'آهنگ‌هایی که دانلود می‌کنی اینجا هستند، حتی بدون اینترنت.', emptyFolder: 'هنوز آهنگی در این پوشه نیست.', missing: 'این پوشه دیگر وجود ندارد.', emptyPlaylist: 'برای اضافه کردن آهنگ، آن را روی این پلی‌لیست بکش.',
  },
};
const useWords = () => WORDS[useLocale() === 'fa' ? 'fa' : 'en'];

const Line = ({ d }: { d: string }) => <svg viewBox="0 0 16 16" className="dj-line" aria-hidden><path d={d} /></svg>;
const FOLDER = <Line d="M1.750 4.250a1 1 0 0 1 1-1h3.400l1.500 1.600h5.600a1 1 0 0 1 1 1v6.900a1 1 0 0 1-1 1H2.750a1 1 0 0 1-1-1z" />;
const LIST = <Line d="M2 4h12M2 8h8M2 12h6M12.500 13.700V8.500l2.200.9" />;
const DOWNLOADS = 'downloads', folderOf = (list: string) => /^folder:/.test(list) ? Number(list.slice(7)) : null, playlistOf = (list: string) => /^list:/.test(list) ? Number(list.slice(5)) : null;

/* The folders, kept by all the lists on screen at once. */
let known: Folder[] = [];
const watchers = new Set<() => void>();
const refresh = () => listFolders().then(next => { known = next; watchers.forEach(fn => fn()); return next; });
void refresh();
void listen<{ finished: boolean }>('library-scan', event => { if (event.payload.finished) void refresh(); });
const useFolders = () => useSyncExternalStore(fn => { watchers.add(fn); return () => { watchers.delete(fn); }; }, () => known);

const OPEN = 'cassett-folder';
/** Adds a folder and shows it. */
export async function openFolder(path: string) {
  const id = await addFolder(path);
  await refresh();
  // Once the library has drawn it.
  setTimeout(() => window.dispatchEvent(new CustomEvent(OPEN, { detail: `folder:${id}` })), 60);
}

function Mark({ track }: { track: DjTrack }) {
  const t = useWords(), row = useDownloads().find(d => d.id === track.id), run = useAnalysisRuns().get(track.id), stems = useKnown().stems.has(track.id);
  const busy = row?.status === 'pending' || row?.status === 'downloading' ? row.progress : run;
  return <>{stems && <b title={t.hasStems}>S</b>}
    {busy != null ? <CircleProgress size={14} progress={busy * 100} strokeWidth={2} />
      : row?.status === 'completed' ? <DownloadedIcon aria-label={t.isDownloaded} />
      : isLocal(track) ? <span title={t.inFolder}>{FOLDER}</span> : null}</>;
}

export function useLocalLibrary(open: (list: string) => void): LocalLibrary {
  const t = useWords(), access = useFreeAccess();
  const downloads = useDownloads(), folders = useFolders(), playlists = usePlaylists(), knownSongs = useKnown(), scans = useScans();
  const runs = useAnalysisRuns(), paused = useAnalysisPaused();
  useEffect(() => {
    const show = (event: Event) => open((event as CustomEvent<string>).detail);
    window.addEventListener(OPEN, show);
    return () => window.removeEventListener(OPEN, show);
  }, [open]);

  const done = useMemo(() => downloads.filter(d => d.status === 'completed'), [downloads]);
  const doneKey = done.map(d => d.id).join();
  const lists = useMemo<LocalList[]>(() => [
    { id: DOWNLOADS, name: t.downloaded, icon: <DownloadedIcon aria-hidden />, count: done.length },
    ...folders.map(f => ({ id: `folder:${f.id}`, name: f.name, icon: FOLDER, count: f.tracks, missing: f.missing })),
    ...playlists.map(p => ({ id: `list:${p.id}`, name: p.name, icon: LIST, count: p.tracks, onDrop: (track: DjTrack) => void addToPlaylist(p.id, [track]) })),
  // eslint-disable-next-line react-hooks/exhaustive-deps -- the songs of the downloads, not their progress
  ], [t, doneKey, folders, playlists]);

  const newPlaylist = (tracks: DjTrack[] = []) => askName(t.playlistName, '', name => {
    if (name.trim()) void createPlaylist(name.trim()).then(id => tracks.length ? addToPlaylist(id, tracks) : undefined);
  });
  const download = (tracks: DjTrack[]) => {
    if (access.ensure('offlineDownloads')) void addTracks(tracks.map(x => ({ id: x.id, trackName: x.name, artists: [{ name: x.artist }], images: x.image, downloadLink: x.link })));
  };
  const stateOf = (id: string) => downloads.find(d => d.id === id)?.status;
  const loading = (tracks: DjTrack[], ...states: string[]) => tracks.filter(x => states.includes(stateOf(x.id) ?? '')).map(x => x.id);
  const analysed = (track: DjTrack) => !!track.features?.bpm || knownSongs.analysed.has(track.id);

  const songs = async (list: string): Promise<DjTrack[]> => {
    const folder = folderOf(list), playlist = playlistOf(list);
    if (folder != null) return folderTracks(folder);
    if (playlist != null) return playlistTracks(playlist);
    return done.map(d => {
      const raw = d.track as Record<string, unknown>;
      return { id: d.id, name: d.title, artist: d.artist, link: d.source, image: d.has_art ? `/api/local-art/${encodeURIComponent(d.id)}` : (raw.images as string | undefined), durationMs: (raw.durationMs as number | undefined) ?? undefined, features: (raw.audioFeatures as DjTrack['features']) ?? null };
    });
  };
  const downloading = downloads.filter(d => d.status === 'pending' || d.status === 'downloading').length, scan = [...scans.values()][0];

  return {
    heading: t.heading, lists, songs, Mark, stemsLabel: t.stems,
    hasStems: id => knownSongs.stems.has(id),
    add: [
      { label: t.addFolder, onSelect: () => void pickFolder().then(path => { if (path) return openFolder(path); }) },
      { label: t.newPlaylist, onSelect: () => newPlaylist() },
    ],
    edition: list => list === DOWNLOADS ? doneKey : folderOf(list) != null ? folders : playlistOf(list) != null ? playlists : knownSongs.analysed.size,
    async found(answer, term) {
      const mine = term ? await searchLocal(term) : [];
      // Without internet, what is on this computer is still found.
      const cassett: DjResults = await answer.catch(error => { if (mine.length) return { tracks: [], places: [] }; throw error; });
      const here = new Set(mine.map(x => x.id));
      return { ...cassett, tracks: await withAnalysis([...mine, ...cassett.tracks.filter(x => !here.has(x.id))]) };
    },
    songItems(track, list): MenuItem[] {
      const state = stateOf(track.id), here = list ? playlistOf(list) : null;
      return [
        { label: t.addTo, items: [
          { label: t.newPlaylist, onSelect: () => newPlaylist([track]) },
          ...(playlists.length ? ['-' as const] : []),
          ...playlists.filter(p => p.id !== here).map(p => ({ label: p.name, onSelect: () => void addToPlaylist(p.id, [track]) })),
        ] },
        ...(here != null ? [{ label: t.removeFrom, onSelect: () => void removeFromPlaylist(here, [track.id]) }] : []),
        { label: analysed(track) ? t.analyseAgain : t.analyse, disabled: runs.has(track.id), onSelect: () => void analyse([track]) },
        ...(isLocal(track) ? [] : state === 'pending' || state === 'downloading' ? [{ label: t.pauseDownload, onSelect: () => void pauseDownloads([track.id]) }]
          : state === 'paused' ? [{ label: t.resumeDownload, onSelect: () => void resumeDownloads([track.id]) }]
          : state === 'completed' ? [{ label: t.removeDownload, onSelect: () => void removeDownloads([track.id]) }]
          : [{ label: t.download, onSelect: () => download([track]) }]),
        ...(knownSongs.stems.has(track.id) ? [{ label: t.clearStems, onSelect: () => void invoke('stems_clear', { track: track.id }) }] : []),
      ];
    },
    listItems(tracks, list): MenuItem[] {
      const catalog = tracks.filter(x => !isLocal(x)), missing = catalog.filter(x => !stateOf(x.id)), active = loading(catalog, 'pending', 'downloading'), held = loading(catalog, 'paused'), unknown = tracks.filter(x => !analysed(x) && !runs.has(x.id));
      const folder = list ? folderOf(list) : null, playlist = list ? playlists.find(p => p.id === playlistOf(list)) : undefined;
      const count = (n: number) => n ? ` (${n})` : '';
      return [
        ...(catalog.length && list !== DOWNLOADS ? [{ label: t.downloadAll + count(missing.length), disabled: !missing.length, onSelect: () => download(missing) }] : []),
        ...(active.length ? [{ label: t.pauseDownload + count(active.length), onSelect: () => void pauseDownloads(active) }] : []),
        ...(held.length ? [{ label: t.resumeDownload + count(held.length), onSelect: () => void resumeDownloads(held) }] : []),
        { label: t.analyseAll + count(unknown.length), disabled: !unknown.length, onSelect: () => void analyse(unknown) },
        ...(runs.size ? [{ label: paused ? t.resumeAnalysis : t.pauseAnalysis, onSelect: () => void pauseAnalysis(!paused) }] : []),
        ...(folder != null ? ['-' as const, { label: t.rescan, disabled: scans.has(folder), onSelect: () => void rescanFolder(folder) }, { label: t.remove, onSelect: () => void removeFolder(folder).then(refresh) }] : []),
        ...(playlist ? ['-' as const, { label: t.rename, onSelect: () => askName(t.playlistName, playlist.name, name => { if (name.trim()) void renamePlaylist(playlist.id, name.trim()); }) }, { label: t.deletePlaylist, onSelect: () => void deletePlaylist(playlist.id) }] : []),
      ];
    },
    status: scan ? t.reading(scan.done, scan.total) : runs.size && !paused ? t.analysing(runs.size) : downloading ? t.downloading(downloading) : null,
    empty: list => list === DOWNLOADS ? t.noDownloads : playlistOf(list) != null ? t.emptyPlaylist : folders.find(f => f.id === folderOf(list))?.missing ? t.missing : t.emptyFolder,
  };
}
