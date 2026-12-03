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
import { formatDeepLink, parseDeepLink } from './deep-links';
import { SPLIT_MAX, SPLIT_MIN, clampSplit, narrowTab, stepHistory, toggleLayout } from './step-view-model';
import { STEP_LAYOUT_KEY } from './StepView';
import type { Stage } from './pipeline-model';
import type { Brief } from './briefs-model';
import type { OrchestrationMessage, StageAttempt } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(() => Promise.reject(new Error('no snapshot'))),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: vi.fn(),
}));
vi.mock('./PaneView', () => ({ PaneView: ({ id }: { id: string }) => <div data-terminal-pane={id}>Session output for {id}</div> }));

/*
 * The step view (StepView.tsx): a step big over the Plan view's lower area,
 * details beside its worker's terminal. A graph node (or Open step) opens
 * it, H/L and Prev/Next move between steps, the layout toggles give one side
 * the whole width, Esc goes back with focus on the step; the attempts list
 * each worker's report.
 */

const base: Stage = { id: 's', kind: 'implementor', title: 'Step', spec: '', status: 'queued', done: 0, total: 0, owner: '', accepted: true };
const step = (id: string, patch: Partial<Stage> = {}): Stage => ({ ...base, id, title: `Step ${id}`, ...patch });
const ago = (minutes: number) => String(Date.now() - minutes * 60_000);
const message = (id: string, patch: Partial<OrchestrationMessage>): OrchestrationMessage => ({
  id, run_id: 'run-1', from: 'agent-a', to: 'orchestrator', message_type: 'message', subject: id, body: '', created_at: ago(20), ...patch,
});
const brief = (id: string, stage: string): Brief => ({
  id, run_id: 'run-1', stage_id: stage, from: 'agent-b', to: 'user', urgency: 'blocking', title: `Keep the retry cap? (${id})`, answer_spec: 'choice',
  status: 'open', source: 'journal', created_at: ago(1), updated_at: ago(1),
  blocks: [{ type: 'markdown', text: 'Context of the question.' }, { type: 'choice', recommended: 'drop', options: [{ id: 'keep', label: 'Keep it' }, { id: 'drop', label: 'Drop it' }] }],
});
const attempts: StageAttempt[] = [
  { id: 'att-a1', number: 1, run_id: 'run-1', stage_id: 'a', status: 'failed', started_at: ago(60), finished_at: ago(45), exit_reason: 'Out of memory on the 2 GB fixture' },
  { id: 'att-a2', number: 2, run_id: 'run-1', stage_id: 'a', status: 'succeeded', started_at: ago(40), finished_at: ago(10) },
  { id: 'att-b', number: 1, run_id: 'run-1', stage_id: 'b', status: 'running', agent_id: 'agent-b', started_at: ago(5), heartbeat_at: String(Date.now()) },
];
const messages: OrchestrationMessage[] = [
  message('m-q', { stage_id: 'a', attempt_id: 'att-a2', message_type: 'question', subject: 'Worker question', body: 'Do admin handlers count?', created_at: ago(30) }),
  message('m-done', { stage_id: 'a', attempt_id: 'att-a2', message_type: 'worker_done', subject: 'Step a completed', body: 'Found **14** literals; table in `docs/survey.md`.', created_at: ago(10) }),
  message('m-loose', { stage_id: 'a', subject: 'A note from the orchestrator', created_at: ago(50) }),
  message('m-other', { stage_id: 'b', attempt_id: 'att-b', subject: 'Not step a' }),
];
const STAGES = [step('a', { status: 'done', spec: 'Survey **every** literal.' }), step('b', { status: 'running', done: 3, total: 8 }), step('c')];

let host: HTMLDivElement;
let root: Root;
const answerBrief = vi.fn(async (_briefId: string, _answer: unknown) => true);

beforeAll(() => loadTerminals());
beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  window.localStorage.clear();
  window.matchMedia = vi.fn().mockImplementation((query: string) => ({ matches: false, media: query, addEventListener: () => undefined, removeEventListener: () => undefined }));
  answerBrief.mockClear();
  const core = new PanePoolCore();
  core.register('orch', 'run-1', 'orchestrator · claude');
  core.register('worker', 'run-1', 'claude · b');
  usePool.setState({
    core, runId: 'run-1', conn: 'live', view: 'orch', messages, stageStatusErrors: {}, paneMeta: { worker: { kind: 'agent', historicalKinds: ['agent'], lifecycle: 'live' } }, handles: {},
    paneOutputAt: {}, attention: [], briefs: [], checks: [], briefPending: {}, briefErrors: {}, briefOutcome: {}, briefDesk: {}, briefFocusId: null, sessions: [],
    orchestratorPaneId: 'orch', orchestratorSpawnPending: false, orchestratorSpawnError: null, orchViewPaneId: null, focusStageId: null, stepViewId: null,
    needsOpen: false, needsRunFilter: null,
    agents: [
      { id: 'orch-agent', pane_id: 'orch', run_id: 'run-1', profile: 'orchestrator' },
      { id: 'agent-b', pane_id: 'worker', run_id: 'run-1', profile: 'claude' },
    ],
    attempts,
    runs: [{ id: 'run-1', title: 'Step plan', root: 'C:/repo', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS } }],
    stages: STAGES,
    runStages: { 'run-1': STAGES },
    planSettingsOpen: false, planSettingsErrors: {},
    stageEdit: vi.fn(), stageStatus: vi.fn(), stageAccept: vi.fn(), stageRemove: vi.fn(), goHome: vi.fn(), answerBrief,
  });
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

