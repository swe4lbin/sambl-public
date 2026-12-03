// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(() => new Promise(() => {})),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));

import { postCmd } from './daemon';
import { KnowledgePanel } from './KnowledgePanel';
import { KnowledgeReviewSummary } from './KnowledgeReview';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';
import { byPlanFilter, planFilterOptions, reviewSummary, scopeHint, scopeLabel } from './knowledge-model';
import type { KnowledgeEntry, KnowledgeProposal, KnowledgeReview, KnowledgeReviewItem, Snapshot } from './wire/snapshot';

const BOOKING = 'root:c:/src/booking';
const DAY = 24 * 60 * 60 * 1000;
const ago = (days: number) => String(Date.now() - days * DAY);
const RUNS = [{ id: 'run-1', title: 'Booking UI' }, { id: 'run-2', title: 'Admin API' }];

function entry(id: string, extra: Partial<KnowledgeEntry> = {}): KnowledgeEntry {
  return {
    id, workspace_id: BOOKING, section: 'run', title: `Title ${id}`, body: `Body ${id}`, status: 'active', version: 1,
    author: { role: 'worker', agent_id: 'attempt-1' }, source: {}, created_at: ago(3), updated_at: ago(3), verified_at: ago(1), ...extra,
  };
}

const KNOWLEDGE: KnowledgeEntry[] = [
  entry('kn-1', { title: 'Start the local stack' }),
  entry('kn-2', { title: 'Mock the bookings endpoint', scope: { run_id: 'run-2', on_land: 'review' } }),
  entry('kn-3', { title: 'Feature flags for now', scope: { run_id: 'run-2', on_land: 'retire' } }),
  entry('kn-4', { title: 'Walk the wizard', scope: { run_id: 'run-1', on_land: 'review' } }),
];

const PROPOSALS: KnowledgeProposal[] = [
  {
    id: 'kp-1', workspace_id: BOOKING, section: 'test', title: 'Seed the admin user', body: 'node seed.mjs', reason: 'had to find it',
    author: { role: 'worker', agent_id: 'attempt-7' }, source: { run_id: 'run-2' }, proposed_at: ago(0.1), status: 'pending',
    scope: { run_id: 'run-2', on_land: 'retire' },
  },
  {
    id: 'kp-2', workspace_id: BOOKING, target: 'kn-2', base_version: 1, section: 'run', title: 'Mock the bookings endpoint', body: 'Body kn-2',
    reason: 'other plans call it now', author: { role: 'orchestrator', agent_id: 'agent-orch' }, source: { run_id: 'run-2' }, proposed_at: ago(0.05), status: 'pending',
  },
];

const item = (id: string, extra: Partial<KnowledgeReviewItem> = {}): KnowledgeReviewItem => ({
  entry_id: id, group: 'read', section: 'run', title: `Title ${id}`, version: 1, ...extra,
});

const REVIEW: KnowledgeReview = {
  id: 'kr-1', workspace_id: BOOKING, run_id: 'run-2', plan_title: 'Admin API', trigger: 'landing', opened_at: ago(0.1),
  commits: [{ repo: '', base_branch: 'main', from: '8d1e0c7a5200', to: 'b2f4a61c0900' }],
  items: [
    item('kn-1', { proposed_here: true, title: 'Start the local stack' }),
    item('kn-2', { group: 'plan-scoped', title: 'Mock the bookings endpoint' }),
    item('kn-5', { group: 'plan-scoped' }),
  ],
};

function snapshot(cursor: number, reviews: KnowledgeReview[] = [REVIEW]): Snapshot {
  const run = (id: string, title: string) => ({ id, title, status: 'running' as const, root: 'C:/src/booking', archived: false, pipeline: { stages: [] }, settings: DEFAULT_PLAN_SETTINGS });
  return {
    cursor,
    runs: [run('run-1', 'Booking UI'), run('run-2', 'Admin API')],
    stages: [], knowledge: KNOWLEDGE, knowledge_proposals: PROPOSALS, knowledge_reviews: reviews,
    attention: [], workspaces: [], workspace_settings: [], agents: [], panes: [], artifacts: [], attempts: [], messages: [],
  } as Snapshot;
}

