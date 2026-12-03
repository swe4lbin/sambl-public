// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { loadTerminals } from './terminals-lazy';
import { OrchView } from './OrchView';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';
import type { Stage } from './pipeline-model';
import type { Brief } from './briefs-model';
import type { Check } from './checks-model';
import { graphColumns, neighbourStep, nodeTone, stepCheckTicks, stepPanes } from './pipeline-graph';
import { wheelGraph } from './PlanGraphArea';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(() => Promise.reject(new Error('no snapshot'))),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: vi.fn(),
}));
vi.mock('./PaneView', () => ({ PaneView: ({ id }: { id: string }) => <div data-terminal-pane={id}>Session output for {id}</div> }));

/*
 * The Plan view's pipeline graph (PipelineGraph.tsx, pipeline-graph.ts): a
 * node per step with its check ticks and brief mark, parallel groups side by
 * side, the worker's pane on the node; clicking a node selects the step and
 * opens its terminal tab; H/L move between steps, Enter opens the terminal.
 */

const base: Stage = { id: 's', kind: 'implementor', title: 'Step', spec: '', status: 'queued', done: 0, total: 0, owner: '', accepted: true };
const step = (id: string, patch: Partial<Stage> = {}): Stage => ({ ...base, id, title: `Step ${id}`, ...patch });
const check = (id: string, stage: string, status: Check['status'], minutesAgo: number): Check => ({
  id, run_id: 'run-1', stage_id: stage, status, purpose: 'attempt', commands: [{ command: 'npm test', dir: 'C:/repo' }], timeout_secs: 600,
  log_path: 'C:/logs/' + id, started_by: 'agent-b', started_at: String(Date.now() - minutesAgo * 60_000),
} as Check);
const brief = (id: string, stage: string, extra: Partial<Brief> = {}): Brief => ({
  id, run_id: 'run-1', stage_id: stage, from: 'agent-b', to: 'user', urgency: 'blocking', title: `Keep the retry cap? (${id})`, answer_spec: 'choice',
  status: 'open', source: 'journal', created_at: String(Date.now() - 60_000), updated_at: String(Date.now() - 60_000),
  blocks: [{ type: 'choice', recommended: 'drop', options: [{ id: 'keep', label: 'Keep it' }, { id: 'drop', label: 'Drop it' }] }],
  ...extra,
});

let host: HTMLDivElement;
let root: Root;
const goHome = vi.fn();

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  goHome.mockReset();
  window.localStorage.clear();
  const core = new PanePoolCore();
  core.register('orch', 'run-1', 'orchestrator · claude');
  core.register('worker', 'run-1', 'claude · b');
  usePool.setState({
    core, runId: 'run-1', conn: 'live', view: 'orch', messages: [], stageStatusErrors: {}, paneMeta: { worker: { kind: 'agent', historicalKinds: ['agent'], lifecycle: 'live' } }, handles: {},
    paneOutputAt: {}, attention: [], briefs: [], checks: [], briefPending: {}, briefErrors: {}, briefOutcome: {}, briefDesk: {},
    orchestratorPaneId: 'orch', orchestratorSpawnPending: false, orchestratorSpawnError: null, orchViewPaneId: null, focusStageId: null,
    agents: [
      { id: 'orch-agent', pane_id: 'orch', run_id: 'run-1', profile: 'orchestrator' },
      { id: 'agent-b', pane_id: 'worker', run_id: 'run-1', profile: 'claude' },
    ],
    attempts: [
      { id: 'att-a', number: 1, run_id: 'run-1', stage_id: 'a', status: 'succeeded', started_at: String(Date.now() - 30 * 60_000), finished_at: String(Date.now() - 8 * 60_000) },
      { id: 'att-b', number: 1, run_id: 'run-1', stage_id: 'b', status: 'running', agent_id: 'agent-b', started_at: String(Date.now() - 5 * 60_000), heartbeat_at: String(Date.now()) },
    ],
    runs: [{ id: 'run-1', title: 'Graph plan', root: 'C:/repo', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS }, branches: [{ repo: 'repo', plan_branch: 'sambl/plan/run-1', base_branch: 'main', forked_from: 'abc', worktree: 'C:/wt/run-1' }] }],
    stages: [step('a', { status: 'done', done: 2, total: 2 }), step('b', { status: 'running', done: 3, total: 8, parallelGroup: 'ui' }), step('c', { parallelGroup: 'ui' }), step('d', { status: 'failed' }), step('e', { accepted: false })],
    planSettingsOpen: false, planSettingsErrors: {},
    stageEdit: vi.fn(), stageStatus: vi.fn(), stageAccept: vi.fn(), stageRemove: vi.fn(), goHome,
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

const render = () => act(() => root.render(<OrchView />));
const q = <T extends Element = HTMLElement>(selector: string) => host.querySelector<T>(selector);
const node = (id: string) => q(`.gnode[data-step="${id}"]`)!;
const click = (el: Element) => act(() => { el.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
const press = (el: Element, key: string) => act(() => { el.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })); });
const selectedTab = (scope: string) => q(`${scope} [role="tab"][aria-selected="true"]`)?.textContent;

