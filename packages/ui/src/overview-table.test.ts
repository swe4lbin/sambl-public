import { describe, expect, it } from 'vitest';
import type { Stage } from './pipeline-model';
import { byRecent, currentStepCells, moveRow, moveStep, nowCell, rowPasses, segmentSlots, shortAge, stepPanes, stepSegments, type StepSegment } from './overview-table';

const stage = (id: string, status: Stage['status'], extra: Partial<Stage> = {}): Stage => ({
  id, kind: 'implementor', title: `Step ${id}`, spec: '', status, done: 0, total: 0, owner: 'omp', accepted: true, ...extra,
});
const NOW = 1_000_000_000;
const segment = (id: string, status: StepSegment['status'], extra: Partial<StepSegment> = {}): StepSegment => ({ id, n: 1, title: `Step ${id}`, status, fill: 0, paneId: null, group: null, ...extra });
const quiet = { needOf: () => undefined, agentOf: () => undefined, orchestratorPaneId: 'orch', doing: 'No step running', land: 'none' as const, now: NOW };

describe('stepSegments', () => {
  it('maps each step to a segment: proposed, done, running, a need, failed, queued, with its fill and pane', () => {
    const stages = [
      stage('s1', 'done', { done: 3, total: 3 }),
      stage('s2', 'running', { done: 1, total: 8 }),
      stage('s3', 'running', { done: 0, total: 4 }),
      stage('s4', 'failed'),
      stage('s5', 'blocked'),
      stage('s6', 'queued', { parallelGroup: 'g' }),
      stage('s7', 'queued', { accepted: false, parallelGroup: 'g' }),
      stage('s8', 'skipped'),
    ];
    const segments = stepSegments({ stages, needStageIds: new Set(['s3']), paneOf: (id) => (id === 's2' ? 'pane-2' : null) });
    expect(segments.map((s) => `${s.n}:${s.status}:${s.fill.toFixed(2)}:${s.paneId ?? '-'}`)).toEqual([
      '1:done:1.00:-', '2:running:0.18:pane-2', '3:needs:0.18:-', '4:failed:0.18:-', '5:needs:0.18:-', '6:queued:0.00:-', '7:proposed:0.00:-', '8:skipped:1.00:-',
    ]);
    // A parallel group shares one slot.
    expect(segmentSlots(segments).map((slot) => slot.map((s) => s.id))).toEqual([['s1'], ['s2'], ['s3'], ['s4'], ['s5'], ['s6', 's7'], ['s8']]);
    // A running step past 18 % shows its own progress.
    expect(stepSegments({ stages: [stage('x', 'running', { done: 3, total: 4 })], needStageIds: new Set(), paneOf: () => null })[0].fill).toBe(0.75);
  });
});

describe('stepPanes', () => {
  it("gives each step the pane of its newest attempt, the agent's or the attempt's own, while it exists", () => {
    const panes = stepPanes({
      runId: 'r',
      attempts: [
        { id: 'at1', run_id: 'r', stage_id: 's1', agent_id: 'ag1', started_at: '1000' },
        { id: 'at2', run_id: 'r', stage_id: 's1', started_at: '2000' },
        { id: 'at3', run_id: 'r', stage_id: 's2', agent_id: 'gone', started_at: '3000' },
        { id: 'at4', run_id: 'other', stage_id: 's3', agent_id: 'ag4', started_at: '4000' },
      ],
      agents: [{ id: 'ag1', pane_id: 'p1' }, { id: 'ag4', pane_id: 'p4' }],
      paneIds: new Set(['p1', 'pane-at2', 'p4']),
    });
    expect([...panes]).toEqual([['s1', 'pane-at2']]);
  });
});

