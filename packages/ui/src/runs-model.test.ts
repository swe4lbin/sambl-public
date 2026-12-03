import { describe, expect, test } from 'vitest';
import { DEFAULT_PLAN_SETTINGS, activePlanOrder, cyclePlanId, effectivelyArchived, groupRunsByWorkspace, planTree, plansInWorkspace, siblingsOf, type RunSummary } from './runs-model';

const mk = (id: string): RunSummary => ({
  id, title: id, attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS,
});

describe('runs-model', () => {

  test('plans stay scoped to the selected workspace root', () => {
    const runs = [
      { ...mk('a'), root: 'C:\\repo\\one' },
      { ...mk('b'), root: 'c:/REPO/one' },
      { ...mk('c'), root: 'C:\\repo\\two' },
      mk('legacy'),
    ];
    expect(plansInWorkspace(runs, 'a').map((run) => run.id)).toEqual(['a', 'b']);
    expect(plansInWorkspace(runs, 'legacy').map((run) => run.id)).toEqual(['legacy']);
    expect(groupRunsByWorkspace(runs).map((group) => group.map((run) => run.id))).toEqual([
      ['a', 'b'], ['c'], ['legacy'],
    ]);
  });

  test('archived plans remain in workspace history but active filtering excludes them', () => {
    const runs = [
      { ...mk('active'), root: 'C:\\repo\\one', archived: false },
      { ...mk('old'), root: 'C:\\repo\\one', archived: true },
      { ...mk('foreign'), root: 'C:\\repo\\two', archived: false },
    ];
    const siblings = plansInWorkspace(runs, 'active');
    expect(siblings.filter((run) => !run.archived).map((run) => run.id)).toEqual(['active']);
    expect(siblings.filter((run) => run.archived).map((run) => run.id)).toEqual(['old']);
  });

  test('plan cycling follows sidebar order and skips archived plans and workspaces', () => {
    const runs = [
      { ...mk('a'), root: 'C:/one' },
      { ...mk('x'), root: 'C:/two' },
      { ...mk('b'), root: 'C:/one' },
      { ...mk('old'), root: 'C:/one', archived: true },
      { ...mk('gone'), root: 'C:/three', workspaceArchived: true },
    ];
    expect(activePlanOrder(runs).map((run) => run.id)).toEqual(['a', 'b', 'x']);
    expect(cyclePlanId(runs, 'a', 1)).toBe('b');
    expect(cyclePlanId(runs, 'x', 1)).toBe('a');
    expect(cyclePlanId(runs, 'a', -1)).toBe('x');
    expect(cyclePlanId(runs, 'old', 1)).toBe('a');
    expect(cyclePlanId(runs, null, -1)).toBe('x');
    expect(cyclePlanId([runs[0]], 'a', 1)).toBeNull();
    expect(cyclePlanId([], null, 1)).toBeNull();
  });
});

describe('subplans in the runs model', () => {
  const run = (id: string, root: string, extra: Partial<RunSummary> = {}): RunSummary => ({ id, title: id, root, attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS, ...extra });
  const runs = [
    run('p', 'C:/one'),
    run('flat', 'C:/one'),
    run('a', 'C:/one', { parent: 'p' }),
    run('b', 'C:/one', { parent: 'p', waits: [{ run_id: 'a' }] }),
    run('c', 'C:/one', { parent: 'p' }),
    run('x', 'C:/two'),
  ];

  test('planTree nests subplans under their parent, in snapshot order', () => {
    expect(planTree(runs).map(({ run, children }) => [run.id, children.map((child) => child.id)])).toEqual([
      ['p', ['a', 'b', 'c']], ['flat', []], ['x', []],
    ]);
    // A subplan whose parent is not listed stands at the top level.
    expect(planTree(runs.filter((r) => r.id !== 'p')).map(({ run }) => run.id)).toEqual(['flat', 'a', 'b', 'c', 'x']);
  });

  test('flat workspaces are unchanged: every plan is a top-level node without children', () => {
    const flat = [run('1', 'C:/f'), run('2', 'C:/f'), run('3', 'C:/f')];
    expect(planTree(flat)).toEqual(flat.map((r) => ({ run: r, children: [] })));
    expect(activePlanOrder(flat).map((r) => r.id)).toEqual(['1', '2', '3']);
  });

  test('siblings share workspace and parent', () => {
    expect(siblingsOf(runs, 'b').map((r) => r.id)).toEqual(['a', 'c']);
    expect(siblingsOf(runs, 'p').map((r) => r.id)).toEqual(['flat']);
    expect(siblingsOf(runs, 'x')).toEqual([]);
  });

  test('an archived parent hides its subplans; cycling follows the tree', () => {
    const order = [run('a', 'C:/one', { parent: 'p' }), run('p', 'C:/one'), run('b', 'C:/one', { parent: 'p' }), run('flat', 'C:/one')];
    expect(activePlanOrder(order).map((r) => r.id)).toEqual(['p', 'a', 'b', 'flat']);
    expect(cyclePlanId(order, 'b', 1)).toBe('flat');
    const archived = order.map((r) => r.id === 'p' ? { ...r, archived: true } : r);
    expect(effectivelyArchived(archived[0], archived)).toBe(true);
    expect(activePlanOrder(archived).map((r) => r.id)).toEqual(['flat']);
  });
});
