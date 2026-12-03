/*
 * The web app's "Open in the app" link (docs/mobile/notifications.md):
 * `sambl://brief/<id>?origin=<the web app's address>&web_device=<its device id>`. Expo Router
 * opens it on `/brief/<id>`; the origin picks the paired home, and the web device id is the web
 * app on this same phone, whose Web Push the daemon then holds back while the app is in front.
 */
import { normalizeBase } from '@/api/client';
import type { Home } from '@/homes/store';

export interface BriefLinkParams {
  /** The app's own home id (the app's links and the banner use it). */
  home?: string;
  /** The web app's address (its links use it: the web app knows no app home ids). */
  origin?: string;
}

/**
 * The home a brief link names: by id, else by the web app's address, else the active home when the
 * link names neither. Null when it names a home this phone is not paired with.
 */
export function homeForBriefLink(homes: readonly Home[], activeId: string | null, params: BriefLinkParams): Home | null {
  if (params.home) return homes.find((h) => h.id === params.home) ?? null;
  if (params.origin) {
    const origin = originOf(params.origin);
    return origin ? (homes.find((h) => normalizeBase(h.baseUrl) === origin) ?? null) : null;
  }
  return homes.find((h) => h.id === activeId) ?? null;
}

function originOf(raw: string): string | null {
  try {
    const url = new URL(raw);
    return url.protocol === 'https:' || url.protocol === 'http:' ? normalizeBase(url.origin) : null;
  } catch {
    return null;
  }
}

/** A device id as the daemon makes them; anything else in a link is ignored. */
export function webDeviceParam(raw: string | string[] | undefined): string | null {
  const value = Array.isArray(raw) ? raw[0] : raw;
  return value && /^[\w.-]{1,80}$/.test(value) ? value : null;
}
