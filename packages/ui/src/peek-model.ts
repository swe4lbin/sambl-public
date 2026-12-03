/*
 * Terminal peek model (v4, docs/mockups/v4/src/app.js peekModel): what the
 * small read-only view next to a hovered or keyboard-focused step or agent
 * shows, and where it goes. Pure functions over the store's records so the
 * component and the tests share them.
 *
 * Any element carries the hook: `data-peek` marks it, `data-pane` names the
 * pane, `data-step` (or `data-stage`) the step and `data-run` the plan (sidebar agent rows,
 * Overview step segments and Now cells, pipeline graph nodes, brief cards'
 * step links).
 */
import type { StageAttempt, Brief } from './wire/snapshot';
import type { Stage } from './pipeline-model';
import type { PaneTelemetry } from './store';
import { paneActivityState } from './store';
import { openBriefsFor } from './briefs-model';
import { latestAttemptOf } from './pipeline-graph';
import { parseTime } from './plan-status';
import { shortElapsed } from './sidebar-model';
import { shortAgo } from './terminals-model';
import { relativeTime } from './home-model';

/** Hover: the mockup's 250 ms, 60 ms when moving from one open peek to the next. */
export const PEEK_HOVER_MS = 250;
export const PEEK_WARM_MS = 60;
/** The keyboard: 150 ms after focus lands, so a held arrow key does not flicker peeks. */
export const PEEK_KEY_MS = 150;
/** Leaving the item: the peek stays this long, so a mouse crossing a gap keeps it. */
export const PEEK_HIDE_MS = 140;
/** The close motion (motion.css: 100-160 ms). The element empties after it. */
export const PEEK_CLOSE_MS = 120;

export interface PeekTarget {
  paneId: string | null;
  stepId: string | null;
  runId: string | null;
}

/** The peek hook of an element: null when it has none. */
export function peekTargetOf(element: Element | null): PeekTarget | null {
  const hook = element?.closest<HTMLElement>('[data-peek]');
  if (!hook) return null;
  const { pane, step, stage, run } = hook.dataset;
  const stepId = step ?? stage ?? null;
  const runId = run ?? hook.closest<HTMLElement>('[data-plan]')?.dataset.plan ?? null;
  if (!pane && !stepId) return null;
  return { paneId: pane ?? null, stepId, runId };
}

/** Two targets name the same thing. */
export function sameTarget(a: PeekTarget | null, b: PeekTarget | null): boolean {
  if (!a || !b) return a === b;
  return a.paneId === b.paneId && a.stepId === b.stepId && a.runId === b.runId;
}

export type PeekState = 'running' | 'needs' | 'stalled' | 'done' | 'failed' | 'queued' | 'blocked' | 'asleep' | 'stopped' | 'idle';

export const PEEK_WORD: Record<PeekState, string> = {
  running: 'running', needs: 'waits on you', stalled: 'stalled', done: 'done', failed: 'failed', queued: 'queued', blocked: 'blocked',
  asleep: 'asleep', stopped: 'stopped', idle: 'idle',
};

/** How the peek gets its screen. */
export type PeekScreen =
  /** A live agent: one xterm bound to the pane's output (replay, then the window's stream). */
  | { kind: 'live'; agentId: string; size: { cols: number; rows: number } | null }
  /** Plain text: a sleeping pane's saved screen, a mounted pane's visible rows, the demo's lines. */
  | { kind: 'text'; text: string }
  /** No worker yet (a queued or proposed step), or a done step whose worker left nothing. */
  | { kind: 'none'; note: string };

export interface PeekModel {
  target: PeekTarget;
  /** The step's title, the pane's title or the role. */
  title: string;
  /** The step's 1-based number in its plan; absent for panes without a step. */
  n: number | null;
  /** The plan's or session's title, when known. */
  runTitle: string | null;
  /** The pane id (mono, in the header). */
  paneId: string | null;
  state: PeekState;
  word: string;
  /** Mono tail beside the state: elapsed, "asleep 2h", exit reason age. */
  when: string;
  screen: PeekScreen;
  /** The footer: what the screen is and what Enter does. */
  foot: string;
  live: boolean;
}

