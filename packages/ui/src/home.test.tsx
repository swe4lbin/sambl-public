// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act, useEffect } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { loadTerminals } from './terminals-lazy';
import { App } from './App';
import { PanePoolCore } from './pool-core';
import { usePool, type TermHandle } from './store';
import { postCmd } from './daemon';
import { DEFAULT_PLAN_SETTINGS, type RunSummary } from './runs-model';
import type { Stage } from './pipeline-model';
import type { PlanRepoBranch, Snapshot } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  // The snapshot never lands: the fixture below is the store.
  fetchSnapshot: vi.fn(() => new Promise(() => {})),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: vi.fn(),
}));

// Terminal lifecycle probe: any remount of a worker terminal shows up here.
const paneLife = vi.hoisted(() => ({ mounts: 0, unmounts: 0 }));
vi.mock('./PaneView', () => ({
  PaneView: ({ title }: { title: string }) => {
    useEffect(() => {
      paneLife.mounts += 1;
      return () => { paneLife.unmounts += 1; };
    }, []);
    return <div className="pane-probe">{title}</div>;
  },
}));
vi.mock('./OrchView', () => ({ OrchView: () => <div className="orch-probe" /> }));

const initialView = usePool.getState().view;

let host: HTMLDivElement;
let root: Root;

const T0 = Date.now() - 60 * 60_000;
const ms = (offset: number) => String(T0 + offset);
const plan = (id: string, title: string, root: string, extra: Partial<RunSummary> = {}): RunSummary => ({
  id, title, root, attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS, ...extra,
});
const stage = (id: string, title: string, status: Stage['status'], extra: Partial<Stage> = {}): Stage => ({
  id, kind: 'implementor', title, spec: '', status, done: 0, total: 0, owner: 'omp', accepted: true, ...extra,
});
const branch = (extra: Partial<PlanRepoBranch> = {}): PlanRepoBranch => ({
  repo: '', base_branch: 'main', forked_from: 'f0', plan_branch: 'sambl/plan/x', worktree: 'C:/wt', ...extra,
});
const handle = (): TermHandle => ({ focus: vi.fn(), serialize: () => '', readVisible: () => '', refit: vi.fn(), dispose: vi.fn() });
type Message = Snapshot['messages'][number];
const message = (id: string, runId: string, offset: number, extra: Partial<Message> = {}): Message => ({
  id, run_id: runId, from: 'worker', to: 'orchestrator', message_type: 'message', subject: `Note ${id}`, body: '', created_at: ms(offset), ...extra,
});

function fixture() {
  const core = new PanePoolCore();
  core.register('a-worker', 'a', 'claude · parser');
  core.register('a-shell', 'a', 'terminal · 2');
  core.register('c-orch', 'c', 'orchestrator · omp');
  core.register('c-worker', 'c', 'omp · schema');
  usePool.setState({
    core,
    conn: 'live',
    view: 'home',
    homeFrom: 'orch',
    runId: 'a',
    sessionId: null,
    sideOpen: false,
    openGroups: {},
    seen: { baseline: Date.now(), marks: {} },
    homeTab: 'plans',
    paletteOpen: false,
    settingsOpen: false,
    workspaceOpen: false,
    needsOpen: false,
    planSettingsOpen: false,
    terminalFilter: 'all',
    maximizedId: null,
    closedPanes: [],
    focusStageId: null, stepViewId: null,
    stageStatusErrors: {},
    orchestratorPaneId: null,
    orchestratorSpawnPending: false,
    handles: { 'c-orch': handle() },
    attention: [],
    agents: [
      { id: 'ag-a', profile: 'claude', run_id: 'a', pane_id: 'a-worker' },
      { id: 'ag-sh', profile: 'shell', run_id: 'a', pane_id: 'a-shell' },
      { id: 'ag-c-orch', profile: 'orchestrator · omp', run_id: 'c', pane_id: 'c-orch' },
      { id: 'ag-c', profile: 'omp', run_id: 'c', pane_id: 'c-worker' },
    ],
    paneOutputAt: { 'a-worker': Date.now() },
    paneMeta: {
      'a-worker': { kind: 'agent', lifecycle: 'live' },
      'a-shell': { kind: 'terminal', lifecycle: 'live' },
      'c-orch': { kind: 'agent', lifecycle: 'live' },
      'c-worker': { kind: 'agent', lifecycle: 'live' },
    },
    runs: [
      plan('a', 'Parser rewrite', 'C:/work/app'),
      plan('b', 'Docs refresh', 'C:/work/app'),
      plan('c', 'Schema migration', 'C:/work/api'),
      plan('old', 'Old plan', 'C:/work/api', { archived: true }),
      plan('hidden', 'Hidden plan', 'C:/work/gone', { workspaceArchived: true }),
      plan('a-sub', 'Parser docs', 'C:/work/app', { parent: 'a' }),
    ],
    sessions: [{ id: 's1', title: 'Fix flaky test', root: 'C:/work/app', agentCli: 'claude', mode: 'worktree', state: 'open', cwd: 'C:/work/s1', branch: 'sambl/s1', archived: false }],
    stages: [],
    runStages: {
      a: [
        stage('a1', 'Tokenizer', 'done'),
        stage('a2', 'Parse expressions', 'running', { done: 3, total: 8 }),
        stage('a3', 'Wire the CLI', 'failed'),
        stage('a4', 'Benchmarks', 'queued'),
      ],
      b: [stage('b1', 'Outline docs', 'done'), stage('b2', 'Write the guide', 'queued', { accepted: false })],
      c: [stage('c1', 'Add columns', 'running', { done: 1, total: 4 })],
      'a-sub': [stage('d1', 'Draft', 'queued')],
      old: [stage('o1', 'Old step', 'failed')],
      hidden: [stage('h1', 'Hidden step', 'queued', { accepted: false })],
    },
    attempts: [
      { id: 'att-a2', number: 1, run_id: 'a', stage_id: 'a2', agent_id: 'ag-a', status: 'running', started_at: ms(10_000), heartbeat_at: ms(50_000) },
      { id: 'att-a3', number: 1, run_id: 'a', stage_id: 'a3', status: 'failed', started_at: ms(1_000), finished_at: ms(40_000), exit_reason: 'cargo test failed' },
      { id: 'att-c1', number: 1, run_id: 'c', stage_id: 'c1', agent_id: 'ag-c', status: 'running', started_at: ms(20_000) },
    ],
    messages: [
      message('q1', 'c', 45_000, { from: 'ag-c', message_type: 'question', subject: 'Worker question', body: 'Keep the legacy column?', attempt_id: 'att-c1', stage_id: 'c1' }),
    ],
  });
  // The selected plan reads its live list.
  usePool.setState({ stages: usePool.getState().runStages.a });
}

