/*
 * Recent terminals (app-design, "Agents list"): the panes this phone opened
 * last, newest first, kept on the device so the Agents tab can offer them in
 * one tap. Only ids: what each one is comes from the home's live agents, and
 * a pane whose agent has gone is not shown.
 */
import { useEffect, useSyncExternalStore } from 'react';

import { kv as deviceKv, type KeyValue } from '@/storage/kv';
import type { AppAgentCard } from '@/wire/app';

export const RECENT_KEY = 'sambl.recent-terminals.v1';
/** Kept on the device; the row shows the live ones among them. */
export const RECENT_KEPT = 12;

export interface RecentPane {
  homeId: string;
  paneId: string;
  at: number;
}

export class RecentTerminals {
  private items: RecentPane[] = [];
  private loaded: Promise<void> | null = null;
  private listeners = new Set<() => void>();

  constructor(private readonly kv: KeyValue = deviceKv) {}

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  };

  getState = (): readonly RecentPane[] => this.items;

  load(): Promise<void> {
    this.loaded ??= this.kv
      .get(RECENT_KEY)
      .then((raw) => {
        const parsed: unknown = raw ? JSON.parse(raw) : [];
        // Opened meanwhile (before the read finished) stays first.
        if (Array.isArray(parsed)) this.items = merge(this.items, parsed.filter(isRecent));
        this.emit();
      })
      .catch(() => {});
    return this.loaded;
  }

  /** The terminal of `paneId` on `homeId` was opened now. */
  opened(homeId: string, paneId: string, at = Date.now()) {
    this.items = merge([{ homeId, paneId, at }], this.items);
    this.emit();
    void this.kv.set(RECENT_KEY, JSON.stringify(this.items)).catch(() => {});
  }

  private emit() {
    for (const l of this.listeners) l();
  }
}

const isRecent = (x: unknown): x is RecentPane =>
  !!x && typeof (x as RecentPane).homeId === 'string' && typeof (x as RecentPane).paneId === 'string' && typeof (x as RecentPane).at === 'number';

function merge(first: readonly RecentPane[], then: readonly RecentPane[]): RecentPane[] {
  const seen = new Set<string>();
  const out: RecentPane[] = [];
  for (const r of [...first, ...then]) {
    const key = `${r.homeId}|${r.paneId}`;
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(r);
  }
  return out.slice(0, RECENT_KEPT);
}

export interface RecentTerminal {
  key: string;
  homeId: string;
  paneId: string;
  /** The agent's pane title. */
  title: string;
  /** Its plan, and its home when several are paired. */
  detail: string;
  sleeping: boolean;
}

/** The recent panes whose agent is still live, at most `max`, with what each one is. */
export function liveRecent(recent: readonly RecentPane[], agentsByHome: ReadonlyMap<string, { homeName: string; agents: readonly AppAgentCard[] }>, max = 6): RecentTerminal[] {
  const several = agentsByHome.size > 1;
  const out: RecentTerminal[] = [];
  for (const r of recent) {
    const home = agentsByHome.get(r.homeId);
    const agent = home?.agents.find((a) => a.pane_id === r.paneId);
    if (!home || !agent) continue;
    out.push({
      key: `${r.homeId}|${r.paneId}`,
      homeId: r.homeId,
      paneId: r.paneId,
      title: agent.title || agent.role,
      detail: [agent.run_title, several ? home.homeName : null].filter(Boolean).join(' · '),
      sleeping: !!agent.sleeping,
    });
    if (out.length >= max) break;
  }
  return out;
}

/** The app's one list, on the device's storage. */
export const recentTerminals = new RecentTerminals();

export function useRecentTerminals(store: RecentTerminals = recentTerminals): readonly RecentPane[] {
  useEffect(() => void store.load(), [store]);
  return useSyncExternalStore(store.subscribe, store.getState, store.getState);
}
