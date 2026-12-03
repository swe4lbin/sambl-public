/**
 * plan-follow: keeps the Plan view's current step in view. The pipeline graph
 * (sideways) and the Steps list (down) scroll to the focus step when the view
 * opens and whenever the focus step changes, but never fight the user: no
 * automatic scroll while the pointer is over the scroller or for
 * FOLLOW_QUIET_MS after the user scrolled it. `jump` (the "Current step"
 * button, the period key) always scrolls. The decisions are pure functions;
 * `useFollowScroll` wires them to a scroller.
 */
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react';

/** How long a user scroll holds the automatic scroll back. */
export const FOLLOW_QUIET_MS = 10_000;
/** The scroll's duration; instant under prefers-reduced-motion. */
export const FOLLOW_MS = 140;
/** Room left between the scroller's edge and what it scrolls to. */
export const FOLLOW_PAD = 12;

export interface FollowState {
  /** The pointer is over the scroller. */
  pointerInside: boolean;
  /** When the user last scrolled it (ms), if ever. */
  userScrolledAt: number | null;
}

/** Whether the automatic scroll may move the scroller now: not under the pointer, not within FOLLOW_QUIET_MS of a user scroll. */
export function mayFollow(state: FollowState, now: number): boolean {
  if (state.pointerInside) return false;
  return state.userScrolledAt === null || now - state.userScrolledAt >= FOLLOW_QUIET_MS;
}

/** A span along the scroll axis in content coordinates (0 = the start of the scrolled content). */
export interface Span { start: number; size: number }

/**
 * Where to scroll so `target` is in view, and `lead` (the step before it)
 * too when given. `start` puts the lead (else the target) at the leading
 * edge, which shows the most of what comes next; `nearest` moves as little as
 * possible. Null when they already are in view or the scroll would not move.
 */
export function followOffset(view: { offset: number; size: number; max: number }, target: Span, lead: Span | null, align: 'start' | 'nearest', pad = FOLLOW_PAD): number | null {
  const from = Math.min(lead ? lead.start : target.start, target.start) - pad;
  const to = target.start + target.size + pad;
  if (from >= view.offset - 1 && to <= view.offset + view.size + 1) return null;
  let next: number;
  if (to - from > view.size) next = target.start - pad;
  else if (align === 'start' || from < view.offset) next = from;
  else next = to - view.size;
  next = Math.round(Math.max(0, Math.min(view.max, next)));
  return Math.abs(next - view.offset) < 1 ? null : next;
}

/** Whether an element is wholly inside its scroller along the axis. */
export function spanVisible(view: { offset: number; size: number }, span: Span): boolean {
  return span.start >= view.offset - 1 && span.start + span.size <= view.offset + view.size + 1;
}

export type Axis = 'x' | 'y';

function viewOf(el: HTMLElement, axis: Axis) {
  return axis === 'x'
    ? { offset: el.scrollLeft, size: el.clientWidth, max: Math.max(0, el.scrollWidth - el.clientWidth) }
    : { offset: el.scrollTop, size: el.clientHeight, max: Math.max(0, el.scrollHeight - el.clientHeight) };
}

/** An element's span in its scroller's content coordinates. */
function spanOf(scroller: HTMLElement, el: Element, axis: Axis): Span {
  const box = scroller.getBoundingClientRect();
  const rect = el.getBoundingClientRect();
  return axis === 'x'
    ? { start: rect.left - box.left - scroller.clientLeft + scroller.scrollLeft, size: rect.width }
    : { start: rect.top - box.top - scroller.clientTop + scroller.scrollTop, size: rect.height };
}

function reducedMotion(): boolean {
  return typeof window !== 'undefined' && typeof window.matchMedia === 'function' && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
}

export interface FollowTargets { target: Element | null; lead?: Element | null }

/**
 * Follows `key` (the focus step) in `ref`'s scroller: scrolls when it mounts
 * (instantly) and whenever `key` changes (smoothly) unless `mayFollow` says
 * no; `jump` scrolls regardless. `offscreen` says the target is not wholly in
 * view, for a "Current step" button.
 */