const render = () => act(() => root.render(<OrchView />));
const q = <T extends Element = HTMLElement>(selector: string) => host.querySelector<T>(selector);
const node = (id: string) => q(`.gnode[data-step="${id}"]`)!;
const view = () => q('.step-view');
const click = (el: Element) => act(() => { el.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
const press = (el: Element, key: string, init: KeyboardEventInit = {}) => act(() => { el.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init })); });
const button = (scope: Element, text: string) => [...scope.querySelectorAll<HTMLButtonElement>('button')].find((b) => b.textContent === text)!;

describe('step view model', () => {
  it('lists the attempts newest first, each with its last worker report and its other messages', () => {
    const history = stepHistory(attempts, messages, 'run-1', 'a');
    expect(history.attempts.map((entry) => entry.attempt.id)).toEqual(['att-a2', 'att-a1']);
    expect(history.attempts[0].report?.id).toBe('m-done');
    expect(history.attempts[0].messages.map((m) => m.id)).toEqual(['m-q']);
    expect(history.attempts[1].report).toBeNull();
    expect(history.other.map((m) => m.id)).toEqual(['m-loose']);
    expect(stepHistory(attempts, messages, 'run-2', 'a')).toEqual({ attempts: [], other: [] });
  });

  it('clamps the split, toggles one side to the whole width and back, and picks a tab', () => {
    expect(clampSplit(0)).toBe(SPLIT_MIN);
    expect(clampSplit(1)).toBe(SPLIT_MAX);
    expect(clampSplit(Number.NaN)).toBe(0.5);
    expect(toggleLayout('split', 'terminal')).toBe('terminal');
    expect(toggleLayout('terminal', 'terminal')).toBe('split');
    expect(toggleLayout('terminal', 'details')).toBe('details');
    expect(narrowTab('split')).toBe('details');
    expect(narrowTab('terminal')).toBe('terminal');
  });

  it('carries a step in a plan deep link', () => {
    const link = formatDeepLink({ runId: 'run-1', view: 'orch', paneId: null, stepId: 'st-impl' });
    expect(link).toBe('sambl://run/run-1?view=orch&step=st-impl');
    expect(parseDeepLink(link)).toEqual({ runId: 'run-1', view: 'orch', paneId: null, stepId: 'st-impl' });
    expect(parseDeepLink('sambl://run/run-1?view=orch')?.stepId).toBeUndefined();
  });
});

