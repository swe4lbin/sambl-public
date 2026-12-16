/*
 * The step view's model (StepView.tsx): a step's attempts with their worker
 * reports and messages, and the layout (the split between details and the
 * terminal, which side has the whole width). Pure functions over the
 * store's records, so the component and the tests share them.
 */
import type { OrchestrationMessage, StageAttempt } from './wire/snapshot';
import { deskMessages, parseTime } from './plan-status';

/** The message type of a worker's report (`sambl worker done`). */
export const WORKER_DONE = 'worker_done';

export interface AttemptEntry {
  attempt: StageAttempt;
  /** The worker's report (its `worker done` summary), when the snapshot has it. */
  report: OrchestrationMessage | null;
  /** The attempt's other messages (questions, progress, replies), oldest first. */
  messages: OrchestrationMessage[];
}

export interface StepHistory {
  /** The step's attempts, newest first. */
  attempts: AttemptEntry[];
  /** Messages about the step that name no attempt (or one the snapshot no longer has), oldest first. */
  other: OrchestrationMessage[];
}

const byTime = (a: OrchestrationMessage, b: OrchestrationMessage) => (parseTime(a.created_at) ?? 0) - (parseTime(b.created_at) ?? 0);

/** A step's attempts, each with its worker report and messages, from what the snapshot has. */
export function stepHistory(attempts: readonly StageAttempt[], messages: readonly OrchestrationMessage[], runId: string | null, stageId: string): StepHistory {
  const own = attempts.filter((attempt) => attempt.run_id === runId && attempt.stage_id === stageId);
  const ids = new Set(own.map((attempt) => attempt.id));
  const related = deskMessages(messages).filter((message) => message.run_id === runId && (message.stage_id === stageId || (!!message.attempt_id && ids.has(message.attempt_id)))).sort(byTime);
  const entries = own.map((attempt) => {
    const mine = related.filter((message) => message.attempt_id === attempt.id);
    // The last report counts (a worker may report again after a retry of its merge).
    const reports = mine.filter((message) => message.message_type === WORKER_DONE);
    const report = reports.at(-1) ?? null;
    return { attempt, report, messages: mine.filter((message) => message !== report) };
  });
  entries.sort((a, b) => b.attempt.number - a.attempt.number || (parseTime(b.attempt.started_at) ?? 0) - (parseTime(a.attempt.started_at) ?? 0));
  return { attempts: entries, other: related.filter((message) => !message.attempt_id || !ids.has(message.attempt_id)) };
}

/** Which side of the step view has the width: both (split), or one of them alone. */
export type StepLayout = 'split' | 'details' | 'terminal';

/** The details' share of the split: never so small that either side stops being readable. */
export const SPLIT_MIN = 0.28;
export const SPLIT_MAX = 0.72;
export const SPLIT_DEFAULT = 0.5;
/** Below this sheet width the details and the terminal are tabs instead of a split. */
export const STEP_VIEW_NARROW_PX = 760;

export function clampSplit(fraction: number): number {
  if (!Number.isFinite(fraction)) return SPLIT_DEFAULT;
  return Math.round(Math.min(SPLIT_MAX, Math.max(SPLIT_MIN, fraction)) * 1000) / 1000;
}

/** The layout toggle: a side's button gives it the whole width, pressed again it goes back to the split. */
export function toggleLayout(current: StepLayout, side: 'details' | 'terminal'): StepLayout {
  return current === side ? 'split' : side;
}

/** In tabs (a narrow window) one side shows; the split shows the details first. */
export function narrowTab(layout: StepLayout): 'details' | 'terminal' {
  return layout === 'terminal' ? 'terminal' : 'details';
}