export function useFollowScroll(ref: RefObject<HTMLElement | null>, options: {
  axis: Axis;
  /** What to follow; null follows nothing. A change scrolls to it. */
  key: string | null;
  find: (scroller: HTMLElement) => FollowTargets;
  align?: 'start' | 'nearest';
  /** Off: no automatic scroll (the scroller is hidden or shows something else). */
  enabled?: boolean;
  /** What the scroller shows (the plan): a new scope scrolls at once, like opening. */
  scope?: string | null;
}): { offscreen: boolean; jump: () => void } {
  const { axis, key, align = 'start', enabled = true, scope = null } = options;
  const find = useRef(options.find);
  find.current = options.find;
  const state = useRef<FollowState>({ pointerInside: false, userScrolledAt: null });
  // Scroll events of our own scroll (until this time) are not the user's.
  const ownUntil = useRef(0);
  const frame = useRef<number | null>(null);
  const [offscreen, setOffscreen] = useState(false);

  const measure = useCallback(() => {
    const el = ref.current;
    const target = el && key ? find.current(el).target : null;
    setOffscreen(!!el && !!target && !spanVisible(viewOf(el, axis), spanOf(el, target, axis)));
  }, [ref, key, axis]);

  const scrollTo = useCallback((el: HTMLElement, to: number, instant: boolean) => {
    const prop = axis === 'x' ? 'scrollLeft' : 'scrollTop';
    if (frame.current !== null) cancelAnimationFrame(frame.current);
    frame.current = null;
    const from = el[prop];
    if (instant || reducedMotion() || typeof requestAnimationFrame !== 'function') {
      ownUntil.current = Date.now() + 100;
      el[prop] = to;
      measure();
      return;
    }
    const began = performance.now();
    ownUntil.current = Date.now() + FOLLOW_MS + 100;
    const step = (at: number) => {
      const t = Math.min(1, (at - began) / FOLLOW_MS);
      const eased = 1 - (1 - t) ** 3;
      ownUntil.current = Date.now() + 100;
      el[prop] = from + (to - from) * eased;
      if (t < 1) frame.current = requestAnimationFrame(step);
      else { frame.current = null; measure(); }
    };
    frame.current = requestAnimationFrame(step);
  }, [axis, measure]);

  const follow = useCallback((force: boolean, instant: boolean) => {
    const el = ref.current;
    if (!el || !key) return;
    if (!force && !mayFollow(state.current, Date.now())) { measure(); return; }
    const { target, lead } = find.current(el);
    if (!target) return;
    const to = followOffset(viewOf(el, axis), spanOf(el, target, axis), lead ? spanOf(el, lead, axis) : null, align);
    if (to === null) { measure(); return; }
    scrollTo(el, to, instant);
  }, [ref, key, axis, align, measure, scrollTo]);

  // The user's own scrolling and pointer, which hold the automatic scroll back.
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const enter = () => { state.current.pointerInside = true; };
    const leave = () => { state.current.pointerInside = false; };
    const user = () => { state.current.userScrolledAt = Date.now(); };
    const scroll = () => {
      if (Date.now() > ownUntil.current) {
        user();
        if (frame.current !== null) { cancelAnimationFrame(frame.current); frame.current = null; }
      }
      measure();
    };
    el.addEventListener('pointerenter', enter);
    el.addEventListener('pointerleave', leave);
    el.addEventListener('wheel', user, { passive: true });
    el.addEventListener('touchmove', user, { passive: true });
    el.addEventListener('scroll', scroll, { passive: true });
    const resize = typeof ResizeObserver === 'function' ? new ResizeObserver(() => measure()) : null;
    resize?.observe(el);
    // The content too: unfolding steps or a new node moves the target without a scroll.
    if (el.firstElementChild) resize?.observe(el.firstElementChild);
    return () => {
      el.removeEventListener('pointerenter', enter);
      el.removeEventListener('pointerleave', leave);
      el.removeEventListener('wheel', user);
      el.removeEventListener('touchmove', user);
      el.removeEventListener('scroll', scroll);
      resize?.disconnect();
    };
  }, [ref, measure, enabled]);

  useEffect(() => () => { if (frame.current !== null) cancelAnimationFrame(frame.current); }, []);

  // Opening (or showing again) scrolls at once; a new focus step glides.
  const shown = useRef<{ scope: string | null } | null>(null);
  useLayoutEffect(() => {
    if (!enabled) { shown.current = null; return; }
    follow(false, shown.current?.scope !== scope);
    shown.current = { scope };
  }, [enabled, key, scope, follow]);

  const jump = useCallback(() => {
    state.current.userScrolledAt = null;
    follow(true, false);
  }, [follow]);
  return { offscreen: enabled && offscreen, jump };
}
