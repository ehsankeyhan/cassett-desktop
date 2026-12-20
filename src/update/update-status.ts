import { invoke, isTauri } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { PROFILE_NAV } from '@/lib/profile/navigation';
import { profileMessages } from '@/lib/i18n/messages/profile';
import './update-status.css';

/**
 * "Update available", as the phone and TV apps show it: a brand dot on the Profile avatar
 * (`html[data-update-available]`, drawn by update-status.css), and Profile → "Check for update",
 * which opens the update dialog again even after "Later", or says the app is current.
 * The answer comes from the Rust side (`update.rs`), which already asks `/app/config`.
 */
type UpdateStatus = { available: boolean; version?: string | null; current: string; force: boolean };

export const UPDATE_ROW_HREF = '/profile/update';

type Row = { title: string; subtitle: string };
const rows = (locale: 'en' | 'fa') => profileMessages[locale].items as unknown as Record<string, Row>;

const copy = {
  en: { title: 'Check for update', available: 'Version {v} is available', current: 'Version {v}' },
  fa: { title: 'بررسی بروزرسانی', available: 'نسخه {v} در دسترس است', current: 'نسخه {v}' },
} as const;

function apply(status: UpdateStatus) {
  const root = document.documentElement;
  if (status.available) root.dataset.updateAvailable = '';
  else delete root.dataset.updateAvailable;
  for (const locale of ['en', 'fa'] as const) {
    const words = copy[locale];
    const subtitle = status.available && status.version
      ? words.available.replace('{v}', status.version)
      : words.current.replace('{v}', status.current);
    rows(locale).update = { title: words.title, subtitle };
  }
  // A row already on screen keeps the words it was drawn with: refresh its subtitle in place.
  document.querySelectorAll<HTMLAnchorElement>(`a[href="${UPDATE_ROW_HREF}"]`).forEach(row => {
    const locale = document.documentElement.lang === 'fa' ? 'fa' : 'en';
    const text = row.querySelector('.min-w-0');
    if (text && text.children.length > 1) text.lastElementChild!.textContent = rows(locale).update.subtitle;
  });
}

export function installUpdateStatus() {
  // The row, under General, before anything has been asked.
  const account = PROFILE_NAV.find(section => section.id === 'account');
  if (account && !account.items.some(item => item.href === UPDATE_ROW_HREF)) {
    const general = account.items.findIndex(item => item.id === 'general');
    account.items.splice(general + 1, 0, { id: 'update' as never, href: UPDATE_ROW_HREF, icon: 'application' });
  }
  for (const locale of ['en', 'fa'] as const) rows(locale).update = { title: copy[locale].title, subtitle: '' };

  // The row is an action, not a page: the native dialog says the rest.
  document.addEventListener('click', event => {
    const row = (event.target as Element | null)?.closest?.(`a[href="${UPDATE_ROW_HREF}"]`);
    if (!row) return;
    event.preventDefault();
    event.stopPropagation();
    if (isTauri()) void invoke('update_check', { manual: true }).catch(() => undefined);
  }, true);

  if (!isTauri()) return;
  void listen<UpdateStatus>('update-status', event => apply(event.payload));
  void invoke<UpdateStatus>('update_status').then(apply).catch(() => undefined);
}

