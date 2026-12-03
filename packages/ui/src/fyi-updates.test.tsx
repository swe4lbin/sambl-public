// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from './App';
import { NeedsDrawer, NeedsPill, clearableUpdates, globalNeedCountFor, inboxRows, needCountFor, needItemsFor, updateCountFor } from './NeedsDrawer';
import { OverviewPlans } from './OverviewTree';
import { Sidebar } from './Sidebar';
import { PaneBriefBanner } from './PaneBriefBanner';
import { usePhone } from './PhoneApp';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';
import { countsAsNeed, isUpdate, needsYouCount, stagesForRun, type NeedItem } from './plan-status';
import { homeNeeds, needsByRun, tallyLabel } from './home-model';
import { needsStrip } from './overview-tree';
import { DEFAULT_PLAN_SETTINGS, type RunSummary } from './runs-model';
import type { Stage } from './pipeline-model';
import type { Brief } from './briefs-model';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(() => new Promise(() => {})),
  postCmd: vi.fn(async () => ({})),
  sendSession: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: vi.fn(),
}));
vi.mock('./PaneView', () => ({ PaneView: () => null }));
vi.mock('./PhoneTermScreen', () => ({ PhoneTermScreen: () => null }));
import { postCmd } from './daemon';

/*
 * FYIs (done reports, daemon notices, an agent's plain reply) are updates:
 * they show, quieter, but never count as "needs you" anywhere. Fixture:
 * plan a has a blocking and a soon brief, a blocked step s3 and a failed
 * step s4, plus three FYIs (s2's done report, an FYI brief of the failed
 * s4, an FYI daemon item naming s3's worker); plan b has only a done
 * report; of no plan, one soon daemon item and one FYI (daemon restarted).
 * Counted: 4 in a, 0 in b, 1 global = 5. Updates: 5.
 */

const plan = (id: string): RunSummary => ({ id, title: `Plan ${id}`, root: 'C:/repo', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS } });
const stage = (id: string, status: Stage['status']): Stage => ({ id, kind: 'implementor', title: `Step ${id}`, spec: '', status, done: 0, total: 0, owner: 'omp', accepted: true });
const at = (minutes: number) => String(Date.now() - minutes * 60_000);
const brief = (id: string, extra: Partial<Brief>): Brief => ({
  id, run_id: 'a', from: 'agent-1', to: 'user', urgency: 'soon', title: id, answer_spec: 'text', status: 'open', source: 'journal',
  created_at: at(10), updated_at: at(10), blocks: [{ type: 'text-input', label: 'Reply' }], ...extra,
});
const doneReport = (id: string, runId: string, stageId: string): Brief => brief(id, {
  run_id: runId, stage_id: stageId, from: 'daemon', kind: 'done-report', urgency: 'fyi', title: `Step ${stageId} is done`, answer_spec: 'action',
  blocks: [{ type: 'markdown', text: 'All green.' }, { type: 'text-input', label: 'Note for the orchestrator (optional)', multiline: true }],
  actions: [{ id: 'follow-up', label: 'Propose follow-up' }, { id: 'ask-why', label: 'Ask why' }, { id: 'ok', label: 'OK' }],
});
const projected = (id: string, urgency: Brief['urgency'], runId?: string): Brief => brief(id, {
  run_id: runId ?? null, from: 'daemon', source: 'attention', urgency, answer_spec: 'ack', blocks: [],
});

const NEEDS = ['brief-block', 'brief-soon', 'held-1'];
const FYIS = ['done-s2', 'fyi-s4', 'over-budget-3', 'done-b1', 'daemon-restarted'];

