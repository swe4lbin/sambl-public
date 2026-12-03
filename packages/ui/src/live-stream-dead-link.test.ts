// Dead links on the live stream (docs/mobile/phone-diagnosis.md, cause 2):
// a connection that goes silent without a reset is noticed by the watchdog,
// and sooner by check() when the page comes back from the background.
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import {
  FetchEventSource, LiveStream, RESUME_GRACE_MS, RESUME_STALE_MS, STREAM_KEEPALIVE_MS, STREAM_STALE_MS, SseParser, type EventSourceLike,
} from './live-stream';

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

/** Reports every byte, as FetchEventSource does: the watchdog watches it. */
class BeatingSource extends FakeSource {
  onbeat: (() => void) | null = null;
  keepalive() { this.onbeat?.(); }
}

let sources: FakeSource[];
let stream: LiveStream;
const first = () => sources[0] as BeatingSource;

/** A stream over sources that beat (default) or hide keepalives, like EventSource. */
function open(beats = true) {
  sources = [];
  stream = new LiveStream((url) => {
    const source = beats ? new BeatingSource(url) : new FakeSource(url);
    sources.push(source);
    return source;
  }, 20);
  const onError = vi.fn();
  const close = stream.open('http://d', 1, { onEvent: () => {}, onError });
  return { onError, close };
}

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

describe('the stream watchdog', () => {
  test('keepalives keep an idle stream; silence drops it after two keepalives and a margin', async () => {
    const { onError } = open();
    for (let i = 0; i < 6; i++) {
      await vi.advanceTimersByTimeAsync(STREAM_KEEPALIVE_MS);
      first().keepalive();
    }
    expect(onError).not.toHaveBeenCalled();
    // Then nothing: a dead socket never errors.
    await vi.advanceTimersByTimeAsync(STREAM_STALE_MS - 3_000);
    expect(onError).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(6_000);
    expect(onError).toHaveBeenCalledTimes(1);
    expect(String(onError.mock.calls[0]![0])).toMatch(/no data from the daemon for 3\d s/);
    expect(first().closed).toBe(true);
    // Late frames from the dropped connection change nothing.
    first().keepalive();
    await vi.advanceTimersByTimeAsync(60_000);
    expect(onError).toHaveBeenCalledTimes(1);
  });

  test('events, output and activity count as life too', async () => {
    const { onError } = open();
    const frames = [() => first().event(2), () => first().chunk({ key: '9', after: 0, cursor: 1 }), () => first().activity({ panes: {} })];
    for (let i = 0; i < 6; i++) {
      await vi.advanceTimersByTimeAsync(20_000);
      frames[i % 3]!();
    }
    expect(onError).not.toHaveBeenCalled();
  });

  test('a source that hides keepalives (EventSource) is never judged by silence', async () => {
    const { onError } = open(false);
    await vi.advanceTimersByTimeAsync(5 * 60_000);
    stream.check();
    await vi.advanceTimersByTimeAsync(RESUME_GRACE_MS);
    expect(onError).not.toHaveBeenCalled();
  });

  test('closing stops it', async () => {
    const { onError, close } = open();
    close();
    await vi.advanceTimersByTimeAsync(5 * 60_000);
    expect(onError).not.toHaveBeenCalled();
  });

  test('a tick far too late (the page slept) waits for buffered bytes before judging', async () => {
    const { onError } = open();
    vi.setSystemTime(Date.now() + 60_000);
    await vi.advanceTimersByTimeAsync(3_000);
    expect(onError).not.toHaveBeenCalled();
    // What the socket buffered meanwhile arrives: alive.
    first().keepalive();
    await vi.advanceTimersByTimeAsync(RESUME_GRACE_MS);
    expect(onError).not.toHaveBeenCalled();
    // Asleep again, and nothing comes after it: dropped once the grace ends.
    vi.setSystemTime(Date.now() + 60_000);
    await vi.advanceTimersByTimeAsync(3_000 + RESUME_GRACE_MS);
    expect(onError).toHaveBeenCalledTimes(1);
  });
});

