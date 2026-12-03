/*
 * What the user scans or pastes to pair (app-design, "Pairing"): the link
 * `sambl remote pair` and the desktop's Remote access panel show,
 * `<public address>/?pair=<code>`, the app's own deep link
 * `sambl://pair?url=<address>&code=<code>`, or a bare code typed next to an
 * address. Codes are 8 characters of `ABCDEFGHJKMNPQRSTUVWXYZ23456789`
 * (packages/daemon/src/remote.rs); the daemon compares them ignoring case.
 */
import { normalizeBase } from '@/api/client';

export interface PairTarget {
  /** The home's public address (origin, no trailing slash); absent for a bare code. */
  baseUrl?: string;
  code: string;
}

const CODE = /^[A-HJKMNP-Z2-9]{8}$/;

/** A pairing code as the daemon writes it, or null when it cannot be one. */
export function normalizeCode(raw: string): string | null {
  const code = raw.replace(/[\s-]/g, '').toUpperCase();
  return CODE.test(code) ? code : null;
}

/**
 * An address the user typed: adds https:// when no scheme is given (every
 * home is a `tailscale serve` HTTPS name) and keeps only the origin.
 */
export function normalizeAddress(raw: string): string | null {
  const text = raw.trim();
  if (!text) return null;
  const withScheme = /^[a-z][a-z0-9+.-]*:\/\//i.test(text) ? text : `https://${text}`;
  try {
    const url = new URL(withScheme);
    if (url.protocol !== 'https:' && url.protocol !== 'http:') return null;
    if (!url.hostname) return null;
    return normalizeBase(url.origin);
  } catch {
    return null;
  }
}

/** Parse a scanned or pasted link (or a bare code); null when it is neither. */
export function parsePairInput(raw: string): PairTarget | null {
  const text = raw.trim();
  if (!text) return null;
  const bare = normalizeCode(text);
  if (bare) return { code: bare };
  let url: URL;
  try {
    url = new URL(text);
  } catch {
    return null;
  }
  if (url.protocol === 'sambl:') {
    const address = url.searchParams.get('url');
    const code = normalizeCode(url.searchParams.get('code') ?? url.searchParams.get('pair') ?? '');
    if (!code) return null;
    const baseUrl = address ? normalizeAddress(address) : null;
    return baseUrl ? { baseUrl, code } : { code };
  }
  if (url.protocol !== 'https:' && url.protocol !== 'http:') return null;
  const code = normalizeCode(url.searchParams.get('pair') ?? '');
  if (!code) return null;
  return { baseUrl: normalizeBase(url.origin), code };
}

/** A default name for a home: the first label of its host ("desk" for desk.example.ts.net). */
export function defaultHomeName(baseUrl: string): string {
  try {
    const host = new URL(baseUrl).hostname;
    if (/^[\d.]+$/.test(host) || host.includes(':')) return host;
    const first = host.split('.')[0] ?? host;
    return first ? first.charAt(0).toUpperCase() + first.slice(1) : host;
  } catch {
    return baseUrl;
  }
}