function render(node = <App />) {
  act(() => root.render(node));
}
const click = (element: Element | null | undefined) => {
  if (!element) throw new Error('missing element');
  act(() => (element as HTMLElement).dispatchEvent(new MouseEvent('click', { bubbles: true })));
};

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  paneLife.mounts = 0;
  paneLife.unmounts = 0;
  fixture();
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.restoreAllMocks();
});

// The terminals chunk (Board, PaneView) loads on demand; preload it so renders stay synchronous.
beforeAll(() => loadTerminals());

const key = (init: KeyboardEventInit) => act(() => { window.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init })); });
const overview = () => host.querySelector('.hc-home[data-open]');
const rowIds = () => [...host.querySelectorAll('.hc-home .ov-plans .ov-row')].map((row) => row.getAttribute('data-plan') ?? row.getAttribute('data-session'));
const cardIds = () => [...host.querySelectorAll('.hc-home .ov-needs .ov-need')].map((card) => card.getAttribute('data-card'));
const wsToggle = (label: string) => [...host.querySelectorAll<HTMLButtonElement>('.hc-home .ov-ws-toggle')].find((button) => button.querySelector('.t')?.textContent === label);
const tabs = (scope: string) => [...host.querySelectorAll(`${scope} [role="tab"]`)].map((tab) => `${tab.textContent}${tab.getAttribute('aria-selected') === 'true' ? '*' : ''}`);
const flush = async () => { for (let i = 0; i < 5; i += 1) await act(async () => { await Promise.resolve(); }); };

