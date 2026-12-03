import { usePool } from './store';
import { stageLocked, type Stage } from './pipeline-model';
import { stalledSince } from './stall-model';
import { useInflight, useStageInflight } from './Busy';
import { runKey, stageKey } from './inflight';
import { INTERRUPTED_LABEL, PAUSED_START_HINT, stageInterrupted, waitLabel } from './plan-status';
import type { MenuAction } from './StepDetail';
import type { StageAttempt } from './wire/snapshot';

export const STATUS_LABEL: Record<string, string> = {
  queued: 'Queued',
  running: 'Running',
  blocked: 'Blocked',
  done: 'Done',
  failed: 'Failed',
  skipped: 'Skipped',
};

export interface StepActions {
  stage: Stage;
  /** The newest attempt of the step, whatever its state; `attempt` is it while it is live. */
  latestAttempt: StageAttempt | undefined;
  attempt: StageAttempt | undefined;
  awaitingWorker: boolean;
  locked: boolean;
  /** Its title, kind and spec can be edited (unlocked, on an editable connection). */
  canEdit: boolean;
  tone: string;
  word: string;
  /** While an approve is in flight or queued behind Approve all, what the step reads meanwhile. */
  pendingWord: string | undefined;
  who: string;
  stalled: number | undefined;
  /** The worker's pane, when the UI has it. */
  workerPane: { id: string; runId: string; title: string } | undefined;
  /** Approve all holds this step until its turn. */
  queued: boolean;
  busy: boolean;
  /** Every action of the step, in menu order. */
  actions: MenuAction[];
  /** Move earlier / later in the plan (Alt+H / Alt+L on the graph, or drag its node); empty while it cannot move. */
  moves: MenuAction[];
}

/**
 * Whether a step can be moved: approved, not running or done, on an
 * editable connection (dragging its node, Alt+H/L, Move earlier/later).
 */
export function stepMovable(stage: Stage, conn: string): boolean {
  return stage.accepted && !stageLocked(stage) && (conn === 'live' || conn === 'demo');
}

/** The drop slot (`stageMove`) that moves the step at `index` one place earlier (-1) or later (1); null at an end. */
export function moveSlot(index: number, count: number, by: -1 | 1): number | null {
  if (index < 0) return null;
  if (by < 0) return index > 0 ? index - 1 : null;
  return index < count - 1 ? index + 2 : null;
}

/**
 * A step's state word and actions (Approve, Start, Retry, Retry worker,
 * Mark done, Edit, Remove), shared by the plan panel's Step tab and the
 * step view, so both offer the same commands with the same pending and
 * disabled states. `onEdit` opens the caller's edit form; `onRemove` runs
 * before the remove command (closing a dialog). Null once the step is gone.
 */
