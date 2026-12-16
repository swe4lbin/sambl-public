/**
 * pipeline-model: pure ordered-stage logic. Mirrors the daemon guards
 * (Done locked, Running no-remove/move) so the UI disables what the
 * daemon would reject — the daemon remains the authority.
 */
import type { StageLevelFields } from './testing-model';
import type { RunsOn } from './wire/snapshot';

export type StageStatus = 'queued' | 'running' | 'blocked' | 'done' | 'failed' | 'skipped';

/** `StageLevelFields`: the stage's own testing level (unset = the plan's default), its reason and who set it. */
export interface Stage extends StageLevelFields {
  id: string;
  kind: string;
  title: string;
  /** free-form brief: what "done" means. Human or agent written. */
  spec: string;
  status: StageStatus;
  done: number;
  total: number;
  owner: string;
  accepted: boolean;
  /** Accepted by the daemon when proposed, because auto-accept stages was on. */
  autoAccepted?: boolean;
  /** Stages sharing a group are eligible for concurrent dispatch. */
  parallelGroup?: string | null;
  /** Added by Sambl itself (the Verify plan stage); the user may remove it. */
  autoAdded?: boolean;
  /** Where the step's worker runs, when it chose (`runs_on`); unset = this PC. */
  runsOn?: RunsOn | null;
  /** Why it runs on this PC (`local_reason`). */
  localReason?: string;
}

export function stageLocked(s: Stage): boolean {
  return s.status === 'done' || s.status === 'running';
}

export function moveStage(stages: Stage[], id: string, to: number): Stage[] {
  const from = stages.findIndex((s) => s.id === id);
  if (from < 0) return stages;
  if (stageLocked(stages[from])) return stages;
  const next = stages.slice();
  const [moved] = next.splice(from, 1);
  next.splice(to > from ? to - 1 : to, 0, moved);
  return next;
}

export function removeStage(stages: Stage[], id: string): Stage[] {
  const s = stages.find((x) => x.id === id);
  if (!s || stageLocked(s)) return stages;
  return stages.filter((x) => x.id !== id);
}

export function acceptStage(stages: Stage[], id: string): Stage[] {
  return stages.map((s) => (s.id === id ? { ...s, accepted: true } : s));
}

