/**
 * The page header's DJ Studio button is drawn by pages that come from the network, so it is gone
 * when the connection is. On the desktop the same button lives in the window's own top bar
 * (src/window-chrome.tsx), where it is always there.
 */
export default function DjStudioHeaderCta() { return null; }
