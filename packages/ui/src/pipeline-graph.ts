/**
 * pipeline-graph: the pure model behind the Plan view's pipeline graph
 * (PipelineGraph.tsx). Steps become nodes, adjacent steps of one parallel
 * group a column, and each node carries what the snapshot knows about it: its
 * tone, the ticks of its checks, its open briefs, the pane of its worker and
 * how long it has run. Everything here is data in, data out.
 */
import type { Check } from './checks-model';
import type { Stage, StageStatus } from './pipeline-model';
import type { AgentRow } from './sidebar-model';
import { parseTime } from './plan-status';
import type { StageAttempt } from './wire/snapshot';

/** One column of the graph: a single step, or the steps of one parallel group side by side. */
export interface GraphColumn { group: string | null; stages: Stage[] }

/** Adjacent steps sharing a parallel group form one column; every other step is a column of its own. */
export function graphColumns(stages: readonly Stage[]): GraphColumn[] {
  const columns: GraphColumn[] = [];
  for (const stage of stages) {
    const last = columns[columns.length - 1];
    const group = stage.parallelGroup || null;
    if (group && last && last.group === group) last.stages.push(stage);
    else columns.push({ group, stages: [stage] });
  }
  return columns;
}

/** A step's tone on its node: `proposed` until approved, `waiting` while its worker starts, else its status. */
export type NodeTone = 'proposed' | 'waiting' | StageStatus;

const ACTIVE = new Set(['created', 'running']);

/** The step's latest attempt (the attempts come oldest first). */
export function latestAttemptOf(attempts: readonly StageAttempt[], runId: string | null, stageId: string): StageAttempt | undefined {
  for (let index = attempts.length - 1; index >= 0; index -= 1) {
    const attempt = attempts[index];
    if (attempt.run_id === runId && attempt.stage_id === stageId) return attempt;
  }
  return undefined;
}

export function nodeTone(stage: Stage, latest: StageAttempt | undefined): NodeTone {
  if (!stage.accepted) return 'proposed';
  if (stage.status === 'running' && !(latest?.status === 'running' && latest.agent_id)) return 'waiting';
  return stage.status;
}

/** A check's mark on its step: passed, failed (or timed out) or still running. Cancelled and interrupted checks leave no mark. */
export type CheckTick = 'pass' | 'fail' | 'run';

export function tickOf(check: Pick<Check, 'status'>): CheckTick | null {
  switch (check.status) {
    case 'pass': return 'pass';
    case 'fail': case 'timeout': return 'fail';
    case 'running': return 'run';
    default: return null;
  }
}

/** The ticks of a step's checks, oldest first. */
export function stepCheckTicks(checks: readonly Check[], runId: string | null, stageId: string): { id: string; tick: CheckTick }[] {
  return checks
    .filter((check) => check.run_id === runId && check.stage_id === stageId)
    .map((check) => ({ check, at: parseTime(check.started_at) ?? 0 }))
    .sort((a, b) => a.at - b.at)
    .flatMap(({ check }) => { const tick = tickOf(check); return tick ? [{ id: check.id, tick }] : []; });
}

/** How long the step's latest attempt ran: still ticking while it is active. */
export function stepElapsed(latest: StageAttempt | undefined, now: number): { ms: number; live: boolean } | null {
  const started = parseTime(latest?.started_at);
  if (!latest || started === undefined) return null;
  if (ACTIVE.has(latest.status)) return { ms: Math.max(0, now - started), live: true };
  const finished = parseTime(latest.finished_at);
  return finished === undefined ? null : { ms: Math.max(0, finished - started), live: false };
}

/** The pane each step's worker has, from the plan's agent rows (sidebar-model). */
export function stepPanes(rows: readonly AgentRow[]): Record<string, string> {
  const panes: Record<string, string> = {};
  for (const row of rows) if (row.role === 'worker' && row.stageId && row.paneId && !panes[row.stageId]) panes[row.stageId] = row.paneId;
  return panes;
}

