import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { LiveStream, parseActivity, type AgentActivity, type EventSourceLike, type OutputChunk } from './live-stream';
import { bindLive, type TermSink } from './term-bind';

class FakeSource implements EventSourceLike {
  onmessage: ((event: { data: string }) => void) | null = null;
  onopen: (() => void) | null = null;
  onerror: (() => void) | null = null;
  closed = false;
  private listeners: Record<string, (event: { data: string }) => void> = {};
  constructor(readonly url: string) {}
  addEventListener(type: 'output' | 'activity', listener: (event: { data: string }) => void) { this.listeners[type] = listener; }
  close() { this.closed = true; }
  event(seq: number) { this.onmessage?.({ data: JSON.stringify({ seq, event: {} }) }); }
  chunk(frame: Record<string, unknown>) { this.listeners.output?.({ data: JSON.stringify(frame) }); }
  activity(frame: unknown) { this.listeners.activity?.({ data: JSON.stringify(frame) }); }
}

let sources: FakeSource[];
let stream: LiveStream;
const latest = () => sources[sources.length - 1]!;

beforeEach(() => {
  vi.useFakeTimers();
  sources = [];
  stream = new LiveStream((url) => {
    const source = new FakeSource(url);
    sources.push(source);
    return source;
  }, 20);
});
afterEach(() => vi.useRealTimers());

describe('LiveStream', () => {
  test('the daemon\'s word on what agents do reaches the window', () => {
    const seen: Array<Record<string, AgentActivity>> = [];
    stream.open('http://d', 1, { onEvent: () => {}, onActivity: (panes) => seen.push(panes) });
    latest().activity({ panes: {
      'pane-orch': { state: 'working', since: 1000, agent_id: 'agent-1' },
      'pane-w': { state: 'waiting', since: 2000, agent_id: 'agent-2' },
      'pane-bad': { state: 'thinking', since: 3, agent_id: 'agent-3' },
    } });
    expect(seen).toEqual([{
      'pane-orch': { state: 'working', since: 1000, agentId: 'agent-1' },
      'pane-w': { state: 'waiting', since: 2000, agentId: 'agent-2' },
    }]);
    expect(parseActivity('not json')).toBeNull();
    expect(parseActivity('{"seq":3}')).toBeNull();
  });

  test('one connection carries events and every subscribed pane', async () => {
    const onEvent = vi.fn();
    stream.open('http://d', 7, { onEvent });
    expect(latest().url).toBe('http://d/stream?cursor=7&activity=1');
    expect(stream.subscribe('agent-a', 0, () => {}, () => {})).not.toBeNull();
    expect(stream.subscribe('agent.b', 30, () => {}, () => {})).not.toBeNull();
    await vi.advanceTimersByTimeAsync(20);
    // Both subscriptions reopened the stream once, not twice.
    expect(sources).toHaveLength(2);
    expect(sources[0]!.closed).toBe(true);
    expect(latest().url).toBe(`http://d/stream?cursor=7&activity=1&pane=${encodeURIComponent('1.0.agent-a')}&pane=${encodeURIComponent('2.30.agent.b')}`);
    latest().event(8);
    expect(onEvent).toHaveBeenCalledTimes(1);
  });

  test('routes output by key and reopens from the cursors already delivered', async () => {
    stream.open('http://d', 1, { onEvent: () => {} });
    const chunks: OutputChunk[] = [];
    const sub = stream.subscribe('agent-a', 10, (chunk) => chunks.push(chunk), () => {})!;
    await vi.advanceTimersByTimeAsync(20);
    const first = latest();
    first.event(5);
    first.chunk({ key: '1', agent_id: 'agent-a', after: 10, tail: 'hi', cursor: 12, truncated: false });
    first.chunk({ key: '99', after: 0, tail: 'not ours', cursor: 1, truncated: false });
    expect(chunks).toEqual([{ after: 10, tail: 'hi', cursor: 12, truncated: false }]);

    stream.subscribe('agent-b', 0, () => {}, () => {});
    await vi.advanceTimersByTimeAsync(20);
    expect(latest().url).toContain('cursor=5&');
    expect(latest().url).toContain(encodeURIComponent('1.12.agent-a'));
    // Frames still arriving on the replaced connection are ignored.
    first.chunk({ key: '1', after: 12, tail: 'stale', cursor: 13, truncated: false });
    expect(chunks).toHaveLength(1);

    // A closed subscription lingers until the prune delay, then leaves with a reopen.
    const opened = sources.length;
    sub.close();
    await vi.advanceTimersByTimeAsync(20);
    expect(sources).toHaveLength(opened);
    await vi.advanceTimersByTimeAsync(5_000);
    expect(sources).toHaveLength(opened + 1);
    expect(latest().url).not.toContain('agent-a');
  });

  test('no stream, no push; closing detaches every subscriber', () => {
    expect(stream.subscribe('agent-a', 0, () => {}, () => {})).toBeNull();
    const onError = vi.fn();
    const close = stream.open('http://d', 0, { onEvent: () => {}, onError });
    const detached = vi.fn();
    stream.subscribe('agent-a', 0, () => {}, detached);
    latest().onerror?.();
    expect(onError).toHaveBeenCalledTimes(1);
    close();
    expect(detached).toHaveBeenCalledTimes(1);
    expect(latest().closed).toBe(true);
    expect(stream.subscribe('agent-a', 0, () => {}, () => {})).toBeNull();
  });

  test('a pane that pauses and comes back at the same cursor reuses the open connection', async () => {
    stream.open('http://d', 1, { onEvent: () => {} });
    const chunks: OutputChunk[] = [];
    let sub = stream.subscribe('agent-a', 10, () => {}, () => {})!;
    await vi.advanceTimersByTimeAsync(20);
    const opened = sources.length;
    // Scrolled off screen: no reopen, and its frames are dropped but followed.
    sub.close();
    await vi.advanceTimersByTimeAsync(20);
    latest().chunk({ key: '1', after: 10, tail: 'while away', cursor: 20, truncated: false });
    // Back on screen after catching up to 20 by a poll: the same key, no reopen.
    sub = stream.subscribe('agent-a', 20, (chunk) => chunks.push(chunk), () => {})!;
    await vi.advanceTimersByTimeAsync(5_100);
    expect(sources).toHaveLength(opened);
    latest().chunk({ key: '1', after: 20, tail: 'next', cursor: 24, truncated: false });
    expect(chunks).toEqual([{ after: 20, tail: 'next', cursor: 24, truncated: false }]);

    // Back at another cursor: a new subscription, so a reopen.
    sub.close();
    stream.subscribe('agent-a', 30, () => {}, () => {});
    await vi.advanceTimersByTimeAsync(20);
    expect(sources).toHaveLength(opened + 1);
    expect(latest().url).toContain(encodeURIComponent('2.30.agent-a'));
    expect(latest().url).not.toContain(encodeURIComponent('1.'));
  });

  test('subscribing and closing before the reopen fires opens nothing', async () => {
    stream.open('http://d', 1, { onEvent: () => {} });
    const opened = sources.length;
    stream.subscribe('agent-a', 0, () => {}, () => {})!.close();
    await vi.advanceTimersByTimeAsync(6_000);
    expect(sources).toHaveLength(opened);
  });
});

