// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PaneView, disposeTermSessions } from './PaneView';
import { tailSession } from './daemon';
import type * as Daemon from './daemon';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';
import type { TailResult } from './daemon';

/** Each terminal write with the rows the terminal had then. */
const writes = vi.hoisted(() => [] as Array<{ data: string; rows: number }>);
vi.mock('@xterm/xterm', () => ({
  Terminal: class {
    buffer = { active: { baseY: 0, viewportY: 0 } };
    cols = 80;
    rows = 24;
    private output = document.createElement('pre');
    private disposed = false;
    loadAddon(addon: { activate?: (term: unknown) => void }) { addon.activate?.(this); }
    open(host: HTMLElement) { host.append(this.output); }
    resize(cols: number, rows: number) { this.cols = cols; this.rows = rows; }
    reset() { this.output.textContent = ''; }
    write(data: string, done?: () => void) {
      if (this.disposed) throw new Error('write after terminal disposal');
      writes.push({ data, rows: this.rows });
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
    dispose() { this.disposed = true; this.output.remove(); }
  },
}));
// Fits every terminal to a 30-row tile.
vi.mock('@xterm/addon-fit', () => ({
  FitAddon: class {
    private term: { rows: number } | null = null;
    activate(term: { rows: number }) { this.term = term; }
    fit() { if (this.term) this.term.rows = 30; }
  },
}));
vi.mock('@xterm/addon-serialize', () => ({ SerializeAddon: class { serialize() { return ''; } } }));
vi.mock('./daemon', async (importOriginal) => ({
  ...await importOriginal<typeof Daemon>(),
  tailSession: vi.fn(),
  sendSession: vi.fn().mockResolvedValue(undefined),
  resizeSession: vi.fn().mockResolvedValue(undefined),
}));

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
let host: HTMLDivElement;
let root: Root;

function pendingTail() {
  let resolve!: (chunk: TailResult) => void;
  const promise = new Promise<TailResult>((done) => { resolve = done; });
  return { promise, resolve };
}

beforeEach(() => {
  writes.length = 0;
  vi.useFakeTimers();
  vi.mocked(tailSession).mockReset();
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  const core = new PanePoolCore();
  core.register('pane', 'run', 'Coordinator');
  usePool.setState({
    core,
    conn: 'live',
    agents: [{ id: 'agent-1', pane_id: 'pane' } as never],
    handles: {},
    paneErrors: {},
    paneMeta: {},
  });
});

afterEach(() => {
  act(() => root.unmount());
  disposeTermSessions();
  host.remove();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('PaneView live binding', () => {
  it('keeps the attached terminal and error overlay until a failed tail retry recovers', async () => {
    const retry = pendingTail();
    vi.mocked(tailSession)
      .mockRejectedValueOnce(new Error('temporary tail failure'))
      .mockReturnValueOnce(retry.promise);

    await act(async () => root.render(<PaneView id="pane" title="Coordinator" />));
    const terminalHost = host.querySelector('.term');
    expect(terminalHost?.isConnected).toBe(true);
    expect(host.querySelector('[role="alert"]')?.textContent).toContain('bind failed');

    await act(async () => { await vi.advanceTimersByTimeAsync(300); });
    expect(host.querySelector('.term')).toBe(terminalHost);
    expect(host.querySelector('[role="alert"]')?.textContent).toContain('bind failed');

    await act(async () => {
      retry.resolve({ tail: 'Recovered orchestrator output', cursor: 29, truncated: false, alive: true });
    });
    expect(host.querySelector('.term')).toBe(terminalHost);
    expect(terminalHost?.isConnected).toBe(true);
    expect(host.querySelector('.term pre')?.textContent).toBe('Recovered orchestrator output');
    expect(host.querySelector('.tphold')).toBeNull();
  });

  it('clears stale errors on reconnect and excludes old-agent output after replacement', async () => {
    const reconnect = pendingTail();
    const replacement = pendingTail();
    vi.mocked(tailSession)
      .mockRejectedValueOnce(new Error('temporary tail failure'))
      .mockReturnValueOnce(reconnect.promise)
      .mockReturnValueOnce(replacement.promise);

    await act(async () => root.render(<PaneView id="pane" />));
    expect(host.querySelector('[role="alert"]')).not.toBeNull();
    await act(async () => usePool.setState({ conn: 'offline' }));
    expect(host.querySelector('[data-state="offline"]')?.textContent).toContain('daemon offline');
    await act(async () => usePool.setState({ conn: 'live' }));
    expect(host.querySelector('[role="alert"]')).toBeNull();
    expect(host.querySelector('[data-state="waiting"]')).not.toBeNull();

    await act(async () => usePool.setState({ agents: [{ id: 'agent-2', pane_id: 'pane' } as never] }));
    await act(async () => {
      reconnect.resolve({ tail: 'Stale agent output', cursor: 18, truncated: false, alive: true });
    });
    expect(host.querySelector('.term pre')?.textContent).toBe('');
    expect(host.querySelector('[data-state="waiting"]')).not.toBeNull();
    await act(async () => {
      replacement.resolve({ tail: 'Replacement output', cursor: 18, truncated: false, alive: true });
    });
    expect(host.querySelector('.term pre')?.textContent).toBe('Replacement output');
    expect(host.querySelector('.tphold')).toBeNull();

    // A stream blip keeps a terminal with output bound: its scrollback stays
    // under a strip, nothing is reset or replayed, and it resumes from its cursor.
    const tails = vi.mocked(tailSession).mock.calls.length;
    await act(async () => usePool.setState({ conn: 'offline', reconnecting: true }));
    expect(host.querySelector('.term pre')?.textContent).toBe('Replacement output');
    expect(host.querySelector('.tpbanner')?.textContent).toContain('reconnecting');
    expect(host.querySelector('.tphold')).toBeNull();
    await act(async () => usePool.setState({ conn: 'live', reconnecting: false }));
    expect(host.querySelector('.term pre')?.textContent).toBe('Replacement output');
    expect(host.querySelector('.tpbanner')).toBeNull();
    expect(vi.mocked(tailSession).mock.calls.slice(tails).filter(([, , , after]) => after === undefined)).toHaveLength(0);
  });

  it('writes the first replay at the PTY size', async () => {
    usePool.setState({ paneMeta: { pane: { size: { cols: 80, rows: 13 } } as never } });
    const replay = pendingTail();
    vi.mocked(tailSession).mockReturnValueOnce(replay.promise);
    await act(async () => root.render(<PaneView id="pane" />));
    // ConPTY repainted its 13-row screen: the replay must land at that size, not at xterm's default 24 rows.
    await act(async () => { replay.resolve({ tail: '\x1b[Hscroll-590\r\n>', cursor: 20, truncated: false, alive: true }); });
    expect(writes.map((write) => write.rows)).toEqual([13]);
  });
});
