import { parseTime } from './plan-status';

/**
 * stall-model: a running worker the daemon found stalled (no new output,
 * input, commit, worker command or CPU use for its plan's
 * `worker_stall_minutes`; docs/daemon-ops.md, "Stalled workers"). The
 * attempt's `stalled_since` is when its progress last moved; it clears as
 * soon as the worker makes progress again.
 */

type StallAttempt = { status: string; stalled_since?: string | null };

/** When a running attempt's progress last moved, while it is stalled. */
export function stalledSince(attempt: StallAttempt | undefined | null): number | undefined {
  if (!attempt || (attempt.status !== 'running' && attempt.status !== 'created')) return undefined;
  return parseTime(attempt.stalled_since);
}

/** "No visible progress for 12 min", for the Stalled badge's tooltip. */
export function stalledTitle(since: number, now: number): string {
  const minutes = Math.max(0, Math.floor((now - since) / 60_000));
  return `No visible progress for ${minutes} min: no new output, input, commit or worker report. It was nudged; Needs you offers more after another quiet spell.`;
}

/** Stall minutes offered in Settings and Plan settings; 0 = off. */
export const STALL_MINUTES = [0, 5, 10, 15, 20, 30, 45, 60];

/** "Off", "10 min". */
export function stallMinutesLabel(minutes: number): string {
  return minutes <= 0 ? 'Off' : `${minutes} min`;
}

/** The offered values plus `current` when it is none of them (set from the CLI). */
export function stallMinutesChoices(current?: number | null): number[] {
  return current == null || STALL_MINUTES.includes(current)
    ? STALL_MINUTES
    : [...STALL_MINUTES, current].sort((a, b) => a - b);
}
