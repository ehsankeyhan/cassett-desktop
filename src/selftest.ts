import { invoke } from '@tauri-apps/api/core';
import type { DjDeck, DjEngine, DjTrack } from '@/lib/dj/engine';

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

const level = (meter: AnalyserNode) => (meter as unknown as { peak: number }).peak;

/** The DJ page: the console on Rust's audio, with two songs (`CASSETT_SELFTEST_FOLDER` holds a.wav and b.wav), almost silent. */
async function djPage(r: Record<string, unknown>) {
  if (location.pathname !== '/dj') { location.replace('/dj'); return new Promise<never>(() => undefined); }
  const engine = await until('engine', () => (window as unknown as { __CASSETT_ENGINE__?: DjEngine }).__CASSETT_ENGINE__, 30000);
  const { MENU_FX, DECK_FX, TRANSITIONS } = await import('@/lib/dj/effects');
  const { MixRecorder } = await import('@/lib/dj/recorder');
  const folder = String((window as { __CASSETT_SELFTEST_FOLDER__?: string }).__CASSETT_SELFTEST_FOLDER__);
  const [a, b] = engine.decks, round = (n: number) => Math.round(n * 1000) / 1000;
  const { context } = engine;
  const status = () => invoke<Record<string, number>>('audio_status');
  const peak = async (of: () => number, ms = 500) => { let most = 0; for (const end = performance.now() + ms; performance.now() < end; await wait(20)) most = Math.max(most, of()); return round(most); };
  const pre = (deck: DjDeck, ms?: number) => peak(() => level(deck.preMeter), ms);
  engine.setVolume(.02);
  await until('console', () => document.querySelector('.dj-deck, .dj-starter, .dj-desk'), 20000);
  r.view = { width: innerWidth, height: innerHeight, decks: document.querySelectorAll('.dj-deck').length, gate: !!document.querySelector('.dj-gate'), demo: !!document.querySelector('.dj-demo-banner'), top: document.querySelector('.dj__top')?.textContent?.slice(0, 80) };
  const load = async (deck: DjDeck, name: string) => {
    const began = performance.now();
    await deck.load({ id: `selftest-${name}`, name, artist: 'selftest', link: `file://${folder}/${name}.wav` } as DjTrack);
    await until(`deck ${name}`, () => { if (deck.state.status === 'error') throw new Error(`deck ${name} failed`); return deck.state.status === 'ready'; }, 60000);
    return { ms: Math.round(performance.now() - began), seconds: round(deck.state.duration), bpm: deck.state.bpm && round(deck.state.bpm), estimated: deck.state.estimated, beats: deck.state.beatsMs.length, sections: deck.state.sections.length };
  };
  [r.a, r.b] = await Promise.all([load(a, 'a'), load(b, 'b')]);
  log(`loaded ${JSON.stringify([r.a, r.b])}`);
  // The clock and the song's place, against real time.
  const pressed = performance.now();
  await a.play();
  await until('a sounds', () => level(a.preMeter) > .01, 5000);
  r.startMs = Math.round(performance.now() - pressed);
  const from = { wall: performance.now(), clock: context.currentTime, at: a.position() };
  let back = 0, last = 0;
  for (let i = 0; i < 100; i++) { await wait(20); const now = a.position(); if (now < last - .001) back++; last = now; }
  const seconds = (performance.now() - from.wall) / 1000;
  r.clock = { drift: round(context.currentTime - from.clock - seconds), position: round(a.position() - from.at - seconds * a.rate()), backwards: back };
  r.meters = { pre: await pre(a), master: await peak(() => level(engine.masterMeter)) };
  // Sync, and how far apart the beats are.
  engine.sync(b);
  await b.play();
  await wait(2500);
  const phase = (deck: DjDeck) => { const at = deck.position() * 1000, beats = deck.state.beatsMs, i = beats.findIndex(ms => ms > at); return i > 0 ? (at - beats[i - 1]) / (beats[i] - beats[i - 1]) : 0; };
  const apart = Math.abs(phase(a) - phase(b));
  r.sync = { synced: b.state.synced, rates: [round(a.rate()), round(b.rate())], beatsApart: round(Math.min(apart, 1 - apart)) };
  // Every effect, on the pad and as a filter effect.
  const fx: Record<string, number> = {}, silent: string[] = [];
  for (const name of [...new Set([...MENU_FX, ...DECK_FX])]) {
    a.setEffect(name);
    a.setEffectPad(.6, .7);
    fx[name] = await pre(a, 220);
    if (!Number.isFinite(fx[name]) || fx[name] > 4) silent.push(`${name}!`);
    a.setEffect(null);
    await wait(40);
  }
  r.fx = fx; r.fxLoud = silent;
  r.afterFx = { pre: await pre(a), status: await status() };
  log('effects');
  for (const name of TRANSITIONS) { engine.setTransition(name); for (let x = -1; x <= 1; x += .1) { engine.setCrossfader(x); await wait(12); } }
  r.transition = { master: await peak(() => level(engine.masterMeter)), playing: [a.state.playing, b.state.playing] };
  engine.setTransition(null); engine.setCrossfader(0);
  // Loops, jumps, scratching, key, cues.
  a.autoLoop(1);
  await wait(1300);
  const loop = a.state.loop!, inside = a.position();
  r.loop = { on: !!loop, inside: !!loop && inside >= loop.start - .02 && inside <= loop.end + .02 };
  a.toggleLoop();
  const before = a.position(); a.jump(4); await wait(120);
  r.jump = round(a.position() - before);
  a.scrubStart(10); for (let i = 0; i < 10; i++) { a.scrubMove(10 + i * .02); await wait(16); } a.scrubEnd();
  await wait(200);
  r.scrub = round(a.position());
  a.setKeyShift(3); r.keyShift = await pre(a); a.setKeyShift(0);
  a.setTempo(5); await wait(100); r.tempo = round(a.rate()); a.setTempo(0);
  a.hotCue(0); await wait(400); a.hotCue(0); await wait(60); r.cue = round(a.position() - (a.state.hotCues[0] ?? 0));
  // The sampler and the looper, through their own buttons.
  a.pause(); b.pause();
  await wait(700);
  r.quiet = await peak(() => level(engine.masterMeter), 300);
  const loud = () => peak(() => level(engine.masterMeter), 900);
  engine.setVolume(.05);
  engine.samples.prepare();
  await wait(1500);
  engine.samples.press(0);
  r.sampler = await loud();
  await wait(1200);
  engine.looper.prepare();
  await wait(1500);
  engine.looper.press(0, 0);
  r.looper = await peak(() => level(engine.masterMeter), 2500);
  if (engine.looper.state.playing) engine.looper.toggle();
  // A recording of the mix.
  await a.play();
  const recorder = new MixRecorder(engine);
  recorder.start();
  await wait(2500);
  recorder.stop();
  await until('recording', () => recorder.state.since == null && (recorder.state.list.length || recorder.state.failed), 20000);
  const take = recorder.state.list[0];
  r.recording = take && { seconds: round(take.seconds), bytes: take.bytes, kind: take.file, header: [...new Uint8Array(await (await fetch(take.url)).arrayBuffer()).slice(0, 12)].map(x => String.fromCharCode(x)).join('').replace(/[^ -~]/g, '.') };
  if (take) recorder.remove(take.id);
  // Outputs, and the headset on one of them.
  r.devices = await invoke<{ name: string }[]>('audio_devices', { inputs: false }).then(list => list.length);
  engine.toggleCue(a);
  await wait(600);
  r.headset = { status: await status() };
  engine.toggleCue(a);
  r.nodes = (context as unknown as { nodes: Set<number> }).nodes.size;
  r.stemsButton = !!document.querySelector('[aria-label="Stems"]');
  a.pause();
  r.end = await status();
  return r;
}

