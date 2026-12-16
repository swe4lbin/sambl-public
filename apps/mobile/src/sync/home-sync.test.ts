// The sync engine against a fake daemon stream: resume, gaps, duplicates, background, network, 401, outbox, cache.
import { memoryKv, memoryStore } from '@/test-utils';
import { brief, FakeDaemon } from './fake-daemon';
import { HomeSync, STILL_RUNNING_RETRY_MS, type HomeSyncDeps } from './home-sync';
import { Outbox } from './outbox';
import { SyncManager } from './manager';
import { connectionLine, inboxBriefIds, OUTDATED_TEXT } from './select';
import { SseParser } from './sse';

jest.useFakeTimers();

/** Lets promises and due timers run. */
const settle = async (ms = 0) => {
  for (let i = 0; i < 5; i += 1) await jest.advanceTimersByTimeAsync(i === 0 ? ms : 0);
};

function setup(daemon = new FakeDaemon(), extra: Partial<HomeSyncDeps> = {}) {
  const kv = extra.kv ?? memoryKv();
  const onRefused = jest.fn();
  let n = 0;
  const sync = new HomeSync({
    homeId: daemon.name,
    baseUrl: `https://${daemon.name}.example.ts.net`,
    token: async () => `token-${daemon.name}`,
    kv,
    transport: daemon.transport,
    fetch: daemon.fetch,
    onRefused,
    newId: () => `r${++n}`,
    ...extra,
  });
  return { daemon, sync, kv, onRefused };
}

async function live(daemon = new FakeDaemon(), extra: Partial<HomeSyncDeps> = {}) {
  const ctx = setup(daemon, extra);
  await ctx.sync.start();
  await settle();
  expect(ctx.sync.getState().status).toBe('live');
  return ctx;
}

afterEach(() => {
  jest.clearAllTimers();
});

describe('SseParser', () => {
  it('reads frames split anywhere, CRLF and CR, multi-line data and comments', () => {
    const p = new SseParser();
    const text = 'retry: 3000\r\n\r\n: keepalive\r\n\r\nevent: hello\r\ndata: {"a":\r\ndata: 1}\r\n\r\nid: 7\rdata: x\r\r';
    const frames = [...text].flatMap((c) => p.push(c));
    expect(frames).toEqual([
      { event: 'hello', id: null, data: '{"a":\n1}' },
      { event: 'message', id: '7', data: 'x' },
    ]);
    expect(p.retry).toBe(3000);
  });
});

