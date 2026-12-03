import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { usePool } from './store';
import { loadTerminals } from './terminals-lazy';
import type * as Terminals from './terminals';
import { demoScreen } from './demo-screens';
import {
  PEEK_CLOSE_MS, PEEK_HIDE_MS, PEEK_HOVER_MS, PEEK_KEY_MS, PEEK_WARM_MS, PEEK_WORD, peekModel, peekTargetOf, placePeek, sameTarget, tailLines,
  type PeekModel, type PeekPlace, type PeekTarget,
} from './peek-model';
import { PEEK_MARK, StatusMark, wordLabel } from './StatusMark';
import './peek.css';

/*
 * The terminal peek (v4, docs/mockups/v4 shots 01g-01k, 02b-02f, 10e): a small
 * read-only view of a step worker's terminal, next to the item that names it.
 * One instance lives in the App; the hook below watches the document for the
 * items that carry `data-peek` (sidebar agent rows, Overview step segments
 * and Now cells, pipeline graph nodes, brief cards' step links).
 *
 * Hover opens it after 250 ms (60 ms moving from one open peek to the next);
 * keyboard focus, or the Overview's `sambl-peek` event for its H/L step
 * cursor, after 150 ms. Escape or moving away closes it; a click on the item
 * opens the full terminal as before and mutes the peek until the mouse leaves
 * the item. The peek takes no focus and no pointer events, so the keyboard
 * list under it keeps working.
 *
 * Content: a live agent gets one xterm bound to its output (the same replay
 * plus pushed stream as a pane; detached when the peek closes or moves, so
 * at most one subscription is open). A sleeping pane shows its saved last
 * screen, a mounted pane its visible rows, a queued step says it has no
 * worker yet, a done step its worker's exit.
 */

const FALLBACK_SIZE = { cols: 120, rows: 40 };
/** Lines of a text screen. */
const TEXT_LINES = 14;

interface Anchor { element: HTMLElement; target: PeekTarget; keyboard: boolean }

function reducedMotion(): boolean {
  return typeof matchMedia === 'function' && matchMedia('(prefers-reduced-motion: reduce)').matches;
}

/** The focused item's peek target when the focus is a real one (not the click that also focuses). */
function isInteractive(element: HTMLElement): boolean {
  return !!element.closest('button, a, [tabindex]');
}

