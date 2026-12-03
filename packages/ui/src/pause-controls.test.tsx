// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
// @ts-expect-error Node types are intentionally absent from the browser bundle.
import { readFileSync } from 'node:fs';
import { act, type ReactNode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { OrchView } from './OrchView';
import { Overview } from './Overview';
import { Sidebar } from './Sidebar';
import { Palette } from './Palette';
import { App } from './App';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';
import { DEFAULT_PLAN_SETTINGS, type RunSummary } from './runs-model';
import type { Stage } from './pipeline-model';
import type { StageAttempt } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  // Refreshes fail quietly, so the fixture below stays the store.
  fetchSnapshot: vi.fn(() => Promise.reject(new Error('no snapshot'))),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: vi.fn(),
}));
vi.mock('./PaneView', () => ({ PaneView: ({ id }: { id: string }) => <div data-terminal-pane={id} /> }));
import { postCmd } from './daemon';

const T0 = Date.now() - 30 * 60_000;
const ms = (offset: number) => String(T0 + offset);
const plan = (id: string, extra: Partial<RunSummary> = {}): RunSummary => ({
  id, title: `Plan ${id}`, root: 'C:/repo', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS }, ...extra,
});
const step = (id: string, status: Stage['status'], extra: Partial<Stage> = {}): Stage => ({
  id, kind: 'implementor', title: `Step ${id}`, spec: '', status, done: 0, total: 0, owner: 'omp', accepted: true, ...extra,
});
const attempt = (id: string, runId: string, stageId: string, extra: Partial<StageAttempt> = {}): StageAttempt => ({
  id, number: 1, run_id: runId, stage_id: stageId, status: 'running', agent_id: `agent-${id}`, started_at: ms(0), ...extra,
});

let host: HTMLDivElement;
let root: Root;

function fixture(paused: { a?: boolean; b?: boolean } = {}) {
  const core = new PanePoolCore();
  usePool.setState({
    core, handles: {}, paneMeta: {}, agents: [], messages: [], attention: [], closedPanes: [],
    runId: 'a', view: 'orch', conn: 'live', connReason: null, paletteOpen: false, sideOpen: false, needsOpen: false,
    orchestratorPaneId: null, orchestratorSpawnPending: false, orchestratorSpawnError: null, commandError: null,
    planSettingsOpen: false, planSettingsErrors: {}, stageStatusErrors: {}, focusStageId: null,
    archivePlanError: null, archivingPlanIds: [], workspaceError: null,
    pauseErrors: {}, pausePending: {}, inflight: {},
    runs: [plan('a', { paused: !!paused.a, pausedAt: paused.a ? ms(10) : null }), plan('b', { paused: !!paused.b, pausedAt: paused.b ? ms(10) : null })],
    runStages: {
      a: [step('a1', 'running'), step('a2', 'running'), step('a3', 'queued'), step('a4', 'failed')],
      b: [step('b1', 'running'), step('b2', 'queued')],
    },
    attempts: [
      attempt('t1', 'a', 'a1'),
      attempt('t2', 'a', 'a2', { status: 'created' }),
      attempt('t3', 'a', 'a4', { status: 'failed', exit_reason: 'tests failed', finished_at: ms(5) }),
      attempt('t4', 'b', 'b1'),
    ],
  });
  usePool.setState({ stages: usePool.getState().runStages.a });
}