/** The step H/L lands on: the previous or next one, clamped to the ends; the first (or last) when nothing is selected. */
export function neighbourStep(stages: readonly Pick<Stage, 'id'>[], currentId: string | null, direction: 1 | -1): string | null {
  if (!stages.length) return null;
  const at = currentId ? stages.findIndex((stage) => stage.id === currentId) : -1;
  if (at < 0) return stages[direction > 0 ? 0 : stages.length - 1].id;
  return stages[Math.max(0, Math.min(stages.length - 1, at + direction))].id;
}

/** The step the panel shows when none was chosen: the first running one, else the first. */
export function defaultStep(stages: readonly Stage[]): string | null {
  return (stages.find((stage) => stage.status === 'running') ?? stages[0])?.id ?? null;
}

/* ---- Following the current step; folding and summarising finished ones ---- */

/** A finished step: done or skipped. */
export function stepFinished(stage: Pick<Stage, 'status'>): boolean {
  return stage.status === 'done' || stage.status === 'skipped';
}

/** Every step approved and finished (landed or not): the Plan view shows the done overview. */
export function planDone(stages: readonly Pick<Stage, 'status' | 'accepted'>[]): boolean {
  return stages.length > 0 && stages.every((stage) => stage.accepted && stepFinished(stage));
}

/**
 * The step the Plan view follows while a plan is in progress: the first one
 * waiting on the user (an approval, or one in `waiting`: an open brief, a
 * worker's question), else the first failed or blocked one, else the earliest
 * running one, else the next queued one. None for a done or empty plan.
 */
export function focusStep(stages: readonly Stage[], waiting: ReadonlySet<string> = new Set()): string | null {
  if (planDone(stages)) return null;
  const open = stages.filter((stage) => !stepFinished(stage));
  return (open.find((stage) => !stage.accepted || waiting.has(stage.id))
    ?? open.find((stage) => stage.status === 'failed' || stage.status === 'blocked')
    ?? open.find((stage) => stage.status === 'running')
    ?? open.find((stage) => stage.status === 'queued'))?.id ?? null;
}

/** The steps waiting on the user beyond approvals: open briefs to the user, and workers whose question waits (agent rows with `needsYou`). */
export function stepsWaitingOnYou(stageIds: readonly string[], briefs: readonly { run_id?: string | null; stage_id?: string | null; status: string; to: string }[], runId: string | null, rows: readonly Pick<AgentRow, 'stageId' | 'needsYou'>[] = []): Set<string> {
  const known = new Set(stageIds);
  const waiting = new Set<string>();
  for (const brief of briefs) if (brief.status === 'open' && brief.to === 'user' && brief.run_id === runId && brief.stage_id && known.has(brief.stage_id)) waiting.add(brief.stage_id);
  for (const row of rows) if (row.needsYou && row.stageId && known.has(row.stageId)) waiting.add(row.stageId);
  return waiting;
}

/** More finished steps than this before the focus step fold into one "N done" node. */
export const FOLD_AFTER = 3;

/** Columns `from` (inclusive) to `to` (exclusive) fold into one node holding `stages`. */
export interface DoneFold { from: number; to: number; stages: Stage[] }

/**
 * The finished columns to fold before the focus step: the unbroken run of
 * finished columns right before the focus column, when it holds more than
 * FOLD_AFTER steps, minus its last column (one finished step stays in view
 * before the focus). Null when nothing (or a single step) would fold.
 */
export function doneFold(columns: readonly GraphColumn[], focusId: string | null): DoneFold | null {
  if (!focusId) return null;
  const at = columns.findIndex((column) => column.stages.some((stage) => stage.id === focusId));
  if (at < 1) return null;
  let from = at;
  while (from > 0 && columns[from - 1].stages.every(stepFinished)) from -= 1;
  const run = columns.slice(from, at);
  if (run.reduce((n, column) => n + column.stages.length, 0) <= FOLD_AFTER) return null;
  const stages = run.slice(0, -1).flatMap((column) => column.stages);
  return stages.length > 1 ? { from, to: at - 1, stages } : null;
}