describe('HomeSync', () => {
  it('reads everything on a cold start, then streams from the oldest read and refetches only what a hint touches', async () => {
    const daemon = new FakeDaemon();
    daemon.briefs = [brief('b1')];
    daemon.head = 3;
    const { sync } = await live(daemon);
    expect(daemon.reads.sort()).toEqual(['agents', 'conversations', 'inbox', 'plans']);
    expect(daemon.streams[0]?.lastEventId).toBe(3);
    expect(inboxBriefIds(sync.getState())).toEqual(['b1']);

    daemon.reads = [];
    daemon.addBrief(brief('b2'));
    await settle(100);
    expect(inboxBriefIds(sync.getState())).toEqual(['b2', 'b1']);
    // An inbox hint touches the inbox and the counts on conversations and plans, never agents.
    expect(daemon.count('agents')).toBe(0);
    expect(daemon.count('inbox')).toBe(1);
    expect(sync.getState().data.cursor).toBe(4);
  });

  it('resumes from the cursor after a drop and refetches only what the missed events touched', async () => {
    const { daemon, sync } = await live();
    daemon.dropStreams();
    await settle();
    expect(sync.getState().status).toBe('reconnecting');
    daemon.reads = [];
    daemon.event('agent-started', 'agents', { agent_id: 'a1' });
    await settle(1_000);
    expect(sync.getState().status).toBe('live');
    expect(daemon.streams.at(-1)?.lastEventId).toBe(0);
    await settle(100);
    expect(daemon.count('agents')).toBe(1);
    expect(daemon.count('inbox')).toBe(0);
    expect(daemon.count('plans')).toBe(0);
  });

  it('backs off 1, 2, 4 s while the home is down and says unreachable after 30 s', async () => {
    const { daemon, sync } = await live();
    daemon.kill();
    await settle();
    expect(sync.getState().status).toBe('reconnecting');
    const opens = daemon.streams.length;
    await settle(1_000);
    await settle(2_000);
    await settle(4_000);
    expect(daemon.streams.length).toBe(opens); // the transport threw: no stream object at all
    expect(sync.stats.opens).toBe(4);
    await settle(30_000);
    expect(sync.getState().status).toBe('unreachable');
    daemon.down = false;
    sync.retry();
    await settle();
    expect(sync.getState().status).toBe('live');
  });

  it('refetches everything a gap may have touched, and ignores duplicate and out-of-order hints', async () => {
    const { daemon, sync } = await live();
    const stream = daemon.stream!;
    daemon.reads = [];
    const hint = (seq: number, scope = 'agents', kind = 'agent-started') => `id: ${seq}\ndata: ${JSON.stringify({ seq, kind, scope })}\n\n`;
    stream.channel.push(hint(1));
    stream.channel.push(hint(1));
    await settle(100);
    expect(daemon.reads.sort()).toEqual(['agents', 'conversations']);
    expect(sync.stats.duplicates).toBe(1);

    daemon.reads = [];
    daemon.head = 4;
    // 2 and 3 never arrive: a gap. 3 arriving late is out of order and changes nothing.
    stream.channel.push(hint(4, 'other', 'settings-changed'));
    stream.channel.push(hint(3));
    await settle(100);
    expect(sync.stats.gaps).toBe(1);
    expect(daemon.reads.sort()).toEqual(['agents', 'conversations', 'inbox', 'plans']);
    expect(sync.stats.duplicates).toBe(2);
    expect(sync.getState().data.cursor).toBe(4);

    // A ping past the cursor: frames were lost on the way.
    daemon.reads = [];
    daemon.head = 6;
    stream.channel.push(`event: ping\ndata: {"head":6}\n\n`);
    await settle(100);
    expect(sync.stats.gaps).toBe(2);
    expect(daemon.reads.length).toBe(4);
    expect(sync.stats.notModified).toBeGreaterThan(0);
  });

  it('refetches everything after a reset (cursor ahead of a restored journal, or too far behind)', async () => {
    const kv = memoryKv();
    const daemon = new FakeDaemon();
    daemon.head = 50;
    daemon.briefs = [brief('old')];
    const first = await live(daemon, { kv });
    await first.sync.stop();
    // The home's journal was restored from a backup: its head is behind the phone's cursor.
    const restored = new FakeDaemon();
    restored.head = 10;
    restored.briefs = [brief('restored')];
    const { sync } = await live(restored, { kv });
    expect(restored.streams[0]?.lastEventId).toBe(50);
    await settle(100);
    expect(sync.stats.resets).toBe(1);
    expect(inboxBriefIds(sync.getState())).toEqual(['restored']);
    expect(sync.getState().data.cursor).toBe(10);
    expect(sync.getState().data.reads.inbox.cursor).toBe(10);

    // Far behind: the slim stream sends reset "gap" instead of replaying.
    restored.reads = [];
    sync.pause();
    restored.maxGap = 3;
    for (let i = 0; i < 5; i += 1) restored.event('agent-started', 'agents');
    sync.resume();
    await settle(100);
    expect(sync.stats.resets).toBe(2);
    expect(restored.reads.sort()).toEqual(['agents', 'conversations', 'inbox', 'plans']);
  });

  it('pauses in the background and resumes from the cursor in front', async () => {
    const { daemon, sync } = await live();
    const stream = daemon.stream!;
    sync.pause();
    expect(stream.signal.aborted).toBe(true);
    expect(sync.getState().status).toBe('paused');
    daemon.addBrief(brief('while-away'));
    daemon.reads = [];
    await settle(60_000);
    expect(daemon.streams.length).toBe(1); // no reconnects while paused
    sync.resume();
    await settle(100);
    expect(daemon.streams[1]?.lastEventId).toBe(0);
    expect(sync.getState().status).toBe('live');
    expect(daemon.count('inbox')).toBe(1);
    expect(daemon.count('agents')).toBe(0);
    expect(inboxBriefIds(sync.getState())).toEqual(['while-away']);
  });

  it('reopens a stream that went silent for two heartbeats', async () => {
    const { daemon, sync } = await live();
    const first = daemon.stream!;
    await settle(20_000);
    first.channel.push(`event: ping\ndata: {"head":0}\n\n`);
    await settle(20_000);
    expect(first.signal.aborted).toBe(false);
    await settle(16_000);
    expect(first.signal.aborted).toBe(true);
    await settle(1_000);
    expect(daemon.streams.length).toBe(2);
    expect(sync.getState().status).toBe('live');
  });

  it('goes offline with the network and reconnects at once when it is back', async () => {
    const { daemon, sync } = await live();
    sync.setOnline(false);
    expect(sync.getState().status).toBe('offline');
    expect(daemon.open().length).toBe(0);
    await settle(60_000);
    expect(daemon.streams.length).toBe(1);
    sync.setOnline(true);
    await settle();
    expect(sync.getState().status).toBe('live');
    expect(daemon.streams.length).toBe(2);
  });

  it('stops for good on a revoked token and tells the app', async () => {
    const { daemon, sync, onRefused } = await live();
    daemon.revoke();
    await settle(1_000);
    expect(sync.getState().status).toBe('refused');
    expect(onRefused).toHaveBeenCalledTimes(1);
    const opens = daemon.streams.length;
    await settle(120_000);
    expect(daemon.streams.length).toBe(opens);
  });

  it('keeps a watched conversation page fresh from chat hints of its run', async () => {
    const daemon = new FakeDaemon();
    const { sync } = await live(daemon);
    const stop = sync.watch('run-1', 'orchestrator');
    await settle(100);
    expect(daemon.count('conversations/run-1/messages')).toBe(1);
    daemon.event('message-created', 'chat', { run_id: 'run-2', id: 'm-other' });
    await settle(100);
    expect(daemon.count('conversations/run-1/messages')).toBe(1);
    daemon.event('message-created', 'chat', { run_id: 'run-1', id: 'm-1' });
    await settle(100);
    expect(daemon.count('conversations/run-1/messages')).toBe(2);
    stop();
  });
});

