// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(() => new Promise(() => {})),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));
vi.mock('./PaneView', () => ({ PaneView: ({ id }: { id: string }) => <div data-terminal-pane={id} /> }));

import { postCmd } from './daemon';
import { KnowledgePanel } from './KnowledgePanel';
import { KnowledgeReviewChip, KnowledgeReviewSummary } from './KnowledgeReview';
import { OrchView } from './OrchView';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { loadTerminals } from './terminals-lazy';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';
import type { KnowledgeEntry, KnowledgeReview, KnowledgeReviewItem, Snapshot } from './wire/snapshot';

const BOOKING = 'root:c:/src/booking';
const DAY = 24 * 60 * 60 * 1000;
const ago = (days: number) => String(Date.now() - days * DAY);

function entry(id: string, extra: Partial<KnowledgeEntry> = {}): KnowledgeEntry {
  return {
    id, workspace_id: BOOKING, section: 'run', title: `Title ${id}`, body: `Body ${id}`, status: 'active', version: 1,
    author: { role: 'worker', agent_id: 'attempt-1' }, accepted_by: { role: 'orchestrator', agent_id: 'agent-orch' },
    source: {}, created_at: ago(3), updated_at: ago(3), verified_at: ago(3), ...extra,
  };
}

const item = (id: string, extra: Partial<KnowledgeReviewItem> = {}): KnowledgeReviewItem => ({
  entry_id: id, group: 'read', section: 'run', title: `Title ${id}`, version: 1, ...extra,
});

const OPEN: KnowledgeReview = {
  id: 'kr-2', workspace_id: BOOKING, run_id: 'run-2', plan_title: 'Dev script move', trigger: 'final-verification', opened_at: ago(0.1),
  commits: [{ repo: '', base_branch: 'main', from: '8d1e0c7a5200', to: 'b2f4a61c0900' }],
  changed_files: ['local-dev/dev.cjs', 'tools/dev.cjs'], changed_files_total: 5, changed_symbols: ['--port'],
  items: [
    item('kn-3', { group: 're-verify', matched: ['path local-dev/dev.cjs', 'cli sambl plan edit'], title: 'Start the local stack' }),
    item('kn-4', { group: 're-verify', matched: ['setting memory_limit_mb'] }),
    item('kn-5'), item('kn-6'), item('kn-7'),
  ],
};

const CLOSED: KnowledgeReview = {
  id: 'kr-1', workspace_id: BOOKING, run_id: 'run-1', plan_title: 'Booking UI', trigger: 'landing', opened_at: ago(2), closed_at: ago(1),
  closed_by: { role: 'orchestrator', agent_id: 'agent-orch' },
  commits: [{ repo: '', base_branch: 'main', from: 'aaaaaaa1111', to: 'bbbbbbb2222' }],
  obsolete_workarounds: ['Restarting the API by hand after every seed'],
  items: [
    item('kn-3', { group: 're-verify', matched: ['path local-dev/dev.cjs'], title: 'Start the local stack', outcome: 're-verified', note: 'Ran it; web answered on :4200' }),
    item('kn-4', { group: 're-verify', outcome: 'updated', note: 'Proposed kp-9' }),
    item('kn-5', { outcome: 'unchanged' }), item('kn-6', { outcome: 'unchanged' }), item('kn-7', { outcome: 'retired', note: 'The seed script is gone' }),
    item('kn-8', { outcome: 'unreviewed' }), item('kn-9', { outcome: 'unreviewed' }), item('kn-10', { outcome: 'unreviewed' }),
  ],
};