describe('nowCell', () => {
  it('names the step that waits on the user first: its number, title, why and how long, and the others running', () => {
    const segments = [segment('s1', 'running', { n: 1, paneId: 'p1' }), segment('s2', 'needs', { n: 2, paneId: 'p2' }), segment('s3', 'running', { n: 3 })];
    const cell = nowCell({ ...quiet, status: 'running', segments, needOf: (id) => (id === 's2' ? { kind: 'question', at: NOW - 9 * 60_000 } : undefined) });
    expect(cell).toMatchObject({ kind: 'need', stepId: 's2', n: 2, label: 'Step s2', meta: 'asks 9m', others: 2, paneId: 'p2' });
    // A brief answers it: the meta says so. A failed step reads failed.
    expect(nowCell({ ...quiet, status: 'running', segments, needOf: () => ({ kind: 'question', briefId: 'b', at: NOW - 60_000 }) }).meta).toBe('brief 1m');
    expect(nowCell({ ...quiet, status: 'failed', segments: [segment('f', 'failed', { n: 4 })] })).toMatchObject({ kind: 'need', n: 4, meta: 'failed', paneId: 'orch' });
  });

  it('else the running step with its agent state and elapsed time; proposed steps read the approval line', () => {
    const segments = [segment('s1', 'done', { n: 1 }), segment('s2', 'running', { n: 2, paneId: 'p2' }), segment('s3', 'running', { n: 3 })];
    const run = (state: 'running' | 'idle' | 'stalled' | 'starting' | 'asleep' | 'stopped', startedAt?: number) =>
      nowCell({ ...quiet, status: 'running', segments, agentOf: (id) => (id === 's2' ? { state, startedAt } : undefined) });
    expect(run('running', NOW - 17 * 60_000)).toMatchObject({ kind: 'run', stepId: 's2', n: 2, label: 'Step s2', meta: '17m', others: 1, paneId: 'p2' });
    expect(run('idle', NOW - 3 * 60_000).meta).toBe('idle 3m');
    expect(run('stalled', NOW - 14 * 60_000).meta).toBe('stalled 14m');
    expect(run('starting').meta).toBe('starting');
    expect(run('asleep').meta).toBe('asleep');
    expect(run('stopped', NOW - 30_000).meta).toBe('now');
    expect(nowCell({ ...quiet, status: 'needs-approval', segments: [segment('p', 'proposed')], doing: '3 steps to approve' })).toMatchObject({ kind: 'need', label: '3 steps to approve', paneId: 'orch' });
  });

  it('else says why nothing runs, with the glyph for it, and counts the queue of a paused plan', () => {
    const queued = [segment('a', 'done'), segment('b', 'queued'), segment('c', 'queued')];
    expect(nowCell({ ...quiet, status: 'waiting', segments: queued, doing: 'Waiting for Admin API' })).toMatchObject({ kind: 'quiet', glyph: 'wait', label: 'Waiting for Admin API', paneId: 'orch' });
    expect(nowCell({ ...quiet, status: 'paused', segments: [...queued, segment('r', 'running')], doing: 'Paused, finishing Step r' })).toMatchObject({ kind: 'quiet', glyph: 'paused', meta: '2 queued' });
    expect(nowCell({ ...quiet, status: 'done', segments: [segment('a', 'done')], doing: 'Ready to land', land: 'ready' }).glyph).toBe('land');
    expect(nowCell({ ...quiet, status: 'done', segments: [segment('a', 'done')], doing: 'Landed', land: 'landed' }).glyph).toBe('done');
    expect(nowCell({ ...quiet, status: 'ready', segments: [], doing: 'No approved steps yet' })).toMatchObject({ kind: 'quiet', glyph: 'queued' });
  });
});

