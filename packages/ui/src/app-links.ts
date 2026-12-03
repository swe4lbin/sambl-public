/**
 * The Sambl iPhone app on the same phone (docs/mobile/notifications.md). On the free install path
 * the app gets no push, so the phone hears about briefs from this web app's Web Push. With "This
 * phone has the Sambl app" on (this phone's choice, kept in localStorage):
 * - brief cards offer "Open in the app": `sambl://brief/<id>?origin=<this address>&web_device=<this
 *   device>`. The app opens the brief on the home with this address and remembers this device as
 *   the web app on its phone, so while the app is in front the daemon holds this device's push back
 *   (not notified twice);
 * - the service worker (public/sw.js) also tries that link on a notification tap, after handing the
 *   brief to this web app as before. iOS opens the Home Screen web app on a Web Push tap, so the
 *   card's link is the dependable way into the app.
 */
import { create } from 'zustand';
import { useDevice } from './remote';

const KEY = 'sambl.appLinks';

function stored(): boolean {
  try {
    return typeof localStorage !== 'undefined' && localStorage.getItem(KEY) === '1';
  } catch {
    return false;
  }
}

export const useAppLinks = create<{ on: boolean }>(() => ({ on: stored() }));

/** Whether this browser is on an iPhone or iPad, where the app exists. */
export function isIos(nav: Pick<Navigator, 'userAgent' | 'maxTouchPoints'> = navigator): boolean {
  return /iPhone|iPad|iPod/.test(nav.userAgent) || (/Macintosh/.test(nav.userAgent) && nav.maxTouchPoints > 1);
}

/** The app's link to a brief, naming this web app's address and, when paired, its device. */
export function appBriefLink(briefId: string, origin: string, webDeviceId: string | null): string {
  const query = new URLSearchParams({ origin });
  if (webDeviceId) query.set('web_device', webDeviceId);
  return `sambl://brief/${encodeURIComponent(briefId)}?${query.toString()}`;
}

/** The link for a brief card, or null while app links are off. */
export function useAppBriefLink(briefId: string): string | null {
  const on = useAppLinks((s) => s.on);
  const deviceId = useDevice((s) => s.deviceId);
  if (!on || typeof location === 'undefined') return null;
  return appBriefLink(briefId, location.origin, deviceId);
}

/** Turn app links on or off for this phone; the service worker is told too. */
export function setAppLinks(on: boolean): void {
  try {
    if (on) localStorage.setItem(KEY, '1');
    else localStorage.removeItem(KEY);
  } catch {
    // Private mode: on for this visit only.
  }
  useAppLinks.setState({ on });
  tellServiceWorker();
}

/** Hand the service worker the current choice (it keeps it for notification taps). */
export function tellServiceWorker(): void {
  if (typeof navigator === 'undefined' || !('serviceWorker' in navigator) || typeof location === 'undefined') return;
  const message = { type: 'sambl-app-links', on: useAppLinks.getState().on, origin: location.origin, webDevice: useDevice.getState().deviceId };
  navigator.serviceWorker.ready.then((registration) => registration.active?.postMessage(message)).catch(() => {});
}

/** On a paired phone's page: keep the service worker's copy current (the device id comes with whoami). Returns a stop. */
export function syncAppLinks(): () => void {
  if (useAppLinks.getState().on) tellServiceWorker();
  return useDevice.subscribe((state, previous) => {
    if (state.deviceId !== previous.deviceId && useAppLinks.getState().on) tellServiceWorker();
  });
}
