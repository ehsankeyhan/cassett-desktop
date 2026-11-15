import { Navigation } from '../next/navigation';
import Cookies from 'js-cookie';

import { apiAnswer } from './api';

const asDate = (value: unknown) => (value ? new Date(value as string) : null);

type RawUser = Record<string, unknown>;

/** What the sign-in check saved last time, for this token only. */
function remembered(token: string | null): RawUser | undefined {
  try {
    const saved = JSON.parse(localStorage.getItem('cassett_web_session') ?? 'null');
    return saved?.token === token ? saved.user : undefined;
  } catch { return undefined; }
}

let pending: { token: string | null; user: Promise<RawUser | null> } | null = null;

export async function getSessionUser() {
  const token = localStorage.getItem('cookie:token');
  if (pending?.token !== token) {
    pending = { token, user: apiAnswer<{ user: RawUser[] }>('/api/v3/user/validate').then(answer => {
      // The server turned the token down (expired, signed out, removed device): sign out here
      // too, or the window keeps showing the last profile while every call fails.
      if (answer.kind === 'rejected') {
        Cookies.remove('token');
        try { localStorage.removeItem('cassett_web_session'); } catch { /* storage unavailable */ }
        return null;
      }
      // A server that cannot answer says nothing about the session: use the last known profile.
      const user = (answer.kind === 'ok' ? answer.body?.user?.[0] : undefined) ?? remembered(token);
      return user ? { ...user, dateCreated: asDate(user.dateCreated), lastUse: asDate(user.lastUse), expirationDate: asDate(user.expirationDate) } : null;
    }) };
    // Fresh per visit: a page that renews or edits must not read an old copy for long.
    const held = pending;
    setTimeout(() => { if (pending === held) pending = null; }, 5000);
  }
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  return pending.user as Promise<any>;
}

export async function requireSessionUser(redirectTo = '/profile') {
  const user = await getSessionUser();
  if (!user) throw new Navigation(`/auth?redirect=${encodeURIComponent(redirectTo)}`);
  return user;
}