describe('filters, sort and ages', () => {
  it('needs, running (a running step, or a live session) and waiting (waiting, paused, a sleeping session)', () => {
    expect(rowPasses('all', { needs: 0, status: 'ready' })).toBe(true);
    expect(rowPasses('needs', { needs: 2, status: 'ready' })).toBe(true);
    expect(rowPasses('needs', { needs: 0, status: 'failed' })).toBe(false);
    expect(rowPasses('running', { needs: 0, status: 'failed', running: true })).toBe(true);
    expect(rowPasses('running', { needs: 0, status: 'live' })).toBe(true);
    expect(rowPasses('running', { needs: 0, status: 'paused', running: false })).toBe(false);
    expect(rowPasses('waiting', { needs: 0, status: 'waiting' })).toBe(true);
    expect(rowPasses('waiting', { needs: 0, status: 'paused' })).toBe(true);
    expect(rowPasses('waiting', { needs: 0, status: 'sleeping' })).toBe(true);
    expect(rowPasses('done', { needs: 0, status: 'done' })).toBe(true);
    expect(rowPasses('done', { needs: 0, status: 'idle' })).toBe(false);
    expect(rowPasses('waiting', { needs: 0, status: 'running' })).toBe(false);
  });

  it('Recent puts the newest first and keeps undated rows in their order at the end', () => {
    const rows = [{ id: 'a', at: 5 }, { id: 'b' }, { id: 'c', at: 9 }, { id: 'd' }];
    expect(byRecent(rows, (row) => row.at).map((row) => row.id)).toEqual(['c', 'a', 'b', 'd']);
  });

  it('reads compact ages', () => {
    expect(shortAge(NOW - 5_000, NOW)).toBe('now');
    expect(shortAge(NOW - 3 * 60_000, NOW)).toBe('3m');
    expect(shortAge(NOW - 2 * 3_600_000, NOW)).toBe('2h');
    expect(shortAge(NOW - 50 * 3_600_000, NOW)).toBe('2d');
  });
});

describe('keyboard moves', () => {
  it('J/K step through the rows, the ends hold, and from none J takes the first and K the last', () => {
    const ids = ['a', 'b', 'c'];
    expect(moveRow(ids, null, 1)).toBe('a');
    expect(moveRow(ids, null, -1)).toBe('c');
    expect(moveRow(ids, 'a', 1)).toBe('b');
    expect(moveRow(ids, 'c', 1)).toBe('c');
    expect(moveRow(ids, 'a', -1)).toBe('a');
    // A row that left the list: start over.
    expect(moveRow(ids, 'gone', 1)).toBe('a');
    expect(moveRow([], 'a', 1)).toBeNull();
  });

  it('H/L walk the steps of the row the same way', () => {
    const ids = ['s1', 's2', 's3'];
    expect(moveStep(ids, null, true)).toBe('s1');
    expect(moveStep(ids, null, false)).toBe('s3');
    expect(moveStep(ids, 's1', true)).toBe('s2');
    expect(moveStep(ids, 's3', true)).toBe('s3');
    expect(moveStep(ids, 's2', false)).toBe('s1');
    expect(moveStep([], null, true)).toBeNull();
  });
});

describe('currentStepCells', () => {
  it('lists every step that waits on the user or runs, needing ones first, each with its own meta', () => {
    const segments = [segment('a', 'done', { n: 1 }), segment('b', 'running', { n: 2, paneId: 'pane-b' }), segment('c', 'needs', { n: 3 }), segment('d', 'running', { n: 4 })];
    const cells = currentStepCells({
      ...quiet, status: 'running', segments,
      needOf: (id) => (id === 'c' ? { kind: 'question', at: NOW - 5 * 60_000 } : undefined),
      agentOf: (id) => (id === 'b' ? { state: 'running', startedAt: NOW - 17 * 60_000 } : id === 'd' ? { state: 'stalled', startedAt: NOW - 14 * 60_000 } : undefined),
    });
    expect(cells.map((cell) => `${cell.kind}:${cell.n}:${cell.meta}:${cell.others}:${cell.paneId}`)).toEqual([
      'need:3:asks 5m:0:orch', 'run:2:17m:0:pane-b', 'run:4:stalled 14m:0:orch',
    ]);
  });

  it('falls back to the plan Now cell when nothing runs, and a paused plan lists no running steps', () => {
    expect(currentStepCells({ ...quiet, status: 'waiting', segments: [segment('q', 'queued')], doing: 'Waiting for Admin API' }))
      .toEqual([expect.objectContaining({ kind: 'quiet', glyph: 'wait', label: 'Waiting for Admin API' })]);
    expect(currentStepCells({ ...quiet, status: 'paused', segments: [segment('r', 'running')], doing: 'Paused' }))
      .toEqual([expect.objectContaining({ kind: 'quiet', glyph: 'paused' })]);
  });
});
