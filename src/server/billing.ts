import { api } from './api';
// eslint-disable-next-line @typescript-eslint/no-explicit-any
export const loadBillingPlans = ({ platform }: { platform: string }) => api<any>(`/api/v3/billing/plans?platform=${platform}`);
