// The New plan sheet against fake daemons: the active home's newest workspace by default, Create off
// without terminal input, Create and start (run-create, then run-start with the request), Create
// only (the request kept as notes), a session, a refused start, and another home's workspaces.
// The plan screen's Start for a plan with no orchestrator.
import { act, fireEvent, render, screen } from '@testing-library/react-native';
import { renderRouter } from 'expo-router/testing-library';

import type { Fetch } from '@/api/client';
import { FakeDaemon } from '@/sync/fake-daemon';
import { HomeSync } from '@/sync/home-sync';
import type { SyncManager } from '@/sync/manager';
import { SyncContext } from '@/sync/react';
import { memoryKv } from '@/test-utils';
import type { AppPlanDetail } from '@/wire/app';
import { card, planDetail, RUN } from './fixtures';
import { NewPlanView, type Created } from './NewPlanScreen';
import { PlanView } from './PlanScreen';

const settle = async (ms = 0) => {
  for (let i = 0; i < 5; i += 1) await act(() => jest.advanceTimersByTimeAsync(i === 0 ? ms : 0));
};

function withTerminal(daemon: FakeDaemon, allow: boolean): Fetch {
  return async (input, init) => {
    if (new URL(input).pathname === '/remote/whoami') {
      return new Response(JSON.stringify({ device_id: 'device-pc', allow_terminal_input: allow }), { status: 200, headers: { 'Content-Type': 'application/json' } });
    }
    return daemon.fetch(input, init);
  };
}

const detailFor = (runId: string, root: string): Record<string, unknown> => {
  const { cursor: _cursor, ...body } = planDetail();
  return { ...body, run: { ...body.run, id: runId, root } };
};

/** A home whose daemon knows two workspaces (acme-web's plan is the newest) and answers run-create. */
async function home(id: string, terminal: boolean, workspaces: { runId: string; name: string; root: string }[]) {
  const daemon = new FakeDaemon(id);
  daemon.plans = workspaces.map((w) => card({ run_id: w.runId, title: `${w.name} plan`, workspace_id: `root:${w.root.toLowerCase()}`, workspace_name: w.name }) as unknown as FakeDaemon['plans'][number]);
  for (const w of workspaces) daemon.planDetails.set(w.runId, detailFor(w.runId, w.root));
  let made = 0;
  daemon.onCommand = (params) => (params.kind === 'run-create' || params.kind === 'session-create' ? { run_id: `${params.kind === 'run-create' ? 'run' : 'session'}-new-${++made}` } : undefined);
  const params: Record<string, unknown>[] = [];
  const onCommand = daemon.onCommand;
  daemon.onCommand = (p) => {
    params.push(p);
    return onCommand(p);
  };
  let n = 0;
  const sync = new HomeSync({ homeId: id, baseUrl: `https://${id}.example.ts.net`, token: async () => `token-${id}`, kv: memoryKv(), transport: daemon.transport, fetch: withTerminal(daemon, terminal), newId: () => `${id}-r${++n}` });
  await sync.start();
  return { daemon, sync, params };
}

const PC = [
  { runId: 'run-shop', name: 'shop', root: 'C:/work/shop' },
  { runId: 'run-acme', name: 'acme-web', root: 'C:/work/acme-web' },
];

async function setup({ terminal = true, mac = false }: { terminal?: boolean; mac?: boolean } = {}) {
  jest.useFakeTimers();
  const pc = await home('pc', terminal, PC);
  const other = mac ? await home('mac', true, [{ runId: 'run-app', name: 'sambl', root: '/Users/me/work/sambl' }]) : null;
  const syncs = [pc.sync, ...(other ? [other.sync] : [])];
  const manager = { subscribe: () => () => {}, getVersion: () => 1, get: (id: string) => syncs.find((s) => s.getState().homeId === id), all: () => syncs } as unknown as SyncManager;
  const created: Created[] = [];
  const homes = [{ id: 'pc', name: 'Windows PC' }, ...(mac ? [{ id: 'mac', name: 'Mac mini' }] : [])];
  await render(
    <SyncContext.Provider value={manager}>
      <NewPlanView homes={homes} initialHomeId="pc" onCreated={(c) => created.push(c)} />
    </SyncContext.Provider>,
  );
  await settle(200);
  return { pc, mac: other, created };
}

const pressed = (id: string) => screen.getByTestId(id).props.accessibilityState?.selected;

afterEach(() => jest.useRealTimers());

