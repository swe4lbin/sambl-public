import { describe, expect, test, vi } from 'vitest';
import { bindLive, preserveViewport, type StreamChunk, type TailChunk, type TermSink } from './term-bind';

function fakeTerm(): TermSink & {
  written: string[];
  active: { baseY: number; viewportY: number };
  push: (data: string) => void;
  scrollToLineCalls: number[];
  readonly scrollToBottomCalls: number;
  readonly resetCalls: number;
} {
  const written: string[] = [];
  const active = { baseY: 0, viewportY: 0 };
  const scrollToLineCalls: number[] = [];
  let scrollToBottomCalls = 0;
  let resetCalls = 0;
  let onData: ((data: string) => void) | null = null;
  return {
    written,
    active,
    scrollToLineCalls,
    get scrollToBottomCalls() { return scrollToBottomCalls; },
    get resetCalls() { return resetCalls; },
    buffer: { active },
    write: (data, done) => {
      written.push(data);
      active.baseY++;
      active.viewportY = active.baseY;
      done?.();
    },
    reset: () => {
      resetCalls++;
      written.length = 0;
      active.baseY = 0;
      active.viewportY = 0;
    },
    scrollToLine: (line) => {
      scrollToLineCalls.push(line);
      active.viewportY = line;
    },
    scrollToBottom: () => {
      scrollToBottomCalls++;
      active.viewportY = active.baseY;
    },
    onData: (callback) => {
      onData = callback;
      return { dispose: () => { onData = null; } };
    },
    push: (data) => { onData?.(data); },
  };
}

