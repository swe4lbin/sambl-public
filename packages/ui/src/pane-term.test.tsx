// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { disposeTermSessions, PaneView, TERM_CAP, termCount } from './PaneView';
import { OrchView } from './OrchView';
import { Board } from './Board';
import { resizeSession, tailSession } from './daemon';
import type * as Daemon from './daemon';
import { PanePoolCore } from './pool-core';
import { mainView, usePool } from './store';
import { Overview } from './Overview';
import { createPtySizer } from './term-bind';
import { loadTerminals } from './terminals-lazy';

const xterm = vi.hoisted(() => ({ created: [] as Array<{ resets: number; disposals: number; host?: HTMLElement; output: HTMLElement }> }));

vi.mock('@xterm/xterm', () => ({
  Terminal: class {
    buffer = { active: { baseY: 0, viewportY: 0, getLine: () => undefined } };
    cols = 80;
    rows = 24;
    resets = 0;
    disposals = 0;
    host?: HTMLElement;
    output = document.createElement('pre');
    constructor() { xterm.created.push(this); }
    loadAddon(addon: { activate?: (term: unknown) => void }) { addon.activate?.(this); }
    open(host: HTMLElement) { this.host = host; host.append(this.output); }
    reset() { this.resets += 1; this.output.textContent = ''; }
    resize(cols: number, rows: number) { this.cols = cols; this.rows = rows; }
    write(data: string, done?: () => void) {
      if (this.disposals) throw new Error('write after terminal disposal');
      this.output.append(document.createTextNode(data));
      done?.();
    }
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
    dispose() { this.disposals += 1; }
  },
}));
// Fits to 10×20 px cells of the host, as the real addon measures its parent.
vi.mock('@xterm/addon-fit', () => ({
  FitAddon: class {
    term?: { host?: HTMLElement; cols: number; rows: number; resize(cols: number, rows: number): void };
    activate(term: never) { this.term = term; }
    fit() {
      const host = this.term?.host;
      if (!host || !this.term) return;
      const cols = Math.floor(host.clientWidth / 10);
      const rows = Math.floor(host.clientHeight / 20);
      if (cols !== this.term.cols || rows !== this.term.rows) this.term.resize(cols, rows);
    }
  },
}));
vi.mock('@xterm/addon-serialize', () => ({ SerializeAddon: class { serialize() { return ''; } } }));
vi.mock('./daemon', async (importOriginal) => ({
  ...await importOriginal<typeof Daemon>(),
  tailSession: vi.fn(),
  sendSession: vi.fn().mockResolvedValue(undefined),
  resizeSession: vi.fn().mockResolvedValue(undefined),
  postCmd: vi.fn().mockResolvedValue({}),
}));

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

/** jsdom has no layout: a box is the nearest `data-w`/`data-h`, or 0 inside anything hidden. */
function box(el: HTMLElement, axis: 'w' | 'h'): number {
  for (let node: HTMLElement | null = el; node; node = node.parentElement) {
    if (node.hidden || node.style.display === 'none' || node.classList.contains('pool-hidden') || node.classList.contains('pane-hidden')) return 0;
  }
  return Number(el.closest<HTMLElement>(`[data-${axis}]`)?.dataset[axis] ?? 0);
}

function Shell() {
  const view = usePool(mainView);
  return (
    <>
      <div className="orch-slot" hidden={view !== 'orch'} data-w="1200" data-h="600"><OrchView /></div>
      <div data-w="800" data-h="400"><Board onLaunch={vi.fn()} /></div>
      <div data-w="1200" data-h="800"><Overview /></div>
    </>
  );
}

let host: HTMLDivElement;
let root: Root;
let focused = true;

const sizesSent = () => vi.mocked(resizeSession).mock.calls.map(([, agent, cols, rows]) => `${agent} ${cols}x${rows}`);
const frame = () => act(async () => { await vi.advanceTimersByTimeAsync(200); });
const setView = (view: 'orch' | 'work' | 'home') => act(async () => {
  usePool.getState().setView(view);
  await vi.advanceTimersByTimeAsync(200);
});
const orchestratorTerm = () => host.querySelector('.term-host');