describe('step view', () => {
  it('opens from a graph node over the lower area with the worker terminal beside the details; Esc goes back with focus on the node', () => {
    render();
    act(() => node('b').focus());
    click(node('b'));
    const sheet = view()!;
    expect(sheet.getAttribute('role')).toBe('dialog');
    expect(sheet.getAttribute('aria-label')).toBe('Step 2: Step b');
    expect(sheet.dataset.step).toBe('b');
    expect(sheet.dataset.pane).toBe('worker');
    expect(sheet.dataset.layout).toBe('split');
    expect(sheet.style.right).toBe('0px');
    expect(sheet.querySelector('.sv-title')?.textContent).toBe('Step b');
    expect(sheet.querySelector('.pbs-pos')?.textContent).toBe('2 of 3');
    // The live worker pane itself, moved here; its terminal tab is the one under the view.
    expect(sheet.querySelector('.sv-term [data-terminal-pane="worker"]')).not.toBeNull();
    expect(usePool.getState().orchViewPaneId).toBe('worker');
    expect(sheet.contains(document.activeElement)).toBe(true);
    // The covered terminals and panel leave the tab order; the Step tab keeps the quick summary.
    expect(q('.orch-agent')?.hasAttribute('inert')).toBe(true);
    expect(q('#plan-panel')?.hasAttribute('inert')).toBe(true);
    expect(q('.step-panel')?.getAttribute('data-step')).toBe('b');

    press(sheet, 'Escape');
    expect(view()).toBeNull();
    expect(document.activeElement).toBe(node('b'));
    expect(q('#plan-panel')?.hasAttribute('inert')).toBe(false);
  });

  it('opens from the Step tab and Back; focus returns to where it was opened', () => {
    render();
    click(node('a'));
    click(button(view()!, '‹ Back'));
    expect(view()).toBeNull();
    const open = button(q('.step-panel')!, 'Open step');
    act(() => open.focus());
    click(open);
    expect(view()?.dataset.step).toBe('a');
    press(view()!, 'Escape');
    expect(document.activeElement).toBe(open);
    // There is no Steps tab: the graph above lists the steps.
    expect(q('#plan-tab-steps')).toBeNull();
  });

  it('opens on request from elsewhere (store.openStepView) and Enter on the plan opens the selected step', () => {
    render();
    act(() => usePool.getState().openStepView('run-1', 'c'));
    expect(view()?.dataset.step).toBe('c');
    expect(usePool.getState().stepViewId).toBeNull();
    press(view()!, 'Escape');
    expect(view()).toBeNull();
    press(q('.orch-head')!, 'Enter');
    expect(view()?.dataset.step).toBe('c');
  });

  it('moves between steps with H/L and Prev/Next, following the graph selection', () => {
    render();
    click(node('b'));
    press(view()!, 'l');
    expect(view()?.dataset.step).toBe('c');
    expect(node('c').getAttribute('aria-current')).toBe('true');
    expect(q<HTMLButtonElement>('.sv-next')!.disabled).toBe(true);
    press(view()!, 'l');
    expect(view()?.dataset.step).toBe('c');
    press(view()!, 'h');
    press(view()!, 'h');
    expect(view()?.dataset.step).toBe('a');
    expect(view()?.querySelector('.pbs-pos')?.textContent).toBe('1 of 3');
    expect(q<HTMLButtonElement>('.sv-prev')!.disabled).toBe(true);
    click(q('.sv-next')!);
    expect(view()?.dataset.step).toBe('b');
    // Modified keys keep theirs.
    press(view()!, 'l', { ctrlKey: true });
    expect(view()?.dataset.step).toBe('b');
    // Esc after moving: focus goes to the step now shown.
    press(view()!, 'Escape');
    expect(document.activeElement).toBe(node('b'));
  });

  it('gives the terminal or the details the whole width and back; the split is a keyboard separator', () => {
    render();
    click(node('b'));
    const toggle = (text: string) => button(q('.sv-layout')!, text);
    expect(q('.sv-split')?.getAttribute('aria-valuenow')).toBe('50');
    press(q('.sv-split')!, 'ArrowRight');
    expect(q('.sv-split')?.getAttribute('aria-valuenow')).toBe('54');
    expect(q<HTMLElement>('.sv-details')!.style.flexBasis).toBe('54%');

    click(toggle('Terminal'));
    expect(view()?.dataset.layout).toBe('terminal');
    expect(toggle('Terminal').getAttribute('aria-pressed')).toBe('true');
    expect(q('.sv-details')).toBeNull();
    expect(q('.sv-split')).toBeNull();
    expect(q('.sv-term [data-terminal-pane="worker"]')).not.toBeNull();
    expect(window.localStorage.getItem(STEP_LAYOUT_KEY)).toBe('terminal');
    click(toggle('Terminal'));
    expect(view()?.dataset.layout).toBe('split');
    click(toggle('Details'));
    expect(view()?.dataset.layout).toBe('details');
    expect(q('.sv-term')).toBeNull();
    expect(q('.sv-details')).not.toBeNull();
    click(toggle('Details'));
    expect(view()?.dataset.layout).toBe('split');
  });

  it('shows details and terminal as tabs in a narrow sheet', () => {
    const width = Object.getOwnPropertyDescriptor(Element.prototype, 'clientWidth')!;
    Object.defineProperty(Element.prototype, 'clientWidth', { configurable: true, get() { return (this as Element).classList.contains('sv-body') ? 600 : 0; } });
    try {
      render();
      click(node('b'));
      expect(view()?.dataset.layout).toBe('tabs');
      expect(q('.sv-layout')).toBeNull();
      expect(q('#sv-tab-details')?.getAttribute('aria-selected')).toBe('true');
      expect(q('.sv-details')).not.toBeNull();
      expect(q('.sv-term')).toBeNull();
      click(q('#sv-tab-terminal')!);
      expect(q('.sv-details')).toBeNull();
      expect(q('.sv-term [data-terminal-pane="worker"]')).not.toBeNull();
    } finally {
      Object.defineProperty(Element.prototype, 'clientWidth', width);
    }
  });

  it('lists a done step’s attempts with the worker report, its messages, the failed attempt’s exit and the spec', () => {
    render();
    click(node('a'));
    const sheet = view()!;
    expect(sheet.querySelector('.sv-spec-text')?.textContent).toBe('Survey every literal.');
    const blocks = [...sheet.querySelectorAll<HTMLElement>('.sv-attempt')];
    expect(blocks.map((block) => `${block.dataset.attempt}:${block.dataset.status}`)).toEqual(['att-a2:succeeded', 'att-a1:failed']);
    const report = blocks[0].querySelector('.sv-report')!;
    expect(report.getAttribute('aria-label')).toBe('Worker report of attempt 2');
    expect(report.querySelector('.sv-report-head')?.textContent).toContain('Step a completed');
    expect(report.querySelector('.sv-report-body')?.textContent).toBe('Found 14 literals; table in docs/survey.md.');
    expect(report.querySelector('.sv-report-body strong')?.textContent).toBe('14');
    expect([...blocks[0].querySelectorAll<HTMLElement>('.sv-msg')].map((el) => el.dataset.type)).toEqual(['question']);
    expect(blocks[1].querySelector('.sv-report')).toBeNull();
    expect(blocks[1].querySelector('.sv-exit')?.textContent).toBe('Out of memory on the 2 GB fixture');
    expect(sheet.querySelector('.sv-other')?.textContent).toContain('A note from the orchestrator');
    expect(sheet.querySelector('.sp-attempt')?.textContent).toBe('attempt 2 of 2');
    // No worker pane: the terminal side says so.
    expect(sheet.querySelector('.sv-term-note')?.textContent).toMatch(/done/);
  });

  it('shows a cloud attempt as running in the cloud with its session link, or its session unconfirmed', () => {
    const cloud = {
      repo: '', origin: 'https://github.com/o/r.git', branch: 'sambl/cloud/run-1/att-c', result_branch: 'sambl/cloud/run-1/att-c-result',
      status_branch: 'sambl/cloud/run-1/att-c-status', brief_commit: 'b'.repeat(40), base_commit: 'a'.repeat(40), pushed_at: ago(3),
      start_begun_at: ago(3), started_at: ago(2),
    };
    const running: StageAttempt = {
      id: 'att-c', number: 1, run_id: 'run-1', stage_id: 'c', status: 'running', started_at: ago(2),
      cloud: { ...cloud, session: 'session_01abc', url: 'https://claude.ai/code/session_01abc' },
    };
    usePool.setState({ attempts: [...attempts, running] });
    render();
    click(node('c'));
    const line = view()!.querySelector<HTMLElement>('.sv-attempt[data-attempt="att-c"] .sv-cloud')!;
    expect(line.textContent).toBe('Running in the cloud: session_01abc · sambl/cloud/run-1/att-c');
    expect(line.querySelector('a')?.getAttribute('href')).toBe('https://claude.ai/code/session_01abc');
    // A start that showed no session (restart mid-start), and an attempt
    // pushed but not started: no session line.
    act(() => usePool.setState({ attempts: [...attempts, { ...running, cloud }] }));
    expect(view()!.querySelector('.sv-cloud')?.textContent).toBe('Running in the cloud: session not confirmed yet · sambl/cloud/run-1/att-c');
    act(() => usePool.setState({ attempts: [...attempts, { ...running, status: 'created', cloud: { ...cloud, start_begun_at: undefined, started_at: undefined } }] }));
    expect(view()!.querySelector('.sv-cloud')).toBeNull();
  });

  it('answers a step brief in the view as a full card; the step actions are the row’s', () => {
    usePool.setState({ briefs: [brief('brief-1', 'b')] });
    render();
    click(node('b'));
    const card = view()!.querySelector<HTMLElement>('.brief-card[data-brief="brief-1"]')!;
    expect(card).not.toBeNull();
    expect(card.classList.contains('compact')).toBe(false);
    expect(card.classList.contains('slim')).toBe(false);
    act(() => card.focus());
    // The recommended choice comes first: 2 is Keep it.
    press(card, '2');
    press(card, 'Enter', { ctrlKey: true });
    expect(answerBrief).toHaveBeenCalledWith('brief-1', expect.objectContaining({ choice: 'keep' }));

    const actions = () => [...view()!.querySelectorAll('.sv-actions button')].map((b) => b.textContent);
    expect(actions()).toEqual(['Mark done', 'Open in Terminals']);
    click(button(view()!.querySelector('.sv-actions')!, 'Mark done'));
    expect(usePool.getState().stageStatus).toHaveBeenCalledWith('b', 'done');
    // A queued step: Start, and (unlocked) Edit, Remove and moving it (the last step: only earlier); Edit opens the step's edit form.
    press(view()!, 'l');
    expect(actions()).toEqual(['Start', 'Edit', 'Remove', 'Move earlier']);
    click(button(view()!.querySelector('.sv-actions')!, 'Edit'));
    expect(document.querySelector('[data-step-dialog="c"] textarea[aria-label="Step specification"]')).not.toBeNull();
  });
});