beforeAll(() => loadTerminals());

describe('pipeline-graph model', () => {
  it('stacks adjacent steps of one parallel group in a column', () => {
    const columns = graphColumns([step('a'), step('b', { parallelGroup: 'ui' }), step('c', { parallelGroup: 'ui' }), step('d'), step('e', { parallelGroup: 'ui' })]);
    expect(columns.map((column) => `${column.group ?? '-'}:${column.stages.map((stage) => stage.id).join('')}`)).toEqual(['-:a', 'ui:bc', '-:d', 'ui:e']);
  });

  it('ticks a step with its checks, oldest first; cancelled and interrupted checks leave no mark', () => {
    const checks = [check('c3', 'b', 'running', 1), check('c1', 'b', 'fail', 20), check('c2', 'b', 'pass', 10), check('c4', 'b', 'cancelled', 5), check('c5', 'a', 'pass', 2), check('c6', 'b', 'timeout', 3)];
    expect(stepCheckTicks(checks, 'run-1', 'b').map((tick) => `${tick.id}:${tick.tick}`)).toEqual(['c1:fail', 'c2:pass', 'c6:fail', 'c3:run']);
    expect(stepCheckTicks(checks, 'run-2', 'b')).toEqual([]);
  });

  it('tones a step: proposed until approved, waiting while its worker starts, else its status', () => {
    expect(nodeTone(step('e', { accepted: false }), undefined)).toBe('proposed');
    expect(nodeTone(step('b', { status: 'running' }), { id: 'att', number: 1, run_id: 'run-1', stage_id: 'b', status: 'created' })).toBe('waiting');
    expect(nodeTone(step('b', { status: 'running' }), { id: 'att', number: 1, run_id: 'run-1', stage_id: 'b', status: 'running', agent_id: 'w' })).toBe('running');
    expect(nodeTone(step('d', { status: 'failed' }), undefined)).toBe('failed');
  });

  it('moves between steps with H/L, clamped at the ends, and maps worker rows to step panes', () => {
    const stages = [step('a'), step('b'), step('c')];
    expect(neighbourStep(stages, null, 1)).toBe('a');
    expect(neighbourStep(stages, null, -1)).toBe('c');
    expect(neighbourStep(stages, 'b', 1)).toBe('c');
    expect(neighbourStep(stages, 'c', 1)).toBe('c');
    expect(neighbourStep(stages, 'a', -1)).toBe('a');
    expect(stepPanes([
      { key: 'orch', role: 'orchestrator', title: 'Orchestrator', state: 'running', paneId: 'orch', stageId: null, needsYou: false },
      { key: 'p1', role: 'worker', title: '2 Step b', state: 'running', paneId: 'p1', stageId: 'b', needsYou: false },
      { key: 'att', role: 'worker', title: '3 Step c', state: 'starting', paneId: null, stageId: 'c', needsYou: false },
    ])).toEqual({ b: 'p1' });
  });
});

