/**
 * `js-cookie` for the app window. WebKit keeps no cookies on a custom scheme, so the sign-in token
 * and the language live in local storage.
 */
const key = (name: string) => `cookie:${name}`;
const Cookies = {
  get(name: string): string | undefined { return localStorage.getItem(key(name)) ?? undefined; },
  set(name: string, value: string) { localStorage.setItem(key(name), value); return value; },
  remove(name: string) { localStorage.removeItem(key(name)); },
};
export default Cookies;

/**
 * `document.cookie` too: WebKit keeps none on the app's scheme, and the web writes the language
 * there before it reloads.
 */
export function installCookieJar() {
  Object.defineProperty(document, 'cookie', {
    configurable: true,
    get() {
      return Object.keys(localStorage).filter(k => k.startsWith('cookie:'))
        .map(k => `${k.slice(7)}=${encodeURIComponent(localStorage.getItem(k) ?? '')}`).join('; ');
    },
    set(line: string) {
      const [pair, ...attributes] = String(line).split(';');
      const at = pair.indexOf('=');
      if (at < 1) return;
      const name = pair.slice(0, at).trim(), value = decodeURIComponent(pair.slice(at + 1).trim());
      const expired = attributes.some(a => /max-age=\s*(0|-)/i.test(a) || (/expires=/i.test(a) && Date.parse(a.split('=')[1]) < Date.now()));
      if (expired) localStorage.removeItem(key(name)); else localStorage.setItem(key(name), value);
    },
  });
}
