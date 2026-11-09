/** `fetch` inside a worker takes the same route to the API as the page's does. */
const base = /Windows/.test(navigator.userAgent) ? 'http://cassett-api.localhost/' : 'cassett-api://localhost/';
const inner = self.fetch.bind(self);
self.fetch = (input, init) => {
  try {
    const url = new URL(input instanceof Request ? input.url : String(input), self.location.href);
    const ours = url.origin === self.location.origin || url.hostname === 'cassett.app' || url.hostname === 'www.cassett.app';
    if (ours && url.pathname.startsWith('/api/')) {
      const target = base + url.pathname.slice(1) + url.search;
      return inner(input instanceof Request ? new Request(target, input) : target, init);
    }
  } catch { /* Not a URL we understand: leave it. */ }
  return inner(input, init);
};
export {};
