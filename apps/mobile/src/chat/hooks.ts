/*
 * React bindings for Chat: every home's state at once (Chat lists the
 * conversations of all homes), the list and its unread total, a draft per
 * conversation kept on the phone, and the pinned-to-bottom scroll rule.
 */
import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';

import { useHomes } from '@/homes';
import type { SyncManager } from '@/sync/manager';
import { kv as appKv, type KeyValue } from '@/storage/kv';
import { useSyncManager } from '@/sync/react';
import type { SyncState } from '@/sync/types';
import { ALL_CHATS, chatList, chatPlanFilters, chatTabLists, shownChatFilter, totalUnread, type ChatListEntry, type ChatPlanFilter, type HomeChat, type ThreadItem } from './model';

/** Calls `listener` on any change of any home's engine, and when homes come and go. */
export function subscribeAll(manager: SyncManager | null, listener: () => void): () => void {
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
}

/** Every paired home's sync state with its name; a new array only when a state or a name changed. */
export function useHomeChats(): HomeChat[] {
  const manager = useSyncManager();
  const { homes } = useHomes();
  const subscribe = useCallback((listener: () => void) => subscribeAll(manager, listener), [manager]);
  const cache = useRef<{ states: SyncState[]; homes: unknown; value: HomeChat[] } | null>(null);
  const get = () => {
    const states = manager ? manager.all().map((s) => s.getState()) : [];
    const prev = cache.current;
    if (prev && prev.homes === homes && prev.states.length === states.length && prev.states.every((s, i) => s === states[i])) return prev.value;
    const names = new Map(homes.map((h) => [h.id, h.name]));
    // In the homes list's order.
    const order = new Map(homes.map((h, i) => [h.id, i]));
    const value = states
      .map((state) => ({ homeId: state.homeId, homeName: names.get(state.homeId) ?? state.homeId, state }))
      .sort((a, b) => (order.get(a.homeId) ?? 0) - (order.get(b.homeId) ?? 0));
    cache.current = { states, homes, value };
    return value;
  };
  return useSyncExternalStore(subscribe, get, get);
}

/** The conversation list of every home, and its unread total (the Chat tab's badge). */
export function useChatList(): { entries: ChatListEntry[]; unread: number; homes: number } {
  const homes = useHomeChats();
  return useMemo(() => {
    const entries = chatList(homes);
    return { entries, unread: totalUnread(entries), homes: homes.length };
  }, [homes]);
}

/** Where the Chat tab's plan filter is kept on the phone, across restarts. */
export const CHAT_FILTER_KEY = 'sambl.view.chat-filter';