/** A pane's terminal that records what it shows. */
function screenTerm(): TermSink & { shown: () => string } {
  let text = '';
  const active = { baseY: 0, viewportY: 0 };
  return {
    shown: () => text,
    buffer: { active },
    write: (data, done) => { text += data; done?.(); },
    reset: () => { text = ''; },
    onData: () => ({ dispose: () => {} }),
    scrollToLine: () => {},
    scrollToBottom: () => {},
  };
}

describe('LiveStream with a bound pane', () => {
  test('output written between the replay and the subscription reaches the pane, also across a stream drop', async () => {
    // The daemon's ring of agent-a, and what each connection has sent per subscription key.
    let ring = 'fake agent ready\r\nscroll-1\r\n';
    const sent = new Map<FakeSource, Map<string, number>>();
    /** The daemon's /stream: every subscription gets the ring from its cursor on. */
    const serve = () => {
      const source = latest();
      if (source.closed) return;
      const cursors = sent.get(source) ?? new Map<string, number>();
      sent.set(source, cursors);
      for (const param of new URL(source.url).searchParams.getAll('pane')) {
        const [key, from, agentId] = param.split(/\.(\d+)\./) as [string, string, string];
        const after = cursors.get(key) ?? Number(from);
        if (after >= ring.length) continue;
        source.chunk({ key, agent_id: agentId, after, tail: ring.slice(after), cursor: ring.length, truncated: false });
        cursors.set(key, ring.length);
      }
    };
    const tail = vi.fn(async (_agent: string, after?: number) => ({ tail: ring.slice(after ?? 0), cursor: ring.length, truncated: false }));
    const term = screenTerm();
    let close = stream.open('http://d', 1, { onEvent: () => {} });
    const stop = await bindLive(term, 'agent-a', { tail, send: async () => {}, subscribe: (...args) => stream.subscribe(...args), pollMs: 5 });
    const replayed = ring.length;
    // ConPTY repaints after the pane's first resize: the bytes land before the subscription reaches the daemon.
    ring += '\x1b[Hscroll-1\x1b[K\r\n>\x1b[K\r\n';
    await vi.advanceTimersByTimeAsync(20);
    expect(latest().url).toContain(encodeURIComponent(`1.${replayed}.agent-a`));
    serve();
    await vi.advanceTimersByTimeAsync(0);
    expect(term.shown()).toBe(ring);

    // The stream drops; output written meanwhile comes with the next poll, and the pane subscribes again from there.
    close();
    ring += 'while offline\r\n';
    close = stream.open('http://d', 2, { onEvent: () => {} });
    await vi.advanceTimersByTimeAsync(50);
    ring += 'after-drop-1\r\n';
    serve();
    await vi.advanceTimersByTimeAsync(0);
    expect(term.shown()).toBe(ring);
    expect(latest().url).toContain('.agent-a');
    stop();
    close();
  });
});

