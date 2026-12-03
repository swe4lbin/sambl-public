// The engine's views against the fake daemon: a plan's detail and the check list load while watched,
// follow the hints that can change them (and only those), survive in the cache, say "missing" on a
// 404 without asking again, and plan actions go out once under a request id.
import { memoryKv } from '@/test-utils';
import { planDetail as detailFixture, RUN } from '@/plans/fixtures';
import { acceptStep } from '@/plans/model';
import type { AppPlanDetail } from '@/wire/app';
import { FakeDaemon } from './fake-daemon';
import { HomeSync, VIEWS_KEPT, viewChangedBy, type HomeSyncDeps } from './home-sync';
import { CHECKS_PATH, checkList, planDetail, planPath } from './select';

jest.useFakeTimers();

const settle = async (ms = 0) => {
  for (let i = 0; i < 5; i += 1) await jest.advanceTimersByTimeAsync(i === 0 ? ms : 0);
};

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
  const { cursor: _cursor, ...body } = detailFixture();
  daemon.planDetails.set(RUN, body);
  return daemon;
}

const detail = (sync: HomeSync) => planDetail(RUN)(sync.getState()) as AppPlanDetail;
const path = planPath(RUN);

afterEach(() => jest.clearAllTimers());

describe('views in the sync engine', () => {
  it('names the hints that can change a view', () => {
    expect(viewChangedBy(path, { scope: 'plans', run_id: RUN })).toBe(true);
    expect(viewChangedBy(path, { scope: 'inbox', run_id: RUN })).toBe(true);
    expect(viewChangedBy(path, { scope: 'agents' })).toBe(true);
    expect(viewChangedBy(path, { scope: 'plans', run_id: 'run-other' })).toBe(false);
    expect(viewChangedBy(path, { scope: 'chat', run_id: RUN })).toBe(false);
    expect(viewChangedBy(CHECKS_PATH, { scope: 'plans', run_id: 'run-other' })).toBe(true);
    expect(viewChangedBy(CHECKS_PATH, { scope: 'agents' })).toBe(false);
  });

  it('loads a plan while watched, refetches it on its own hints only, and stops when unwatched', async () => {
    const daemon = withPlan();
    const sync = await live(daemon);
    expect(daemon.count(path)).toBe(0);
    const stop = sync.watchView(path);
    await settle(10);
    expect(detail(sync).stages).toHaveLength(4);
    expect(daemon.count(path)).toBe(1);

    // Another plan's event, or a chat line, leaves it alone; its own stage event refetches it.
    daemon.event('stage-updated', 'plans', { run_id: 'run-other' });
    daemon.event('message-created', 'chat', { run_id: RUN });
    await settle(100);
    expect(daemon.count(path)).toBe(1);
    const before = detail(sync);
    daemon.planDetails.get(RUN)!.stages = (before.stages as AppPlanDetail['stages']).map((s) => (s.id === 'stage-2' ? { ...s, status: 'done' } : s));
    daemon.event('stage-updated', 'plans', { run_id: RUN });
    await settle(100);
    expect(daemon.count(path)).toBe(2);
    expect(detail(sync).stages.find((s) => s.id === 'stage-2')?.status).toBe('done');
    // Unchanged rows keep their objects, so their rows do not re-render.
    expect(detail(sync).stages[0]).toBe(before.stages[0]);

    stop();
    daemon.event('stage-updated', 'plans', { run_id: RUN });
    await settle(100);
    expect(daemon.count(path)).toBe(2);
  });

  it('keeps viewed plans in the cache, so a cold start shows them before the home answers', async () => {
    const daemon = withPlan();
    const kv = memoryKv();
    const sync = await live(daemon, { kv });
    const stop = sync.watchView(path);
    await settle(10);
    stop();
    await sync.stop();

    daemon.kill();
    const cold = setup(daemon, { kv });
    await cold.start();
    await settle();
    expect(cold.getState().status).not.toBe('live');
    expect(detail(cold).run.title).toBe('WF Migration');
    // Older views beyond the newest few go.
    expect(VIEWS_KEPT).toBeGreaterThan(1);
  });

  it('marks a read the home lacks as missing and does not ask again on every event', async () => {
    const daemon = new FakeDaemon();
    const sync = await live(daemon);
    sync.watchView(CHECKS_PATH);
    await settle(10);
    expect(sync.getState().data.views?.[CHECKS_PATH]?.missing).toBe(true);
    expect(checkList(sync.getState())).toBeNull();
    daemon.event('check-finished', 'plans', { run_id: RUN });
    await settle(100);
    expect(daemon.count(CHECKS_PATH)).toBe(1);

    // A daemon with the read: the list loads and follows plans events.
    const newer = new FakeDaemon('mac');
    newer.checks = [{ check: detailFixture().checks[0], run_title: 'WF Migration' }];
    const mac = await live(newer);
    mac.watchView(CHECKS_PATH);
    await settle(10);
    expect(checkList(mac.getState())?.checks.map((c) => c.check.id)).toEqual(['check-2']);
    newer.checks = [];
    newer.event('check-started', 'plans', { run_id: RUN });
    await settle(100);
    expect(checkList(mac.getState())?.checks).toEqual([]);
  });

  it('sends a plan action once under its request id; the stream brings the change; it refuses while not live', async () => {
    const daemon = withPlan();
    daemon.onCommand = (params) => {
      if (params.kind !== 'plan-accept-proposed') return;
      const body = daemon.planDetails.get(RUN)!;
      body.stages = (body.stages as AppPlanDetail['stages']).map((s) => (s.id === params.stage_id ? { ...s, accepted: true } : s));
    };
    const sync = await live(daemon);
    sync.watchView(path);
    await settle(10);
    expect(detail(sync).stages.find((s) => s.id === 'stage-4')?.accepted).toBe(false);

    await sync.run(acceptStep(RUN, 'stage-4'));
    await settle(100);
    expect(daemon.applied.map((a) => a.kind)).toEqual(['plan-accept-proposed']);
    expect(daemon.applied[0]!.requestId).toMatch(/^m/);
    expect(detail(sync).stages.find((s) => s.id === 'stage-4')?.accepted).toBe(true);

    daemon.refuse = 'plan-remove-stage';
    await expect(sync.run({ kind: 'plan-remove-stage', run_id: RUN, stage_id: 'stage-4' })).rejects.toThrow('refused: plan-remove-stage');

    daemon.kill();
    await settle(10);
    await expect(sync.run(acceptStep(RUN, 'stage-3'))).rejects.toThrow('Not connected');
  });
});