describe('the Overview: the sidebar widened', () => {
  it('is where the app opens: Sessions, then the workspaces in sidebar order, plans and subplans as rows', () => {
    expect(initialView).toBe('home');
    render();
    expect(overview()).not.toBeNull();
    expect(host.querySelector('.hc-home .ov-lbl')?.textContent).toContain('Needs you');
    expect(host.querySelector('.hc-home .ov-lbl-n')?.textContent).toBe('3');
    // As in the sidebar: every workspace is open, says its size and counts its needs; a session sits in its workspace.
    expect([...host.querySelectorAll('.hc-home .ov-ws-toggle')].map((ws) => `${ws.querySelector('.t')!.textContent}:${ws.getAttribute('aria-expanded')}`)).toEqual(['app:true', 'api:true']);
    expect([...host.querySelectorAll('.hc-home .ov-ws-n')].map((n) => n.textContent)).toEqual(['· 3 plans · 1 session', '· 1 plan']);
    expect(host.querySelector('.hc-home .ov-ws[data-ws="root:c:/work/api"] .ov-ws-need')?.textContent).toBe('1 needs you');
    expect(rowIds()).toEqual(['a', 'a-sub', 'b', 's1', 'c']);
    expect(host.querySelector('.ov-row[data-plan="a-sub"]')?.classList.contains('sub')).toBe(true);
    const a = host.querySelector('.ov-row[data-plan="a"]')!;
    expect(a.querySelector('.plan-count')?.textContent).toBe('1/5');
    // The needs-you count sits by the title.
    expect(a.querySelector('.ov-name .badge.need')?.textContent).toBe('1');
    // Steps: one segment per step, its worker's pane on it; Now names the step that waits on the user, with why and how long.
    expect([...a.querySelectorAll('.ov-segs .ms')].map((seg) => `${seg.getAttribute('data-step')}:${seg.className.replace('ms ', '')}:${seg.getAttribute('data-pane') ?? '-'}`))
      .toEqual(['a1:done:-', 'a2:running:a-worker', 'a3:failed now:-', 'a4:queued:-']);
    const now = a.querySelector('.ov-now')!;
    expect(now.classList.contains('need')).toBe(true);
    expect(now.querySelector('.n')?.textContent).toBe('3');
    expect(a.querySelector('.ov-doing')?.textContent).toBe('Wire the CLI');
    expect(now.querySelector('.nm')?.textContent).toMatch(/^failed \d+m$/);
    expect(now.querySelector('.plus')?.textContent).toBe('+1');
    expect(a.querySelector('.ov-agents')?.textContent).toBe('1');
    expect(host.querySelector('.ov-row[data-plan="b"] .ov-agents')?.textContent).toBe('–');
    expect(a.querySelector('.ov-when')?.textContent).toMatch(/^\d+m$/);
    expect(host.querySelector('.ov-row[data-plan="b"] .ov-doing')?.textContent).toBe('1 step to approve');
    // c's worker asks: its running step waits on the user, with its worker's pane for the peek.
    const c = host.querySelector('.ov-row[data-plan="c"] .ov-now')!;
    expect(c.classList.contains('need')).toBe(true);
    expect(c.getAttribute('data-pane')).toBe('c-worker');
    expect(c.querySelector('.ov-doing')?.textContent).toBe('Add columns');
    expect(c.querySelector('.nm')?.textContent).toMatch(/^asks \d+m$/);
    expect(host.querySelector('.ov-row[data-plan="c"] .ms[data-step="c1"]')?.className).toBe('ms needs now');
    expect(host.querySelector('.ov-row[data-session="s1"]')?.getAttribute('data-state')).toBe('idle');
    // Archived plans wait behind the fold.
    const fold = host.querySelector<HTMLButtonElement>('.ov-ws[data-ws="root:c:/work/api"] .ov-fold')!;
    expect(fold.textContent).toBe('›1 archived');
    click(fold);
    expect(rowIds()).toEqual(['a', 'a-sub', 'b', 's1', 'c', 'old']);
    expect(host.querySelector('.ov-row[data-plan="old"]')?.classList.contains('archived')).toBe(true);
    expect(host.textContent).not.toContain('Hidden plan');
    expect(host.querySelector('.attnq, .attn, .hc-grid')).toBeNull();
  });

  it('shares expanded workspaces with the sidebar and keeps them across reloads', () => {
    act(() => usePool.setState({ openGroups: {} }));
    render();
    const sideApi = () => [...host.querySelectorAll<HTMLButtonElement>('.side .ws-group .ws')].find((ws) => ws.textContent?.includes('api'))!;
    expect(sideApi().getAttribute('aria-expanded')).toBe('true');
    click(wsToggle('api'));
    expect(sideApi().getAttribute('aria-expanded')).toBe('false');
    click(wsToggle('app'));
    expect(wsToggle('app')!.getAttribute('aria-expanded')).toBe('false');
    click(wsToggle('api'));
    expect(sideApi().getAttribute('aria-expanded')).toBe('true');
    expect(usePool.getState().openGroups).toEqual({ 'root:c:/work/api': true, 'root:c:/work/app': false });
    expect(JSON.parse(localStorage.getItem('sambl:open-groups')!)).toEqual({ 'root:c:/work/api': true, 'root:c:/work/app': false });
  });

  it('opens a plan, a subplan or a session from its row at once; Pause stays on the Overview', () => {
    render();
    click(host.querySelector('.ov-row[data-plan="a-sub"] .ov-main'));
    expect(usePool.getState()).toMatchObject({ view: 'orch', runId: 'a-sub' });
    expect(overview()).toBeNull();
    act(() => usePool.getState().goHome());
    click(host.querySelector('.ov-row[data-session="s1"] .ov-main'));
    expect(usePool.getState()).toMatchObject({ view: 'session', sessionId: 's1' });
    act(() => usePool.getState().goHome());
    click(host.querySelector('.ov-row[data-plan="b"] .ov-pause'));
    expect(vi.mocked(postCmd).mock.calls.map(([, params]) => params)).toContainEqual(expect.objectContaining({ kind: 'run-set-paused', run_id: 'b', paused: true }));
    expect(usePool.getState().view).toBe('home');
  });

  it('keeps the Plan view and terminals mounted underneath while it opens and closes', () => {
    act(() => usePool.setState({ view: 'work' }));
    render();
    const mounted = paneLife.mounts;
    act(() => usePool.getState().goHome());
    key({ key: 'Escape' });
    act(() => usePool.getState().goHome());
    key({ key: 'Escape' });
    expect(usePool.getState().view).toBe('work');
    expect(paneLife.unmounts).toBe(0);
    expect(paneLife.mounts).toBe(mounted);
  });
});

describe('plan rows: last contact and keep pin', () => {
  it('show a muted contact hint (kind in its tooltip) and pin kept plans', () => {
    act(() => usePool.setState((s) => ({
      runs: s.runs.map((run) => run.id === 'a' ? { ...run, kept: true, contactRecorded: true, lastUserContact: { at: String(Date.now() - 3 * 86_400_000), kind: 'chat' as const } }
        : run.id === 'b' ? { ...run, lastUserContact: { at: String(Date.now() - 20 * 86_400_000), kind: 'brief_answer' as const, backfilled: true } }
        : run.id === 'c' ? { ...run, contactRecorded: true }
        : run),
    })));
    render();
    const hint = (id: string) => host.querySelector(`.ov-row[data-plan="${id}"] .ov-name .contact-hint`)!;
    expect(hint('a').textContent).toBe('talked 3d ago');
    expect(hint('a').getAttribute('title')).toMatch(/^Last contact: chat, /);
    expect(hint('b').textContent).toBe('backfilled 20d ago');
    expect(hint('b').getAttribute('title')).toContain('brief answer');
    expect(hint('c').textContent).toBe('no recorded contact');
    expect(hint('c').getAttribute('data-contact')).toBe('never');
    expect(hint('a-sub').getAttribute('data-contact')).toBe('unknown');
    expect(host.querySelector('.ov-row[data-plan="a"] .pin-mark')?.getAttribute('title')).toContain('Kept');
    expect(host.querySelector('.ov-row[data-plan="b"] .pin-mark')).toBeNull();
  });
});

