/**
 * Commands in flight, keyed by their target: `stage:<id>:accept`,
 * `knowledge:<proposal id>`, `run:<id>:pause`. The store records one entry
 * while the daemon works on a command and until the snapshot shows its
 * effect (or SETTLE_CAP_MS passes); controls read it for a pending label,
 * a spinner and, after SLOW_MS, a slow hint.
 */

/** After this long a control says the daemon is still working. */
export const SLOW_MS = 2_000;
/** A command the daemon accepted stays pending at most this long waiting for the snapshot to show it. */
export const SETTLE_CAP_MS = 5_000;

/** Approving or starting a step dispatches a worker (git, worktree, setup) under the daemon's lock. */
export const WORKER_SLOW_HINT = 'Sambl is busy (starting a worker)…';
export const SLOW_HINT = 'Still working…';

export interface Inflight {
  /** What the command does, e.g. accept, remove, running, done, reject. */
  action: string;
  /** Present-tense label for the control: Approving…, Accepting… */
  label: string;
  /** Shown beside the control once `slow`. */
  hint: string;
  /** True after SLOW_MS without an answer. */
  slow: boolean;
  /** Approve all: steps approved so far of the batch. */
  progress?: { done: number; total: number };
  /** Approve all: steps still waiting for their turn. */
  queued?: string[];
}

export type StageAction = 'accept' | 'remove' | 'status' | 'move' | 'edit';
export const STAGE_ACTIONS: readonly StageAction[] = ['accept', 'remove', 'status', 'move', 'edit'];
export const stageKey = (stageId: string, action: StageAction) => `stage:${stageId}:${action}`;
export const knowledgeKey = (key: string) => `knowledge:${key}`;
export const runKey = (runId: string, action: 'pause' | 'settings' | 'accept-all') => `run:${runId}:${action}`;

export const STAGE_LABEL: Record<StageAction, string> = {
  accept: 'Approving…',
  remove: 'Removing…',
  status: 'Saving…',
  move: 'Moving…',
  edit: 'Saving…',
};

/** "Approving 3 of 5…": the step being approved now, counted from 1. */
export const approvingLabel = (done: number, total: number) => `Approving ${Math.min(done + 1, total)} of ${total}…`;
