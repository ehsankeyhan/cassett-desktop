import { Navigation } from '../next/navigation';
import { api } from './api';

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
    pending = { token, user: api<{ user: RawUser[] }>('/api/v3/user/validate').catch(() => null).then(body => {
      // A server that cannot answer says nothing about the session: use the last known profile.
      const user = body?.user?.[0] ?? remembered(token);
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
