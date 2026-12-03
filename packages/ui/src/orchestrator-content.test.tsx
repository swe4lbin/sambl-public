// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { loadTerminals } from './terminals-lazy';
import { OrchView } from './OrchView';
import { Board } from './Board';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';

vi.mock('./PaneView', () => ({ PaneView: ({ id }: { id: string }) => <div data-terminal-pane={id}>Session output for {id}</div> }));

let host: HTMLDivElement;
Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

let root: Root;

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  const core = new PanePoolCore();
  core.register('coordinator', 'run-1', 'Coordinator');
  core.register('worker', 'run-1', 'Build worker');
  core.register('fresh-worker', 'run-1', 'Fresh worker');
  usePool.setState({
    core,
    conn: 'live',
    view: 'orch',
    agents: [{ id: 'orch-agent', pane_id: 'coordinator', run_id: 'run-1', profile: 'orchestrator · omp' }],
    terminalFilter: 'all',
    maximizedId: null,
    orchestratorSpawnPending: false,
    orchestratorSpawnError: null,
    runId: 'run-1',
    runs: [{ id: 'run-1', title: 'Plan', settings: { granularity: 'balanced', worker_assignment: 'fresh', start_policy: 'auto', worktree_policy: 'main', keep_completed_workers: false } } as never],
    stages: [],
    attempts: [],
    messages: [{
      id: 'message-1', run_id: 'run-1', from: 'worker', to: 'coordinator',
      subject: 'Build result', message_type: 'handoff', body: 'The build passed.\nReview the changes.', created_at: 'now',
    }],
    orchestratorPaneId: 'coordinator',
    paneMeta: {
      worker: { kind: 'agent', lifecycle: 'live', activityTitle: 'Building' },
      'fresh-worker': { kind: 'agent', lifecycle: 'live', activityTitle: 'Starting' },
    },
    handles: {
      worker: { focus: vi.fn(), serialize: () => '', readVisible: () => 'BUILD-OUTPUT\nReady', refit: vi.fn(), dispose: vi.fn() },
      'fresh-worker': { focus: vi.fn(), serialize: () => '', readVisible: () => 'FRESH-OUTPUT\nAgent connected', refit: vi.fn(), dispose: vi.fn() },
    },
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

// The terminals chunk (Board, PaneView) loads on demand; preload it so renders stay synchronous.
beforeAll(() => loadTerminals());

describe('orchestrator content presentation', () => {
  it('shows a named orchestrator in both tabs with only one terminal owner', () => {
    act(() => root.render(<><OrchView /><Board onLaunch={vi.fn()} /></>));
    const session = '[data-terminal-pane="coordinator"]';
    expect(host.querySelectorAll(session)).toHaveLength(1);
    expect(host.querySelector(`.orch-agent-terminal ${session}`)?.textContent).toBe('Session output for coordinator');
    expect(host.querySelector('.orch-agent-state')?.textContent).toBe('Active');

    act(() => usePool.getState().setView('work'));
    expect(host.querySelectorAll(session)).toHaveLength(1);
    expect(host.querySelector(`.board ${session}`)?.textContent).toBe('Session output for coordinator');
    expect(host.querySelector('.pane-role-orchestrator')?.closest('.tile')?.querySelector(session)).not.toBeNull();

    act(() => usePool.getState().setView('orch'));
    expect(host.querySelectorAll(session)).toHaveLength(1);
    expect(host.querySelector(`.orch-agent-terminal ${session}`)?.textContent).toBe('Session output for coordinator');
  });

  it('keeps the orchestrator terminal mounted in the Plan view across a trip Home', () => {
    act(() => root.render(<><OrchView /><Board onLaunch={vi.fn()} /></>));
    const session = '[data-terminal-pane="coordinator"]';
    const node = host.querySelector(session);
    expect(node?.closest('.orch-agent-terminal')).not.toBeNull();

    act(() => usePool.getState().goHome());
    expect(host.querySelectorAll(session)).toHaveLength(1);
    expect(host.querySelector(session)).toBe(node);

    act(() => usePool.getState().setView('orch'));
    expect(host.querySelector(session)).toBe(node);
  });

  it('labels the orchestrator state from plan-status: demo reads Not live, not Demo', () => {
    act(() => usePool.setState({ conn: 'demo' }));
    act(() => root.render(<OrchView />));
    expect(host.querySelector('.orch-agent-state')?.textContent).toBe('Not live');

    act(() => usePool.setState({ conn: 'live', orchestratorSpawnError: 'spawn failed' }));
    expect(host.querySelector('.orch-agent-state')?.textContent).toBe('Failed');

    act(() => usePool.setState({ orchestratorSpawnError: null, agents: [], orchestratorSpawnPending: true }));
    expect(host.querySelector('.orch-agent-state')?.textContent).toBe('Starting');

    act(() => usePool.setState({ orchestratorSpawnPending: false }));
    expect(host.querySelector('.orch-agent-state')?.textContent).toBe('Unavailable');
  });

  it('marks a message whose recipient finished as undeliverable, still readable', () => {
    act(() => usePool.setState((s) => ({ messages: [{ ...s.messages[0], undeliverable: 'recipient finished (attempt-7 succeeded)' }] })));
    act(() => root.render(<OrchView />));
    act(() => host.querySelector<HTMLElement>('#orch-tab-messages')!.click());
    expect(host.querySelector('.orch-message-undeliverable')?.textContent).toBe('Undeliverable: recipient finished (attempt-7 succeeded)');
    expect(host.querySelector('.orch-message p')?.textContent).toBe('The build passed.\nReview the changes.');
  });

  it('shows full agent message text and open terminal output after view re-renders', () => {
    // Messages and terminals are tabs over the orchestrator terminal.
    const tab = (id: string) => act(() => host.querySelector<HTMLElement>(`#orch-tab-${id}`)!.click());
    act(() => root.render(<OrchView />));
    tab('messages');
    expect(host.querySelector('.orch-message p')?.textContent).toBe('The build passed.\nReview the changes.');
    expect(host.querySelector('.orch-message-undeliverable')).toBeNull();
    tab('terminals');
    expect(host.querySelector('[aria-label="Build worker terminal output"]')?.textContent).toBe('BUILD-OUTPUT\nReady');
    expect(host.querySelector('[aria-label="Fresh worker terminal output"]')?.textContent).toBe('FRESH-OUTPUT\nAgent connected');

    act(() => usePool.getState().setView('work'));
    act(() => usePool.getState().setView('orch'));
    tab('messages');
    expect(host.querySelector('.orch-message p')?.textContent).toBe('The build passed.\nReview the changes.');
    tab('terminals');
    expect(host.querySelector('[aria-label="Build worker terminal output"]')?.textContent).toBe('BUILD-OUTPUT\nReady');
    expect(host.querySelector('[aria-label="Fresh worker terminal output"]')?.textContent).toBe('FRESH-OUTPUT\nAgent connected');
  });
});
