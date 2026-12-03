// The outbox's Undo window and "Still send?": held answers wait, then go; Undo drops one only while
// it waits; a message older than 10 minutes waits for the user's Send; a dismiss is an answer item.
// Also the failure buzz across homes (components/feedback.ts).
import { watchFailures } from '@/components/feedback';
import { memoryKv } from '@/test-utils';
import { brief, FakeDaemon } from './fake-daemon';
import { HomeSync } from './home-sync';
import { needsConfirm, Outbox, STALE_MS } from './outbox';

jest.useFakeTimers();
const settle = async (ms = 0) => {
  for (let i = 0; i < 5; i += 1) await jest.advanceTimersByTimeAsync(i === 0 ? ms : 0);
};

async function live(briefs = [brief('b1', 'Keep the cap?', { answer_spec: 'text' })]) {
  const daemon = new FakeDaemon('pc');
  daemon.briefs = briefs;
  let n = 0;
  const sync = new HomeSync({ homeId: 'pc', baseUrl: 'https://pc.example.ts.net', token: async () => 'token-pc', kv: memoryKv(), transport: daemon.transport, fetch: daemon.fetch, newId: () => `r${++n}`, now: () => Date.now() });
  await sync.start();
  await settle();
  expect(sync.getState().status).toBe('live');
  return { daemon, sync };
}

afterEach(() => jest.clearAllTimers());

describe('the Undo window', () => {
  it('holds an answer for its window, then sends it once', async () => {
    const { daemon, sync } = await live();
    const item = sync.answerBrief('b1', { text: 'yes' }, null, 'yes', 3_000);
    await settle(2_900);
    expect(daemon.applied).toEqual([]);
    expect(sync.getState().outbox[0]).toMatchObject({ clientId: item.clientId, state: 'queued' });
    await settle(200);
    expect(daemon.applied.map((a) => a.kind)).toEqual(['brief-answer']);
    expect(sync.undoAnswer(item.clientId)).toBe(false);
    await sync.stop();
  });

  it('Undo drops a held answer; a message sent meanwhile does not wait for it', async () => {
    const { daemon, sync } = await live();
    daemon.conversations = [{ run_id: 'run-1', title: 'x', kind: 'plan', workspace_id: 'w', recipient: 'orchestrator' }];
    const item = sync.answerBrief('b1', { text: 'yes' }, null, 'yes', 3_000);
    sync.sendMessage({ runId: 'run-1', to: 'orchestrator', text: 'hello' });
    await settle(100);
    expect(daemon.applied.map((a) => a.kind)).toEqual(['message-send']);
    expect(sync.undoAnswer(item.clientId)).toBe(true);
    await settle(5_000);
    expect(daemon.applied.map((a) => a.kind)).toEqual(['message-send']);
    expect(sync.getState().outbox.some((i) => i.clientId === item.clientId)).toBe(false);
    await sync.stop();
  });

  it('a dismiss goes as brief-dismiss through the outbox', async () => {
    const { daemon, sync } = await live();
    sync.dismissBrief('b1', null, 'Dismissed');
    await settle(100);
    expect(daemon.applied.map((a) => a.kind)).toEqual(['brief-dismiss']);
    expect(sync.getState().departed.map((d) => [d.briefId, d.kind])).toEqual([['b1', 'brief-dismissed']]);
    await sync.stop();
  });
});

describe('"Still send?"', () => {
  it('a message older than 10 minutes waits for Send; a fresh one goes', () => {
    let now = 1_000_000;
    let id = 0;
    const outbox = new Outbox(memoryKv(), 'pc', () => now, () => `r${++id}`);
    const old = outbox.enqueueMessage({ runId: 'run-1', to: 'orchestrator', text: 'old' });
    now += STALE_MS + 1;
    expect(needsConfirm(outbox.find(old.clientId)!, now)).toBe(true);
    expect(outbox.nextQueued()).toBeUndefined();
    const fresh = outbox.enqueueMessage({ runId: 'run-1', to: 'orchestrator', text: 'fresh' });
    expect(outbox.nextQueued()?.clientId).toBe(fresh.clientId);
    outbox.update(old.clientId, { confirmed: true });
    expect(outbox.nextQueued()?.clientId).toBe(old.clientId);
    // Answers never ask: they are not chat lines.
    const answer = outbox.enqueueAnswer('b1', { text: 'x' });
    now += STALE_MS + 1;
    expect(needsConfirm(outbox.find(answer.clientId)!, now)).toBe(false);
  });
});

describe('the failure buzz', () => {
  it('buzzes once per newly failed item of any home', async () => {
    const { daemon, sync } = await live();
    const buzz = jest.fn();
    const manager = { subscribe: () => () => {}, all: () => [sync] };
    const stop = watchFailures(manager, buzz);
    daemon.refuse = 'brief-answer';
    sync.answerBrief('b1', { text: 'no' });
    await settle(100);
    expect(buzz).toHaveBeenCalledTimes(1);
    expect(buzz).toHaveBeenCalledWith('failure');
    sync.dropAnswer(sync.getState().outbox[0]!.clientId);
    await settle(100);
    expect(buzz).toHaveBeenCalledTimes(1);
    stop();
    await sync.stop();
  });
});
