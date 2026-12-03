import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react';

/*
 * Cards that leave: a brief answered or dismissed (here or elsewhere) keeps
 * its place for a moment, its card saying what happened ("Answered ✓ · B",
 * "Answered on your phone"), then collapses out (height and opacity; at once
 * with prefers-reduced-motion) and is gone, so lists settle instead of
 * keeping answered cards until a drawer closes. An item that comes back
 * while leaving (a waiting agent that replied and stopped again: same id,
 * new excerpt), or changes while shown, stays the same card, marked updated.
 * Focus inside a card that goes moves to the next card's first control, or
 * to the list's fallback (the drawer heading) when none is left.
 */

/** How long a card says what happened before it collapses. */
export const LEAVE_NOTE_MS = 1_500;
/** The collapse itself (matches the CSS transition). */
export const LEAVE_COLLAPSE_MS = 260;
/** How long a card that came back or changed reads as updated. */
export const UPDATED_MS = 1_200;

export type LeavePhase = 'live' | 'done' | 'leaving';

export interface Presence<T> { key: string; item: T; phase: LeavePhase; updated: boolean }

interface Departing<T> { item: T; index: number; phase: Exclude<LeavePhase, 'live'> }

export function prefersReducedMotion(): boolean {
  return typeof window !== 'undefined' && typeof window.matchMedia === 'function' && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
}

/** The live items with the leaving ones back at the places they had. */
export function mergePresence<T>(live: readonly T[], keyOf: (item: T) => string, departing: ReadonlyMap<string, Departing<T>>, updated: ReadonlySet<string> = new Set()): Presence<T>[] {
  const out: Presence<T>[] = live.map((item) => {
    const key = keyOf(item);
    return { key, item, phase: 'live' as const, updated: updated.has(key) };
  });
  const gone = [...departing.entries()].filter(([key]) => !out.some((entry) => entry.key === key)).sort((a, b) => a[1].index - b[1].index);
  for (const [key, entry] of gone) out.splice(Math.min(entry.index, out.length), 0, { key, item: entry.item, phase: entry.phase, updated: false });
  return out;
}

