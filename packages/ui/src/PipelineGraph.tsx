import { useEffect, useLayoutEffect, useMemo, useRef, useState, type DragEvent as ReactDragEvent } from 'react';
import { RunsOnChip } from './RunsOnChip';
import { usePool } from './store';
import { openBriefsFor } from './briefs-model';
import { checksOfRun } from './checks-model';
import { doneFold, graphColumns, latestAttemptOf, nodeTone, stepCheckTicks, stepElapsed, stepFinished, type CheckTick, type NodeTone } from './pipeline-graph';
import { PlanSegments } from './Sidebar';
import { StatusMark, stepMarkKind } from './StatusMark';
import { shortElapsed } from './sidebar-model';
import { useNow } from './use-now';
import { Icon } from './icons';
import { INTERRUPTED_LABEL, stageInterrupted } from './plan-status';
import { stepMovable } from './step-actions';
import { STAGE_KIND_DRAG } from './StepComposer';

/** The `dataTransfer` type of a step node dragged to a new place. */
const STAGE_DRAG = 'text/stage-id';

/** Where a dragged step or kind would land: before or after a node. */
interface DropMark { stageId: string; side: 'before' | 'after' }

const TONE_WORD: Record<NodeTone, string> = {
  proposed: 'Needs approval',
  waiting: 'Starting worker',
  queued: 'Queued',
  running: 'Running',
  blocked: 'Blocked',
  done: 'Done',
  failed: 'Failed',
  skipped: 'Skipped',
};

const TICK_WORD: Record<CheckTick, string> = { pass: 'passed', fail: 'failed', run: 'running' };

/**
 * A parallel group with more steps than this draws them compact (one line:
 * status, number, title, brief mark, time) in a list that scrolls inside the
 * height of two full nodes, so a wide group never grows the graph and
 * squeezes the step view and terminals below it.
 */
export const COMPACT_GROUP_AFTER = 2;

/** An open brief on a step: select it to answer. */
function BriefMark({ open }: { open: number }) {
  return <span className="bmk" data-briefs={open} title={`${open} open brief${open === 1 ? '' : 's'} on this step · select it to answer`}><Icon name="brief" /></span>;
}

/** The status mark at a node's left edge (StatusMark); a running step's arc shows its items done. */
function NodeMark({ tone, word, progress }: { tone: NodeTone; word: string; progress?: number }) {
  return <StatusMark kind={stepMarkKind(tone)} label={word} progress={tone === 'running' ? progress : undefined} />;
}

/**
 * The plan's steps as a graph (v6): flat hairline nodes, the steps of a
 * parallel group stacked in one hairline-indented column, hairline
 * connectors between columns, then Add step and the base branch as quiet
 * nodes. A node shows its status mark (a running step's arc is its items
 * done), number and title, then its checks as short segments (grey passed,
 * red failed, light running), a mark for an open brief and how long its
 * worker has run. Nodes expose `data-step` and `data-pane`
 * for the terminal peek; clicking one selects the step and opens its worker's
 * terminal tab.
 *
 * More than FOLD_AFTER finished steps before the focus step (the one the view
 * follows) fold into one "N done" node; clicking it (or Enter) unfolds them
 * in place, and so does selecting a folded step (H/L walking into it).
 *
 * A group of more than COMPACT_GROUP_AFTER steps is compact and scrolls on
 * its own; the selected step (else the focus step) is kept in its view.
 */