/** A script of the moment, in the same words as one for the web's console in a browser, to compare the two. */
async function script() {
  if (location.pathname !== '/dj') { location.replace('/dj'); return new Promise<never>(() => undefined); }
  const engine = await until('engine', () => (window as unknown as { __CASSETT_ENGINE__?: DjEngine }).__CASSETT_ENGINE__, 30000);
  await until('console', () => document.querySelector('.dj__top, .dj-starter'), 20000);
  return (window as unknown as { __CASSETT_SELFTEST_SCRIPT__: (engine: DjEngine, call: typeof invoke, log: (line: string) => void) => Promise<Record<string, unknown>> }).__CASSETT_SELFTEST_SCRIPT__(engine, invoke, log);
}

/** The library: a folder read, its songs listed and analysed, and one of them on a deck. */
async function libraryTest(r: Record<string, unknown>) {
  if (location.pathname !== '/dj') { location.replace('/dj'); return new Promise<never>(() => undefined); }
  const engine = await until('engine', () => (window as unknown as { __CASSETT_ENGINE__?: DjEngine }).__CASSETT_ENGINE__, 30000);
  const { listen } = await import('@tauri-apps/api/event');
  const { openFolder } = await import('./dj/desktop');
  const folder = String((window as { __CASSETT_SELFTEST_FOLDER__?: string }).__CASSETT_SELFTEST_FOLDER__), name = folder.split('/').pop()!;
  engine.setVolume(.02);
  const scanned = new Promise<void>(done => { void listen<{ finished: boolean }>('library-scan', e => { if (e.payload.finished) done(); }); });
  await until('library', () => document.querySelector('.dj-browser__tree'), 20000);
  await openFolder(folder);
  await Promise.race([scanned, wait(30000)]);
  const made = await until('folder in the tree', () => [...document.querySelectorAll<HTMLButtonElement>('.dj-browser__tree button')].find(x => x.textContent?.includes(name)), 5000);
  made.click();
  await until('songs', () => document.querySelector('.dj-browser .dj-table__row'), 8000);
  r.sources = [...document.querySelectorAll('.dj-browser__tree h3, .dj-browser__tree > span:nth-child(-n+8) > button')].map(x => x.textContent?.trim());
  const rows = () => [...document.querySelectorAll<HTMLElement>('.dj-browser .dj-table__row')];
  r.rows = rows().map(x => x.textContent);
  // Dragged onto deck B with the pointer.
  const box = rows()[0].querySelector('.dj-table__name')!.getBoundingClientRect(), to = document.querySelectorAll('.dj-deck__head')[1]?.getBoundingClientRect();
  if (to) {
    const at = (type: string, x: number, y: number, target: EventTarget = window) => target.dispatchEvent(new PointerEvent(type, { bubbles: true, cancelable: true, clientX: x, clientY: y, button: 0, pointerType: 'mouse' }));
    at('pointerdown', box.x + 20, box.y + 8, rows()[0].querySelector('.dj-table__name')!);
    for (let i = 1; i <= 6; i++) { at('pointermove', box.x + 20 + (to.x + 60 - box.x - 20) * i / 6, box.y + 8 + (to.y + 20 - box.y - 8) * i / 6); await wait(16); }
    at('pointerup', to.x + 60, to.y + 20);
    const name = rows()[0].querySelector('.dj-table__name b, .dj-table__name')!.textContent!, { state } = engine.decks[1];
    r.dragged = await until('dragged song', () => engine.decks[1].state !== state && engine.decks[1].state.status === 'ready' && name.includes(engine.decks[1].state.track!.name!), 30000).then(() => engine.decks[1].state.track!.name, () => 'no');
  }
  const { analyse } = await import('./dj/analysis');
  const { folderTracks, folders, removeFolder } = await import('./dj/library');
  const id = (await folders()).find(x => x.path === folder)!.id, songs = await folderTracks(id);
  const finished = new Promise<string>(done => { void listen<{ id: string; status: string; message: string | null }>('analysis', e => { if (e.payload.id === songs[0].id && /done|failed/.test(e.payload.status)) done(`${e.payload.status} ${e.payload.message ?? ''}`); }); });
  await analyse([songs[0]]);
  log("analysing"); r.analysis = await Promise.race([finished, wait(240000).then(() => 'timeout')]);
  await wait(1500);
  r.rowsAfter = rows().map(x => x.textContent);
  // Its stems, and a part taken out.
  if ((window as { __CASSETT_SELFTEST_STEMS__?: boolean }).__CASSETT_SELFTEST_STEMS__) {
    const { mute, separate } = await import('./dj/stem-state');
    const deck = engine.decks[1], ready = new Promise<string>(done => { void listen<{ status: string; message: string | null }>('stems', e => { if (/ready|failed/.test(e.payload.status)) done(`${e.payload.status} ${e.payload.message ?? ''}`); }); });
    document.querySelector<HTMLButtonElement>('[aria-label="Stems"][aria-pressed="false"]')?.click();
    separate(1);
    r.stems = await Promise.race([ready, wait(600000).then(() => 'timeout')]);
    await deck.play();
    await wait(800);
    const most = async () => { let peak = 0; for (let i = 0; i < 50; i++) { await wait(20); peak = Math.max(peak, level(deck.preMeter)); } return peak; };
    r.stemPads = document.querySelectorAll('.dj-stem').length;
    r.stemPeaks = { all: await most(), none: (mute(1, [0, 1, 2, 3]), await wait(300), await most()) };
    deck.pause();
    await invoke('stems_clear', { track: deck.state.track!.id });
  }
  await removeFolder(id);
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
      return el === box || box.contains(el ?? null) || el?.contains(box) && el.tagName === 'LABEL' ? 'input' : `${el?.tagName}.${String(el?.className).slice(0, 60)}`;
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
  if ((window as { __CASSETT_SELFTEST_TRACK__?: string }).__CASSETT_SELFTEST_TRACK__ === 'script') return script();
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
