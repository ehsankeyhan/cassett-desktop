import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import react from '@vitejs/plugin-react';
import { createRequire } from 'node:module';
import { defineConfig, normalizePath } from 'vite';

/**
 * The console is the web app's own code, not a copy: `@` points at the cassett-iran checkout
 * next to this repo, so the desktop and web screens cannot drift apart.
 */
const web = resolve(__dirname, '../cassett-iran');
const fromWeb = createRequire(`${web}/package.json`);
const shim = (file: string) => resolve(__dirname, 'src', file);
/** Module ids as Vite writes them: forward slashes on every system, Windows included. */
const webId = (file: string) => normalizePath(`${web}/${file}`);

/** `import Icon from './x.svg'` is a React component, as Next's SVGR setup makes it in the web app. */
const svgComponents = () => ({
  name: 'cassett-svgr',
  enforce: 'pre' as const,
  async load(id: string) {
    if (!id.endsWith('.svg')) return null;
    const { transform } = fromWeb('@svgr/core');
    const code = await transform(readFileSync(id, 'utf8'), { plugins: [fromWeb.resolve('@svgr/plugin-svgo'), fromWeb.resolve('@svgr/plugin-jsx')], exportType: 'default', jsxRuntime: 'automatic' }, { componentName: 'Svg' });
    const { transformWithEsbuild } = await import('vite');
    return (await transformWithEsbuild(code, `${id}.jsx`, { jsx: 'automatic', loader: 'jsx' })).code;
  },
});

/** Replaces a web module however it is imported, relative paths included. */
const REPLACED: Record<string, string> = {
  'lib/playlist/hooks/useSyncTrackDownload.ts': 'downloads/hooks.ts',
  'lib/track-download/hooks/useLocalDeviceTracks.ts': 'downloads/hooks.ts',
  'lib/library/hooks/useDownloadedTracks.ts': 'downloads/hooks.ts',
  'lib/playlist/hooks/useSaveToDevice.ts': 'downloads/hooks.ts',
  'lib/offline/useTrackOffline.ts': 'downloads/useTrackOffline.ts',
  'components/media/header/HeaderActions.tsx': 'downloads/HeaderActions.tsx',
  'components/actions/offline/DownloadAll.tsx': 'next/no-download-all.tsx',
  'lib/context/notificationContext.tsx': 'downloads/notifications.tsx',
  // The console is the web's; what this computer adds to it (folders, downloads, stems) is here.
  'components/dj/desktop.tsx': 'dj/desktop.tsx',
  // What makes the sound is Rust's: its devices, and the console's Web Audio (see `RUST_AUDIO`).
  'lib/dj/ios-audio.ts': 'audio/outputs.ts',
  'lib/dj/outputs.ts': 'audio/outputs.ts',
  'components/navigation/Navigator.tsx': 'next/no-navigator.tsx',
  'components/sections/DownloadAppsHeaderCta.tsx': 'next/no-download-apps.tsx',
  'components/my-library/shell/LibraryShell.tsx': 'next/library-shell.tsx',
  'components/sections/DjStudioHeaderCta.tsx': 'next/no-dj-studio.tsx',
};
/** The web console's files that make or record sound: they get these in place of the browser's own. */
const RUST_AUDIO: Record<string, string> = {
  'lib/dj/engine.ts': 'AudioContext, AudioWorkletNode, Audio',
  'lib/dj/samples.ts': 'MediaRecorder',
  'lib/dj/recorder.ts': 'AudioWorkletNode, MediaRecorder',
};
const replacements = () => ({
  name: 'cassett-replacements',
  enforce: 'pre' as const,
  async resolveId(this: { resolve: (s: string, i?: string, o?: object) => Promise<{ id: string } | null> }, source: string, importer: string | undefined, options: object) {
    if (importer && normalizePath(importer).includes('src/downloads/hooks')) return null;
    const resolved = await this.resolve(source, importer, { ...options, skipSelf: true });
    if (!resolved) return null;
    for (const [file, target] of Object.entries(REPLACED)) {
      if (normalizePath(resolved.id) === webId(file)) return shim(target);
    }
    return null;
  },
  /* The player's worker fetches on its own, outside the page's route to the API. */
  transform(code: string, id: string) {
    const audio = Object.entries(RUST_AUDIO).find(([file]) => normalizePath(id) === webId(file));
    if (audio) return `import { ${audio[1]} } from ${JSON.stringify(shim('audio/web-audio.ts'))};\n${code}`;
    // The downloaded tick beside the artist on every row.
    if (normalizePath(id) === webId('components/track/Title.tsx')) {
      return `import DownloadMark from ${JSON.stringify(shim('downloads/DownloadMark.tsx'))};\n${code.replace(
        'return <ArtistLink data={data} linkProps={linkProps} />;',
        'return <><DownloadMark id={data?.id ?? data?.trackId} /><ArtistLink data={data} linkProps={linkProps} /></>;',
      )}`;
    }
    return /lib\/workers\/db-(mobile-)?worker\.ts/.test(normalizePath(id)) ? `import ${JSON.stringify(shim('worker-net.ts'))};\n${code}` : null;
  },
});