/** A step's attempts and how long they took: first start to last finish (to now while one is active). */
export function stepTimes(attempts: readonly StageAttempt[], runId: string | null, stageId: string, now: number): { attempts: number; ms: number | null } {
  const own = attempts.filter((attempt) => attempt.run_id === runId && attempt.stage_id === stageId);
  const span = timeSpan(own, now);
  return { attempts: own.length, ms: span ? span.end - span.start : null };
}

function timeSpan(attempts: readonly StageAttempt[], now: number): { start: number; end: number } | null {
  let start = Infinity;
  let end = -Infinity;
  for (const attempt of attempts) {
    const began = parseTime(attempt.started_at);
    if (began === undefined) continue;
    start = Math.min(start, began);
    end = Math.max(end, ACTIVE.has(attempt.status) ? now : parseTime(attempt.finished_at) ?? began);
  }
  return start === Infinity ? null : { start, end: Math.max(start, end) };
}

/** "3h 12m", "45m", "40s": a duration in at most two units. */
export function compactDuration(ms: number): string {
  const secs = Math.max(0, Math.floor(ms / 1000));
  if (secs < 60) return `${secs}s`;
  const mins = Math.floor(secs / 60);
  if (mins < 60) return `${mins}m`;
  const hours = Math.floor(mins / 60);
  if (hours < 48) return mins % 60 ? `${hours}h ${mins % 60}m` : `${hours}h`;
  const days = Math.floor(hours / 24);
  return hours % 24 ? `${days}d ${hours % 24}h` : `${days}d`;
}

/** What a done plan's overview line says, all from the snapshot. */
export interface DoneSummary {
  /** Done steps (skipped ones are counted apart) of all steps. */
  done: number;
  skipped: number;
  total: number;
  /** First attempt start to last attempt finish; null without timed attempts. */
  wallMs: number | null;
  attempts: number;
  checksPassed: number;
  checksFailed: number;
  /** The latest Verify plan check, else the Verify plan step's own state; null when the plan has neither. */
  verify: 'passed' | 'failed' | 'running' | 'skipped' | null;
}

export function doneSummary(stages: readonly Stage[], attempts: readonly StageAttempt[], checks: readonly Check[], runId: string | null, now: number): DoneSummary {
  const own = attempts.filter((attempt) => attempt.run_id === runId && stages.some((stage) => stage.id === attempt.stage_id));
  const span = timeSpan(own, now);
  const runChecks = checks.filter((check) => check.run_id === runId);
  const ticks = runChecks.map(tickOf);
  const finals = runChecks
    .filter((check) => check.purpose === 'final-verification')
    .sort((a, b) => (parseTime(a.started_at) ?? 0) - (parseTime(b.started_at) ?? 0));
  const finalTick = finals.length ? tickOf(finals[finals.length - 1]) : null;
  const verifyStage = stages.find((stage) => stage.autoAdded);
  const verify: DoneSummary['verify'] = finalTick === 'pass' ? 'passed' : finalTick === 'fail' ? 'failed' : finalTick === 'run' ? 'running'
    : !verifyStage ? null
    : verifyStage.status === 'skipped' ? 'skipped' : verifyStage.status === 'done' ? 'passed' : verifyStage.status === 'failed' ? 'failed' : null;
  return {
    done: stages.filter((stage) => stage.status === 'done').length,
    skipped: stages.filter((stage) => stage.status === 'skipped').length,
    total: stages.length,
    wallMs: span ? span.end - span.start : null,
    attempts: own.length,
    checksPassed: ticks.filter((tick) => tick === 'pass').length,
    checksFailed: ticks.filter((tick) => tick === 'fail').length,
    verify,
  };
}

/** A tile's mark on the done map: red when the step's latest check failed, else grey done (or skipped). */
export function tileMark(stage: Pick<Stage, 'status'>, ticks: readonly { tick: CheckTick }[]): 'done' | 'skipped' | 'fail' {
  if (stage.status === 'failed' || ticks[ticks.length - 1]?.tick === 'fail') return 'fail';
  return stage.status === 'skipped' ? 'skipped' : 'done';
}
