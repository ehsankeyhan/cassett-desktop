import { invoke } from '@tauri-apps/api/core';
import { createContext, useContext, useEffect, useMemo, useState, type ReactNode } from 'react';
import type { NotificationStatus } from '@/lib/notifications/notification-state';
import { useToast } from '@/lib/context/toastContext';
import { subscribeInbox, setInboxEnabled, inboxEnabled, unregisterInbox } from './inbox';

/** The web's notification context, on the system's notifications and the INBOX route. */
type Value = {
  status: NotificationStatus; error: string | null; errorCode: null; errorOperation: null;
  enableNotifications: () => Promise<void>; disableNotifications: () => Promise<void>; detachForLogout: () => Promise<void>;
};
const Context = createContext<Value | undefined>(undefined);

export function NotificationProvider({ children }: { children: ReactNode }) {
  const { showToast } = useToast();
  useEffect(() => subscribeInbox(({ title, body }) => {
    showToast([title, body].filter(Boolean).join(' — '), 'info', 6000);
  }), [showToast]);
  const [status, setStatus] = useState<NotificationStatus>(inboxEnabled() ? 'enabled' : 'prompt');
  const value = useMemo<Value>(() => ({
    status, error: null, errorCode: null, errorOperation: null,
    enableNotifications: async () => {
      setStatus('enabling');
      const answer = await invoke<string>('plugin:notification|request_permission').catch(() => 'denied');
      if (answer !== 'granted') { setStatus('denied'); return; }
      setInboxEnabled(true);
      setStatus('enabled');
    },
    disableNotifications: async () => {
      setStatus('disabling');
      setInboxEnabled(false);
      await unregisterInbox();
      setStatus('prompt');
    },
    detachForLogout: async () => { await unregisterInbox(); },
  }), [status]);
  return <Context.Provider value={value}>{children}</Context.Provider>;
}

export function useNotifications() {
  const value = useContext(Context);
  if (!value) throw new Error('useNotifications outside its provider');
  return value;
}