const render = (node: ReactNode) => act(() => root.render(node));
const q = <T extends Element = HTMLElement>(selector: string, scope: ParentNode = host) => scope.querySelector<T>(selector);
const click = (element: Element | null | undefined) => {
  if (!element) throw new Error('missing element');
  act(() => { element.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
};
const key = (element: Element, value: string) => act(() => { element.dispatchEvent(new KeyboardEvent('keydown', { key: value, bubbles: true, cancelable: true })); });
const byText = (label: string, scope: ParentNode = host) => [...scope.querySelectorAll<HTMLButtonElement>('button')].find((item) => item.textContent?.trim() === label);
const flush = () => act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
const pauseCalls = () => vi.mocked(postCmd).mock.calls.map(([, params]) => params).filter((params) => (params as { kind: string }).kind === 'run-set-paused');
const setPaused = (runId: string, paused: boolean) => usePool.setState((s) => ({ runs: s.runs.map((run) => run.id === runId ? { ...run, paused, pausedAt: paused ? ms(10) : null } : run) }));

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  window.localStorage.clear();
  window.matchMedia = vi.fn().mockImplementation((query: string) => ({ matches: false, media: query, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  fixture();
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('Plan header pause control', () => {
  it('pauses with the run-set-paused command and reads Resume while paused', async () => {
    render(<OrchView />);
    const pause = q<HTMLButtonElement>('.pause-btn')!;
    expect(pause.textContent).toBe('Pause');
    expect(pause.getAttribute('aria-label')).toBe('Pause Plan a');
    // It sits beside the settings gear.
    expect(pause.closest('.pause-control')?.nextElementSibling?.classList.contains('orch-settings-gear')).toBe(true);
    click(pause);
    await flush();
    expect(pauseCalls()).toEqual([{ kind: 'run-set-paused', run_id: 'a', paused: true, stop_workers: false, by: 'user' }]);

    act(() => setPaused('a', true));
    expect(q('.pause-btn')!.textContent).toBe('Resume');
    expect(q('.orch-status')!.getAttribute('data-status')).toBe('failed');
    click(q('.pause-btn'));
    await flush();
    expect(pauseCalls().at(-1)).toEqual({ kind: 'run-set-paused', run_id: 'a', paused: false, stop_workers: false, by: 'user' });
  });

  it('shows Paused as the plan status when nothing needs the human', () => {
    usePool.setState((s) => ({ runStages: { ...s.runStages, a: s.runStages.a.slice(0, 3) } }));
    usePool.setState({ stages: usePool.getState().runStages.a });
    setPaused('a', true);
    render(<OrchView />);
    const status = q('.orch-head .orch-status')!;
    expect(status.getAttribute('data-status')).toBe('paused');
    expect(status.textContent).toBe('Paused');
  });

  it('asks before stopping workers, with the number that will stop', async () => {
    render(<OrchView />);
    const more = q<HTMLButtonElement>('.pause-more')!;
    expect(more.getAttribute('aria-haspopup')).toBe('menu');
    key(more, 'ArrowDown');
    const item = q<HTMLButtonElement>('.pause-menu [role="menuitem"]')!;
    expect(item.textContent).toBe('Pause now (stop running workers)');
    expect(document.activeElement).toBe(item);
    click(item);
    const dialog = q('.pause-confirm[role="alertdialog"]')!;
    expect(dialog.textContent).toContain('Stop 2 running workers?');
    // Focus lands on Cancel; Escape backs out without pausing.
    expect(document.activeElement?.textContent).toBe('Cancel');
    key(dialog, 'Escape');
    expect(q('.pause-confirm')).toBeNull();
    expect(document.activeElement).toBe(more);
    expect(pauseCalls()).toHaveLength(0);

    click(more);
    click(q('.pause-menu [role="menuitem"]'));
    click(byText('Stop 2 running workers', q('.pause-confirm')!));
    await flush();
    expect(pauseCalls()).toEqual([{ kind: 'run-set-paused', run_id: 'a', paused: true, stop_workers: true, by: 'user' }]);
    expect(q('.pause-confirm')).toBeNull();
  });

  it('counts only launched, active workers of this plan', () => {
    usePool.setState((s) => ({ attempts: s.attempts.map((item) => item.id === 't2' ? { ...item, agent_id: null } : item) }));
    render(<OrchView />);
    click(q('.pause-more'));
    click(q('.pause-menu [role="menuitem"]'));
    expect(q('.pause-confirm')!.textContent).toContain('Stop 1 running worker?');
  });

  it('shows its error beside the control, and only there', async () => {
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('unknown run a'));
    render(<><OrchView /><Sidebar /></>);
    click(q('.pause-btn'));
    await flush();
    const error = q('.orch-head .pause-error[role="alert"]')!;
    expect(error.textContent).toContain('Could not pause: unknown run a');
    expect(q('.side .pause-error')).toBeNull();
    click(q('.pause-error-dismiss', error));
    expect(q('.orch-head .pause-error')).toBeNull();
  });
});

describe('paused plan panel', () => {
  it('shows a calm, text-only notice while paused; Resume stays in the header', async () => {
    render(<OrchView />);
    expect(q('.plan-paused-notice')).toBeNull();
    act(() => setPaused('a', true));
    const notice = q('.plan-panel .plan-paused-notice[role="status"]')!;
    expect(notice.textContent).toContain('Paused. Running steps finish, nothing new starts.');
    // The notice sits at the top of the panel, above the steps.
    expect(notice.compareDocumentPosition(q('.plan-panel-scroll')!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    // One Resume in the view: the header control, not a second one in the notice.
    expect(notice.querySelector('button')).toBeNull();
    const resumes = [...document.querySelectorAll('main.orch button')].filter((b) => b.textContent === 'Resume');
    expect(resumes).toHaveLength(1);
    expect(resumes[0].classList.contains('pause-btn')).toBe(true);
    click(resumes[0]);
    await flush();
    expect(pauseCalls()).toEqual([{ kind: 'run-set-paused', run_id: 'a', paused: false, stop_workers: false, by: 'user' }]);
  });

  it('wraps the notice instead of truncating it in the narrow plan panel', () => {
    const css = readFileSync('src/plan-view.css', 'utf8') as string;
    const rule = css.match(/\.plan-paused-text\s*\{([^}]*)\}/)?.[1] ?? '';
    expect(rule).toContain('overflow-wrap');
    expect(rule).not.toMatch(/nowrap|ellipsis/);
  });

  it('says workers stopped after a stop-workers pause', () => {
    setPaused('a', true);
    usePool.setState((s) => ({
      attempts: s.attempts.map((item) => item.id === 't1' ? { ...item, status: 'cancelled', finished_at: ms(11) } : item),
      runStages: { ...s.runStages, a: s.runStages.a.map((item) => item.id === 'a1' ? { ...item, status: 'queued' } : item) },
    }));
    usePool.setState({ stages: usePool.getState().runStages.a });
    render(<OrchView />);
    expect(q('.plan-paused-notice')!.textContent).toContain('Paused, workers stopped.');
    // The interrupted step reads as such, never as failed: on its graph node and in the Step tab.
    const node = q('.gnode[data-step="a1"]')!;
    expect(node.classList.contains('interrupted')).toBe(true);
    expect(node.getAttribute('aria-label')).toContain('Interrupted, will resume');
    act(() => usePool.setState({ focusStageId: 'a1' }));
    expect(q('.step-panel[data-step="a1"] .sp-state')!.textContent).toContain('Interrupted, will resume');
  });

  it('disables Start and Retry with a tooltip while paused', () => {
    const stageStatus = vi.fn();
    usePool.setState({ stageStatus });
    setPaused('a', true);
    render(<OrchView />);
    // The Step tab's actions of a queued (a3) and a failed (a4) step.
    for (const [stageId, label] of [['a3', 'Start'], ['a4', 'Retry']] as const) {
      act(() => usePool.setState({ focusStageId: stageId }));
      const button = byText(label, q(`.step-panel[data-step="${stageId}"] .sp-step-actions`)!)!;
      expect(button.getAttribute('aria-disabled')).toBe('true');
      expect(button.title).toBe('The plan is paused. Resume it to start steps.');
      click(button);
    }
    expect(stageStatus).not.toHaveBeenCalled();

    act(() => setPaused('a', false));
    act(() => usePool.setState({ focusStageId: 'a3' }));
    const live = byText('Start', q('.step-panel[data-step="a3"] .sp-step-actions')!)!;
    expect(live.hasAttribute('aria-disabled')).toBe(false);
    click(live);
    expect(stageStatus).toHaveBeenCalledWith('a3', 'running');
  });
});

describe('Overview rows', () => {
  it('show the Paused state with Resume', () => {
    usePool.setState((s) => ({ runStages: { ...s.runStages, a: s.runStages.a.slice(0, 3) }, view: 'home' }));
    usePool.setState({ stages: usePool.getState().runStages.a });
    setPaused('a', true);
    render(<Overview />);
    const row = q('.ov-row[data-plan="a"]')!;
    expect(row.getAttribute('data-status')).toBe('paused');
    expect(q('.plan-mark', row)!.getAttribute('data-mark')).toBe('paused');
    expect(q('.plan-mark', row)!.getAttribute('aria-label')).toBe('Paused');
    expect(q('.ov-doing', row)!.textContent).toBe('Paused, finishing Step a1 +1 more');
    expect(q('.ov-pause', row)!.getAttribute('aria-label')).toBe('Resume Plan a');
    expect(q('.ov-pause', q('.ov-row[data-plan="b"]')!)!.getAttribute('aria-label')).toBe('Pause Plan b');
  });

  it('pauses and resumes from the row without opening the plan, errors beside it', async () => {
    usePool.setState({ view: 'home' });
    render(<Overview />);
    click(q('.ov-row[data-plan="b"] .ov-pause'));
    await flush();
    expect(pauseCalls()).toEqual([{ kind: 'run-set-paused', run_id: 'b', paused: true, stop_workers: false, by: 'user' }]);
    expect(usePool.getState().view).toBe('home');

    vi.mocked(postCmd).mockRejectedValueOnce(new Error('daemon busy'));
    click(q('.ov-row[data-plan="a"] .ov-pause'));
    await flush();
    expect(q('.ov-row[data-plan="a"] .pause-error[role="alert"]')!.textContent).toContain('Could not pause: daemon busy');
    expect(q('.ov-row[data-plan="b"] .pause-error')).toBeNull();
  });
});

describe('Sidebar', () => {
  it('shows the paused mark instead of the status mark on paused rows', () => {
    setPaused('b', true);
    render(<Sidebar />);
    const rowA = q('.plan-row[data-plan="a"]')!;
    const rowB = q('.plan-row[data-plan="b"]')!;
    expect(q('.plan-mark', rowA)!.getAttribute('data-mark')).not.toBe('paused');
    expect(q('.plan-mark', rowB)!.getAttribute('data-mark')).toBe('paused');
    expect(q('.plan-mark', rowB)!.getAttribute('aria-label')).toBe('Paused');
  });

  it('pauses and resumes from the row actions, errors beside the row', async () => {
    setPaused('b', true);
    render(<Sidebar />);
    click(q('button[aria-label="Pause plan Plan a"]'));
    await flush();
    expect(pauseCalls().at(-1)).toMatchObject({ run_id: 'a', paused: true });
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('resume refused'));
    click(q('button[aria-label="Resume plan Plan b"]'));
    await flush();
    const slot = q('.plan-row[data-plan="b"]')!.parentElement!;
    expect(q('.pause-error[role="alert"]', slot)!.textContent).toContain('Could not resume: resume refused');
    expect(q('.pause-error', q('.plan-row[data-plan="a"]')!.parentElement!)).toBeNull();
  });
});

describe('Palette', () => {
  const rows = () => [...host.querySelectorAll('.pal-list .row .t')].map((el) => el.textContent);

  it('offers Pause plan for the current plan, Resume plan once paused', async () => {
    render(<Palette />);
    act(() => usePool.getState().setPalette(true));
    expect(rows()).toContain('Pause plan');
    expect(rows()).not.toContain('Resume plan');
    click([...host.querySelectorAll('.pal-list .row')].find((row) => row.textContent?.startsWith('Pause plan')));
    await flush();
    expect(pauseCalls()).toEqual([{ kind: 'run-set-paused', run_id: 'a', paused: true, stop_workers: false, by: 'user' }]);

    act(() => setPaused('a', true));
    act(() => usePool.getState().setPalette(true));
    expect(rows()).toContain('Resume plan');
    expect(rows()).not.toContain('Pause plan');
  });

  it('shows a failed palette pause outside the Plan view', async () => {
    vi.mocked(postCmd).mockImplementation(async (_base, params) => {
      if ((params as { kind: string }).kind === 'run-set-paused') throw new Error('plan is archived');
      return {};
    });
    usePool.setState({ view: 'work' });
    render(<App />);
    act(() => usePool.getState().setPalette(true));
    click([...host.querySelectorAll('.pal-list .row')].find((row) => row.textContent?.startsWith('Pause plan')));
    await flush();
    const banner = q('.main > .command-error.pause-error[role="alert"]')!;
    expect(banner.textContent).toContain('Could not pause: plan is archived');
  });
});

describe('demo mode', () => {
  it('simulates pause, stop workers and resume locally', () => {
    usePool.setState({ conn: 'demo' });
    const state = usePool.getState();
    state.pausePlan('a', { stopWorkers: true });
    const after = usePool.getState();
    expect(postCmd).not.toHaveBeenCalled();
    expect(after.runs.find((run) => run.id === 'a')?.paused).toBe(true);
    expect(after.attempts.filter((item) => item.run_id === 'a').map((item) => item.status)).toEqual(['cancelled', 'cancelled', 'failed']);
    expect(after.stages.map((item) => item.status)).toEqual(['queued', 'queued', 'queued', 'failed']);
    // Plan b is untouched.
    expect(after.attempts.find((item) => item.id === 't4')?.status).toBe('running');
    after.resumePlan('a');
    expect(usePool.getState().runs.find((run) => run.id === 'a')?.paused).toBe(false);
  });

  it('asks to connect when offline', () => {
    usePool.setState({ conn: 'offline' });
    usePool.getState().pausePlan('a', { source: 'sidebar' });
    expect(usePool.getState().pauseErrors.a).toEqual({ message: 'Connect to the daemon to pause plans', source: 'sidebar', paused: true });
  });
});
