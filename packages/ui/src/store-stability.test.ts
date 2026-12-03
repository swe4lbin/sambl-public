import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { PanePoolCore } from './pool-core';
import { usePool, wantsFullSnapshot } from './store';
import type { Snapshot } from './wire/snapshot';
import { fetchSnapshot, openStream, postCmd } from './daemon';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: vi.fn(() => () => {}),
}));

const run = (id: string, archived = false) => ({ id, title: id, status: 'running' as const, root: 'C:/repo', archived, pipeline: { stages: [] } });
const pane = (id: string, runId = 'live') => ({ id, run_id: runId, title: id });
const agent = (id: string, paneId: string, runId = 'live') => ({ id, pane_id: paneId, run_id: runId, profile: 'orchestrator · omp' });

const snapshot = (cursor: number, extra: Partial<Snapshot> = {}): Snapshot => ({
  cursor, agents: [agent('ag-orch', 'orch')], panes: [pane('orch')], attempts: [], messages: [], stages: [], artifacts: [], attention: [], workspaces: [],
  runs: [run('live'), run('old', true)],
  ...extra,
} as Snapshot);

const handle = () => ({
  focus: () => {}, serialize: () => '', readVisible: () => '', refit: () => {}, dispose: vi.fn<() => void>(),
});

const state = () => usePool.getState();
let stop = () => {};

beforeEach(() => {
  vi.useFakeTimers();
  vi.mocked(fetchSnapshot).mockReset();
  vi.mocked(postCmd).mockReset();
  vi.mocked(postCmd).mockResolvedValue({});
  vi.mocked(openStream).mockClear();
  usePool.setState({
    core: new PanePoolCore(), closedPanes: [], conn: 'boot', connReason: null, reconnecting: false, snapshotCursor: -1,
    runId: null, runs: [], messages: [], attempts: [], agents: [], attention: [], runStages: {}, stages: [], view: 'orch',
    fullHistory: false, omittedMessages: {}, orchestratorPaneId: null, orchestratorSpawnPending: false, orchestratorSpawnError: null,
    paneMeta: {}, paneOutputAt: {}, paneErrors: {}, paneClosing: {}, handles: {}, commandError: null, maximizedId: null,
  });
});

afterEach(() => {
  stop();
  stop = () => {};
  vi.useRealTimers();
});

describe('panes follow the daemon', () => {
  test('a pane the snapshot no longer lists is removed and its terminal disposed', () => {
    state().applySnapshot(snapshot(1, { panes: [pane('orch'), pane('gone')] }));
    const gone = handle();
    usePool.setState((s) => ({ handles: { ...s.handles, gone }, maximizedId: 'gone', paneOutputAt: { gone: 5 } }));
    expect(state().core.has('gone')).toBe(true);

    // Closed from the CLI or another window: PaneClosed, then a snapshot without it.
    state().applySnapshot(snapshot(2));
    expect(state().core.has('gone')).toBe(false);
    expect(gone.dispose).toHaveBeenCalledTimes(1);
    expect(state().handles.gone).toBeUndefined();
    expect(state().paneMeta.gone).toBeUndefined();
    expect(state().paneOutputAt.gone).toBeUndefined();
    expect(state().maximizedId).toBeNull();
  });

  test('the orchestrator this window is starting survives snapshots that do not list it yet', () => {
    state().applySnapshot(snapshot(1, { agents: [], panes: [] }));
    usePool.setState({ orchestratorPaneId: 'starting', orchestratorSpawnPending: true });
    state().core.register('starting', 'live', 'orchestrator · omp');
    state().applySnapshot(snapshot(2, { agents: [], panes: [] }));
    expect(state().core.has('starting')).toBe(true);
  });

  test('a failed orchestrator launch leaves no phantom pane behind', async () => {
    state().applySnapshot(snapshot(1, { agents: [], panes: [] }));
    await vi.advanceTimersByTimeAsync(0);
    vi.mocked(postCmd).mockRejectedValue(new Error('spawn refused'));
    usePool.setState({ orchestratorPaneId: null, orchestratorSpawnPending: false, orchestratorSpawnError: null });
    for (let i = 0; i < 3; i += 1) {
      state().ensureOrchestrator();
      await vi.advanceTimersByTimeAsync(10);
    }
    expect(state().core.ordered()).toEqual([]);
    expect(state().orchestratorSpawnError).toBe('spawn refused');
    expect(Object.keys(state().paneErrors)).toEqual([]);
  });

  test('an unchanged snapshot keeps every derived object; output ticks leave paneMeta alone', () => {
    const snap = () => snapshot(1, {
      settings: { default_cli: 'claude' } as never,
      knowledge: [{ id: 'kn-1', workspace_id: 'w', section: 'test', title: 't', body: 'b' }] as never,
      workspace_settings: [{ workspace_id: 'w', base_branches: [{ repo: '', branch: 'main' }], setup_commands: [] }] as never,
      sessions: undefined,
    });
    state().applySnapshot(snap());
    const first = state();
    state().applySnapshot({ ...snap(), cursor: 2 });
    const second = state();
    for (const key of ['paneMeta', 'globalSettings', 'knowledge', 'workspaceBases', 'workspaceSetups', 'workspaceTesting', 'workspaceClaudeTrust', 'checks', 'knowledgeProposals', 'knowledgeReviews', 'omittedMessages', 'resolutionStages', 'sessions', 'paneOutputAt', 'paneErrors'] as const) {
      expect(second[key], key).toBe(first[key]);
    }
    state().recordPaneOutput('orch', 10_000);
    expect(state().paneMeta).toBe(first.paneMeta);
    expect(state().paneOutputAt.orch).toBe(10_000);
    // At most one update per second per pane.
    const outputAt = state().paneOutputAt;
    state().recordPaneOutput('orch', 10_500);
    expect(state().paneOutputAt).toBe(outputAt);
  });
});

