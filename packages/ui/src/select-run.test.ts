// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';
import { usePool, type TermHandle } from './store';
import { PanePoolCore } from './pool-core';
import type { Snapshot } from './wire/snapshot';
import { daemonBase, fetchSnapshot, openStream } from './daemon';

vi.mock('./daemon', () => ({
  daemonBase: vi.fn(() => 'http://daemon-a.test'),
  fetchSnapshot: vi.fn(),
  isDemo: vi.fn(() => false),
  openStream: vi.fn(() => () => {}),
  postCmd: vi.fn(async () => ({})),
}));

// Regression: sidebar/palette run rows used to call setView('orch') only, so
// runId kept pointing at the reconcile-picked run and the top-bar title
// described a different run than the selected row.
describe('selectRun', () => {
  beforeEach(() => {
    usePool.getState().loadDemo();
    usePool.setState({ view: 'work' });
  });

  it('binds the picked run and jumps to orch', () => {
    const seeded = usePool.getState().runId;
    const other = usePool.getState().runs.find((r) => r.id !== seeded);
    if (!other) throw new Error('demo seed must expose more than one run');

    usePool.getState().selectRun(other.id);

    expect(usePool.getState().runId).toBe(other.id);
    expect(usePool.getState().view).toBe('orch');
    expect(usePool.getState().stages[0]?.title).toBe('Map endpoint regressions');
  });

  it('starts a distinct orchestrator when selecting a plan without one', async () => {
    const originalSpawn = usePool.getState().spawnTerminals;
    const previousOrchestrator = usePool.getState().orchestratorPaneId;
    const spawn = vi.fn();
    usePool.setState({
      conn: 'live',
      orchestratorSpawnPending: false,
      spawnTerminals: spawn,
    });
    const other = usePool.getState().runs.find((r) => r.id !== usePool.getState().runId);
    if (!other) throw new Error('demo seed must expose more than one run');

    usePool.getState().selectRun(other.id, 'work');
    await Promise.resolve();

    expect(previousOrchestrator).toBe('pane-1');
    expect(usePool.getState().view).toBe('work');
    expect(usePool.getState().orchestratorPaneId).toBeNull();
    expect(spawn).toHaveBeenCalledOnce();
    expect(spawn).toHaveBeenCalledWith('agent', 1, 'omp', 'orchestrator');
    usePool.setState({ spawnTerminals: originalSpawn });
  });

  it('ignores ids outside the runs index', () => {
    const before = usePool.getState().runId;

    usePool.getState().selectRun('run-does-not-exist');

    expect(usePool.getState().runId).toBe(before);
    expect(usePool.getState().view).toBe('work');
  });

  it('reuses the selected plan orchestrator instead of spawning a duplicate', async () => {
    const originalSpawn = usePool.getState().spawnTerminals;
    const spawn = vi.fn();
    usePool.setState({ conn: 'live', spawnTerminals: spawn });

    usePool.getState().selectRun('run-214');
    await Promise.resolve();

    expect(usePool.getState().orchestratorPaneId).toBe('pane-1');
    expect(spawn).not.toHaveBeenCalled();
    usePool.setState({ spawnTerminals: originalSpawn });
  });

  it('switches between each run’s own orchestrator without leaking plan context', () => {
    const state = usePool.getState();
    const runs = [
      { id: 'run-alpha', title: 'Alpha plan', root: 'C:/work/alpha', archived: false, attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS },
      { id: 'run-beta', title: 'Beta plan', root: 'C:/work/beta', archived: false, attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS },
    ];
    state.core.register('pane-alpha', 'run-alpha', 'orchestrator · Alpha plan');
    state.core.register('pane-beta', 'run-beta', 'orchestrator · Beta plan');
    usePool.setState({
      conn: 'live',
      runs,
      agents: [
        { id: 'agent-alpha', profile: 'omp', run_id: 'run-alpha', pane_id: 'pane-alpha' },
        { id: 'agent-beta', profile: 'omp', run_id: 'run-beta', pane_id: 'pane-beta' },
      ],
      runStages: { 'run-alpha': [], 'run-beta': [] },
      runId: 'run-alpha',
      orchestratorPaneId: 'pane-alpha',
    });

    usePool.getState().selectRun('run-beta');
    expect(usePool.getState().runId).toBe('run-beta');
    expect(usePool.getState().orchestratorPaneId).toBe('pane-beta');

    usePool.getState().selectRun('run-alpha');
    expect(usePool.getState().runId).toBe('run-alpha');
    expect(usePool.getState().orchestratorPaneId).toBe('pane-alpha');
    expect(usePool.getState().runs.find((run) => run.id === 'run-alpha')?.root).toBe('C:/work/alpha');
    expect(usePool.getState().runs.find((run) => run.id === 'run-beta')?.root).toBe('C:/work/beta');
  });

  it('archives and restores a plan without deleting it', () => {
    const run = usePool.getState().runs[0];
    if (!run) throw new Error('demo seed must include a plan');

    usePool.getState().archivePlan(run.id);
    expect(usePool.getState().runs.find((item) => item.id === run.id)?.archived).toBe(true);

    usePool.getState().archivePlan(run.id);
    expect(usePool.getState().runs.find((item) => item.id === run.id)?.archived).toBe(false);
  });
  it('does not navigate into an archived workspace before Restore', () => {
    const before = usePool.getState().runId;
    usePool.setState({
      runs: usePool.getState().runs.map((run) => ({ ...run, workspaceArchived: true })),
    });

    usePool.getState().selectRun('run-212');

    expect(usePool.getState().runId).toBe(before);
  });
});

