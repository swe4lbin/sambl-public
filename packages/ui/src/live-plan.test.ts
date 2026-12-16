import { beforeEach, describe, expect, it, vi } from 'vitest';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';
import { planStatus, stagesForRun } from './plan-status';
import { fetchSnapshot, postCmd } from './daemon';
import type { Snapshot } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
}));

function planSnapshot(cursor: number, stageIds: string[], stages: Snapshot['stages'], attempts: Snapshot['attempts'] = []): Snapshot {
  return {
    cursor,
    runs: [{ id: 'run-live', title: 'Live plan', status: 'running', root: '.', archived: false, pipeline: { stages: stageIds }, settings: DEFAULT_PLAN_SETTINGS }],
    workspaces: [],
    stages,
    agents: [], panes: [], attention: [], artifacts: [], attempts, messages: [],
  };
}

const stage = (id: string, options: Partial<Snapshot['stages'][number]> = {}): Snapshot['stages'][number] => ({
  id, kind: 'implementor', title: id, status: 'queued', accepted: true,
  done_items: 0, total_items: 4, progress: 0, gate: false, proposed_by: 'human',
  ...options,
});

function workspaceSnapshot(cursor: number, includeCreated = false): Snapshot {
  const runs: Snapshot['runs'] = [
    { id: 'plan-a', title: 'Plan A', status: 'running', root: 'C:/repo', archived: false, pipeline: { stages: [] }, settings: DEFAULT_PLAN_SETTINGS },
    { id: 'plan-b', title: 'Plan B', status: 'running', root: 'C:/repo', archived: false, pipeline: { stages: [] }, settings: DEFAULT_PLAN_SETTINGS },
  ];
  if (includeCreated) runs.push({
    id: 'plan-created', title: 'New plan', status: 'running', root: 'C:/repo', archived: false,
    pipeline: { stages: [] }, settings: DEFAULT_PLAN_SETTINGS,
  });
  return { cursor, runs, workspaces: [], stages: [], agents: [], panes: [], attention: [], artifacts: [], attempts: [], messages: [] };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

describe('live plan projection', () => {
  beforeEach(() => {
    usePool.setState({
      core: new PanePoolCore(),
      paneMeta: {},
      runId: null,
      snapshotCursor: -1,
      selectionRevision: 0,
      conn: 'boot',
      spawnTerminals: vi.fn(),
    });
  });
  it.each(['command', 'snapshot'] as const)('keeps a newer plan or workspace selection while the create %s is pending', async (pending) => {
    const before = workspaceSnapshot(1);
    const after = workspaceSnapshot(2, true);
    if (pending === 'command') {
      before.runs[1]!.root = 'C:/other-workspace';
      after.runs[1]!.root = 'C:/other-workspace';
    }
    usePool.getState().applySnapshot(before);
    const command = deferred<unknown>();
    const snapshot = deferred<Snapshot>();
    vi.mocked(postCmd).mockReset().mockReturnValue(pending === 'command' ? command.promise : Promise.resolve({}));
    vi.mocked(fetchSnapshot).mockReset().mockReturnValue(snapshot.promise);

    usePool.getState().createRun('New plan', 'C:/repo');
    if (pending === 'snapshot') await vi.waitFor(() => expect(fetchSnapshot).toHaveBeenCalledOnce());
    else expect(fetchSnapshot).not.toHaveBeenCalled();
    usePool.getState().selectRun('plan-b');
    if (pending === 'command') command.resolve({});
    await vi.waitFor(() => expect(fetchSnapshot).toHaveBeenCalledOnce());
    snapshot.resolve(after);
    await vi.waitFor(() => expect(usePool.getState().runs).toHaveLength(3));

    expect(usePool.getState().runId).toBe('plan-b');
    expect(usePool.getState().runs.find((run) => run.id === 'plan-created')).toBeDefined();
  });

  it('selects the created plan when no newer selection was made', async () => {
    usePool.getState().applySnapshot(workspaceSnapshot(1));
    const command = deferred<unknown>();
    const snapshot = deferred<Snapshot>();
    vi.mocked(postCmd).mockReset().mockReturnValue(command.promise);
    vi.mocked(fetchSnapshot).mockReset().mockReturnValue(snapshot.promise);

    usePool.getState().createRun('New plan', 'C:/repo');
    expect(usePool.getState().runId).toBe('plan-a');
    command.resolve({});
    await vi.waitFor(() => expect(fetchSnapshot).toHaveBeenCalledOnce());
    expect(usePool.getState().runId).toBe('plan-a');
    snapshot.resolve(workspaceSnapshot(2, true));
    await vi.waitFor(() => expect(usePool.getState().runId).toBe('plan-created'));
  });

  it('does not disturb selection when creation fails', async () => {
    usePool.getState().applySnapshot(workspaceSnapshot(1));
    const command = deferred<unknown>();
    vi.mocked(postCmd).mockReset().mockReturnValue(command.promise);
    vi.mocked(fetchSnapshot).mockReset();
    usePool.getState().createRun('New plan', 'C:/repo');
    usePool.getState().selectRun('plan-b');
    command.reject(new Error('creation failed'));

    await vi.waitFor(() => expect(usePool.getState().workspaceError).toBe('creation failed'));
    expect(usePool.getState().runId).toBe('plan-b');
    expect(fetchSnapshot).not.toHaveBeenCalled();
  });
  it.each([
    ['add', { kind: 'plan-add-stage', run_id: 'run-live', stage_kind: 'reviewer', title: 'Review change', spec: 'Check behavior', after: null, parallel_group: 'checks' }],
    ['insert', { kind: 'plan-add-stage', run_id: 'run-live', stage_kind: 'reviewer', title: 'New reviewer', spec: '', after: 'first' }],
  ] as const)('reconciles a live stage %s immediately after the command', async (action, command) => {
    const before = planSnapshot(1, ['first', 'last'], [stage('first'), stage('last')]);
    const after = planSnapshot(2, ['first', 'created', 'last'], [
      stage('first'), stage('created', { kind: 'reviewer', title: command.title, spec: command.spec }), stage('last'),
    ]);
    usePool.getState().applySnapshot(before);
    vi.mocked(postCmd).mockResolvedValueOnce({});
    vi.mocked(fetchSnapshot).mockResolvedValueOnce(after);

    if (action === 'add') usePool.getState().stageAdd('reviewer', 'Review change', 'Check behavior', 'checks');
    else usePool.getState().stageInsert('reviewer', 1);

    await vi.waitFor(() => expect(usePool.getState().stages.map((item) => item.id)).toEqual(['first', 'created', 'last']));
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', command);
    expect(fetchSnapshot).toHaveBeenCalledWith('http://daemon.test');
    expect(usePool.getState().stages.filter((item) => item.id === 'created')).toHaveLength(1);
  });

  it('does not add a phantom live step when the daemon rejects the command', async () => {
    vi.mocked(fetchSnapshot).mockClear();
    usePool.getState().applySnapshot(planSnapshot(1, ['first'], [stage('first')]));
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('daemon rejected stage'));

    usePool.getState().stageAdd('reviewer');

    await vi.waitFor(() => expect(postCmd).toHaveBeenCalled());
    expect(fetchSnapshot).not.toHaveBeenCalled();
    expect(usePool.getState().stages.map((item) => item.id)).toEqual(['first']);
  });


  it('reconciles daemon stage additions, acceptance, order, worker and progress immediately, including after reload', () => {
    usePool.getState().applySnapshot(planSnapshot(10, ['a'], [stage('a', { parallel_group: 'review' })]));
    expect(usePool.getState().stages.map((item) => item.id)).toEqual(['a']);

    const updated = planSnapshot(14, ['b', 'a'], [
      stage('a', { status: 'running', done_items: 2, progress: 0.5, parallel_group: 'review' }),
      stage('b', { title: 'New worker proposal', accepted: true, parallel_group: 'review' }),
    ], [{ id: 'attempt-b', number: 1, run_id: 'run-live', stage_id: 'a', agent_id: 'worker-7', status: 'running' }]);
    usePool.getState().applySnapshot(updated);

    expect(usePool.getState().stages).toMatchObject([
      { id: 'b', title: 'New worker proposal', accepted: true, parallelGroup: 'review' },
      { id: 'a', status: 'running', done: 2, total: 4, owner: 'worker-7', parallelGroup: 'review' },
    ]);
    expect(planStatus(stagesForRun(usePool.getState(), 'run-live'))).toMatchObject({ done: 0, total: 2, running: 1 });

    // A new UI session receives the same ordered daemon projection from its snapshot.
    usePool.setState({ runId: null, snapshotCursor: -1 });
    usePool.getState().applySnapshot(updated);
    expect(usePool.getState().stages).toMatchObject([
      { id: 'b', accepted: true },
      { id: 'a', status: 'running', done: 2, owner: 'worker-7' },
    ]);
  });

  it('shows only the live retry as an Agent while keeping both attempts in history', () => {
    const snapshot = planSnapshot(30, ['a'], [stage('a', { status: 'running' })], [
      { id: 'attempt-old', number: 1, run_id: 'run-live', stage_id: 'a', agent_id: 'agent-old', status: 'failed' },
      { id: 'attempt-new', number: 2, run_id: 'run-live', stage_id: 'a', agent_id: 'agent-new', status: 'running' },
    ]);
    snapshot.panes = [
      { id: 'pane-attempt-old', run_id: 'run-live', title: 'worker · same stage', restart: null },
      { id: 'pane-attempt-new', run_id: 'run-live', title: 'worker · same stage', restart: null },
    ];
    snapshot.agents = [{ id: 'agent-new', run_id: 'run-live', pane_id: 'pane-attempt-new', profile: 'worker' }];
    usePool.getState().core.register('pane-attempt-old', 'run-live', 'worker · same stage');

    usePool.getState().applySnapshot(snapshot);

    const state = usePool.getState();
    expect(state.core.ordered().map((pane) => pane.id)).toEqual(['pane-attempt-new']);
    expect(state.paneMeta['pane-attempt-new']).toMatchObject({ kind: 'agent', lifecycle: 'live' });
    expect(state.attempts.map((attempt) => attempt.id)).toEqual(['attempt-old', 'attempt-new']);
  });

  it('keeps completed worker panes only when that plan opts in', () => {
    const snapshot = planSnapshot(32, ['a'], [stage('a', { status: 'done' })], [
      { id: 'attempt-a', number: 1, run_id: 'run-live', stage_id: 'a', agent_id: 'agent-a', status: 'succeeded' },
    ]);
    snapshot.panes = [{ id: 'pane-attempt-a', run_id: 'run-live', title: 'worker · a', restart: null }];
    usePool.getState().applySnapshot(snapshot);
    expect(usePool.getState().core.ordered()).toHaveLength(0);

    const kept = {
      ...snapshot,
      cursor: 33,
      runs: snapshot.runs.map((run) => ({
        ...run,
        settings: { ...DEFAULT_PLAN_SETTINGS, keep_completed_workers: true },
      })),
    };
    usePool.getState().applySnapshot(kept);
    expect(usePool.getState().core.ordered().map((pane) => pane.id)).toEqual(['pane-attempt-a']);
    expect(usePool.getState().attempts.map((attempt) => attempt.id)).toEqual(['attempt-a']);
  });

  it('keeps a reused live worker pane while showing distinct attempt history', () => {
    const snapshot = planSnapshot(31, ['a', 'b'], [
      stage('a', { status: 'done' }),
      stage('b', { status: 'running' }),
    ], [
      { id: 'attempt-a', number: 1, run_id: 'run-live', stage_id: 'a', agent_id: 'shared-agent', status: 'succeeded' },
      { id: 'attempt-b', number: 1, run_id: 'run-live', stage_id: 'b', agent_id: 'shared-agent', status: 'running' },
    ]);
    snapshot.panes = [{ id: 'pane-attempt-a', run_id: 'run-live', title: 'worker · a', restart: null }];
    snapshot.agents = [{ id: 'shared-agent', run_id: 'run-live', pane_id: 'pane-attempt-a', profile: 'worker' }];
    usePool.getState().applySnapshot(snapshot);

    expect(usePool.getState().core.ordered().map((pane) => pane.id)).toEqual(['pane-attempt-a']);
    expect(usePool.getState().stages.find((item) => item.id === 'b')?.owner).toBe('shared-agent');
    expect(usePool.getState().attempts.map((attempt) => attempt.id)).toEqual(['attempt-a', 'attempt-b']);
  });

  it('does not let an older in-flight snapshot roll back a newer daemon projection', () => {
    usePool.getState().applySnapshot(planSnapshot(22, ['new'], [stage('new', { accepted: false })]));
    usePool.getState().applySnapshot(planSnapshot(21, ['old'], [stage('old')]));

    expect(usePool.getState().snapshotCursor).toBe(22);
    expect(usePool.getState().stages.map((item) => item.id)).toEqual(['new']);
  });

  it('posts full settings for the requested plan and waits for the snapshot before displaying them', () => {
    const alpha = { id: 'alpha', title: 'Alpha', status: 'running' as const, pipeline: { stages: [] }, settings: DEFAULT_PLAN_SETTINGS };
    const beta = { id: 'beta', title: 'Beta', status: 'running' as const, pipeline: { stages: [] },
      settings: { granularity: 'focused' as const, worker_assignment: 'reuse' as const, start_policy: 'manual' as const } };
    const snapshot = { ...planSnapshot(31, [], []), runs: [alpha, beta] };
    usePool.getState().applySnapshot(snapshot);
    vi.mocked(postCmd).mockClear();

    const changed = { ...beta.settings, granularity: 'broad' as const };
    usePool.getState().setPlanSettings('beta', changed);
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', {
      kind: 'run-set-settings', run_id: 'beta', settings: changed,
    });
    usePool.setState({ conn: 'offline' });
    usePool.getState().setPlanSettings('beta', DEFAULT_PLAN_SETTINGS);
    expect(postCmd).toHaveBeenCalledTimes(1);
    expect(usePool.getState().runs.find((run) => run.id === 'beta')?.settings).toEqual(beta.settings);

    usePool.getState().applySnapshot({ ...snapshot, cursor: 32, runs: [alpha, { ...beta, settings: changed }] });
    usePool.getState().selectRun('beta');
    expect(usePool.getState().runs.find((run) => run.id === usePool.getState().runId)?.settings).toEqual(changed);
    usePool.getState().selectRun('alpha');
    expect(usePool.getState().runs.find((run) => run.id === usePool.getState().runId)?.settings).toEqual(DEFAULT_PLAN_SETTINGS);
  });

  it('shows defaults for legacy snapshots and retains each plan’s preferences after reload', () => {
    const legacy = { id: 'legacy', title: 'Legacy', status: 'running' as const, pipeline: { stages: [] } } as Snapshot['runs'][number];
    const configured = { id: 'configured', title: 'Configured', status: 'done' as const, pipeline: { stages: [] },
      settings: { granularity: 'broad' as const, worker_assignment: 'reuse' as const, start_policy: 'manual' as const } };
    const snapshot = { ...planSnapshot(40, [], []), runs: [legacy, configured] };
    usePool.getState().applySnapshot(snapshot);
    expect(usePool.getState().runs.find((run) => run.id === 'legacy')?.settings).toEqual(DEFAULT_PLAN_SETTINGS);
    usePool.getState().selectRun('configured');
    expect(usePool.getState().runs.find((run) => run.id === usePool.getState().runId)?.settings).toEqual(configured.settings);

    usePool.setState({ runId: null, snapshotCursor: -1 });
    usePool.getState().applySnapshot(snapshot);
    expect(usePool.getState().runs.find((run) => run.id === 'configured')?.settings).toEqual(configured.settings);
    expect(usePool.getState().runs.find((run) => run.id === usePool.getState().runId)?.settings).toEqual(DEFAULT_PLAN_SETTINGS);
  });
  it('falls back from an archived workspace and restores without unarchiving plans', () => {
    const alpha = { id: 'alpha', title: 'Alpha', status: 'running' as const, root: 'C:\\work\\repo', archived: true, pipeline: { stages: [] } };
    const beta = { id: 'beta', title: 'Beta', status: 'running' as const, root: 'c:/WORK/repo/', archived: false, pipeline: { stages: [] } };
    const other = { id: 'other', title: 'Other', status: 'running' as const, root: 'C:/work/other', pipeline: { stages: [] } };
    const base = { ...planSnapshot(60, [], []), runs: [alpha, beta, other] };
    usePool.getState().applySnapshot(base);
    usePool.setState({ runId: 'beta' });

    usePool.getState().applySnapshot({
      ...base,
      cursor: 61,
      workspaces: [{ id: 'root:c:/work/repo', archived: true }],
    });
    expect(usePool.getState().runId).toBe('other');
    expect(usePool.getState().runs.filter((run) => run.root?.toLowerCase().includes('repo')).every((run) => run.workspaceArchived)).toBe(true);

    usePool.setState({ runId: 'other' });
    usePool.getState().applySnapshot({
      ...base,
      cursor: 62,
      workspaces: [{ id: 'root:c:/work/repo', archived: false }],
    });
    expect(usePool.getState().runs.find((run) => run.id === 'alpha')?.archived).toBe(true);
    expect(usePool.getState().runs.find((run) => run.id === 'beta')?.archived).toBe(false);
    expect(usePool.getState().runs.find((run) => run.id === 'alpha')?.workspaceArchived).toBe(false);
  });
  it('keeps workspace archival offline disabled and surfaces daemon failures', async () => {
    const archive = usePool.getState().archiveWorkspace;
    vi.mocked(postCmd).mockClear();
    usePool.setState({ conn: 'offline', workspaceError: null });
    archive('root:c:/work/repo', true);
    expect(postCmd).not.toHaveBeenCalled();

    usePool.setState({ conn: 'live', workspaceError: null });
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('daemon rejected archive'));
    archive('root:c:/work/repo', true);
    await vi.waitFor(() => expect(usePool.getState().workspaceError).toBe('daemon rejected archive'));
  });
  it('archives and restores a workspace through the daemon command', async () => {
    const active = {
      ...planSnapshot(80, [], []),
      runs: [{ id: 'one', title: 'One', status: 'running' as const, root: 'C:/work/repo', archived: false, pipeline: { stages: [] }, settings: DEFAULT_PLAN_SETTINGS }],
    };
    const archived = { ...active, cursor: 81, workspaces: [{ id: 'root:c:/work/repo', archived: true }] };
    const restored = { ...active, cursor: 82, workspaces: [{ id: 'root:c:/work/repo', archived: false }] };
    vi.mocked(postCmd).mockResolvedValue({});
    vi.mocked(fetchSnapshot).mockResolvedValueOnce(archived).mockResolvedValueOnce(restored);
    usePool.getState().applySnapshot(active);
    usePool.setState({ conn: 'live' });

    usePool.getState().archiveWorkspace('root:c:/work/repo', true);
    await vi.waitFor(() => expect(usePool.getState().runs[0]?.workspaceArchived).toBe(true));
    expect(postCmd).toHaveBeenLastCalledWith('http://daemon.test', {
      kind: 'workspace-set-archived', workspace_id: 'root:c:/work/repo', archived: true,
    });

    usePool.getState().archiveWorkspace('root:c:/work/repo', false);
    await vi.waitFor(() => expect(usePool.getState().runs[0]?.workspaceArchived).toBe(false));
    expect(postCmd).toHaveBeenLastCalledWith('http://daemon.test', {
      kind: 'workspace-set-archived', workspace_id: 'root:c:/work/repo', archived: false,
    });
  });


  it('surfaces archive errors and retries against a fresh durable snapshot', async () => {
    const active = planSnapshot(70, [], []);
    const archived = { ...active, cursor: 71, runs: active.runs.map((run) => ({ ...run, archived: true })) };
    usePool.getState().applySnapshot(active);
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('daemon rejected archive'))
      .mockResolvedValueOnce({});
    vi.mocked(fetchSnapshot).mockResolvedValueOnce(archived);

    usePool.getState().archivePlan('run-live', true);
    await vi.waitFor(() => expect(usePool.getState().archivePlanError).toBe('daemon rejected archive'));
    expect(usePool.getState().runs[0]?.archived).toBe(false);

    usePool.getState().archivePlan('run-live', true);
    await vi.waitFor(() => expect(usePool.getState().runs[0]?.archived).toBe(true));
    expect(usePool.getState().archivePlanError).toBeNull();
    expect(postCmd).toHaveBeenLastCalledWith('http://daemon.test', {
      kind: 'run-set-archived', run_id: 'run-live', archived: true,
    });
  });

  it('archives a second plan clicked while the first one is still archiving', async () => {
    usePool.getState().applySnapshot(workspaceSnapshot(80));
    const first = deferred<unknown>();
    vi.mocked(postCmd).mockReset().mockReturnValueOnce(first.promise).mockResolvedValue({});
    vi.mocked(fetchSnapshot).mockReset().mockResolvedValue(workspaceSnapshot(81));

    usePool.getState().archivePlan('plan-a', true);
    expect(usePool.getState().archivingPlanIds).toEqual(['plan-a']);
    usePool.getState().archivePlan('plan-b', true);
    // Not dropped: sent at once, and each row shows its own archive.
    expect(postCmd).toHaveBeenLastCalledWith('http://daemon.test', {
      kind: 'run-set-archived', run_id: 'plan-b', archived: true,
    });
    expect(usePool.getState().archivingPlanIds).toEqual(['plan-a', 'plan-b']);
    await vi.waitFor(() => expect(usePool.getState().archivingPlanIds).toEqual(['plan-a']));
    // A click on the plan already archiving waits for that one.
    usePool.getState().archivePlan('plan-a', true);
    expect(postCmd).toHaveBeenCalledTimes(2);
    first.resolve({});
    await vi.waitFor(() => expect(usePool.getState().archivingPlanIds).toEqual([]));
    expect(usePool.getState().archivePlanError).toBeNull();
  });

  it('archives several plans with one batch request and resolves the result per plan', async () => {
    usePool.getState().applySnapshot(workspaceSnapshot(95));
    vi.mocked(postCmd).mockReset().mockResolvedValue({ result: { seqs: [3], plans: [{ run_id: 'plan-a' }, { run_id: 'plan-b', refused: 'unknown run plan-b' }] } });
    vi.mocked(fetchSnapshot).mockReset().mockResolvedValue(workspaceSnapshot(96));

    const results = await usePool.getState().archivePlans(['plan-a', 'plan-b']);
    expect(postCmd).toHaveBeenCalledOnce();
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', { kind: 'runs-set-archived', run_ids: ['plan-a', 'plan-b'], archived: true });
    expect(results).toEqual([{ run_id: 'plan-a' }, { run_id: 'plan-b', refused: 'unknown run plan-b' }]);
    expect(usePool.getState().archivingPlanIds).toEqual([]);
  });

  it('reads the keep pin and last user contact from the snapshot (none from older daemons)', () => {
    const snapshot = workspaceSnapshot(97);
    snapshot.runs[0] = { ...snapshot.runs[0]!, kept: true, contact_recorded: true, last_user_contact: { at: '1700000000000', kind: 'chat', backfilled: true } };
    usePool.getState().applySnapshot(snapshot);
    const [a, b] = usePool.getState().runs;
    expect(a).toMatchObject({ kept: true, contactRecorded: true, lastUserContact: { at: '1700000000000', kind: 'chat', backfilled: true } });
    expect(b?.kept).toBeUndefined();
    expect(b?.lastUserContact).toBeUndefined();
    expect(b?.contactRecorded).toBeUndefined();
  });

  it('archives a single plan while Tidy up works through its list', async () => {
    usePool.getState().applySnapshot(workspaceSnapshot(90));
    const tidy = deferred<unknown>();
    vi.mocked(postCmd).mockReset().mockReturnValueOnce(tidy.promise).mockResolvedValue({});
    vi.mocked(fetchSnapshot).mockReset().mockResolvedValue(workspaceSnapshot(91));

    const batch = usePool.getState().archivePlans(['plan-a']);
    usePool.getState().archivePlan('plan-b', true);
    expect(postCmd).toHaveBeenLastCalledWith('http://daemon.test', {
      kind: 'run-set-archived', run_id: 'plan-b', archived: true,
    });
    await vi.waitFor(() => expect(usePool.getState().archivingPlanIds).toEqual(['plan-a']));
    tidy.resolve({});
    await batch;
    expect(usePool.getState().archivingPlanIds).toEqual([]);
  });
});
