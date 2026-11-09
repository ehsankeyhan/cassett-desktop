import { api } from './api';
// eslint-disable-next-line @typescript-eslint/no-explicit-any
export const getCassettPodcast = (id: number) => api<any>(`/api/v3/podcast/${id}`);
export const rewriteRjImageUrlsForV3 = <T,>(value: T) => value;
