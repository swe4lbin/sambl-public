import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { usePool } from './store';
import { PipelineGraph } from './PipelineGraph';
import { PlanDoneOverview } from './PlanDoneOverview';
import { planDone } from './pipeline-graph';
import { useFollowScroll } from './plan-follow';
import { BusyLabel, SlowHint, useInflight } from './Busy';
import { runKey } from './inflight';

/** localStorage key of the plans whose done overview was switched to the full graph. */
export const FULL_GRAPH_KEY = 'sambl:plan-full-graph';

function readFull(): Record<string, boolean> {
  try {
    const raw = typeof window === 'undefined' ? null : window.localStorage.getItem(FULL_GRAPH_KEY);
    const parsed: unknown = raw ? JSON.parse(raw) : {};
    return parsed && typeof parsed === 'object' ? parsed as Record<string, boolean> : {};
  } catch { return {}; }
}

/** Whether a done plan shows its full graph instead of the overview (remembered per plan). */
export function usePlanFullGraph(runId: string | null): [boolean, (full: boolean) => void] {
  const [all, setAll] = useState(readFull);
  const set = useCallback((full: boolean) => {
    if (!runId) return;
    const next = { ...readFull() };
    if (full) next[runId] = true; else delete next[runId];
    try { window.localStorage.setItem(FULL_GRAPH_KEY, JSON.stringify(next)); } catch { /* private mode: this session only */ }
    setAll(next);
  }, [runId]);
  return [!!runId && !!all[runId], set];
}

const cssId = (id: string) => id.replace(/"/g, '\\"');

/** Whether `el` can still scroll `delta` pixels' way along `axis`. */
function canScroll(el: Element, axis: 'x' | 'y', delta: number): boolean {
  if (axis === 'x') return delta > 0 ? el.scrollLeft + el.clientWidth < el.scrollWidth - 1 : el.scrollLeft > 0;
  return delta > 0 ? el.scrollTop + el.clientHeight < el.scrollHeight - 1 : el.scrollTop > 0;
}

/**
 * A mouse wheel over the graph scrolls it sideways: it only scrolls that
 * way, so a plain wheel did nothing (only Shift+wheel or its thin scrollbar
 * moved it). Trackpad sideways swipes, pinch zoom and a compact group's own
 * list (while it can still scroll) keep their own scrolling. True when the
 * wheel was used (the caller cancels the page scroll).
 */
export function wheelGraph(scroller: HTMLElement, e: Pick<WheelEvent, 'deltaX' | 'deltaY' | 'deltaMode' | 'ctrlKey' | 'target'>): boolean {
  if (e.ctrlKey || !e.deltaY || Math.abs(e.deltaX) >= Math.abs(e.deltaY)) return false;
  const list = e.target instanceof Element ? e.target.closest('.gcol-scroll') : null;
  if (list && canScroll(list, 'y', e.deltaY)) return false;
  if (!canScroll(scroller, 'x', e.deltaY)) return false;
  // Lines and pages (Firefox) as pixels.
  const px = e.deltaMode === 1 ? e.deltaY * 16 : e.deltaMode === 2 ? e.deltaY * scroller.clientWidth : e.deltaY;
  scroller.scrollLeft += px;
  return true;
}

/**
 * The Plan view's graph area (.plan-graph). In progress it shows the pipeline
 * graph and follows the focus step (plan-follow): scrolled into view with
 * one finished step before it when the view opens and whenever the focus
 * changes, unless the user is pointing at or recently scrolled the graph; a
 * "Current step" button (and the period key, through `jumpRequest`) brings
 * it back when it is off screen. A done plan shows its overview instead, or
 * the full graph once the user asked for it.
 */
export function PlanGraphArea({ selectedId, paneOf, focusId, onSelect, onPick, jumpRequest, onAdd }: {
  selectedId: string | null;
  paneOf: Readonly<Record<string, string>>;
  /** The step to follow (focusStep); null for a done plan. */
  focusId: string | null;
  /** A graph node: select its step and open its terminal. */
  onSelect: (stageId: string) => void;
  /** A tile of the done overview: select its step. */
  onPick: (stageId: string) => void;
  /** Ticks when the user asks for the current step (the period key). */
  jumpRequest: number;
  /** The graph's "Add step" node: open the step form. */
  onAdd?: () => void;
}) {
  const runId = usePool((s) => s.runId);
  const stages = usePool((s) => s.stages);
  const proposedIds = useMemo(() => stages.filter((stage) => !stage.accepted).map((stage) => stage.id), [stages]);
  const acceptAll = useInflight(runId ? runKey(runId, 'accept-all') : null);
  const done = usePool((s) => planDone(s.stages));
  const [full, setFull] = usePlanFullGraph(runId);
  const overview = done && !full;
  const ref = useRef<HTMLDivElement>(null);
  const { offscreen, jump } = useFollowScroll(ref, {
    axis: 'x',
    key: overview ? null : focusId,
    scope: runId,
    enabled: !overview,
    find: (scroller) => {
      const target = focusId ? scroller.querySelector(`.gnode[data-step="${cssId(focusId)}"]`) : null;
      // The node before it (a finished step or the folded "N done" node).
      const lead = target?.closest('.gcol-wrap')?.previousElementSibling?.querySelector('.gnode') ?? null;
      return { target, lead };
    },
  });
  useEffect(() => {
    const scroller = ref.current;
    if (!scroller) return;
    const onWheel = (e: WheelEvent) => { if (wheelGraph(scroller, e)) e.preventDefault(); };
    scroller.addEventListener('wheel', onWheel, { passive: false });
    return () => scroller.removeEventListener('wheel', onWheel);
  }, []);
  const lastJump = useRef(jumpRequest);
  useEffect(() => {
    if (jumpRequest === lastJump.current) return;
    lastJump.current = jumpRequest;
    jump();
  }, [jumpRequest, jump]);
  return (
    <div className={'plan-graph' + (overview ? ' is-overview' : '')} data-mode={overview ? 'overview' : 'graph'}>
      <div ref={ref} className="plan-graph-scroll">
        {overview
          ? <PlanDoneOverview selectedId={selectedId} paneOf={paneOf} onSelect={onPick} onFullGraph={() => setFull(true)} />
          : <PipelineGraph selectedId={selectedId} paneOf={paneOf} onSelect={onSelect} focusId={focusId} onAdd={onAdd} />}
      </div>
      {((done && full) || proposedIds.length > 1 || acceptAll) && (
        <div className="plan-graph-side">
          {done && full && <button type="button" className="btn xs ghost plan-graph-mode" title="Back to the compact overview of this done plan" onClick={() => setFull(false)}>Overview</button>}
          <SlowHint entry={acceptAll} />
          {(proposedIds.length > 1 || acceptAll) && (
            <button type="button" className="btn xs plan-approve-all" disabled={!!acceptAll} aria-busy={acceptAll ? true : undefined}
              onClick={() => void usePool.getState().stageAcceptAll(proposedIds)}>
              {acceptAll ? <BusyLabel label={acceptAll.label} /> : `Approve all (${proposedIds.length})`}
            </button>
          )}
        </div>
      )}
      {offscreen && focusId && (
        <button type="button" className="btn xs plan-follow-btn m-fade-in" title="Scroll the graph to the current step (.)" onClick={jump}>
          Current step <span className="kbd">.</span>
        </button>
      )}
    </div>
  );
}
