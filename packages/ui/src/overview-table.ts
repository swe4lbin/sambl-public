/**
 * overview-table: pure derivations for the Overview's plan table (v4): one
 * segment per step with its worker's pane, the Now cell (the step that waits
 * on the user, else the one that runs, else why nothing runs), the filters
 * the snapshot backs, the Recent sort, and the keyboard moves (J/K rows,
 * H/L steps).
 */
import type { Stage } from './pipeline-model';
import { parseTime, type NeedAttempt, type NeedKind, type PlanStatus } from './plan-status';
import type { AgentRowState } from './sidebar-model';
import type { LandPhase } from './overview-tree';

/* ------------------------------------------------------------------ */
/* Steps                                                               */
/* ------------------------------------------------------------------ */

/** A step's segment in the Steps column. `needs` is a step with an open need (a question, a blocked step). */
export type SegmentStatus = 'done' | 'running' | 'needs' | 'failed' | 'queued' | 'proposed' | 'skipped';

export interface StepSegment {
  id: string;
  /** 1-based place in the plan. */
  n: number;
  title: string;
  status: SegmentStatus;
  /** Work items done, 0..1. */
  fill: number;
  /** The pane of its worker (the Terminal peek hook); null without one. */
  paneId: string | null;
  /** Steps of one parallel group stack in one slot. */
  group: string | null;
}

export interface SegmentInput {
  stages: readonly Pick<Stage, 'id' | 'title' | 'status' | 'done' | 'total' | 'accepted' | 'parallelGroup'>[];
  /** Step ids with an open need (needsYouItems). */
  needStageIds: ReadonlySet<string>;
  /** The pane of each step's newest attempt (stepPanes). */
  paneOf: (stageId: string) => string | null;
}

/** One segment per step: status, fill and pane. */
export function stepSegments(input: SegmentInput): StepSegment[] {
  return input.stages.map((stage, index) => {
    const status: SegmentStatus = !stage.accepted ? 'proposed'
      : stage.status === 'failed' ? 'failed'
      : input.needStageIds.has(stage.id) || stage.status === 'blocked' ? 'needs'
      : stage.status === 'done' ? 'done'
      : stage.status === 'running' ? 'running'
      : stage.status === 'skipped' ? 'skipped'
      : 'queued';
    const ratio = stage.total ? stage.done / stage.total : 0;
    const fill = status === 'done' || status === 'skipped' ? 1
      : status === 'running' || status === 'needs' || status === 'failed' ? Math.max(0.18, ratio)
      : 0;
    return { id: stage.id, n: index + 1, title: stage.title, status, fill, paneId: input.paneOf(stage.id), group: stage.parallelGroup ?? null };
  });
}

/** Segments in their slots: a parallel group's steps share one. */
export function segmentSlots(segments: readonly StepSegment[]): StepSegment[][] {
  const slots: StepSegment[][] = [];
  const byGroup = new Map<string, StepSegment[]>();
  for (const segment of segments) {
    if (!segment.group) { slots.push([segment]); continue; }
    const slot = byGroup.get(segment.group);
    if (slot) slot.push(segment);
    else { const fresh = [segment]; byGroup.set(segment.group, fresh); slots.push(fresh); }
  }
  return slots;
}

/**
 * Each step's pane: the pane of its newest attempt (the agent's, or the
 * attempt's own `pane-<id>`), while that pane exists. Attempts whose panes
 * are gone give nothing.
 */
export function stepPanes(input: {
  runId: string;
  attempts: readonly Pick<NeedAttempt, 'id' | 'run_id' | 'stage_id' | 'agent_id' | 'started_at'>[];
  agents: readonly { id: string; pane_id: string }[];
  paneIds: ReadonlySet<string>;
}): Map<string, string> {
  const newest = new Map<string, { at: number; paneId: string }>();
  for (const attempt of input.attempts) {
    if (attempt.run_id !== input.runId) continue;
    const agentPane = attempt.agent_id ? input.agents.find((agent) => agent.id === attempt.agent_id)?.pane_id : undefined;
    const paneId = [agentPane, `pane-${attempt.id}`].find((candidate): candidate is string => !!candidate && input.paneIds.has(candidate));
    if (!paneId) continue;
    const at = parseTime(attempt.started_at) ?? 0;
    const known = newest.get(attempt.stage_id);
    if (!known || at >= known.at) newest.set(attempt.stage_id, { at, paneId });
  }
  return new Map([...newest].map(([stageId, { paneId }]) => [stageId, paneId]));
}

