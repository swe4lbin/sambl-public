// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { loadTerminals } from './terminals-lazy';
import { OrchView } from './OrchView';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';
import type { Stage } from './pipeline-model';
import type { Brief } from './briefs-model';
import type { Check } from './checks-model';
import type { StageAttempt } from './wire/snapshot';
import { compactDuration, doneFold, doneSummary, focusStep, graphColumns, planDone, stepsWaitingOnYou, stepTimes, tileMark } from './pipeline-graph';
import { FOLLOW_QUIET_MS, followOffset, mayFollow } from './plan-follow';
import { summaryParts } from './PlanDoneOverview';
import { FULL_GRAPH_KEY } from './PlanGraphArea';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(() => Promise.reject(new Error('no snapshot'))),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: vi.fn(),
}));
vi.mock('./PaneView', () => ({ PaneView: ({ id }: { id: string }) => <div data-terminal-pane={id}>Session output for {id}</div> }));

/*
 * The Plan view follows the current step (plan-follow.ts, PlanGraphArea.tsx):
 * the focus step (pipeline-graph focusStep), the "N done" fold before it, the
 * automatic scroll that never fights the user and the Current step button;
 * and a done plan's compact overview (PlanDoneOverview.tsx) with its compact
 * Steps rows.
 */

const base: Stage = { id: 's', kind: 'implementor', title: 'Step', spec: '', status: 'queued', done: 0, total: 0, owner: '', accepted: true };
const step = (id: string, patch: Partial<Stage> = {}): Stage => ({ ...base, id, title: `Step ${id}`, ...patch });
const T0 = Date.UTC(2026, 9, 18, 12);
const attempt = (id: string, stage: string, startMin: number, endMin: number | null, patch: Partial<StageAttempt> = {}): StageAttempt => ({
  id, number: 1, run_id: 'run-1', stage_id: stage, status: endMin === null ? 'running' : 'succeeded',
  started_at: String(T0 + startMin * 60_000), finished_at: endMin === null ? undefined : String(T0 + endMin * 60_000), ...patch,
} as StageAttempt);
const check = (id: string, stage: string, status: Check['status'], minute: number, purpose: Check['purpose'] = 'attempt'): Check => ({
  id, run_id: 'run-1', stage_id: stage, status, purpose, commands: [{ command: 'npm test', dir: 'C:/repo' }], timeout_secs: 600,
  log_path: 'C:/logs/' + id, started_by: 'agent', started_at: String(T0 + minute * 60_000),
} as Check);
const brief = (id: string, stage: string, extra: Partial<Brief> = {}): Brief => ({
  id, run_id: 'run-1', stage_id: stage, from: 'agent-b', to: 'user', urgency: 'blocking', title: `Question ${id}`, answer_spec: 'choice',
  status: 'open', source: 'journal', created_at: String(Date.now()), updated_at: String(Date.now()),
  blocks: [{ type: 'choice', options: [{ id: 'a', label: 'A' }] }], ...extra,
});

describe('focus step', () => {
  const plan = [step('a', { status: 'done' }), step('b', { status: 'running' }), step('c', { status: 'running' }), step('d', { status: 'failed' }), step('e'), step('f', { accepted: false })];

  it('is the first step waiting on you, else the first failed, else the earliest running, else the next queued', () => {
    expect(focusStep(plan)).toBe('f');
    expect(focusStep(plan, new Set(['c']))).toBe('c');
    const approved = plan.map((stage) => ({ ...stage, accepted: true }));
    expect(focusStep(approved)).toBe('d');
    expect(focusStep(approved.map((stage) => (stage.status === 'failed' ? { ...stage, status: 'blocked' as const } : stage)))).toBe('d');
    const noFailure = approved.filter((stage) => stage.id !== 'd');
    expect(focusStep(noFailure)).toBe('b');
    expect(focusStep(noFailure.map((stage) => (stage.status === 'running' ? { ...stage, status: 'done' as const } : stage)))).toBe('e');
    // A finished step waiting on nobody is never the focus, and a done or empty plan has none.
    expect(focusStep(noFailure, new Set(['a']))).toBe('b');
    expect(focusStep([step('a', { status: 'done' }), step('b', { status: 'skipped' })])).toBeNull();
    expect(focusStep([])).toBeNull();
  });

  it('waits on you for open briefs to the user and workers whose question waits', () => {
    const briefs = [brief('b1', 'c'), brief('b2', 'e', { status: 'answered' }), brief('b3', 'e', { to: 'orchestrator' }), brief('b4', 'x'), brief('b5', 'd', { run_id: 'run-2' })];
    expect([...stepsWaitingOnYou(['a', 'b', 'c', 'd', 'e'], briefs, 'run-1', [{ stageId: 'b', needsYou: true }, { stageId: 'e', needsYou: false }, { stageId: null, needsYou: true }])].sort()).toEqual(['b', 'c']);
  });

  it('knows a done plan: every step approved and done or skipped', () => {
    expect(planDone([step('a', { status: 'done' }), step('b', { status: 'skipped' })])).toBe(true);
    expect(planDone([step('a', { status: 'done' }), step('b', { status: 'failed' })])).toBe(false);
    expect(planDone([step('a', { status: 'done', accepted: false })])).toBe(false);
    expect(planDone([])).toBe(false);
  });
});