function fixture() {
  const stagesA = [stage('s1', 'running'), stage('s2', 'done'), stage('s3', 'blocked'), stage('s4', 'failed')];
  const stagesB = [stage('b1', 'done')];
  usePool.setState({
    core: new PanePoolCore(), handles: {}, paneMeta: {}, closedPanes: [], sessions: [], messages: [],
    agents: [], orchestratorPaneId: null,
    runs: [plan('a'), plan('b')], runStages: { a: stagesA, b: stagesB }, stages: stagesA, runId: 'a',
    view: 'orch', conn: 'live', needsOpen: false, needsRunFilter: null, attentionDetailId: null,
    attempts: [
      { id: 'att-1', run_id: 'a', stage_id: 's1', status: 'running', agent_id: 'agent-1' },
      { id: 'att-3', run_id: 'a', stage_id: 's3', status: 'running', agent_id: 'agent-3' },
    ] as never,
    attention: [
      // An FYI naming s3's worker must not stand for (and hide) the blocked step.
      { id: 'over-budget-3', label: 'agent-3 went over its time budget', runId: 'a', kind: 'over-budget' },
      { id: 'daemon-restarted', label: 'Sambl restarted', kind: 'daemon-restarted' },
      { id: 'held-1', label: 'Text held for a sleeping pane', kind: 'input-held' },
    ],
    briefs: [
      brief('brief-block', { stage_id: 's1', urgency: 'blocking', title: 'Keep the retry cap?' }),
      brief('brief-soon', { urgency: 'soon', title: 'Which layout?' }),
      doneReport('done-s2', 'a', 's2'),
      // An FYI brief of a failed step: the failure still counts beside it.
      brief('fyi-s4', { stage_id: 's4', urgency: 'fyi', title: 'Heads up: flaky test' }),
      projected('over-budget-3', 'fyi', 'a'),
      doneReport('done-b1', 'b', 'b1'),
      projected('daemon-restarted', 'fyi'),
      projected('held-1', 'soon'),
    ],
    briefPending: {}, briefErrors: {}, briefOutcome: {}, briefDesk: {}, briefFocusId: null,
  });
}

/** Leave only the FYIs open: the others answered, the steps fine. */
function onlyFyis() {
  const s = usePool.getState();
  const fine = { a: [stage('s1', 'running'), stage('s2', 'done'), stage('s3', 'running'), stage('s4', 'done')], b: s.runStages.b };
  act(() => usePool.setState({
    briefs: s.briefs.filter((candidate) => candidate.urgency === 'fyi'),
    attention: s.attention.filter((item) => item.id !== 'held-1'),
    runStages: fine, stages: fine.a,
  }));
}

