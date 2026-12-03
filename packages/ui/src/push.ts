/**
 * Phone push (docs/remote-access.md): a paired phone subscribes its service
 * worker (public/sw.js) with the daemon's VAPID key and hands the
 * subscription to the daemon, which pushes briefs that need the user while
 * the app is closed. While the app is in front it says so (push-presence),
 * and the daemon holds pushes back. A notification tap focuses the open app
 * with a `sambl-open` message instead of reloading it.
 */
import { syncAppLinks } from './app-links';
import { daemonBase, postCmd } from './daemon';
import { briefIdFromPath } from './deep-links';
import { isRemoteUi, useDevice } from './remote';
import { usePool } from './store';

/** How often a visible app repeats that it is in front (the daemon forgets it after 90 s). */
export const PRESENCE_EVERY_MS = 60_000;

/**
 * What this browser can do: push works, the user blocked it, an iPhone that
 * must add the app to its Home Screen first, or no Web Push at all.
 */
export type PushSupport = 'ready' | 'denied' | 'install' | 'unsupported';

export function pushSupport(env: { navigator: Navigator; window: Window & typeof globalThis } = { navigator, window }): PushSupport {
  const { navigator: nav, window: win } = env;
  const ios = /iPhone|iPad|iPod/.test(nav.userAgent);
  const standalone = win.matchMedia?.('(display-mode: standalone)').matches || (nav as Navigator & { standalone?: boolean }).standalone === true;
  if (!('serviceWorker' in nav) || !('PushManager' in win) || !('Notification' in win)) return ios && !standalone ? 'install' : 'unsupported';
  if (win.Notification.permission === 'denied') return 'denied';
  return 'ready';
}

/** The VAPID key as `applicationServerKey` wants it. */
export function base64UrlToBytes(text: string): Uint8Array<ArrayBuffer> {
  const base64 = text.replace(/-/g, '+').replace(/_/g, '/').padEnd(Math.ceil(text.length / 4) * 4, '=');
  const raw = atob(base64);
  const bytes = new Uint8Array(new ArrayBuffer(raw.length));
  for (let i = 0; i < raw.length; i += 1) bytes[i] = raw.charCodeAt(i);
  return bytes;
}

/** Turn notifications on for this device: permission, a subscription, and the daemon told. */
export async function enablePush(): Promise<void> {
  const key = useDevice.getState().vapidKey;
  if (!key) throw new Error('Sambl did not offer a push key; update the daemon and reload.');
  const permission = await Notification.requestPermission();
  if (permission !== 'granted') throw new Error('Notifications are blocked for Sambl in this browser\'s settings.');
  const registration = await navigator.serviceWorker.ready;
  // A subscription the daemon dropped (the push service forgot it) is replaced.
  const existing = await registration.pushManager.getSubscription();
  if (existing && useDevice.getState().pushEnabled == null) await existing.unsubscribe().catch(() => false);
  const subscription = (useDevice.getState().pushEnabled == null ? null : existing)
    ?? await registration.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: base64UrlToBytes(key) });
  const json = subscription.toJSON();
  if (!json.endpoint || !json.keys?.p256dh || !json.keys.auth) throw new Error('The browser gave an incomplete push subscription.');
  await postCmd(daemonBase(), {
    kind: 'push-subscribe',
    subscription: { endpoint: json.endpoint, p256dh: json.keys.p256dh, auth: json.keys.auth },
    tz_offset_minutes: new Date().getTimezoneOffset(),
  });
  useDevice.setState({ pushEnabled: true });
}

/** On or off for a device that is subscribed already. */
export async function setPushEnabled(enabled: boolean): Promise<void> {
  await postCmd(daemonBase(), { kind: 'push-set-enabled', enabled });
  useDevice.setState({ pushEnabled: enabled });
}

export async function sendTestPush(): Promise<void> {
  await postCmd(daemonBase(), { kind: 'push-test' });
}

/** Tell the daemon whether the app is in front, now and every minute while it is. Returns a stop. */
export function startPushPresence(doc: Document = document): () => void {
  const tell = () => {
    if (!useDevice.getState().deviceId) return;
    const foreground = doc.visibilityState === 'visible';
    // keepalive: "in the background" is sent as the app goes away, and must outlive the page.
    postCmd(daemonBase(), { kind: 'push-presence', foreground, tz_offset_minutes: new Date().getTimezoneOffset() }, { keepalive: true }).catch(() => {
      // Offline: the daemon's foreground mark runs out by itself.
    });
  };
  tell();
  doc.addEventListener('visibilitychange', tell);
  const timer = setInterval(() => { if (doc.visibilityState === 'visible') tell(); }, PRESENCE_EVERY_MS);
  return () => {
    doc.removeEventListener('visibilitychange', tell);
    clearInterval(timer);
  };
}

/** A notification tap in an app already open: open the brief it names in place. */
export function listenForNotificationLinks(): () => void {
  if (typeof navigator === 'undefined' || !('serviceWorker' in navigator)) return () => {};
  const onMessage = (event: MessageEvent) => {
    const data: unknown = event.data;
    if (!data || typeof data !== 'object' || (data as { type?: unknown }).type !== 'sambl-open') return;
    const url = (data as { url?: unknown }).url;
    const briefId = typeof url === 'string' ? briefIdFromPath(new URL(url, location.origin).pathname) : null;
    if (briefId) usePool.getState().focusBrief(briefId);
  };
  navigator.serviceWorker.addEventListener('message', onMessage);
  return () => navigator.serviceWorker.removeEventListener('message', onMessage);
}

/** On a paired phone's page: presence, notification links and the app-links choice for the worker. Returns a stop. */
export function startPhonePush(): (() => void) | undefined {
  if (typeof document === 'undefined' || !isRemoteUi()) return undefined;
  const stops = [startPushPresence(), listenForNotificationLinks(), syncAppLinks()];
  return () => stops.forEach((stop) => stop());
}
