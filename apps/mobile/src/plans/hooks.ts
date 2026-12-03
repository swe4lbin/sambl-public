/*
 * React bindings for the Plans area: a home from the route's `home`
 * parameter, views kept fresh while a screen shows them, and actions that
 * show their own state ("Accepting…", the refusal's text) until the stream
 * brings the change.
 */
import { useLocalSearchParams } from 'expo-router';
import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';

import { ApiError } from '@/api/client';
import { useStoredPref } from '@/chat/hooks';
import { useHomes } from '@/homes';
import type { Home } from '@/homes/store';
import type { HomeSync } from '@/sync/home-sync';
import { useHomeSync, useSyncManager } from '@/sync/react';
import { kv as appKv, type KeyValue } from '@/storage/kv';
import type { Command } from '@/wire/command';
import { NONE_COLLAPSED, parseCollapsed, PLANS_COLLAPSED_KEY, toggleCollapsed } from './collapse';

/** The home a pushed screen is about: its `home` parameter, else the active home. */
export function useRouteHome<P extends Record<string, string | undefined>>(): { params: P; home: Home | null; sync: HomeSync | null; homes: readonly Home[] } {
  const params = useLocalSearchParams() as P;
  const { homes, activeId } = useHomes();
  const home = homes.find((h) => h.id === (params.home ?? activeId)) ?? null;
  const sync = useHomeSync(home?.id);
  return { params, home, sync, homes };
}

/** Keeps the view at `path` fresh on one home while the component is mounted. */
export function useWatchView(sync: HomeSync | null, path: string | null) {
  useEffect(() => {
    if (!sync || !path) return;
    return sync.watchView(path);
  }, [sync, path]);
}

const noSubscribe = () => () => {};
const zero = () => 0;

/** Keeps the view at `path` fresh on every home while mounted (the check list). */
export function useWatchViewEverywhere(path: string) {
  const manager = useSyncManager();
  // Homes paired or unpaired meanwhile get their watch too.
  const version = useSyncExternalStore(manager?.subscribe ?? noSubscribe, manager?.getVersion ?? zero, manager?.getVersion ?? zero);
  useEffect(() => {
    if (!manager) return;
    const stops = manager.all().map((sync) => sync.watchView(path));
    return () => {
      for (const stop of stops) stop();
    };
  }, [manager, path, version]);
}

export interface ActionState {
  /** The key of the action on its way. */
  busy: string | null;
  /** The last refusal, by action key. */
  errors: Record<string, string>;
  run: (key: string, command: Command) => Promise<boolean>;
}

/** One action at a time per screen; a refusal stays next to its button until the next try. */
export function useActions(sync: HomeSync | null): ActionState {
  const [busy, setBusy] = useState<string | null>(null);
  const [errors, setErrors] = useState<Record<string, string>>({});
  const mounted = useRef(true);
  useEffect(
    () => () => {
      mounted.current = false;
    },
    [],
  );
  const run = useCallback(
    async (key: string, command: Command) => {
      if (!sync) return false;
      setBusy(key);
      setErrors((prev) => (key in prev ? Object.fromEntries(Object.entries(prev).filter(([k]) => k !== key)) : prev));
      try {
        await sync.run(command);
        return true;
      } catch (e) {
        const text = e instanceof ApiError || e instanceof Error ? e.message : String(e);
        if (mounted.current) setErrors((prev) => ({ ...prev, [key]: text }));
        return false;
      } finally {
        if (mounted.current) setBusy((b) => (b === key ? null : b));
      }
    },
    [sync],
  );
  return { busy, errors, run };
}

/**
 * The Plans tab's folded workspace sections, kept on the phone across restarts (none folded the
 * first time), and a toggle that keeps its identity, so a tap re-renders only the sections it folds.
 */
export function useCollapsedSections(store: KeyValue = appKv): [ReadonlySet<string>, (key: string) => void] {
  const [stored, setStored] = useStoredPref(PLANS_COLLAPSED_KEY, NONE_COLLAPSED, store);
  const current = useRef(stored);
  current.current = stored;
  const toggle = useCallback(
    (key: string) => {
      current.current = toggleCollapsed(current.current, key);
      setStored(current.current);
    },
    [setStored],
  );
  return [useMemo(() => parseCollapsed(stored), [stored]), toggle];
}
