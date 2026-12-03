import { describe, expect, it } from 'vitest';
import { DEFAULT_PLAN_SETTINGS, activePlanOrder, byActivity, cyclePlanId, planTree, type PlanActivity, type RunSummary } from './runs-model';
import type { NeedItem } from './plan-status';
import {
  SEEN_MAX, isUnread, keepOrder, landPhase, markSeen, needHeadline, needsStrip, newsAt, oneLine, overviewWorkspaces, planActivity, planDoing, staleCandidates, STALE_AFTER_MS, type StaleFacts, unseenWaiting, waitingKey, workspaceOpen,
} from './overview-tree';

const plan = (id: string, root: string, extra: Partial<RunSummary> = {}): RunSummary => ({
  id, title: `Plan ${id}`, root, attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS, ...extra,
});

const RUNS: RunSummary[] = [
  plan('a', 'C:/one'),
  plan('x', 'C:/two', { workspaceName: 'Second' }),
  plan('a1', 'C:/one', { parent: 'a' }),
  plan('b', 'C:/one'),
  plan('old', 'C:/one', { archived: true }),
  plan('old-sub', 'C:/one', { parent: 'old' }),
  plan('gone', 'C:/three', { workspaceArchived: true }),
  plan('y', 'C:/two'),
];

describe('overviewWorkspaces', () => {
  it('lists workspaces and plans exactly in the sidebar order, subplans under their parent', () => {
    const workspaces = overviewWorkspaces(RUNS, () => false);
    expect(workspaces.map((ws) => [ws.key, ws.label])).toEqual([['root:c:/one', 'one'], ['root:c:/two', 'Second']]);
    const flat = workspaces.flatMap((ws) => ws.plans.flatMap((node) => [node.run.id, ...node.children.map((child) => child.id)]));
    expect(flat).toEqual(activePlanOrder(RUNS).map((run) => run.id));
    expect(flat).toEqual(['a', 'a1', 'b', 'x', 'y']);
    // Archived plans (and subplans of archived parents) wait behind the fold.
    expect(workspaces[0].archived.map((node) => [node.run.id, node.children.map((child) => child.id)])).toEqual([['old', ['old-sub']]]);
  });

  it('lists the most recently active plans first when given their activity, the sidebar and plan cycling alike', () => {
    const activity: Record<string, PlanActivity> = {
      a: { running: false, at: 100 },
      a1: { running: false, at: 900 },
      b: { running: false, at: 500 },
      x: { running: false, at: undefined },
      y: { running: true, at: 50 },
    };
    const of = (id: string) => activity[id] ?? { running: false, at: undefined };
    const workspaces = overviewWorkspaces(RUNS, () => false, of);
    // `a` rises with its subplan's activity (900 > 500); `y` runs now, so it leads `x`.
    expect(workspaces.map((ws) => ws.plans.map((node) => node.run.id))).toEqual([['a', 'b'], ['y', 'x']]);
    expect(activePlanOrder(RUNS, of).map((run) => run.id)).toEqual(['a', 'a1', 'b', 'y', 'x']);
    expect(cyclePlanId(RUNS, 'b', 1, of)).toBe('y');
    // Without activity, snapshot order as before; ties keep it too.
    expect(byActivity(planTree(RUNS.filter((run) => run.root === 'C:/two')), () => ({ running: false, at: 1 })).map((node) => node.run.id))
      .toEqual(['x', 'y']);
  });

  it('counts a running worker, then the newest news of a plan', () => {
    const messages = [{ run_id: 'a', created_at: '2000' }];
    const attempts = [
      { id: 't1', run_id: 'a', stage_id: 's', status: 'done', started_at: '1000', finished_at: '3000' },
      { id: 't2', run_id: 'b', stage_id: 's', status: 'running', started_at: '10' },
    ];
    expect(planActivity('a', messages as never, attempts, [])).toEqual({ running: false, at: 3000 });
    expect(planActivity('b', messages as never, attempts, [])).toEqual({ running: true, at: 10 });
    expect(planActivity('c', messages as never, attempts, [])).toEqual({ running: false, at: undefined });
  });

  it('folds the plans the caller calls done, keeping their order', () => {
    const workspaces = overviewWorkspaces(RUNS, (node) => node.run.id === 'a' || node.run.id === 'y');
    expect(workspaces[0].plans.map((node) => node.run.id)).toEqual(['b']);
    expect(workspaces[0].done.map((node) => [node.run.id, node.children.length])).toEqual([['a', 1]]);
    expect(workspaces[1].plans.map((node) => node.run.id)).toEqual(['x']);
    expect(workspaces[1].done.map((node) => node.run.id)).toEqual(['y']);
  });

  it('opens a workspace as the sidebar does: the user choice, else while it holds the selected plan', () => {
    expect(workspaceOpen({}, 'root:c:/one')).toBe(true);
    expect(workspaceOpen({ 'root:c:/one': false }, 'root:c:/one')).toBe(false);
    expect(workspaceOpen({ 'root:c:/two': true }, 'root:c:/two')).toBe(true);
  });
});

