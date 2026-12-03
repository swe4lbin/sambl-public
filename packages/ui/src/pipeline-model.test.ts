import { describe, expect, test } from 'vitest';
import { moveStage, removeStage, acceptStage, stageLocked, type Stage } from './pipeline-model';

const mk = (id: string, status: Stage['status'], accepted = true): Stage => ({
  id, kind: 'implementor', title: id, spec: '', status, done: 0, total: 4, owner: 'omp', accepted,
});

describe('pipeline-model', () => {
  test('locked stages refuse move and remove', () => {
    const stages = [mk('a', 'done'), mk('b', 'running'), mk('c', 'queued')];
    expect(moveStage(stages, 'a', 2)).toBe(stages);
    expect(moveStage(stages, 'b', 0)).toBe(stages);
    expect(removeStage(stages, 'a')).toBe(stages);
    expect(removeStage(stages, 'b')).toBe(stages);
  });

  test('queued stage moves with slot adjustment', () => {
    const stages = [mk('a', 'done'), mk('b', 'queued'), mk('c', 'queued')];
    expect(moveStage(stages, 'c', 1).map((s) => s.id)).toEqual(['a', 'c', 'b']);
  });

  test('accept flips proposed into the order', () => {
    const stages = [mk('a', 'queued'), mk('b', 'queued', false)];
    const next = acceptStage(stages, 'b');
    expect(next.find((s) => s.id === 'b')!.accepted).toBe(true);
  });

  test('stageLocked matches daemon guards', () => {
    expect(stageLocked(mk('a', 'done'))).toBe(true);
    expect(stageLocked(mk('b', 'running'))).toBe(true);
    expect(stageLocked(mk('c', 'queued'))).toBe(false);
    expect(stageLocked(mk('d', 'blocked'))).toBe(false);
  });
});
