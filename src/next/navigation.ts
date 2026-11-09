import { useMemo } from 'react';
import { go, useHref } from './router';

const router = {
  push: (to: string) => go(to),
  replace: (to: string) => go(to, true),
  back: () => history.back(),
  forward: () => history.forward(),
  // Server components re-render on the web; here the page re-reads everything by reloading.
  refresh: () => location.reload(),
  prefetch: () => undefined,
};

export const useRouter = () => router;
export const usePathname = () => useHref().split('?')[0];
export function useSearchParams() {
  const current = useHref();
  return useMemo(() => new URLSearchParams(current.split('?')[1] ?? ''), [current]);
}
export const useParams = () => (window as { __cassettParams?: Record<string, string> }).__cassettParams ?? {};

class Navigation extends Error { constructor(readonly to: string | null) { super('navigation'); } }
export { Navigation };
export function redirect(to: string): never { throw new Navigation(to); }
export const permanentRedirect = redirect;
export function notFound(): never { throw new Navigation(null); }