// OrchView's slot comes from the on-demand terminals chunk (terminals-lazy.test covers the cold load).
beforeAll(() => loadTerminals());

beforeEach(() => {
  vi.useFakeTimers();
  xterm.created.length = 0;
  vi.mocked(tailSession).mockReset();
  vi.mocked(tailSession).mockImplementation(async (_base, agent, _max, after) => (
    after === undefined
      ? { tail: Array.from({ length: 120 }, (_, i) => `${agent} line ${i + 1}\r\n`).join(''), cursor: 120, truncated: false, alive: true }
      : { tail: '', cursor: 120, truncated: false, alive: true }
  ));
  vi.mocked(resizeSession).mockClear();
  focused = true;
  vi.spyOn(document, 'hasFocus').mockImplementation(() => focused);
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} });
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockImplementation(function (this: HTMLElement) { return box(this, 'w'); });
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) { return box(this, 'h'); });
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
    paneMeta: {
      coordinator: { kind: 'agent', lifecycle: 'live' },
      worker: { kind: 'agent', lifecycle: 'live' },
    },
    paneErrors: {},
    handles: {},
  });
});

afterEach(() => {
  act(() => root.unmount());
  disposeTermSessions();
  host.remove();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe('one xterm per pane', () => {
  it('keeps the same orchestrator xterm through Plan -> Terminals -> Overview (all terminals) -> Terminals -> Plan without a reset or rebind', async () => {
    await act(async () => root.render(<Shell />));
    await frame();
    const term = orchestratorTerm();
    const instance = xterm.created.find((t) => t.host === term);
    expect(instance).toBeDefined();
    expect(term?.closest('.orch-agent-terminal')).not.toBeNull();
    expect(term?.textContent).toContain('orch-agent line 1\r\n');
    const resetsAfterBind = instance!.resets;
    const replays = () => vi.mocked(tailSession).mock.calls.filter(([, agent, , after]) => agent === 'orch-agent' && after === undefined).length;
    expect(replays()).toBe(1);

    await setView('work');
    expect(term?.closest('.board .tile')).not.toBeNull();
    expect(term?.isConnected).toBe(true);
    // The Overview lies over Terminals, which keeps the xterm until the all-terminals tab borrows it.
    await setView('home');
    expect(term?.closest('.board .tile')).not.toBeNull();
    await act(async () => { usePool.getState().setHomeTab('terminals'); await vi.advanceTimersByTimeAsync(200); });
    expect(term?.closest('.hc-tiles .tile')).not.toBeNull();
    // Closing it from there returns to the plan's Terminals: the board tile gets the xterm back.
    await act(async () => { usePool.getState().leaveHome(); await vi.advanceTimersByTimeAsync(200); });
    expect(usePool.getState().view).toBe('work');
    expect(term?.closest('.board .tile')).not.toBeNull();
    await setView('orch');
    expect(term?.closest('.orch-agent-terminal')).not.toBeNull();

    // Same node, same instance, the replayed lines intact, no new xterm, no reset, no replay.
    expect(host.querySelectorAll('.term-host')).toHaveLength(2);
    expect(orchestratorTerm()).toBe(term);
    expect(xterm.created.filter((t) => t.host?.closest('.orch-agent-terminal') || t.host === term)).toEqual([instance]);
    expect(xterm.created).toHaveLength(2);
    expect(instance!.resets).toBe(resetsAfterBind);
    expect(instance!.disposals).toBe(0);
    expect(replays()).toBe(1);
    expect(term?.textContent).toContain('orch-agent line 1\r\n');
    expect(term?.textContent).toContain('orch-agent line 120\r\n');
    expect(host.querySelector('.orch-agent-terminal .tphold')).toBeNull();
  });

  it('keeps its scrollback through a daemon outage and replays only for a new agent', async () => {
    await act(async () => root.render(<Shell />));
    await frame();
    const replays = () => vi.mocked(tailSession).mock.calls.filter(([, agent, , after]) => agent === 'orch-agent' && after === undefined).length;
    await setView('work');
    await setView('orch');
    expect(replays()).toBe(1);
    const [orchestrator] = xterm.created;
    const resets = orchestrator.resets;
    await act(async () => usePool.setState({ conn: 'offline' }));
    await act(async () => usePool.setState({ conn: 'live' }));
    await frame();
    expect(replays()).toBe(1);
    expect(orchestrator.resets).toBe(resets);
    expect(xterm.created).toHaveLength(2);
  });

  it('disposes each xterm exactly once, when its pane closes', async () => {
    await act(async () => root.render(<Shell />));
    await setView('work');
    const [orchestrator, worker] = xterm.created;
    await act(async () => usePool.getState().closePane('worker'));
    expect(worker.disposals).toBe(1);
    expect(orchestrator.disposals).toBe(0);
    // Switching views afterwards neither recreates nor disposes anything again.
    await setView('orch');
    await setView('work');
    expect(worker.disposals).toBe(1);
    expect(orchestrator.disposals).toBe(0);
    expect(xterm.created).toHaveLength(2);
    expect(usePool.getState().handles.worker).toBeUndefined();

    // A pane that leaves the pool (a finished worker) is disposed too, once.
    await act(async () => {
      usePool.getState().core.remove('coordinator');
      usePool.setState({});
    });
    expect(orchestrator.disposals).toBe(1);
    await act(async () => root.unmount());
    root = createRoot(host);
    disposeTermSessions();
    expect(orchestrator.disposals).toBe(1);
    expect(worker.disposals).toBe(1);
  });
});

describe('PTY size contention', () => {
  it('lets only shown panes of the focused window send session-resize', async () => {
    await act(async () => root.render(<Shell />));
    await frame();
    // Plan view: the orchestrator is shown at 1200×600, the worker's board is hidden.
    expect(sizesSent()).toEqual(['orch-agent 120x30']);

    await setView('work');
    expect(sizesSent().sort()).toEqual(['orch-agent 120x30', 'orch-agent 80x20', 'worker-agent 80x20']);

    // Home hides both panes: nothing is sent. Coming back at the same size sends nothing either.
    vi.mocked(resizeSession).mockClear();
    await setView('home');
    await setView('work');
    expect(sizesSent()).toEqual([]);

    // A maximized orchestrator hides the worker tile: the worker never resizes.
    await act(async () => {
      usePool.getState().toggleMaximize('coordinator');
      await vi.advanceTimersByTimeAsync(200);
    });
    await act(async () => {
      host.querySelector<HTMLElement>('[data-w="800"]')!.dataset.w = '1000';
      for (const handle of Object.values(usePool.getState().handles)) handle.refit();
      await vi.advanceTimersByTimeAsync(200);
    });
    expect(sizesSent()).toEqual(['orch-agent 100x20']);
  });

  it('sends one resize once the layout settles, not one per intermediate size', async () => {
    await act(async () => root.render(<Shell />));
    await setView('work');
    vi.mocked(resizeSession).mockClear();
    const board = host.querySelector<HTMLElement>('[data-w="800"]')!;
    const refitAll = () => { for (const handle of Object.values(usePool.getState().handles)) handle.refit(); };
    await act(async () => {
      for (const width of ['900', '950', '1000']) {
        board.dataset.w = width;
        refitAll();
        await vi.advanceTimersByTimeAsync(50);
      }
      await vi.advanceTimersByTimeAsync(200);
    });
    expect(sizesSent().sort()).toEqual(['orch-agent 100x20', 'worker-agent 100x20']);
  });

  it('never resizes from a background window, and claims the size on focus', async () => {
    focused = false;
    await act(async () => root.render(<Shell />));
    await frame();
    await setView('work');
    await act(async () => {
      host.querySelector<HTMLElement>('[data-w="800"]')!.dataset.w = '600';
      for (const handle of Object.values(usePool.getState().handles)) handle.refit();
      await vi.advanceTimersByTimeAsync(200);
    });
    expect(sizesSent()).toEqual([]);

    focused = true;
    await act(async () => {
      window.dispatchEvent(new Event('focus'));
      await vi.advanceTimersByTimeAsync(200);
    });
    expect(sizesSent().sort()).toEqual(['orch-agent 60x20', 'worker-agent 60x20']);
  });

  it('lets a window that sees another window hold the claim stay out until its pane is clicked', async () => {
    const other = new BroadcastChannel('sambl-pty-size');
    const probe = new BroadcastChannel('sambl-pty-size');
    try {
      await act(async () => root.render(<Shell />));
      await setView('work');
      vi.mocked(resizeSession).mockClear();
      // Another window claims the orchestrator's PTY.
      const delivered = new Promise((resolve) => { probe.onmessage = resolve; });
      other.postMessage({ type: 'claim', agentId: 'orch-agent', window: 'other-window' });
      await act(async () => { await delivered; });
      host.querySelector<HTMLElement>('[data-w="800"]')!.dataset.w = '700';
      await act(async () => {
        window.dispatchEvent(new Event('focus'));
        await vi.advanceTimersByTimeAsync(200);
      });
      // Only the worker, which nobody else claimed, follows this window's size.
      expect(sizesSent()).toEqual(['worker-agent 70x20']);

      // Clicking the orchestrator's pane here takes the claim back.
      await act(async () => {
        host.querySelector('.tile .term-host')!.dispatchEvent(new Event('pointerdown', { bubbles: true }));
        await vi.advanceTimersByTimeAsync(200);
      });
      expect(sizesSent()).toEqual(['worker-agent 70x20', 'orch-agent 70x20']);
    } finally {
      other.close();
      probe.close();
    }
  });

  it('does not take another window\'s claim when a view focuses the terminal, only on a keystroke', async () => {
    const other = new BroadcastChannel('sambl-pty-size');
    const probe = new BroadcastChannel('sambl-pty-size');
    try {
      await act(async () => root.render(<Shell />));
      await setView('work');
      vi.mocked(resizeSession).mockClear();
      const delivered = new Promise((resolve) => { probe.onmessage = resolve; });
      other.postMessage({ type: 'claim', agentId: 'orch-agent', window: 'other-window' });
      await act(async () => { await delivered; });
      host.querySelector<HTMLElement>('[data-w="800"]')!.dataset.w = '700';
      const orchHost = host.querySelector('.tile .term-host')!;
      // Opening a view focuses its terminal: focus events alone keep the other window's claim.
      await act(async () => {
        orchHost.dispatchEvent(new FocusEvent('focusin', { bubbles: true }));
        for (const handle of Object.values(usePool.getState().handles)) handle.refit();
        await vi.advanceTimersByTimeAsync(200);
      });
      expect(sizesSent()).toEqual(['worker-agent 70x20']);

      // Typing into the pane is the user working in this window: it takes the claim.
      await act(async () => {
        orchHost.dispatchEvent(new KeyboardEvent('keydown', { key: 'a', bubbles: true }));
        await vi.advanceTimersByTimeAsync(200);
      });
      expect(sizesSent()).toEqual(['worker-agent 70x20', 'orch-agent 70x20']);
    } finally {
      other.close();
      probe.close();
    }
  });

  it('hands the claim between windows and tells new windows who holds it', () => {
    const hub: Array<{ onmessage: ((event: { data: unknown }) => void) | null; postMessage(message: unknown): void }> = [];
    const channel = () => {
      const ch = {
        onmessage: null as ((event: { data: unknown }) => void) | null,
        postMessage(message: unknown) { for (const peer of hub) if (peer !== ch) peer.onmessage?.({ data: structuredClone(message) }); },
      };
      hub.push(ch);
      return ch;
    };
    const sendA = vi.fn().mockResolvedValue(undefined);
    const sendB = vi.fn().mockResolvedValue(undefined);
    const on = { shown: true, active: true };
    const a = createPtySizer(sendA, channel(), 'A');
    const b = createPtySizer(sendB, channel(), 'B');

    // Hidden panes and background windows never send.
    expect(a.publish('s', 100, 30, { shown: false, active: true })).toBe(false);
    expect(a.publish('s', 100, 30, { shown: true, active: false })).toBe(false);
    // The first window to show it focused takes the claim; the other stays out even when focused.
    expect(a.publish('s', 100, 30, on)).toBe(true);
    expect(b.owns('s')).toBe(false);
    expect(b.publish('s', 80, 20, on)).toBe(false);
    // Same size again: no resize, no repaint.
    expect(a.publish('s', 100, 30, on)).toBe(false);
    // The user clicks the pane in B: B sizes it, A stops.
    b.claim('s');
    expect(a.publish('s', 90, 30, on)).toBe(false);
    expect(b.publish('s', 80, 20, on)).toBe(true);
    // A window opened later learns B's claim and the PTY's size.
    const c = createPtySizer(vi.fn().mockResolvedValue(undefined), channel(), 'C');
    expect(c.owns('s')).toBe(false);
    expect(c.known('s')).toEqual({ cols: 80, rows: 20 });
    // B closes: its claims are free again.
    b.release();
    expect(a.publish('s', 90, 30, on)).toBe(true);
    expect(sendA.mock.calls).toEqual([['s', 100, 30], ['s', 90, 30]]);
    expect(sendB.mock.calls).toEqual([['s', 80, 20]]);
  });

  it('sends a size it already sent again when the daemon says the PTY has another', () => {
    const send = vi.fn().mockResolvedValue(undefined);
    const sizer = createPtySizer(send, undefined, 'A');
    const on = { shown: true, active: true };
    expect(sizer.publish('s', 100, 30, on)).toBe(true);
    expect(sizer.publish('s', 100, 30, { ...on, actual: { cols: 100, rows: 30 } })).toBe(false);
    // The phone (or a respawn at the default size) changed the PTY behind this window's back.
    expect(sizer.publish('s', 100, 30, { ...on, actual: { cols: 40, rows: 20 } })).toBe(true);
    expect(send.mock.calls).toEqual([['s', 100, 30], ['s', 100, 30]]);
  });
});

describe('xterm cap', () => {
  it('disposes the least recently shown parked terminals beyond the cap, and a shown one again replays', async () => {
    const ids = Array.from({ length: TERM_CAP + 3 }, (_, i) => `parked-${i}`);
    for (const id of ids) usePool.getState().core.register(id, 'run-2', id);
    usePool.setState((s) => ({ agents: [...s.agents, ...ids.map((id) => ({ id: `${id}-agent`, pane_id: id, run_id: 'run-2', profile: 'worker' }))] as never }));
    const show = async (id: string) => {
      const slot = document.createElement('div');
      host.append(slot);
      const slotRoot = createRoot(slot);
      await act(async () => slotRoot.render(<PaneView id={id} />));
      await act(async () => slotRoot.unmount());
      slot.remove();
    };
    for (const id of ids) await show(id);
    expect(termCount()).toBe(TERM_CAP);
    expect(xterm.created.slice(0, 3).map((t) => t.disposals)).toEqual([1, 1, 1]);
    expect(xterm.created.slice(3).every((t) => t.disposals === 0)).toBe(true);
    // The panes stay in the pool; only their xterms went.
    expect(usePool.getState().core.has('parked-0')).toBe(true);

    const replays = () => vi.mocked(tailSession).mock.calls.filter(([, agent, , after]) => agent === 'parked-0-agent' && after === undefined).length;
    expect(replays()).toBe(1);
    await show('parked-0');
    expect(replays()).toBe(2);
    expect(termCount()).toBe(TERM_CAP);
    // The next least recently shown went to make room.
    expect(xterm.created[3]!.disposals).toBe(1);
  });
});
