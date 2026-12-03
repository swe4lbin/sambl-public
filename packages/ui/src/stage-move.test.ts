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

const ids = ['a', 'b', 'c'];
const snapshot: Snapshot = {
  cursor: 1,
  runs: [{ id: 'run-move', title: 'Plan', status: 'running', root: '.', archived: false, pipeline: { stages: ids }, settings: DEFAULT_PLAN_SETTINGS }],
  stages: ids.map((id) => ({ id, kind: 'implementor', title: id, spec: '', status: 'queued', accepted: true, done_items: 0, total_items: 0, progress: 0, gate: false, proposed_by: 'human' })),
  workspaces: [],
  agents: [], panes: [], attention: [], artifacts: [], attempts: [], messages: [],
};

beforeEach(() => {
  vi.clearAllMocks();
  usePool.setState({ core: new PanePoolCore(), paneMeta: {}, runId: null, snapshotCursor: -1, conn: 'boot' });
  usePool.getState().applySnapshot(snapshot);
});

const moves = () => vi.mocked(postCmd).mock.calls
  .map(([, params]) => params)
  .filter((params) => (params as { kind: string }).kind === 'plan-move-stage');

const move = (stage_id: string, anchor: object) => ({ kind: 'plan-move-stage', run_id: 'run-move', stage_id, ...anchor });

describe('dragging a step', () => {
  // Drop slots count the dragged step itself: slot i is above step i.
  it.each([
    ['a', 2, { before: 'c' }],
    ['a', 3, { after: 'c' }],
    ['c', 0, { before: 'a' }],
    ['c', 1, { before: 'b' }],
  ])('moves %s to slot %i next to the step it lands by', (id, slot, anchor) => {
    usePool.getState().stageMove(id, slot);
    expect(moves()).toEqual([move(id, anchor)]);
  });

  it.each([['b', 1], ['b', 2]])('sends nothing when %s drops onto its own slot %i', (id, slot) => {
    usePool.getState().stageMove(id, slot);
    expect(moves()).toEqual([]);
  });
});