export interface PeekInput {
  target: PeekTarget;
  conn: string;
  now: number;
  runs: readonly { id: string; title: string }[];
  sessions: readonly { id: string; title: string }[];
  runStages: Record<string, readonly Stage[]>;
  attempts: readonly StageAttempt[];
  agents: readonly { id: string; pane_id?: string | null; run_id?: string | null }[];
  panes: readonly { id: string; runId: string; title: string }[];
  paneMeta: Record<string, PaneTelemetry | undefined>;
  paneOutputAt: Record<string, number | undefined>;
  briefs: readonly Brief[];
  attention: readonly { stageId?: string; kind?: string; agentId?: string }[];
  /** The visible rows of a mounted pane (store.handles[id].readVisible()); '' when it has none. */
  readVisible: (paneId: string) => string;
  /** Demo mode: the lines a pane would show. */
  demoScreen?: (paneId: string) => string | undefined;
}

/**
 * The pane of a step: the newest attempt's agent pane or `pane-<attempt>`,
 * among the panes the UI has (as overview-table.stepPanes picks).
 */
export function paneOfStep(input: Pick<PeekInput, 'attempts' | 'agents' | 'panes'>, runId: string, stepId: string): string | null {
  const ids = new Set(input.panes.map((pane) => pane.id));
  let best: { at: number; paneId: string } | null = null;
  for (const attempt of input.attempts) {
    if (attempt.run_id !== runId || attempt.stage_id !== stepId) continue;
    const agentPane = attempt.agent_id ? input.agents.find((agent) => agent.id === attempt.agent_id)?.pane_id : undefined;
    const paneId = [agentPane, `pane-${attempt.id}`].find((candidate): candidate is string => !!candidate && ids.has(candidate));
    if (!paneId) continue;
    const at = parseTime(attempt.started_at) ?? 0;
    if (!best || at >= best.at) best = { at, paneId };
  }
  return best?.paneId ?? null;
}

export function peekModel(input: PeekInput): PeekModel | null {
  const { target, now } = input;
  const runId = target.runId ?? (target.paneId ? input.panes.find((pane) => pane.id === target.paneId)?.runId ?? null : null);
  const stages = runId ? input.runStages[runId] ?? [] : [];
  const index = target.stepId ? stages.findIndex((stage) => stage.id === target.stepId) : -1;
  const stage = index >= 0 ? stages[index] : undefined;
  if (!stage && !target.paneId) return null;
  // A step's own worker pane first (a brief card names its step but carries the asker's pane), else the item's pane.
  const paneId = (runId && target.stepId ? paneOfStep(input, runId, target.stepId) : null) ?? target.paneId;
  const pane = paneId ? input.panes.find((candidate) => candidate.id === paneId) : undefined;
  const meta = paneId ? input.paneMeta[paneId] : undefined;
  const agentId = paneId ? input.agents.find((agent) => agent.pane_id === paneId)?.id ?? null : null;
  const latest = stage && runId ? latestAttemptOf(input.attempts, runId, stage.id) : undefined;
  const run = runId ? input.runs.find((candidate) => candidate.id === runId) ?? input.sessions.find((candidate) => candidate.id === runId) : undefined;
  const sleeping = meta?.lifecycle === 'sleeping';
  const stopped = meta?.lifecycle === 'stopped';

  // The state: the pane's sleep or stop first, then the step, then the pane's activity.
  let state: PeekState;
  if (sleeping) state = 'asleep';
  else if (stage) {
    const openBriefs = runId ? openBriefsFor(input.briefs, { runId, stageId: stage.id }).length : 0;
    const stalled = input.attention.some((item) => item.kind === 'worker-stalled' && (item.stageId === stage.id || (agentId !== null && item.agentId === agentId)));
    const waits = input.attention.some((item) => item.stageId === stage.id && item.kind !== 'worker-stalled');
    if (stage.status === 'done' || stage.status === 'skipped') state = 'done';
    else if (stage.status === 'failed' || latest?.status === 'failed') state = 'failed';
    else if (openBriefs > 0 || waits) state = 'needs';
    else if (stalled) state = 'stalled';
    else if (stage.status === 'running' || latest?.status === 'running' || latest?.status === 'created') state = pane ? 'running' : 'queued';
    else if (stage.status === 'blocked') state = 'blocked';
    else state = pane && !stopped ? 'running' : 'queued';
  } else if (stopped) state = 'stopped';
  else {
    const activity = paneActivityState(meta, paneId ? input.paneOutputAt[paneId] : undefined, now);
    // 'Waiting' is a quiet pane (no output for a while), not a question: briefs name those.
    state = activity === 'Working' ? 'running' : activity === 'Stopped' ? 'stopped' : 'idle';
  }

  // The mono tail: how long it runs, or since when it sleeps or ended.
  let when = '';
  const started = parseTime(latest?.started_at);
  const finished = parseTime(latest?.finished_at);
  if (sleeping) when = meta?.sleep?.at ? shortAgo(relativeTime(parseTime(meta.sleep.at) ?? now, now)) : '';
  else if (state === 'running' || state === 'needs' || state === 'stalled') when = started !== undefined ? shortElapsed(now - started) : '';
  else if ((state === 'done' || state === 'failed') && finished !== undefined) when = `${shortAgo(relativeTime(finished, now))} ago`;

  // The screen.
  const noWorker = state === 'queued' || state === 'blocked';
  let screen: PeekScreen;
  if (sleeping) {
    const text = meta?.sleep?.screen || (paneId && input.conn === 'demo' ? input.demoScreen?.(paneId) ?? '' : '');
    screen = text ? { kind: 'text', text } : { kind: 'none', note: 'asleep · no screen was saved before it went to sleep' };
  }
  else if (!paneId || noWorker && !pane) {
    screen = { kind: 'none', note: state === 'done' ? (latest?.exit_reason ? `worker exited · ${latest.exit_reason}` : 'done · its worker has exited, no screen kept') : state === 'failed' && latest?.exit_reason ? latest.exit_reason : stage?.status === 'blocked' ? 'blocked · waits for the steps before it' : stage?.accepted === false ? 'proposed · waits for your approval' : 'queued · starts a fresh worker when its turn comes' };
  } else if (input.conn === 'live' && agentId && !stopped) screen = { kind: 'live', agentId, size: meta?.size ?? null };
  else {
    const text = input.readVisible(paneId) || (input.conn === 'demo' ? input.demoScreen?.(paneId) ?? '' : '');
    screen = text ? { kind: 'text', text } : { kind: 'none', note: stopped ? 'stopped · the pane has no screen' : 'no output yet' };
  }
  const live = screen.kind === 'live';

  const title = stage?.title ?? pane?.title ?? paneId ?? '';
  const foot = sleeping ? 'asleep · a message wakes it, conversation kept'
    : noWorker && !pane ? 'no worker yet'
    : state === 'done' && !pane ? 'worker exited'
    : `${live ? 'live' : 'last screen'} · ${stage ? 'worker' : agentId ? 'agent' : 'terminal'}`;
  return {
    target, title, n: index >= 0 ? index + 1 : null, runTitle: run?.title ?? null, paneId: paneId ?? null,
    state, word: PEEK_WORD[state], when, screen, foot, live,
  };
}

