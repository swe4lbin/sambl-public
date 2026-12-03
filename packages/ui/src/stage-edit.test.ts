import { beforeEach, describe, expect, it, vi } from 'vitest';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';
import { postCmd } from './daemon';
import type { Snapshot } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  postCmd: vi.fn(async () => ({})),
}));

const snapshot = (cursor: number, status: 'queued' | 'running' | 'done' = 'queued', title = 'Original'): Snapshot => ({
  cursor,
  runs: [{ id: 'run-edit', title: 'Plan', status: 'running', root: '.', archived: false, pipeline: { stages: ['step-edit'] }, settings: DEFAULT_PLAN_SETTINGS }],
  stages: [{ id: 'step-edit', kind: 'implementor', title, spec: 'Original specification', status, accepted: true, done_items: 0, total_items: 2, progress: 0, gate: false, proposed_by: 'human' }],
  workspaces: [],
  agents: [], panes: [], attention: [], artifacts: [], attempts: [], messages: [],
});

beforeEach(() => {
  vi.clearAllMocks();
  usePool.setState({ core: new PanePoolCore(), paneMeta: {}, runId: null, snapshotCursor: -1, conn: 'boot' });
});

describe('stage edits', () => {
  it('sends edits to the daemon and restores edited content from a later snapshot', () => {
    usePool.getState().applySnapshot(snapshot(1));
    usePool.getState().stageEdit('step-edit', {
      kind: 'reviewer', title: '  Reviewed feature  ', spec: 'New acceptance criteria', parallelGroup: '  review  ',
    });

    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', {
      kind: 'plan-edit-stage', run_id: 'run-edit', stage_id: 'step-edit', stage_kind: 'reviewer',
      title: 'Reviewed feature', spec: 'New acceptance criteria', parallel_group: 'review',
    });

    usePool.setState({ runId: null, snapshotCursor: -1 });
    const persisted = snapshot(2, 'queued', 'Reviewed feature');
    persisted.stages[0] = { ...persisted.stages[0], kind: 'reviewer', spec: 'New acceptance criteria', parallel_group: 'review' };
    usePool.getState().applySnapshot(persisted);
    expect(usePool.getState().stages[0]).toMatchObject({
      kind: 'reviewer', title: 'Reviewed feature', spec: 'New acceptance criteria', parallelGroup: 'review',
    });
  });

  it('clears a parallel group with an empty group, since null keeps it', () => {
    usePool.getState().applySnapshot(snapshot(1));
    usePool.getState().stageEdit('step-edit', { kind: 'implementor', title: 'Original', spec: 'Same', parallelGroup: '  ' });
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', expect.objectContaining({ kind: 'plan-edit-stage', parallel_group: '' }));
    vi.mocked(postCmd).mockClear();
    usePool.getState().stageEdit('step-edit', { kind: 'implementor', title: 'Original', spec: 'Same' });
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', expect.objectContaining({ kind: 'plan-edit-stage', parallel_group: null }));
  });

  it.each([
    ['running', 'Running'],
    ['done', 'Done'],
  ] as const)('refuses edits to %s steps', (status, _label) => {
    usePool.getState().applySnapshot(snapshot(1, status));
    usePool.getState().stageEdit('step-edit', {
      kind: 'reviewer', title: 'Changed', spec: 'Changed specification', parallelGroup: 'new-group',
    });
    expect(postCmd).not.toHaveBeenCalled();
    expect(usePool.getState().stages[0].title).toBe('Original');
  });

  it('refuses blank titles without changing the projection', () => {
    usePool.getState().applySnapshot(snapshot(1));
    usePool.getState().stageEdit('step-edit', { kind: 'reviewer', title: '  ', spec: 'Changed', parallelGroup: '' });
    expect(postCmd).not.toHaveBeenCalled();
    expect(usePool.getState().stages[0].title).toBe('Original');
  });
});
