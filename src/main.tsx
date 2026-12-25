import { createRoot } from 'react-dom/client';
import { AppProviders } from '@/lib/app-shell/providers';
import { ConnectivityGuard } from '@/components/connectivity';
import { iconsMap } from '@/components/sidebar/menu/item/helpers';
import DownloadIcon from '@/public/icons/circle-dawnload.svg';
import { shellMessages } from '@/lib/i18n/messages/shell';
import { NAV_ITEMS, SIDEBAR_MENU_GROUPS, MOBILE_NAV_IDS, type NavIconKey } from '@/lib/app-shell/nav-items';
import { LOCALE_COOKIE, directionOf, parseLocale } from '@/lib/i18n/locale';
import Cookies from 'js-cookie';
import { installCookieJar } from './next/cookie';
import { PROFILE_NAV } from '@/lib/profile/navigation';
import { profileMessages } from '@/lib/i18n/messages/profile';
import App from './App';
import MenuBridge from './menu-bridge';
import WindowChrome from './window-chrome';
import SystemStats from './dj/SystemStats';
import { installDrag } from './dj/drag';
import { startInbox } from './downloads/inbox';
import { installUpdateStatus } from './update/update-status';
import { installDesktopMidi } from './desktop-midi';
import { installDesktopMediaSession } from './media-session';
import { installDesktopNet } from './desktop-net';
import { PALETTE_PREPAINT } from '@/lib/palette/prepaint';
import { PREPAINT_SCRIPT } from '@/lib/app-shell/prepaint';
import '@/app/globals.css';
import '@/styles/components/dj.css';

// The web's before-paint marks on <html> (folded rail, classic player, the
// Liquid Glass gate): the same script its layout inlines in <head>.
new Function(PALETTE_PREPAINT + '\n' + PREPAINT_SCRIPT)();

installCookieJar();
installDesktopNet();
installDesktopMidi();
installDrag();
installDesktopMediaSession();
startInbox();
installUpdateStatus();

// Desktop queue is part of Library.
Object.assign(iconsMap, { downloads: () => <DownloadIcon className="size-[1.3rem] shrink-0" /> });
Object.assign(shellMessages.fa.nav, { downloads: 'دانلودها' });
NAV_ITEMS.push({ id: 'downloads', href: '/downloads', label: 'Downloads', iconKey: 'downloads' as NavIconKey });
const appsIndex = MOBILE_NAV_IDS.indexOf('application');
if (appsIndex >= 0) MOBILE_NAV_IDS.splice(appsIndex, 1);
SIDEBAR_MENU_GROUPS.find(group => group.id === 'library')!.itemIds.push('downloads');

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