describe('orchestrator identity reconciliation', () => {
  beforeEach(() => {
    usePool.setState({ ...usePool.getInitialState(), core: new PanePoolCore(), spawnTerminals: vi.fn() });
  });

  afterEach(async () => {
    usePool.setState({ conn: 'demo' });
    await Promise.resolve();
    usePool.setState({ ...usePool.getInitialState(), core: new PanePoolCore() });
  });

  function snapshot(): Snapshot {
    return {
      cursor: 1, agents: [], panes: [], attempts: [], messages: [], stages: [], artifacts: [], attention: [], workspaces: [],
      runs: ['alpha', 'beta'].map((id) => ({
        id, title: id, status: 'running', pipeline: { stages: [] }, archived: false,
      })),
    };
  }

  it('recognizes the backend display-name profile with binary omp after selecting another plan', () => {
    const snap = snapshot();
    snap.agents = [
      { id: 'agent-alpha', pane_id: 'pane-alpha', run_id: 'alpha', profile: 'orchestrator · omp' },
      { id: 'agent-beta', pane_id: 'pane-beta', run_id: 'beta', profile: 'orchestrator · omp' },
    ];
    snap.panes = snap.agents.map((agent) => ({
      id: agent.pane_id, run_id: agent.run_id, title: 'Working',
      restart: { cols: 80, rows: 24, cwd: '', profile: { name: agent.profile, binary: 'omp', args: [], profile: '' } },
    }));

    usePool.getState().applySnapshot(snap);
    expect(usePool.getState().orchestratorPaneId).toBe('pane-alpha');
    usePool.getState().selectRun('beta');
    expect(usePool.getState().orchestratorPaneId).toBe('pane-beta');
    usePool.getState().selectRun('alpha');
    expect(usePool.getState().orchestratorPaneId).toBe('pane-alpha');
  });

  it('excludes workers before the orchestrator and retains their attempt evidence across plan switches', () => {
    const snap = snapshot();
    snap.attempts = [
      { id: 'attempt-worker', agent_id: 'worker', run_id: 'alpha', stage_id: 'stage-alpha', number: 1, status: 'running' },
      { id: 'attempt-unbound', run_id: 'alpha', stage_id: 'stage-alpha', number: 2, status: 'created' },
    ];
    snap.agents = [
      { id: 'worker', pane_id: 'worker-pane', run_id: 'alpha', profile: 'orchestrator implementation' },
      { id: 'worker-unbound', pane_id: 'pane-attempt-unbound', run_id: 'alpha', profile: 'orchestrator implementation' },
      { id: 'plain-omp', pane_id: 'pane-plain', run_id: 'alpha', profile: 'omp' },
      { id: 'agent-alpha', pane_id: 'pane-alpha', run_id: 'alpha', profile: 'orchestrator · omp' },
      { id: 'agent-beta', pane_id: 'pane-beta', run_id: 'beta', profile: 'orchestrator · omp' },
    ];
    snap.panes = snap.agents.map((agent) => ({
      id: agent.pane_id, run_id: agent.run_id, title: agent.profile,
      restart: { cols: 80, rows: 24, cwd: '', profile: { name: agent.profile, binary: 'omp', args: ['--system-prompt', 'Instructions'], profile: '' } },
    }));
    snap.messages = ['alpha', 'beta'].map((runId) => ({
      id: `message-${runId}`, run_id: runId, from: 'worker', to: 'orchestrator', body: 'Ready',
      subject: 'Worker status', message_type: 'status', created_at: '2026-09-26T00:00:00Z',
    }));

    usePool.getState().applySnapshot(snap);
    expect(usePool.getState().orchestratorPaneId).toBe('pane-alpha');
    usePool.getState().selectRun('beta');
    expect(usePool.getState().orchestratorPaneId).toBe('pane-beta');
    usePool.getState().selectRun('alpha');
    expect(usePool.getState().orchestratorPaneId).toBe('pane-alpha');
    expect(usePool.getState().attempts).toEqual(snap.attempts);
    expect(usePool.getState().messages).toEqual(snap.messages);
  });

  it('does not promote a worker or an ordinary OMP session with a system prompt', () => {
    const snap = snapshot();
    snap.attempts = [
      { id: 'attempt-worker', agent_id: 'worker', run_id: 'alpha', stage_id: 'stage-alpha', number: 1, status: 'running' },
    ];
    snap.agents = [
      { id: 'worker', pane_id: 'worker-pane', run_id: 'alpha', profile: 'orchestrator implementation' },
      { id: 'plain-omp', pane_id: 'pane-plain', run_id: 'alpha', profile: 'omp' },
    ];
    snap.panes = snap.agents.map((agent) => ({
      id: agent.pane_id, run_id: agent.run_id, title: agent.profile,
      restart: { cols: 80, rows: 24, cwd: '', profile: { name: agent.profile, binary: 'omp', args: ['--system-prompt', 'Instructions'], profile: '' } },
    }));

    usePool.getState().applySnapshot(snap);
    expect(usePool.getState().orchestratorPaneId).toBeNull();
    usePool.getState().selectRun('alpha');
    expect(usePool.getState().orchestratorPaneId).toBeNull();
  });

  it('releasing an old pane owner disposes only its captured handle', () => {
    const oldHandle: TermHandle = {
      focus: vi.fn(), serialize: () => 'old', readVisible: () => 'old', refit: vi.fn(), dispose: vi.fn(),
    };
    const newHandle: TermHandle = {
      focus: vi.fn(), serialize: () => 'new', readVisible: () => 'new', refit: vi.fn(), dispose: vi.fn(),
    };
    const releaseOld = usePool.getState().attachInstance('pane-alpha', oldHandle);
    const releaseNew = usePool.getState().attachInstance('pane-alpha', newHandle);

    releaseOld();
    expect(oldHandle.dispose).toHaveBeenCalledOnce();
    expect(newHandle.dispose).not.toHaveBeenCalled();
    usePool.getState().focusPane('pane-alpha');
    expect(newHandle.focus).toHaveBeenCalledOnce();
    expect(usePool.getState().handles['pane-alpha'].readVisible()).toBe('new');

    releaseNew();
    expect(newHandle.dispose).toHaveBeenCalledOnce();
    expect(usePool.getState().handles['pane-alpha']).toBeUndefined();
  });
});