describe('pipeline graph', () => {
  it('draws a node per step with its tone, the parallel group side by side and the base branch at the end', () => {
    render();
    expect([...host.querySelectorAll('.gnode[data-step]')].map((el) => `${el.getAttribute('data-step')}:${el.getAttribute('data-tone')}`)).toEqual(['a:done', 'b:running', 'c:queued', 'd:failed', 'e:proposed']);
    // After the last step, before the base branch: Add step.
    expect(q('.gnode.gadd')?.textContent).toBe('+Add step');
    const group = q('.gcol.group[data-group="ui"]')!;
    expect([...group.querySelectorAll('.gnode')].map((el) => el.getAttribute('data-step'))).toEqual(['b', 'c']);
    expect(group.querySelector('.gmark')?.textContent).toBe('∥ ui');
    expect(q('.gland')?.textContent).toBe('main');
    expect(node('a').querySelector('.smark')?.getAttribute('data-mark')).toBe('done');
    expect(node('a').querySelector('.smark')?.getAttribute('aria-label')).toBe('Done');
    expect(node('e').classList.contains('needs')).toBe(true);
    // The worker's pane rides on its node (the peek hook); a step without one has no data-pane.
    expect(node('b').getAttribute('data-pane')).toBe('worker');
    expect(node('a').hasAttribute('data-pane')).toBe(false);
    expect(node('b').querySelector('.gt')?.textContent).toBe('5m');
  });

  it('shows check ticks from the plan checks: grey passed, red failed, accent running; a mark for an open brief', () => {
    usePool.setState({
      checks: [check('c1', 'a', 'pass', 20), check('c2', 'a', 'pass', 15), check('c3', 'b', 'fail', 4), check('c4', 'b', 'running', 1), check('c5', 'd', 'pass', 30)],
      briefs: [brief('brief-1', 'b'), brief('brief-2', 'b'), brief('brief-3', 'd', { status: 'answered' })],
    });
    render();
    const ticks = (id: string) => [...node(id).querySelectorAll('.tk')].map((el) => el.getAttribute('data-tick'));
    expect(ticks('a')).toEqual(['pass', 'pass']);
    expect(ticks('b')).toEqual(['fail', 'run']);
    expect(ticks('c')).toEqual([]);
    expect(node('b').querySelector('.tk[data-check="c3"]')?.getAttribute('title')).toBe('c3 · failed');
    expect(node('b').querySelector('.bmk')?.getAttribute('data-briefs')).toBe('2');
    expect(node('b').classList.contains('needs')).toBe(true);
    // An answered brief marks nothing.
    expect(node('d').querySelector('.bmk')).toBeNull();
    expect(node('d').classList.contains('needs')).toBe(false);

    act(() => usePool.setState({ checks: [check('c1', 'a', 'pass', 20), check('c6', 'a', 'fail', 2)] }));
    expect(ticks('a')).toEqual(['pass', 'fail']);
  });

  it('draws a wide parallel group compact, in a list of its own, so the graph does not grow', () => {
    usePool.setState({
      stages: [step('a', { status: 'done' }), ...['b', 'c', 'd', 'e', 'f'].map((id) => step(id, { parallelGroup: 'ui', ...(id === 'b' ? { status: 'running' as const } : {}) })), step('g')],
      briefs: [brief('brief-1', 'c')],
    });
    render();
    const group = q('.gcol.group[data-group="ui"]')!;
    expect(group.classList.contains('compact')).toBe(true);
    expect(group.querySelector('.gmark')?.textContent).toBe('∥ ui · 5');
    const list = group.querySelector('.gcol-scroll')!;
    expect([...list.querySelectorAll('.gnode')].map((el) => el.getAttribute('data-step'))).toEqual(['b', 'c', 'd', 'e', 'f']);
    // One line per step: no check row, the brief mark and time in the line.
    expect(node('b').classList.contains('compact')).toBe(true);
    expect(node('b').querySelector('.gn-bar, .gn-ck')).toBeNull();
    expect(node('b').querySelector('.gn-1 .gt')?.textContent).toBe('5m');
    expect(node('c').querySelector('.gn-1 .bmk')?.getAttribute('data-briefs')).toBe('1');
    // Steps outside the group keep their full nodes.
    expect(node('a').classList.contains('compact')).toBe(false);
    expect(node('a').querySelector('.gn-ck')).not.toBeNull();
    // Selection still works in the list.
    click(node('d'));
    expect(node('d').getAttribute('aria-current')).toBe('true');
  });

  it('keeps a group of two full-size', () => {
    render();
    expect(q('.gcol.group[data-group="ui"]')!.classList.contains('compact')).toBe(false);
    expect(q('.gcol.group[data-group="ui"] .gcol-scroll')).toBeNull();
    expect(node('b').querySelector('.gn-ck')).not.toBeNull();
  });

  it('clicking a node selects the step, shows it in the Step tab and opens its worker terminal tab', () => {
    usePool.setState({ briefs: [brief('brief-1', 'b')] });
    render();
    expect(selectedTab('.orch-tabs')).toBe('Orchestrator');
    expect(selectedTab('.plan-tabs')).toBe('Step');
    expect([...host.querySelectorAll('.plan-tabs [role="tab"]')].map((tab) => tab.textContent)).toEqual(['Step', 'Checks', 'Briefs1']);
    // The running step is selected by default; nothing is opened until asked.
    expect(node('b').getAttribute('aria-current')).toBe('true');

    click(node('b'));
    expect(selectedTab('.orch-tabs')).toBe('2 Step b');
    expect(q('#orch-panel-pane [data-terminal-pane="worker"]')).not.toBeNull();
    expect(q('#orch-panel-terminal [data-terminal-pane="orch"]')).not.toBeNull();
    expect(usePool.getState().orchViewPaneId).toBe('worker');
    expect(selectedTab('.plan-tabs')).toBe('Step');
    const panel = q('.step-panel')!;
    expect(panel.getAttribute('data-step')).toBe('b');
    expect(panel.querySelector('.sp-title')?.textContent).toBe('Step b');
    // The step's brief is answerable inside the panel.
    expect(panel.querySelector('.need-inline-brief [data-brief="brief-1"], .need-inline-brief')).not.toBeNull();
    expect(panel.textContent).toContain('Keep the retry cap? (brief-1)');
    expect([...panel.querySelectorAll('.sp-actions button')].map((b) => b.textContent)).toEqual(['Terminal', 'Open step']);
    // The step's own actions (a running step: Mark done; it cannot move while it runs).
    expect([...panel.querySelectorAll('.sp-step-actions button')].map((b) => b.textContent)).toEqual(['Mark done']);

    // A step without a worker pane keeps the terminal tab where it was.
    click(node('a'));
    expect(selectedTab('.orch-tabs')).toBe('2 Step b');
    expect(q('.step-panel')?.getAttribute('data-step')).toBe('a');
    expect([...q('.step-panel')!.querySelectorAll('.sp-actions button')].map((b) => b.textContent)).toEqual(['Open step']);
    // A done step has nothing left to do and cannot move.
    expect(q('.step-panel .sp-step-actions')).toBeNull();
  });

  it('H and L move the selected step, Enter opens its terminal, O the Overview; text fields and terminals keep their keys', () => {
    render();
    act(() => node('b').focus());
    press(node('b'), 'l');
    expect(node('c').getAttribute('aria-current')).toBe('true');
    expect(document.activeElement).toBe(node('c'));
    expect(selectedTab('.plan-tabs')).toBe('Step');
    press(node('c'), 'h');
    press(node('b'), 'h');
    expect(node('a').getAttribute('aria-current')).toBe('true');
    press(node('a'), 'h');
    expect(node('a').getAttribute('aria-current')).toBe('true');
    // Enter on the plan (not on a control) opens the selected step's terminal.
    press(node('a'), 'l');
    expect(selectedTab('.orch-tabs')).toBe('Orchestrator');
    press(q('.step-panel')!, 'Enter');
    expect(selectedTab('.orch-tabs')).toBe('2 Step b');
    press(q('.step-panel')!, 'o');
    expect(goHome).toHaveBeenCalledTimes(1);

    // Inside the terminal area and in text fields the keys are the pane's or the field's.
    press(q('.orch-agent-body')!, 'h');
    expect(node('b').getAttribute('aria-current')).toBe('true');
    click(q('.gnode.gadd')!);
    const input = q<HTMLInputElement>('.pform input[aria-label="Step title"]')!;
    press(input, 'h');
    press(input, 'o');
    expect(node('b').getAttribute('aria-current')).toBe('true');
    expect(goHome).toHaveBeenCalledTimes(1);
  });

  it('lists every open brief of the plan in the Briefs tab, with the header chip opening it', () => {
    usePool.setState({ briefs: [brief('brief-1', 'b'), brief('brief-2', 'd', { urgency: 'soon' }), brief('brief-3', 'a', { status: 'answered', answered_by: 'user', answer: { choice: 'keep' } })] });
    render();
    const chip = q('.orch-head .orch-briefs')!;
    expect(chip.textContent).toBe('2 briefs');
    click(chip);
    expect(selectedTab('.plan-tabs')).toBe('Briefs2');
    const tab = q('.plan-briefs')!;
    expect([...tab.querySelectorAll('.plan-brief[data-brief]')].map((el) => el.getAttribute('data-brief'))).toEqual(['brief-1', 'brief-2']);
    expect([...tab.querySelectorAll('.plan-brief-history li')].map((el) => el.getAttribute('data-brief'))).toEqual(['brief-3']);
    expect(tab.querySelector('.plan-brief-history li')?.textContent).toContain('Keep it');
    // A pane tab whose pane closes falls back to the orchestrator.
    click(node('b'));
    expect(selectedTab('.orch-tabs')).toBe('2 Step b');
    const core = new PanePoolCore();
    core.register('orch', 'run-1', 'orchestrator · claude');
    act(() => usePool.setState({ core }));
    expect(selectedTab('.orch-tabs')).toBe('Orchestrator');
    expect(usePool.getState().orchViewPaneId).toBeNull();
  });
});