let host: HTMLDivElement;
let root: Root;
const render = (node: React.ReactNode) => act(() => root.render(node));
const click = (element: Element | null | undefined) => {
  if (!element) throw new Error('missing element');
  act(() => { element.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
};
const dismissed = () => vi.mocked(postCmd).mock.calls.map(([, params]) => params as { kind: string; brief_id?: string })
  .filter((params) => params.kind === 'brief-dismiss').map((params) => params.brief_id);

beforeEach(() => {
  vi.mocked(postCmd).mockClear();
  fixture();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => { act(() => root.unmount()); host.remove(); });

describe('the shared rule', () => {
  it('counts everything but updates: plain replies and FYIs', () => {
    const item = (kind: NeedItem['kind'], urgency?: NeedItem['urgency']) => ({ kind, urgency });
    expect(countsAsNeed(item('question', 'blocking'))).toBe(true);
    expect(countsAsNeed(item('question', 'soon'))).toBe(true);
    expect(countsAsNeed(item('failed'))).toBe(true);
    expect(countsAsNeed(item('question', 'fyi'))).toBe(false);
    expect(countsAsNeed(item('attention', 'fyi'))).toBe(false);
    expect(countsAsNeed(item('replied'))).toBe(false);
    expect(isUpdate(item('attention', 'fyi'))).toBe(true);
    expect(isUpdate(item('approval'))).toBe(false);
  });

  it("per plan: FYIs never count, and never hide a step's own need", () => {
    const s = usePool.getState();
    expect(needsYouCount(stagesForRun(s, 'a'), s.attention, 'a', s)).toBe(4);
    expect(needsYouCount(stagesForRun(s, 'b'), s.attention, 'b', s)).toBe(0);
    const kinds = needItemsFor(s).filter(countsAsNeed).map((item) => item.kind).sort();
    expect(kinds).toEqual(['attention', 'blocked', 'failed', 'question', 'question']);
  });

  it('across plans: the pill, the subtitle and the updates count read the same items', () => {
    const s = usePool.getState();
    expect(needCountFor(s)).toBe(5);
    expect(globalNeedCountFor(s)).toBe(1);
    expect(updateCountFor(s)).toBe(5);
    onlyFyis();
    expect(needCountFor(usePool.getState())).toBe(0);
    expect(globalNeedCountFor(usePool.getState())).toBe(0);
    expect(updateCountFor(usePool.getState())).toBe(5);
  });

  it('Overview tallies and labels never say "FYI need you"', () => {
    const s = usePool.getState();
    const items = homeNeeds({ plans: s.runs, stagesFor: (id) => stagesForRun(s, id), attention: s.attention, messages: [], attempts: s.attempts, briefs: s.briefs });
    const tallies = needsByRun(items);
    expect(tallies.get('a')).toMatchObject({ count: 4, urgency: 'blocking', byUrgency: { blocking: 2, soon: 2, fyi: 0 } });
    expect(tallies.has('b')).toBe(false);
    expect(tallyLabel(tallies.get('a')!)).toBe('4 need you: 2 blocking, 2 soon');
    expect(tallyLabel({ count: 1, urgency: 'soon', byUrgency: { blocking: 0, soon: 1, fyi: 3 } })).toBe('1 needs you: 1 soon');
  });

  it('a plan with only FYIs gets no needs-you card', () => {
    const items = needItemsFor(usePool.getState());
    const cards = needsStrip({ items, sessionIds: new Set(), replyUnread: () => false, readyToLand: [] });
    expect(cards.map((card) => [card.id, card.count])).toEqual([['a', 4]]);
  });

  it('Clear all takes exactly the FYI briefs, each once', () => {
    const s = usePool.getState();
    const rows = inboxRows(needItemsFor(s), s.briefs, {}, {});
    expect(clearableUpdates(rows, {}).sort()).toEqual([...FYIS].sort());
    expect(clearableUpdates(rows, { 'done-s2': { answer: {}, at: 0, dismiss: true } })).not.toContain('done-s2');
  });
});

describe('surfaces', () => {
  it('the pill counts and colors only real needs, and hides with only FYIs', () => {
    render(<NeedsPill />);
    const pill = host.querySelector<HTMLButtonElement>('.need-pill')!;
    expect(pill.textContent).toBe('5 need you');
    expect(pill.dataset.urgency).toBe('blocking');
    onlyFyis();
    expect(pill.hidden).toBe(true);
  });

  it('the drawer lists FYIs after the needs under Updates, still answerable, and Clear all dismisses exactly them', async () => {
    act(() => usePool.setState({ needsOpen: true }));
    render(<NeedsDrawer />);
    expect(host.querySelector('.drawer-title .sm')?.textContent).toBe('5 open');
    const updates = host.querySelector('.brief-updates')!;
    expect(updates.querySelector('h3')?.textContent).toBe('Updates 5');
    // Nothing of the updates above them, nothing of the needs inside.
    const ids = (rows: Element[]) => rows.map((row) => row.getAttribute('data-brief')).filter(Boolean);
    const all = [...host.querySelectorAll('.ib-row[data-brief]')];
    expect(ids(all.filter((row) => !updates.contains(row))).sort()).toEqual(['brief-block', 'brief-soon']);
    expect(ids(all.filter((row) => updates.contains(row))).sort()).toEqual(['done-b1', 'done-s2', 'fyi-s4']);
    // Ack-only daemon items show as need rows: the FYI ones read as updates.
    const notices = [...updates.querySelectorAll('.ib-row:not([data-brief])')];
    expect(notices.map((row) => row.querySelector('.tt b')?.textContent).sort()).toEqual(['Sambl restarted', 'agent-3 went over its time budget']);
    expect(notices.map((row) => row.querySelector('.tt small')?.textContent)).toEqual(['Update', 'Update']);
    act(() => { (notices[0] as HTMLElement).click(); });
    expect(host.querySelector('.ib-detail .need-card .need-kind')?.textContent).toBe('Update');
    expect(host.querySelector('.brief-updates')?.compareDocumentPosition(host.querySelector('.ib-row[data-brief="brief-block"]')!)).toBe(Node.DOCUMENT_POSITION_PRECEDING);
    // A done report keeps its follow-up actions (selected, its card shows on the right).
    act(() => { updates.querySelector<HTMLElement>('.ib-row[data-brief="done-s2"]')!.click(); });
    const report = host.querySelector('.ib-detail .brief-card[data-brief="done-s2"]')!;
    const labels = [...report.querySelectorAll('button')].map((button) => button.textContent?.trim());
    expect(labels).toContain('Propose follow-up');
    expect(labels).toContain('Ask why');

    await act(async () => { updates.querySelector<HTMLButtonElement>('.brief-updates-clear')!.click(); });
    expect(dismissed().sort()).toEqual([...FYIS].sort());
  });

  it('with only FYIs the drawer says nothing needs you and shows the updates', () => {
    onlyFyis();
    act(() => usePool.setState({ needsOpen: true }));
    render(<NeedsDrawer />);
    expect(host.querySelector('.hc-drawer-empty')?.textContent).toBe('Nothing needs you.');
    expect(host.querySelector('.brief-updates h3')?.textContent).toBe('Updates 5');
  });

  it('the sidebar: plan and footer badges skip FYIs; with only FYIs the footer shows a neutral count', () => {
    render(<Sidebar />);
    const badge = (runId: string) => host.querySelector(`.plan-row[data-plan="${runId}"] .badge.need`)?.textContent ?? null;
    expect(badge('a')).toBe('4');
    expect(badge('b')).toBeNull();
    const briefs = host.querySelector('button[aria-label="Briefs"]')!;
    expect(briefs.querySelector('.badge.need')?.textContent).toBe('5');
    expect(briefs.querySelector('.badge.update')).toBeNull();
    onlyFyis();
    expect(badge('a')).toBeNull();
    expect(briefs.querySelector('.badge.need')).toBeNull();
    expect(briefs.querySelector('.badge.update')?.textContent).toBe('5');
    expect(briefs.getAttribute('title')).toBe('Briefs: 5 updates');
  });

  it('the Overview: no needs-you row or count for FYIs, one neutral updates line', () => {
    render(<OverviewPlans open openCount={1} hidden={false} />);
    expect(host.querySelector('.ov-lbl-n')?.textContent).toBe('1');
    expect(host.querySelector('.ov-needs')?.textContent).not.toContain('Plan b');
    onlyFyis();
    render(<OverviewPlans open openCount={2} hidden={false} />);
    expect(host.querySelector('.ov-needs')).toBeNull();
    expect(host.querySelector('.ov-ws-need')).toBeNull();
    expect(host.querySelector('.badge.need')).toBeNull();
    const line = host.querySelector('.ov-updates button')!;
    expect(line.textContent).toBe('5 updates');
    click(line);
    expect(usePool.getState().needsOpen).toBe(true);
  });

  it("the top bar says the needs-you count once, in the pill; the Terminals tab only counts terminals", async () => {
    Object.defineProperty(window, 'innerWidth', { value: 1400, configurable: true });
    window.matchMedia = ((query: string) => ({ matches: false, media: query, addEventListener() {}, removeEventListener() {} })) as unknown as typeof window.matchMedia;
    await act(async () => root.render(<App />));
    act(() => usePool.getState().setView('work'));
    const top = host.querySelector('.top')!;
    const terminals = () => top.querySelector('.view-tabs [role="tab"]:nth-child(2) .c')?.textContent;
    expect(terminals()).toMatch(/^\d+$/);
    expect(top.textContent).not.toMatch(/terminals? · /);
    expect(top.querySelector('.top-sub')).toBeNull();
    // The same count in the Plan view.
    const count = terminals();
    act(() => usePool.getState().setView('orch'));
    expect(terminals()).toBe(count);
    // Said once, by the pill (plan a's 4 and the one daemon-wide soon item).
    const said = () => [...top.querySelectorAll('*')].filter((el) => el.children.length === 0 && /need you/.test(el.textContent ?? '')).map((el) => `${el.className}:${el.textContent}`);
    expect(said()).toEqual([expect.stringMatching(/5 need you$/)]);
  });

  it("a pane's banner still shows an FYI, as an update rather than a brief to answer", () => {
    act(() => usePool.setState({ briefs: [brief('fyi-pane', { pane_id: 'pane-1', urgency: 'fyi', title: 'Tests are green' })] }));
    render(<PaneBriefBanner paneId="pane-1" />);
    expect(host.querySelector('.pane-brief')?.getAttribute('data-urgency')).toBe('fyi');
    expect(host.querySelector('.pane-brief-line')?.getAttribute('aria-label')).toBe('Update: Tests are green');
    act(() => usePool.setState({ briefs: [brief('soon-pane', { pane_id: 'pane-1', title: 'Which port?' })] }));
    expect(host.querySelector('.pane-brief-line')?.getAttribute('aria-label')).toBe('Brief: Which port?');
  });

  it("the phone's Briefs tab badge skips FYIs", async () => {
    Object.defineProperty(window, 'innerWidth', { value: 390, configurable: true });
    window.matchMedia = ((query: string) => ({ matches: query.includes('max-width'), media: query, addEventListener() {}, removeEventListener() {} })) as unknown as typeof window.matchMedia;
    usePhone.setState({ tab: 'briefs', planId: null, paneId: null, chatId: null });
    await act(async () => root.render(<App />));
    const tab = [...host.querySelectorAll('.ph-tabs [role="tab"]')].find((button) => button.textContent?.includes('Briefs'))!;
    expect(tab.querySelector('.ph-badge')?.textContent).toBe('5');
    onlyFyis();
    expect(tab.querySelector('.ph-badge')).toBeNull();
  });
});