describe('the New plan sheet', () => {
  it('creates a plan in the newest workspace and starts it with the request', async () => {
    const { pc, created } = await setup();
    expect(pressed('new-plan-workspace-acme-web')).toBe(true);
    expect(pressed('new-plan-workspace-shop')).toBe(false);
    expect(pressed('new-plan-start-now')).toBe(true);
    await fireEvent.changeText(screen.getByTestId('new-plan-title'), 'Retry policy');
    await fireEvent.changeText(screen.getByTestId('new-plan-request'), 'Make the retries configurable.\nKeep v1 as default.');
    await fireEvent.press(screen.getByTestId('new-plan-create'));
    await settle(200);
    expect(pc.params.map((p) => p.kind)).toEqual(['run-create', 'run-start']);
    expect(pc.params[0]).toMatchObject({ name: 'Retry policy', root: 'C:/work/acme-web' });
    expect(pc.params[1]).toMatchObject({ run_id: 'run-new-1', request: 'Make the retries configurable.\nKeep v1 as default.' });
    expect(created).toEqual([{ homeId: 'pc', runId: 'run-new-1', kind: 'plan', started: true }]);
  });

  it('creates only, in the picked workspace, keeping the request as the plan notes', async () => {
    const { pc, created } = await setup();
    await fireEvent.press(screen.getByTestId('new-plan-workspace-shop'));
    await settle(200);
    await fireEvent.press(screen.getByTestId('new-plan-create-only'));
    await fireEvent.changeText(screen.getByTestId('new-plan-title'), 'Export');
    await fireEvent.changeText(screen.getByTestId('new-plan-request'), 'CSV export of orders');
    await fireEvent.press(screen.getByTestId('new-plan-create'));
    await settle(200);
    expect(pc.params).toEqual([
      expect.objectContaining({ kind: 'run-create', root: 'C:/work/shop', name: 'Export' }),
      { kind: 'run-set-notes', run_id: 'run-new-1', notes: 'CSV export of orders' },
    ]);
    expect(created[0]).toMatchObject({ runId: 'run-new-1', started: false });
  });

  it('starts a session with its agent CLI', async () => {
    const { pc, created } = await setup();
    await fireEvent.press(screen.getByTestId('new-plan-kind-session'));
    await fireEvent.press(screen.getByTestId('new-plan-cli-omp'));
    await fireEvent.press(screen.getByTestId('new-plan-create'));
    await settle(200);
    expect(pc.params).toEqual([{ kind: 'session-create', root: 'C:/work/acme-web', title: '', agent_cli: 'omp', mode: 'worktree', panes: 1 }]);
    expect(created).toEqual([{ homeId: 'pc', runId: 'session-new-1', kind: 'session', started: true }]);
  });

  it('keeps Create off without terminal input and says which switch to turn on', async () => {
    const { pc } = await setup({ terminal: false });
    await fireEvent.changeText(screen.getByTestId('new-plan-title'), 'Retry policy');
    expect(screen.getByTestId('new-plan-problem').props.children).toMatch(/Allow terminal input/);
    await fireEvent.press(screen.getByTestId('new-plan-create'));
    await settle(200);
    expect(pc.params).toEqual([]);
  });

  it('opens a plan whose start was refused, and says why', async () => {
    const { pc, created } = await setup();
    pc.daemon.refuse = 'run-start';
    pc.daemon.refuseWith = 'rejected: plan run-new-1 is paused';
    await fireEvent.changeText(screen.getByTestId('new-plan-title'), 'Retry policy');
    await fireEvent.press(screen.getByTestId('new-plan-create'));
    await settle(200);
    expect(screen.getByTestId('new-plan-error').props.children).toBe('Created, but not started: rejected: plan run-new-1 is paused');
    expect(created).toEqual([]);
    await fireEvent.press(screen.getByTestId('new-plan-open'));
    expect(created).toEqual([{ homeId: 'pc', runId: 'run-new-1', kind: 'plan', started: false }]);
  });

  it("offers another home's workspaces", async () => {
    const { pc, mac } = await setup({ mac: true });
    await fireEvent.press(screen.getByTestId('new-plan-home-mac'));
    await settle(200);
    expect(pressed('new-plan-workspace-sambl')).toBe(true);
    expect(screen.queryByTestId('new-plan-workspace-acme-web')).toBeNull();
    await fireEvent.changeText(screen.getByTestId('new-plan-title'), 'Ship it');
    await fireEvent.press(screen.getByTestId('new-plan-create'));
    await settle(200);
    expect(pc.params).toEqual([]);
    expect(mac!.params[0]).toMatchObject({ kind: 'run-create', root: '/Users/me/work/sambl' });
  });
});

describe('the plan screen', () => {
  async function plan(detail: AppPlanDetail, terminal: boolean) {
    const daemon = new FakeDaemon('pc');
    const { cursor: _cursor, ...body } = detail;
    daemon.planDetails.set(RUN, body);
    let n = 0;
    const sync = new HomeSync({ homeId: 'pc', baseUrl: 'https://pc.example.ts.net', token: async () => 'token-pc', kv: memoryKv(), transport: daemon.transport, fetch: withTerminal(daemon, terminal), newId: () => `r${++n}` });
    await renderRouter({ index: () => <PlanView sync={sync} homeId="pc" homeName={null} runId={RUN} /> }, { initialUrl: '/' });
    await act(() => sync.start());
    await act(() => jest.advanceTimersByTimeAsync(200));
    return daemon;
  }

  it('starts a plan that has no orchestrator yet, with terminal input only', async () => {
    const fresh = planDetail({ agents: [], stages: [], attempts: [], checks: [], briefs: [], run: { ...planDetail().run, pipeline: { stages: [] } } });
    const daemon = await plan(fresh, true);
    expect(await screen.findByTestId('plan-start')).toBeTruthy();
    expect(screen.queryByTestId('plan-open-terminal')).toBeNull();
    await fireEvent.press(screen.getByTestId('plan-start'));
    await act(() => jest.advanceTimersByTimeAsync(200));
    expect(daemon.applied.map((a) => a.kind)).toEqual(['run-start']);
  });

  it("links a running plan's orchestrator terminal and offers no Start", async () => {
    await plan(planDetail(), true);
    expect(await screen.findByTestId('plan-open-terminal')).toBeTruthy();
    expect(screen.queryByTestId('plan-start')).toBeNull();
  });

  it('offers no Start without terminal input', async () => {
    await plan(planDetail({ agents: [] }), false);
    expect(await screen.findByTestId('plan-status')).toBeTruthy();
    expect(screen.queryByTestId('plan-start')).toBeNull();
  });
});