describe('done fold', () => {
  const done = (id: string, patch: Partial<Stage> = {}) => step(id, { status: 'done', ...patch });

  it('folds more than three finished steps before the focus step, keeping the last one in view', () => {
    const columns = graphColumns([done('a'), done('b'), done('c'), done('d'), done('e'), step('f', { status: 'running' }), step('g')]);
    const fold = doneFold(columns, 'f')!;
    expect(fold.stages.map((stage) => stage.id)).toEqual(['a', 'b', 'c', 'd']);
    expect([fold.from, fold.to]).toEqual([0, 4]);
    // Three finished steps stay as they are; so does a plan without a focus step.
    expect(doneFold(graphColumns([done('a'), done('b'), done('c'), step('d', { status: 'running' })]), 'd')).toBeNull();
    expect(doneFold(columns, null)).toBeNull();
    expect(doneFold(columns, 'a')).toBeNull();
  });

  it('counts parallel steps, keeps the whole last column and stops at an unfinished step', () => {
    const grouped = graphColumns([done('a'), done('b'), done('c', { parallelGroup: 'g' }), done('d', { parallelGroup: 'g' }), step('e', { status: 'running' })]);
    expect(doneFold(grouped, 'e')?.stages.map((stage) => stage.id)).toEqual(['a', 'b']);
    // A failed step breaks the run: only the finished steps after it fold.
    const broken = graphColumns([done('a'), step('b', { status: 'failed' }), done('c'), done('d'), done('e'), done('f', { status: 'skipped' }), step('g', { status: 'running' })]);
    expect(doneFold(broken, 'g')?.stages.map((stage) => stage.id)).toEqual(['c', 'd', 'e']);
    // A single step never folds alone.
    expect(doneFold(graphColumns([done('a'), done('b', { parallelGroup: 'g' }), done('c', { parallelGroup: 'g' }), done('d', { parallelGroup: 'g' }), step('e')]), 'e')).toBeNull();
  });
});

describe('no-fight rule and scroll offsets', () => {
  it('follows only when the pointer is away and the user has not scrolled for FOLLOW_QUIET_MS', () => {
    expect(mayFollow({ pointerInside: false, userScrolledAt: null }, 1000)).toBe(true);
    expect(mayFollow({ pointerInside: true, userScrolledAt: null }, 1000)).toBe(false);
    expect(mayFollow({ pointerInside: false, userScrolledAt: 1000 }, 1000 + FOLLOW_QUIET_MS - 1)).toBe(false);
    expect(mayFollow({ pointerInside: false, userScrolledAt: 1000 }, 1000 + FOLLOW_QUIET_MS)).toBe(true);
  });

  it('scrolls the step before the focus to the leading edge, or as little as possible for the list', () => {
    const view = { offset: 0, size: 600, max: 2000 };
    // In view (with its lead): nothing moves.
    expect(followOffset(view, { start: 300, size: 168 }, { start: 100, size: 168 }, 'start')).toBeNull();
    // Off to the right: the lead lands at the left edge (minus the pad).
    expect(followOffset(view, { start: 1500, size: 168 }, { start: 1320, size: 168 }, 'start', 12)).toBe(1308);
    // Off to the left.
    expect(followOffset({ ...view, offset: 1000 }, { start: 400, size: 168 }, { start: 220, size: 168 }, 'start', 12)).toBe(208);
    // Clamped to the scroll range.
    expect(followOffset(view, { start: 2550, size: 168 }, { start: 2370, size: 168 }, 'start', 12)).toBe(2000);
    // Nearest (the Steps list): below the view scrolls just enough to show it.
    expect(followOffset({ offset: 0, size: 400, max: 2000 }, { start: 700, size: 28 }, null, 'nearest', 0)).toBe(328);
    expect(followOffset({ offset: 500, size: 400, max: 2000 }, { start: 200, size: 28 }, null, 'nearest', 0)).toBe(200);
  });
});

