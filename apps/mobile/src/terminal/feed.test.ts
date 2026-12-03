// A terminal's output against the fake daemon: tail, then the home's stream by cursor; drops, the
// background and daemon restarts resume from the cursor without a redraw; lost bytes replace the screen.
import { FakeDaemon } from '@/sync/fake-daemon';
import { HomeSync, PANE_PRUNE_MS } from '@/sync/home-sync';
import { memoryKv } from '@/test-utils';
import { REPLAY_BYTES, TerminalFeed, type TailChunk } from './feed';

jest.useFakeTimers();

const AGENT = 'agent-1';

const settle = async (ms = 0) => {
  for (let i = 0; i < 5; i += 1) await jest.advanceTimersByTimeAsync(i === 0 ? ms : 0);
};

async function setup(daemon = new FakeDaemon('pc')) {
  let n = 0;
  const sync = new HomeSync({ homeId: 'pc', baseUrl: 'https://pc.example.ts.net', token: async () => 'token-pc', kv: memoryKv(), transport: daemon.transport, fetch: daemon.fetch, newId: () => `r${++n}` });
  await sync.start();
  await settle();
  expect(sync.getState().status).toBe('live');
  const writes: { data: string; reset: boolean }[] = [];
  const errors: (string | null)[] = [];
  const tails: (number | undefined)[] = [];
  const maxes: number[] = [];
  const feed = new TerminalFeed({
    tail: (maxBytes, after) => {
      tails.push(after);
      maxes.push(maxBytes);
      const api = sync.api;
      if (!api) return Promise.reject(new Error('not connected'));
      return api.cmd<TailChunk>({ kind: 'session-tail', agent_id: AGENT, max_bytes: maxBytes, ...(after === undefined ? {} : { after }) });
    },
    subscribe: (cursor, onChunk, onDetach) => sync.subscribePane(AGENT, cursor, onChunk, onDetach),
    write: (data, reset) => writes.push({ data, reset }),
    onError: (e) => errors.push(e),
  });
  /** What the screen shows: everything since the last reset. */
  const screenText = () => {
    const from = writes.map((w) => w.reset).lastIndexOf(true);
    return writes.slice(Math.max(0, from)).map((w) => w.data).join('');
  };
  return { daemon, sync, feed, writes, errors, tails, maxes, screenText };
}

afterEach(() => {
  jest.clearAllTimers();
});

