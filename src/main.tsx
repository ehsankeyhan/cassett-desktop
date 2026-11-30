import { createRoot } from 'react-dom/client';
import { AppProviders } from '@/lib/app-shell/providers';
import { ConnectivityGuard } from '@/components/connectivity';
import { NAV_ITEMS, SIDEBAR_MENU_GROUPS } from '@/lib/app-shell/nav-items';
import { LOCALE_COOKIE, directionOf, parseLocale } from '@/lib/i18n/locale';
import Cookies from 'js-cookie';
import { installCookieJar } from './next/cookie';
import { PROFILE_NAV } from '@/lib/profile/navigation';
import { profileMessages } from '@/lib/i18n/messages/profile';
import App from './App';
import MenuBridge from './menu-bridge';
import WindowChrome from './window-chrome';
import SystemStats from './dj/SystemStats';
import { startInbox } from './downloads/inbox';
import { installDesktopMidi } from './desktop-midi';
import { installDesktopMediaSession } from './media-session';
import { installDesktopNet } from './desktop-net';
import '@/app/globals.css';
import '@/styles/components/dj.css';

installCookieJar();
installDesktopNet();
installDesktopMidi();
installDesktopMediaSession();
startInbox();

// The console's way in is the DJ Studio button in the page header, as on the web.
NAV_ITEMS.push({ id: 'downloads', href: '/downloads', label: 'Downloads', iconKey: 'songs' });
SIDEBAR_MENU_GROUPS[1].itemIds.push('downloads');

// Settings → Storage, a desktop row under Listening. The web lists it itself
// since cassett-iran gained its own Storage page; add it only for older web code.
const listening = PROFILE_NAV.find(section => section.id === 'listening');
if (listening && !listening.items.some(item => item.href === '/profile/storage')) {
  listening.items.push({ id: 'storage' as never, href: '/profile/storage', icon: 'requests' });
}
Object.assign(profileMessages.en.items, { storage: { title: 'Storage', subtitle: 'Downloads • Stems • Analysis' } });
Object.assign(profileMessages.fa.items, { storage: { title: 'فضای ذخیره‌سازی', subtitle: 'دانلودها • استم‌ها • آنالیز' } });

// The app opens on Home.
if (location.pathname === '/') history.replaceState(null, '', '/home');

const locale = parseLocale(Cookies.get(LOCALE_COOKIE));
document.documentElement.lang = locale;
document.documentElement.dir = directionOf(locale);

createRoot(document.getElementById('root')!).render(
  <AppProviders locale={locale}>
    <App />
    <MenuBridge />
    <WindowChrome />
    <SystemStats />
    <ConnectivityGuard />
  </AppProviders>,
);

if ((window as { __CASSETT_SELFTEST__?: boolean }).__CASSETT_SELFTEST__) void import('./selftest').then(m => m.runSelftest());