describe('done summary', () => {
  const stages = [step('a', { status: 'done' }), step('b', { status: 'done', parallelGroup: 'g' }), step('c', { status: 'done', parallelGroup: 'g' }), step('d', { status: 'skipped' }), step('v', { status: 'done', autoAdded: true })];
  const attempts = [attempt('1', 'a', 0, 30), attempt('2', 'b', 32, 50, { status: 'failed' }), attempt('3', 'b', 52, 90), attempt('4', 'c', 32, 70), attempt('5', 'v', 95, 192), attempt('x', 'a', 0, 900, { run_id: 'run-2' })];

  it('counts steps, wall time from first start to last finish, attempts, checks and the Verify plan result', () => {
    const checks = [check('c1', 'a', 'pass', 20), check('c2', 'b', 'fail', 45), check('c3', 'b', 'timeout', 60), check('c4', 'b', 'pass', 80), check('c5', 'c', 'cancelled', 60), check('c6', 'v', 'fail', 120, 'final-verification'), check('c7', 'v', 'pass', 180, 'final-verification')];
    const summary = doneSummary(stages, attempts, checks, 'run-1', T0 + 999 * 60_000);
    expect(summary).toEqual({ done: 4, skipped: 1, total: 5, wallMs: 192 * 60_000, attempts: 5, checksPassed: 3, checksFailed: 3, verify: 'passed' });
    expect(summaryParts(summary, 'landed').map((part) => part.text)).toEqual(['4/5 steps · 1 skipped', '3h 12m', '5 worker attempts', 'checks 3 passed', '3 failed', 'Verify plan passed', 'Landed']);
    expect(summaryParts({ ...summary, checksPassed: 0, checksFailed: 0, verify: null, wallMs: null, attempts: 1, skipped: 0 }, 'ready').map((part) => part.text)).toEqual(['4/5 steps', '1 worker attempt', 'Not landed']);
    // Without a Verify plan check the step's own state says it.
    expect(doneSummary(stages, attempts, [], 'run-1', 0).verify).toBe('passed');
    expect(doneSummary(stages.map((stage) => (stage.autoAdded ? { ...stage, status: 'skipped' as const } : stage)), attempts, [], 'run-1', 0).verify).toBe('skipped');
    expect(doneSummary(stages.filter((stage) => !stage.autoAdded), attempts, [], 'run-1', 0).verify).toBeNull();
  });

  it('times a step over its attempts and marks a tile red when its latest check failed', () => {
    expect(stepTimes(attempts, 'run-1', 'b', 0)).toEqual({ attempts: 2, ms: 58 * 60_000 });
    expect(stepTimes(attempts, 'run-1', 'd', 0)).toEqual({ attempts: 0, ms: null });
    expect(stepTimes([attempt('r', 'e', 0, null)], 'run-1', 'e', T0 + 5 * 60_000)).toEqual({ attempts: 1, ms: 5 * 60_000 });
    expect(tileMark(step('a', { status: 'done' }), [{ tick: 'fail' }, { tick: 'pass' }])).toBe('done');
    expect(tileMark(step('a', { status: 'done' }), [{ tick: 'pass' }, { tick: 'fail' }])).toBe('fail');
    expect(tileMark(step('a', { status: 'skipped' }), [])).toBe('skipped');
    expect([compactDuration(40_000), compactDuration(45 * 60_000), compactDuration(3 * 3_600_000), compactDuration(50 * 3_600_000)]).toEqual(['40s', '45m', '3h', '2d 2h']);
  });
});

/* ---- The Plan view: fold, follow, Current step, done overview ---- */

const NODE_W = 180;
const VIEW_W = 600;
let host: HTMLDivElement;
let root: Root;
const restore: (() => void)[] = [];

