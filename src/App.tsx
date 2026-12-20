import { Component, Suspense, useEffect, useState, type ReactNode } from 'react';
import { AppShell } from '@/components/app-shell';
import { Auth } from '@/components/auth';
import DjPage from '@/components/dj/DjPage';
import { RouteFallback } from '@/components/skeleton';
import { useAuth } from '@/lib/context/authContext';
import DownloadsPage from './downloads/DownloadsPage';
import { Navigation } from './next/navigation';
import { go, useHref } from './next/router';

type PageModule = { default: (props: { params: Promise<Record<string, string>>; searchParams: Promise<Record<string, string>> }) => ReactNode | Promise<ReactNode> };

const modules = import.meta.glob<PageModule>([
  '../../cassett-iran/app/\\(app\\)/**/page.tsx',
  '!../../cassett-iran/app/\\(app\\)/test/**',
  '!../../cassett-iran/app/\\(app\\)/~offline/**',
  '!../../cassett-iran/app/\\(app\\)/apps/**',
  '!../../cassett-iran/app/\\(app\\)/playlists/**',
  '!../../cassett-iran/app/\\(app\\)/affiliate/**',
  '!../../cassett-iran/app/\\(app\\)/section/**',
  '!../../cassett-iran/app/\\(app\\)/latest-dj-mixes/**',
  '!../../cassett-iran/app/\\(app\\)/new-albums/**',
  '!../../cassett-iran/app/\\(app\\)/what-people-are-listening-to/**',
]);

const profileLayout = () => import('@/app/(app)/profile/layout');

const desktopPages: Record<string, () => Promise<PageModule>> = {
  '/playlists/[tag]': () => import('./server/tags') as unknown as Promise<PageModule>,
  '/profile/storage': () => import('./settings/StoragePage') as unknown as Promise<PageModule>,
};

// Desktop pages first: `match` takes the first pattern that fits, and the web
// has its own page at some of these paths (`/profile/storage`).
const routes = Object.entries({ ...Object.fromEntries(Object.entries(desktopPages).map(([path, load]) => [`(app)${path}/page.tsx`, load])), ...modules }).map(([file, load]) => {
  const path = file.slice(file.indexOf('(app)') + 5).replace(/\/page\.tsx$/, '').replace(/^$/, '/') || '/';
  const names: string[] = [];
  const source = path.replace(/\[([^\]]+)\]/g, (_, name) => { names.push(name); return '([^/]+)'; });
  return { pattern: new RegExp(`^${source}/?$`), names, load };
});

function match(pathname: string) {
  for (const route of routes) {
    const found = route.pattern.exec(pathname);
    if (found) return { load: route.load, params: Object.fromEntries(route.names.map((name, i) => [name, decodeURIComponent(found[i + 1])])) };
  }
  return null;
}

/** Runs a page, which on the web may be an async server component, and shows what it returns. */
function Page({ href }: { href: string }) {
  const [shown, setShown] = useState<{ href: string; node: ReactNode } | null>(null);
  useEffect(() => {
    let live = true;
    const [pathname, search] = href.split('?');
    const route = match(pathname);
    if (!route) { go('/home', true); return; }
    (window as { __cassettParams?: Record<string, string> }).__cassettParams = route.params;
    const searchParams = Object.fromEntries(new URLSearchParams(search ?? ''));
    void route.load()
      .then(module => module.default({ params: Promise.resolve(route.params), searchParams: Promise.resolve(searchParams) }))
      .then(async node => (pathname.startsWith('/profile') ? (await profileLayout()).default({ children: node }) : node))
      .then(node => { if (live) setShown({ href, node }); })
      .catch(error => {
        if (error instanceof Navigation) go(error.to ?? '/home', true);
        else { console.error('[page]', href, error); if (live) setShown({ href, node: null }); }
      });
    return () => { live = false; };
  }, [href]);
  // A page still fetching looks like one, never like an empty screen.
  return shown?.href === href ? <>{shown.node}</> : <RouteFallback />;
}

class Boundary extends Component<{ children: ReactNode }, { failed: boolean }> {
  state = { failed: false };
  static getDerivedStateFromError() { return { failed: true }; }
  componentDidCatch(error: unknown) {
    if (error instanceof Navigation) { go(error.to ?? '/home', true); this.setState({ failed: false }); }
    else console.error('[page]', error);
  }
  render() { return this.state.failed ? null : this.props.children; }
}

export default function App() {
  const href = useHref();
  const pathname = href.split('?')[0];
  const { isAuthenticated, isLoading } = useAuth();
  const onAuth = pathname === '/auth';

  // Nothing in the app opens without an account.
  useEffect(() => {
    if (isLoading) return;
    if (!isAuthenticated && !onAuth) go('/auth', true);
  }, [isAuthenticated, isLoading, onAuth, pathname]);

  if (onAuth) return <Auth />;
  if (isLoading || !isAuthenticated) return null;
  if (pathname === '/dj') return <DjPage />;
  return (
    <AppShell>
      <Suspense fallback={null}>
        <Boundary key={pathname}>{pathname === '/downloads' ? <DownloadsPage /> : <Page href={href} />}</Boundary>
      </Suspense>
    </AppShell>
  );
}