/** The last `max` lines of a screen, trailing blanks dropped. */
export function tailLines(text: string, max = 14): string[] {
  const lines = text.replace(/\r/g, '').split('\n');
  while (lines.length && !lines[lines.length - 1].trim()) lines.pop();
  return lines.slice(-max);
}

export type PeekSide = 'right' | 'left' | 'below' | 'above';

export interface PeekPlace { x: number; y: number; side: PeekSide }

/**
 * Where the peek goes: to the right of the item when it fits, else to the
 * left, else below, else above; clamped inside the viewport with an 8 px
 * margin and 6 px off the item (the mockup's placePeek).
 */
export function placePeek(anchor: { left: number; top: number; right: number; bottom: number }, size: { width: number; height: number }, viewport: { width: number; height: number }): PeekPlace {
  const gap = 6, margin = 8;
  const clampY = (y: number) => Math.max(margin, Math.min(viewport.height - size.height - margin, y));
  const clampX = (x: number) => Math.max(margin, Math.min(viewport.width - size.width - margin, x));
  const centreY = anchor.top + (anchor.bottom - anchor.top) / 2 - size.height / 2;
  if (anchor.right + gap + size.width + margin <= viewport.width) return { x: anchor.right + gap, y: clampY(centreY), side: 'right' };
  if (anchor.left - gap - size.width >= margin) return { x: anchor.left - gap - size.width, y: clampY(centreY), side: 'left' };
  if (anchor.bottom + gap + size.height + margin <= viewport.height) return { x: clampX(anchor.left), y: anchor.bottom + gap, side: 'below' };
  return { x: clampX(anchor.left), y: clampY(anchor.top - gap - size.height), side: 'above' };
}