describe('staleCandidates', () => {
  const DAY = 24 * 60 * 60 * 1000;
  const now = 100 * DAY;
  const quiet = now - STALE_AFTER_MS - 3 * DAY;
  const facts: Record<string, StaleFacts> = {
    done: { status: 'done', land: 'landed', needs: 0, lastAt: now },
    toLand: { status: 'done', land: 'ready', needs: 0, lastAt: quiet },
    idle: { status: 'paused', land: 'none', needs: 0, lastAt: quiet },
    recent: { status: 'paused', land: 'none', needs: 0, lastAt: now - DAY },
    asks: { status: 'waiting', land: 'none', needs: 1, lastAt: quiet },
    busy: { status: 'running', land: 'none', needs: 0, lastAt: quiet },
    parent: { status: 'done', land: 'none', needs: 0, lastAt: now },
    child: { status: 'running', land: 'none', needs: 0, lastAt: now },
  };
  const node = (id: string, children: string[] = []) => ({ run: plan(id, 'C:/one'), children: children.map((child) => plan(child, 'C:/one', { parent: id })) });

  it('offers done plans and plans quiet for two weeks, never ones that run, ask or wait to land', () => {
    const nodes = ['done', 'toLand', 'idle', 'recent', 'asks', 'busy'].map((id) => node(id));
    expect(staleCandidates(nodes, (id) => facts[id], now)).toEqual([
      { id: 'done', title: 'Plan done', reason: 'done and landed' },
      { id: 'idle', title: 'Plan idle', reason: 'paused, no activity for 17 days' },
    ]);
  });

  it('keeps a plan whose subplan is still busy, and ignores archived subplans', () => {
    expect(staleCandidates([node('parent', ['child'])], (id) => facts[id], now)).toEqual([]);
    const archivedChild = { run: plan('parent', 'C:/one'), children: [plan('child', 'C:/one', { parent: 'parent', archived: true })] };
    expect(staleCandidates([archivedChild], (id) => facts[id], now).map((candidate) => candidate.id)).toEqual(['parent']);
  });
});

describe('landPhase', () => {
  const done = { status: 'done' as const, total: 3 };
  it('is ready when all steps are done and a changed repo did not land', () => {
    expect(landPhase(done, [{ landed: null }])).toBe('ready');
    expect(landPhase(done, [{ landed: { at: '1', from: 'a', to: 'b' } }, { landed: null }])).toBe('ready');
  });
  it('is landed once every changed repo landed; unchanged repos do not count', () => {
    expect(landPhase(done, [{ landed: { at: '1', from: 'a', to: 'b' } }, { unchanged: true }])).toBe('landed');
  });
  it('is none while steps remain, without steps, or without a plan branch', () => {
    expect(landPhase({ status: 'running', total: 3 }, [{ landed: null }])).toBe('none');
    expect(landPhase({ status: 'done', total: 0 }, [{ landed: null }])).toBe('none');
    expect(landPhase(done, [])).toBe('none');
    expect(landPhase(done, undefined)).toBe('none');
    expect(landPhase(done, [{ unchanged: true }])).toBe('none');
  });
});