export function TerminalPeek() {
  const [anchor, setAnchor] = useState<Anchor | null>(null);
  const [shown, setShown] = useState(false);
  const [place, setPlace] = useState<PeekPlace | null>(null);
  const [, bump] = useState(0);
  const box = useRef<HTMLDivElement>(null);
  const anchorRef = useRef<Anchor | null>(null);
  anchorRef.current = anchor;

  // The hook: document-level listeners for the hover, the keyboard and the keys.
  useEffect(() => {
    let openTimer: ReturnType<typeof setTimeout> | undefined;
    let hideTimer: ReturnType<typeof setTimeout> | undefined;
    let muted: HTMLElement | null = null;
    let pointerAt = 0;
    const clearTimers = () => { clearTimeout(openTimer); clearTimeout(hideTimer); openTimer = undefined; hideTimer = undefined; };
    const hide = () => { clearTimers(); setAnchor(null); setShown(false); };
    const show = (element: HTMLElement, target: PeekTarget, keyboard: boolean) => {
      clearTimers();
      setAnchor({ element, target, keyboard });
      setShown(true);
    };
    const schedule = (element: HTMLElement, keyboard: boolean) => {
      const target = peekTargetOf(element);
      if (!target) return;
      const current = anchorRef.current;
      if (current && current.element === element && sameTarget(current.target, target)) { clearTimeout(hideTimer); hideTimer = undefined; return; }
      clearTimers();
      const warm = !!current;
      openTimer = setTimeout(() => show(element, target, keyboard), keyboard ? PEEK_KEY_MS : warm ? PEEK_WARM_MS : PEEK_HOVER_MS);
    };
    const hookOf = (node: EventTarget | null) => (node instanceof Element ? node.closest<HTMLElement>('[data-peek]') : null);

    const onMouseOver = (event: MouseEvent) => {
      const hook = hookOf(event.target);
      if (hook && hook === muted) return;
      if (!hook) {
        // A re-render fires mouseover under a still mouse: that must not cancel a peek the keyboard asked for.
        if (anchorRef.current?.keyboard) return;
        clearTimeout(openTimer); openTimer = undefined;
        if (anchorRef.current && !hideTimer) hideTimer = setTimeout(hide, PEEK_HIDE_MS);
        return;
      }
      schedule(hook, false);
    };
    const onMouseMove = (event: MouseEvent) => {
      if (muted && hookOf(event.target) !== muted) muted = null;
    };
    const onPointerDown = () => { pointerAt = Date.now(); };
    const onClick = (event: MouseEvent) => {
      const hook = hookOf(event.target);
      if (!hook) return;
      // The click opened the terminal: no peek for this item until the mouse leaves it.
      muted = hook;
      hide();
    };
    const onFocusIn = (event: FocusEvent) => {
      const hook = hookOf(event.target);
      if (!hook) { if (anchorRef.current?.keyboard) hide(); return; }
      if (Date.now() - pointerAt < 400) return; // the focus a click gives
      schedule(hook, true);
    };
    const onFocusOut = (event: FocusEvent) => {
      const hook = hookOf(event.target);
      if (hook && anchorRef.current?.keyboard && anchorRef.current.element === hook) hide();
      else if (hook && openTimer) { clearTimeout(openTimer); openTimer = undefined; }
    };
    // The Overview's keyboard step cursor (not a focused element): it asks for the peek itself.
    const onPeekEvent = (event: Event) => {
      const hook = hookOf(event.target);
      if (hook) schedule(hook, true);
    };
    const onPeekOff = () => { if (anchorRef.current?.keyboard || openTimer) hide(); };
    const onKey = (event: KeyboardEvent) => {
      const current = anchorRef.current;
      if (event.key === 'Escape') {
        if (!current && !openTimer) return;
        event.preventDefault();
        hide();
        return;
      }
      if (event.key === 'Enter' && current?.keyboard && !event.defaultPrevented) {
        // Buttons open their terminal on Enter themselves; other items (the Overview's segments) go through the store.
        if (isInteractive(current.element) || (event.target instanceof HTMLElement && event.target.closest('button, a, input, textarea'))) return;
        event.preventDefault();
        openTarget(current.target);
        hide();
      }
    };
    const onScroll = (event: Event) => {
      const current = anchorRef.current;
      if (!current) return;
      if (current.keyboard) { bump((n) => n + 1); return; }
      if (event.target instanceof Element && event.target.contains(current.element)) hide();
    };
    document.addEventListener('mouseover', onMouseOver);
    document.addEventListener('mousemove', onMouseMove);
    document.addEventListener('pointerdown', onPointerDown, true);
    document.addEventListener('click', onClick, true);
    document.addEventListener('focusin', onFocusIn);
    document.addEventListener('focusout', onFocusOut);
    document.addEventListener('sambl-peek', onPeekEvent);
    document.addEventListener('sambl-peek-off', onPeekOff);
    document.addEventListener('keydown', onKey);
    document.addEventListener('scroll', onScroll, true);
    window.addEventListener('resize', hide);
    return () => {
      clearTimers();
      document.removeEventListener('mouseover', onMouseOver);
      document.removeEventListener('mousemove', onMouseMove);
      document.removeEventListener('pointerdown', onPointerDown, true);
      document.removeEventListener('click', onClick, true);
      document.removeEventListener('focusin', onFocusIn);
      document.removeEventListener('focusout', onFocusOut);
      document.removeEventListener('sambl-peek', onPeekEvent);
      document.removeEventListener('sambl-peek-off', onPeekOff);
      document.removeEventListener('keydown', onKey);
      document.removeEventListener('scroll', onScroll, true);
      window.removeEventListener('resize', hide);
    };
  }, []);

  // While open, follow the store (output ticks refresh a mounted pane's text, a sleep flips the state).
  useEffect(() => {
    if (!anchor) return;
    return usePool.subscribe(() => bump((n) => n + 1));
  }, [anchor]);

  // The item left the page (a re-render replaced it): the peek goes with it.
  useEffect(() => {
    if (!anchor) return;
    const check = () => { if (!anchor.element.isConnected) { setAnchor(null); setShown(false); } };
    const observer = typeof MutationObserver === 'function' ? new MutationObserver(check) : null;
    observer?.observe(document.body, { childList: true, subtree: true });
    return () => observer?.disconnect();
  }, [anchor]);

  // After the close motion the box empties (at once under reduced motion).
  const [model, setModel] = useState<PeekModel | null>(null);
  const state = usePool.getState();
  const current = anchor ? peekModel({
    target: anchor.target, conn: state.conn, now: Date.now(), runs: state.runs, sessions: state.sessions, runStages: state.runStages,
    attempts: state.attempts, agents: state.agents, panes: state.core.ordered(), paneMeta: state.paneMeta, paneOutputAt: state.paneOutputAt,
    briefs: state.briefs, attention: state.attention,
    readVisible: (paneId) => state.handles[paneId]?.readVisible() ?? '',
    demoScreen,
  }) : null;
  useEffect(() => {
    if (current) { setModel(current); return; }
    if (!model) return;
    if (reducedMotion()) { setModel(null); return; }
    const timer = setTimeout(() => setModel(null), PEEK_CLOSE_MS);
    return () => clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [anchor, current ? JSON.stringify([current.state, current.when, current.screen.kind, current.screen.kind === 'text' ? current.screen.text : current.screen.kind === 'live' ? current.screen.agentId : current.screen.note]) : null]);

  // Place it next to the item once it has a size; keep placing while it is open (the Overview's rows move).
  useLayoutEffect(() => {
    const node = box.current;
    if (!anchor || !node || !model) { setPlace(null); return; }
    const rect = anchor.element.getBoundingClientRect();
    const next = placePeek(rect, { width: node.offsetWidth, height: node.offsetHeight }, { width: window.innerWidth, height: window.innerHeight });
    setPlace((was) => (was && was.x === next.x && was.y === next.y && was.side === next.side ? was : next));
  });

  // The item under the peek is marked (the mockup's .peeking).
  useEffect(() => {
    if (!anchor) return;
    anchor.element.classList.add('peeking');
    return () => anchor.element.classList.remove('peeking');
  }, [anchor]);

  if (typeof document === 'undefined') return null;
  const on = shown && !!anchor && !!model;
  return createPortal(
    <div
      ref={box}
      className={'peek' + (on ? ' on' : '')}
      role="tooltip"
      aria-hidden={!on}
      data-side={place?.side}
      data-state={model?.state}
      data-pane={model?.paneId ?? undefined}
      data-step={model?.target.stepId ?? undefined}
      data-kb={anchor?.keyboard || undefined}
      style={place ? { left: place.x, top: place.y } : { left: -9999, top: -9999 }}
    >
      {model && <PeekBody model={model} />}
    </div>,
    document.body,
  );
}

/** Opens what the peek shows: the step in the Plan view's step view, else the pane (as its row's click does). */
export function openTarget(target: PeekTarget): void {
  const state = usePool.getState();
  if (target.runId && target.stepId) { state.openStepView(target.runId, target.stepId); return; }
  if (!target.paneId) return;
  const pane = state.core.ordered().find((candidate) => candidate.id === target.paneId);
  if (pane && state.agents.some((agent) => agent.pane_id === target.paneId && !state.attempts.some((attempt) => attempt.agent_id === agent.id))) {
    // The orchestrator: the Plan view, its pane focused.
    state.selectRun(pane.runId, 'orch');
    state.focusPane(target.paneId);
    return;
  }
  state.openPane(target.paneId);
}

function PeekBody({ model }: { model: PeekModel }) {
  const mark = <StatusMark kind={PEEK_MARK[model.state]} label={wordLabel(PEEK_WORD[model.state])} />;
  return (
    <>
      <div className="pk-h">
        {mark}
        {model.n !== null && <span className="n num">{model.n}</span>}
        <b>{model.title}</b>
        {model.runTitle && model.n === null && <span className="pl">{model.runTitle}</span>}
        <span className="grow" />
        {model.paneId && <code className="mono">{model.paneId}</code>}
      </div>
      <div className="pk-s">
        <span className={'w ' + model.state}>{model.word}</span>
        {model.when && <span className="num">{model.when}</span>}
      </div>
      <div className={'pk-term' + (model.live ? ' live' : '') + (model.state === 'asleep' ? ' asleep' : '') + (model.screen.kind === 'none' ? ' none' : '')}>
        {model.screen.kind === 'live' && <LiveScreen key={model.screen.agentId} agentId={model.screen.agentId} size={model.screen.size ?? FALLBACK_SIZE} />}
        {model.screen.kind === 'text' && <pre className="pk-text">{tailLines(model.screen.text, TEXT_LINES).join('\n') || ' '}</pre>}
        {model.screen.kind === 'none' && <p className="pk-note">{model.screen.note}</p>}
      </div>
      <div className="pk-f">
        <span>{model.foot}</span>
        <span className="grow" />
        <span><kbd className="kbd">↵</kbd> or click to open</span>
      </div>
    </>
  );
}

/** The live xterm comes with the terminals chunk (terminals-lazy), so the shell never loads xterm for a peek it does not show. */
function LiveScreen({ agentId, size }: { agentId: string; size: { cols: number; rows: number } }) {
  const [module, setModule] = useState<typeof Terminals | null>(null);
  useEffect(() => {
    let live = true;
    loadTerminals().then((loaded) => { if (live) setModule(loaded); }, () => {});
    return () => { live = false; };
  }, []);
  if (!module) return <p className="pk-note">loading terminal…</p>;
  return <module.PeekTerm agentId={agentId} size={size} />;
}
