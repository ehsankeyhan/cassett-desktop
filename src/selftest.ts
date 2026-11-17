import { invoke } from '@tauri-apps/api/core';

/** Debug builds only, with CASSETT_SELFTEST set: drives the real console and prints what happened. */
const wait = (ms: number) => new Promise(done => setTimeout(done, ms));

async function until<T>(what: string, check: () => T | null | undefined | false, ms = 60_000): Promise<T> {
  const end = performance.now() + ms;
  for (;;) {
    const value = check();
    if (value) return value;
    if (performance.now() > end) throw new Error(`timed out: ${what}`);
    await wait(100);
  }
}

function setValue(input: HTMLInputElement, value: string) {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value);
  input.dispatchEvent(new Event('input', { bubbles: true }));
  input.dispatchEvent(new Event('change', { bubbles: true }));
}

const paintedPixels = (canvas: HTMLCanvasElement) => {
  const { data } = canvas.getContext('2d')!.getImageData(0, 0, canvas.width, canvas.height);
  const seen = new Set<number>();
  for (let i = 0; i < data.length; i += 4 * 97) seen.add((data[i] << 16) | (data[i + 1] << 8) | data[i + 2]);
  return seen.size;
};

const log = (line: string) => void invoke('selftest_log', { line });

/** Every kind of call the web code makes, against the live API. */
async function downloads(r: Record<string, unknown>) {
  type Row = { id: string; status: string; progress: number; error: string | null };
  const { invoke: call } = await import('@tauri-apps/api/core');
  const list = () => call<Row[]>('downloads_list');
  const found = await fetch('/api/v3/search?q=music').then(x => x.json());
  const song = found.results.find((row: { kind?: string; playUrl?: string }) => row.playUrl);
  r.song = song?.id;
  const id = `selftest-${song.id}`;
  await call('downloads_add', { items: [{ id, title: 'selftest', artist: 'selftest', source: new URL(song.playUrl, 'https://cassett.app').pathname, track: { id } }] });
  await wait(4000);
  await call('downloads_pause', { ids: [id] });
  await wait(500);
  const paused = (await list()).find(x => x.id === id)!;
  r.paused = { status: paused.status, progress: paused.progress };
  await call('downloads_resume', { ids: [id] });
  const end = performance.now() + 240_000;
  let row = paused;
  while (performance.now() < end) {
    row = (await list()).find(x => x.id === id)!;
    if (row.status === 'completed' || row.status === 'failed') break;
    await wait(1000);
  }
  r.finished = { status: row.status, error: row.error };
  const source = new URL(song.playUrl, 'https://cassett.app').pathname;
  const ranged = await fetch(source, { headers: { range: 'bytes=0-1023' } });
  const saved = (await list()).find(x => x.id === id) as Row & { has_art?: boolean };
  r.hasArt = saved?.has_art;
  if (saved?.has_art) r.art = await fetch(`/api/local-art/${encodeURIComponent(id)}`).then(async x => `${x.status} ${x.headers.get('content-type')} ${(await x.arrayBuffer()).byteLength}`);
  const broken = new Image();
  broken.src = '/api/image?url=selftest-missing';
  document.body.append(broken);
  await wait(3000);
  r.brokenImageNow = broken.getAttribute('src');
  r.localRange = { status: ranged.status, range: ranged.headers.get('content-range'), bytes: (await ranged.arrayBuffer()).byteLength };
  const audio = new Audio();
  audio.src = source;
  r.audioSrc = audio.src.slice(0, 40);
  const ready = await new Promise<string>(done => {
    audio.oncanplay = () => done(`canplay ${Math.round(audio.duration)}s`);
    audio.onerror = () => done(`error ${audio.error?.message}`);
    setTimeout(() => done('timeout'), 15000);
  });
  r.audioElement = ready;
  await call('downloads_remove', { ids: [id] });
  r.afterRemove = (await list()).filter(x => x.id === id).length;
  return r;
}

