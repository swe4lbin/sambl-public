// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Board, terminalPaneRole } from './Board';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';

vi.mock('./PaneView', () => ({ PaneView: ({ title }: { title: string }) => <div>{title} content</div> }));

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  const core = new PanePoolCore();
  core.register('orch-pane', 'run-1', 'Coordinator');
  core.register('worker-pane', 'run-1', 'Build worker');
  core.register('shell-pane', 'run-1', 'Dev shell');
  usePool.setState({
    core,
    runId: 'run-1',
    view: 'work',
    conn: 'live',
    orchestratorPaneId: 'orch-pane',
    terminalFilter: 'all',
    paneMeta: {
      'orch-pane': { kind: 'agent', lifecycle: 'live' },
      'worker-pane': { kind: 'agent', lifecycle: 'live' },
      'shell-pane': { kind: 'terminal', lifecycle: 'live' },
    },
    maximizedId: null,
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('terminal pane roles', () => {
  it('assigns roles from orchestrator identity and pane type', () => {
    expect(terminalPaneRole('orchestrator', 'orchestrator', 'agent')).toBe('Orchestrator');
    expect(terminalPaneRole('worker', 'orchestrator', 'agent')).toBe('Worker');
    expect(terminalPaneRole('shell', 'orchestrator', 'terminal')).toBe('Shell');
    expect(terminalPaneRole('unclassified', null, 'unknown')).toBe('Terminal');
  });

  it('renders readable role labels in each terminal header without replacing pane content', () => {
    act(() => root.render(<Board onLaunch={vi.fn()} />));

    const headers = [...host.querySelectorAll('.tile')].map((tile) => ({
      label: tile.querySelector('.pane-role')?.textContent,
      content: tile.querySelector('.tbody')?.textContent,
    }));
    expect(headers).toEqual([
      { label: 'Orchestrator', content: 'Coordinator content' },
      { label: 'Worker', content: 'Build worker content' },
      { label: 'Shell', content: 'Dev shell content' },
    ]);
    expect(host.querySelector('.pane-role-orchestrator')?.textContent).toBe('Orchestrator');
  });

  it('badges a session agent Session, and Orchestrator once promoted (F4)', () => {
    expect(terminalPaneRole('session-agent', 'orchestrator', 'agent', true)).toBe('Session');
    expect(terminalPaneRole('session-shell', 'orchestrator', 'terminal', true)).toBe('Shell');
    expect(terminalPaneRole('promoted', 'promoted', 'agent', true)).toBe('Orchestrator');

    usePool.getState().core.register('session-agent', 'session-1', 'claude');
    usePool.getState().core.register('session-shell', 'session-1', 'terminal');
    usePool.setState({
      view: 'session',
      sessionId: 'session-1',
      sessions: [{ id: 'session-1', title: 'Fix login', root: 'C:/repo', agentCli: 'claude', mode: 'worktree', state: 'open', cwd: 'C:/wt/session-1', archived: false }],
      paneMeta: { ...usePool.getState().paneMeta, 'session-agent': { kind: 'agent', lifecycle: 'live' }, 'session-shell': { kind: 'terminal', lifecycle: 'live' } },
    });
    act(() => root.render(<Board onLaunch={vi.fn()} />));
    expect([...host.querySelectorAll('.tile .pane-role')].map((chip) => chip.textContent)).toEqual(['Session', 'Shell']);
  });
});

describe('closing a tile', () => {
  const tile = (title: string) => [...host.querySelectorAll<HTMLElement>('.tile')].find((t) => t.querySelector('.nm')?.textContent === title)!;

  it('asks before stopping a live agent, and closes a plain shell right away', () => {
    const closePane = vi.fn();
    usePool.setState({
      closePane,
      agents: [
        { id: 'ag-worker', pane_id: 'worker-pane', run_id: 'run-1', profile: 'worker' },
        { id: 'ag-shell', pane_id: 'shell-pane', run_id: 'run-1', profile: 'shell' },
      ] as never,
    });
    act(() => root.render(<Board onLaunch={vi.fn()} />));

    act(() => tile('Build worker').querySelector<HTMLButtonElement>('[aria-label="Close Build worker"]')!.click());
    expect(closePane).not.toHaveBeenCalled();
    const confirm = tile('Build worker').querySelector('.close-confirm')!;
    expect(confirm.textContent).toContain('Stop the agent and close?');
    act(() => [...confirm.querySelectorAll('button')].find((b) => b.textContent === 'Cancel')!.click());
    expect(tile('Build worker').querySelector('.close-confirm')).toBeNull();
    expect(closePane).not.toHaveBeenCalled();

    act(() => tile('Build worker').querySelector<HTMLButtonElement>('[aria-label="Close Build worker"]')!.click());
    act(() => [...tile('Build worker').querySelectorAll('.close-confirm button')].find((b) => b.textContent === 'Close')!.dispatchEvent(new MouseEvent('click', { bubbles: true })));
    expect(closePane).toHaveBeenCalledWith('worker-pane');

    act(() => tile('Dev shell').querySelector<HTMLButtonElement>('[aria-label="Close Dev shell"]')!.click());
    expect(closePane).toHaveBeenLastCalledWith('shell-pane');
  });

  it('keeps a throwing pane to its own tile', () => {
    const spy = vi.spyOn(console, 'error').mockImplementation(() => {});
    usePool.setState((s) => ({ paneMeta: { ...s.paneMeta, 'worker-pane': { kind: 'agent', lifecycle: 'sleeping', sleep: { get reason(): string { throw new Error('bad sleep record'); } } as never } } }));
    act(() => root.render(<Board onLaunch={vi.fn()} />));
    expect(tile('Build worker').querySelector('.error-boundary')?.textContent).toContain('Build worker failed to render');
    expect(tile('Dev shell').querySelector('.tbody')?.textContent).toBe('Dev shell content');
    spy.mockRestore();
  });
});