/** A DataTransfer for jsdom, which has none. */
function transfer() {
  const data: Record<string, string> = {};
  const types: string[] = [];
  return {
    types,
    effectAllowed: '',
    dropEffect: '',
    setData(type: string, value: string) { data[type] = value; if (!types.includes(type)) types.push(type); },
    getData(type: string) { return data[type] ?? ''; },
  };
}
const drag = (el: Element, type: string, dataTransfer: ReturnType<typeof transfer>, init: MouseEventInit = {}) => act(() => {
  const event = new MouseEvent(type, { bubbles: true, cancelable: true, ...init });
  Object.defineProperty(event, 'dataTransfer', { value: dataTransfer });
  el.dispatchEvent(event);
});

describe('steps from the graph (no Steps tab)', () => {
  it('moves the selected step with Alt+H/L and the Step tab, never one that runs', () => {
    const move = vi.fn(async () => null);
    usePool.setState({ stageMove: move });
    render();
    // b runs: it stays put.
    act(() => node('b').focus());
    act(() => { node('b').dispatchEvent(new KeyboardEvent('keydown', { key: 'l', altKey: true, bubbles: true, cancelable: true })); });
    expect(move).not.toHaveBeenCalled();
    // c is queued: H/L select it, Alt+H/L move it (slots count the step itself).
    press(node('b'), 'l');
    expect(node('c').getAttribute('aria-current')).toBe('true');
    act(() => { node('c').dispatchEvent(new KeyboardEvent('keydown', { key: 'l', altKey: true, bubbles: true, cancelable: true })); });
    expect(move).toHaveBeenLastCalledWith('c', 4);
    act(() => { node('c').dispatchEvent(new KeyboardEvent('keydown', { key: 'h', altKey: true, bubbles: true, cancelable: true })); });
    expect(move).toHaveBeenLastCalledWith('c', 1);
    const actions = [...host.querySelectorAll('.step-panel .sp-step-actions button')].map((b) => b.textContent);
    expect(actions).toEqual(['Start', 'Edit', 'Remove', 'Move earlier', 'Move later']);
    click([...host.querySelectorAll('.step-panel .sp-step-actions button')].find((b) => b.textContent === 'Move later')!);
    expect(move).toHaveBeenLastCalledWith('c', 4);
  });

  it('drags a step node before or after another, and a kind from the form inserts a step there', () => {
    const move = vi.fn(async () => null);
    const insert = vi.fn();
    usePool.setState({ stageMove: move, stageInsert: insert });
    render();
    expect(node('b').getAttribute('draggable')).toBe('false');
    expect(node('c').getAttribute('draggable')).toBe('true');
    // c after d (d is alone in its column: its right half; jsdom boxes are empty, so any x is past the middle).
    const dt = transfer();
    drag(node('c'), 'dragstart', dt);
    expect(node('c').classList.contains('dragging')).toBe(true);
    drag(node('d'), 'dragover', dt, { clientX: 10 });
    expect(node('d').classList.contains('drop-after')).toBe(true);
    drag(node('d'), 'drop', dt, { clientX: 10 });
    expect(move).toHaveBeenCalledWith('c', 4);
    expect(host.querySelector('.gnode.dragging, .gnode.drop-after, .gnode.drop-before')).toBeNull();
    // Add step opens the form in the Step tab; a kind dragged from it onto c's lower half goes after c.
    click(q('.gnode.gadd')!);
    expect(selectedTab('.plan-tabs')).toBe('Step');
    const kind = [...host.querySelectorAll('.pform .pkind')].find((b) => b.textContent === 'Review')!;
    const kindDrag = transfer();
    drag(kind, 'dragstart', kindDrag);
    drag(node('c'), 'dragover', kindDrag, { clientY: 10 });
    expect(node('c').classList.contains('drop-after')).toBe(true);
    expect(node('c').classList.contains('drop-v')).toBe(true);
    drag(node('c'), 'drop', kindDrag, { clientY: 10 });
    expect(insert).toHaveBeenCalledWith('reviewer', 3);
  });

  it('adds a step from the graph form, and offers the first step of an empty plan', () => {
    const add = vi.fn();
    usePool.setState({ stageAdd: add });
    render();
    click(q('.gnode.gadd')!);
    const title = q<HTMLInputElement>('.pform input[aria-label="Step title"]')!;
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(title, 'Write the docs');
      title.dispatchEvent(new Event('input', { bubbles: true }));
    });
    act(() => { q('.pform')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })); });
    expect(add).toHaveBeenCalledWith('custom', 'Write the docs', '', undefined);
    // Esc closes the form; the Step tab shows the step again.
    press(q('.pform input[aria-label="Step title"]')!, 'Escape');
    expect(q('.pform')).toBeNull();
    expect(q('.step-panel')).not.toBeNull();

    act(() => usePool.setState({ stages: [] }));
    expect(q('.gpipe-empty')?.textContent).toContain('No steps yet');
    click(q('.gadd-first')!);
    expect(q('.pform input[aria-label="Step title"]')).not.toBeNull();
  });

  it('scrolls sideways under a mouse wheel, but leaves sideways swipes and zoom alone', () => {
    render();
    const scroller = q('.plan-graph-scroll')!;
    Object.defineProperty(scroller, 'scrollWidth', { value: 1000, configurable: true });
    Object.defineProperty(scroller, 'clientWidth', { value: 300, configurable: true });
    const wheel = (init: WheelEventInit) => {
      const event = new WheelEvent('wheel', { bubbles: true, cancelable: true, ...init });
      act(() => { scroller.dispatchEvent(event); });
      return event.defaultPrevented;
    };
    expect(wheel({ deltaY: 120 })).toBe(true);
    expect(scroller.scrollLeft).toBe(120);
    expect(wheel({ deltaY: -3, deltaMode: 1 })).toBe(true);
    expect(scroller.scrollLeft).toBe(72);
    expect(wheel({ deltaX: 40, deltaY: 5 })).toBe(false);
    expect(wheel({ deltaY: 120, ctrlKey: true })).toBe(false);
    expect(scroller.scrollLeft).toBe(72);
    // At the start, a wheel up has nowhere to go: the page keeps it.
    act(() => { scroller.scrollLeft = 0; });
    expect(wheel({ deltaY: -120 })).toBe(false);
  });

  it('leaves a wheel to a compact group list that can still scroll', () => {
    const scroller = document.createElement('div');
    const list = document.createElement('div');
    list.className = 'gcol-scroll';
    const item = document.createElement('button');
    list.append(item);
    scroller.append(list);
    for (const [el, props] of [[scroller, { scrollWidth: 1000, clientWidth: 300 }], [list, { scrollHeight: 300, clientHeight: 112 }]] as const) {
      for (const [key, value] of Object.entries(props)) Object.defineProperty(el, key, { value, configurable: true });
    }
    const event = { deltaX: 0, deltaY: 50, deltaMode: 0, ctrlKey: false, target: item };
    expect(wheelGraph(scroller, event)).toBe(false);
    list.scrollTop = 188;
    expect(wheelGraph(scroller, event)).toBe(true);
    expect(scroller.scrollLeft).toBe(50);
  });
});