describe('needs-you rows', () => {
  it('show one row per plan that needs the user, most urgent first, with the need and its own action', async () => {
    render();
    // c's worker asks (blocking), a's step failed, b's step waits for approval.
    expect(cardIds()).toEqual(['c', 'a', 'b']);
    // A row: the mark, a grey kind, the need, its plan and workspace, one action, the age.
    const c = host.querySelector('.ov-need[data-card="c"]')!;
    expect(c.querySelector('.ov-need-kind')?.textContent).toBe('Question');
    expect(c.querySelector('.ov-need-t')?.textContent).toBe('Keep the legacy column?');
    expect(c.querySelector('.ov-need-s')?.textContent).toBe('Schema migration · api');
    expect(c.querySelector('.ov-need-age')?.textContent).toMatch(/^\d+m$/);
    // Every need wears the amber need mark; its words say how urgent it is, a failure is the red mark.
    expect(c.querySelector('.ov-need-row > :first-child')?.getAttribute('data-mark')).toBe('need');
    expect(c.querySelector('.ov-need-row > :first-child')?.getAttribute('aria-label')).toBe('Blocking');
    const a = host.querySelector('.ov-need[data-card="a"]')!;
    expect(a.querySelector('.ov-need-row > :first-child')?.getAttribute('data-mark')).toBe('failed');
    expect(a.querySelector('.ov-need-row > :first-child')?.getAttribute('aria-label')).toBe('Failed');
    expect(a.querySelector('.ov-need-kind')?.textContent).toBe('Failed');
    expect(a.querySelector('.ov-need-t')?.textContent).toBe('Wire the CLI: cargo test failed');
    expect([...a.querySelectorAll('.ov-need-acts button')].map((button) => button.textContent)).toEqual(['Retry']);
    expect(a.querySelector('.ov-need-more')).toBeNull();
    const b = host.querySelector('.ov-need[data-card="b"]')!;
    expect(b.querySelector('.ov-need-kind')?.textContent).toBe('Approve 1 step');
    click([...b.querySelectorAll('button')].find((button) => button.textContent === 'Approve'));
    await flush();
    expect(vi.mocked(postCmd).mock.calls.map(([, params]) => params)).toContainEqual(expect.objectContaining({ kind: 'plan-accept-proposed', run_id: 'b', stage_id: 'b2' }));
    expect(usePool.getState().view).toBe('home');
    // A second need folds into "+1", which opens the drawer on that plan alone; the title goes to the plan.
    act(() => usePool.setState((s) => ({ messages: [...s.messages, message('q3', 'a', 55_000, { from: 'ag-a', message_type: 'question', subject: 'Which parser?', body: 'Which parser?', attempt_id: 'att-a2', stage_id: 'a2' })] })));
    const more = host.querySelector<HTMLButtonElement>('.ov-need[data-card="a"] .ov-need-more')!;
    expect(more.textContent).toBe('+1');
    click(more);
    expect(usePool.getState()).toMatchObject({ needsOpen: true, needsRunFilter: 'a' });
    act(() => usePool.getState().setNeedsOpen(false));
    click(host.querySelector('.ov-need[data-card="c"] .ov-need-t'));
    expect(usePool.getState()).toMatchObject({ view: 'orch', runId: 'c' });
  });

  it('keep their order while the Overview stays open', () => {
    render();
    expect(cardIds()).toEqual(['c', 'a', 'b']);
    // A blocking question in b would sort it first, but not under the cursor.
    act(() => usePool.setState((s) => ({ messages: [...s.messages, message('q2', 'b', 50_000, { from: 'ag-b', message_type: 'question', subject: 'Which docs?', body: 'Which docs?' })] })));
    expect(cardIds()).toEqual(['c', 'a', 'b']);
    key({ key: 'Escape' });
    act(() => usePool.getState().goHome());
    expect(cardIds()[0]).not.toBe('a');
  });

  it('offer the done and quiet plans of a workspace for archiving, checked, and archive the checked ones', () => {
    act(() => usePool.setState((s) => ({
      conn: 'demo',
      messages: [],
      runStages: { ...s.runStages, a: [stage('a1', 'Tokenizer', 'done')], 'a-sub': [stage('d1', 'Draft', 'done')], b: [stage('b1', 'Outline docs', 'done')] },
      stages: [stage('a1', 'Tokenizer', 'done')],
      runs: s.runs.map((run) => run.id === 'b' ? { ...run, branches: [branch()] } : run.id === 'a' ? { ...run, branches: [branch({ landed: { at: ms(1), from: 'x', to: 'y' } })] } : run),
    })));
    render();
    // a is done and landed; b waits to land, so it is not offered.
    // Tidy up is a quiet action in the workspace's header.
    const tidy = host.querySelector<HTMLButtonElement>('.ov-ws[data-ws="root:c:/work/app"] .ov-ws-h .ov-tidy')!;
    expect(tidy.textContent).toBe('Tidy up · 1 plan to archive');
    click(tidy);
    const panel = host.querySelector('.ov-tidy-panel')!;
    expect([...panel.querySelectorAll('li')].map((item) => item.textContent)).toEqual(['Parser rewritedone and landed']);
    click([...panel.querySelectorAll<HTMLButtonElement>('button')].find((button) => button.textContent === 'Archive 1'));
    expect(usePool.getState().runs.find((run) => run.id === 'a')?.archived).toBe(true);
  });

  it('archive the checked plans in one batch request when live, then show each plan archived or refused why', async () => {
    act(() => usePool.setState((s) => ({
      messages: [],
      runStages: { ...s.runStages, a: [stage('a1', 'Tokenizer', 'done')], 'a-sub': [stage('d1', 'Draft', 'done')], b: [stage('b1', 'Outline docs', 'done')] },
      stages: [stage('a1', 'Tokenizer', 'done')],
      runs: s.runs.map((run) => run.id === 'a' || run.id === 'b' ? { ...run, branches: [branch({ landed: { at: ms(1), from: 'x', to: 'y' } })] } : run),
    })));
    vi.mocked(postCmd).mockClear().mockImplementation(async (_base, params) => (params as { kind: string }).kind === 'runs-set-archived'
      ? { result: { seqs: [7], plans: [{ run_id: 'a' }, { run_id: 'b', refused: 'unknown run b' }] } }
      : {});
    render();
    click(host.querySelector('.ov-ws[data-ws="root:c:/work/app"] .ov-tidy'));
    const panel = host.querySelector('.ov-tidy-panel')!;
    click([...panel.querySelectorAll<HTMLButtonElement>('button')].find((button) => button.textContent === 'Archive 2'));
    await flush();
    const batches = vi.mocked(postCmd).mock.calls.filter(([, params]) => (params as { kind: string }).kind.includes('archived'));
    expect(batches).toEqual([['http://daemon.test', { kind: 'runs-set-archived', run_ids: ['a', 'b'], archived: true }]]);
    const results = host.querySelector('.ov-tidy-results')!;
    expect([...results.querySelectorAll('li')].map((item) => `${item.getAttribute('data-result')}:${item.textContent}`))
      .toEqual(['archived:Parser rewritearchived', 'refused:Docs refreshrefused: unknown run b']);
    click([...host.querySelectorAll<HTMLButtonElement>('.ov-tidy-panel button')].find((button) => button.textContent === 'Close'));
    expect(host.querySelector('.ov-tidy-results')).toBeNull();
  });

  it('never offer a kept plan for archiving', () => {
    act(() => usePool.setState((s) => ({
      messages: [],
      runStages: { ...s.runStages, a: [stage('a1', 'Tokenizer', 'done')], 'a-sub': [stage('d1', 'Draft', 'done')] },
      stages: [stage('a1', 'Tokenizer', 'done')],
      runs: s.runs.map((run) => run.id === 'a' ? { ...run, kept: true, branches: [branch({ landed: { at: ms(1), from: 'x', to: 'y' } })] } : run),
    })));
    render();
    expect(host.querySelector('.ov-ws[data-ws="root:c:/work/app"] .ov-tidy')).toBeNull();
  });

  it('are hidden when nothing needs the user; a plan ready to land and an unread reply get one', () => {
    act(() => usePool.setState((s) => ({
      messages: [],
      runStages: { ...s.runStages, a: [stage('a1', 'Tokenizer', 'done')], b: [stage('b1', 'Outline docs', 'done')], c: [stage('c1', 'Add columns', 'running')] },
      stages: [stage('a1', 'Tokenizer', 'done')],
    })));
    render();
    expect(host.querySelector('.ov-needs')).toBeNull();
    // b finished and its branch never landed; a finished and landed.
    act(() => usePool.setState((s) => ({
      runs: s.runs.map((run) => run.id === 'b' ? { ...run, branches: [branch()] } : run.id === 'a' ? { ...run, branches: [branch({ landed: { at: ms(1), from: 'x', to: 'y' } })] } : run),
    })));
    expect(cardIds()).toEqual(['b']);
    expect(host.querySelector('.ov-need[data-card="b"] .ov-need-kind')?.textContent).toBe('Ready to land');
    expect(host.querySelector('.ov-need[data-card="b"] .ov-need-t')?.textContent).toBe('Docs refresh');
    expect(host.querySelector('.ov-need[data-card="b"] .ov-need-s')?.textContent).toBe('All 1 steps done · app');
    expect(host.querySelector('.ov-row[data-plan="b"]')?.getAttribute('data-land')).toBe('ready');
    expect(host.querySelector('.ov-row[data-plan="b"] .ov-doing')?.textContent).toBe('Ready to land');
    // a landed with its subplan still queued, so it stays; once the subplan is done too it folds.
    act(() => usePool.setState((s) => ({ runStages: { ...s.runStages, 'a-sub': [stage('d1', 'Draft', 'done')] } })));
    expect(rowIds()).toEqual(['b', 's1', 'c']);
    const fold = host.querySelector<HTMLButtonElement>('.ov-ws[data-ws="root:c:/work/app"] .ov-fold')!;
    expect(fold.textContent).toBe('›1 done');
    click(fold);
    expect(rowIds()).toEqual(['b', 's1', 'a', 'a-sub', 'c']);
    expect(host.querySelector('.ov-row[data-plan="a"] .ov-doing')?.textContent).toBe('Landed');
    click([...host.querySelectorAll<HTMLButtonElement>('.ov-need[data-card="b"] .ov-need-acts button')].find((button) => button.textContent === 'Land'));
    expect(usePool.getState()).toMatchObject({ view: 'orch', runId: 'b', landDialogRunId: 'b' });

    // The session's agent replied: a quiet card until the user opens the session.
    act(() => usePool.getState().goHome());
    act(() => usePool.setState({ attention: [{ id: 'w-s1', kind: 'waiting', waiting: 'replied', runId: 's1', agentId: 'ag-s1', label: 'TL;DR: fixed the flaky test' }] }));
    // It came while the Overview was open: at the end, nothing moves.
    expect(cardIds()).toEqual(['b', 's1']);
    expect(host.querySelector('.ov-need[data-card="s1"]')?.getAttribute('data-reason')).toBe('replied');
    expect(host.querySelector('.ov-row[data-session="s1"] .ov-said')?.textContent).toBe('TL;DR: fixed the flaky test');
    expect(host.querySelector('.ov-row[data-session="s1"] .badge.replied')).not.toBeNull();
    click(host.querySelector('.ov-row[data-session="s1"] .ov-main'));
    act(() => usePool.getState().goHome());
    expect(cardIds()).toEqual(['b']);
  });
});

