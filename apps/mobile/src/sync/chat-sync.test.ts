// The engine's chat parts against the fake daemon: older pages, lines pushed out of the newest page,
// seen marks and unread counts, a refused send retried, a waiting one cancelled.
import { chatList, heldLines, threadItems, unreadCount } from '@/chat/model';
import { coordinatorRows } from '@/plans/coordinators';
import { memoryKv } from '@/test-utils';
import type { AppConversation } from '@/wire/app';
import { FakeDaemon } from './fake-daemon';
import { HomeSync, type HomeSyncDeps } from './home-sync';
import { conversationByRun } from './select';

jest.useFakeTimers();

const settle = async (ms = 0) => {
  for (let i = 0; i < 5; i += 1) await jest.advanceTimersByTimeAsync(i === 0 ? ms : 0);
};

const RUN = 'run-1';
const WITH = 'orchestrator';

function setup(daemon: FakeDaemon, extra: Partial<HomeSyncDeps> = {}) {
  let n = 0;
  return new HomeSync({
    homeId: daemon.name,
    baseUrl: `https://${daemon.name}.example.ts.net`,
    token: async () => `token-${daemon.name}`,
    kv: memoryKv(),
    transport: daemon.transport,
    fetch: daemon.fetch,
    newId: () => `r${++n}`,
    ...extra,
  });
}

async function live(daemon: FakeDaemon, extra: Partial<HomeSyncDeps> = {}) {
  const sync = setup(daemon, extra);
  await sync.start();
  await settle();
  expect(sync.getState().status).toBe('live');
  return sync;
}

function withPlan(daemon = new FakeDaemon()) {
  daemon.conversations = [{ run_id: RUN, title: 'Billing export', kind: 'plan', workspace_id: 'w', recipient: WITH }];
  return daemon;
}

/** The fake keeps conversations static: point its newest line at the run's newest. */
function syncLast(daemon: FakeDaemon) {
  const last = daemon.messages.get(RUN)?.at(-1) ?? null;
  daemon.conversations = daemon.conversations.map((c) => (c.run_id === RUN ? ({ ...c, last } as never) : c));
}

const conversation = (sync: HomeSync) => conversationByRun(RUN)(sync.getState()) as AppConversation;

afterEach(() => jest.clearAllTimers());

