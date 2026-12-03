// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { loadTerminals } from './terminals-lazy';
import { StepPanel } from './StepPanel';
import { OrchView } from './OrchView';
import { TopBar } from './TopBar';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';
import type { Stage } from './pipeline-model';

vi.mock('./PaneView', () => ({ PaneView: ({ id }: { id: string }) => <div data-terminal-pane={id}>Session output for {id}</div> }));

const base: Stage = { id: 's', kind: 'implementor', title: 'Step', spec: '', status: 'queued', done: 0, total: 0, owner: '', accepted: true };
const step = (id: string, patch: Partial<Stage> = {}): Stage => ({ ...base, id, title: `Step ${id}`, ...patch });

let host: HTMLDivElement;
let root: Root;
const stageRemove = vi.fn();
const stageStatus = vi.fn();
const stageAccept = vi.fn();

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  stageRemove.mockReset();
  stageStatus.mockReset();
  stageAccept.mockReset();
  usePool.setState({
    core: new PanePoolCore(), runId: 'run-1', conn: 'live', view: 'orch', attempts: [], agents: [], messages: [],
    stageStatusErrors: {}, paneMeta: {}, handles: {}, orchestratorPaneId: null, orchestratorSpawnPending: false, orchestratorSpawnError: null,
    runs: [{ id: 'run-1', title: 'Quiet plan', root: 'C:/repo', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS } }],
    stages: [step('a', { spec: 'Everything the step must do.' })],
    stageRemove, stageStatus, stageAccept, stageEdit: vi.fn(),
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

/** The plan panel's Step tab with `id` selected. */
const showStep = (id: string) => act(() => root.render(<StepPanel stageId={id} paneId={null} onOpenStep={() => {}} onOpenTerminal={() => {}} onOpenChecks={() => {}} />));
const panel = () => host.querySelector<HTMLElement>('.step-panel')!;
const press = (el: Element, key: string) => act(() => { el.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true })); });
const click = (el: Element) => act(() => { el.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
const buttons = (scope: ParentNode, name: string) => [...scope.querySelectorAll('button')].filter((b) => b.textContent?.trim() === name);

// The terminals chunk (Board, PaneView) loads on demand; preload it so renders stay synchronous.
beforeAll(() => loadTerminals());

describe('the next move in the Step tab', () => {
  /** The selected step's own commands, before Edit, Remove and the moves. */
  const commands = (id: string) => {
    showStep(id);
    return [...panel().querySelectorAll('.sp-step-actions button')].map((b) => b.textContent?.trim() ?? '')
      .filter((label) => !['Edit', 'Remove', 'Move earlier', 'Move later'].includes(label));
  };

  it('offers each step state its next move', () => {
    usePool.setState({
      stages: [
        step('p', { accepted: false }), step('q'), step('r', { status: 'running' }), step('w', { status: 'running' }),
        step('f', { status: 'failed' }), step('b', { status: 'blocked' }), step('d', { status: 'done' }),
      ],
      attempts: [{ id: 'att-r', number: 1, run_id: 'run-1', stage_id: 'r', status: 'running', agent_id: 'worker-r' }],
    });
    expect(commands('p')).toEqual(['Approve']);
    expect(panel().querySelector('.sp-state')?.textContent).toBe('Needs approval');
    expect(commands('q')).toEqual(['Start']);
    expect(commands('r')).toEqual(['Mark done']);
    // A running step with no live worker can also retry its worker.
    expect(commands('w')).toEqual(['Retry worker', 'Mark done']);
    expect(commands('f')).toEqual(['Retry', 'Mark done']);
    expect(commands('b')).toEqual(['Retry', 'Mark done']);
    expect(commands('d')).toEqual([]);

    const run = (id: string, label: string) => {
      showStep(id);
      click(buttons(panel(), label)[0]);
    };
    run('p', 'Approve');
    expect(stageAccept).toHaveBeenCalledWith('p');
    run('q', 'Start');
    expect(stageStatus).toHaveBeenLastCalledWith('q', 'running');
    run('r', 'Mark done');
    expect(stageStatus).toHaveBeenLastCalledWith('r', 'done');
    run('w', 'Retry worker');
    expect(stageStatus).toHaveBeenLastCalledWith('w', 'running');
    run('f', 'Retry');
    expect(stageStatus).toHaveBeenLastCalledWith('f', 'running');
    run('b', 'Retry');
    expect(stageStatus).toHaveBeenLastCalledWith('b', 'running');
  });
});

describe('selected step', () => {
  it('shows its spec and a full action row', () => {
    usePool.setState({ stages: [step('a', { status: 'failed', spec: 'Fix the flaky test.' })] });
    showStep('a');
    expect(panel().querySelector('.sp-spec')?.textContent).toContain('Fix the flaky test.');
    const actionRow = panel().querySelector('.sp-step-actions')!;
    expect([...actionRow.querySelectorAll('button')].map((b) => b.textContent)).toEqual(['Retry', 'Mark done', 'Edit', 'Remove']);
    click(buttons(actionRow, 'Edit')[0]);
    expect(document.querySelector('[data-step-dialog="a"] form.pedit')).not.toBeNull();
  });
});

describe('Step tab facts (v6)', () => {
  it('shows the facts as a label/value grid, one check line that opens the checks, and the attempts newest first', () => {
    const onOpenChecks = vi.fn();
    usePool.setState({
      stages: [step('a', { status: 'running', done: 3, total: 8 })],
      agents: [{ id: 'worker-a', pane_id: 'pane-a', run_id: 'run-1', profile: 'claude' }],
      paneMeta: { 'pane-a': { kind: 'agent', historicalKinds: ['agent'], lifecycle: 'live', agentCli: 'claude' } },
      attempts: [
        { id: 'att-1', number: 1, run_id: 'run-1', stage_id: 'a', status: 'failed', agent_id: 'worker-old', started_at: '1000', finished_at: '2000' },
        { id: 'att-2', number: 2, run_id: 'run-1', stage_id: 'a', status: 'running', agent_id: 'worker-a', started_at: '3000', worktree: { branch: 'sambl/attempt-2', path: 'C:/wt' } },
      ],
      checks: [
        { id: 'check-1', run_id: 'run-1', stage_id: 'a', status: 'pass', started_at: '1500' },
        { id: 'check-2', run_id: 'run-1', stage_id: 'a', status: 'fail', started_at: '3500' },
      ] as never,
    });
    act(() => root.render(<StepPanel stageId="a" paneId="pane-a" onOpenStep={() => {}} onOpenTerminal={() => {}} onOpenChecks={onOpenChecks} />));
    const facts = [...panel().querySelectorAll('.sp-facts dt')].map((dt) => `${dt.textContent}: ${dt.nextElementSibling?.textContent}`);
    expect(facts[0]).toMatch(/^Status: Running/);
    expect(facts).toContain('Worker: Cworker-a · Claude Code');
    expect(facts).toContain('Attempt: 2 of 2');
    expect(facts).toContain('Items: 3 of 8');
    expect(facts).toContain('Branch: sambl/attempt-2');
    expect(facts.some((fact) => fact.startsWith('Testing: '))).toBe(true);
    // No chips in the panel: the step view keeps those.
    expect(panel().querySelector('.sp-chips')).toBeNull();
    const line = panel().querySelector<HTMLButtonElement>('button.sp-checks')!;
    expect(line.querySelector('.smark')?.getAttribute('data-mark')).toBe('failed');
    expect(line.querySelector('.sp-check-t')?.textContent).toBe('check-2 · 1 passed, 1 failed');
    expect(line.querySelector('.n-bad')?.textContent).toBe('1');
    click(line);
    expect(onOpenChecks).toHaveBeenCalledTimes(1);
    const attempts = [...panel().querySelectorAll('.sp-attempts li')];
    expect(attempts.map((li) => `${li.getAttribute('data-attempt')}:${li.querySelector('.smark')?.getAttribute('data-mark')}`)).toEqual(['att-2:running', 'att-1:failed']);
    expect(attempts[0].querySelector('.sp-att-when')?.textContent).toMatch(/^started /);
    expect(attempts[1].querySelector('.sp-att-when')?.textContent).toMatch(/^failed /);
  });
});

describe('Plan controls in the top bar (v6)', () => {
  it('render into the top bar while the Plan view shows, and stay in the title row without it', () => {
    usePool.setState({ stages: [step('a', { status: 'done' }), step('b')], planSettingsOpen: false });
    function Shell() {
      const [slot, setSlot] = useState<HTMLElement | null>(null);
      return <><TopBar onLaunch={vi.fn()} terminals={2} planSlot={setSlot} /><OrchView barSlot={slot} /></>;
    }
    act(() => root.render(<Shell />));
    const bar = host.querySelector('.top .top-plan')!;
    const labels = [...bar.querySelectorAll('button')].map((button) => button.getAttribute('aria-label'));
    expect(labels).toEqual(['Pause Quiet plan', 'More pause options', 'Plan settings', 'Fork plan Quiet plan', 'Land Quiet plan']);
    expect(host.querySelector('.orch-head .pause-btn, .orch-head .land-btn, .orch-head .orch-settings-gear')).toBeNull();
    // Land is the last control, after Pause and settings.
    expect(bar.lastElementChild?.classList.contains('land-control')).toBe(true);
    // The controls keep their behaviour from the top bar.
    click(bar.querySelector('[aria-label="Plan settings"]')!);
    expect(usePool.getState().planSettingsOpen).toBe(true);
    expect(host.querySelector('.top [role="tab"][aria-selected="false"]')?.textContent).toBe('Terminals2');

    // Elsewhere the top bar has no plan controls; the hidden Plan view keeps them in its title row.
    act(() => usePool.setState({ view: 'work', planSettingsOpen: false }));
    expect(host.querySelector('.top .top-plan')).toBeNull();
    expect(host.querySelector('.orch-title-row .pause-btn')).not.toBeNull();
  });
});

describe('Plan header', () => {
  it('shows status, a ring with "n of N steps" and needs-approval only when above zero', () => {
    usePool.setState({ stages: [step('a', { status: 'done' }), step('b')] });
    act(() => root.render(<OrchView />));
    expect(host.querySelector('.orch-head h2')?.textContent).toBe('Quiet plan');
    expect(host.querySelector('.orch-status')?.textContent).toBe('Ready');
    expect(host.querySelector('.orch-plan-progress')?.textContent).toBe('1 of 2 steps');
    expect(host.querySelector<HTMLElement>('.orch-prog .orch-ring')?.style.getPropertyValue('--v')).toBe('0.5');
    expect(host.querySelector('.orch-need')).toBeNull();
    expect(host.querySelector('.eyebrow, .orch-stats')).toBeNull();
    expect(host.querySelector('[aria-label="Plan progress"]')?.getAttribute('aria-valuenow')).toBe('50');

    act(() => usePool.setState({ stages: [step('a', { status: 'done' }), step('b'), step('c', { accepted: false }), step('d', { accepted: false })] }));
    expect(host.querySelector('.orch-status')?.textContent).toBe('Needs approval');
    expect(host.querySelector('.orch-need')?.textContent).toBe('2 needs approval');
  });
});

describe('orchestrator tabs', () => {
  beforeEach(() => {
    const core = new PanePoolCore();
    core.register('orch', 'run-1', 'orchestrator · claude');
    core.register('worker', 'run-1', 'Build worker');
    usePool.setState({
      core, orchestratorPaneId: 'orch',
      agents: [{ id: 'orch-agent', pane_id: 'orch', run_id: 'run-1', profile: 'orchestrator' }],
      messages: [{ id: 'm1', run_id: 'run-1', from: 'worker', to: 'orchestrator', subject: 'Done', message_type: 'handoff', body: 'Merged.', created_at: 'now' }],
      handles: { worker: { focus: vi.fn(), serialize: () => '', readVisible: () => 'WORKER-OUT', refit: vi.fn(), dispose: vi.fn() } },
    });
  });

  it('lists the orchestrator and every pane of the plan as tabs, then Messages and Terminals, and swaps panels while the terminal stays mounted', () => {
    act(() => root.render(<OrchView />));
    const heading = host.querySelector('.orch-agent-heading')!;
    const tabs = [...heading.querySelectorAll<HTMLButtonElement>('[role="tab"]')];
    expect(tabs.map((tab) => tab.textContent)).toEqual(['Orchestrator', 'Build worker', 'Messages1', 'Terminals1']);
    expect(tabs[0].getAttribute('title')).toBe('Orchestrator · Claude Code');
    expect(tabs[0].getAttribute('data-pane')).toBe('orch');
    expect(tabs[1].getAttribute('data-pane')).toBe('worker');
    expect(host.querySelector('.orch-side, .orch-inbox')).toBeNull();
    const terminal = () => host.querySelector('#orch-panel-terminal [data-terminal-pane="orch"]');
    const mounted = terminal();
    expect(mounted).not.toBeNull();

    click(tabs[2]);
    expect(tabs[2].getAttribute('aria-selected')).toBe('true');
    expect(host.querySelector('#orch-panel-messages')?.textContent).toContain('Merged.');
    expect(terminal()).toBe(mounted);
    expect(host.querySelector('#orch-panel-terminal')?.getAttribute('aria-hidden')).toBe('true');

    act(() => tabs[2].focus());
    press(tabs[2], 'ArrowRight');
    expect(tabs[3].getAttribute('aria-selected')).toBe('true');
    expect(document.activeElement).toBe(tabs[3]);
    expect(host.querySelector('#orch-panel-messages')).toBeNull();
    expect(host.querySelector('[aria-label="Build worker terminal output"]')?.textContent).toBe('WORKER-OUT');
    expect(terminal()).toBe(mounted);

    press(tabs[3], 'ArrowRight');
    expect(tabs[0].getAttribute('aria-selected')).toBe('true');
    expect(host.querySelector('#orch-panel-terminal')?.hasAttribute('aria-hidden')).toBe(false);
    expect(terminal()).toBe(mounted);

    // A worker tab shows that pane's terminal over the orchestrator's (which stays mounted); the Board then leaves the pane to this view.
    click(tabs[1]);
    expect(host.querySelector('#orch-panel-pane [data-terminal-pane="worker"]')).not.toBeNull();
    expect(host.querySelector('#orch-panel-pane')?.getAttribute('data-pane')).toBe('worker');
    expect(terminal()).toBe(mounted);
    expect(usePool.getState().orchViewPaneId).toBe('worker');
    click(tabs[0]);
    expect(host.querySelector('#orch-panel-pane')).toBeNull();
    expect(usePool.getState().orchViewPaneId).toBeNull();
  });
});
