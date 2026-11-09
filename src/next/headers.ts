import Cookies from 'js-cookie';

/** Pages that read the request's cookies on the web read the app's saved values here. */
export const cookies = async () => ({
  get: (name: string) => { const value = Cookies.get(name); return value === undefined ? undefined : { name, value }; },
});
export const headers = async () => new Headers();