describe('bindLive', () => {
  test('replays once, then requests cursor deltas and sends input raw', async () => {
    vi.useFakeTimers();
    try {
      const term = fakeTerm();
      const chunks: TailChunk[] = [
        { tail: 'hello ', cursor: 6, truncated: false },
        { tail: 'world', cursor: 11, truncated: false },
        { tail: '', cursor: 11, truncated: false },
      ];
      let index = 0;
      const tail = vi.fn(async () => chunks[Math.min(index++, chunks.length - 1)]!);
      const send = vi.fn().mockResolvedValue(undefined);
      const stop = await bindLive(term, 'agent-1', { tail, send, pollMs: 5 });

      expect(term.written.join('')).toBe('hello ');
      await vi.advanceTimersByTimeAsync(5);
      expect(term.written.join('')).toBe('hello world');
      expect(tail).toHaveBeenNthCalledWith(1, 'agent-1', undefined);
      expect(tail).toHaveBeenNthCalledWith(2, 'agent-1', 6);

      term.push('/');
      await Promise.resolve();
      term.push('\\x1b[200~/paste/\\x1b[201~');
      await Promise.resolve();
      expect(send).toHaveBeenNthCalledWith(1, 'agent-1', '/');
      expect(send).toHaveBeenNthCalledWith(2, 'agent-1', '\\x1b[200~/paste/\\x1b[201~');
      expect(term.written.join('')).toBe('hello world');
      stop();
    } finally {
      vi.useRealTimers();
    }
  });

  test('rebuilds the screen when a delta cursor was truncated', async () => {
    vi.useFakeTimers();
    try {
      const term = fakeTerm();
      const chunks: TailChunk[] = [
        { tail: 'old state', cursor: 9, truncated: false },
        { tail: 'fresh state', cursor: 30, truncated: true },
      ];
      let index = 0;
      const stop = await bindLive(term, 'agent-1', {
        tail: async () => chunks[Math.min(index++, chunks.length - 1)]!,
        send: async () => {},
        pollMs: 5,
      });
      expect(term.resetCalls).toBe(1);
      expect(term.written.join('')).toBe('old state');
      await vi.advanceTimersByTimeAsync(5);
      expect(term.resetCalls).toBe(2);
      expect(term.written.join('')).toBe('fresh state');
      stop();
    } finally {
      vi.useRealTimers();
    }
  });

  test('cancels a bind before initial replay resolves and reconnects cleanly', async () => {
    vi.useFakeTimers();
    try {
      const term = fakeTerm();
      let resolveInitial!: (chunk: TailChunk) => void;
      const initialPromise = new Promise<TailChunk>((resolve) => {
        resolveInitial = resolve;
      });
      const firstSend = vi.fn().mockResolvedValue(undefined);
      const controller = new AbortController();
      const pending = bindLive(term, 'agent-1', {
        tail: vi.fn(() => initialPromise),
        send: firstSend,
        pollMs: 5,
        signal: controller.signal,
      });

      controller.abort();
      resolveInitial({ tail: 'stale replay', cursor: 12, truncated: false });
      const stopPending = await pending;
      await vi.advanceTimersByTimeAsync(20);
      term.push('ignored');
      expect(term.written).toEqual([]);
      expect(firstSend).not.toHaveBeenCalled();
      stopPending();

      const secondSend = vi.fn().mockResolvedValue(undefined);
      const stop = await bindLive(term, 'agent-1', {
        tail: async () => ({ tail: 'fresh replay', cursor: 12, truncated: false }),
        send: secondSend,
        pollMs: 60_000,
      });
      term.push('x');
      expect(term.written.join('')).toBe('fresh replay');
      expect(secondSend).toHaveBeenCalledWith('agent-1', 'x');
      stop();
    } finally {
      vi.useRealTimers();
    }
  });

  test('serializes polls through queued xterm writes', async () => {
    vi.useFakeTimers();
    try {
      const term = fakeTerm();
      const writeCallbacks: Array<() => void> = [];
      term.write = (data, done) => {
        term.written.push(data);
        term.active.baseY++;
        term.active.viewportY = term.active.baseY;
        if (data === 'A') done?.();
        else if (done) writeCallbacks.push(done);
      };
      const chunks: TailChunk[] = [
        { tail: 'A', cursor: 1, truncated: false },
        { tail: 'B', cursor: 2, truncated: false },
        { tail: 'C', cursor: 3, truncated: false },
      ];
      let index = 0;
      const tail = vi.fn(async () => chunks[Math.min(index++, chunks.length - 1)]!);
      const stop = await bindLive(term, 'agent-1', { tail, send: async () => {}, pollMs: 5 });

      await vi.advanceTimersByTimeAsync(20);
      expect(term.written.join('')).toBe('AB');
      expect(tail).toHaveBeenCalledTimes(2);
      expect(tail).toHaveBeenNthCalledWith(2, 'agent-1', 1);

      writeCallbacks.shift()?.();
      await vi.advanceTimersByTimeAsync(0);
      expect(term.written.join('')).toBe('ABC');
      expect(tail).toHaveBeenNthCalledWith(3, 'agent-1', 2);
      writeCallbacks.shift()?.();
      stop();
    } finally {
      vi.useRealTimers();
    }
  });

  test('preserves a scrolled viewport and follows output only from the bottom', async () => {
    vi.useFakeTimers();
    try {
      const term = fakeTerm();
      const chunks: TailChunk[] = [
        { tail: 'a', cursor: 1, truncated: false },
        { tail: 'b', cursor: 2, truncated: false },
        { tail: 'c', cursor: 3, truncated: false },
      ];
      let index = 0;
      const stop = await bindLive(term, 'agent-1', {
        tail: async () => chunks[Math.min(index++, chunks.length - 1)]!,
        send: async () => {},
        pollMs: 5,
      });

      term.active.baseY = 10;
      term.active.viewportY = 4;
      term.scrollToLineCalls.length = 0;
      const bottomCalls = term.scrollToBottomCalls;
      await vi.advanceTimersByTimeAsync(5);
      expect(term.active.viewportY).toBe(4);
      expect(term.scrollToLineCalls.at(-1)).toBe(4);
      expect(term.scrollToBottomCalls).toBe(bottomCalls);

      term.active.viewportY = term.active.baseY;
      await vi.advanceTimersByTimeAsync(5);
      expect(term.active.viewportY).toBe(term.active.baseY);
      // xterm followed the output itself: no extra scroll (each repaints every row).
      expect(term.scrollToBottomCalls).toBe(bottomCalls);
      stop();
    } finally {
      vi.useRealTimers();
    }
  });

  test('does not snap back when the user scrolls during a queued write', async () => {
    const term = fakeTerm();
    let completeWrite: (() => void) | undefined;
    term.write = (data, done) => {
      term.written.push(data);
      term.active.baseY = 10;
      term.active.viewportY = 10;
      completeWrite = done;
    };
    const pending = bindLive(term, 'agent-1', {
      tail: async () => ({ tail: 'first', cursor: 5, truncated: false }),
      send: async () => {},
      pollMs: 60_000,
    });
    await Promise.resolve();
    term.active.viewportY = 3;
    completeWrite?.();
    const stop = await pending;
    expect(term.active.viewportY).toBe(3);
    expect(term.scrollToBottomCalls).toBe(0);
    stop();
  });

  test('preserves viewport across synchronous fit operations', () => {
    const term = fakeTerm();
    term.active.baseY = 10;
    term.active.viewportY = 3;
    preserveViewport(term, () => {
      term.active.baseY = 12;
      term.active.viewportY = 12;
    });
    expect(term.active.viewportY).toBe(3);
  });

  test('backs off idle panes to idlePollMs and snaps back on output or input', async () => {
    vi.useFakeTimers();
    try {
      const term = fakeTerm();
      let next = '';
      let cursor = 1;
      const tail = vi.fn(async () => {
        const chunk = { tail: next, cursor: cursor + next.length, truncated: false };
        cursor = chunk.cursor;
        next = '';
        return chunk;
      });
      const send = vi.fn().mockResolvedValue(undefined);
      const stop = await bindLive(term, 'agent-1', { tail, send });
      const callsIn = async (ms: number): Promise<number> => {
        const before = tail.mock.calls.length;
        await vi.advanceTimersByTimeAsync(ms);
        return tail.mock.calls.length - before;
      };

      // Active window after the replay: every 100ms.
      expect(await callsIn(1000)).toBe(10);
      // Quiet for longer: gaps double 200, 400, 800, then cap at 1000.
      await callsIn(1000);
      await callsIn(5000);
      expect(await callsIn(5000)).toBe(5);

      // Output makes the pane active again.
      next = 'x';
      await callsIn(1000);
      expect(term.written.at(-1)).toBe('x');
      expect(await callsIn(1000)).toBe(10);

      // Idle again; a keystroke pulls at once and restores 100ms polling.
      await callsIn(10_000);
      expect(await callsIn(3000)).toBe(3);
      const before = tail.mock.calls.length;
      term.push('a');
      expect(send).toHaveBeenCalledWith('agent-1', 'a');
      expect(tail.mock.calls.length).toBe(before + 1);
      await vi.advanceTimersByTimeAsync(0);
      expect(await callsIn(1000)).toBe(10);
      stop();
      expect(await callsIn(5000)).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });

  test('pauses while the element is off screen and resumes when it intersects', async () => {
    vi.useFakeTimers();
    const observers: Array<{ cb: (entries: Array<{ isIntersecting: boolean }>) => void; target?: unknown; disconnected: boolean }> = [];
    vi.stubGlobal('IntersectionObserver', class {
      private readonly record: (typeof observers)[number];
      constructor(cb: (entries: Array<{ isIntersecting: boolean }>) => void) {
        this.record = { cb, disconnected: false };
        observers.push(this.record);
      }
      observe(target: unknown) { this.record.target = target; }
      disconnect() { this.record.disconnected = true; }
    });
    try {
      const term = fakeTerm();
      let n = 0;
      const tail = vi.fn(async () => ({ tail: `${n++}`, cursor: n, truncated: false }));
      const element = new EventTarget() as unknown as Element;
      const stop = await bindLive(term, 'agent-1', { tail, send: async () => {}, element });
      expect(observers).toHaveLength(1);
      expect(observers[0]!.target).toBe(element);
      const visible = (isIntersecting: boolean) => observers[0]!.cb([{ isIntersecting }]);

      await vi.advanceTimersByTimeAsync(500);
      const whileVisible = tail.mock.calls.length;
      expect(whileVisible).toBe(6);

      visible(false);
      await vi.advanceTimersByTimeAsync(10_000);
      expect(tail).toHaveBeenCalledTimes(whileVisible);

      // Back on screen: one catch-up pull at once, then fast polling.
      visible(true);
      expect(tail).toHaveBeenCalledTimes(whileVisible + 1);
      await vi.advanceTimersByTimeAsync(300);
      expect(tail).toHaveBeenCalledTimes(whileVisible + 4);
      expect(term.written.join('')).toBe(Array.from({ length: whileVisible + 4 }, (_, i) => `${i}`).join(''));

      stop();
      expect(observers[0]!.disconnected).toBe(true);
    } finally {
      vi.unstubAllGlobals();
      vi.useRealTimers();
    }
  });

  test('pauses while the document is hidden', async () => {
    vi.useFakeTimers();
    const doc = Object.assign(new EventTarget(), { visibilityState: 'visible' });
    vi.stubGlobal('document', doc);
    try {
      const tail = vi.fn(async () => ({ tail: '', cursor: 0, truncated: false }));
      const stop = await bindLive(fakeTerm(), 'agent-1', { tail, send: async () => {} });
      doc.visibilityState = 'hidden';
      doc.dispatchEvent(new Event('visibilitychange'));
      const hiddenAt = tail.mock.calls.length;
      await vi.advanceTimersByTimeAsync(10_000);
      expect(tail).toHaveBeenCalledTimes(hiddenAt);
      doc.visibilityState = 'visible';
      doc.dispatchEvent(new Event('visibilitychange'));
      expect(tail).toHaveBeenCalledTimes(hiddenAt + 1);
      await vi.advanceTimersByTimeAsync(200);
      expect(tail).toHaveBeenCalledTimes(hiddenAt + 3);
      stop();
      doc.visibilityState = 'hidden';
      doc.dispatchEvent(new Event('visibilitychange'));
      doc.visibilityState = 'visible';
      doc.dispatchEvent(new Event('visibilitychange'));
      expect(tail).toHaveBeenCalledTimes(hiddenAt + 3);
    } finally {
      vi.unstubAllGlobals();
      vi.useRealTimers();
    }
  });

  test('unknown agent rejects the bind', async () => {
    const term = fakeTerm();
    await expect(bindLive(term, 'ghost', {
      tail: async () => { throw new Error('no scrollback for ghost'); },
      send: async () => {},
    })).rejects.toThrow('no scrollback');
  });
});

describe('bindLive with pushed output', () => {
  /** A stand-in for live-stream: records subscriptions and pushes chunks. */
  function fakePush() {
    const subs: Array<{ cursor: number; onChunk: (chunk: StreamChunk) => void; onDetach: () => void; closed: boolean }> = [];
    let available = true;
    return {
      subs,
      setAvailable(value: boolean) { available = value; },
      subscribe: vi.fn((_agent: string, cursor: number, onChunk: (chunk: StreamChunk) => void, onDetach: () => void) => {
        if (!available) return null;
        const record = { cursor, onChunk, onDetach, closed: false };
        subs.push(record);
        return { close: () => { record.closed = true; } };
      }),
      live() { return subs.filter((s) => !s.closed); },
    };
  }

  test('subscribes after the replay, writes pushed chunks in order and stops polling', async () => {
    vi.useFakeTimers();
    try {
      const term = fakeTerm();
      const tail = vi.fn(async () => ({ tail: 'boot ', cursor: 5, truncated: false }));
      const send = vi.fn().mockResolvedValue(undefined);
      const push = fakePush();
      const stop = await bindLive(term, 'agent-1', { tail, send, subscribe: push.subscribe, pollMs: 5 });
      await vi.advanceTimersByTimeAsync(0);
      expect(push.live()).toHaveLength(1);
      expect(push.subs[0]!.cursor).toBe(5);

      push.subs[0]!.onChunk({ after: 5, tail: 'one ', cursor: 9, truncated: false });
      push.subs[0]!.onChunk({ after: 9, tail: 'two', cursor: 12, truncated: false });
      await vi.advanceTimersByTimeAsync(1000);
      expect(term.written.join('')).toBe('boot one two');
      expect(tail).toHaveBeenCalledTimes(1);

      // Typing sends, and the echo comes over the push, not a poll.
      term.push('x');
      await vi.advanceTimersByTimeAsync(50);
      expect(send).toHaveBeenCalledWith('agent-1', 'x');
      expect(tail).toHaveBeenCalledTimes(1);

      stop();
      expect(push.live()).toHaveLength(0);
    } finally {
      vi.useRealTimers();
    }
  });

  test('a truncated chunk rebuilds the screen', async () => {
    const term = fakeTerm();
    const push = fakePush();
    const stop = await bindLive(term, 'agent-1', {
      tail: async () => ({ tail: 'old', cursor: 3, truncated: false }), send: async () => {}, subscribe: push.subscribe,
    });
    await Promise.resolve();
    push.subs[0]!.onChunk({ after: 3, tail: 'fresh', cursor: 900, truncated: true });
    await vi.waitFor(() => expect(term.written.join('')).toBe('fresh'));
    expect(term.resetCalls).toBe(2);
    stop();
  });

  test('a chunk that does not follow the cursor is dropped and caught up by one poll', async () => {
    vi.useFakeTimers();
    try {
      const term = fakeTerm();
      const replies = [
        { tail: 'a', cursor: 1, truncated: false },
        { tail: 'bc', cursor: 3, truncated: false },
      ];
      const tail = vi.fn(async () => replies.shift() ?? { tail: '', cursor: 3, truncated: false });
      const push = fakePush();
      const stop = await bindLive(term, 'agent-1', { tail, send: async () => {}, subscribe: push.subscribe, pollMs: 5 });
      await vi.advanceTimersByTimeAsync(0);
      push.subs[0]!.onChunk({ after: 2, tail: 'c', cursor: 3, truncated: false });
      await vi.advanceTimersByTimeAsync(0);
      expect(term.written.join('')).toBe('abc');
      expect(tail).toHaveBeenCalledTimes(2);
      expect(push.subs[0]!.closed).toBe(true);
      // Subscribed again from the caught-up cursor.
      expect(push.live().map((s) => s.cursor)).toEqual([3]);
      stop();
    } finally {
      vi.useRealTimers();
    }
  });

  test('polls while no stream is open or after it drops, and subscribes once it is back', async () => {
    vi.useFakeTimers();
    try {
      const term = fakeTerm();
      let n = 0;
      const tail = vi.fn(async () => ({ tail: '', cursor: n, truncated: false }));
      const push = fakePush();
      push.setAvailable(false);
      const stop = await bindLive(term, 'agent-1', { tail, send: async () => {}, subscribe: push.subscribe, pollMs: 5 });
      await vi.advanceTimersByTimeAsync(50);
      const polled = tail.mock.calls.length;
      expect(polled).toBeGreaterThan(5);

      push.setAvailable(true);
      n = 4;
      await vi.advanceTimersByTimeAsync(10);
      expect(push.live()).toHaveLength(1);
      expect(push.subs[0]!.cursor).toBe(4);
      const subscribedAt = tail.mock.calls.length;
      await vi.advanceTimersByTimeAsync(500);
      expect(tail).toHaveBeenCalledTimes(subscribedAt);

      // The stream closes (daemon reconnect): polling takes over.
      push.setAvailable(false);
      push.subs[0]!.onDetach();
      await vi.advanceTimersByTimeAsync(50);
      expect(tail.mock.calls.length).toBeGreaterThan(subscribedAt + 5);
      stop();
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('bindLive through outages', () => {
  test('a suspended pane neither polls nor loses its cursor, and resumes from it', async () => {
    vi.useFakeTimers();
    try {
      const term = fakeTerm();
      let offline = false;
      const tail = vi.fn(async (_agent: string, after?: number): Promise<TailChunk> => (
        after === undefined ? { tail: 'screen', cursor: 6, truncated: false } : { tail: '', cursor: after, truncated: false }
      ));
      const stop = await bindLive(term, 'agent-a', { tail, send: async () => {}, suspended: () => offline });
      const calls = tail.mock.calls.length;
      offline = true;
      await vi.advanceTimersByTimeAsync(3_000);
      expect(tail.mock.calls.length).toBe(calls);
      offline = false;
      await vi.advanceTimersByTimeAsync(1_100);
      expect(tail.mock.calls.length).toBeGreaterThan(calls);
      expect(tail.mock.calls.slice(calls).every(([, after]) => after === 6)).toBe(true);
      expect(term.resetCalls).toBe(1);
      expect(term.written).toEqual(['screen']);
      stop();
    } finally {
      vi.useRealTimers();
    }
  });

  test('a dropped keystroke batch is reported, and cleared by the next one that arrives', async () => {
    vi.useFakeTimers();
    try {
      const term = fakeTerm();
      const send = vi.fn().mockRejectedValueOnce(new Error('cmd 503')).mockResolvedValue(undefined);
      const onSendError = vi.fn();
      const stop = await bindLive(term, 'agent-a', {
        tail: async () => ({ tail: '', cursor: 0, truncated: false }), send, onSendError,
      });
      term.push('ls');
      await vi.advanceTimersByTimeAsync(0);
      expect(onSendError).toHaveBeenLastCalledWith(new Error('cmd 503'));
      term.push('\r');
      await vi.advanceTimersByTimeAsync(0);
      expect(onSendError).toHaveBeenLastCalledWith(null);
      // The failed batch is not replayed.
      expect(send.mock.calls.map(([, text]) => text)).toEqual(['ls', '\r']);
      stop();
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('bindLive keeps a following pane at the bottom', () => {
  /** An xterm stand-in with scrollback: writes add lines, a viewport at the bottom follows them. */
  function scrollingTerm() {
    const active = { baseY: 0, viewportY: 0 };
    const scrolls = new Set<() => void>();
    const renders = new Set<() => void>();
    const fire = (listeners: Set<() => void>) => { for (const listener of listeners) listener(); };
    const listen = (listeners: Set<() => void>) => (listener: () => void) => {
      listeners.add(listener);
      return { dispose: () => { listeners.delete(listener); } };
    };
    const scrollTo = (line: number) => {
      const next = Math.max(0, Math.min(line, active.baseY));
      if (next === active.viewportY) return;
      active.viewportY = next;
      fire(scrolls);
    };
    const term: TermSink & { active: typeof active; moveUp: (lines: number) => void; render: () => void } = {
      active,
      buffer: { active },
      write: (data, done) => {
        const following = active.viewportY === active.baseY;
        active.baseY += data.split('\n').length - 1;
        if (following) active.viewportY = active.baseY;
        done?.();
      },
      reset: () => { active.baseY = 0; active.viewportY = 0; },
      scrollToLine: scrollTo,
      scrollToBottom: () => scrollTo(active.baseY),
      onData: () => ({ dispose: () => {} }),
      onScroll: listen(scrolls),
      onRender: listen(renders),
      // What xterm's viewport does when it clamps a stale scroll area, or what a wheel does.
      moveUp: (lines) => scrollTo(active.viewportY - lines),
      render: () => fire(renders),
    };
    return term;
  }
  const lines = (from: number, count: number) => Array.from({ length: count }, (_, i) => `line-${from + i}\r\n`).join('');

  test('a move up nobody asked for is undone, and the next output shows', async () => {
    vi.useFakeTimers();
    try {
      const term = scrollingTerm();
      const element = new EventTarget() as unknown as Element;
      let ring = lines(1, 600);
      const tail = vi.fn(async (_agent: string, after?: number) => ({ tail: ring.slice(after ?? 0), cursor: ring.length, truncated: false }));
      const stop = await bindLive(term, 'agent-1', { tail, send: async () => {}, element, pollMs: 5 });
      expect(term.active).toEqual({ baseY: 600, viewportY: 600 });

      // The pane is resized while parked: xterm moves the view up by itself.
      term.moveUp(19);
      term.render();
      expect(term.active.viewportY).toBe(600);

      // A move up right before output: the output still shows.
      term.moveUp(19);
      ring += lines(601, 5);
      await vi.advanceTimersByTimeAsync(20);
      expect(term.active).toEqual({ baseY: 605, viewportY: 605 });
      stop();
    } finally {
      vi.useRealTimers();
    }
  });

  test('a pane the user scrolled up stays where it is while output arrives', async () => {
    vi.useFakeTimers();
    try {
      const term = scrollingTerm();
      const element = new EventTarget() as unknown as Element;
      let ring = lines(1, 600);
      const tail = vi.fn(async (_agent: string, after?: number) => ({ tail: ring.slice(after ?? 0), cursor: ring.length, truncated: false }));
      const stop = await bindLive(term, 'agent-1', { tail, send: async () => {}, element, pollMs: 5 });
      element.dispatchEvent(new Event('wheel'));
      term.moveUp(100);
      term.render();
      ring += lines(601, 5);
      await vi.advanceTimersByTimeAsync(20);
      expect(term.active).toEqual({ baseY: 605, viewportY: 500 });
      // Long after the wheel, the user scrolls back down: the pane follows output again.
      await vi.advanceTimersByTimeAsync(5_000);
      term.scrollToBottom();
      ring += lines(606, 2);
      await vi.advanceTimersByTimeAsync(1_000);
      expect(term.active).toEqual({ baseY: 607, viewportY: 607 });
      stop();
    } finally {
      vi.useRealTimers();
    }
  });
});