/** jsdom has no layout: graph nodes sit NODE_W apart in a VIEW_W wide scroller whose scrollLeft we keep. */
function fakeLayout() {
  const proto = HTMLElement.prototype;
  const rect = Object.getOwnPropertyDescriptor(Element.prototype, 'getBoundingClientRect')!;
  const keep = (name: string) => { const d = Object.getOwnPropertyDescriptor(proto, name) ?? Object.getOwnPropertyDescriptor(Element.prototype, name); restore.push(() => { if (d) Object.defineProperty(Element.prototype, name, d); delete (proto as unknown as Record<string, unknown>)[name]; }); };
  for (const name of ['scrollLeft', 'clientWidth', 'scrollWidth']) keep(name);
  const nodes = (el: Element) => [...(el.closest('.plan-graph-scroll')?.querySelectorAll('.gpipe .gnode:not(.gadd)') ?? [])];
  Object.defineProperty(proto, 'scrollLeft', { configurable: true, get() { return (this as { _left?: number })._left ?? 0; }, set(value: number) { (this as { _left?: number })._left = value; } });
  Object.defineProperty(proto, 'clientWidth', { configurable: true, get() { return (this as HTMLElement).classList.contains('plan-graph-scroll') ? VIEW_W : 0; } });
  Object.defineProperty(proto, 'scrollWidth', { configurable: true, get() { return (this as HTMLElement).classList.contains('plan-graph-scroll') ? nodes((this as HTMLElement).firstElementChild ?? this).length * NODE_W + 40 : 0; } });
  Element.prototype.getBoundingClientRect = function (this: Element) {
    if (this.classList.contains('gnode')) {
      const scroller = this.closest<HTMLElement>('.plan-graph-scroll');
      const at = nodes(this).indexOf(this);
      const left = 20 + at * NODE_W - (scroller?.scrollLeft ?? 0);
      return { left, right: left + 168, width: 168, top: 0, bottom: 50, height: 50, x: left, y: 0, toJSON() {} } as DOMRect;
    }
    return { left: 0, right: this.classList.contains('plan-graph-scroll') ? VIEW_W : 0, width: this.classList.contains('plan-graph-scroll') ? VIEW_W : 0, top: 0, bottom: 0, height: 0, x: 0, y: 0, toJSON() {} } as DOMRect;
  };
  restore.push(() => Object.defineProperty(Element.prototype, 'getBoundingClientRect', rect));
  // Reduced motion: the scroll is instant (and the narrow-window query stays false).
  const media = window.matchMedia;
  window.matchMedia = ((query: string) => ({ matches: query.includes('reduce'), media: query, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {}, onchange: null, dispatchEvent: () => false })) as typeof window.matchMedia;
  restore.push(() => { window.matchMedia = media; });
}

const longPlan = (): Stage[] => [
  ...['a', 'b', 'c', 'd', 'e', 'f', 'g'].map((id) => step(id, { status: 'done' })),
  step('h', { status: 'running' }),
  ...['i', 'j', 'k', 'l', 'm'].map((id) => step(id)),
];

function setPlan(stages: Stage[], extra: Record<string, unknown> = {}) {
  const core = new PanePoolCore();
  core.register('orch', 'run-1', 'orchestrator · claude');
  usePool.setState({
    core, runId: 'run-1', conn: 'live', view: 'orch', messages: [], stageStatusErrors: {}, paneMeta: {}, handles: {},
    paneOutputAt: {}, attention: [], briefs: [], checks: [], briefPending: {}, briefErrors: {}, briefOutcome: {}, briefDesk: {},
    orchestratorPaneId: 'orch', orchestratorSpawnPending: false, orchestratorSpawnError: null, orchViewPaneId: null, focusStageId: null,
    agents: [{ id: 'orch-agent', pane_id: 'orch', run_id: 'run-1', profile: 'orchestrator' }],
    attempts: [],
    runs: [{ id: 'run-1', title: 'Long plan', root: 'C:/repo', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS }, branches: [{ repo: 'repo', plan_branch: 'sambl/plan/run-1', base_branch: 'main', forked_from: 'abc', worktree: 'C:/wt/run-1' }] }],
    stages, planSettingsOpen: false, planSettingsErrors: {},
    stageEdit: vi.fn(), stageStatus: vi.fn(), stageAccept: vi.fn(), stageRemove: vi.fn(), goHome: vi.fn(),
    ...extra,
  });
}

beforeAll(() => loadTerminals());
beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  window.localStorage.clear();
  fakeLayout();
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  while (restore.length) restore.pop()!();
  vi.useRealTimers();
});
afterAll(() => { window.localStorage.clear(); });

const render = () => act(() => root.render(<OrchView />));
const q = <T extends Element = HTMLElement>(selector: string) => host.querySelector<T>(selector);
const scroller = () => q('.plan-graph-scroll')!;
const nodeIds = () => [...host.querySelectorAll('.gpipe .gnode:not(.gadd)')].map((el) => el.getAttribute('data-fold') ? `fold:${el.getAttribute('data-fold')}` : el.getAttribute('data-step'));
const click = (el: Element) => act(() => { el.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
const press = (el: Element, key: string) => act(() => { el.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })); });
const fire = (el: Element, type: string) => act(() => { el.dispatchEvent(new Event(type, { bubbles: false })); });

