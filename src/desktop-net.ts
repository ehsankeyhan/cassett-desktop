import { convertFileSrc, invoke, isTauri } from '@tauri-apps/api/core';
import Cookies from 'js-cookie';

/**
 * The shared web code calls `/api/...` on its own origin. A packaged app has no such server and
 * the live API sends no CORS headers for audio, so in the app window those calls go to Rust.
 */
const API_HOSTS = new Set(['cassett.app', 'www.cassett.app']);

/** The web sends the token as a cookie as well, and some routes read only that. */
function withToken(init: RequestInit | undefined, target: string | null) {
  const token = target && Cookies.get('token');
  if (!token) return init;
  const headers = new Headers(init?.headers);
  if (!headers.has('authorization')) headers.set('authorization', token);
  headers.set('x-cassett-token', token);
  return { ...init, headers };
}

function route(input: string, base: string): string | null {
  try {
    const url = new URL(input, location.href);
    if (url.origin !== location.origin && !API_HOSTS.has(url.hostname)) return null;
    return url.pathname.startsWith('/api/') ? base + url.pathname.slice(1) + url.search : null;
  } catch { return null; }
}

/** What a browser gives a page and an app window has to supply. */
function installWebGaps() {
  const external = (url: string) => { void invoke('open_in_browser', { url }).catch(() => undefined); };
  const isExternal = (url: URL) => url.origin !== location.origin && /^https?:$/.test(url.protocol);

  // The web hides "get the app" rows and banners when installed: this is the installed app.
  const matchMedia = window.matchMedia.bind(window);
  window.matchMedia = query => (/display-mode:\s*standalone/.test(query)
    ? { ...matchMedia('all'), matches: true, media: query, addEventListener() {}, removeEventListener() {} } as unknown as MediaQueryList
    : matchMedia(query));
  document.documentElement.classList.add('standalone');

  // A window of its own for links out: the app window never leaves the app.
  const open = window.open.bind(window);
  window.open = (url, ...rest) => {
    const target = new URL(String(url ?? ''), location.href);
    if (isExternal(target)) { external(target.href); return null; }
    return open(url, ...rest);
  };
  document.addEventListener('click', event => {
    const anchor = (event.target as Element | null)?.closest?.('a[href]') as HTMLAnchorElement | null;
    if (!anchor || event.defaultPrevented) return;
    const target = new URL(anchor.href, location.href);
    if (isExternal(target)) { event.preventDefault(); external(target.href); }
  });

  // No share sheet in a web view: the link goes on the clipboard.
  if (!navigator.share) {
    navigator.share = async data => {
      await navigator.clipboard.writeText(data?.url ?? data?.text ?? '');
    };
  }
}

/** Failures only, without query strings or headers: enough to see what broke, nothing private. */
function report(method: string, target: string, outcome: string) {
  const path = target.replace(/^[a-z-]+:\/\/[^/]+/, '').split('?')[0];
  void invoke('app_log', { line: `${method} ${path} ${outcome}` }).catch(() => undefined);
}