describe('keyboard', () => {
  const selectedRow = () => host.querySelector('.hc-home .ov-row.sel')?.getAttribute('data-plan') ?? host.querySelector('.hc-home .ov-row.sel')?.getAttribute('data-session') ?? null;
  const focusedStep = () => host.querySelector('.hc-home .ov-row.sel .ms.kf')?.getAttribute('data-step') ?? null;

  it('J/K move the row (the current plan first), H/L the step within it, Enter opens the plan or the step', () => {
    render();
    // The current plan's row is the keyboard's when the Overview opens; its needs-you row is the focused one.
    expect(selectedRow()).toBe('a');
    expect(host.querySelector('.ov-need.focus')?.getAttribute('data-card')).toBe('a');
    key({ key: 'j' });
    expect(selectedRow()).toBe('a-sub');
    key({ key: 'j' });
    key({ key: 'j' });
    expect(selectedRow()).toBe('s1');
    expect(host.querySelector('.ov-need.focus')).toBeNull();
    key({ key: 'k' });
    expect(selectedRow()).toBe('b');
    expect(host.querySelector('.ov-need.focus')?.getAttribute('data-card')).toBe('b');
    key({ key: 'k' });
    key({ key: 'k' });
    key({ key: 'k' });
    // The top holds.
    expect(selectedRow()).toBe('a');
    // H/L walk the steps; L from none takes the first, the ends hold, J/K leave the step.
    key({ key: 'l' });
    expect(focusedStep()).toBe('a1');
    key({ key: 'l' });
    key({ key: 'ArrowRight' });
    expect(focusedStep()).toBe('a3');
    expect(host.querySelector('.ov-row.sel .ov-now')?.classList.contains('kf')).toBe(true);
    key({ key: 'h' });
    expect(focusedStep()).toBe('a2');
    key({ key: 'h' });
    key({ key: 'h' });
    key({ key: 'h' });
    expect(focusedStep()).toBe('a1');
    key({ key: 'j' });
    expect(focusedStep()).toBeNull();
    key({ key: 'ArrowUp' });
    key({ key: 'h' });
    expect(focusedStep()).toBe('a4');
    // Enter on a step opens the plan with that step in its step view; on a row, the plan.
    key({ key: 'Enter' });
    expect(usePool.getState()).toMatchObject({ view: 'orch', runId: 'a', stepViewId: 'a4' });
    expect(overview()).toBeNull();
    act(() => usePool.getState().goHome());
    key({ key: 'j' });
    key({ key: 'j' });
    key({ key: 'j' });
    expect(selectedRow()).toBe('s1');
    key({ key: 'Enter' });
    expect(usePool.getState()).toMatchObject({ view: 'session', sessionId: 's1' });
  });

  it('a step click focuses it, a row keeps its keys off while typing or with the drawer open', () => {
    render();
    click(host.querySelector('.ov-row[data-plan="c"] .ms[data-step="c1"]'));
    expect(selectedRow()).toBe('c');
    expect(focusedStep()).toBe('c1');
    act(() => usePool.getState().setNeedsOpen(true));
    key({ key: 'j' });
    expect(selectedRow()).toBe('c');
    act(() => usePool.getState().setNeedsOpen(false));
    const input = document.createElement('input');
    host.append(input);
    act(() => { input.dispatchEvent(new KeyboardEvent('keydown', { key: 'j', bubbles: true, cancelable: true })); });
    expect(selectedRow()).toBe('c');
    input.remove();
  });

  it('1-3 answer on the focused needs-you row; N opens the new-plan dialog in the row\'s workspace', async () => {
    render();
    key({ key: 'j' });
    key({ key: 'j' });
    expect(host.querySelector('.ov-need.focus')?.getAttribute('data-card')).toBe('b');
    key({ key: '1' });
    await flush();
    expect(vi.mocked(postCmd).mock.calls.map(([, params]) => params)).toContainEqual(expect.objectContaining({ kind: 'plan-accept-proposed', run_id: 'b', stage_id: 'b2' }));
    expect(host.querySelector('form.pd-dialog')).toBeNull();
    key({ key: 'n' });
    const dialog = document.querySelector('form.pd-dialog');
    expect(dialog).not.toBeNull();
    expect(dialog?.textContent).toContain('app');
    // With the dialog open the row keys rest.
    key({ key: 'j' });
    expect(selectedRow()).toBe('b');
  });

  it('Z folds and unfolds done plans: the focused row\'s workspace, else every workspace', () => {
    act(() => usePool.setState((s) => ({
      messages: [],
      runStages: { ...s.runStages, a: [stage('a1', 'Tokenizer', 'done')], 'a-sub': [stage('d1', 'Draft', 'done')], c: [stage('c1', 'Add columns', 'done')] },
      stages: s.runStages.b,
      runId: 'b',
    })));
    render();
    expect(rowIds()).toEqual(['b', 's1']);
    expect([...host.querySelectorAll('.ov-fold')].map((fold) => `${fold.closest('.ov-ws')?.getAttribute('data-ws')}:${fold.textContent}`)).toEqual(['root:c:/work/app:›1 done', 'root:c:/work/api:›1 done · 1 archived']);
    expect(selectedRow()).toBe('b');
    key({ key: 'z' });
    expect(rowIds()).toEqual(['b', 's1', 'a', 'a-sub']);
    expect(host.querySelector('.ov-ws[data-ws="root:c:/work/app"] .ov-fold')?.getAttribute('aria-expanded')).toBe('true');
    key({ key: 'z' });
    expect(rowIds()).toEqual(['b', 's1']);
    // No row focused (the current plan is behind the fold): every workspace.
    act(() => usePool.setState((s) => ({ runId: 'old', stages: s.runStages.old })));
    render(<App key="again" />);
    expect(selectedRow()).toBeNull();
    key({ key: 'Z' });
    expect(rowIds()).toEqual(['b', 's1', 'a', 'a-sub', 'c', 'old']);
    // Unfolded, the current plan's row is the focused one, so Z now folds its workspace alone.
    expect(selectedRow()).toBe('old');
    key({ key: 'Z' });
    expect(rowIds()).toEqual(['b', 's1', 'a', 'a-sub']);
  });
});