describe('plan view: following the current step', () => {
  it('folds the finished steps before the focus into one "N done" node that unfolds on click', () => {
    setPlan(longPlan());
    render();
    expect(nodeIds()).toEqual(['fold:6', 'g', 'h', 'i', 'j', 'k', 'l', 'm']);
    const fold = q('.gfold')!;
    expect(fold.textContent).toContain('6 done');
    expect(fold.querySelector('.prog-n')?.textContent).toBe('7/13');
    // The peek hooks ride on the folded node too.
    expect(fold.getAttribute('data-step')).toBe('f');
    expect(fold.hasAttribute('data-peek')).toBe(true);
    expect(fold.getAttribute('aria-label')).toContain('Steps 1 to 6');
    act(() => fold.focus());
    click(fold);
    expect(nodeIds()).toEqual(['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'k', 'l', 'm']);
    // Focus moves to the first unfolded step.
    expect(document.activeElement?.getAttribute('data-step')).toBe('a');
  });

  it('H walking into the fold unfolds it and keeps the keyboard on the step', () => {
    setPlan(longPlan());
    render();
    const g = q('.gnode[data-step="g"]')!;
    act(() => g.focus());
    // The running step h is selected: H selects g, the last step left in view, then f inside the fold.
    press(g, 'h');
    expect(q('.gnode[data-step="g"]')?.getAttribute('aria-current')).toBe('true');
    expect(nodeIds()[0]).toBe('fold:6');
    press(q('.gnode[data-step="g"]')!, 'h');
    expect(nodeIds()).toContain('a');
    expect(q('.gnode[data-step="f"]')?.getAttribute('aria-current')).toBe('true');
    expect(document.activeElement?.getAttribute('data-step')).toBe('f');
  });

  // a done, b failed (no fold), c-l queued, the unapproved step `last` waits on you: the focus is far right.
  const farPlan = (last = 'm'): Stage[] => [step('a', { status: 'done' }), step('b', { status: 'failed' }), ...'cdefghijklm'.split('').map((id) => step(id, { accepted: id !== last }))];
  const leftOf = (id: string) => 20 + nodeIds().indexOf(id) * NODE_W;
  const maxLeft = () => nodeIds().length * NODE_W + 40 - VIEW_W;

  it('scrolls the graph to the focus step with one finished step before it when the view opens', () => {
    setPlan(farPlan());
    render();
    // The node before the focus (l) at the left edge, clamped to the scroll range.
    expect(scroller().scrollLeft).toBe(Math.min(leftOf('l') - 12, maxLeft()));
    expect(scroller().scrollLeft).toBe(1780);
    expect(q('.plan-follow-btn')).toBeNull();
    // A focus change follows too (instant under reduced motion): the step before j lands at the edge.
    act(() => usePool.setState({ stages: farPlan('j') }));
    expect(scroller().scrollLeft).toBe(leftOf('i') - 12);
  });

  it('never fights the user: no automatic scroll under the pointer or within 10 s of their scroll; the Current step button and . bring it back', () => {
    vi.useFakeTimers({ toFake: ['Date'] });
    vi.setSystemTime(T0);
    setPlan(farPlan('m'));
    render();
    const el = scroller();
    expect(el.scrollLeft).toBe(1780);
    // The user scrolls back to the start: the focus step is off screen, so the button shows.
    vi.setSystemTime(T0 + 1_000);
    el.scrollLeft = 0;
    fire(el, 'scroll');
    expect(q('.plan-follow-btn')?.textContent).toContain('Current step');
    // The focus moves within 10 s of that scroll: the graph stays put.
    vi.setSystemTime(T0 + 5_000);
    act(() => usePool.setState({ stages: farPlan('l') }));
    expect(el.scrollLeft).toBe(0);
    // With the pointer over the graph, even later, it stays put too.
    vi.setSystemTime(T0 + 20_000);
    fire(el, 'pointerenter');
    act(() => usePool.setState({ stages: farPlan('k') }));
    expect(el.scrollLeft).toBe(0);
    // Pointer gone and quiet for 10 s: the next focus change follows.
    fire(el, 'pointerleave');
    act(() => usePool.setState({ stages: farPlan('j') }));
    expect(el.scrollLeft).toBe(leftOf('i') - 12);
    expect(q('.plan-follow-btn')).toBeNull();

    // The button (and the period key) scroll right after a user scroll.
    vi.setSystemTime(T0 + 30_000);
    el.scrollLeft = 0;
    fire(el, 'scroll');
    click(q('.plan-follow-btn')!);
    expect(el.scrollLeft).toBe(leftOf('i') - 12);
    vi.setSystemTime(T0 + 31_000);
    el.scrollLeft = 0;
    fire(el, 'scroll');
    press(q('.orch-head')!, '.');
    expect(el.scrollLeft).toBe(leftOf('i') - 12);
  });
});

describe('plan view: a done plan', () => {
  const donePlan = (): Stage[] => [step('a', { status: 'done' }), step('b', { status: 'done', parallelGroup: 'g' }), step('c', { status: 'done', parallelGroup: 'g' }), step('d', { status: 'skipped' }), step('v', { status: 'done', autoAdded: true, title: 'Verify plan' })];
  const doneExtra = () => ({
    attempts: [attempt('1', 'a', 0, 30), attempt('2', 'b', 32, 50, { status: 'failed' }), attempt('3', 'b', 52, 90), attempt('4', 'c', 32, 70), attempt('5', 'v', 95, 120)],
    checks: [check('c1', 'a', 'pass', 20), check('c2', 'c', 'fail', 60), check('c3', 'v', 'pass', 118, 'final-verification')],
  });

  it('shows a one-line summary and a wrapping map of step tiles; a tile selects its step', () => {
    setPlan(donePlan(), doneExtra());
    render();
    expect(q('.plan-graph')?.getAttribute('data-mode')).toBe('overview');
    expect(q('.gpipe')).toBeNull();
    expect([...host.querySelectorAll('.gdone-sum > span')].map((el) => el.textContent)).toEqual(['4/5 steps · 1 skipped', '2h', '5 worker attempts', 'checks 2 passed', '1 failed', 'Verify plan passed', 'Not landed']);
    const tiles = [...host.querySelectorAll<HTMLElement>('.gtile')];
    expect(tiles.map((tile) => `${tile.textContent}:${tile.dataset.mark}`)).toEqual(['1:done', '2:done', '3:fail', '4:skipped', '5:done']);
    // Parallel steps stack in one column; tiles carry the peek hooks.
    expect([...q('.gdone-col.group')!.querySelectorAll('.gtile')].map((tile) => tile.getAttribute('data-step'))).toEqual(['b', 'c']);
    expect(tiles.every((tile) => tile.hasAttribute('data-peek') && tile.dataset.step)).toBe(true);
    expect(tiles[1].getAttribute('title')).toBe('Step 2: Step b · Done · 58m · 2 attempts');
    click(tiles[3]);
    expect(q('.plan-tabs [aria-selected="true"]')?.textContent).toBe('Step');
    expect(q('.step-panel')?.getAttribute('data-step')).toBe('d');
    expect(q('.gtile[data-step="d"]')?.classList.contains('sel')).toBe(true);
    // No Current step button for a done plan.
    expect(q('.plan-follow-btn')).toBeNull();
  });

  it('says Landed once every changed repo landed', () => {
    setPlan(donePlan(), doneExtra());
    act(() => usePool.setState({ runs: usePool.getState().runs.map((run) => ({ ...run, branches: run.branches!.map((branch) => ({ ...branch, landed: { at: String(T0), from: 'abc', to: 'def' } })) })) }));
    render();
    expect(q('.gdone-sum [data-part="land"]')?.textContent).toBe('Landed');
  });

  it('Full graph brings the normal graph back and is remembered per plan', () => {
    setPlan(donePlan(), doneExtra());
    render();
    click(q('.gdone-full')!);
    expect(q('.plan-graph')?.getAttribute('data-mode')).toBe('graph');
    expect(nodeIds()).toEqual(['a', 'b', 'c', 'd', 'v']);
    expect(JSON.parse(window.localStorage.getItem(FULL_GRAPH_KEY)!)).toEqual({ 'run-1': true });
    // Remembered after a remount; Overview goes back.
    act(() => root.unmount());
    root = createRoot(host);
    render();
    expect(q('.plan-graph')?.getAttribute('data-mode')).toBe('graph');
    click(q('.plan-graph-mode')!);
    expect(q('.plan-graph')?.getAttribute('data-mode')).toBe('overview');
    expect(JSON.parse(window.localStorage.getItem(FULL_GRAPH_KEY)!)).toEqual({});
  });
});
