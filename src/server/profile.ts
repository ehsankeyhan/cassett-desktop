import { api } from './api';

export const profileSelect = {};

export async function getUserTransactions() {
  const body = await api<{ transactions: { date: string }[] }>('/api/user/transactions');
  return (body?.transactions ?? []).map(row => ({ ...row, date: new Date(row.date) }));
}
