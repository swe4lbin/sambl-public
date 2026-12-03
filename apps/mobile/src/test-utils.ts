// Test helpers: a scripted fetch and in-memory storage.
import type { Fetch } from '@/api/client';
import type { KeyValue } from '@/storage/kv';
import type { Secrets } from '@/storage/secrets';
import { HomesStore } from '@/homes/store';

export interface Call {
  url: string;
  init: RequestInit;
  headers: Record<string, string>;
}

type Route = (call: Call) => Response | Promise<Response>;

export const json = (status: number, body: unknown) =>
  new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });

/** A fetch answering by `METHOD path` (path without the origin, query included); records every call. */
export function fakeFetch(routes: Record<string, Route>): Fetch & { calls: Call[] } {
  const calls: Call[] = [];
  const fn = (async (url: string, init: RequestInit = {}) => {
    const headers = Object.fromEntries(Object.entries((init.headers ?? {}) as Record<string, string>).map(([k, v]) => [k.toLowerCase(), v]));
    const call = { url, init, headers };
    calls.push(call);
    const { pathname, search } = new URL(url);
    const route = routes[`${init.method ?? 'GET'} ${pathname}${search}`];
    if (!route) throw new TypeError(`Network request failed: ${url}`);
    return route(call);
  }) as Fetch & { calls: Call[] };
  fn.calls = calls;
  return fn;
}

export function memoryKv(): KeyValue & { data: Map<string, string> } {
  const data = new Map<string, string>();
  return { data, get: async (k) => data.get(k) ?? null, set: async (k, v) => void data.set(k, v), remove: async (k) => void data.delete(k) };
}

export function memorySecrets(): Secrets & { data: Map<string, string> } {
  const data = new Map<string, string>();
  return { data, get: async (k) => data.get(k) ?? null, set: async (k, v) => void data.set(k, v), remove: async (k) => void data.delete(k) };
}

export function memoryStore() {
  const kv = memoryKv();
  const secrets = memorySecrets();
  let n = 0;
  const store = new HomesStore({ kv, secrets, now: () => 1_700_000_000_000, newId: () => `home-${++n}` });
  return { store, kv, secrets };
}