let host: HTMLDivElement;
let root: Root;
const render = (node: React.ReactNode) => act(() => root.render(node));
function q<T extends HTMLElement = HTMLElement>(selector: string, scope: ParentNode = host): T {
  const el = scope.querySelector<T>(selector);
  if (!el) throw new Error(`Missing element: ${selector}`);
  return el;
}
function button(label: string, scope: ParentNode = host): HTMLButtonElement {
  const found = [...scope.querySelectorAll<HTMLButtonElement>('button')].find((el) => el.textContent?.trim() === label);
  if (!found) throw new Error(`Missing button: ${label}`);
  return found;
}
const entryCard = (id: string) => q(`.knowledge-dialog [data-entry="${id}"]`);
const listed = () => [...host.querySelectorAll<HTMLElement>('.knowledge-dialog .kn-entry')].map((card) => card.dataset.entry).sort();
async function settle() {
  await act(async () => { for (let i = 0; i < 5; i++) await Promise.resolve(); });
}

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  usePool.setState({
    core: new PanePoolCore(), runId: 'run-1', view: 'orch', conn: 'live', connReason: null, snapshotCursor: -1,
    runs: [], stages: [], runStages: {}, attention: [], messages: [], attempts: [], agents: [], paneMeta: {}, handles: {}, closedPanes: [],
    knowledge: [], knowledgeProposals: [], knowledgeReviews: [], knowledgeWorkspace: null, knowledgeErrors: {},
    landPreviews: {}, orchestratorPaneId: null, orchestratorSpawnPending: false, orchestratorSpawnError: null,
    ensureOrchestrator: vi.fn(),
  });
  usePool.getState().applySnapshot(snapshot(1));
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('plan scope in the knowledge model', () => {
  it('labels and explains a scoped entry; workspace-wide entries have no label', () => {
    expect(scopeLabel(KNOWLEDGE[1], RUNS)).toBe('Plan · Admin API');
    expect(scopeLabel(entry('kn-9', { scope: { run_id: 'run-9' } }), RUNS)).toBe('Plan · run-9');
    expect(scopeLabel(KNOWLEDGE[0], RUNS)).toBeNull();
    expect(scopeHint(KNOWLEDGE[1], RUNS)).toBe('Only “Admin API” (run-2) and its subplans see it. When that plan lands its landing review promotes it to the workspace or retires it; archived unlanded, it is retired.');
    expect(scopeHint(KNOWLEDGE[2], RUNS)).toContain('When that plan lands it is retired;');
  });

  it('offers a plan filter only when something is scoped, and filters by it', () => {
    expect(planFilterOptions([KNOWLEDGE[0]], RUNS)).toEqual([{ value: 'all', label: 'All entries', count: 1 }]);
    expect(planFilterOptions(KNOWLEDGE, RUNS)).toEqual([
      { value: 'all', label: 'All entries', count: 4 },
      { value: 'workspace', label: 'Workspace-wide', count: 1 },
      { value: 'run:run-2', label: 'Plan · Admin API', count: 2 },
      { value: 'run:run-1', label: 'Plan · Booking UI', count: 1 },
    ]);
    expect(byPlanFilter(KNOWLEDGE, 'workspace').map((e) => e.id)).toEqual(['kn-1']);
    expect(byPlanFilter(KNOWLEDGE, 'run:run-2').map((e) => e.id)).toEqual(['kn-2', 'kn-3']);
    expect(byPlanFilter(KNOWLEDGE, 'all')).toHaveLength(4);
  });

  it('counts the plan-scoped group and promotions in the review summary', () => {
    expect(reviewSummary(REVIEW)).toBe('Open · 1 to read · 2 plan-scoped to promote or retire');
    const closed = { ...REVIEW, closed_at: ago(0), items: [item('kn-1', { outcome: 'retired' }), item('kn-2', { group: 'plan-scoped', outcome: 'promoted' }), item('kn-5', { group: 'plan-scoped', outcome: 'retired' })] };
    expect(reviewSummary(closed)).toBe('1 promoted · 2 retired');
  });
});

