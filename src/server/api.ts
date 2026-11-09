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