describe('filters and sort', () => {
  it('count what the snapshot backs and show only those rows; Recent sorts by last activity', () => {
    render();
    // The filters are the header's quiet tabs, with their counts.
    const filters = () => tabs('.hc-head');
    expect(filters()).toEqual(['All plans*', 'Needs you3', 'Running2', 'Waiting', 'Done', 'Terminals']);
    click(host.querySelector('.hc-head [data-filter="needs"]'));
    expect(rowIds()).toEqual(['a', 'b', 'c']);
    expect(host.querySelector('.ov-fold')).toBeNull();
    click(host.querySelector('.hc-head [data-filter="running"]'));
    expect(rowIds()).toEqual(['a', 'c']);
    click(host.querySelector('.hc-head [data-filter="waiting"]'));
    expect(rowIds()).toEqual([]);
    expect(host.querySelector('.ov-empty')?.textContent).toBe('Nothing here under this filter.');
    // Done shows the done plans from behind the fold; from the Terminals tab a filter goes back to the plans.
    act(() => usePool.getState().setHomeTab('terminals'));
    click(host.querySelector('.hc-head [data-filter="done"]'));
    expect(usePool.getState().homeTab).toBe('plans');
    expect(rowIds()).toEqual([]);
    expect(filters()).toEqual(['All plans', 'Needs you3', 'Running2', 'Waiting', 'Done*', 'Terminals']);
    click(host.querySelector('.hc-head [data-filter="all"]'));
    // Display orders the rows: the plan tree, or most recent first.
    const display = host.querySelector<HTMLButtonElement>('.hc-head .ov-display-btn')!;
    click(display);
    expect(display.getAttribute('aria-expanded')).toBe('true');
    click(host.querySelector('.ov-display-pop [data-sort="recent"]'));
    expect(host.querySelector('.ov-plans')?.getAttribute('data-sort')).toBe('recent');
    expect(host.querySelector('.ov-display-pop')).toBeNull();
    // A fresh note in b puts it first; rows without a date keep their place after the dated ones.
    act(() => usePool.setState((s) => ({ messages: [...s.messages, message('n1', 'b', 58_000)] })));
    expect(rowIds()).toEqual(['b', 'a', 'a-sub', 's1', 'c']);
  });
});

