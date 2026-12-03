/*
 * Structural sharing: a refetched read keeps the old objects wherever
 * nothing changed, so a selector on one row returns the same reference and
 * that row does not re-render. Arrays of rows are matched by their id, so a
 * new brief at the top does not make every row below it "new".
 */

type Json = unknown;

/** A row's identity: its id, else the ids rows of the app API carry. */
function keyOf(value: Json): string | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
  const v = value as Record<string, unknown>;
  for (const k of ['id', 'agent_id', 'run_id', 'pane_id'] as const) {
    if (typeof v[k] === 'string') return `${k}:${v[k]}`;
  }
  const message = v.message as Record<string, unknown> | undefined;
  if (message && typeof message.id === 'string') return `message:${message.id}`;
  return null;
}

/** `next`, with every part deep-equal to `prev`'s replaced by `prev`'s. `prev` itself when all of it is equal. */
export function share<T>(prev: T, next: T): T {
  if (Object.is(prev, next)) return prev;
  if (!prev || !next || typeof prev !== 'object' || typeof next !== 'object') return next;
  if (Array.isArray(prev) !== Array.isArray(next)) return next;
  if (Array.isArray(prev) && Array.isArray(next)) {
    const byKey = new Map<string, unknown>();
    for (const item of prev) {
      const key = keyOf(item);
      if (key !== null) byKey.set(key, item);
    }
    let same = prev.length === next.length;
    const out = next.map((item, i) => {
      const key = keyOf(item);
      const before = key !== null ? byKey.get(key) : prev[i];
      const shared = before === undefined ? item : share(before, item);
      if (shared !== prev[i]) same = false;
      return shared;
    });
    return (same ? prev : out) as T;
  }
  const p = prev as Record<string, unknown>;
  const n = next as Record<string, unknown>;
  const keys = Object.keys(n);
  let same = keys.length === Object.keys(p).length;
  const out: Record<string, unknown> = {};
  for (const k of keys) {
    const shared = k in p ? share(p[k], n[k]) : n[k];
    if (shared !== p[k] || !(k in p)) same = false;
    out[k] = shared;
  }
  return (same ? prev : out) as T;
}
