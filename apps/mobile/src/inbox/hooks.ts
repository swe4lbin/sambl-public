/*
 * The Inbox across every paired home (app-design, "Homes": Inbox merges every home's items): one
 * Needs-you list, each card answered through its own home, and one badge. Built on Chat's
 * every-home subscription (`useHomeChats`).
 */
import { useCallback, useMemo, useRef, useSyncExternalStore } from 'react';

import { useHomeChats } from '@/chat/hooks';
import { useSyncManager } from '@/sync/react';
import type { SyncState } from '@/sync/types';
import { badge, badgeAcross, inboxItemsAcross, type HomeInboxItem } from './order';
import { sameJson, shownBriefs, updatesIds } from './select';

export interface InboxHome {
  homeId: string;
  homeName: string;
  state: SyncState;
}

/** Every home's state, in the homes list's order. */
export const useInboxHomes = (): InboxHome[] => useHomeChats();

/** The merged Needs-you list; a new array only when it changed. `now` re-checks "Later". */
export function useInboxItems(homes: readonly InboxHome[], now: number): HomeInboxItem[] {
  const last = useRef<HomeInboxItem[]>([]);
  return useMemo(() => {
    const next = inboxItemsAcross(homes.map((h) => ({ homeId: h.homeId, briefs: shownBriefs(h.state, now) })));
    if (sameJson(next, last.current)) return last.current;
    last.current = next;
    return next;
  }, [homes, now]);
}

/** Updates (fyi briefs and what left the inbox) of every home. */
export const updatesCountAcross = (homes: readonly InboxHome[]) => homes.reduce((n, h) => n + updatesIds(h.state).length + h.state.departed.length, 0);

/**
 * The Inbox tab's badge across every home: open briefs that need the user, amber when any blocks.
 * A string snapshot, so the tab bar re-renders only when the badge changes.
 */
export function useInboxBadge(): { count: number; blocking: boolean } {
  const manager = useSyncManager();
  const subscribe = useCallback((listener: () => void) => {
    if (!manager) return () => {};
    let unsubs: (() => void)[] = [];
    const follow = () => {
      for (const u of unsubs) u();
      unsubs = manager.all().map((sync) => sync.subscribe(listener));
    };
    follow();
    const off = manager.subscribe(() => {
      follow();
      listener();
    });
    return () => {
      off();
      for (const u of unsubs) u();
    };
  }, [manager]);
  const get = () => {
    if (!manager) return '0:0';
    const b = badgeAcross(manager.all().map((sync) => badge(shownBriefs(sync.getState()))));
    return `${b.count}:${b.blocking ? 1 : 0}`;
  };
  const key = useSyncExternalStore(subscribe, get, get);
  const [count, blocking] = key.split(':');
  return { count: Number(count), blocking: blocking === '1' };
}
