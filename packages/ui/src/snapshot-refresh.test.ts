import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { PanePoolCore } from './pool-core';
import { usePool, wantsFullSnapshot } from './store';
import type { Snapshot } from './wire/snapshot';
import { fetchSnapshot, openStream } from './daemon';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: vi.fn(() => () => {}),
}));

const run = (id: string, archived = false) => ({ id, title: id, status: 'running' as const, root: 'C:/repo', archived, pipeline: { stages: [] } });
const message = (id: string, runId: string) => ({ id, run_id: runId, from: 'w', to: 'o', message_type: 'message', subject: id, body: '', created_at: '2026-09-28T00:00:00Z' });
const attempt = (id: string, status: 'running' | 'succeeded') => ({ id, run_id: 'live', stage_id: 'st', number: 1, status, agent_id: null, started_at: null, finished_at: null, heartbeat_at: null, exit_reason: null });

const snapshot = (cursor: number, extra: Partial<Snapshot> = {}): Snapshot => ({
  cursor, agents: [], panes: [], attempts: [], messages: [], stages: [], artifacts: [], attention: [], workspaces: [],
  runs: [run('live'), run('old', true)],
  ...extra,
});

let stop = () => {};

beforeEach(() => {
  vi.useFakeTimers();
  vi.mocked(fetchSnapshot).mockReset();
  vi.mocked(openStream).mockClear();
  usePool.setState({
    core: new PanePoolCore(), closedPanes: [], conn: 'boot', connReason: null, reconnecting: false, snapshotCursor: -1,
    runId: null, runs: [], messages: [], attempts: [], agents: [], attention: [], runStages: {}, stages: [],
    fullHistory: false, omittedMessages: {}, orchestratorSpawnPending: false,
  });
});

afterEach(() => {
  stop();
  stop = () => {};
  vi.useRealTimers();
});

const fullFlags = () => vi.mocked(fetchSnapshot).mock.calls.map(([, options]) => options?.full ?? false);

describe('snapshot refresh', () => {
  test('a burst of stream events refreshes once, 250ms after the last', async () => {
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot(1));
    stop = usePool.getState().connect();
    await vi.waitFor(() => expect(openStream).toHaveBeenCalled());
    // Let the boot's own follow-ups (orchestrator start) settle first.
    await vi.advanceTimersByTimeAsync(1000);
    const { onEvent } = vi.mocked(openStream).mock.calls[0]![2];
    const before = vi.mocked(fetchSnapshot).mock.calls.length;
    for (let i = 0; i < 12; i += 1) {
      onEvent();
      await vi.advanceTimersByTimeAsync(20);
    }
    expect(vi.mocked(fetchSnapshot).mock.calls.length).toBe(before);
    await vi.advanceTimersByTimeAsync(250);
    expect(vi.mocked(fetchSnapshot).mock.calls.length).toBe(before + 1);
  });

  test('an unchanged snapshot keeps every array, a changed attempt only its own', () => {
    const state = () => usePool.getState();
    const snap = () => snapshot(2, { messages: [message('m1', 'live')], attempts: [attempt('a1', 'running'), attempt('a2', 'running')] });
    state().applySnapshot(snap());
    const first = state();
    state().applySnapshot(snap());
    expect(state().messages).toBe(first.messages);
    expect(state().attempts).toBe(first.attempts);
    expect(state().runs).toBe(first.runs);
    expect(state().runStages).toBe(first.runStages);
    expect(state().attention).toBe(first.attention);

    state().applySnapshot(snapshot(3, { messages: [message('m1', 'live')], attempts: [attempt('a1', 'running'), attempt('a2', 'succeeded')] }));
    expect(state().messages).toBe(first.messages);
    expect(state().attempts).not.toBe(first.attempts);
    expect(state().attempts[0]).toBe(first.attempts[0]);
  });

  test('older messages are listed, and history or an archived plan fetches the full snapshot', async () => {
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot(4, { omitted: { archived_runs: ['old'], messages: [{ run_id: 'live', count: 7 }] } }));
    stop = usePool.getState().connect();
    await vi.waitFor(() => expect(usePool.getState().conn).toBe('live'));
    expect(usePool.getState().omittedMessages).toEqual({ live: 7 });
    expect(fullFlags().every((full) => !full)).toBe(true);

    usePool.getState().selectRun('live');
    usePool.getState().loadFullHistory();
    expect(fullFlags().at(-1)).toBe(true);
    // Choosing another plan goes back to the recent snapshot, unless it is archived.
    usePool.getState().selectRun('old');
    expect(usePool.getState().fullHistory).toBe(false);
    expect(wantsFullSnapshot(usePool.getState())).toBe(true);
    expect(fullFlags().at(-1)).toBe(true);
  });

  test('a recent snapshot does not replace details a full one is bringing', async () => {
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot(11));
    stop = usePool.getState().connect();
    await vi.waitFor(() => expect(openStream).toHaveBeenCalled());
    // Let the boot's own follow-ups (orchestrator start) settle first.
    await vi.advanceTimersByTimeAsync(1000);
    const { onEvent } = vi.mocked(openStream).mock.calls[0]![2];
    let resolveRecent!: (snap: Snapshot) => void;
    vi.mocked(fetchSnapshot).mockReturnValueOnce(new Promise((done) => { resolveRecent = done; }));
    onEvent();
    await vi.advanceTimersByTimeAsync(250);
    expect(fullFlags().at(-1)).toBe(false);

    // History is asked for while that recent fetch is in flight.
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot(12, { messages: [message('old-1', 'live'), message('new-1', 'live')] }));
    usePool.getState().loadFullHistory();
    await vi.advanceTimersByTimeAsync(0);
    expect(usePool.getState().messages.map((m) => m.id)).toEqual(['old-1', 'new-1']);

    resolveRecent(snapshot(13, { messages: [message('new-1', 'live')], omitted: { archived_runs: [], messages: [{ run_id: 'live', count: 1 }] } }));
    await vi.advanceTimersByTimeAsync(0);
    expect(usePool.getState().messages.map((m) => m.id)).toEqual(['old-1', 'new-1']);
  });
});