/* ------------------------------------------------------------------ */
/* Now                                                                 */
/* ------------------------------------------------------------------ */

/** The Now cell: the step that waits on the user, else the one that runs, else why nothing runs. */
export interface NowCell {
  kind: 'need' | 'run' | 'quiet';
  /** The step it names, if any. */
  stepId?: string;
  n?: number;
  label: string;
  /** Mono tail: "brief 9m", "stalled 14m", "idle 3m", "17m", "3 queued". */
  meta?: string;
  /** Other steps running beside it. */
  others: number;
  /** The pane to peek: the step's worker, else the orchestrator. */
  paneId: string | null;
  /** The quiet glyph: what the plan waits for. */
  glyph?: 'wait' | 'paused' | 'done' | 'land' | 'queued';
}

export interface NowInput {
  status: PlanStatus;
  segments: readonly StepSegment[];
  /** The most urgent counted need of a step, for the meta ("asks 9m", "failed 40m"). */
  needOf: (stageId: string) => { kind: NeedKind; briefId?: string; at?: number } | undefined;
  /** A running step's agent, as the sidebar's agent rows see it. */
  agentOf: (stageId: string) => { state: AgentRowState; startedAt?: number } | undefined;
  orchestratorPaneId: string | null;
  /** planDoing's line, for the quiet states and approvals. */
  doing: string;
  land: LandPhase;
  now: number;
}

const NEED_WORD: Record<NeedKind, string> = { question: 'asks', attention: 'needs you', approval: 'approve', blocked: 'blocked', failed: 'failed', replied: 'replied' };

