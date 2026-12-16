// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { NeedsDrawer, NeedsPill, PlanNeedsCallout, StepNeeds } from './NeedsDrawer';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';
import { DEFAULT_PLAN_SETTINGS, type RunSummary } from './runs-model';
import type { Stage } from './pipeline-model';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(() => Promise.reject(new Error('no snapshot'))),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: vi.fn(),
}));
import { postCmd } from './daemon';

const plan = (id: string): RunSummary => ({ id, title: `Plan ${id}`, root: 'C:/repo', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS } });
const stage = (id: string, extra: Partial<Stage> = {}): Stage => ({ id, kind: 'implementor', title: `Step ${id}`, spec: '', status: 'running', done: 0, total: 0, owner: 'omp', accepted: true, ...extra });

let host: HTMLDivElement;
let root: Root;
const byText = (label: string) => [...host.querySelectorAll<HTMLButtonElement>('button')].find((b) => b.textContent?.trim() === label);
const click = (element: Element | null | undefined) => {
  if (!element) throw new Error('missing element');
  act(() => { element.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
};
const sent = () => vi.mocked(postCmd).mock.calls.map(([, params]) => (params as { kind: string }).kind);
const render = (node: React.ReactNode) => act(() => root.render(node));

beforeEach(() => {
  vi.mocked(postCmd).mockClear();
  usePool.setState({
    core: new PanePoolCore(), handles: {}, paneMeta: {}, agents: [], messages: [], attempts: [], closedPanes: [], sessions: [],
    runs: [plan('a'), plan('b')], runStages: { a: [stage('s1')], b: [stage('s9', { status: 'failed' })] }, stages: [stage('s1')], runId: 'a',
    view: 'work', conn: 'live', orchestratorPaneId: null, needsOpen: false, attentionDetailId: null,
    attention: [
      { id: 'question-attempt-7', label: 'Which port should the API listen on?', runId: 'a' },
      { id: 'lease-3', label: 'Two workers want src/api.ts', runId: 'a' },
      { id: 'waiting-w1', label: 'Shall I also migrate the tests?', runId: 'a', kind: 'waiting', waiting: 'question', stageId: 's1', agentId: 'agent-w1' },
    ],
  });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => { act(() => root.unmount()); host.remove(); });

describe('needs-you pill and drawer', () => {
  it('counts what the sidebar counts across plans, and hides at 0', () => {
    render(<NeedsPill />);
    const pill = host.querySelector<HTMLButtonElement>('.need-pill')!;
    // Plan a: the question, the lease, the worker's waiting question; plan b: its failed step.
    expect(pill.textContent).toBe('4 need you');
    expect(pill.hidden).toBe(false);
    act(() => usePool.setState({ attention: [], runStages: { a: [], b: [] }, stages: [] }));
    expect(pill.hidden).toBe(true);
  });

  it('opens from the pill with every item, current plan first, and Esc returns focus to the pill', () => {
    act(() => usePool.setState({ runId: 'b', stages: [stage('s9', { status: 'failed' })] }));
    render(<><NeedsPill /><NeedsDrawer /></>);
    const pill = host.querySelector<HTMLButtonElement>('.need-pill')!;
    pill.focus();
    click(pill);
    expect(host.querySelector('[role="dialog"]')).not.toBeNull();
    expect([...host.querySelectorAll('.ib-row')].map((row) => row.getAttribute('data-plan'))).toEqual(['b', 'a', 'a', 'a']);
    // The first row is selected and its card shows on the right.
    expect(host.querySelector('.ib-detail .need-card')?.getAttribute('data-plan')).toBe('b');
    act(() => { document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); });
    expect(usePool.getState().needsOpen).toBe(false);
    expect(host.querySelector('[role="dialog"]')).toBeNull();
    expect(document.activeElement).toBe(pill);
  });

  it('keeps the strip actions: Reply opens the plan without releasing a lease; Resolve releases one', () => {
    act(() => usePool.setState({ needsOpen: true }));
    render(<NeedsDrawer />);
    const row = (text: string) => [...host.querySelectorAll<HTMLElement>('.ib-row')].find((candidate) => candidate.textContent?.includes(text));
    click(row('Which port'));
    const question = host.querySelector('.ib-detail .need-card')!;
    expect(question.textContent).toContain('Which port');
    click([...question.querySelectorAll('button')].find((b) => b.textContent === 'Reply'));
    expect(usePool.getState().view).toBe('orch');
    expect(usePool.getState().needsOpen).toBe(false);
    expect(sent()).not.toContain('lease-release');
    act(() => usePool.setState({ needsOpen: true }));
    click(row('Two workers'));
    click(byText('Resolve'));
    expect(vi.mocked(postCmd).mock.calls.map(([, params]) => params)).toContainEqual({ kind: 'lease-release', lease_id: 'lease-3' });
  });

  it('opens a detail panel in the drawer, also when asked from the Plan view', () => {
    act(() => usePool.setState({
      attention: [{ id: 'disk', label: 'Low disk space', kind: 'low-disk', freeBytes: 1024, neededBytes: 4096, worktrees: [] }],
    }));
    render(<NeedsDrawer />);
    act(() => usePool.getState().openAttentionDetail('disk'));
    expect(usePool.getState().needsOpen).toBe(true);
    expect(usePool.getState().view).toBe('work');
    expect(host.querySelector('.need-card .attn-detail[data-kind="low-disk"]')).not.toBeNull();
    click(byText('Free space'));
    expect(host.querySelector('.attn-detail')).toBeNull();
  });
});

describe('two-pane inbox keys', () => {
  const press = (name: string, target: Element = host.querySelector('.brief-inbox')!) => act(() => { target.dispatchEvent(new KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true })); });
  const brief = (id: string, title: string, minutesAgo: number) => ({
    id, run_id: 'a', from: 'agent-w1', to: 'user', urgency: 'soon', title, answer_spec: 'choice', status: 'open', source: 'journal',
    created_at: String(Date.now() - minutesAgo * 60_000), updated_at: String(Date.now() - minutesAgo * 60_000),
    blocks: [{ type: 'choice', recommended: 'yes', options: [{ id: 'yes', label: 'Yes' }, { id: 'no', label: 'No' }] }],
  }) as const;

  it('lists one 28 px row per item with a mark and age, shows the first card, and J/K move the selection', () => {
    act(() => usePool.setState({ attention: [], runStages: { a: [], b: [] }, stages: [], needsOpen: true, briefs: [brief('b-old', 'First asked', 9), brief('b-new', 'Asked later', 2)] as never }));
    render(<NeedsDrawer />);
    const rows = () => [...host.querySelectorAll<HTMLElement>('.ib-row')];
    // Newest first within an urgency.
    expect(rows().map((row) => row.dataset.brief)).toEqual(['b-new', 'b-old']);
    expect(rows().map((row) => row.querySelector('.age')?.textContent)).toEqual(['2m', '9m']);
    expect(rows()[0].querySelector('.brief-urgency')?.getAttribute('aria-label')).toBe('Soon');
    expect(rows().map((row) => row.getAttribute('aria-selected'))).toEqual(['true', 'false']);
    expect(host.querySelector('.ib-detail .brief-card')?.getAttribute('data-brief')).toBe('b-new');
    press('j');
    expect(rows().map((row) => row.getAttribute('aria-selected'))).toEqual(['false', 'true']);
    expect(host.querySelector('.ib-detail .brief-card')?.getAttribute('data-brief')).toBe('b-old');
    press('j');
    expect(host.querySelector('.ib-detail .brief-card')?.getAttribute('data-brief')).toBe('b-old');
    press('k');
    expect(host.querySelector('.ib-detail .brief-card')?.getAttribute('data-brief')).toBe('b-new');
    click(rows()[1]);
    expect(host.querySelector('.ib-detail .brief-card')?.getAttribute('data-brief')).toBe('b-old');
  });

  it('forwards 1-9 to the selected card from anywhere in the inbox, and marks a blocking brief as blocking', () => {
    act(() => usePool.setState({ attention: [], runStages: { a: [], b: [] }, stages: [], needsOpen: true, briefs: [{ ...brief('b-1', 'Blocking one', 3), urgency: 'blocking' }] as never }));
    render(<NeedsDrawer />);
    const row = host.querySelector<HTMLElement>('.ib-row')!;
    expect(row.querySelector('.brief-urgency')?.getAttribute('data-mark')).toBe('need');
    expect(row.querySelector('.brief-urgency')?.getAttribute('aria-label')).toBe('Blocking');
    row.focus();
    press('2', row);
    expect(vi.mocked(postCmd).mock.calls.map(([, params]) => params)).toContainEqual({ kind: 'brief-answer', brief_id: 'b-1', answer: { choice: 'no' } });
  });
});

describe('Plan view inline items', () => {
  it('puts step items in their row and plan-level items in one callout, and leaves other plans out', () => {
    render(<><PlanNeedsCallout runId="a" /><div className="row-s1"><StepNeeds runId="a" stageId="s1" /></div><div className="row-s9"><StepNeeds runId="a" stageId="s9" /></div></>);
    const callout = [...host.querySelectorAll('.plan-needs .need-inline')].map((row) => row.querySelector('.need-inline-text')?.textContent);
    expect(callout).toEqual(['Two workers want src/api.ts', 'Which port should the API listen on?']);
    expect([...host.querySelectorAll('.row-s1 .need-inline')].map((row) => row.querySelector('.need-inline-text')?.textContent)).toEqual(['Shall I also migrate the tests?']);
    // Plan b's failed step is another plan's: pill and drawer only.
    expect(host.querySelector('.row-s9 .need-inline')).toBeNull();
    expect(host.textContent).not.toContain('Step s9');
  });
});
