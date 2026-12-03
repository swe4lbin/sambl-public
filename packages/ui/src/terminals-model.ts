/*
 * Terminals view model (v6, docs/mockups/v6/03-terminals.html): what a pane's
 * header and the status bar say and where the keyboard moves. Pure functions
 * over the store's records, so the pane tiles and the tests share them.
 */
import type { MarkKind } from './StatusMark';
import type { PaneTelemetry } from './store';
import type { StageAttempt as Attempt, Stage } from './wire/snapshot';
import { shortElapsed } from './sidebar-model';

/** An agent's one-letter glyph: its CLI (C Claude Code, O omp), else the first letter of its profile. */
export function agentGlyph(cli: string | undefined, profile: string): string {
  const name = (cli ?? '').toLowerCase() || profile.toLowerCase();
  if (name.includes('claude')) return 'C';
  if (name.includes('omp')) return 'O';
  return (profile.trim()[0] ?? 'A').toUpperCase();
}

/** What a tile header says about its pane (v6): a status mark and a grey word, a time after it where one is known. */
export interface TileState {
  mark: MarkKind;
  /** "asks you", "running", "idle", "asleep", "stopped". */
  word: string;
  /** "3m": how long it has run (a worker's attempt) or been quiet; empty when unknown. */
  time: string;
}

/**
 * A pane's state for its tile header: asleep or stopped first, then an open
 * question of its agent ("asks you", the amber mark), else running (with its
 * attempt's time) or idle (since its last output).
 */
export function paneTileState(input: {
  activity: 'Working' | 'Waiting' | 'Sleeping' | 'Stopped';
  /** An open brief of this pane that is no FYI. */
  asks: boolean;
  /** When the pane's running attempt started (a worker). */
  startedAt?: number;
  /** The pane's last output. */
  outputAt?: number;
  now: number;
}): TileState {
  const { activity, now } = input;
  if (activity === 'Sleeping') return { mark: 'asleep', word: 'asleep', time: '' };
  if (activity === 'Stopped') return { mark: 'skipped', word: 'stopped', time: '' };
  if (input.asks) return { mark: 'need', word: 'asks you', time: '' };
  if (activity === 'Working') return { mark: 'running', word: 'running', time: input.startedAt !== undefined ? shortElapsed(now - input.startedAt) : '' };
  return { mark: 'queued', word: 'idle', time: input.outputAt !== undefined ? shortElapsed(now - input.outputAt) : '' };
}

/** The Terminals status bar's counts: the view's panes, those awake (live) and those asleep. */
export function paneCounts(lifecycles: readonly (string | undefined)[]): { panes: number; live: number; asleep: number } {
  return {
    panes: lifecycles.length,
    live: lifecycles.filter((lifecycle) => lifecycle === 'live').length,
    asleep: lifecycles.filter((lifecycle) => lifecycle === 'sleeping').length,
  };
}

/** Where a pane works: its plan (or session) and, for a worker, its step. Both become mono links in the pane header. */
export interface PaneWhere {
  runId: string;
  /** The plan's or session's title. */
  runTitle: string;
  /** The step a worker pane runs (flat, so a shallow-compared selector sees no change): absent for orchestrators, sessions and shells. */
  stepId?: string;
  stepTitle?: string;
  /** 1-based in its plan. */
  stepNumber?: number;
}

export interface PaneWhereInput {
  paneId: string;
  runId: string;
  runTitle: string | undefined;
  /** The pane's plan's stages, in plan order (`stagesForRun`). */
  stages: readonly Pick<Stage, 'id' | 'title'>[];
  attempts: readonly Pick<Attempt, 'id' | 'run_id' | 'stage_id' | 'agent_id' | 'status'>[];
  agents: readonly { id: string; pane_id?: string | null }[];
}

/**
 * The step of a worker pane: the running attempt whose pane this is (by its
 * `pane-<attempt>` id or its agent), then that attempt's stage. A finished
 * attempt still names its step while its pane is open.
 */
export function paneWhere(input: PaneWhereInput): PaneWhere | null {
  const { paneId, runId, runTitle } = input;
  if (!runTitle) return null;
  const agentIds = new Set(input.agents.filter((agent) => agent.pane_id === paneId).map((agent) => agent.id));
  const byPane = input.attempts.filter((attempt) => attempt.run_id === runId && (paneId === `pane-${attempt.id}` || (attempt.agent_id && agentIds.has(attempt.agent_id))));
  const attempt = byPane.find((candidate) => candidate.status === 'running' || candidate.status === 'created') ?? byPane.at(-1);
  if (!attempt) return { runId, runTitle };
  const index = input.stages.findIndex((stage) => stage.id === attempt.stage_id);
  if (index < 0) return { runId, runTitle };
  return { runId, runTitle, stepId: attempt.stage_id, stepTitle: input.stages[index].title, stepNumber: index + 1 };
}

/** A pane's StatusMark: the turning arc while it works, faint while asleep, a slashed ring once stopped, else the quiet ring. All grey. */
export function paneMark(activity: 'Working' | 'Idle' | 'Waiting' | 'Sleeping' | 'Stopped'): MarkKind {
  switch (activity) {
    case 'Working': return 'running';
    case 'Sleeping': return 'asleep';
    case 'Stopped': return 'skipped';
    default: return 'queued';
  }
}

/**
 * What a sleeping pane's card says. A Claude pane the daemon could not find a
 * transcript for was never prompted: waking it starts a fresh conversation,
 * which the card says instead of "cannot resume". Any other refusal keeps the
 * daemon's reason. Everything else wakes on a message, conversation kept.
 */
export function sleepCardText(sleep: Pick<PaneTelemetry, 'sleep'>['sleep'] & object, ago: string | null): { text: string; fresh: boolean } {
  if (sleep.cannot_resume) {
    const neverPrompted = /never wrote a transcript|never (?:got|had|received) a (?:first )?prompt|no transcript/i.test(sleep.cannot_resume);
    return { text: neverPrompted ? 'never prompted · wakes into a fresh conversation' : 'cannot resume · wakes into a fresh conversation', fresh: true };
  }
  return { text: `${ago ? `${ago} · ` : ''}wakes on message`, fresh: false };
}

/** "5m ago" as the sleep card writes it: "5m". */
export function shortAgo(relative: string): string {
  return relative.replace(' ago', '').replace('just now', 'now').replace(/ (min|minutes?)\b/, 'm').replace(/ (h|hours?)\b/, 'h').replace(/ (d|days?)\b/, 'd');
}

export type PaneMove = 'ArrowLeft' | 'ArrowRight' | 'ArrowUp' | 'ArrowDown';

/**
 * The pane the arrow keys land on, among the tiles in grid order with
 * `columns` per row: left and right walk the order, up and down jump a row,
 * each clamped to the first and last pane (as the mockup moves). No focused
 * pane: the first one.
 */
export function movePane(ids: readonly string[], focusedId: string | null, key: PaneMove, columns: number): string | null {
  if (ids.length === 0) return null;
  const index = focusedId ? ids.indexOf(focusedId) : -1;
  if (index < 0) return ids[0];
  const step = key === 'ArrowRight' ? 1 : key === 'ArrowLeft' ? -1 : key === 'ArrowDown' ? Math.max(1, columns) : -Math.max(1, columns);
  return ids[Math.max(0, Math.min(ids.length - 1, index + step))];
}