export function PipelineGraph({ selectedId, paneOf, onSelect, focusId = null, onAdd }: {
  selectedId: string | null;
  /** The worker pane of each step, if it has one. */
  paneOf: Readonly<Record<string, string>>;
  onSelect: (stageId: string) => void;
  /** The step the view follows (focusStep); finished steps before it fold. */
  focusId?: string | null;
  /** The "Add step" node: open the step form. Without it the graph has none. */
  onAdd?: () => void;
}) {
  const stages = usePool((s) => s.stages);
  const conn = usePool((s) => s.conn);
  // Reordering: an approved step not yet running drags onto another node's
  // near or far half (left/right, up/down inside a parallel group), like the
  // step list's slots; a kind from the step form drags in the same way.
  const [dragId, setDragId] = useState<string | null>(null);
  const [drop, setDrop] = useState<DropMark | null>(null);
  const runId = usePool((s) => s.runId);
  const attempts = usePool((s) => s.attempts);
  const checks = usePool((s) => s.checks);
  const briefs = usePool((s) => s.briefs);
  const base = usePool((s) => s.runs.find((run) => run.id === s.runId)?.branches?.[0]?.base_branch ?? null);
  const now = useNow(10_000);
  const columns = useMemo(() => graphColumns(stages), [stages]);
  const runChecks = useMemo(() => checksOfRun(checks ?? [], runId), [checks, runId]);
  const runAttempts = useMemo(() => attempts.filter((attempt) => attempt.run_id === runId), [attempts, runId]);
  // Unfolded by the user (or by selecting a folded step): stays open for this plan.
  const [unfoldedRun, setUnfoldedRun] = useState<string | null>(null);
  const candidate = useMemo(() => doneFold(columns, focusId), [columns, focusId]);
  const selectedFolded = !!candidate && !!selectedId && candidate.stages.some((stage) => stage.id === selectedId);
  const fold = candidate && unfoldedRun !== runId && !selectedFolded ? candidate : null;
  useEffect(() => {
    if (selectedFolded && unfoldedRun !== runId) setUnfoldedRun(runId);
  }, [selectedFolded, unfoldedRun, runId]);
  // Unfolding moves focus from the folded node to the step it opened at (the selected one, else the first).
  const pipeRef = useRef<HTMLDivElement>(null);
  const refocus = useRef<string | null>(null);
  const hadFold = useRef(false);
  useLayoutEffect(() => {
    const wanted = refocus.current ?? (hadFold.current && !fold && selectedFolded ? selectedId : null);
    hadFold.current = !!fold;
    refocus.current = null;
    const active = document.activeElement;
    if (!wanted || (active && active !== document.body && !pipeRef.current?.contains(active))) return;
    pipeRef.current?.querySelector<HTMLButtonElement>(`.gnode[data-step="${wanted.replace(/"/g, '\\"')}"]`)?.focus();
  });
  // A compact group scrolls its selected (else focus) step into its own view; the graph's
  // horizontal follow (PlanGraphArea) is left alone.
  const shownId = selectedId ?? focusId;
  useLayoutEffect(() => {
    if (!shownId) return;
    const el = pipeRef.current?.querySelector<HTMLElement>(`.gcol-scroll .gnode[data-step="${shownId.replace(/"/g, '\\"')}"]`);
    const list = el?.closest<HTMLElement>('.gcol-scroll');
    if (!el || !list || list.scrollHeight <= list.clientHeight) return;
    const top = el.offsetTop - list.offsetTop;
    const bottom = top + el.offsetHeight;
    if (top < list.scrollTop) list.scrollTop = top;
    else if (bottom > list.scrollTop + list.clientHeight) list.scrollTop = bottom - list.clientHeight;
  }, [shownId, columns]);
  if (!stages.length) {
    return onAdd ? (
      <div className="gpipe gpipe-empty">
        <span>No steps yet. Ask the orchestrator to draft a plan, or</span>
        <button type="button" className="btn sm gadd-first" onClick={onAdd}>Add the first step</button>
      </div>
    ) : null;
  }
  const accepts = (e: ReactDragEvent) => !!dragId || e.dataTransfer.types.includes(STAGE_KIND_DRAG);
  const sideOf = (e: ReactDragEvent<HTMLElement>, vertical: boolean): DropMark['side'] => {
    const box = e.currentTarget.getBoundingClientRect();
    const half = vertical ? box.top + box.height / 2 : box.left + box.width / 2;
    return (vertical ? e.clientY : e.clientX) < half ? 'before' : 'after';
  };
  const endDrag = () => { setDragId(null); setDrop(null); };
  const dropOn = (e: ReactDragEvent<HTMLElement>, stageId: string, vertical: boolean) => {
    e.preventDefault();
    const at = stages.findIndex((stage) => stage.id === stageId);
    const kind = e.dataTransfer.getData(STAGE_KIND_DRAG);
    const moving = dragId ?? (e.dataTransfer.getData(STAGE_DRAG) || null);
    endDrag();
    if (at < 0) return;
    const slot = at + (sideOf(e, vertical) === 'after' ? 1 : 0);
    if (kind) usePool.getState().stageInsert(kind, slot);
    else if (moving && moving !== stageId) void usePool.getState().stageMove(moving, slot);
  };
  const unfold = () => {
    refocus.current = fold?.stages[0]?.id ?? null;
    setUnfoldedRun(runId);
  };
  let index = 0;
  return (
    <div ref={pipeRef} className="gpipe" role="list" aria-label="Pipeline">
      {columns.map((column, at) => {
        if (fold && at >= fold.from && at < fold.to) {
          index += column.stages.length;
          if (at !== fold.from) return null;
          const last = fold.stages[fold.stages.length - 1];
          const count = fold.stages.length;
          const done = stages.filter(stepFinished).length;
          const running = stages.filter((stage) => stage.status === 'running').length;
          const label = `Steps ${index - column.stages.length + 1} to ${index - column.stages.length + count}: ${count} done · ${done} of ${stages.length} steps finished · Enter unfolds them`;
          return (
            <span key="fold" className="gcol-wrap" role="presentation">
              {at > 0 && <span className="gconn done" aria-hidden="true" />}
              <div className="gcol">
                <button
                  type="button"
                  role="listitem"
                  className="gnode gfold done"
                  data-fold={count}
                  data-stage={last.id}
                  data-step={last.id}
                  data-peek=""
                  data-run={runId ?? undefined}
                  data-pane={paneOf[last.id] ?? undefined}
                  data-tone="done"
                  aria-expanded={false}
                  aria-label={label}
                  title={`${fold.stages.map((stage) => stage.title).join(' · ')}\nClick or Enter to unfold`}
                  onClick={unfold}
                >
                  <span className="gn-1">
                    <NodeMark tone="done" word={`${count} done`} />
                    <span className="stt"><b className="num">{count}</b> done</span>
                  </span>
                  <span className="prog gf-prog" aria-hidden="true">
                    <PlanSegments done={done} total={stages.length} running={running} />
                    <span className="prog-n">{done}<i>/</i>{stages.length}</span>
                  </span>
                </button>
              </div>
            </span>
          );
        }
        const previousDone = at > 0 && columns[at - 1].stages.every(stepFinished);
        const compact = column.stages.length > COMPACT_GROUP_AFTER;
        const vertical = column.stages.length > 1;
        const groupRunning = vertical ? column.stages.filter((stage) => stage.status === 'running').length : 0;
        const nodes = column.stages.map((stage) => {
          index += 1;
          const latest = latestAttemptOf(runAttempts, runId, stage.id);
          const interrupted = stage.accepted && stageInterrupted(stage, runAttempts);
          const tone = nodeTone(stage, latest);
          const ticks = stepCheckTicks(runChecks, runId, stage.id);
          const open = runId ? openBriefsFor(briefs, { runId, stageId: stage.id }).length : 0;
          const elapsed = stepElapsed(latest, now);
          const pane = paneOf[stage.id] ?? null;
          const word = interrupted ? INTERRUPTED_LABEL : TONE_WORD[tone];
          const needs = open > 0 || tone === 'proposed';
          const movable = stepMovable(stage, conn);
          const label = [`Step ${index}: ${stage.title}`, word, stage.total ? `${stage.done} of ${stage.total} items` : '', open ? `${open} open brief${open === 1 ? '' : 's'}` : '', pane ? 'Enter opens its terminal' : '', movable ? 'drag or Alt+H/L to move' : ''].filter(Boolean).join(' · ');
          const mark = drop?.stageId === stage.id ? ` drop-${drop.side}${vertical ? ' drop-v' : ''}` : '';
          return (
            <button
              key={stage.id}
              type="button"
              role="listitem"
              className={'gnode ' + tone + (needs ? ' needs' : '') + (selectedId === stage.id ? ' sel' : '') + (interrupted ? ' interrupted' : '') + (compact ? ' compact' : '') + (dragId === stage.id ? ' dragging' : '') + mark}
              data-stage={stage.id}
              data-step={stage.id}
              data-peek=""
              data-run={runId ?? undefined}
              data-pane={pane ?? undefined}
              data-tone={tone}
              aria-current={selectedId === stage.id ? 'true' : undefined}
              aria-label={label}
              title={label}
              draggable={movable}
              onDragStart={(e) => {
                setDragId(stage.id);
                e.dataTransfer.effectAllowed = 'move';
                e.dataTransfer.setData(STAGE_DRAG, stage.id);
              }}
              onDragEnd={endDrag}
              onDragOver={(e) => {
                if (!accepts(e) || dragId === stage.id) return;
                e.preventDefault();
                const side = sideOf(e, vertical);
                if (drop?.stageId !== stage.id || drop.side !== side) setDrop({ stageId: stage.id, side });
              }}
              onDragLeave={() => { if (drop?.stageId === stage.id) setDrop(null); }}
              onDrop={(e) => dropOn(e, stage.id, vertical)}
              onClick={() => onSelect(stage.id)}
            >
              <span className="gn-1">
                <NodeMark tone={tone} word={word} progress={stage.total ? stage.done / stage.total : undefined} />
                <span className="n num">{index}</span>
                <span className="stt">{stage.title}</span>
                {!compact && <RunsOnChip stage={stage} cloudOnly />}
                {compact && open > 0 && <BriefMark open={open} />}
                {compact && elapsed && <span className={'gt num' + (elapsed.live ? ' live' : '')}>{shortElapsed(elapsed.ms)}</span>}
              </span>
              {!compact && <>
                <span className="gn-ck">
                  {ticks.map(({ id, tick }) => <i key={id} className={'tk ' + tick} data-check={id} data-tick={tick} title={`${id} · ${TICK_WORD[tick]}`} />)}
                  {open > 0 && <BriefMark open={open} />}
                  {elapsed && <span className={'gt num' + (elapsed.live ? ' live' : '')}>{shortElapsed(elapsed.ms)}</span>}
                </span>
              </>}
            </button>
          );
        });
        return (
          <span key={column.group ? `g:${column.group}:${at}` : column.stages[0].id} className="gcol-wrap" role="presentation">
            {at > 0 && <span className={'gconn' + (previousDone ? ' done' : '')} aria-hidden="true" />}
            {column.stages.length > 1
              ? <div className={'gcol group' + (compact ? ' compact' : '')} data-group={column.group ?? undefined}>
                <span className="ghead">
                  <span className="gmark" title={`Parallel group "${column.group}": its ${column.stages.length} steps run at once and merge into the plan branch`}>∥ {column.group}{compact && <i> · {column.stages.length}</i>}</span>
                  {groupRunning > 0 && <span className="gmark-n">{groupRunning} running</span>}
                </span>
                {compact ? <div className="gcol-scroll">{nodes}</div> : nodes}
              </div>
              : <div className="gcol">{nodes}</div>}
          </span>
        );
      })}
      {onAdd && (
        <span className="gcol-wrap" role="presentation">
          <span className="gconn" aria-hidden="true" />
          <div className="gcol">
            <button type="button" role="listitem" className="gnode gadd" aria-label="Add step" title="Add a step at the end; to insert one elsewhere, drag a kind from the form onto a step" onClick={onAdd}>
              <span className="gn-1"><span className="gadd-plus" aria-hidden="true">+</span><span className="stt">Add step</span></span>
            </button>
          </div>
        </span>
      )}
      {base && <>
        <span className="gconn" aria-hidden="true" />
        <div className="gland" title={`Lands into ${base}`}><Icon name="branch" /><span>{base}</span></div>
      </>}
    </div>
  );
}