describe('KnowledgePanel with plan-scoped entries', () => {
  beforeEach(() => usePool.getState().openKnowledge(BOOKING));

  it('badges scoped entries with their plan and counts them', () => {
    render(<KnowledgePanel />);
    const badge = q('.kn-plan-scope', entryCard('kn-2'));
    expect(badge.textContent).toBe('Plan · Admin API');
    expect(badge.title).toContain('Only “Admin API” (run-2) and its subplans see it.');
    expect(entryCard('kn-2').dataset.plan).toBe('run-2');
    expect(entryCard('kn-1').querySelector('.kn-plan-scope')).toBeNull();
    expect(q('.kn-summary').textContent).toContain('4 entries · 3 plan-scoped');
  });

  it('the plan filter lists one plan, or only workspace-wide entries', () => {
    render(<KnowledgePanel />);
    expect(listed()).toEqual(['kn-1', 'kn-2', 'kn-3', 'kn-4']);
    const select = q<HTMLSelectElement>('select[aria-label="Plan filter"]');
    expect([...select.options].map((option) => option.textContent)).toEqual(['All entries (4)', 'Workspace-wide (1)', 'Plan · Admin API (2)', 'Plan · Booking UI (1)']);
    const choose = (value: string) => act(() => {
      select.value = value;
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });
    choose('run:run-2');
    expect(listed()).toEqual(['kn-2', 'kn-3']);
    choose('workspace');
    expect(listed()).toEqual(['kn-1']);
  });

  it('Make workspace-wide sends knowledge-write with scope null; an edit keeps the scope', async () => {
    render(<KnowledgePanel />);
    expect(entryCard('kn-1').textContent).not.toContain('Make workspace-wide');
    act(() => button('Make workspace-wide', entryCard('kn-2')).click());
    await settle();
    expect(vi.mocked(postCmd).mock.calls.at(-1)?.[1]).toMatchObject({ kind: 'knowledge-write', entry_id: 'kn-2', scope: null, title: 'Mock the bookings endpoint' });
    act(() => button('Edit', entryCard('kn-3')).click());
    act(() => q<HTMLFormElement>('.kn-editor', entryCard('kn-3')).requestSubmit());
    await settle();
    const sent = vi.mocked(postCmd).mock.calls.at(-1)?.[1] as Record<string, unknown>;
    expect(sent).toMatchObject({ kind: 'knowledge-write', entry_id: 'kn-3' });
    expect('scope' in sent).toBe(false);
  });

  it('says what a proposal does to scope', () => {
    render(<KnowledgePanel />);
    const scoped = q('[data-proposal="kp-1"] .kn-scope-note');
    expect(scoped.textContent).toContain('Only “Admin API” (run-2) and its subplans see it. When that plan lands it is retired;');
    const widen = q('[data-proposal="kp-2"] .kn-scope-note');
    expect(widen.textContent).toBe('Widens it to the whole workspace; until now only run-2 and its subplans saw it (Plan · Admin API).');
  });
});

describe('KnowledgeReviewSummary plan-scoped group', () => {
  it('lists the plan-scoped group and marks entries proposed on the plan branch', () => {
    render(<KnowledgeReviewSummary runId="run-2" />);
    expect(q('.kn-review-counts').textContent).toBe('Open · 1 to read · 2 plan-scoped to promote or retire');
    const scoped = q('.kn-review-items [data-entry="kn-2"]');
    expect(scoped.dataset.group).toBe('plan-scoped');
    expect(q('.kn-review-group', scoped).title).toContain('promote it to the workspace or retire it');
    const here = q('.kn-review-items [data-entry="kn-1"]');
    expect(here.hasAttribute('data-proposed-here')).toBe(true);
    expect(q('.kn-review-here', here).textContent).toBe('from this plan');
    expect(scoped.querySelector('.kn-review-here')).toBeNull();
  });
});