/** "now", "3m", "2h", "4d": a compact age for the table. */
export function shortAge(at: number, now: number): string {
  const seconds = Math.max(0, Math.floor((now - at) / 1000));
  if (seconds < 60) return 'now';
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours}h`;
  return `${Math.floor(hours / 24)}d`;
}

/** Active in the last five minutes: the age reads brighter. */
export const isHot = (at: number, now: number) => now - at < 5 * 60_000;

export function nowCell(input: NowInput): NowCell {
  const { segments, now } = input;
  const running = segments.filter((segment) => segment.status === 'running');
  const others = (step: StepSegment) => running.filter((candidate) => candidate.id !== step.id).length;
  const needing = segments.find((segment) => segment.status === 'needs' || segment.status === 'failed');
  if (needing) {
    const need = input.needOf(needing.id);
    const word = need ? (need.briefId ? 'brief' : NEED_WORD[need.kind]) : needing.status === 'failed' ? 'failed' : 'blocked';
    const meta = need?.at !== undefined ? `${word} ${shortAge(need.at, now)}` : word;
    return { kind: 'need', stepId: needing.id, n: needing.n, label: needing.title, meta, others: others(needing), paneId: needing.paneId ?? input.orchestratorPaneId };
  }
  if (input.status === 'needs-approval' && !running.length) {
    return { kind: 'need', label: input.doing, others: 0, paneId: input.orchestratorPaneId };
  }
  const first = running[0];
  if (first && input.status !== 'paused') {
    const agent = input.agentOf(first.id);
    const elapsed = agent?.startedAt !== undefined ? shortAge(agent.startedAt, now) : undefined;
    const state = agent?.state;
    const meta = state === 'stalled' ? `stalled${elapsed ? ' ' + elapsed : ''}`
      : state === 'idle' ? `idle${elapsed ? ' ' + elapsed : ''}`
      : state === 'starting' ? 'starting'
      : state === 'asleep' ? 'asleep'
      : elapsed;
    return { kind: 'run', stepId: first.id, n: first.n, label: first.title, meta, others: others(first), paneId: first.paneId ?? input.orchestratorPaneId };
  }
  const queued = segments.filter((segment) => segment.status === 'queued').length;
  const glyph: NowCell['glyph'] = input.status === 'waiting' ? 'wait'
    : input.status === 'paused' ? 'paused'
    : input.status === 'done' ? (input.land === 'ready' ? 'land' : 'done')
    : 'queued';
  return {
    kind: 'quiet', label: input.doing, others: 0, paneId: input.orchestratorPaneId, glyph,
    meta: input.status === 'paused' && queued ? `${queued} queued` : undefined,
  };
}

/**
 * Every step that waits on the user or runs, each as its own Now cell
 * (needing steps first, in plan order): the phone's plan screen lists them
 * all where the table's Now names one and counts the others. Without one,
 * the plan's Now cell (why nothing runs).
 */
export function currentStepCells(input: NowInput): NowCell[] {
  const needing = input.segments.filter((segment) => segment.status === 'needs' || segment.status === 'failed');
  const running = input.status === 'paused' ? [] : input.segments.filter((segment) => segment.status === 'running');
  const cells = [...needing, ...running].map((segment) => ({ ...nowCell({ ...input, segments: [segment] }), others: 0 }));
  return cells.length ? cells : [nowCell(input)];
}

/* ------------------------------------------------------------------ */
/* Filters and sort                                                    */
/* ------------------------------------------------------------------ */

/** Only filters the snapshot backs: needs, plan status, a session's liveness. Done reads the plans behind the done fold. */
export type RowFilter = 'all' | 'needs' | 'running' | 'waiting' | 'done';
export const ROW_FILTERS: readonly { id: RowFilter; label: string }[] = [
  { id: 'all', label: 'All plans' }, { id: 'needs', label: 'Needs you' }, { id: 'running', label: 'Running' }, { id: 'waiting', label: 'Waiting' }, { id: 'done', label: 'Done' },
];

/** What a row is, for the filters: a plan's status and whether a step runs (hasRunningStep), or a session's live / sleeping / idle. */
export interface RowFacts { needs: number; status: PlanStatus | 'live' | 'sleeping' | 'idle'; running?: boolean }

export function rowPasses(filter: RowFilter, row: RowFacts): boolean {
  switch (filter) {
    case 'needs': return row.needs > 0;
    case 'running': return !!row.running || row.status === 'running' || row.status === 'live';
    case 'waiting': return row.status === 'waiting' || row.status === 'paused' || row.status === 'sleeping';
    case 'done': return row.status === 'done';
    default: return true;
  }
}

export type RowSort = 'tree' | 'recent';

/** Rows most recently active first (undated last), a stable sort. */
export function byRecent<T>(rows: readonly T[], lastAt: (row: T) => number | undefined): T[] {
  return rows
    .map((row, index) => ({ row, index, at: lastAt(row) ?? -Infinity }))
    .sort((a, b) => b.at - a.at || a.index - b.index)
    .map(({ row }) => row);
}

/* ------------------------------------------------------------------ */
/* Keyboard                                                            */
/* ------------------------------------------------------------------ */

/** J/K: the next or previous row; from none, J takes the first and K the last; the ends hold. */
export function moveRow(ids: readonly string[], current: string | null, delta: 1 | -1): string | null {
  if (!ids.length) return null;
  const index = current ? ids.indexOf(current) : -1;
  if (index < 0) return delta > 0 ? ids[0] : ids[ids.length - 1];
  return ids[Math.max(0, Math.min(ids.length - 1, index + delta))];
}

/** H/L: the next or previous step of the row; from none, L takes the first and H the last. */
export function moveStep(ids: readonly string[], current: string | null, forward: boolean): string | null {
  if (!ids.length) return null;
  const index = current ? ids.indexOf(current) : -1;
  if (index < 0) return forward ? ids[0] : ids[ids.length - 1];
  return ids[Math.max(0, Math.min(ids.length - 1, index + (forward ? 1 : -1)))];
}
