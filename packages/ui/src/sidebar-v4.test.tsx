// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { AGENT_STATE_LABEL } from './sidebar-model';
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Sidebar } from './Sidebar';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_PLAN_SETTINGS, type RunSummary } from './runs-model';
import { planAgentRows, shortElapsed } from './sidebar-model';
import type { Stage } from './pipeline-model';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
}));

let host: HTMLDivElement;
let root: Root;
const openStepView = vi.fn();

const plan = (id: string, extra: Partial<RunSummary> = {}): RunSummary => ({
  id, title: `Plan ${id}`, root: 'C:/one', attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS, ...extra,
});
const step = (id: string, status: Stage['status']): Stage => ({
  id, kind: 'implementor', title: `Step ${id}`, spec: '', status, done: 0, total: 0, owner: 'omp', accepted: true,
});
/** a: 1 of 3 done, one running; b: 9 of 10 done; c: no steps. */
const STAGES_A = [step('a1', 'done'), step('a2', 'running'), step('a3', 'queued')];
const STAGES_B = [...Array.from({ length: 9 }, (_, i) => step(`b${i}`, 'done')), step('b9', 'queued')];

function render() { act(() => root.render(<Sidebar />)); }
const row = (id: string) => host.querySelector<HTMLElement>(`[data-plan="${id}"] .plan-item`)!;

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  openStepView.mockReset();
  const core = new PanePoolCore();
  core.register('pane-orch', 'a', 'orchestrator · claude');
  core.register('pane-att-2', 'a', 'claude · a2');
  core.register('pane-old', 'a', 'omp · sweep');
  core.register('pane-sh', 'a', 'pwsh');
  core.register('pane-b', 'b', 'orchestrator · omp');
  const now = Date.now();
  usePool.setState({
    ...usePool.getInitialState(), core, conn: 'live', view: 'orch', runId: 'a', openGroups: {},
    runs: [plan('a'), plan('b'), plan('c')],
    stages: STAGES_A, runStages: { a: STAGES_A, b: STAGES_B, c: [] },
    attention: [{ id: 'q-b', label: 'Approve', runId: 'b' }],
    orchestratorPaneId: 'pane-orch',
    agents: [
      { id: 'agent-orch', profile: 'orchestrator · claude', run_id: 'a', pane_id: 'pane-orch' },
      { id: 'agent-2', profile: 'claude', run_id: 'a', pane_id: 'pane-att-2' },
    ],
    attempts: [
      { id: 'att-2', number: 1, run_id: 'a', stage_id: 'a2', agent_id: 'agent-2', status: 'running', started_at: String(now - 26 * 60_000) },
      { id: 'att-3', number: 1, run_id: 'a', stage_id: 'a3', status: 'created' },
      { id: 'att-1', number: 1, run_id: 'a', stage_id: 'a1', status: 'succeeded' },
    ],
    paneMeta: {
      'pane-orch': { kind: 'agent', lifecycle: 'live' },
      'pane-att-2': { kind: 'agent', lifecycle: 'live' },
      'pane-old': { kind: 'agent', lifecycle: 'sleeping' },
      'pane-sh': { kind: 'terminal', lifecycle: 'live' },
      'pane-b': { kind: 'agent', lifecycle: 'live' },
    },
    paneOutputAt: { 'pane-orch': now },
    openStepView,
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('sidebar v4 plan rows', () => {
  it('shows the bar and a mono done/total for every plan with steps, from the snapshot counts', () => {
    render();
    const count = row('a').querySelector('.plan-count.prog-n')!;
    expect(count.textContent).toBe('1/3');
    // The slash is its own dimmed element; the label still reads "1/3".
    expect(count.querySelector('i')?.textContent).toBe('/');
    expect(row('a').querySelectorAll('.plan-segs i')).toHaveLength(3);
    expect(row('b').querySelector('.plan-count')?.textContent).toBe('9/10');
    expect(row('b').querySelectorAll('.plan-segs i.on')).toHaveLength(7);
    expect(row('c').querySelector('.plan-count')?.textContent).toBe('0/0');

    // A new snapshot moves the label.
    const next = [step('a1', 'done'), step('a2', 'done'), step('a3', 'running')];
    act(() => usePool.setState({ stages: next, runStages: { ...usePool.getState().runStages, a: next } }));
    expect(row('a').querySelector('.plan-count')?.textContent).toBe('2/3');
  });

  it('marks a plan that needs you with the amber dot and a mono count, and only that plan', () => {
    render();
    const mark = row('b').querySelector('.badge.need.nb')!;
    expect(mark.textContent).toBe('1');
    expect(mark.getAttribute('title')).toBe('1 needs you');
    expect(row('a').querySelector('.nb')).toBeNull();
    expect(row('c').querySelector('.nb')).toBeNull();

    act(() => usePool.setState({ attention: [...usePool.getState().attention, { id: 'q-b2', label: 'Approve too', runId: 'b' }] }));
    expect(row('b').querySelector('.nb')?.textContent).toBe('2');
    act(() => usePool.setState({ attention: [] }));
    expect(row('b').querySelector('.nb')).toBeNull();
  });

  it('lists the open plan\'s agents under it, each with its state and pane', () => {
    render();
    const groups = host.querySelectorAll('.agent-rows');
    expect(groups).toHaveLength(1);
    expect(host.querySelector('[data-plan="a"]')!.closest('.plan-slot')!.contains(groups[0])).toBe(true);
    const rows = [...groups[0].querySelectorAll<HTMLButtonElement>('.agent-row')];
    expect(rows.map((r) => [r.querySelector('.t')?.textContent, r.dataset.state, r.dataset.pane ?? null])).toEqual([
      ['Orchestrator', 'running', 'pane-orch'],
      ['2 Step a2', 'idle', 'pane-att-2'],
      ['3 Step a3', 'starting', null],
      ['omp · sweep', 'asleep', 'pane-old'],
    ]);
    expect(rows.map((r) => r.querySelector('.agent-mark')?.getAttribute('aria-label'))).toEqual(['Working', 'Idle', 'Starting', AGENT_STATE_LABEL.asleep]);
    expect(rows[0].querySelector('.agent-mark')?.getAttribute('data-mark')).toBe('running');
    expect(rows[1].querySelector('.meta')?.textContent).toBe('26m');
    expect(rows[3].querySelector('.agent-mark')?.getAttribute('data-mark')).toBe('asleep');

    act(() => rows[1].click());
    expect(openStepView).toHaveBeenCalledWith('a', 'a2');
  });

  it('shows a stalled worker and an agent question on its row', () => {
    const attempts = usePool.getState().attempts.map((attempt) => attempt.id === 'att-2' ? { ...attempt, stalled_since: String(Date.now() - 12 * 60_000) } : attempt);
    usePool.setState({ attempts, attention: [{ id: 'w1', label: 'Question', runId: 'a', kind: 'waiting', waiting: 'question', paneId: 'pane-orch' }] });
    render();
    const worker = host.querySelector<HTMLElement>('.agent-row[data-pane="pane-att-2"]')!;
    expect(worker.dataset.state).toBe('stalled');
    expect(worker.querySelector('.agent-mark')?.getAttribute('data-mark')).toBe('need');
    expect(worker.querySelector('.agent-mark')?.getAttribute('aria-label')).toBe(AGENT_STATE_LABEL.stalled);
    expect(worker.querySelector('.agent-state')?.textContent).toBe('stalled');
    expect(host.querySelector('.agent-row[data-pane="pane-orch"] .agent-need')?.getAttribute('aria-label')).toBe('Waits for your answer');
  });

  it('hides the agent rows on the Session view and under plans that are not open', () => {
    usePool.setState({ view: 'session' });
    render();
    expect(host.querySelector('.agent-rows')).toBeNull();
  });
});

describe('sidebar-model', () => {
  it('derives no rows for a plan without agent panes or active attempts', () => {
    expect(planAgentRows({ runId: 'c', orchestratorPaneId: null, panes: [], paneMeta: {}, paneOutputAt: {}, agents: [], attempts: [], stages: [], attention: [], now: 0 })).toEqual([]);
  });

  it('formats elapsed times compactly', () => {
    expect([shortElapsed(42_000), shortElapsed(26 * 60_000), shortElapsed(3 * 3_600_000), shortElapsed(72 * 3_600_000)]).toEqual(['42s', '26m', '3h', '3d']);
  });
});