const FOCUSABLE = 'a[href],button:not([disabled]),input:not([disabled]),select:not([disabled]),textarea:not([disabled]),[tabindex]:not([tabindex="-1"])';
const escapeKey = (key: string) => (typeof CSS !== 'undefined' && CSS.escape ? CSS.escape(key) : key.replace(/["\\]/g, '\\$&'));

export interface LeavingOptions<T> {
  /** What makes an item "changed" while it is shown (a waiting brief's excerpt). */
  revisionOf?: (item: T) => string;
  /** Holds the rows, each marked `data-leave-key`: focus moves within it when a focused row goes. */
  container?: RefObject<HTMLElement | null>;
  /** Where focus goes when the last row went (the drawer heading). */
  fallbackFocus?: () => HTMLElement | null;
  noteMs?: number;
  collapseMs?: number;
}

/**
 * `live` as shown, plus the items that just left it, each with its phase:
 * `done` (saying what happened) for `noteMs`, then `leaving` (collapsing) for
 * `collapseMs`, then gone. A key back in `live` stops leaving and reads as
 * updated for a moment.
 */
export function useLeaving<T>(live: readonly T[], keyOf: (item: T) => string, options: LeavingOptions<T> = {}): Presence<T>[] {
  const { revisionOf, container, fallbackFocus, noteMs = LEAVE_NOTE_MS } = options;
  const keys = live.map(keyOf);
  const signature = keys.join('\n');
  const revisions = revisionOf ? live.map((item) => revisionOf(item)).join('\n') : '';
  // The items as last shown, for the ones that leave (the latest version of each).
  const last = useRef(new Map<string, { item: T; index: number; revision: string }>());
  const [state, setState] = useState({ signature, revisions, departing: new Map<string, Departing<T>>(), updated: new Set<string>() });

  // Derived during render, so a card that leaves is never unmounted in between.
  if (state.signature !== signature || state.revisions !== revisions) {
    const now = new Set(keys);
    const departing = new Map(state.departing);
    const updated = new Set(state.updated);
    for (const [key, seen] of last.current) {
      if (!now.has(key) && !departing.has(key)) departing.set(key, { item: seen.item, index: seen.index, phase: 'done' });
    }
    live.forEach((item, index) => {
      const key = keys[index];
      if (departing.delete(key)) updated.add(key);
      else if (revisionOf && last.current.has(key) && last.current.get(key)!.revision !== revisionOf(item)) updated.add(key);
    });
    setState({ signature, revisions, departing, updated });
  }

  useEffect(() => {
    last.current = new Map(live.map((item, index) => [keys[index], { item, index, revision: revisionOf ? revisionOf(item) : '' }]));
  });

  // Timers: done -> leaving -> gone; updated marks fade.
  const timers = useRef(new Map<string, ReturnType<typeof setTimeout>>());
  useEffect(() => {
    const collapseMs = prefersReducedMotion() ? 0 : options.collapseMs ?? LEAVE_COLLAPSE_MS;
    for (const [key, entry] of state.departing) {
      const id = `${key}\n${entry.phase}`;
      if (timers.current.has(id)) continue;
      const delay = entry.phase === 'done' ? noteMs : collapseMs;
      const next = entry.phase === 'done' && collapseMs > 0 ? 'leaving' : null;
      timers.current.set(id, setTimeout(() => {
        timers.current.delete(id);
        // The note was read: focus moves on before the card collapses.
        if (entry.phase === 'done') moveFocusFrom(key, container?.current ?? null, fallbackFocus);
        setState((current) => {
          const was = current.departing.get(key);
          if (!was || was.phase !== entry.phase) return current;
          const departing = new Map(current.departing);
          if (next) departing.set(key, { ...was, phase: next });
          else departing.delete(key);
          return { ...current, departing };
        });
      }, delay));
    }
    for (const key of state.updated) {
      const id = `${key}\nupdated`;
      if (timers.current.has(id)) continue;
      timers.current.set(id, setTimeout(() => {
        timers.current.delete(id);
        setState((current) => {
          if (!current.updated.has(key)) return current;
          const updated = new Set(current.updated);
          updated.delete(key);
          return { ...current, updated };
        });
      }, UPDATED_MS));
    }
    // A key no longer leaving (it came back) drops its pending timers.
    for (const [id, timer] of timers.current) {
      const [key, phase] = id.split('\n');
      const stale = phase === 'updated' ? !state.updated.has(key) : state.departing.get(key)?.phase !== phase;
      if (stale) { clearTimeout(timer); timers.current.delete(id); }
    }
  });
  useEffect(() => () => { for (const timer of timers.current.values()) clearTimeout(timer); timers.current.clear(); }, []);

  // A card whose controls went away with its answer keeps the focus that fell to the page.
  useLayoutEffect(() => {
    const root = container?.current;
    if (!root || typeof document === 'undefined') return;
    const active = document.activeElement;
    if (active && active !== document.body) return;
    for (const [key, entry] of state.departing) {
      if (entry.phase !== 'done') continue;
      root.querySelector<HTMLElement>(`[data-leave-key="${escapeKey(key)}"]`)?.focus();
      return;
    }
  }, [state.departing, container]);

  return mergePresence(live, keyOf, state.departing, state.updated);
}

/**
 * The row of `key` is about to go: if focus is in it (or fell to the page),
 * move it to the next row's first control (the previous row's when it was
 * last), else to `fallback`.
 */
function moveFocusFrom(key: string, root: HTMLElement | null, fallback?: () => HTMLElement | null) {
  if (!root || typeof document === 'undefined') return;
  // The key's rows: in a two-pane inbox its list row and its card; focus is in one of them, the next row is counted from the first.
  const own = [...root.querySelectorAll<HTMLElement>(`[data-leave-key="${escapeKey(key)}"]`)];
  const active = document.activeElement;
  const row = own.find((candidate) => !!active && (candidate === active || candidate.contains(active))) ?? own[0];
  const focused = !!row && !!active && (row === active || row.contains(active));
  if (!focused && active && active !== document.body) return;
  if (!row) return;
  const anchor = own[0];
  const rows = [...root.querySelectorAll<HTMLElement>('[data-leave-key]')].filter((candidate) => !own.includes(candidate) && candidate.dataset.leave === 'live');
  const target = rows.find((candidate) => !!(anchor.compareDocumentPosition(candidate) & Node.DOCUMENT_POSITION_FOLLOWING)) ?? rows[rows.length - 1];
  const control = target?.querySelector<HTMLElement>(FOCUSABLE) ?? target;
  if (control) { control.focus(); return; }
  fallback?.()?.focus();
}
