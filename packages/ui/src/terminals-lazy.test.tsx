// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { OrchView } from './OrchView';
import { LazyBoard, loadTerminals } from './terminals-lazy';
import { tailSession } from './daemon';
import type * as Daemon from './daemon';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';

const xterm = vi.hoisted(() => ({ created: [] as Array<{ resets: number; host?: HTMLElement }> }));
// The terminals chunk arrives when the test opens this gate.
const gate = vi.hoisted(() => {
  let open = () => {};
  const opened = new Promise<void>((resolve) => { open = resolve; });
  return { opened, open: () => open() };
});

vi.mock('./terminals', async (importOriginal) => {
  await gate.opened;
  return importOriginal();
});
vi.mock('@xterm/xterm', () => ({
  Terminal: class {
    buffer = { active: { baseY: 0, viewportY: 0, getLine: () => undefined } };
    cols = 80;
    rows = 24;
    resets = 0;
    host?: HTMLElement;
    constructor() { xterm.created.push(this); }
    loadAddon() {}
    open(host: HTMLElement) { this.host = host; }
    reset() { this.resets += 1; }
    resize() {}
    write(_data: string, done?: () => void) { done?.(); }
    onTitleChange() { return { dispose() {} }; }
    onData() { return { dispose() {} }; }
    onScroll() { return { dispose() {} }; }
    onRender() { return { dispose() {} }; }
    attachCustomKeyEventHandler() {}
    registerLinkProvider() { return { dispose() {} }; }
    paste() {}
    scrollToLine() {}
    scrollToBottom() {}
    focus() {}
    dispose() {}
  },
}));
vi.mock('@xterm/addon-fit', () => ({ FitAddon: class { fit() {} } }));
vi.mock('@xterm/addon-serialize', () => ({ SerializeAddon: class { serialize() { return ''; } } }));
vi.mock('./daemon', async (importOriginal) => ({
  ...await importOriginal<typeof Daemon>(),
  tailSession: vi.fn(async () => ({ tail: 'hello\r\n', cursor: 7, truncated: false, alive: true })),
  sendSession: vi.fn().mockResolvedValue(undefined),
  resizeSession: vi.fn().mockResolvedValue(undefined),
}));

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

function Shell() {
  const view = usePool((s) => s.view);
  return (
    <>
      <div className="orch-slot" hidden={view !== 'orch'}><OrchView /></div>
      <LazyBoard onLaunch={vi.fn()} />
    </>
  );
}

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  const core = new PanePoolCore();
  core.register('coordinator', 'run-1', 'Coordinator');
  core.register('worker', 'run-1', 'Build worker');
  usePool.setState({
    core,
    conn: 'live',
    view: 'orch',
    agents: [
      { id: 'orch-agent', pane_id: 'coordinator', run_id: 'run-1', profile: 'orchestrator · omp' },
      { id: 'worker-agent', pane_id: 'worker', run_id: 'run-1', profile: 'worker' },
    ] as never,
    terminalFilter: 'all',
    maximizedId: null,
    orchestratorSpawnPending: false,
    orchestratorSpawnError: null,
    runId: 'run-1',
    runs: [{ id: 'run-1', title: 'Plan', settings: { granularity: 'balanced', worker_assignment: 'fresh', start_policy: 'auto', worktree_policy: 'main', keep_completed_workers: false } } as never],
    stages: [],
    attempts: [],
    messages: [],
    orchestratorPaneId: 'coordinator',
    paneMeta: { coordinator: { kind: 'agent', lifecycle: 'live' }, worker: { kind: 'agent', lifecycle: 'live' } },
    paneErrors: {},
    handles: {},
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('on-demand terminals chunk', () => {
  it('shows no loading flash, then mounts one xterm per pane with a single replay', async () => {
    act(() => root.render(<Shell />));
    // A fast load paints nothing extra; the slot and the board keep their place.
    expect(host.querySelector('.orch-agent-terminal .term')).not.toBeNull();
    expect(host.querySelector('.board')).not.toBeNull();
    expect(host.querySelector('.term-loading')).toBeNull();
    await act(async () => { await vi.advanceTimersByTimeAsync(100); });
    expect(host.querySelector('.term-loading')).toBeNull();
    // A slow one says so.
    await act(async () => { await vi.advanceTimersByTimeAsync(200); });
    expect(host.querySelector('.orch-agent-terminal .term-loading')?.textContent).toContain('loading terminal');
    expect(xterm.created).toHaveLength(0);

    gate.open();
    await act(async () => { await loadTerminals(); });
    await act(async () => { await vi.advanceTimersByTimeAsync(50); });
    expect(host.querySelector('.term-loading')).toBeNull();
    expect(xterm.created).toHaveLength(2);
    const orch = xterm.created.find((t) => t.host?.closest('.orch-agent-terminal'));
    expect(orch).toBeDefined();
    const replays = () => vi.mocked(tailSession).mock.calls.filter(([, agent, , after]) => agent === 'orch-agent' && after === undefined).length;
    expect(replays()).toBe(1);
    const resetsAfterBind = orch!.resets;

    // The loaded chunk renders synchronously: moving the orchestrator between slots keeps its xterm.
    await act(async () => { usePool.getState().setView('work'); await vi.advanceTimersByTimeAsync(50); });
    expect(orch!.host?.closest('.board .tile')).not.toBeNull();
    await act(async () => { usePool.getState().setView('orch'); await vi.advanceTimersByTimeAsync(50); });
    expect(orch!.host?.closest('.orch-agent-terminal')).not.toBeNull();
    expect(xterm.created).toHaveLength(2);
    expect(orch!.resets).toBe(resetsAfterBind);
    expect(replays()).toBe(1);
  });
});