export function useStepActions(stageId: string, { onEdit, onRemove }: { onEdit: () => void; onRemove?: () => void }): StepActions | null {
  const s = usePool((st) => st.stages.find((x) => x.id === stageId));
  const index = usePool((st) => st.stages.findIndex((x) => x.id === stageId));
  const count = usePool((st) => st.stages.length);
  const runId = usePool((st) => st.runId);
  const paused = usePool((st) => !!st.runs.find((run) => run.id === st.runId)?.paused);
  // The daemon refuses to start a step while the plan waits for a sibling plan.
  const waiting = usePool((st) => {
    const run = st.runs.find((candidate) => candidate.id === st.runId);
    return run ? waitLabel(run, st.runs) : null;
  });
  const attempts = usePool((st) => st.attempts);
  const agents = usePool((st) => st.agents);
  const conn = usePool((st) => st.conn);
  const inflight = useStageInflight(stageId);
  const accepting = useInflight(stageKey(stageId, 'accept'));
  const statusPending = useInflight(stageKey(stageId, 'status'));
  const removing = useInflight(stageKey(stageId, 'remove'));
  const moving = useInflight(stageKey(stageId, 'move'));
  // Approve all: this step waits for its turn.
  const queued = usePool((st) => !!(st.runId && st.inflight[runKey(st.runId, 'accept-all')]?.queued?.includes(stageId)));
  if (!s) return null;
  const latestAttempt = [...attempts].reverse().find((a) => a.run_id === runId && a.stage_id === stageId);
  const attempt = latestAttempt && (latestAttempt.status === 'created' || latestAttempt.status === 'running') ? latestAttempt : undefined;
  const awaitingWorker = s.status === 'running' && !(attempt?.status === 'running' && attempt.agent_id);
  const locked = stageLocked(s);
  const interrupted = s.accepted && stageInterrupted(s, attempts.filter((a) => a.run_id === runId));
  // Approving: shown as approved at once; the snapshot settles it, a refusal reverts it.
  const approving = !s.accepted && !!accepting;
  const tone = approving ? 'waiting' : !s.accepted ? 'proposed' : awaitingWorker ? 'waiting' : interrupted ? 'interrupted' : s.status;
  const word = approving ? 'Approved, starting…' : queued && !s.accepted ? 'Approval queued' : !s.accepted ? 'Needs approval' : awaitingWorker ? 'Starting worker' : interrupted ? INTERRUPTED_LABEL : STATUS_LABEL[s.status] ?? s.status;
  const who = attempt?.agent_id ?? s.owner;
  const stalled = stalledSince(attempt);
  const assignedAgent = attempt?.agent_id ? agents.find((agent) => agent.id === attempt.agent_id) : undefined;
  const workerPane = assignedAgent && usePool.getState().core.ordered()
    .find((pane) => pane.id === assignedAgent.pane_id && pane.runId === runId);
  const canEdit = !locked && (conn === 'live' || conn === 'demo');

  const setStatus = (status: 'running' | 'done') => void usePool.getState().stageStatus(s.id, status);
  // A paused or waiting plan starts nothing: Start and Retry stay visible but explain why they are off.
  const pausedHint = paused ? PAUSED_START_HINT : waiting ? `${waiting}. Clear the wait in Plan settings to start now.` : undefined;
  // A command in flight shows on its own button and holds the step's other commands.
  const busy = !!inflight || queued;
  const starting = statusPending?.action === 'running' ? statusPending.label : undefined;
  const start: MenuAction = { label: 'Start', run: () => setStatus('running'), disabled: pausedHint, pending: starting, busy };
  const retry: MenuAction = { label: 'Retry', run: () => setStatus('running'), disabled: pausedHint, pending: starting, busy };
  const retryWorker: MenuAction = { label: 'Retry worker', run: () => setStatus('running'), disabled: pausedHint, pending: starting, busy };
  const markDone: MenuAction = { label: 'Mark done', run: () => setStatus('done'), pending: statusPending?.action === 'done' ? statusPending.label : undefined, busy };
  const approve: MenuAction = { label: 'Approve', run: () => void usePool.getState().stageAccept(s.id), pending: accepting?.label, busy };
  const stuck = s.status === 'failed' || s.status === 'blocked';
  const actions: MenuAction[] = [];
  if (!s.accepted) actions.push(approve);
  else if (s.status === 'queued') actions.push(start);
  else if (awaitingWorker) actions.push(retryWorker);
  else if (stuck) actions.push(retry);
  if (s.accepted && (s.status === 'running' || stuck)) actions.push(markDone);
  if (canEdit) actions.push({ label: 'Edit', run: onEdit });
  if (!locked) actions.push({ label: 'Remove', run: () => { onRemove?.(); void usePool.getState().stageRemove(s.id); }, danger: true, pending: removing?.label, busy });
  const moves: MenuAction[] = [];
  if (stepMovable(s, conn)) {
    for (const [label, by] of [['Move earlier', -1], ['Move later', 1]] as const) {
      const slot = moveSlot(index, count, by);
      if (slot !== null) moves.push({ label, run: () => void usePool.getState().stageMove(s.id, slot), pending: moving?.label, busy });
    }
  }
  const pendingWord = approving ? 'Approved, starting…' : queued && !s.accepted ? 'Approval queued' : undefined;
  return { stage: s, latestAttempt, attempt, awaitingWorker, locked, canEdit, tone, word, pendingWord, who, stalled, workerPane, queued, busy, actions, moves };
}