const KNOWLEDGE: KnowledgeEntry[] = [
  entry('kn-1', { title: 'Fresh entry', verified_at: ago(1) }),
  entry('kn-2', { title: 'Pending entry', verified_at: ago(0.5), origin: { run_id: 'run-2', repo: '', commit: '4f2c9a1e7b3d' }, anchors: { cli: ['sambl plan edit'], settings: ['memory_limit_mb'], commands: ['pnpm shots'] } }),
  entry('kn-3', { title: 'Unreviewed entry', verified_at: ago(0.2), needs_review: { run_id: 'run-1', plan_title: 'Booking UI', review_id: 'kr-1', since: ago(1) } }),
  entry('kn-4', { title: 'Flagged entry', verified_at: ago(0.1), stale: { reason: 'dev.cjs moved', at: ago(0.1), by: { role: 'user' } } }),
  entry('kn-5', { title: 'Landed entry', verified_at: ago(2.5), origin: { run_id: 'run-1', repo: '', commit: 'c0ffee00', landed_at: ago(1) }, verified_evidence: 'node local-dev/dev.cjs; GET :4200 answered 200' }),
  entry('kn-6', { title: 'Replaced on a plan', verified_at: ago(2), version: 2, origin: { run_id: 'run-2', repo: '', commit: '4f2c9a1e7b3d' }, landed_version: entry('kn-6', { title: 'Old wording', version: 1 }) }),
  entry('kn-9', { title: 'Discarded entry', status: 'retired', retired_reason: 'Its origin plan “Spike” was discarded before landing.' }),
];