/** What the page can reach, and an element playing a real song through the cache. */
async function capabilities(r: Record<string, unknown>) {
  // The player's own check: a deck holding a song must report that same song back.
  const probe = new Audio();
  probe.setAttribute('src', '/api/mp3/selftest');
  const viaProperty = new Audio();
  viaProperty.src = '/api/mp3/selftest';
  const image = new Image();
  image.src = '/api/image?url=selftest';
  r.sourceReadback = { attribute: probe.getAttribute('src'), property: viaProperty.src, propertyAttribute: viaProperty.getAttribute('src'), image: image.getAttribute('src') };
  probe.removeAttribute('src');
  r.caps = {
    secure: isSecureContext, mic: !!navigator.mediaDevices?.getUserMedia, audioContext: typeof AudioContext, media: 'mediaSession' in navigator,
    share: !!navigator.share, clipboard: !!navigator.clipboard, fullscreen: !!document.documentElement.requestFullscreen,
    standalone: matchMedia('(display-mode: standalone)').matches, worker: typeof Worker, idb: typeof indexedDB, midi: 'requestMIDIAccess' in navigator,
    notification: await invoke('plugin:notification|is_permission_granted').catch(e => String(e)),
  };
  const found = await fetch('/api/v3/search?q=music').then(x => x.json());
  const song = found.results.find((row: { playUrl?: string }) => row.playUrl);
  const audio = new Audio();
  audio.muted = true;
  const events: Record<string, number> = {};
  for (const name of ['waiting', 'stalled', 'error', 'seeked']) audio.addEventListener(name, () => { events[name] = (events[name] ?? 0) + 1; });
  const began = performance.now();
  audio.src = new URL(song.playUrl, 'https://cassett.app').pathname;
  await new Promise(done => { audio.oncanplay = done; setTimeout(done, 30000); });
  r.startMs = Math.round(performance.now() - began);
  await audio.play().catch(e => { r.playError = String(e); });
  await wait(25000);
  r.after25s = { time: audio.currentTime, duration: audio.duration, events: { ...events }, networkState: audio.networkState };
  audio.currentTime = audio.duration * .7;
  const seekBegan = performance.now();
  await new Promise(done => { audio.onseeked = done; setTimeout(done, 20000); });
  r.seekMs = Math.round(performance.now() - seekBegan);
  await wait(4000);
  r.afterSeek = { time: audio.currentTime, events: { ...events } };
  audio.pause();
  return r;
}

