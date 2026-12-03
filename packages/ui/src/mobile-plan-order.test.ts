// The iPhone app's plan list order (apps/mobile/src/plans/order.ts, a mirror: the iOS build ships
// apps/mobile alone) against the desktop's Overview Plans tab (treeModel) on one snapshot fixture.
import { describe, expect, it } from 'vitest';
import { orderPlans, type OrderCard } from '../../../apps/mobile/src/plans/order';
import { treeModel } from './OverviewTree';
import { newsAt } from './overview-tree';
import { DEFAULT_PLAN_SETTINGS, effectivelyArchived, workspaceKey, type RunSummary } from './runs-model';
import type { PlanRepoBranch } from './wire/snapshot';

type StageLike = { id: string; title: string; status: string; accepted: boolean };
type AttemptLike = { id: string; run_id: string; stage_id: string; status: string; started_at?: string; finished_at?: string; heartbeat_at?: string };

const plan = (id: string, root: string, extra: Partial<RunSummary> = {}): RunSummary => ({
  id, title: `Plan ${id}`, root, attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS, ...extra,
});
const branch = (extra: Partial<PlanRepoBranch> = {}): PlanRepoBranch =>
  ({ repo: '.', base_branch: 'main', plan_branch: 'sambl/plan/x', worktree: '', forked_from: 'abc', ...extra }) as PlanRepoBranch;
const landed = { from: 'abc', to: 'def', at: '1' } as unknown as PlanRepoBranch['landed'];
const stages = (...statuses: string[]): StageLike[] =>
  statuses.map((status, i) => ({ id: `s${i}`, title: `Step ${i}`, status: status.replace('?', ''), accepted: !status.endsWith('?') }));

// Two workspaces; activity, subplans, finished plans landed or not, an archived plan with its subplan.
const RUNS: RunSummary[] = [
  plan('quiet', 'C:/work/acme-web'),
  plan('landed', 'C:/work/acme-web', { branches: [branch({ landed })] }),
  plan('to-land', 'C:/work/acme-web', { branches: [branch()] }),
  plan('nothing-to-land', 'C:/work/acme-web'),
  plan('parent', 'C:/work/acme-web'),
  plan('other', 'C:/work/web-shop', { workspaceName: 'Web shop' }),
  plan('child-old', 'C:/work/acme-web', { parent: 'parent' }),
  plan('child-new', 'C:/work/acme-web', { parent: 'parent' }),
  plan('busy', 'C:/work/acme-web'),
  plan('paused-done', 'C:/work/acme-web', { paused: true }),
  plan('proposing', 'C:/work/acme-web'),
  plan('gone', 'C:/work/acme-web', { archived: true }),
  plan('gone-child', 'C:/work/acme-web', { parent: 'gone' }),
  plan('shop-busy', 'C:/work/web-shop'),
  plan('done-group', 'C:/work/web-shop'),
  plan('done-group-child', 'C:/work/web-shop', { parent: 'done-group' }),
];
const STAGES: Record<string, StageLike[]> = {
  quiet: stages('done', 'queued'),
  landed: stages('done', 'done'),
  'to-land': stages('done', 'skipped'),
  'nothing-to-land': stages('done'),
  parent: stages('done', 'queued'),
  'child-old': stages('queued'),
  'child-new': stages('running'),
  busy: stages('done', 'running'),
  'paused-done': stages('done'),
  proposing: stages('done', 'queued?'),
  other: stages('queued'),
  'shop-busy': stages('running'),
  'done-group': [],
  'done-group-child': stages('done'),
};
const ATTEMPTS: AttemptLike[] = [
  { id: 'a1', run_id: 'quiet', stage_id: 's0', status: 'succeeded', started_at: '1000', finished_at: '2000' },
  { id: 'a2', run_id: 'child-new', stage_id: 's0', status: 'running', started_at: '1500', heartbeat_at: '9999' },
  { id: 'a3', run_id: 'busy', stage_id: 's1', status: 'running', started_at: '100' },
  { id: 'a4', run_id: 'shop-busy', stage_id: 's0', status: 'running', started_at: '50' },
  { id: 'a5', run_id: 'landed', stage_id: 's1', status: 'succeeded', started_at: '3000', finished_at: '9000' },
  { id: 'a6', run_id: 'to-land', stage_id: 's1', status: 'succeeded', started_at: '3000', finished_at: '4000' },
];
const MESSAGES = [
  { id: 'm1', run_id: 'other', created_at: '7000' },
  { id: 'm2', run_id: 'parent', created_at: '500' },
  { id: 'm3', run_id: 'proposing', created_at: '3500' },
  { id: 'm4', run_id: 'paused-done', created_at: '2500' },
];
const BRIEFS = [{ id: 'b1', run_id: 'nothing-to-land', created_at: '6000', status: 'open' }];

/** The `/app/plans` cards the daemon (app_api.rs plan_card) gives for the same journal. */
function appCards(): (OrderCard & { title: string })[] {
  return RUNS.filter((run) => !effectivelyArchived(run, RUNS)).map((run) => {
    const own = STAGES[run.id] ?? [];
    const news = newsAt(run.id, MESSAGES as never, ATTEMPTS as never, BRIEFS);
    const branches = run.branches ?? [];
    return {
      run_id: run.id,
      title: run.title,
      kind: 'plan',
      workspace_id: workspaceKey(run.root, run.id),
      parent: run.parent ?? null,
      paused: !!run.paused,
      stages_total: own.length,
      stages_done: own.filter((s) => s.status === 'done' || s.status === 'skipped').length,
      stages_proposed: own.filter((s) => !s.accepted).length,
      attempts_running: ATTEMPTS.filter((a) => a.run_id === run.id && (a.status === 'running' || a.status === 'created')).length,
      news_at: news === undefined ? null : String(news),
      unlanded: branches.length > 0 && (!branches.some((b) => b.landed) || branches.some((b) => !b.landed && !b.unchanged)),
    };
  });
}

function desktopOrder(): string[][] {
  const model = treeModel({
    runs: RUNS, runId: null, stages: [], runStages: STAGES as never, attention: [], messages: MESSAGES as never,
    attempts: ATTEMPTS as never, briefs: BRIEFS as never, seen: { baseline: 0, marks: {} },
  });
  return model.workspaces
    .map((ws) => [...ws.plans, ...ws.done].flatMap((node) => [node.run.id, ...node.children.map((child) => child.id)]))
    .filter((ids) => ids.length);
}

describe('the iPhone plan list order', () => {
  it('equals the desktop Overview order (plan tree, done plans last) for the same snapshot', () => {
    const phone = orderPlans(appCards()).map((ws) => ws.rows.map((row) => row.card.run_id));
    expect(phone).toEqual(desktopOrder());
    // What the fixture pins: running first, then the latest news, subplans under their plan
    // (ranked the same way), finished plans with nothing to land last.
    expect(phone).toEqual([
      ['parent', 'child-new', 'child-old', 'busy', 'to-land', 'proposing', 'paused-done', 'quiet', 'landed', 'nothing-to-land'],
      ['shop-busy', 'other', 'done-group', 'done-group-child'],
    ]);
  });

  it('nests subplans as the desktop does', () => {
    const rows = orderPlans(appCards())[0]!.rows;
    expect(rows.filter((row) => row.nested).map((row) => row.card.run_id)).toEqual(['child-new', 'child-old']);
  });
});