function snapshot(cursor: number, reviews: KnowledgeReview[] = [CLOSED, OPEN]): Snapshot {
  const run = (id: string, title: string) => ({ id, title, status: 'running' as const, root: 'C:/src/booking', archived: false, pipeline: { stages: [] }, settings: DEFAULT_PLAN_SETTINGS });
  return {
    cursor,
    runs: [run('run-1', 'Booking UI'), run('run-2', 'Dev script move')],
    stages: [], knowledge: KNOWLEDGE, knowledge_proposals: [], knowledge_reviews: reviews,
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
const reviewItem = (id: string) => q(`.kn-review-items [data-entry="${id}"]`);
async function settle() {
  await act(async () => { for (let i = 0; i < 5; i++) await Promise.resolve(); });
}

beforeAll(() => loadTerminals());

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

describe('knowledge reviews in the store', () => {
  it('maps knowledge reviews from the snapshot; older snapshots have none', () => {
    expect(usePool.getState().knowledgeReviews.map((review) => review.id)).toEqual(['kr-1', 'kr-2']);
    const legacy = snapshot(2) as Partial<Snapshot>;
    delete legacy.knowledge_reviews;
    usePool.getState().applySnapshot(legacy as Snapshot);
    expect(usePool.getState().knowledgeReviews).toEqual([]);
  });

  it('demo data shows every marker and both kinds of review, and reopens without the daemon', async () => {
    usePool.getState().loadDemo();
    const { knowledge, knowledgeReviews } = usePool.getState();
    expect(knowledge.some((e) => e.origin && !e.origin.landed_at)).toBe(true);
    expect(knowledge.some((e) => e.needs_review)).toBe(true);
    expect(knowledge.filter((e) => e.anchors).length).toBeGreaterThan(1);
    expect(knowledge.some((e) => e.retired_reason)).toBe(true);
    expect(knowledgeReviews.map((review) => [review.run_id, !!review.closed_at])).toEqual([['run-223', true], ['run-221', false]]);
    expect(await usePool.getState().reopenKnowledgeReview('run-223')).toBeNull();
    const reopened = usePool.getState().knowledgeReviews.find((review) => review.run_id === 'run-223');
    expect(reopened?.closed_at).toBeNull();
    expect(reopened?.items.every((i) => !i.outcome)).toBe(true);
    // Verifying clears the needs-review mark.
    const unreviewed = usePool.getState().knowledge.find((e) => e.needs_review)!;
    expect(await usePool.getState().markKnowledge(unreviewed.id, { verify: true })).toBeNull();
    expect(usePool.getState().knowledge.find((e) => e.id === unreviewed.id)?.needs_review).toBeNull();
    expect(postCmd).not.toHaveBeenCalled();
  });
});

describe('KnowledgePanel markers', () => {
  beforeEach(() => usePool.getState().openKnowledge(BOOKING));

  it('badges an entry pending landing with its origin plan, and explains who sees it', () => {
    render(<KnowledgePanel />);
    const badge = q('.kn-pending-landing', entryCard('kn-2'));
    expect(badge.textContent).toBe('Pending landing · from Dev script move');
    expect(badge.title).toContain('only that plan and its subplans see it until the plan lands');
    expect(badge.title).toContain('Other plans do not see it yet.');
    expect(entryCard('kn-2').hasAttribute('data-pending-landing')).toBe(true);
    // A landed origin is workspace-wide: no badge.
    expect(entryCard('kn-5').querySelector('.kn-pending-landing')).toBeNull();
    // A replacement pending on a plan branch says what the other plans still see.
    expect(entryCard('kn-6').textContent).toContain('Other plans see v1 (“Old wording”) until it lands.');
    expect(q('.kn-pending-landing', entryCard('kn-6')).title).toContain('Other plans see v1 meanwhile.');
    expect(q('.kn-summary').textContent).toContain('1 needs review · 2 pending landing');
  });

  it('badges an entry a landing review left unreviewed, and sorts it after fresh entries and before flagged ones', () => {
    render(<KnowledgePanel />);
    const badge = q('.kn-needs-review', entryCard('kn-3'));
    expect(badge.textContent).toBe('Needs review since Booking UI');
    expect(badge.title).toContain('The knowledge review after “Booking UI” closed');
    const ids = [...host.querySelectorAll<HTMLElement>('[data-section="run"] .kn-entry')].map((card) => card.dataset.entry);
    expect(ids).toEqual(['kn-2', 'kn-1', 'kn-6', 'kn-5', 'kn-3', 'kn-4']);
  });

  it('lists declared links, verification evidence and why Sambl retired an entry', () => {
    render(<KnowledgePanel />);
    const anchors = q('[aria-label="Linked to"]', entryCard('kn-2'));
    expect([...anchors.querySelectorAll('.kn-commands-row')].map((row) => [row.querySelector('dt')?.textContent, [...row.querySelectorAll('code')].map((c) => c.textContent)]))
      .toEqual([['CLI', ['sambl plan edit']], ['Settings', ['memory_limit_mb']], ['Commands', ['pnpm shots']]]);
    expect(entryCard('kn-1').querySelector('[aria-label="Linked to"]')).toBeNull();
    expect(q('.kn-evidence', entryCard('kn-5')).textContent).toBe('Last verification: node local-dev/dev.cjs; GET :4200 answered 200');
    act(() => q<HTMLInputElement>('.kn-toggle input').click());
    expect(q('.kn-retired-reason', entryCard('kn-9')).textContent).toBe('Retired by Sambl: Its origin plan “Spike” was discarded before landing.');
  });
});

describe('KnowledgeReviewSummary', () => {
  it('an open review: counts per group, the orchestrator command, and the entries with their matched links', () => {
    render(<KnowledgeReviewSummary runId="run-2" />);
    const section = q('section[aria-label="Knowledge review after final verification"]');
    expect(section.dataset.state).toBe('open');
    expect(q('.kn-review-counts').textContent).toBe('Open · 2 to re-verify · 3 to read');
    expect(q('.kn-review-hint code').textContent).toBe('sambl workspace knowledge review --run run-2');
    expect(q('.kn-review-details summary').textContent).toBe('5 entries');
    const list = q('ul[aria-label="Entries of the knowledge review after final verification"]');
    expect(list.querySelectorAll('li')).toHaveLength(5);
    expect(q('.kn-review-group', reviewItem('kn-3')).textContent).toBe('re-verify');
    expect([...reviewItem('kn-3').querySelectorAll('.kn-review-matched code')].map((c) => c.textContent)).toEqual(['path local-dev/dev.cjs', 'cli sambl plan edit']);
    expect(reviewItem('kn-5').querySelector('.kn-outcome')).toBeNull();
    expect(q('.kn-review-scope').textContent).toBe('5 changed files · main 8d1e0c7..b2f4a61');
    expect(host.textContent).not.toContain('Reopen review');
    expect(host.querySelector('ul[aria-label="Obsolete workarounds"]')).toBeNull();
  });

  it('a closed review: outcome counts, obsolete workarounds, and each entry with outcome and note', () => {
    render(<KnowledgeReviewSummary runId="run-1" />);
    expect(q('section[aria-label="Knowledge review after landing"]').dataset.state).toBe('closed');
    expect(q('.kn-review-counts').textContent).toBe('2 unchanged · 1 re-verified · 1 updated · 1 retired · 3 unreviewed');
    expect(q('.kn-review-hint').textContent).toMatch(/^Closed \d{4}-\d{2}-\d{2} by orchestrator agent-orch$/);
    expect([...q('ul[aria-label="Obsolete workarounds"]').querySelectorAll('li')].map((li) => li.textContent)).toEqual(['Restarting the API by hand after every seed']);
    expect(q('.kn-outcome', reviewItem('kn-3')).textContent).toBe('re-verified');
    expect(q('.kn-review-note', reviewItem('kn-3')).textContent).toBe('Ran it; web answered on :4200');
    expect(reviewItem('kn-8').dataset.outcome).toBe('unreviewed');
  });

  it('Reopen review sends knowledge-review with reopen; offline disables it', async () => {
    render(<KnowledgeReviewSummary runId="run-1" />);
    act(() => button('Reopen review').click());
    await settle();
    expect(vi.mocked(postCmd).mock.calls.map(([, params]) => params)).toEqual([{ kind: 'knowledge-review', run_id: 'run-1', reopen: true }]);
    act(() => usePool.setState({ conn: 'offline' }));
    expect(button('Reopen review').disabled).toBe(true);
    expect(button('Reopen review').title).toBe('Connect to the daemon to reopen the review');
  });

  it('a refused reopen shows the reason', async () => {
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('review kr-1 is already open'));
    render(<KnowledgeReviewSummary runId="run-1" />);
    act(() => button('Reopen review').click());
    await settle();
    expect(q('[role="alert"]').textContent).toBe('Not reopened: review kr-1 is already open');
  });

  it('Open knowledge opens the workspace knowledge panel', () => {
    render(<KnowledgeReviewSummary runId="run-1" />);
    act(() => button('Open knowledge').click());
    expect(usePool.getState().knowledgeWorkspace).toBe(BOOKING);
  });

  it('renders nothing for a plan without a review, and opens from its plan header chip when there is one', () => {
    render(<KnowledgeReviewSummary runId="run-9" />);
    expect(host.innerHTML).toBe('');
    render(<OrchView />);
    // Hidden until asked for: only the chip, its outcome in the title.
    const section = () => host.querySelector('.orch-head section[aria-label="Knowledge review after landing"]');
    expect(section()).toBeNull();
    const chip = q('.orch-head .kn-review-chip') as HTMLButtonElement;
    expect(chip.textContent).toBe('Knowledge');
    expect(chip.dataset.state).toBe('closed');
    expect(chip.title).toContain('3 unreviewed');
    act(() => chip.click());
    expect(chip.getAttribute('aria-expanded')).toBe('true');
    expect(section()?.querySelector('.kn-review-counts')?.textContent).toContain('3 unreviewed');
    expect(chip.getAttribute('aria-controls')).toBe(section()?.id);
    act(() => chip.click());
    expect(section()).toBeNull();
  });

  it('marks the header chip while the review is still open', () => {
    render(<KnowledgeReviewChip runId="run-2" shown={false} onToggle={() => {}} />);
    const chip = q('.kn-review-chip');
    expect(chip.classList.contains('need')).toBe(true);
    expect(chip.dataset.state).toBe('open');
    expect(chip.textContent).toBe('Knowledgeopen');
    expect(chip.title).toBe('Knowledge review after final verification: Open · 2 to re-verify · 3 to read. Click to show it');
  });
});
