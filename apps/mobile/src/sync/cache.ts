/*
 * The last state of each home in app storage (app-design, "What makes it
 * fast"): a cold start shows it in the first frame and resumes the stream
 * from its cursor. Cleared when the home is unpaired.
 */
import type { KeyValue } from '@/storage/kv';
import type { HomeData } from './types';

export const cacheKey = (homeId: string) => `sambl.cache.${homeId}`;
const VERSION = 1;
/** Chat pages kept per home: the most recently read conversations. */
const MAX_PAGES = 12;

interface Stored {
  v: number;
  data: HomeData;
}

export async function loadCache(kv: KeyValue, homeId: string): Promise<HomeData | null> {
  try {
    const raw = await kv.get(cacheKey(homeId));
    if (!raw) return null;
    const stored = JSON.parse(raw) as Stored;
    if (stored?.v !== VERSION || !stored.data?.reads) return null;
    return stored.data;
  } catch {
    return null;
  }
}

export async function saveCache(kv: KeyValue, homeId: string, data: HomeData): Promise<void> {
  const pages = Object.entries(data.messages)
    .sort(([, a], [, b]) => (b.at ?? 0) - (a.at ?? 0))
    .slice(0, MAX_PAGES);
  const stored: Stored = { v: VERSION, data: { ...data, messages: Object.fromEntries(pages) } };
  await kv.set(cacheKey(homeId), JSON.stringify(stored));
}

export const clearCache = (kv: KeyValue, homeId: string) => kv.remove(cacheKey(homeId));