describe('the "new" dot', () => {
  it('marks a plan with news since the user last opened it, and clears when it is opened', () => {
    act(() => usePool.setState({ seen: { baseline: T0 - 1, marks: { c: { at: Date.now() + 1, waiting: [] } } } }));
    render();
    // a and b have messages or attempts after the baseline; c was opened after its last news.
    expect(host.querySelector('.ov-row[data-plan="a"] .ov-new')).not.toBeNull();
    expect(host.querySelector('.ov-row[data-plan="c"] .ov-new')).toBeNull();
    // The orchestrator's new turn is news too, even without a message.
    act(() => usePool.setState({ attention: [{ id: 'w-c', kind: 'waiting', waiting: 'replied', runId: 'c', agentId: 'ag-c-orch', label: 'TL;DR: columns added' }] }));
    expect(host.querySelector('.ov-row[data-plan="c"] .ov-new')).not.toBeNull();
    expect(host.querySelector('.ov-row[data-plan="c"] .ov-said')?.textContent).toBe('TL;DR: columns added');
    click(host.querySelector('.ov-row[data-plan="a"] .ov-main'));
    act(() => usePool.getState().goHome());
    expect(host.querySelector('.ov-row[data-plan="a"] .ov-new')).toBeNull();
    expect(JSON.parse(localStorage.getItem('sambl:seen')!).marks.a.at).toBeGreaterThan(T0);
  });
});