describe('a home that runs an older Sambl (no app API)', () => {
  /** A daemon from before the app API: its remote listener serves the web UI for any GET it does not know, or 404s. */
  function older(answer: 'html' | '404') {
    const daemon = new FakeDaemon();
    const state = { old: true, appGets: 0 };
    const fetch: typeof daemon.fetch = async (input, init) => {
      if (state.old && new URL(input).pathname.startsWith('/app/')) {
        state.appGets += 1;
        return answer === 'html'
          ? new Response('<!doctype html><html><head><title>Sambl</title></head></html>', { status: 200, headers: { 'Content-Type': 'text/html; charset=utf-8' } })
          : new Response('not found', { status: 404 });
      }
      return daemon.fetch(input, init);
    };
    return { daemon, state, fetch };
  }

  it.each(['html', '404'] as const)('says so (%s), keeps the pairing, never says "not answering", and comes up once updated', async (answer) => {
    const { daemon, state, fetch } = older(answer);
    const { sync, onRefused } = setup(daemon, { fetch });
    await sync.start();
    await settle();
    expect(sync.getState().status).toBe('outdated');
    expect(daemon.streams.length).toBe(0);
    const line = connectionLine(sync.getState(), 'desk', Date.now());
    expect(line?.testID).toBe('banner-outdated');
    expect(line?.text).toBe(OUTDATED_TEXT);

    // No backoff storm and no "unreachable": one look a minute.
    const gets = state.appGets;
    await settle(30_000);
    expect(sync.getState().status).toBe('outdated');
    expect(state.appGets).toBe(gets);
    await settle(31_000);
    expect(sync.getState().status).toBe('outdated');
    expect(state.appGets).toBeGreaterThan(gets);
    await settle(10 * 60_000);
    expect(sync.getState().status).toBe('outdated');
    expect(onRefused).not.toHaveBeenCalled();

    // That computer's Sambl is updated and restarted: the next look finds the app API.
    state.old = false;
    await settle(60_000);
    expect(sync.getState().status).toBe('live');
    expect(daemon.streams.length).toBe(1);
  });

  it('Retry looks again at once', async () => {
    const { daemon, state, fetch } = older('html');
    const { sync } = setup(daemon, { fetch });
    await sync.start();
    await settle();
    expect(sync.getState().status).toBe('outdated');
    state.old = false;
    sync.retry();
    await settle();
    expect(sync.getState().status).toBe('live');
  });
});

