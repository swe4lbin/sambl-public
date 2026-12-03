/**
 * coalesce: turn a burst of triggers into few runs of an async task.
 *
 * At most one run is in flight. A trigger schedules a trailing run
 * `delayMs` after the last trigger, but no later than `maxWaitMs` after the
 * first trigger it serves, so a steady event stream still refreshes. A
 * trigger that lands while a run is in flight runs once more when it ends.
 */
export interface Coalescer {
  trigger(): void;
  /** Drop pending runs; a run in flight finishes but schedules nothing. */
  cancel(): void;
}

export function coalesce(task: () => Promise<unknown>, { delayMs = 250, maxWaitMs = 1000 } = {}): Coalescer {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let firstAt: number | null = null;
  let inFlight = false;
  let again = false;
  let cancelled = false;

  const run = (): void => {
    timer = undefined;
    if (cancelled) return;
    if (inFlight) {
      again = true;
      return;
    }
    firstAt = null;
    inFlight = true;
    let settled: Promise<unknown>;
    try {
      settled = task();
    } catch {
      settled = Promise.resolve();
    }
    settled.catch(() => {}).finally(() => {
      inFlight = false;
      if (again && !cancelled) {
        again = false;
        run();
      }
    });
  };

  return {
    trigger() {
      if (cancelled) return;
      const now = Date.now();
      firstAt ??= now;
      if (timer !== undefined) clearTimeout(timer);
      const wait = Math.max(0, Math.min(delayMs, maxWaitMs - (now - firstAt)));
      timer = setTimeout(run, wait);
    },
    cancel() {
      cancelled = true;
      if (timer !== undefined) clearTimeout(timer);
      timer = undefined;
      again = false;
    },
  };
}