/** A view preference kept on the phone: `fallback` until the stored value loads; setting it stores it. */
export function useStoredPref(key: string, fallback: string, store: KeyValue = appKv): [string, (next: string) => void] {
  const [value, setValue] = useState(fallback);
  // A choice made before the stored value arrived wins over it.
  const chosen = useRef(false);
  useEffect(() => {
    let live = true;
    store
      .get(key)
      .then((stored) => {
        if (live && stored !== null && !chosen.current) setValue(stored);
      })
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [key, store]);
  const set = useCallback(
    (next: string) => {
      chosen.current = true;
      setValue(next);
      void store.set(key, next).catch(() => {});
    },
    [key, store],
  );
  return [value, set];
}

/**
 * The Chat tab's list under its plan filter (kept across restarts): the plans to pick from, the
 * filter in effect (All while the stored plan is not listed), the Coordinators pinned on top under
 * any filter, the other conversations it shows and the unread replies of all of them.
 */
export function useFilteredChatList(store: KeyValue = appKv): {
  coordinators: ChatListEntry[];
  entries: ChatListEntry[];
  filters: ChatPlanFilter[];
  filter: string;
  setFilter: (next: string) => void;
  homes: number;
  allUnread: number;
} {
  const homes = useHomeChats();
  const [stored, setFilter] = useStoredPref(CHAT_FILTER_KEY, ALL_CHATS, store);
  return useMemo(() => {
    const all = chatList(homes);
    const filters = chatPlanFilters(homes, all);
    const filter = shownChatFilter(filters, stored);
    const { coordinators, conversations } = chatTabLists(all, homes, filter);
    return { coordinators, entries: conversations, filters, filter, setFilter, homes: homes.length, allUnread: totalUnread(all) };
  }, [homes, stored, setFilter]);
}

/**
 * Unread replies across every home (the Chat tab's badge). A number snapshot: the tab bar
 * re-renders only when the count changes, not on every stream event.
 */
export function useChatUnread(): number {
  const manager = useSyncManager();
  const subscribe = useCallback((listener: () => void) => subscribeAll(manager, listener), [manager]);
  const get = () => (manager ? totalUnread(chatList(manager.all().map((sync) => ({ homeId: sync.getState().homeId, homeName: '', state: sync.getState() })))) : 0);
  return useSyncExternalStore(subscribe, get, get);
}

export const draftKey = (homeId: string, runId: string) => `sambl.draft.${homeId}.${runId}`;
const DRAFT_SAVE_MS = 300;

/** The composer's text, kept per conversation on the phone. */
export function useDraft(homeId: string, runId: string, store: KeyValue = appKv): [string, (text: string) => void, () => void] {
  const [text, setText] = useState('');
  const key = draftKey(homeId, runId);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const touched = useRef(false);
  useEffect(() => {
    let live = true;
    touched.current = false;
    void store.get(key).then((saved) => {
      // Typing before the draft loaded wins.
      if (live && saved && !touched.current) setText(saved);
    }, () => {});
    return () => {
      live = false;
    };
  }, [key, store]);
  const save = useCallback(
    (next: string) => {
      clearTimeout(timer.current);
      timer.current = setTimeout(() => void (next ? store.set(key, next) : store.remove(key)).catch(() => {}), DRAFT_SAVE_MS);
    },
    [key, store],
  );
  useEffect(() => () => clearTimeout(timer.current), []);
  const change = useCallback(
    (next: string) => {
      touched.current = true;
      setText(next);
      save(next);
    },
    [save],
  );
  const clear = useCallback(() => {
    touched.current = true;
    setText('');
    clearTimeout(timer.current);
    void store.remove(key).catch(() => {});
  }, [key, store]);
  return [text, change, clear];
}

// ------------------------------------------------------------ pinned to the bottom

/** Within this many points of the newest line counts as at the bottom. */
export const PIN_SLOP = 48;

export interface Pin {
  /** At the bottom: new lines keep it there. */
  pinned: boolean;
  /** The newest line's time when the user scrolled away: lines after it are "new". */
  leftAt: number | null;
}

export const PINNED: Pin = { pinned: true, leftAt: null };

/**
 * The scroll position changed. `offset` is the distance from the newest line (the thread is an
 * inverted list: 0 is the bottom). Leaving the bottom remembers the newest line's time.
 */
export function pinAfterScroll(pin: Pin, offset: number, newestAt: number): Pin {
  if (offset <= PIN_SLOP) return pin.pinned ? pin : PINNED;
  if (!pin.pinned) return pin;
  return { pinned: false, leftAt: newestAt };
}

/** Lines that arrived while the user was scrolled up: the "↓ 2 new" pill. */
export function newWhileAway(pin: Pin, items: readonly ThreadItem[]): number {
  if (pin.pinned || pin.leftAt === null) return 0;
  const since = pin.leftAt;
  return items.filter((it) => it.kind === 'line' && it.side === 'agent' && it.at > since).length;
}

/** The newest line's identity: when it changes while pinned, the list goes to the bottom. */
export function newestKey(items: readonly ThreadItem[]): string | null {
  for (let i = items.length - 1; i >= 0; i -= 1) {
    const it = items[i]!;
    if (it.kind === 'line' || it.kind === 'brief' || it.kind === 'working') return it.key;
  }
  return null;
}
