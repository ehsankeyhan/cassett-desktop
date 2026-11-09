import { api } from './api';
// eslint-disable-next-line @typescript-eslint/no-explicit-any
export const getReferralSummary = () => api<any>('/api/user/referrals');
