// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { StepPanel } from './StepPanel';
import { usePool } from './store';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';
import { fetchSnapshot, postCmd } from './daemon';
import type { Snapshot } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));

const failedReason = 'Worker checkout failed: this folder is not a Git repository. Change Worker checkout to Main checkout in Plan settings, then Retry.';
function snapshot(cursor: number, status: Snapshot['stages'][number]['status'], worktree_policy: 'isolated' | 'main', retry = false): Snapshot {
  const attempts: Snapshot['attempts'] = [{
    id: 'attempt-1', number: 1, run_id: 'run-1', stage_id: 'stage-1', status: 'failed', exit_reason: failedReason,
  }];
  if (retry) attempts.push({ id: 'attempt-2', number: 2, run_id: 'run-1', stage_id: 'stage-1', status: 'running' });
  return {
    cursor,
    runs: [{ id: 'run-1', title: 'Plan', status: 'running', root: 'C:/repo', archived: false,
      pipeline: { stages: ['stage-1'] }, settings: { ...DEFAULT_PLAN_SETTINGS, worktree_policy } }],
    workspaces: [],
    stages: [{ id: 'stage-1', kind: 'implementor', title: 'Build feature', status, accepted: true,
      done_items: 0, total_items: 3, progress: 0, gate: false, proposed_by: 'human' }],
    agents: [], panes: [], attention: [], artifacts: [], attempts, messages: [],
  };
}

