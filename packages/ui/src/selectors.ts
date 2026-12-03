/**
 * selectors: derived lists computed once per snapshot, not once per render.
 *
 * `applySnapshot` keeps the previous array (and each unchanged element) when
 * a snapshot did not change it (`share`), so identities are stable across
 * stream events. Indexes here are cached on the array they read (WeakMap),
 * and `memoLast` caches on its arguments' identities: a change to one
 * attempt rebuilds the attempt indexes once, and nothing that reads only
 * messages or stages.
 */

const EMPTY: readonly never[] = Object.freeze([]);

/** Cache `fn(key)` for as long as `key` (an array or object) lives. */
export function weakMemo<K extends object, V>(fn: (key: K) => V): (key: K) => V {
  const cache = new WeakMap<K, V>();
  return (key) => {
    if (cache.has(key)) return cache.get(key)!;
    const value = fn(key);
    cache.set(key, value);
    return value;
  };
}

/** Cache the last call of `fn`, keyed by its arguments' identities. */
export function memoLast<A extends unknown[], R>(fn: (...args: A) => R): (...args: A) => R {
  let last: { args: A; value: R } | undefined;
  return (...args) => {
    if (last && last.args.length === args.length && last.args.every((arg, i) => Object.is(arg, args[i]))) return last.value;
    const value = fn(...args);
    last = { args, value };
    return value;
  };
}

type RunScoped = { run_id?: string | null };

const groupByRun = weakMemo((items: readonly RunScoped[]) => {
  const byRun = new Map<string, RunScoped[]>();
  for (const item of items) {
    if (!item.run_id) continue;
    const list = byRun.get(item.run_id);
    if (list) list.push(item);
    else byRun.set(item.run_id, [item]);
  }
  return byRun;
});

/** Items of one run (messages, attempts, artifacts), in their original order. */
export function itemsOfRun<T extends RunScoped>(items: readonly T[], runId: string): readonly T[] {
  return (groupByRun(items).get(runId) as T[] | undefined) ?? EMPTY;
}

/** How many items each run has. */
export function countByRun(items: readonly RunScoped[]): (runId: string) => number {
  const byRun = groupByRun(items);
  return (runId) => byRun.get(runId)?.length ?? 0;
}

interface AttemptRef { id: string; agent_id?: string | null }

const attemptIndex = weakMemo((attempts: readonly AttemptRef[]) => {
  const byPane = new Map<string, number[]>();
  const byAgent = new Map<string, number[]>();
  const add = (map: Map<string, number[]>, key: string, index: number) => {
    const list = map.get(key);
    if (list) list.push(index);
    else map.set(key, [index]);
  };
  attempts.forEach((attempt, index) => {
    add(byPane, `pane-${attempt.id}`, index);
    if (attempt.agent_id) add(byAgent, attempt.agent_id, index);
  });
  return { byPane, byAgent };
});

/**
 * Attempts of a pane: the worker pane named after the attempt, or the pane
 * its agent runs in. Original order, each once.
 */
export function attemptsOfPane<T extends AttemptRef>(attempts: readonly T[], paneId: string, agentId?: string): T[] {
  const { byPane, byAgent } = attemptIndex(attempts);
  const indexes = new Set([...(byPane.get(paneId) ?? []), ...(agentId ? byAgent.get(agentId) ?? [] : [])]);
  return [...indexes].sort((a, b) => a - b).map((index) => attempts[index]!);
}

/** Structural equality for JSON-shaped values. */
export function deepEqual(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (typeof a !== 'object' || typeof b !== 'object' || a === null || b === null) return false;
  if (Array.isArray(a)) {
    if (!Array.isArray(b) || a.length !== b.length) return false;
    for (let i = 0; i < a.length; i += 1) if (!deepEqual(a[i], b[i])) return false;
    return true;
  }
  if (Array.isArray(b)) return false;
  const ka = Object.keys(a);
  const kb = Object.keys(b);
  if (ka.length !== kb.length) return false;
  for (const key of ka) {
    if (!Object.prototype.hasOwnProperty.call(b, key)) return false;
    if (!deepEqual((a as Record<string, unknown>)[key], (b as Record<string, unknown>)[key])) return false;
  }
  return true;
}

/**
 * `next`, reusing `prev`'s elements that did not change (matched by `id`
 * when elements have one, else by position), and `prev` itself when
 * nothing changed. Consumers keyed on identity then skip their work.
 */
export function share<T>(prev: readonly T[] | undefined, next: T[]): T[] {
  if (!prev || prev.length === 0) return next.length === 0 && prev ? (prev as T[]) : next;
  const idOf = (item: T): unknown => (typeof item === 'object' && item !== null ? (item as { id?: unknown }).id : undefined);
  const byId = new Map<unknown, T>();
  for (const item of prev) {
    const id = idOf(item);
    if (typeof id === 'string') byId.set(id, item);
  }
  let same = prev.length === next.length;
  const out = next.map((item, index) => {
    const id = idOf(item);
    const old = typeof id === 'string' ? byId.get(id) : prev[index];
    if (old !== undefined && deepEqual(old, item)) {
      if (old !== prev[index]) same = false;
      return old;
    }
    same = false;
    return item;
  });
  return same ? (prev as T[]) : out;
}

/** `share` for a record of arrays (stages per run): the previous record when no entry changed. */
export function shareRecord<T>(prev: Readonly<Record<string, T[]>> | undefined, next: Record<string, T[]>): Record<string, T[]> {
  const keys = Object.keys(next);
  let same = !!prev && Object.keys(prev).length === keys.length;
  const out: Record<string, T[]> = {};
  for (const key of keys) {
    out[key] = share(prev?.[key], next[key]!);
    if (out[key] !== prev?.[key]) same = false;
  }
  return same ? (prev as Record<string, T[]>) : out;
}
