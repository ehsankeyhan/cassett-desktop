import Cookies from 'js-cookie';

/** The web's own API routes, called the way its mobile clients call them: with the token. */
export async function api<T>(path: string, init: RequestInit = {}): Promise<T | null> {
  const token = Cookies.get('token');
  const headers = new Headers(init.headers);
  if (token) headers.set('authorization', token);
  if (init.body) headers.set('content-type', 'application/json');
  const response = await fetch(path, { ...init, headers });
  return response.ok ? response.json() as Promise<T> : null;
}

export type ApiAnswer<T> =
  | { kind: 'ok'; body: T }
  | { kind: 'rejected' }
  | { kind: 'unavailable' };

/**
 * Same call, but says *why* it failed: the server turning the token down is not the same as
 * the server (or the network) not answering. Mirrors the native apps' `isRejectedSession`.
 */
export async function apiAnswer<T>(path: string): Promise<ApiAnswer<T>> {
  const token = Cookies.get('token');
  const headers = new Headers();
  if (token) headers.set('authorization', token);
  let response: Response;
  try { response = await fetch(path, { headers }); } catch { return { kind: 'unavailable' }; }
  if (response.ok) {
    try { return { kind: 'ok', body: await response.json() as T }; } catch { return { kind: 'unavailable' }; }
  }
  const error = await response.json().then((b: { error?: unknown }) => b?.error, () => undefined);
  return isRejectedSession(response.status, typeof error === 'string' ? error : undefined)
    ? { kind: 'rejected' }
    : { kind: 'unavailable' };
}

export function isRejectedSession(status: number, error: string | undefined): boolean {
  return status === 401
    || (status === 400 && error === 'Invalid token')
    || (status === 404 && error === 'User not found');
}
