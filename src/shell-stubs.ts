/** Web-only things the app window has no use for: analytics and the service worker. */
import type { ReactNode } from 'react';
export const GoogleAnalytics = () => null;
export const SerwistProvider = ({ children }: { children: ReactNode }) => children;
export const revalidatePath = () => undefined;
export const revalidateTag = () => undefined;
export const connection = async () => undefined;