describe('tabs and scope', () => {
  it('reads the plan filters and Terminals on the Overview and Plan | Terminals in a plan, Mod+1/Mod+2 within each', () => {
    render();
    expect(host.querySelector('.hc-head h1')?.textContent).toBe('Overview');
    expect(tabs('.hc-head')).toEqual(['All plans*', 'Needs you3', 'Running2', 'Waiting', 'Done', 'Terminals']);
    key({ key: '2', ctrlKey: true });
    expect(usePool.getState()).toMatchObject({ view: 'home', homeTab: 'terminals' });
    expect(tabs('.hc-head')).toEqual(['All plans', 'Needs you3', 'Running2', 'Waiting', 'Done', 'Terminals*']);
    key({ key: '1', ctrlKey: true });
    expect(usePool.getState()).toMatchObject({ view: 'home', homeTab: 'plans' });
    click(host.querySelector('.hc-head [data-tab="terminals"]'));
    expect(usePool.getState().homeTab).toBe('terminals');

    act(() => usePool.getState().selectRun('a', 'orch'));
    // In a plan the Terminals tab carries its count (v6).
    expect(tabs('.main > .top')).toEqual(['Plan*', 'Terminals2']);
    expect(host.querySelector('.main > .top [role="tab"]')?.getAttribute('title')).toBe('Plan · Parser rewrite (Ctrl+1)');
    key({ key: '2', ctrlKey: true });
    expect(usePool.getState().view).toBe('work');
    key({ key: '1', ctrlKey: true });
    expect(usePool.getState().view).toBe('orch');
  });

  it('opens on the board even from Terminals, and Esc or the button go back where the user was', () => {
    act(() => usePool.setState({ view: 'work' }));
    render();
    const toggle = () => host.querySelector<HTMLButtonElement>('.side .hc-ov')!;
    expect(toggle().getAttribute('aria-pressed')).toBe('false');
    key({ key: 'D', ctrlKey: true, shiftKey: true, code: 'KeyD' });
    expect(usePool.getState()).toMatchObject({ view: 'home', homeTab: 'plans' });
    // The sidebar stays beside the Overview; its Overview button reads pressed.
    expect(host.querySelector('.side')?.hasAttribute('inert')).toBe(false);
    const pressed = toggle();
    expect(pressed.getAttribute('aria-pressed')).toBe('true');
    expect(pressed.getAttribute('title')).toBe('Close overview · back to Parser rewrite terminals (Esc)');
    key({ key: 'Escape' });
    expect(usePool.getState().view).toBe('work');
    click(toggle());
    click(toggle());
    expect(usePool.getState().view).toBe('work');
    // From the Plan view, back to the Plan view.
    act(() => usePool.getState().setView('orch'));
    click(toggle());
    key({ key: 'Escape' });
    expect(usePool.getState().view).toBe('orch');
  });
});

describe('all terminals (unchanged)', () => {
  it('opens from the agents counter, groups panes by workspace and plan, opens a plan from its header and focuses a pane on click', () => {
    act(() => usePool.setState({ view: 'orch' }));
    render();
    const counter = host.querySelector<HTMLButtonElement>('.main > .top .hc-agents-pill')!;
    // Live agents: a's worker, c's orchestrator and worker (the shell is no agent), one letter glyph each.
    expect(counter.querySelectorAll('.ag')).toHaveLength(3);
    expect(counter.getAttribute('aria-label')).toContain('3 agents running');
    expect(counter.getAttribute('aria-label')).toContain('1 orchestrator · 2 workers · 0 session agents');
    click(counter);
    expect(usePool.getState()).toMatchObject({ view: 'home', homeTab: 'terminals' });
    const groups = [...host.querySelectorAll('.hc-terms .hc-tgroup')].map((group) => [group.getAttribute('data-group'), [...group.querySelectorAll('.tile')].map((tile) => tile.getAttribute('data-pane'))]);
    expect(groups).toEqual([['a', ['a-worker', 'a-shell']], ['c', ['c-orch', 'c-worker']]]);
    click(host.querySelector('.hc-tgroup[data-group="c"] .tile[data-pane="c-worker"]'));
    expect(usePool.getState().core.focusedId).toBe('c-worker');
    expect(usePool.getState().view).toBe('home');
    click(host.querySelector('.hc-tgroup[data-group="c"] .hc-tgroup-h'));
    expect(usePool.getState()).toMatchObject({ view: 'orch', runId: 'c' });
  });
});