describe('TerminalFeed', () => {
  it('replays the tail, then takes the stream from its cursor; a drop resumes there without a redraw', async () => {
    const daemon = new FakeDaemon('pc');
    daemon.output(AGENT, '$ cargo test\r\n');
    const { sync, feed, writes, tails, screenText } = await setup(daemon);
    await feed.start();
    await settle(100);
    expect(tails).toEqual([undefined]);
    expect(writes).toEqual([{ data: '$ cargo test\r\n', reset: true }]);
    // The stream was reopened quietly with the subscription at the tail's cursor.
    expect(daemon.stream?.panes).toEqual([{ key: 't1', agentId: AGENT, cursor: 14 }]);
    expect(sync.getState().status).toBe('live');

    daemon.output(AGENT, 'Compiling handlers\r\n');
    await settle();
    expect(writes.at(-1)).toEqual({ data: 'Compiling handlers\r\n', reset: false });

    // The link drops; the agent writes on meanwhile.
    daemon.dropStreams();
    daemon.output(AGENT, 'running 14 tests\r\n');
    daemon.output(AGENT, 'test retry ... ok\r\n');
    await settle(1_100);
    expect(sync.getState().status).toBe('live');
    // The new connection asked for the bytes after the last one shown, and got exactly those.
    expect(daemon.stream?.panes[0]?.key).toBe('t1');
    expect(daemon.streams.at(-1)?.panes[0]?.cursor).toBe(daemon.end(AGENT));
    expect(screenText()).toBe('$ cargo test\r\nCompiling handlers\r\nrunning 14 tests\r\ntest retry ... ok\r\n');
    expect(feed.stats).toMatchObject({ tails: 1, resets: 1, diverged: 0 });
    expect(feed.cursor).toBe(daemon.end(AGENT));
  });

  it('resumes after the background from the cursor', async () => {
    const daemon = new FakeDaemon('pc');
    daemon.output(AGENT, 'one\r\n');
    const { sync, feed, writes, screenText } = await setup(daemon);
    await feed.start();
    await settle(100);
    sync.pause();
    daemon.output(AGENT, 'two\r\n');
    await settle(5_000);
    expect(writes).toHaveLength(1);
    sync.resume();
    await settle(100);
    expect(screenText()).toBe('one\r\ntwo\r\n');
    expect(feed.stats.resets).toBe(1);
  });

  it('replaces the screen only when bytes were lost: the ring rotated past the cursor, or a restarted daemon has another ring', async () => {
    const daemon = new FakeDaemon('pc');
    daemon.ringCap = 32;
    daemon.output(AGENT, 'start\r\n');
    const { feed, writes, screenText } = await setup(daemon);
    await feed.start();
    await settle(100);
    daemon.kill();
    daemon.down = false;
    // While unreachable the agent wrote more than the ring keeps.
    daemon.output(AGENT, 'x'.repeat(40));
    await settle(1_100);
    expect(writes.at(-1)).toEqual({ data: 'x'.repeat(32), reset: true });
    expect(feed.stats.resets).toBe(2);

    // A restarted daemon starts a new ring: the old cursor is past its end.
    daemon.rings.set(AGENT, { start: 0, text: 'fresh\r\n' });
    daemon.dropStreams();
    await settle(1_100);
    expect(screenText()).toBe('fresh\r\n');
    expect(feed.cursor).toBe(7);
  });

  it('catches up with one tail when a chunk does not start at its cursor, then follows the stream again', async () => {
    const daemon = new FakeDaemon('pc');
    daemon.output(AGENT, 'abc');
    const { feed, writes, tails, screenText } = await setup(daemon);
    await feed.start();
    await settle(100);
    // The ring moved on without a frame (as when two subscriptions diverge), then a stray frame arrives.
    daemon.rings.set(AGENT, { start: 0, text: 'abcdef' });
    daemon.stream?.channel.push(`event: output\ndata: ${JSON.stringify({ key: 't1', agent_id: AGENT, after: 5, tail: 'f', cursor: 6, truncated: false })}\n\n`);
    await settle(100);
    expect(feed.stats.diverged).toBe(1);
    expect(tails).toEqual([undefined, 3]);
    expect(screenText()).toBe('abcdef');
    expect(writes.filter((w) => w.reset)).toHaveLength(1);
    // A new subscription from the caught-up cursor carries what comes next.
    expect(daemon.stream?.panes.at(-1)).toMatchObject({ agentId: AGENT });
    daemon.output(AGENT, 'g');
    await settle();
    expect(screenText()).toBe('abcdefg');
  });

  it('tries the first tail again until it works, and asks for at most REPLAY_BYTES', async () => {
    const daemon = new FakeDaemon('pc');
    const { feed, errors, writes, maxes } = await setup(daemon);
    await feed.start();
    await settle();
    expect(errors.at(-1)).toMatch(/no scrollback/);
    daemon.output(AGENT, 'late\r\n');
    await settle(1_000);
    expect(errors.at(-1)).toBeNull();
    expect(writes).toEqual([{ data: 'late\r\n', reset: true }]);
    expect(maxes.length).toBeGreaterThanOrEqual(2);
    expect(maxes.every((m) => m === REPLAY_BYTES)).toBe(true);
  });

  it('a closed terminal leaves the stream with the next reopen', async () => {
    const daemon = new FakeDaemon('pc');
    daemon.output(AGENT, 'x');
    const { feed, writes } = await setup(daemon);
    await feed.start();
    await settle(100);
    const opens = daemon.streams.length;
    feed.close();
    daemon.output(AGENT, 'y');
    await settle();
    expect(writes).toHaveLength(1);
    await settle(PANE_PRUNE_MS + 100);
    expect(daemon.streams.length).toBe(opens + 1);
    expect(daemon.stream?.panes).toEqual([]);
  });
});
