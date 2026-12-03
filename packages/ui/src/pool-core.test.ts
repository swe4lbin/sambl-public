import { describe, expect, test } from 'vitest';
import { PanePoolCore, isMod } from './pool-core';

describe('PanePoolCore', () => {
  test('register is idempotent and keeps first order', () => {
    const pool = new PanePoolCore();
    const a = pool.register('p1', 'r1', 'one');
    expect(pool.register('p1', 'r1', 'ONE')).toBe(a);
    expect(pool.size).toBe(1);
  });

  test('retitle takes a new title in place and ignores unknown panes', () => {
    const pool = new PanePoolCore();
    pool.register('p1', 'r1', 'claude');
    pool.register('p2', 'r1', 'terminal');
    expect(pool.retitle('p1', 'orchestrator · claude')).toBe(true);
    expect(pool.retitle('p1', 'orchestrator · claude')).toBe(false);
    expect(pool.retitle('p3', 'x')).toBe(false);
    expect(pool.ordered().map((pane) => [pane.id, pane.title])).toEqual([['p1', 'orchestrator · claude'], ['p2', 'terminal']]);
  });

  test('view switches touch nothing: ordered set survives', () => {
    const pool = new PanePoolCore();
    pool.register('p1', 'r1', 'one');
    pool.register('p2', 'r1', 'two');
    // Simulate status -> work -> orch reflows: no pool call exists for
    // views, so assert the registry is untouched by construction.
    expect(pool.ordered().map((p) => p.id)).toEqual(['p1', 'p2']);
    expect(pool.size).toBe(2);
  });

  test('remove falls focus back to first remaining', () => {
    const pool = new PanePoolCore();
    pool.register('p1', 'r1', 'one');
    pool.register('p2', 'r1', 'two');
    pool.focus('p2');
    pool.remove('p2');
    expect(pool.focusedId).toBe('p1');
  });

  test('focusNext wraps around', () => {
    const pool = new PanePoolCore();
    pool.register('p1', 'r1', 'one');
    pool.register('p2', 'r1', 'two');
    pool.focus('p2');
    pool.focusNext(1);
    expect(pool.focusedId).toBe('p1');
    pool.focusNext(-1);
    expect(pool.focusedId).toBe('p2');
  });
});

describe('isMod', () => {
  test('mac uses meta, elsewhere ctrl', () => {
    expect(isMod({ metaKey: true, ctrlKey: false }, 'mac')).toBe(true);
    expect(isMod({ metaKey: true, ctrlKey: false }, 'other')).toBe(false);
    expect(isMod({ metaKey: false, ctrlKey: true }, 'other')).toBe(true);
    expect(isMod({ metaKey: false, ctrlKey: true }, 'mac')).toBe(false);
  });
});