export default defineConfig({
  plugins: [replacements(), svgComponents(), react()],
  publicDir: resolve(web, 'public'),
  resolve: {
    // One React: the shared code and this entry must resolve the same copy.
    alias: [
      { find: 'next/font/local', replacement: shim('next/font.ts') },
      // The web's engine with its songs loaded by Rust. The sound needs the app's own window:
      // `npm run tauri dev`, not `npm run dev`.
      { find: '@/lib/dj/engine', replacement: shim('audio/engine.ts') },
      { find: /^next\/link$/, replacement: shim('next/link.tsx') },
      { find: /^next\/image$/, replacement: shim('next/image.tsx') },
      { find: /^next\/navigation$/, replacement: shim('next/navigation.ts') },
      { find: /^next\/headers$/, replacement: shim('next/headers.ts') },
      { find: /^next\/cache$/, replacement: shim('shell-stubs.ts') },
      { find: /^@serwist\/turbopack\/react$/, replacement: shim('shell-stubs.ts') },
      { find: /^js-cookie$/, replacement: shim('next/cookie.ts') },
      { find: '@/lib/server/internalUrl', replacement: shim('next/internal-url.ts') },
      { find: '@/server/domain/seo/page-seo', replacement: shim('server/metadata.ts') },
      { find: '@/server/domain/auth/session', replacement: shim('server/session.ts') },
      { find: '@/server/domain/users/profileTransactions', replacement: shim('server/profile.ts') },
      { find: '@/server/domain/referrals/service', replacement: shim('server/referrals.ts') },
      { find: '@/server/domain/billing/catalog', replacement: shim('server/billing.ts') },
      { find: /^@\/server\/domain\/(podcast|rj\/rj-proxy)$/, replacement: shim('server/podcast.ts') },
      { find: /^@\/server\/domain\/(sections\/cache|sections\/repository|catalog\/persian-names)$/, replacement: shim('server/sections.ts') },
      { find: '@/server/domain/user/ownerPlaylists', replacement: shim('server/owner.ts') },
      { find: /^@\/app\/\(app\)\/(profile\/actions|profile\/gifts\/actions|premium\/actions)$/, replacement: shim('server/actions.ts') },
      { find: /^next\/server$/, replacement: shim('shell-stubs.ts') },
      { find: /^(@\/server\/db\/.*|@prisma\/client|crypto|node:crypto)$/, replacement: shim('next/no-database.ts') },
      { find: /^@\//, replacement: `${web}/` },
      { find: /^react(\/.*)?$/, replacement: `${resolve(web, 'node_modules/react')}$1` },
      { find: /^react-dom(\/.*)?$/, replacement: `${resolve(web, 'node_modules/react-dom')}$1` },
    ],
  },
  define: {
    'process.env.NEXT_PUBLIC_APP_LOCALE': 'undefined',
    'process.env.NEXT_PUBLIC_URL': JSON.stringify('https://cassett.app/'),
    'process.env.NEXT_PUBLIC_BASE_URL': JSON.stringify('https://cassett.app'),
    'process.env.NEXT_PUBLIC_APP_VERSION': JSON.stringify('desktop'),
    'process.env.NEXT_PUBLIC_WEB_PUSH_VAPID_PUBLIC_KEY': '""',
    'process.env.NEXT_PUBLIC_SPOTIFY_AUTH_TOKEN': '""',
    'process.env.INTERNAL_ORIGIN': '""',
    'process.env.PORT': '""',
    'process.env': '{}',
    global: 'globalThis', 'process.env.NODE_ENV': JSON.stringify(process.env.NODE_ENV ?? 'development') },
  css: {
    postcss: {
      plugins: [fromWeb('tailwindcss')({ config: {
        // Tailwind's own loader reads the TypeScript config on any Node version.
        ...fromWeb('tailwindcss/loadConfig')(`${web}/tailwind.config.ts`),
        content: ['components', 'app', 'lib', 'styles'].map(dir => `${web}/${dir}/**/*.{js,ts,jsx,tsx,mdx,css}`).concat(normalizePath(__dirname) + "/src/**/*.{js,ts,jsx,tsx}"),
      } })],
    },
  },
  server: {
    port: 1420,
    strictPort: true,
    fs: { allow: [web, __dirname] },
    // During development the catalog is the live API; the desktop build gets its own route to it.
    proxy: { '/api': { target: 'https://cassett.app', changeOrigin: true } },
  },
});