let host: HTMLDivElement;
let root: Root;
/** The plan panel's Step tab with the step selected; Retry is one of its action buttons. */
function render() {
  act(() => root.render(<StepPanel stageId="stage-1" paneId={null} onOpenStep={() => {}} onOpenTerminal={() => {}} onOpenChecks={() => {}} />));
}
function click(name: string) {
  const button = [...host.querySelectorAll('button')].find((item) => item.textContent?.trim().startsWith(name));
  if (!button) throw new Error(`Missing button: ${name}`);
  act(() => button.dispatchEvent(new MouseEvent('click', { bubbles: true })));
}

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  vi.mocked(fetchSnapshot).mockReset();
  usePool.setState({
    runId: 'run-1', conn: 'live', snapshotCursor: -1, stageStatusErrors: {}, orchestratorSpawnPending: false,
    stages: [{ id: 'stage-1', kind: 'implementor', title: 'Build feature', spec: '', status: 'failed', done: 0, total: 3, owner: '', accepted: true }],
    attempts: [{ id: 'attempt-1', number: 1, run_id: 'run-1', stage_id: 'stage-1', status: 'failed', exit_reason: failedReason }],
    runs: [{ id: 'run-1', title: 'Plan', root: 'C:/repo', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS, worktree_policy: 'isolated' } }],
    spawnTerminals: vi.fn(),
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('failed stage retry', () => {
  it('shows the latest checkout failure and displays a rejected Retry command without changing stage status', async () => {
    render();
    expect(host.querySelector('.p-error')?.textContent).toContain(failedReason);
    expect(host.textContent).toContain('Retry');
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('stage status rejected'));
    await act(async () => {
      click('Retry');
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', expect.objectContaining({
      kind: 'plan-update-stage', run_id: 'run-1', stage_id: 'stage-1', status: 'running',
    }));
    expect(host.querySelector('[role="alert"]')?.textContent).toBe('stage status rejected');
    expect(usePool.getState().stages[0]?.status).toBe('failed');
  });

  it('refreshes corrected plan settings before an explicit Retry, then applies only the daemon snapshot', async () => {
    vi.mocked(fetchSnapshot).mockResolvedValueOnce(snapshot(2, 'failed', 'main'));
    const correctedSettings = { ...DEFAULT_PLAN_SETTINGS, worktree_policy: 'main' as const };
    await act(async () => {
      usePool.getState().setPlanSettings('run-1', correctedSettings);
      await vi.waitFor(() => {
        expect(fetchSnapshot).toHaveBeenCalled();
        expect(usePool.getState().runs[0]?.settings.worktree_policy).toBe('main');
      });
    });
    expect(usePool.getState().stages[0]?.status).toBe('failed');
    const snapshotCallsBeforeRetry = vi.mocked(fetchSnapshot).mock.calls.length;

    vi.mocked(fetchSnapshot).mockResolvedValueOnce(snapshot(3, 'running', 'main', true));
    render();
    await act(async () => {
      click('Retry');
      await vi.waitFor(() => expect(fetchSnapshot).toHaveBeenCalledTimes(snapshotCallsBeforeRetry + 1));
    });
    expect(postCmd).toHaveBeenNthCalledWith(1, 'http://daemon.test', {
      kind: 'run-set-settings', run_id: 'run-1', settings: correctedSettings,
    });
    expect(postCmd).toHaveBeenNthCalledWith(2, 'http://daemon.test', expect.objectContaining({
      kind: 'plan-update-stage', run_id: 'run-1', stage_id: 'stage-1', status: 'running',
    }));
    expect(usePool.getState().stages[0]?.status).toBe('running');
    expect(usePool.getState().attempts.map((attempt) => attempt.id)).toEqual(['attempt-1', 'attempt-2']);
    expect(host.querySelector('.p-error')).toBeNull();
  });

  it('shows the blocking checkout plan and opens its worker', () => {
    const reason = 'Waiting for checkout held by Other plan · Build foundation (blocker-agent)';
    usePool.getState().core.register('pane-blocker', 'run-1', 'worker · Build foundation');
    usePool.setState({
      stages: [{ id: 'stage-1', kind: 'implementor', title: 'Build feature', spec: '', status: 'queued', done: 0, total: 3, owner: '', accepted: true }],
      attempts: [{ id: 'attempt-waiting', number: 1, run_id: 'run-1', stage_id: 'stage-1', status: 'created', exit_reason: reason }],
      agents: [{ id: 'blocker-agent', pane_id: 'pane-blocker', run_id: 'run-1', profile: 'worker' }],
    });
    render();
    expect(host.textContent).toContain('Waiting for checkout');
    expect(host.textContent).toContain('Other plan · Build foundation');
    click('Open blocking agent');
    expect(usePool.getState().view).toBe('work');
    expect(usePool.getState().core.focusedId).toBe('pane-blocker');
  });

  it('finds the blocking agent before the worktree policy hint', () => {
    const reason = 'Waiting for checkout held by This plan · Build foundation (blocker-agent). This plan runs its steps in one checkout under worktree policy main; let parallel steps run side by side with `sambl plan settings --run run-1 --worktree-policy isolated`';
    usePool.getState().core.register('pane-blocker', 'run-1', 'worker · Build foundation');
    usePool.setState({
      stages: [{ id: 'stage-1', kind: 'implementor', title: 'Build feature', spec: '', status: 'queued', done: 0, total: 3, owner: '', accepted: true }],
      attempts: [{ id: 'attempt-waiting', number: 1, run_id: 'run-1', stage_id: 'stage-1', status: 'created', exit_reason: reason }],
      agents: [{ id: 'blocker-agent', pane_id: 'pane-blocker', run_id: 'run-1', profile: 'worker' }],
    });
    render();
    expect(host.textContent).toContain('--worktree-policy isolated');
    click('Open blocking agent');
    expect(usePool.getState().core.focusedId).toBe('pane-blocker');
  });

  it('names a memory wait and offers no blocking agent', () => {
    const reason = 'Waiting for memory, 2.0 GiB free, 5.0 GiB needed (1.0 GiB reserve + 4.0 GiB for a worker)';
    usePool.setState({
      stages: [{ id: 'stage-1', kind: 'implementor', title: 'Build feature', spec: '', status: 'queued', done: 0, total: 3, owner: '', accepted: true }],
      attempts: [{ id: 'attempt-waiting', number: 1, run_id: 'run-1', stage_id: 'stage-1', status: 'created', exit_reason: reason }],
      agents: [],
    });
    render();
    const wait = host.querySelector('.p-error');
    expect(wait?.querySelector('b')?.textContent).toBe('Waiting for memory');
    expect(wait?.textContent).toContain(reason);
    expect(host.textContent).not.toContain('Waiting for checkout');
    expect(host.textContent).not.toContain('Open blocking agent');
  });

  it('gives other waits a neutral heading', () => {
    const reason = 'Waiting for a heavy-job slot held by Other plan';
    usePool.setState({
      stages: [{ id: 'stage-1', kind: 'implementor', title: 'Build feature', spec: '', status: 'queued', done: 0, total: 3, owner: '', accepted: true }],
      attempts: [{ id: 'attempt-waiting', number: 1, run_id: 'run-1', stage_id: 'stage-1', status: 'created', exit_reason: reason }],
      agents: [],
    });
    render();
    expect(host.querySelector('.p-error b')?.textContent).toBe('Waiting');
    expect(host.textContent).not.toContain('Open blocking agent');
  });
});
