// @vitest-environment jsdom
// Coming back from the background or back online (docs/mobile/phone-diagnosis.md,
// cause 2): a reconnect waiting out its backoff goes at once, and a live
// stream is checked for silence.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';
import { liveStream } from './live-stream';
import type { Snapshot } from './wire/snapshot';
import { fetchSnapshot, openStream } from './daemon';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: vi.fn(() => () => {}),
}));

const snapshot = (cursor: number): Snapshot => ({
  cursor, agents: [], panes: [], attempts: [], messages: [], stages: [], artifacts: [], attention: [], workspaces: [],
  runs: [{ id: 'alpha', title: 'alpha', status: 'running', root: 'C:/repo', archived: false, pipeline: { stages: [] } }],
});

let visibility: DocumentVisibilityState = 'visible';
let stop = () => {};
const handlers = (call = -1) => vi.mocked(openStream).mock.calls.at(call)![2];

beforeEach(() => {
  vi.useFakeTimers();
  visibility = 'visible';
  Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => visibility });
  vi.mocked(fetchSnapshot).mockReset();
  vi.mocked(openStream).mockClear();
  usePool.setState({ core: new PanePoolCore(), closedPanes: [], conn: 'boot', connReason: null, reconnecting: false, attention: [], snapshotCursor: -1 });
});

afterEach(() => {
  stop();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe('resume and online', () => {
  it('a reconnect waiting out its backoff goes at once when the page comes back or goes online', async () => {
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot(1));
    stop = usePool.getState().connect();
    await vi.waitFor(() => expect(usePool.getState().conn).toBe('live'));

    // The link dies; retries fail until the backoff is long.
    vi.mocked(fetchSnapshot).mockRejectedValue(new TypeError('Failed to fetch'));
    handlers().onError?.(new Error('no data from the daemon for 33 s'));
    expect(usePool.getState()).toMatchObject({ conn: 'offline', reconnecting: true });
    // Three tries, 1 s, three tries, 2 s, three tries: now in the 4 s backoff.
    await vi.advanceTimersByTimeAsync(8_000);
    const calls = vi.mocked(fetchSnapshot).mock.calls.length;

    // Hidden: nothing happens.
    visibility = 'hidden';
    document.dispatchEvent(new Event('visibilitychange'));
    await vi.advanceTimersByTimeAsync(0);
    expect(vi.mocked(fetchSnapshot).mock.calls.length).toBe(calls);

    // Back in front with the daemon reachable: it reconnects now, not seconds later.
    visibility = 'visible';
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot(2));
    document.dispatchEvent(new Event('visibilitychange'));
    await vi.advanceTimersByTimeAsync(0);
    expect(vi.mocked(fetchSnapshot).mock.calls.length).toBe(calls + 1);
    expect(usePool.getState()).toMatchObject({ conn: 'live', reconnecting: false });

    // Same for the network coming back.
    vi.mocked(fetchSnapshot).mockRejectedValue(new TypeError('Failed to fetch'));
    handlers().onError?.();
    // Three tries, 1 s, three tries, 2 s, three tries: now in the 4 s backoff.
    await vi.advanceTimersByTimeAsync(8_000);
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot(3));
    window.dispatchEvent(new Event('online'));
    await vi.advanceTimersByTimeAsync(0);
    expect(usePool.getState().conn).toBe('live');
  });

  it('a live page coming back checks its stream for silence', async () => {
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot(1));
    const check = vi.spyOn(liveStream, 'check').mockImplementation(() => {});
    stop = usePool.getState().connect();
    await vi.waitFor(() => expect(usePool.getState().conn).toBe('live'));
    window.dispatchEvent(new Event('pageshow'));
    document.dispatchEvent(new Event('resume'));
    expect(check).toHaveBeenCalledTimes(2);
    stop();
    stop = () => {};
    window.dispatchEvent(new Event('online'));
    expect(check).toHaveBeenCalledTimes(2);
  });

  it('a refresh that fails after a later reconnect leaves the new connection be', async () => {
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot(1));
    stop = usePool.getState().connect();
    await vi.waitFor(() => expect(usePool.getState().conn).toBe('live'));
    // An event's refresh hangs on a dead socket.
    let failHung!: (e: Error) => void;
    vi.mocked(fetchSnapshot).mockReturnValueOnce(new Promise((_, reject) => { failHung = reject; }));
    handlers().onEvent();
    await vi.advanceTimersByTimeAsync(1_000);
    // The stream is found dead and the page reconnects.
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot(2));
    handlers().onError?.();
    await vi.advanceTimersByTimeAsync(500);
    expect(usePool.getState().conn).toBe('live');
    const opens = vi.mocked(openStream).mock.calls.length;
    // The hung refresh reaches its deadline only now.
    failHung(new Error('/snapshot stalled: nothing from Sambl for 15 s'));
    await vi.advanceTimersByTimeAsync(5_000);
    expect(usePool.getState().conn).toBe('live');
    expect(vi.mocked(openStream).mock.calls.length).toBe(opens);
  });
});
