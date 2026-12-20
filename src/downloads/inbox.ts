import { invoke } from '@tauri-apps/api/core';
import Cookies from 'js-cookie';
import { URLS } from '@/lib/constants';
import { api } from '../server/api';

/**
 * Server notifications through the web's INBOX provider, the one its Android app pulls from: this
 * needs no Apple certificate. The route only knows the ANDROID platform, so that is what we say.
 */
const ADDRESS_KEY = 'cassett:inbox-address';
const PULL_EVERY_MS = 5 * 60_000;

function address() {
  let value = localStorage.getItem(ADDRESS_KEY);
  if (!value) { value = crypto.randomUUID(); localStorage.setItem(ADDRESS_KEY, value); }
  return value;
}

type Pull = { notifications: { payload: { title: string; body: string } }[]; hasMore: boolean };

const ENABLED_KEY = 'cassett:inbox-enabled';
export const inboxEnabled = () => localStorage.getItem(ENABLED_KEY) === '1';
export const setInboxEnabled = (on: boolean) => {
  localStorage.setItem(ENABLED_KEY, on ? '1' : '0');
  if (on) void pull().catch(() => undefined);
};
export const unregisterInbox = () => api(URLS.NOTIFICATIONS_ENDPOINTS, { method: 'DELETE', body: JSON.stringify({ provider: 'INBOX', address: address() }) }).catch(() => null);

type InboxMessage = Pull['notifications'][number]['payload'];
let foreground: ((message: InboxMessage) => void) | undefined;
export function subscribeInbox(handler: (message: InboxMessage) => void) {
  foreground = handler;
  return () => { if (foreground === handler) foreground = undefined; };
}

async function pull() {
  if (!Cookies.get('token') || !inboxEnabled()) return;
  const body = JSON.stringify({ address: address() });
  for (let round = 0; round < 5; round++) {
    let batch = await api<Pull>('/api/notifications/inbox', { method: 'POST', body });
    if (!batch) {
      await api(URLS.NOTIFICATIONS_ENDPOINTS, { method: 'POST', body: JSON.stringify({ platform: 'ANDROID', provider: 'INBOX', address: address() }) });
      batch = await api<Pull>('/api/notifications/inbox', { method: 'POST', body });
    }
    if (!batch) return;
    for (const { payload } of batch.notifications) {
      if (foreground && document.visibilityState === 'visible' && document.hasFocus()) foreground(payload);
      else await invoke('notify', { title: payload.title, body: payload.body });
    }
    if (!batch.hasMore) return;
  }
}

export function startInbox() {
  const run = () => void pull().catch(() => undefined);
  setTimeout(run, 8000);
  setInterval(run, PULL_EVERY_MS);
}