describe('check() on resume', () => {
  test('drops a stream silent past one keepalive right away, keeps one that spoke', async () => {
    const { onError } = open();
    await vi.advanceTimersByTimeAsync(4_000);
    first().keepalive();
    stream.check();
    await vi.advanceTimersByTimeAsync(RESUME_GRACE_MS);
    expect(onError).not.toHaveBeenCalled();

    // Frozen a minute, but the bytes it buffered arrive within the grace: kept.
    vi.setSystemTime(Date.now() + 60_000);
    stream.check();
    first().keepalive();
    await vi.advanceTimersByTimeAsync(RESUME_GRACE_MS);
    expect(onError).not.toHaveBeenCalled();

    // Nothing for longer than a keepalive: dropped now, not at the watchdog's limit.
    vi.setSystemTime(Date.now() + RESUME_STALE_MS);
    stream.check();
    await vi.advanceTimersByTimeAsync(RESUME_GRACE_MS);
    expect(onError).toHaveBeenCalledTimes(1);
    expect(first().closed).toBe(true);
  });

  test('without an open stream it does nothing', async () => {
    stream = new LiveStream(() => new BeatingSource('x'));
    stream.check();
    await vi.advanceTimersByTimeAsync(RESUME_GRACE_MS);
  });
});

describe('SseParser', () => {
  test('dispatches on a blank line, joins data lines, skips comments, whatever the chunking and line ends', () => {
    const text = ': keepalive\n\ndata: {"seq":1}\n\nevent: output\ndata: a\ndata: b\n\r\nevent: activity\r\ndata:{"panes":{}}\r\n\r\n: only a comment\n\n';
    for (const size of [1, 2, 3, 7, text.length]) {
      const seen: Array<[string, string]> = [];
      const parser = new SseParser((type, data) => seen.push([type, data]));
      for (let i = 0; i < text.length; i += size) parser.push(text.slice(i, i + size));
      expect(seen).toEqual([['message', '{"seq":1}'], ['output', 'a\nb'], ['activity', '{"panes":{}}']]);
    }
  });
});

describe('FetchEventSource', () => {
  const body = () => {
    let controller!: ReadableStreamDefaultController<Uint8Array>;
    const readable = new ReadableStream<Uint8Array>({ start: (c) => { controller = c; } });
    return { readable, bytes: (text: string) => controller.enqueue(new TextEncoder().encode(text)), end: () => controller.close() };
  };

  test('opens, reports every byte, dispatches frames, and errors once when the body ends', async () => {
    vi.useRealTimers();
    const { readable, bytes, end } = body();
    const fetchImpl = vi.fn(async () => new Response(readable, { status: 200 }));
    const source = new FetchEventSource('http://d/stream?cursor=1', fetchImpl as unknown as typeof fetch);
    const log: string[] = [];
    source.onopen = () => log.push('open');
    source.onbeat = () => log.push('beat');
    source.onmessage = ({ data }) => log.push(`message ${data}`);
    source.addEventListener('output', ({ data }) => log.push(`output ${data}`));
    source.onerror = () => log.push('error');
    await vi.waitFor(() => expect(log).toEqual(['open']));
    expect(fetchImpl).toHaveBeenCalledWith('http://d/stream?cursor=1', expect.objectContaining({ cache: 'no-store' }));
    bytes(': keepalive\n\n');
    await vi.waitFor(() => expect(log).toEqual(['open', 'beat']));
    bytes('data: {"seq":2}\n\nevent: output\ndata: x\n\n');
    await vi.waitFor(() => expect(log).toEqual(['open', 'beat', 'beat', 'message {"seq":2}', 'output x']));
    end();
    await vi.waitFor(() => expect(log.at(-1)).toBe('error'));
    expect(log.filter((entry) => entry === 'error')).toHaveLength(1);
  });

  test('an HTTP error is an error; a close is silent and aborts the request', async () => {
    vi.useRealTimers();
    const refused = new FetchEventSource('http://d/stream', (async () => new Response('no', { status: 401 })) as unknown as typeof fetch);
    const onerror = vi.fn();
    refused.onerror = onerror;
    await vi.waitFor(() => expect(onerror).toHaveBeenCalledTimes(1));

    const { readable } = body();
    let signal: AbortSignal | undefined;
    const closed = new FetchEventSource('http://d/stream', (async (_url: string, init: RequestInit) => {
      signal = init.signal ?? undefined;
      return new Response(readable, { status: 200 });
    }) as unknown as typeof fetch);
    const quiet = vi.fn();
    closed.onerror = quiet;
    await vi.waitFor(() => expect(signal).toBeDefined());
    closed.close();
    expect(signal!.aborted).toBe(true);
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(quiet).not.toHaveBeenCalled();
  });
});
