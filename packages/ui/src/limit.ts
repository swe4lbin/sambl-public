/**
 * limit: run at most `max` async tasks at once, the rest in arrival order.
 *
 * A WebView allows six connections per host across all of the app's
 * windows, and the event stream holds one for good. Pane replays
 * (`session-tail`) after a reconnect would otherwise all start together and
 * queue every `/cmd` (keystrokes included) behind them.
 */
export interface Limiter {
  run<T>(task: () => Promise<T>): Promise<T>;
  readonly active: number;
  readonly queued: number;
}

export function limiter(max: number): Limiter {
  let active = 0;
  const queue: Array<() => void> = [];
  const next = (): void => {
    while (active < max && queue.length) {
      active += 1;
      queue.shift()!();
    }
  };
  return {
    run<T>(task: () => Promise<T>): Promise<T> {
      return new Promise<T>((resolve, reject) => {
        queue.push(() => {
          const done = () => {
            active -= 1;
            next();
          };
          Promise.resolve()
            .then(task)
            .then((value) => { done(); resolve(value); }, (error: unknown) => { done(); reject(error); });
        });
        next();
      });
    },
    get active() { return active; },
    get queued() { return queue.length; },
  };
}