export function installDesktopNet() {
  if (!isTauri()) return;
  // cassett-api://localhost/ on macOS, http://cassett-api.localhost/ on Windows.
  const base = convertFileSrc('', 'cassett-api');
  const webFetch = window.fetch.bind(window);
  const watched = (promise: Promise<Response>, method: string, target: string) => {
    promise.then(
      response => { if (!response.ok) report(method, target, String(response.status)); },
      error => { if (error?.name !== 'AbortError') report(method, target, String(error)); },
    );
    return promise;
  };
  window.fetch = (input, init) => {
    if (input instanceof Request) {
      const target = route(input.url, base);
      if (!target) return webFetch(input, init);
      return watched(webFetch(new Request(target, input), withToken(init, target)), input.method, target);
    }
    const target = route(String(input), base);
    if (!target) return webFetch(input, init);
    return watched(webFetch(target, withToken(init, target)), init?.method ?? 'GET', target);
  };

  // axios, which much of the web code uses, goes through XMLHttpRequest rather than fetch.
  const open = XMLHttpRequest.prototype.open;
  const send = XMLHttpRequest.prototype.send;
  const routed = new WeakMap<XMLHttpRequest, { method: string; target: string }>();
  XMLHttpRequest.prototype.open = function (this: XMLHttpRequest, method: string, url: string | URL, ...rest: unknown[]) {
    const target = route(String(url), base);
    if (target) routed.set(this, { method, target }); else routed.delete(this);
    return (open as (...args: unknown[]) => void).call(this, method, target ?? url, ...(rest.length ? rest : [true]));
  } as typeof XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.send = function (this: XMLHttpRequest, body?: Document | XMLHttpRequestBodyInit | null) {
    const call = routed.get(this);
    const token = Cookies.get('token');
    if (call && token) this.setRequestHeader('x-cassett-token', token);
    if (call) {
      this.addEventListener('loadend', () => {
        if (this.status === 0 || this.status >= 400) report(call.method, call.target, String(this.status));
      });
    }
    return send.call(this, body);
  };

  // Audio, video and images load through the same route, and read back exactly what they were
  // given: the player decides whether a deck already holds a song by comparing `getAttribute('src')`,
  // and a rewritten value made it reload the song it had just mixed in.
  const given = new WeakMap<Element, { value: string; routed: string }>();
  const routedValue = (element: Element, value: string) => {
    const routed = route(String(value), base);
    if (routed) given.set(element, { value: String(value), routed }); else given.delete(element);
    return routed ?? value;
  };
  const original = (element: Element, actual: string | null) => {
    const entry = given.get(element);
    return entry && entry.routed === actual ? entry.value : actual;
  };
  for (const kind of [HTMLMediaElement, HTMLImageElement, HTMLSourceElement]) {
    const own = Object.getOwnPropertyDescriptor(kind.prototype, 'src')!;
    Object.defineProperty(kind.prototype, 'src', {
      configurable: true,
      get() {
        const actual = own.get!.call(this) as string;
        const value = original(this, actual);
        return value === actual ? actual : new URL(value ?? '', location.href).href;
      },
      set(value: string) { own.set!.call(this, routedValue(this, value)); },
    });
  }
  const currentSrc = Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, 'currentSrc')!;
  Object.defineProperty(HTMLMediaElement.prototype, 'currentSrc', {
    configurable: true,
    get() {
      const actual = currentSrc.get!.call(this) as string;
      const value = original(this, actual);
      return value === actual ? actual : new URL(value ?? '', location.href).href;
    },
  });
  const routes = (element: Element, name: string) => name.toLowerCase() === 'src' &&
    (element instanceof HTMLMediaElement || element instanceof HTMLSourceElement || element instanceof HTMLImageElement);
  const setAttribute = Element.prototype.setAttribute;
  Element.prototype.setAttribute = function (name: string, value: string) {
    return setAttribute.call(this, name, routes(this, name) ? routedValue(this, value) : value);
  };
  const getAttribute = Element.prototype.getAttribute;
  Element.prototype.getAttribute = function (name: string) {
    const actual = getAttribute.call(this, name);
    return routes(this, name) ? original(this, actual) : actual;
  };
  const removeAttribute = Element.prototype.removeAttribute;
  Element.prototype.removeAttribute = function (name: string) {
    if (routes(this, name)) given.delete(this);
    return removeAttribute.call(this, name);
  };

  // A cover that cannot load (offline, or a song with none) shows the web's default one instead.
  document.addEventListener('error', event => {
    const image = event.target;
    if (!(image instanceof HTMLImageElement) || image.dataset.fallback) return;
    image.dataset.fallback = '1';
    image.removeAttribute('srcset');
    image.src = '/playlist/default-playlist.png';
  }, true);

  // What a deck does around a gap in the music, with times, to tell a stall from a handover.
  for (const name of ['waiting', 'stalled', 'emptied', 'seeking', 'seeked', 'pause', 'play', 'playing', 'ended', 'error']) {
    document.addEventListener(name, event => {
      const element = event.target;
      if (!(element instanceof HTMLMediaElement)) return;
      const song = (element.getAttribute('src') ?? '').split('/').pop()?.slice(0, 8);
      report('audio', song ?? '', `${name} at ${element.currentTime.toFixed(2)}/${element.duration.toFixed(0)} ready=${element.readyState} t=${(performance.now() / 1000).toFixed(2)}`);
    }, true);
  }

  installWebGaps();

  // Telemetry's beacon: a plain POST here, since a beacon cannot reach the custom scheme.
  navigator.sendBeacon = (url, data) => {
    const target = route(String(url), base);
    if (!target) return false;
    void webFetch(target, withToken({ method: 'POST', body: data ?? undefined }, target)).catch(() => undefined);
    return true;
  };

  window.addEventListener('error', event => report('page', location.pathname, event.message));
  window.addEventListener('unhandledrejection', event => report('page', location.pathname, String(event.reason)));
  const consoleError = console.error;
  console.error = (...args) => { report('console', location.pathname, args.map(String).join(' ').slice(0, 400)); consoleError(...args); };
}