describe('planDoing', () => {
  const base = { total: 4, needsApproval: 0, land: 'none' as const };
  it('names the running step, or why nothing runs', () => {
    expect(planDoing({ ...base, status: 'running', step: { title: 'Git out of lock', others: 0 } })).toBe('Running: Git out of lock');
    expect(planDoing({ ...base, status: 'running', step: { title: 'Lint', others: 2 } })).toBe('Running: Lint +2 more');
    expect(planDoing({ ...base, status: 'waiting', waiting: 'Waiting for Stability fixes' })).toBe('Waiting for Stability fixes');
    expect(planDoing({ ...base, status: 'paused' })).toBe('Paused');
    expect(planDoing({ ...base, status: 'needs-approval', needsApproval: 2 })).toBe('2 steps to approve');
    expect(planDoing({ ...base, status: 'failed', stuck: 'Wire the CLI' })).toBe('Failed: Wire the CLI');
    expect(planDoing({ ...base, status: 'ready' })).toBe('No step running');
    expect(planDoing({ ...base, total: 0, status: 'ready' })).toBe('No approved steps yet');
  });
  it('says a finished plan is ready to land, landed, or just done', () => {
    expect(planDoing({ ...base, status: 'done', land: 'ready' })).toBe('Ready to land');
    expect(planDoing({ ...base, status: 'done', land: 'landed' })).toBe('Landed');
    expect(planDoing({ ...base, status: 'done' })).toBe('All steps done');
  });
});

describe('unread', () => {
  const seen = { baseline: 1_000, marks: { a: { at: 5_000, waiting: [waitingKey({ id: 'w1', label: 'TL;DR: done' })] } } };

  it('is news newer than the last opening, or the baseline for a plan never opened', () => {
    expect(isUnread(seen, 'a', 6_000, [])).toBe(true);
    expect(isUnread(seen, 'a', 4_000, [])).toBe(false);
    expect(isUnread(seen, 'b', 2_000, [])).toBe(true);
    expect(isUnread(seen, 'b', 500, [])).toBe(false);
    expect(isUnread(seen, 'b', undefined, ['w9#x'])).toBe(false);
  });

  it('counts a waiting item the user has not seen, and a new turn of the same item', () => {
    expect(isUnread(seen, 'a', 4_000, [waitingKey({ id: 'w1', label: 'TL;DR: done' })])).toBe(false);
    expect(isUnread(seen, 'a', 4_000, [waitingKey({ id: 'w1', label: 'TL;DR: next question' })])).toBe(true);
    expect(isUnread(seen, 'a', 4_000, [waitingKey({ id: 'w2', label: 'x' })])).toBe(true);
    expect(unseenWaiting(undefined, ['k'])).toEqual(['k']);
  });

  it('marks a plan seen with its waiting items, dropping the oldest marks past the cap', () => {
    const next = markSeen(seen, 'b', 9_000, ['k1']);
    expect(next.marks.b).toEqual({ at: 9_000, waiting: ['k1'] });
    expect(next.baseline).toBe(1_000);
    let many = { baseline: 0, marks: {} };
    for (let i = 0; i <= SEEN_MAX; i += 1) many = markSeen(many, `p${i}`, i, []);
    expect(Object.keys(many.marks)).toHaveLength(SEEN_MAX);
    expect(many.marks).not.toHaveProperty('p0');
  });

  it('reads news from messages, attempt starts and finishes and briefs, not heartbeats', () => {
    const at = (n: number) => String(n);
    const messages = [{ id: 'm', run_id: 'a', from: 'w', to: 'o', message_type: 'message', subject: '', body: '', created_at: at(100) }];
    const attempts = [{ id: 't', number: 1, run_id: 'a', stage_id: 's', status: 'running', started_at: at(200), heartbeat_at: at(9_999) }];
    expect(newsAt('a', messages, attempts, [])).toBe(200);
    expect(newsAt('a', messages, attempts, [{ run_id: 'a', created_at: at(300) }, { run_id: 'b', created_at: at(400) }])).toBe(300);
    expect(newsAt('z', messages, attempts, [])).toBeUndefined();
  });
});

