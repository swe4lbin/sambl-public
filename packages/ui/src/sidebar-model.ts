import { isWaitingQuestion, type AttentionItem } from './attention-model';
import { parseTime } from './plan-status';
import { stalledSince } from './stall-model';
import { paneActivityState, type PaneTelemetry } from './store';
import type { Agent as WireAgent, StageAttempt as WireAttempt } from './wire/snapshot';

/**
 * sidebar-model: the open plan's agent rows under its sidebar row, the
 * orchestrator first, then its workers. Everything comes from the snapshot:
 * panes, agents, attempts, stages, pane lifecycle and output times.
 */

/** running: output in the last seconds (spinner); idle: live, quiet; asleep: kept conversation; stalled: the daemon found no progress; starting: a worker attempt without its pane yet; stopped: the agent exited. */
export type AgentRowState = 'running' | 'idle' | 'asleep' | 'stalled' | 'starting' | 'stopped';

export interface AgentRow {
  /** React key: the pane, or the attempt while it has no pane. */
  key: string;
  role: 'orchestrator' | 'worker';
  title: string;
  state: AgentRowState;
  /** The pane the row belongs to (the Terminal peek hook); null while a worker starts. */
  paneId: string | null;
  stageId: string | null;
  /** When the worker attempt started, for its elapsed time. */
  startedAt?: number;
  /** An agent question waiting for the user. */
  needsYou: boolean;
}

export const AGENT_STATE_LABEL: Record<AgentRowState, string> = {
  running: 'Working',
  idle: 'Idle',
  asleep: 'Asleep: a message or Wake resumes its conversation',
  stalled: 'Stalled: no visible progress',
  starting: 'Starting',
  stopped: 'Stopped',
};

interface PlanAgentInput {
  runId: string;
  /** The selected plan's orchestrator pane (store `orchestratorPaneId`). */
  orchestratorPaneId: string | null;
  panes: readonly { id: string; runId: string; title: string }[];
  paneMeta: Readonly<Record<string, PaneTelemetry | undefined>>;
  paneOutputAt: Readonly<Record<string, number | undefined>>;
  agents: readonly WireAgent[];
  attempts: readonly WireAttempt[];
  stages: readonly { id: string; title: string }[];
  attention: readonly AttentionItem[];
  now: number;
}

const ACTIVE = new Set(['created', 'running']);

function paneState(meta: PaneTelemetry | undefined, outputAt: number | undefined, now: number): AgentRowState {
  const activity = paneActivityState(meta, outputAt, now);
  return activity === 'Working' ? 'running' : activity === 'Sleeping' ? 'asleep' : activity === 'Stopped' ? 'stopped' : 'idle';
}

/** "1 Audit return flow": the step's place in the plan and its title. */
function stepTitle(stages: readonly { id: string; title: string }[], stageId: string): string | null {
  const index = stages.findIndex((stage) => stage.id === stageId);
  return index < 0 ? null : `${index + 1} ${stages[index].title}`;
}

export function planAgentRows(input: PlanAgentInput): AgentRow[] {
  const { runId, orchestratorPaneId, panes, paneMeta, paneOutputAt, agents, attempts, stages, attention, now } = input;
  const planPanes = panes.filter((pane) => pane.runId === runId);
  const asks = attention.filter((item) => item.runId === runId && isWaitingQuestion(item) && !item.withOrchestrator);
  const asking = (paneId: string | null, attempt?: WireAttempt, agentId?: string | null) => asks.some((item) =>
    (!!paneId && item.paneId === paneId) || (!!attempt && item.attemptId === attempt.id) || (!!agentId && item.agentId === agentId));
  const rows: AgentRow[] = [];
  const used = new Set<string>();

  const orchestrator = orchestratorPaneId ? planPanes.find((pane) => pane.id === orchestratorPaneId) : undefined;
  if (orchestrator) {
    used.add(orchestrator.id);
    const agent = agents.find((candidate) => candidate.pane_id === orchestrator.id);
    rows.push({
      key: orchestrator.id, role: 'orchestrator', title: 'Orchestrator', paneId: orchestrator.id, stageId: null,
      state: paneState(paneMeta[orchestrator.id], paneOutputAt[orchestrator.id], now),
      needsYou: asking(orchestrator.id, undefined, agent?.id),
    });
  }

  // Workers at work: one row per active attempt, on its pane once the agent has one.
  for (const attempt of attempts) {
    if (attempt.run_id !== runId || !ACTIVE.has(attempt.status)) continue;
    const agent = attempt.agent_id ? agents.find((candidate) => candidate.id === attempt.agent_id) : undefined;
    const pane = planPanes.find((candidate) => candidate.id === agent?.pane_id || candidate.id === `pane-${attempt.id}`);
    if (pane) used.add(pane.id);
    const stalled = stalledSince(attempt) !== undefined;
    const state: AgentRowState = stalled ? 'stalled'
      : pane ? paneState(paneMeta[pane.id], paneOutputAt[pane.id], now)
      : attempt.status === 'created' ? 'starting' : 'running';
    rows.push({
      key: pane?.id ?? attempt.id, role: 'worker', title: stepTitle(stages, attempt.stage_id) ?? pane?.title ?? `Attempt ${attempt.number}`,
      state, paneId: pane?.id ?? null, stageId: attempt.stage_id, startedAt: parseTime(attempt.started_at),
      needsYou: asking(pane?.id ?? null, attempt, attempt.agent_id),
    });
  }

  // Other agent panes of the plan (a worker whose attempt settled, a sleeping one): shown with their pane title.
  for (const pane of planPanes) {
    if (used.has(pane.id) || paneMeta[pane.id]?.kind !== 'agent') continue;
    rows.push({
      key: pane.id, role: 'worker', title: pane.title, paneId: pane.id, stageId: null,
      state: paneState(paneMeta[pane.id], paneOutputAt[pane.id], now),
      needsYou: asking(pane.id),
    });
  }
  return rows;
}

/** "42s", "26m", "3h", "2d": a compact elapsed time for a row's right edge. */
export function shortElapsed(ms: number): string {
  const secs = Math.max(0, Math.floor(ms / 1000));
  if (secs < 60) return `${secs}s`;
  const mins = Math.floor(secs / 60);
  if (mins < 60) return `${mins}m`;
  const hours = Math.floor(mins / 60);
  return hours < 48 ? `${hours}h` : `${Math.floor(hours / 24)}d`;
}