/** The whole app on the real session. The token is only ever used, never reported. */
async function signedIn(r: Record<string, unknown>) {
  r.hasToken = !!localStorage.getItem('cookie:token');
  if (!r.hasToken) return r;
  const authed = (path: string, init: RequestInit = {}) => {
    const headers = new Headers(init.headers);
    headers.set('authorization', localStorage.getItem('cookie:token')!);
    if (init.body) headers.set('content-type', 'application/json');
    return fetch(path, { ...init, headers });
  };
  const summary = async (response: Response) => `${response.status} ${(await response.text()).slice(0, 80)}`;
  const validated = await authed('/api/v3/user/validate').then(x => x.json());
  const userId = validated.user?.[0]?.id;
  r.signedInUser = !!userId;
  const visit = async (path: string, ms = 12000) => {
    history.pushState(null, '', path);
    window.dispatchEvent(new PopStateEvent('popstate'));
    await wait(ms);
    const main = document.querySelector('main') ?? document.body;
    return {
      path: location.pathname, chars: (main.textContent ?? '').trim().length, images: document.querySelectorAll('img').length,
      downloadAll: !!document.querySelector('.primary-actions [aria-label="Download all"]'), ticks: document.querySelectorAll('[aria-label="Downloaded"]').length,
      text: (main.textContent ?? '').trim().slice(0, 60),
    };
  };
  const found = await fetch('/api/v3/search?q=music').then(x => x.json());
  const rows = found.results as { id: string; kind?: string; type?: string; playUrl?: string }[];
  const kind = (name: RegExp) => rows.find(row => name.test(row.kind ?? row.type ?? ''));
  const song = rows.find(row => row.playUrl), album = kind(/album/i), artist = kind(/artist/i), playlist = kind(/playlist/i);
  r.ids = { song: song?.id, album: album?.id, artist: artist?.id, playlist: playlist?.id };
  r.pages = [];
  const bare = (id?: string) => (id ?? '').replace(/^spotify_[a-zA-Z]+_/, '');
  const pages = [...(album ? [`/album/${bare(album.id)}`] : []), ...(artist ? [`/artist/${bare(artist.id)}`] : [])];
  for (const path of pages) (r.pages as unknown[]).push(await visit(path));
  // The test playlist an earlier run left behind.
  const mine = await authed('/api/v3/user/library').then(x => x.json()).catch(() => ({}));
  const leftovers = JSON.stringify(mine).match(/spotify:playlistCassett:[^"]+/g)?.filter((id, i, all) => all.indexOf(id) === i) ?? [];
  const named = [] as string[];
  for (const id of leftovers) {
    const detail = JSON.stringify(mine).split(id)[1]?.slice(0, 400) ?? '';
    if (detail.includes('cassett-desktop-selftest')) named.push(id);
  }
  r.cleanup = await Promise.all(named.map(id => authed('/api/v3/playlist-cassett/delete', { method: 'POST', body: JSON.stringify({ id }) }).then(x => x.status)));
  return r;
}

/** The DJ page itself: it opens, plays a downloaded song through Rust, and the sampler fires. */
async function djPage(r: Record<string, unknown>) {
  if (location.pathname !== '/dj') { location.replace('/dj'); return new Promise<never>(() => undefined); }
  type Deck = { load(t: object): Promise<void>; play(): Promise<void>; pause(): void; position(): number; playSample(slot: number): void; state: { status: string }; preMeter: { peak: number } };
  const engine = await until('engine', () => (window as unknown as { __CASSETT_ENGINE__?: { decks: Deck[]; masterMeter: { peak: number } } }).__CASSETT_ENGINE__, 20000);
  r.consoleShown = !!document.querySelector('.dj-deck');
  r.decks = document.querySelectorAll('.dj-deck').length;
  const { invoke: call } = await import('@tauri-apps/api/core');
  const done = (await call<{ id: string; status: string }[]>('downloads_list')).find(x => x.status === 'completed');
  if (done) {
    await engine.decks[0].load({ id: done.id, name: 'selftest', artist: 'selftest', link: `/api/mp3/${done.id}` });
    await until('ready', () => engine.decks[0].state.status === 'ready', 60000);
    await engine.decks[0].play();
    await wait(2500);
    r.position = engine.decks[0].position();
    let pre = 0, master = 0;
    for (let i = 0; i < 40; i++) { await wait(25); pre = Math.max(pre, engine.decks[0].preMeter.peak); master = Math.max(master, engine.masterMeter.peak); }
    r.meters = { pre, master };
    engine.decks[0].pause();
  }
  if (done && (window as { __CASSETT_SELFTEST_STEMS__?: boolean }).__CASSETT_SELFTEST_STEMS__ !== false) {
    const { listen } = await import('@tauri-apps/api/event');
    const seen: string[] = [];
    const finished = new Promise<Record<string, unknown>>(resolve => {
      void listen<{ status: string; progress: number; seconds: number; song_seconds: number | null; message: string | null }>('stems', event => {
        const e = event.payload;
        if (!seen.includes(e.status)) { seen.push(e.status); log(`stems ${e.status} at ${e.seconds?.toFixed(1)}s`); }
        if (e.status === 'ready' || e.status === 'failed') resolve({ ...e, statuses: seen });
      });
    });
    await call('stems_separate', { deck: 0, model: 'htdemucs' });
    r.stems = await Promise.race([finished, wait(1_500_000).then(() => ({ status: 'timeout', statuses: seen }))]);
    await engine.decks[0].play();
    await call('audio_send', { message: { type: 'stemGains', deck: 0, gains: [0, 1, 1, 1] } });
    await wait(1500);
    let pre = 0;
    for (let i = 0; i < 40; i++) { await wait(25); pre = Math.max(pre, engine.decks[0].preMeter.peak); }
    r.withoutVocals = pre;
    engine.decks[0].pause();
  }
  engine.decks[0].playSample(0);
  await wait(400);
  r.stemsPanel = !!document.querySelector('[aria-label="Vocal level"]');
  document.cookie = 'cassett-locale=en; path=/; max-age=31536000';
  r.cookieJar = document.cookie.includes('cassett-locale=en');
  document.cookie = 'cassett-locale=fa; path=/; max-age=31536000';
  return r;
}

/** The DJ library: a folder read, its songs listed and analysed, and a local song on a deck. */
async function libraryTest(r: Record<string, unknown>) {
  if (location.pathname !== '/dj') { location.replace('/dj'); return new Promise<never>(() => undefined); }
  const { invoke: call } = await import('@tauri-apps/api/core');
  const { listen } = await import('@tauri-apps/api/event');
  type Deck = { load(t: object): Promise<void>; state: { status: string; bpm: number | null; vocals: unknown[] | null; duration: number } };
  const engine = await until('engine', () => (window as unknown as { __CASSETT_ENGINE__?: { decks: Deck[] } }).__CASSETT_ENGINE__, 20000);
  const folder = String((window as { __CASSETT_SELFTEST_FOLDER__?: string }).__CASSETT_SELFTEST_FOLDER__);
  const scanned = new Promise<void>(done => { void listen<{ finished: boolean }>('library-scan', e => { if (e.payload.finished) done(); }); });
  const id = await call<number>('library_add_folder', { path: folder });
  await Promise.race([scanned, wait(30000)]);
  const tracks = await call<{ id: string; title: string; artist: string; duration_ms: number }[]>('library_tracks', { folderId: id });
  r.folderTracks = tracks.map(t => `${t.title} | ${t.artist} | ${Math.round((t.duration_ms ?? 0) / 1000)}s`);
  await wait(1500);
  const tree = [...document.querySelectorAll('.dj-browser__tree button, .dj-browser__tree h3')].map(e => e.textContent?.trim()).filter(Boolean);
  r.sources = tree;
  const folderButton = [...document.querySelectorAll<HTMLButtonElement>('.dj-browser__tree button')].find(b => b.textContent?.includes('music-test'));
  folderButton?.click();
  await wait(1500);
  r.rowsShown = document.querySelectorAll('.dj-table--desktop .dj-table__row').length;
  r.rowButtons = { analyse: document.querySelectorAll('.dj-row-analyse').length, star: document.querySelectorAll('.dj-row-star').length };
  const finished = new Promise<Record<string, string>>(done => {
    const seen: Record<string, string> = {};
    void listen<{ id: string; status: string; message: string | null }>('analysis', e => {
      if (e.payload.status === 'done' || e.payload.status === 'failed') { seen[e.payload.id] = e.payload.status + (e.payload.message ? `: ${e.payload.message}` : ''); }
      if (Object.keys(seen).length === tracks.length) done(seen);
    });
  });
  const began = performance.now();
  document.querySelectorAll<HTMLButtonElement>('.dj-browser__bar .dj-btn').forEach(b => { if (/Analyse all|آنالیز همه/.test(b.textContent ?? '')) b.click(); });
  r.analysis = await Promise.race([finished, wait(300000).then(() => 'timeout')]);
  r.analysisSeconds = Math.round((performance.now() - began) / 1000);
  const first = tracks[0];
  const saved = await fetch(`/api/playback/analysis?id=${encodeURIComponent(first.id)}`).then(x => x.json()).catch(e => ({ error: String(e) }));
  const data = saved.tracks?.[first.id];
  r.saved = data ? { bpm: data.features.bpm, energy: data.features.energy, lufs: data.features.integratedLufs, beats: data.beatsMs.length, downbeats: data.downbeatsMs.length, vocals: data.vocalRegions.length, start: data.audioStartMs } : saved;
  await wait(1000);
  r.bpmInRow = document.querySelector('.dj-table--desktop .dj-table__row span:nth-child(5)')?.textContent;
  r.analysedTags = document.querySelectorAll('.dj-row-tag--muted').length;
  await engine.decks[0].load({ id: first.id, name: first.title, artist: first.artist, link: `local-track:${first.id}`, image: `/api/local-art/${encodeURIComponent(first.id)}` });
  await until('deck ready', () => engine.decks[0].state.status === 'ready' || engine.decks[0].state.status === 'error', 60000).catch(() => undefined);
  r.deck = { status: engine.decks[0].state.status, bpm: engine.decks[0].state.bpm, vocals: engine.decks[0].state.vocals?.length ?? null, seconds: Math.round(engine.decks[0].state.duration) };
  r.saveOfflineShownForLocal = !!document.querySelector('.dj-deck') && [...document.querySelectorAll('button')].some(b => /Save offline/.test(b.textContent ?? ''));
  await call('library_remove_folder', { folderId: id });
  return r;
}

async function requests(r: Record<string, unknown>) {
  const xhr = (method: string, url: string, body?: string) => new Promise<string>(done => {
    const request = new XMLHttpRequest();
    request.open(method, url);
    if (body) request.setRequestHeader('content-type', 'application/json');
    request.onloadend = () => done(`${request.status} ${request.responseText.slice(0, 90)}`);
    request.send(body);
  });
  const viaFetch = (method: string, url: string, body?: string) => fetch(url, { method, body, headers: body ? { 'content-type': 'application/json' } : {} })
    .then(async response => `${response.status} ${(await response.text()).slice(0, 90)}`, error => `failed ${error}`);
  const missing = JSON.stringify({});
  const filled = JSON.stringify({ code: 'SELFTEST-NO-SUCH-CODE', userId: 'selftest' });
  r.calls = {
    xhrGet: await xhr('GET', '/api/v3/search?q=music'),
    xhrPostEmpty: await xhr('POST', '/api/gift-code/validate', missing),
    xhrPostBody: await xhr('POST', '/api/gift-code/validate', filled),
    fetchPostEmpty: await viaFetch('POST', '/api/gift-code/validate', missing),
    fetchPostBody: await viaFetch('POST', '/api/gift-code/validate', filled),
    fetchPut: await viaFetch('PUT', '/api/user/profile/update', JSON.stringify({ name: 'x' })),
    fetchDelete: await viaFetch('DELETE', '/api/user/favorite', '{}'),
    likeRoute: await viaFetch('GET', '/api/user/save/track?userId=selftest&trackId=selftest'),
    createPlaylist: await xhr('POST', '/api/user/createPlaylistV2', JSON.stringify({ name: 'selftest' })),
  };
  return r;
}

async function shell(r: Record<string, unknown>) {
  const go = async (path: string) => {
    history.pushState(null, '', path);
    window.dispatchEvent(new PopStateEvent('popstate'));
    await wait(20000);
    const main = document.querySelector('main') ?? document.body;
    return { actions: document.querySelectorAll('.primary-actions > *').length, downloadAll: !!document.querySelector('[aria-label="Download all"]'), inHeader: !!document.querySelector('.primary-actions [aria-label="Download all"]'), rows: document.querySelectorAll('[role="row"]').length, path: location.pathname, chars: (main.textContent ?? '').trim().length, images: document.querySelectorAll('img').length, text: (document.querySelector('main') ?? document.body).textContent?.trim().slice(0, 120) };
  };
  await until('shell', () => document.querySelector('.player-bar'), 20_000);
  r.player = !!document.querySelector('.player-bar');
  r.rail = [...document.querySelectorAll('a[href]')].map(a => a.getAttribute('href')).filter(h => h?.startsWith('/')).slice(0, 25);
  r.bodyFont = getComputedStyle(document.body).fontFamily.slice(0, 40);
  r.background = getComputedStyle(document.body).backgroundColor;
  r.pages = [];
  // The search box: what a click at its top, middle and bottom lands on (anything on top of it).
  history.pushState(null, '', '/search');
  window.dispatchEvent(new PopStateEvent('popstate'));
  const box = await until('search input', () => document.querySelector<HTMLInputElement>('input[type="search"], main input, input'), 20_000).catch(() => null);
  if (box) {
    await wait(3000);
    const b = box.getBoundingClientRect();
    r.chromeHeight = getComputedStyle(document.querySelector('.window-chrome')!).height;
    r.searchBox = { rect: [b.left, b.top, b.width, b.height].map(Math.round), hits: [b.top + 2, b.top + b.height / 2, b.bottom - 2].map(y => {
      const el = document.elementsFromPoint(b.left + b.width / 2, y).find(e => !e.closest('.notification-layer'));
      return el === box || box.contains(el) || el?.contains(box) && el.tagName === 'LABEL' ? 'input' : `${el?.tagName}.${String(el?.className).slice(0, 60)}`;
    }) };
  }
  const found = await fetch('/api/v3/search?q=music').then(x => x.json());
  const album = found.results.find((row: { kind?: string; type?: string }) => /album/i.test(row.kind ?? row.type ?? ''));
  r.album = album?.id;
  for (const path of [`/album/${encodeURIComponent(album.id)}`, `/album/${encodeURIComponent(album.id)}`])
    (r.pages as unknown[]).push(await go(path));
  return r;
}

async function run() {
  for (const level of ['error', 'warn'] as const) {
    const original = console[level];
    console[level] = (...args) => { log(`${level}: ${args.map(String).join(' ')}`); original(...args); };
  }
  window.addEventListener('error', e => log(`uncaught: ${e.message}`));
  window.addEventListener('unhandledrejection', e => log(`rejection: ${e.reason}`));
  log('start');
  const r: Record<string, unknown> = { origin: location.origin, ua: navigator.userAgent };
  if ((window as { __CASSETT_SELFTEST_TRACK__?: string }).__CASSETT_SELFTEST_TRACK__ === 'shell') return shell(r);
  if ((window as { __CASSETT_SELFTEST_TRACK__?: string }).__CASSETT_SELFTEST_TRACK__ === 'calls') return requests(r);
  if ((window as { __CASSETT_SELFTEST_TRACK__?: string }).__CASSETT_SELFTEST_TRACK__ === 'library') return libraryTest(r);
  if ((window as { __CASSETT_SELFTEST_TRACK__?: string }).__CASSETT_SELFTEST_TRACK__ === 'dj') return djPage(r);
  if ((window as { __CASSETT_SELFTEST_TRACK__?: string }).__CASSETT_SELFTEST_TRACK__ === 'signedin') return signedIn(r);
  if ((window as { __CASSETT_SELFTEST_TRACK__?: string }).__CASSETT_SELFTEST_TRACK__ === 'caps') return capabilities(r);
  if ((window as { __CASSETT_SELFTEST_TRACK__?: string }).__CASSETT_SELFTEST_TRACK__ === 'downloads') return downloads(r);
  const midi = await navigator.requestMIDIAccess();
  r.midiInputs = [...midi.inputs.values()].map(p => p.name);
  r.midiOutputs = [...midi.outputs.values()].map(p => p.name);
  const virtual = [...midi.inputs.values()].find(p => p.name?.includes('Cassett Test'));
  if (virtual) {
    const got: number[][] = [];
    virtual.onmidimessage = e => { if (e.data) got.push([...e.data]); };
    await wait(1500);
    virtual.onmidimessage = null;
    r.midiReceived = got.length;
    r.midiFirst = got[0];
    return r;
  }
  r.outputs = await invoke<{ name: string }[]>('audio_list_outputs').then(l => l.map(d => d.name));

  log(`outputs ok; root children ${document.getElementById('root')?.childElementCount}`);
  const search = await until('search box', () => document.querySelector<HTMLInputElement>('input[type=search]'));
  search.focus();
  setValue(search, 'music');
  const loaders = await until('search rows', () => {
    const a = document.querySelector<HTMLButtonElement>('button[aria-label$="on deck A"]');
    const all = document.querySelectorAll<HTMLButtonElement>('button[aria-label$="on deck B"]');
    return a && all.length > 1 ? { a, b: all[1] } : null;
  });
  log('rows');
  r.searchRows = document.querySelectorAll('.dj-table__row').length;
  const files = String((window as { __CASSETT_SELFTEST_TRACK__?: string }).__CASSETT_SELFTEST_TRACK__).split('|');
  type Loader = { load(track: { id: string; name: string; artist: string; link: string }): Promise<void>; state: { status: string; progress: number } };
  const engine = (window as unknown as { __CASSETT_ENGINE__: { decks: Loader[] } }).__CASSETT_ENGINE__;
  if (files.length === 2) {
    files.forEach((file, deck) => void engine.decks[deck].load({ id: `local${deck}`, name: file, artist: 'test', link: `file://${file}` }));
  } else {
    loaders.a.click();
    loaders.b.click();
    const ticker = setInterval(() => log(`progress ${engine.decks.map(d => `${d.state.status} ${d.state.progress.toFixed(2)}`).join(' / ')}`), 20_000);
    setTimeout(() => clearInterval(ticker), 400_000);
  }
  const plays = () => [...document.querySelectorAll<HTMLButtonElement>('.dj-btn--play')];
  const started = performance.now();
  await until('both decks ready', () => plays().length === 2 && plays().every(p => !p.disabled), 400_000);
  r.bothDecksLoadedMs = Math.round(performance.now() - started);

  log('loaded');
  const canvases = [...document.querySelectorAll<HTMLCanvasElement>('canvas')];
  r.waveforms = canvases.map(c => ({ w: c.width, h: c.height, colours: paintedPixels(c) }));

  const ranges = [...document.querySelectorAll<HTMLInputElement>('input[type=range]')];
  r.sliders = ranges.length;
  const volume = ranges.filter(x => x.getAttribute('aria-label') === 'Volume');
  volume.forEach(x => setValue(x, '0.15'));
  const fader = document.querySelector<HTMLInputElement>('input[aria-label="Crossfader"]')!;
  setValue(fader, '-0.5');
  await wait(100);
  r.crossfaderAfterMove = fader.value;

  type Status = { positions: number[]; playing: boolean[]; stream_errors: number; headset_underruns: number; master_reported_ms: number; headset_reported_ms: number; master_rate: number; headset_rate: number };
  const status = () => invoke<Status>('audio_status');
  plays()[0].click();
  await wait(1000);
  const before = await status();
  await wait(3000);
  const after = await status();
  r.rustPositionMoved = after.positions[0] - before.positions[0];
  r.status = after;
  r.waveformsWhilePlaying = canvases.map(c => paintedPixels(c));
  // Into the body of the song, then through every effect and a change of output device, from the real API.
  type Live = { seek(s: number): void; position(): number; setEffect(n: string | null): void; setEffectPad(x: number, y: number): void; meter: { peak: number } };
  const console_ = (window as unknown as { __CASSETT_ENGINE__: { decks: Live[]; masterMeter: { peak: number }; state: { settings: object }; applySettings(s: object): void } }).__CASSETT_ENGINE__;
  const live = console_.decks[0];
  live.seek(120);
  let loudest = 0;
  for (let i = 0; i < 40; i++) { await wait(25); loudest = Math.max(loudest, console_.masterMeter.peak); }
  r.masterPeakMidSong = loudest;
  const fxPeaks: Record<string, number> = {};
  for (const name of ['echo', 'pingpong', 'reverb', 'flanger', 'phaser', 'vibrato', 'crush', 'slicer', 'blast', 'kick', 'clap', 'blower', 'sweep', 'roll', 'brake', 'reverse', 'masher', 'looper', 'pitcher', 'speed']) {
    live.setEffect(name);
    live.setEffectPad(.6, .7);
    let peak = 0;
    for (let i = 0; i < 12; i++) { await wait(25); peak = Math.max(peak, console_.masterMeter.peak); }
    fxPeaks[name] = Math.round(peak * 1000) / 1000;
    live.setEffect(null);
    await wait(60);
  }
  r.fxPeaks = fxPeaks;
  r.positionAfterFx = live.position();
  const devices = await invoke<{ id: string; name: string }[]>('audio_list_outputs');
  const monitor = devices.find(d => d.name.includes('HyperDisplay'));
  if (monitor) {
    console_.applySettings({ ...console_.state.settings, headsetDevice: monitor.id });
    await wait(1000);
    const moved = await status();
    r.headsetAfterSwitch = { rate: moved.headset_rate, callbacks: moved.master_callbacks, frames: moved.headset_callback_frames, stillPlaying: moved.playing[0], errors: moved.stream_errors, underruns: moved.headset_underruns };
    console_.applySettings({ ...console_.state.settings, headsetDevice: '' });
    await wait(300);
  }
  plays()[0].click();
  const paused = await status();
  await wait(2000);
  r.coastedAfterPause = (await status()).positions[0] - paused.positions[0];
  r.deckAPausedOn = plays()[0].dataset.on;
  plays()[1].click();
  await wait(1500);
  r.deckBPosition = (await status()).positions[1];
  plays()[1].click();
  return r;
}

export function runSelftest() {
  void run()
    .catch(error => ({ error: String(error) }))
    .then(report => {
      // A pretend session must not cost the real one.
      const saved = (window as { __CASSETT_REAL_TOKEN__?: string | null }).__CASSETT_REAL_TOKEN__;
      if (saved) localStorage.setItem('cookie:token', saved);
      return report;
    })
    .then(report => invoke('selftest_report', { report: JSON.stringify(report, null, 1) }));
}