describe('needsStrip', () => {
  const need = (key: string, runId: string | undefined, kind: NeedItem['kind'], extra: Partial<NeedItem> = {}): NeedItem => ({ key, runId, kind, title: key, ...extra });

  it('gives one card per plan or session with counted needs, most urgent first, then unread replies, then plans ready to land', () => {
    const items = [
      need('global', undefined, 'attention'),
      need('q-c', 'c', 'question'),
      need('fail-a', 'a', 'failed'),
      need('appr-a', 'a', 'approval'),
      need('brief-s', 's1', 'question', { urgency: 'soon' }),
      // FYIs (done reports) never make or grow a card: plan f has only FYIs, c one beside its question.
      need('done-f', 'f', 'question', { urgency: 'fyi' }),
      need('done-c', 'c', 'question', { urgency: 'fyi' }),
      need('notice-f', 'f', 'attention', { urgency: 'fyi' }),
      need('reply-b', 'b', 'replied', { attentionId: 'w-b' }),
      need('reply-d', 'd', 'replied', { attentionId: 'w-d' }),
      need('reply-a', 'a', 'replied', { attentionId: 'w-a' }),
    ];
    const cards = needsStrip({ items, sessionIds: new Set(['s1']), replyUnread: (item) => item.runId !== 'd', readyToLand: ['e', 'b'] });
    expect(cards.map((card) => [card.id, card.kind, card.reason, card.count, card.need?.key ?? null])).toEqual([
      ['c', 'plan', 'needs', 1, 'q-c'],
      ['a', 'plan', 'needs', 2, 'fail-a'],
      ['s1', 'session', 'needs', 1, 'brief-s'],
      ['b', 'plan', 'replied', 0, 'reply-b'],
      ['e', 'plan', 'land', 0, null],
    ]);
  });

  it('is empty when nothing needs the user', () => {
    expect(needsStrip({ items: [need('reply', 'a', 'replied')], sessionIds: new Set(), replyUnread: () => false, readyToLand: [] })).toEqual([]);
  });
});

describe('keepOrder', () => {
  it('keeps the order taken when the Overview opened: newcomers last, leavers dropped', () => {
    expect(keepOrder(null, ['b', 'a'])).toEqual(['b', 'a']);
    expect(keepOrder(['a', 'b', 'c'], ['c', 'd', 'a'])).toEqual(['a', 'c', 'd']);
  });
});

describe('needHeadline', () => {
  it('reads a journaled brief by its title, a waiting agent by its words, a failed step by its title and why', () => {
    expect(needHeadline({ key: 'k', kind: 'question', title: 'Orchestrator', detail: 'TL;DR: ng test needs 20 GB,\ncap workers at 2?' }))
      .toEqual({ label: 'Question', text: 'TL;DR: ng test needs 20 GB, cap workers at 2?' });
    expect(needHeadline({ key: 'k', kind: 'question', title: 'Step', briefId: 'b1' }, { title: 'Land run-77619 into main?', source: 'journal' }))
      .toEqual({ label: 'Question', text: 'Land run-77619 into main?' });
    expect(needHeadline({ key: 'k', kind: 'failed', title: 'Wire the CLI', detail: 'cargo test failed' }))
      .toEqual({ label: 'Failed', text: 'Wire the CLI: cargo test failed' });
    expect(needHeadline({ key: 'k', kind: 'approval', title: 'Benchmarks' })).toEqual({ label: 'Approve', text: 'Benchmarks' });
    expect(oneLine('  a\n\n b ')).toBe('a b');
  });
});