describe('outbox', () => {
  it('queues while offline, survives an app restart, and goes once when live', async () => {
    const kv = memoryKv();
    const daemon = new FakeDaemon();
    const first = setup(daemon, { kv });
    first.sync.setOnline(false);
    await first.sync.start();
    const item = first.sync.sendMessage({ runId: 'run-1', to: 'orchestrator', text: 'Start the build' });
    expect(first.sync.outbox.find(item.clientId)?.state).toBe('queued');
    await first.sync.outbox.flushed();
    await first.sync.stop();

    // The app was killed; a new engine reads the outbox back.
    const { sync } = setup(daemon, { kv });
    await sync.load();
    expect(sync.getState().outbox.map((i) => [i.text, i.state])).toEqual([['Start the build', 'queued']]);
    await sync.start();
    await settle();
    const sent = sync.outbox.find(item.clientId)!;
    expect(sent.state).toBe('sent');
    expect(sent.messageId).toBe('msg-home-1');
    expect(daemon.applied).toEqual([{ kind: 'message-send', requestId: item.requestId }]);

    // The daemon types it into the pane: delivered.
    daemon.deliver('msg-home-1');
    await settle(100);
    expect(sync.outbox.find(item.clientId)?.state).toBe('delivered');
  });

  it('resends a message whose answer was lost under the same request id: the daemon keeps one', async () => {
    const { daemon, sync } = await live();
    daemon.loseNextAnswer = true;
    const item = sync.sendMessage({ runId: 'run-1', to: 'orchestrator', text: 'Once only' });
    await settle();
    // The answer never came: the link is treated as dropped and the item waits.
    expect(sync.outbox.find(item.clientId)?.state).toBe('queued');
    await settle(1_000);
    expect(sync.getState().status).toBe('live');
    expect(sync.outbox.find(item.clientId)?.state).toBe('sent');
    expect(daemon.applied.length).toBe(1);
    expect(daemon.messages.get('run-1')?.length).toBe(1);
  });

  it('asks again under the same request id while the daemon says the first try is still running: one message', async () => {
    const { daemon, sync } = await live();
    daemon.loseNextAnswer = true;
    daemon.stillRunning = 2;
    const item = sync.sendMessage({ runId: 'run-1', to: 'orchestrator', text: 'Release the switch' });
    await settle();
    await settle(1_000);
    // The resend was told "still running": not a refusal, it waits and asks again.
    expect(sync.outbox.find(item.clientId)).toMatchObject({ state: 'queued', requestId: item.requestId });
    expect(sync.getState().status).toBe('live');
    await settle(STILL_RUNNING_RETRY_MS);
    await settle(STILL_RUNNING_RETRY_MS);
    expect(sync.outbox.find(item.clientId)).toMatchObject({ state: 'sent', requestId: item.requestId });
    expect(daemon.stillRunning).toBe(0);
    expect(daemon.applied).toEqual([{ kind: 'message-send', requestId: item.requestId }]);
    expect(daemon.messages.get('run-1')?.length).toBe(1);
  });

  it('Retry keeps the request id unless the daemon refused the send (then it applied nothing)', async () => {
    let n = 0;
    const outbox = new Outbox(memoryKv(), 'home', Date.now, () => `r${++n}`);
    const item = outbox.enqueueMessage({ runId: 'run-1', to: 'orchestrator', text: 'Once only' });
    // Failed without a refusal (it may have been applied): the retry is the same request.
    outbox.update(item.clientId, { state: 'failed', error: 'lost' });
    outbox.retry(item.clientId);
    expect(outbox.find(item.clientId)).toMatchObject({ state: 'queued', requestId: item.requestId });
    // Refused: the daemon keeps that refusal for the id, so the retry takes a fresh one.
    outbox.update(item.clientId, { state: 'failed', error: 'refused: message-send', refused: true });
    outbox.retry(item.clientId);
    expect(outbox.find(item.clientId)).toMatchObject({ state: 'queued', requestId: 'r2' });
    expect(outbox.find(item.clientId)?.refused).toBeUndefined();
    expect(outbox.items).toHaveLength(1);
  });

  it('marks refused sends failed with the reason; retry sends again under a fresh request id', async () => {
    const { daemon, sync } = await live();
    daemon.refuse = 'message-send';
    const item = sync.sendMessage({ runId: 'run-1', to: 'orchestrator', text: '/model opus' });
    const after = sync.sendMessage({ runId: 'run-1', to: 'orchestrator', text: 'next' });
    await settle();
    expect(sync.outbox.find(item.clientId)).toMatchObject({ state: 'failed', error: 'refused: message-send', refused: true });
    // A failure does not hold up the rest of the outbox... but this one is refused too.
    expect(sync.outbox.find(after.clientId)?.state).toBe('failed');
    daemon.refuse = null;
    sync.retrySend(item.clientId);
    await settle();
    const retried = sync.outbox.find(item.clientId)!;
    expect(retried.state).toBe('sent');
    expect(retried.requestId).not.toBe(item.requestId);
  });

  it('answers briefs through the outbox: answered, and the inbox drops the brief at once', async () => {
    const daemon = new FakeDaemon();
    daemon.briefs = [brief('b1'), brief('b2')];
    const { sync } = await live(daemon);
    sync.setOnline(false);
    const item = sync.answerBrief('b1', { choice: 'keep' });
    expect(sync.outbox.find(item.clientId)?.state).toBe('queued');
    sync.setOnline(true);
    await settle();
    expect(sync.outbox.find(item.clientId)?.state).toBe('answered');
    expect(inboxBriefIds(sync.getState())).toEqual(['b2']);
    await settle(100);
    expect(daemon.briefs.map((b) => b.id)).toEqual(['b2']);
  });
});

