/*
 * React bindings: the app's one SyncManager in context, and
 * `useSyncSelector`, which re-renders a component only when what it selects
 * changes (by `isEqual`, `Object.is` by default).
 */
import { createContext, useCallback, useContext, useEffect, useRef, useState, useSyncExternalStore } from 'react';

import type { HomeSync } from './home-sync';
import type { SyncManager } from './manager';
import { emptyData, type SyncState } from './types';

export const SyncContext = createContext<SyncManager | null>(null);

export const useSyncManager = () => useContext(SyncContext);

/** The engine of `homeId`, following the manager as homes come and go. */
export function useHomeSync(homeId: string | null | undefined): HomeSync | null {
  const manager = useSyncManager();
  useSyncExternalStore(manager?.subscribe ?? noSubscribe, manager?.getVersion ?? zero, manager?.getVersion ?? zero);
  return (homeId && manager?.get(homeId)) || null;
}

const noSubscribe = () => () => {};
const zero = () => 0;
const IDLE: SyncState = { homeId: '', status: 'connecting', since: 0, retryAt: null, error: null, fromCache: false, whoami: null, data: emptyData(), outbox: [], older: {}, departed: [] };

export function useSyncSelector<T>(sync: HomeSync | null, selector: (state: SyncState) => T, isEqual: (a: T, b: T) => boolean = Object.is): T {
  const last = useRef<{ state: SyncState; selector: (state: SyncState) => T; value: T } | null>(null);
  const getSnapshot = () => {
    const state = sync ? sync.getState() : IDLE;
    const prev = last.current;
    if (prev && prev.state === state && prev.selector === selector) return prev.value;
    const value = selector(state);
    if (prev && isEqual(prev.value, value)) {
      last.current = { state, selector, value: prev.value };
      return prev.value;
    }
    last.current = { state, selector, value };
    return value;
  };
  return useSyncExternalStore(sync?.subscribe ?? noSubscribe, getSnapshot, getSnapshot);
}

/** Whether the manager has read the homes and their caches (the splash waits for it). */
export function useSyncReady(manager: SyncManager | null): boolean {
  const [ready, setReady] = useState(false);
  useEffect(() => {
    let live = true;
    if (!manager) return;
    void manager.start().finally(() => live && setReady(true));
    return () => {
      live = false;
    };
  }, [manager]);
  return ready || !manager;
}

/** Re-renders every `ms` while `active` (the banner's countdown and its 2 s quiet). */
export function useTicker(active: boolean, ms = 1_000): number {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (!active) return;
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), ms);
    return () => clearInterval(timer);
  }, [active, ms]);
  return now;
}

/** Each engine's status by home id (the home pill's marks, the Homes sheet). */
export function useHomeStatuses(): Record<string, SyncState['status']> {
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
  // A string snapshot compares by value: re-renders only when a status changes.
  const key = () => (manager ? manager.all().map((s) => `${s.getState().homeId}=${s.getState().status}`).join(',') : '');
  const snapshot = useSyncExternalStore(subscribe, key, key);
  return Object.fromEntries(snapshot ? snapshot.split(',').map((pair) => pair.split('=') as [string, SyncState['status']]) : []);
}
