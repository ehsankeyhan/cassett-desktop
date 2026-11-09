import { invoke } from '@tauri-apps/api/core';
import { api } from './api';
import { getSessionUser } from './session';
import { parseProfileForm, type ProfileFormState } from '@/lib/profile/profileFormSchema';
import { pickMessages } from '@/lib/i18n/messages';
import { settingsMessages } from '@/lib/i18n/messages/settings';
import { getRequestLocale } from '@/lib/i18n/server';

/** The web's server actions, as calls to the API routes that do the same work. */
export async function updateProfileAction(_previous: ProfileFormState, formData: FormData): Promise<ProfileFormState> {
  const locale = await getRequestLocale();
  const copy = pickMessages(settingsMessages, locale).account;
  const { values, error } = parseProfileForm(formData, locale);
  if (!values) return { status: 'error', message: error ?? undefined };
  const saved = await api('/api/user/profile/update', { method: 'PUT', body: JSON.stringify(values) }).catch(() => null);
  return saved ? { status: 'success', message: copy.updated } : { status: 'error', message: copy.updateFailed };
}

export async function activatePersonalGift(giftId: string) {
  const user = await getSessionUser();
  if (!user) return { status: 'error' as const, code: 'user_not_found' };
  const list = await api<{ gifts: { id: string; code?: string }[] }>('/api/gift-code/personal');
  const code = list?.gifts.find(gift => gift.id === giftId)?.code;
  if (!code) return { status: 'error' as const, code: 'invalid_code' };
  const response = await fetch('/api/gift-code/redeem', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ code, userId: user.id, userPhoneNumber: user.phoneNumber }) });
  const body = await response.json().catch(() => ({}));
  if (!response.ok) return { status: 'error' as const, code: body.code ?? 'internal_error' };
  return { status: 'success' as const, duration: body.giftCode?.duration, expirationDate: body.newExpirationDate };
}

/** The gateway opens in the system browser: its return page belongs to the website, not the app. */
export async function startCheckoutAction(planId: string) {
  const checkout = await api<{ paymentUrl: string }>('/api/v3/billing/checkout', { method: 'POST', body: JSON.stringify({ planId, source: 'web' }) }).catch(() => null);
  if (!checkout?.paymentUrl) return { status: 'error' as const, code: 'gateway_unreachable', message: 'Could not reach the payment gateway. Please try again.' };
  await invoke('open_in_browser', { url: checkout.paymentUrl });
  return { status: 'idle' as const };
}
