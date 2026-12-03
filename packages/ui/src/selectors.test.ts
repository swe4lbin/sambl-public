import { describe, expect, test, vi } from 'vitest';
import { attemptsOfPane, countByRun, deepEqual, itemsOfRun, memoLast, share, shareRecord, weakMemo } from './selectors';

describe('selectors', () => {
  test('run indexes are built once per array and keep order', () => {
    const messages = [
      { id: 'm1', run_id: 'a' },
      { id: 'm2', run_id: 'b' },
      { id: 'm3', run_id: 'a' },
    ];
    const first = itemsOfRun(messages, 'a');
    expect(first.map((m) => m.id)).toEqual(['m1', 'm3']);
    expect(itemsOfRun(messages, 'a')).toBe(first);
    expect(itemsOfRun(messages, 'none')).toEqual([]);
    expect(countByRun(messages)('b')).toBe(1);
    // A new array is a new snapshot: indexed afresh.
    expect(itemsOfRun([...messages, { id: 'm4', run_id: 'a' }], 'a')).toHaveLength(3);
  });

  test('attempts of a pane: by worker pane name or by its agent, in order, once', () => {
    const attempts = [
      { id: 'att-1', agent_id: 'agent-x' },
      { id: 'att-2', agent_id: 'agent-y' },
      { id: 'att-3', agent_id: 'agent-x' },
    ];
    expect(attemptsOfPane(attempts, 'pane-att-1', 'agent-x').map((a) => a.id)).toEqual(['att-1', 'att-3']);
    expect(attemptsOfPane(attempts, 'pane-att-2').map((a) => a.id)).toEqual(['att-2']);
    expect(attemptsOfPane(attempts, 'pane-other')).toEqual([]);
  });

  test('weakMemo and memoLast compute once per identity', () => {
    const count = vi.fn((items: number[]) => items.length);
    const memo = weakMemo(count);
    const items = [1, 2];
    expect(memo(items)).toBe(2);
    expect(memo(items)).toBe(2);
    expect(count).toHaveBeenCalledTimes(1);
    const sum = vi.fn((a: number[], b: number[]) => a.length + b.length);
    const last = memoLast(sum);
    last(items, items);
    last(items, items);
    expect(sum).toHaveBeenCalledTimes(1);
    last(items, [3]);
    expect(sum).toHaveBeenCalledTimes(2);
  });

  test('share keeps unchanged arrays and elements, so a change to one attempt touches only it', () => {
    const prev = [
      { id: 'att-1', status: 'running', worktree: { path: 'a' } },
      { id: 'att-2', status: 'running' },
    ];
    // A new snapshot parses fresh objects with the same content.
    const same = share(prev, JSON.parse(JSON.stringify(prev)) as typeof prev);
    expect(same).toBe(prev);
    const next = JSON.parse(JSON.stringify(prev)) as typeof prev;
    next[1]!.status = 'succeeded';
    const changed = share(prev, next);
    expect(changed).not.toBe(prev);
    expect(changed[0]).toBe(prev[0]);
    expect(changed[1]).toEqual({ id: 'att-2', status: 'succeeded' });
    // Matched by id when the order shifts (the oldest message dropped by the cap).
    const shifted = share(prev, [JSON.parse(JSON.stringify(prev[1])) as (typeof prev)[number]]);
    expect(shifted[0]).toBe(prev[1]);
    expect(share([], [])).toEqual([]);
  });

  test('shareRecord keeps the record when no entry changed', () => {
    const prev = { a: [{ id: 's1' }], b: [{ id: 's2' }] };
    expect(shareRecord(prev, { a: [{ id: 's1' }], b: [{ id: 's2' }] })).toBe(prev);
    const next = shareRecord(prev, { a: [{ id: 's1' }], b: [{ id: 's3' }] });
    expect(next).not.toBe(prev);
    expect(next.a).toBe(prev.a);
    expect(shareRecord(prev, { a: [{ id: 's1' }] })).not.toBe(prev);
  });

  test('deepEqual compares JSON shapes', () => {
    expect(deepEqual({ a: [1, { b: null }] }, { a: [1, { b: null }] })).toBe(true);
    expect(deepEqual({ a: 1 }, { a: 1, b: undefined })).toBe(false);
    expect(deepEqual([1], { 0: 1 })).toBe(false);
  });
});