describe('closing a pane', () => {
  test('a refused close keeps the pane and says why', async () => {
    state().applySnapshot(snapshot(1, { panes: [pane('orch'), pane('worker')], agents: [agent('ag-orch', 'orch'), agent('ag-w', 'worker')] }));
    const worker = handle();
    usePool.setState((s) => ({ handles: { ...s.handles, worker } }));
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('pane is busy'));
    state().closePane('worker');
    expect(state().paneClosing.worker).toBe(true);
    await vi.advanceTimersByTimeAsync(0);
    expect(state().core.has('worker')).toBe(true);
    expect(worker.dispose).not.toHaveBeenCalled();
    expect(state().commandError).toBe('Could not close worker: pane is busy');
    expect(state().paneClosing.worker).toBeUndefined();
  });

  test('an accepted close drops the pane; its tombstone goes once a snapshot no longer lists it', async () => {
    const panes = [pane('orch'), pane('worker')];
    state().applySnapshot(snapshot(1, { panes }));
    state().closePane('worker');
    await vi.advanceTimersByTimeAsync(0);
    expect(vi.mocked(postCmd)).toHaveBeenCalledWith('http://daemon.test', { kind: 'pane-close', pane_id: 'worker' });
    expect(state().core.has('worker')).toBe(false);
    expect(state().closedPanes).toEqual(['worker']);
    // A snapshot fetched before the close still lists it: it stays closed.
    state().applySnapshot(snapshot(2, { panes }));
    expect(state().core.has('worker')).toBe(false);
    expect(state().closedPanes).toEqual(['worker']);
    state().applySnapshot(snapshot(3));
    expect(state().closedPanes).toEqual([]);
  });

  test('offline, a close is refused instead of dropping a pane the daemon still runs', () => {
    state().applySnapshot(snapshot(1, { panes: [pane('orch'), pane('worker')] }));
    usePool.setState({ conn: 'offline' });
    state().closePane('worker');
    expect(postCmd).not.toHaveBeenCalledWith(expect.anything(), expect.objectContaining({ kind: 'pane-close' }));
    expect(state().core.has('worker')).toBe(true);
    expect(state().commandError).toBe('Connect to the daemon to close worker');
  });

  test('a refused send to a pane says so', async () => {
    state().applySnapshot(snapshot(1));
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('no such session'));
    state().sendToPane('orch', 'hello');
    await vi.advanceTimersByTimeAsync(0);
    expect(state().commandError).toBe('Could not send to orch: no such session');
  });
});

describe('connection state', () => {
  test('a snapshot a command fetched while offline does not claim the stream is live', () => {
    state().applySnapshot(snapshot(1));
    expect(state().conn).toBe('live');
    usePool.setState({ conn: 'offline' });
    state().applySnapshot(snapshot(2));
    expect(state().conn).toBe('offline');
    expect(state().snapshotCursor).toBe(2);
  });

  test('a reconnect takes a restarted daemon whose cursor started over', async () => {
    usePool.setState({ snapshotCursor: 900 });
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot(3, { runs: [run('live'), run('fresh')] }));
    stop = state().connect();
    await vi.waitFor(() => expect(openStream).toHaveBeenCalled());
    expect(state().conn).toBe('live');
    expect(state().snapshotCursor).toBe(3);
    expect(state().runs.map((r) => r.id)).toContain('fresh');
    expect(vi.mocked(openStream).mock.calls[0]![1]).toBe(3);
    // Out-of-order fetches on the same connection are still rejected.
    state().applySnapshot(snapshot(2, { runs: [run('live')] }));
    expect(state().runs.map((r) => r.id)).toContain('fresh');
  });
});

describe('full history', () => {
  test('is fetched while a screen shows it, in any view, until that screen closes it', () => {
    usePool.setState({ runId: 'live', runs: [{ id: 'live', title: 'live', attention: 0, artifacts: 0, settings: {} as never }], fullHistory: true, view: 'orch' });
    expect(wantsFullSnapshot(state())).toBe(true);
    // The phone's Chat asks for it outside the Plan view, and closes it when it goes.
    usePool.setState({ view: 'home' });
    expect(wantsFullSnapshot(state())).toBe(true);
    usePool.setState({ view: 'orch' });
    state().closeFullHistory();
    expect(state().fullHistory).toBe(false);
    expect(wantsFullSnapshot(state())).toBe(false);
  });

  test('an archived plan fetches full only in the Plan view', () => {
    usePool.setState({ runId: 'old', runs: [{ id: 'old', title: 'old', archived: true, attention: 0, artifacts: 0, settings: {} as never }], view: 'orch' });
    expect(wantsFullSnapshot(state())).toBe(true);
    usePool.setState({ view: 'work' });
    expect(wantsFullSnapshot(state())).toBe(false);
  });
});