describe('explicit live run restoration', () => {
  const key = (base: string) => `sambl:selected-run:${base}`;

  function resetStore() {
    usePool.setState({ ...usePool.getInitialState(), core: new PanePoolCore(), spawnTerminals: vi.fn() });
  }

  function snapshot(): Snapshot {
    return {
      cursor: 1,
      runs: ['alpha', 'beta'].map((id) => ({
        id, title: id, status: 'running' as const, root: `C:/repo-${id}`, archived: false, pipeline: { stages: [] },
      })),
      workspaces: [],
      agents: ['alpha', 'beta'].map((id) => ({
        id: `agent-${id}`, pane_id: `pane-${id}`, run_id: id, profile: 'orchestrator · omp',
      })),
      panes: ['alpha', 'beta'].map((id) => ({
        id: `pane-${id}`, run_id: id, title: 'orchestrator · omp',
      })),
      stages: [], attempts: [], messages: [], attention: [], artifacts: [],
    };
  }

  beforeEach(() => {
    window.localStorage.clear();
    vi.mocked(daemonBase).mockReturnValue('http://daemon-a.test');
    resetStore();
  });

  afterEach(async () => {
    usePool.setState({ conn: 'demo' });
    await Promise.resolve();
    resetStore();
    window.localStorage.clear();
    vi.unstubAllGlobals();
  });

  it('returns to an explicitly selected run and its existing orchestrator without a new spawn', async () => {
    const snap = snapshot();
    usePool.getState().applySnapshot(snap);
    expect(usePool.getState().runId).toBe('alpha');
    expect(window.localStorage.getItem(key('http://daemon-a.test'))).toBeNull();

    usePool.getState().selectRun('beta');
    expect(window.localStorage.getItem(key('http://daemon-a.test'))).toBe('beta');
    resetStore();
    usePool.getState().applySnapshot(snap);
    await Promise.resolve();

    expect(usePool.getState().runId).toBe('beta');
    expect(usePool.getState().orchestratorPaneId).toBe('pane-beta');
    expect(usePool.getState().core.ordered().filter((pane) => pane.id === 'pane-beta')).toHaveLength(1);
    expect(usePool.getState().spawnTerminals).not.toHaveBeenCalled();
  });

  it('picks an existing orchestrator on first boot before a run that would need a new one', async () => {
    const snap = snapshot();
    snap.agents = snap.agents.filter((agent) => agent.run_id === 'beta');
    snap.panes = snap.panes.filter((pane) => pane.run_id === 'beta');

    usePool.getState().applySnapshot(snap);
    await Promise.resolve();

    expect(usePool.getState().runId).toBe('beta');
    expect(usePool.getState().orchestratorPaneId).toBe('pane-beta');
    expect(usePool.getState().spawnTerminals).not.toHaveBeenCalled();
    expect(window.localStorage.getItem(key('http://daemon-a.test'))).toBeNull();
  });

  it('does not silently replace an orchestrator whose durable pane is unbound after daemon restart', async () => {
    const snap = snapshot();
    usePool.getState().applySnapshot(snap);
    usePool.getState().selectRun('beta');
    resetStore();
    snap.agents = snap.agents.filter((agent) => agent.run_id !== 'beta');
    usePool.getState().applySnapshot(snap);
    await Promise.resolve();

    expect(usePool.getState().runId).toBe('beta');
    expect(usePool.getState().orchestratorPaneId).toBeNull();
    expect(usePool.getState().orchestratorSpawnError).toContain('new conversation');
    expect(usePool.getState().spawnTerminals).not.toHaveBeenCalled();

    usePool.getState().selectRun('alpha');
    usePool.getState().selectRun('beta');
    await Promise.resolve();
    expect(usePool.getState().spawnTerminals).not.toHaveBeenCalled();

    usePool.getState().ensureOrchestrator();
    expect(usePool.getState().spawnTerminals).toHaveBeenCalledOnce();
  });

  it.each(['missing', 'archived', 'workspace-archived'] as const)('falls back when the saved run is %s', (reason) => {
    const snap = snapshot();
    usePool.getState().applySnapshot(snap);
    usePool.getState().selectRun('beta');
    resetStore();
    if (reason === 'missing') snap.runs = snap.runs.filter((run) => run.id !== 'beta');
    if (reason === 'archived') snap.runs[1]!.archived = true;
    if (reason === 'workspace-archived') snap.workspaces = [{ id: 'root:c:/repo-beta', root: 'C:/repo-beta', archived: true }];

    usePool.getState().applySnapshot(snap);

    expect(usePool.getState().runId).toBe('alpha');
    expect(usePool.getState().orchestratorPaneId).toBe('pane-alpha');
    expect(window.localStorage.getItem(key('http://daemon-a.test'))).toBe('beta');
  });

  it('keeps explicit choices isolated by daemon endpoint', () => {
    const snap = snapshot();
    usePool.getState().applySnapshot(snap);
    usePool.getState().selectRun('beta');

    resetStore();
    vi.mocked(daemonBase).mockReturnValue('http://daemon-b.test');
    usePool.getState().applySnapshot(snap);
    expect(usePool.getState().runId).toBe('alpha');
    expect(window.localStorage.getItem(key('http://daemon-b.test'))).toBeNull();

    resetStore();
    vi.mocked(daemonBase).mockReturnValue('http://daemon-a.test');
    usePool.getState().applySnapshot(snap);
    expect(usePool.getState().runId).toBe('beta');
  });

  it('works without browser storage or a window', () => {
    const snap = snapshot();
    vi.stubGlobal('window', undefined);
    expect(() => usePool.getState().applySnapshot(snap)).not.toThrow();
    expect(() => usePool.getState().selectRun('beta')).not.toThrow();
    resetStore();
    vi.unstubAllGlobals();
    vi.stubGlobal('window', {
      localStorage: {
        getItem: () => { throw new Error('storage disabled'); },
        setItem: () => { throw new Error('storage disabled'); },
      },
    });
    expect(() => usePool.getState().applySnapshot(snap)).not.toThrow();
    expect(() => usePool.getState().selectRun('beta')).not.toThrow();
    vi.unstubAllGlobals();
  });

  it('does not replace a live preference when selecting a demo plan', () => {
    const snap = snapshot();
    usePool.getState().applySnapshot(snap);
    usePool.getState().selectRun('beta');
    usePool.getState().loadDemo();
    usePool.getState().selectRun('run-213');

    expect(usePool.getState().runId).toBe('run-213');
    expect(window.localStorage.getItem(key('http://daemon-a.test'))).toBe('beta');
  });

  it('does not let a fetch started before a selection replace it with a stale run list', async () => {
    const snap = snapshot();
    usePool.getState().applySnapshot(snap);
    vi.mocked(openStream).mockClear();
    vi.mocked(fetchSnapshot).mockImplementationOnce(async () => {
      await Promise.resolve();
      return { ...snap, cursor: 2, runs: snap.runs.filter((run) => run.id === 'alpha') };
    });
    const stop = usePool.getState().connect();
    usePool.getState().selectRun('beta');

    await vi.waitFor(() => expect(openStream).toHaveBeenCalledOnce());
    stop();

    expect(usePool.getState().runId).toBe('beta');
    expect(usePool.getState().orchestratorPaneId).toBe('pane-beta');
    expect(usePool.getState().runs).toHaveLength(2);
  });
});
