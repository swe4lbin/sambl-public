import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { coalesce } from './coalesce';

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>((done) => { resolve = done; });
  return { promise, resolve };
}

beforeEach(() => { vi.useFakeTimers(); });
afterEach(() => { vi.useRealTimers(); });

describe('coalesce', () => {
  test('a burst of events runs the task once, 250ms after the last one', async () => {
    const task = vi.fn(async () => {});
    const c = coalesce(task);
    for (let i = 0; i < 20; i += 1) {
      c.trigger();
      await vi.advanceTimersByTimeAsync(10);
    }
    expect(task).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(249);
    expect(task).toHaveBeenCalledTimes(1);
  });

  test('a steady stream still runs at least once per maxWait', async () => {
    const task = vi.fn(async () => {});
    const c = coalesce(task, { delayMs: 250, maxWaitMs: 1000 });
    for (let i = 0; i < 30; i += 1) {
      c.trigger();
      await vi.advanceTimersByTimeAsync(100);
    }
    // 3s of events 100ms apart: never quiet for 250ms, capped at 1s each.
    expect(task).toHaveBeenCalledTimes(3);
  });

  test('one run in flight; events during it run once more when it ends', async () => {
    const runs: Array<ReturnType<typeof deferred>> = [];
    const task = vi.fn(() => {
      const d = deferred();
      runs.push(d);
      return d.promise;
    });
    const c = coalesce(task, { delayMs: 50 });
    c.trigger();
    await vi.advanceTimersByTimeAsync(50);
    expect(task).toHaveBeenCalledTimes(1);
    c.trigger();
    await vi.advanceTimersByTimeAsync(50);
    c.trigger();
    await vi.advanceTimersByTimeAsync(500);
    expect(task).toHaveBeenCalledTimes(1);
    runs[0]!.resolve();
    await vi.advanceTimersByTimeAsync(0);
    expect(task).toHaveBeenCalledTimes(2);
    runs[1]!.resolve();
    await vi.advanceTimersByTimeAsync(500);
    expect(task).toHaveBeenCalledTimes(2);
  });

  test('a failed run does not stop later ones; cancel drops what is pending', async () => {
    const task = vi.fn(async () => { throw new Error('offline'); });
    const c = coalesce(task, { delayMs: 10 });
    c.trigger();
    await vi.advanceTimersByTimeAsync(10);
    c.trigger();
    await vi.advanceTimersByTimeAsync(10);
    expect(task).toHaveBeenCalledTimes(2);
    c.trigger();
    c.cancel();
    await vi.advanceTimersByTimeAsync(100);
    expect(task).toHaveBeenCalledTimes(2);
  });
});