describe('chat in the sync engine', () => {
  it('loads older pages 50 at a time until the first line, and keeps lines new replies push out of the newest page', async () => {
    const daemon = withPlan();
    daemon.addLines(RUN, Array.from({ length: 120 }, (_, i) => ({ side: i % 2 ? 'agent' : 'user', body: `line ${i + 1}` }) as const));
    const sync = await live(daemon);
    const stop = sync.watch(RUN, WITH);
    await settle(100);
    const bodies = () => heldLines(sync.getState(), RUN, WITH).map((l) => l.message.body);
    expect(bodies()).toHaveLength(50);
    expect(bodies()[0]).toBe('line 71');

    await sync.loadOlder(RUN, WITH);
    expect(bodies()).toHaveLength(100);
    expect(sync.getState().older[`${RUN}|${WITH}`]?.moreBefore).toBe(true);
    expect(daemon.reads.at(-1)).toBe(`conversations/${RUN}/messages`);

    await sync.loadOlder(RUN, WITH);
    expect(bodies()).toEqual(Array.from({ length: 120 }, (_, i) => `line ${i + 1}`));
    expect(sync.getState().older[`${RUN}|${WITH}`]?.moreBefore).toBe(false);
    // Nothing older: no request.
    const reads = daemon.reads.length;
    await sync.loadOlder(RUN, WITH);
    expect(daemon.reads.length).toBe(reads);
    expect(threadItems({ state: sync.getState(), runId: RUN, recipient: WITH, conversation: conversation(sync), seenAtOpen: null, now: daemon.clock }).some((i) => i.kind === 'older')).toBe(false);

    // Three replies push lines 71-73 out of the newest page: the thread still has every line, once.
    daemon.addLines(RUN, [{ side: 'agent', body: 'r1' }, { side: 'agent', body: 'r2' }, { side: 'agent', body: 'r3' }]);
    await settle(100);
    expect(sync.getState().data.messages[`${RUN}|${WITH}`]?.data?.lines[0]?.message.body).toBe('line 74');
    expect(bodies()).toEqual([...Array.from({ length: 120 }, (_, i) => `line ${i + 1}`), 'r1', 'r2', 'r3']);
    stop();
  });

  it('counts only replies after the seen mark; history from before the phone saw the conversation is read', async () => {
    const daemon = withPlan();
    daemon.addLines(RUN, [{ side: 'user', body: 'hi' }, { side: 'agent', body: 'old reply' }]);
    syncLast(daemon);
    const kv = memoryKv();
    const sync = await live(daemon, { kv });
    expect(unreadCount(sync.getState(), conversation(sync))).toBe(0);

    daemon.reply(RUN, 'first new');
    daemon.reply(RUN, 'second new');
    syncLast(daemon);
    await settle(100);
    // Without the page only the newest line is known: at least one.
    expect(unreadCount(sync.getState(), conversation(sync))).toBe(1);
    // With the page, the real count.
    sync.watch(RUN, WITH)();
    await settle(100);
    expect(unreadCount(sync.getState(), conversation(sync))).toBe(2);

    // The user reads the thread to the bottom: nothing unread, and it stays so after a restart.
    const newest = Number(daemon.messages.get(RUN)?.at(-1)?.message.created_at);
    sync.markSeen(RUN, WITH, newest);
    sync.markSeen(RUN, WITH, newest - 1);
    expect(unreadCount(sync.getState(), conversation(sync))).toBe(0);
    await sync.stop();
    const again = setup(daemon, { kv });
    await again.load();
    expect(again.getState().data.seen?.[`${RUN}|${WITH}`]).toBe(newest);
    expect(unreadCount(again.getState(), conversationByRun(RUN)(again.getState()) as AppConversation)).toBe(0);
  });

  it('a refused send shows failed with the reason, goes again under a fresh request id on Retry, then is delivered', async () => {
    const daemon = withPlan();
    const sync = await live(daemon);
    sync.watch(RUN, WITH);
    daemon.refuse = 'message-send';
    const item = sync.sendMessage({ runId: RUN, to: WITH, text: '/compact please' });
    await settle(100);
    const items = () => threadItems({ state: sync.getState(), runId: RUN, recipient: WITH, conversation: conversation(sync), seenAtOpen: null, now: daemon.clock });
    const line = () => items().find((i) => i.kind === 'line' && i.clientId === item.clientId);
    expect(line()).toMatchObject({ delivery: 'failed', note: 'refused: message-send', text: '/compact please' });
    expect(daemon.applied).toEqual([]);

    daemon.refuse = null;
    sync.retrySend(item.clientId);
    await settle(100);
    const sent = sync.outbox.find(item.clientId)!;
    expect(sent.requestId).not.toBe(item.requestId);
    expect(daemon.applied.filter((a) => a.kind === 'message-send')).toHaveLength(1);
    expect(line()).toMatchObject({ delivery: 'sent', messageId: sent.messageId });

    daemon.deliver(sent.messageId!);
    await settle(100);
    expect(line()).toMatchObject({ delivery: 'delivered' });
  });

  it('a line written offline waits for the home and can be cancelled before it goes', async () => {
    const daemon = withPlan();
    const sync = await live(daemon);
    sync.setOnline(false);
    const item = sync.sendMessage({ runId: RUN, to: WITH, text: 'later' });
    await settle(100);
    const items = threadItems({ state: sync.getState(), runId: RUN, recipient: WITH, conversation: conversation(sync), seenAtOpen: null, now: daemon.clock });
    expect(items.find((i) => i.kind === 'line')).toMatchObject({ delivery: 'waiting', clientId: item.clientId });
    sync.cancelSend(item.clientId);
    sync.setOnline(true);
    await settle(100);
    expect(sync.getState().outbox).toEqual([]);
    expect(daemon.applied).toEqual([]);
  });
  it("a Coordinator's role conversation opens, pages older lines and gets a `--to user` reply and a turn summary live, unread like a plan's", async () => {
    // A role run has no Run record (role-<slug>-<hash>); the daemon answers its messages read since ec7cba9.
    const ROLE_RUN = 'role-coordinator-ba081485';
    const ROLE = 'role:coordinator';
    const daemon = new FakeDaemon();
    daemon.conversations = [{ run_id: ROLE_RUN, title: 'Coordinator', kind: 'role', workspace_id: 'w', recipient: ROLE, agent_id: 'agent-coord' }];
    daemon.addLines(ROLE_RUN, Array.from({ length: 60 }, (_, i) => ({ side: i % 2 ? 'agent' : 'user', body: `line ${i + 1}` }) as const));
    const roleLast = () => {
      const last = daemon.messages.get(ROLE_RUN)?.at(-1) ?? null;
      daemon.conversations = daemon.conversations.map((c) => ({ ...c, last }) as never);
    };
    roleLast();
    const sync = await live(daemon);
    const role = () => conversationByRun(ROLE_RUN)(sync.getState()) as AppConversation;
    const bodies = () => heldLines(sync.getState(), ROLE_RUN, ROLE).map((l) => l.message.body);
    expect(role().kind).toBe('role');

    // Opening the chat reads the role run's page with the Coordinator as recipient.
    const stop = sync.watch(ROLE_RUN, ROLE);
    await settle(100);
    expect(daemon.reads).toContain(`conversations/${ROLE_RUN}/messages`);
    expect(bodies()).toHaveLength(50);
    await sync.loadOlder(ROLE_RUN, ROLE);
    expect(bodies()).toEqual(Array.from({ length: 60 }, (_, i) => `line ${i + 1}`));
    const seenAt = Number(daemon.messages.get(ROLE_RUN)?.at(-1)?.message.created_at);
    sync.markSeen(ROLE_RUN, ROLE, seenAt);
    stop();
    expect(unreadCount(sync.getState(), role())).toBe(0);

    // `sambl message send --to user` from the Coordinator's pane, then its turn summary: on the slim stream.
    const [sent] = daemon.addLines(ROLE_RUN, [{ side: 'agent', body: 'Starting it now.' }]);
    daemon.messages.set(ROLE_RUN, daemon.messages.get(ROLE_RUN)!.map((l) => (l.message.id === sent!.message.id ? { ...l, message: { ...l.message, from: 'agent-coord', message_type: 'message' } } : l)));
    daemon.addLines(ROLE_RUN, [{ side: 'agent', body: 'Done: plan started.' }]);
    roleLast();
    await settle(100);
    // The page the thread read stays fresh: both lines are in it, both unread until the thread is read.
    expect(role().last?.message.body).toBe('Done: plan started.');
    expect(bodies().slice(-2)).toEqual(['Starting it now.', 'Done: plan started.']);
    expect(heldLines(sync.getState(), ROLE_RUN, ROLE).at(-2)?.message.message_type).toBe('message');
    expect(unreadCount(sync.getState(), role())).toBe(2);
    // The Chat tab's pinned row, and the Coordinator row of Plans and the header badge.
    const home = { homeId: daemon.name, homeName: 'PC', state: sync.getState() };
    expect(chatList([home]).find((e) => e.runId === ROLE_RUN)?.unread).toBe(2);
    expect(coordinatorRows([home], 'all')[0]?.unread).toBe(2);
  });
});