describe('cache', () => {
  it('shows the last state at once on a cold start, before the home answers', async () => {
    const kv = memoryKv();
    const daemon = new FakeDaemon();
    daemon.briefs = [brief('cached', 'Keep the retry cap?')];
    const first = await live(daemon, { kv });
    await first.sync.stop();

    daemon.kill();
    const { sync } = setup(daemon, { kv });
    await sync.load();
    const state = sync.getState();
    expect(state.fromCache).toBe(true);
    expect(inboxBriefIds(state)).toEqual(['cached']);
    expect(state.data.liveAt).not.toBeNull();
    await sync.start();
    await settle();
    expect(sync.getState().status).toBe('reconnecting');
    expect(inboxBriefIds(sync.getState())).toEqual(['cached']);
  });

  it('forgets the cache and the outbox when the home is unpaired', async () => {
    const kv = memoryKv();
    const { sync } = await live(new FakeDaemon(), { kv });
    sync.sendMessage({ runId: 'run-1', to: 'orchestrator', text: 'hi' });
    await settle();
    await sync.persist();
    expect([...kv.data.keys()].sort()).toEqual(['sambl.cache.home', 'sambl.outbox.home']);
    await sync.stop({ clear: true });
    expect([...kv.data.keys()]).toEqual([]);
  });
});

describe('SyncManager', () => {
  it('runs every paired home on its own: events, a revoked token and unpairing stay with their home', async () => {
    const { store, kv } = memoryStore();
    const pc = new FakeDaemon('pc');
    const mac = new FakeDaemon('mac');
    const daemons: Record<string, FakeDaemon> = { pc, mac };
    const byUrl = (url: string) => daemons[new URL(url).hostname.split('.')[0] ?? '']!;
    const manager = new SyncManager({
      homes: store,
      kv,
      fetch: (url, init) => byUrl(url).fetch(url, init),
      transport: (url, headers, signal) => byUrl(url).transport(url, headers, signal),
    });
    const a = await store.add({ name: 'PC', baseUrl: 'https://pc.example.ts.net', deviceId: 'd1', token: 'token-pc' });
    const b = await store.add({ name: 'Mac', baseUrl: 'https://mac.example.ts.net', deviceId: 'd2', token: 'token-mac' });
    await manager.start();
    await settle();
    const pcSync = manager.get(a.id)!;
    const macSync = manager.get(b.id)!;
    expect([pcSync.getState().status, macSync.getState().status]).toEqual(['live', 'live']);

    mac.reads = [];
    pc.addBrief(brief('pc-brief'));
    await settle(100);
    expect(inboxBriefIds(pcSync.getState())).toEqual(['pc-brief']);
    expect(inboxBriefIds(macSync.getState())).toEqual([]);
    expect(mac.reads).toEqual([]);

    // The Mac revokes this phone: only the Mac goes to "Pair again".
    mac.revoke();
    await settle(1_000);
    expect(macSync.getState().status).toBe('refused');
    expect(store.getState().homes.find((h) => h.id === b.id)?.refused).toBe(true);
    expect(pcSync.getState().status).toBe('live');

    // Network changes reach both.
    manager.setOnline(false);
    expect(manager.get(a.id)?.getState().status).toBe('offline');
    manager.setOnline(true);
    await settle();
    expect(manager.get(a.id)?.getState().status).toBe('live');

    // Unpairing the PC drops its engine, cache and outbox.
    await pcSync.persist();
    await store.remove(a.id);
    await settle();
    expect(manager.get(a.id)).toBeUndefined();
    expect(kv.data.has(`sambl.cache.${a.id}`)).toBe(false);
    await manager.stop();
  });
});
