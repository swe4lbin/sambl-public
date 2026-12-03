// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { disposeTermSessions, handleShellDragDrop, PaneView } from './PaneView';
import { sendSession, tailSession } from './daemon';
import type * as Daemon from './daemon';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';

// xterm's paste(): bracketed (the agent asked for it), emitted through onData.
vi.mock('@xterm/xterm', () => ({
  Terminal: class {
    buffer = { active: { baseY: 0, viewportY: 0, getLine: () => undefined } };
    cols = 80;
    rows = 24;
    private data: ((data: string) => void) | null = null;
    loadAddon(addon: { activate?: (term: unknown) => void }) { addon.activate?.(this); }
    open(host: HTMLElement) { host.append(document.createElement('textarea')); }
    reset() {}
    resize() {}
    write(_data: string, done?: () => void) { done?.(); }
    onTitleChange() { return { dispose() {} }; }
    onData(cb: (data: string) => void) { this.data = cb; return { dispose: () => { this.data = null; } }; }
    onScroll() { return { dispose() {} }; }
    onRender() { return { dispose() {} }; }
    attachCustomKeyEventHandler() {}
    registerLinkProvider() { return { dispose() {} }; }
    paste(text: string) { this.data?.(`\x1b[200~${text}\x1b[201~`); }
    scrollToLine() {}
    scrollToBottom() {}
    focus() {}
    dispose() {}
  },
}));
vi.mock('@xterm/addon-fit', () => ({ FitAddon: class { activate() {} fit() {} } }));
vi.mock('@xterm/addon-serialize', () => ({ SerializeAddon: class { activate() {} serialize() { return ''; } } }));
vi.mock('./daemon', async (importOriginal) => ({
  ...await importOriginal<typeof Daemon>(),
  tailSession: vi.fn(),
  sendSession: vi.fn().mockResolvedValue(undefined),
  resizeSession: vi.fn().mockResolvedValue(undefined),
  postCmd: vi.fn().mockResolvedValue({}),
}));

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

let host: HTMLDivElement;
let cleanupPoint = () => {};
let root: Root;
const fetchMock = vi.fn();

const sent = () => vi.mocked(sendSession).mock.calls.map(([, , text]) => text).join('');
const flush = () => act(async () => { for (let i = 0; i < 5; i += 1) await new Promise((resolve) => setTimeout(resolve, 0)); });

function transfer(init: { files?: File[]; types?: string[]; uri?: string }): DataTransfer {
  return {
    files: init.files ?? [],
    types: init.types ?? (init.files?.length ? ['Files'] : ['text/uri-list']),
    dropEffect: 'none',
    getData: (type: string) => (type === 'text/uri-list' ? init.uri ?? '' : ''),
  } as unknown as DataTransfer;
}

function drag(target: Element, type: string, data: DataTransfer): Event {
  const event = new Event(type, { bubbles: true, cancelable: true });
  Object.defineProperty(event, 'dataTransfer', { value: data });
  act(() => { target.dispatchEvent(event); });
  return event;
}

const termHost = (pane: string) => host.querySelector(`[data-pane="${pane}"] .term-host`)!;

beforeEach(() => {
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} });
  vi.stubGlobal('fetch', fetchMock);
  fetchMock.mockReset();
  vi.mocked(sendSession).mockClear();
  vi.mocked(tailSession).mockReset();
  vi.mocked(tailSession).mockResolvedValue({ tail: '$ ', cursor: 2, truncated: false, alive: true });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  const core = new PanePoolCore();
  core.register('left', 'run-1', 'Claude Code');
  core.register('right', 'run-1', 'omp worker');
  usePool.setState({
    core,
    conn: 'live',
    agents: [
      { id: 'agent-left', pane_id: 'left', run_id: 'run-1', profile: 'claude' },
      { id: 'agent-right', pane_id: 'right', run_id: 'run-1', profile: 'omp' },
    ] as never,
    paneMeta: { left: { kind: 'agent', lifecycle: 'live', agentCli: 'claude' }, right: { kind: 'agent', lifecycle: 'live', agentCli: 'omp' } } as never,
    paneErrors: {},
  });
});

afterEach(() => {
  cleanupPoint();
  cleanupPoint = () => {};
  act(() => root.unmount());
  disposeTermSessions();
  host.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function renderSplit() {
  await act(async () => root.render(
    <>
      <div data-pane="left"><PaneView id="left" title="Claude Code" /></div>
      <div data-pane="right"><PaneView id="right" title="omp worker" /></div>
    </>,
  ));
  await flush();
}

describe('dropping files on a pane', () => {
  it('highlights the pane under the drag and clears it on leave; plain text drags are ignored', async () => {
    await renderSplit();
    const right = termHost('right');
    drag(right, 'dragenter', transfer({ files: [new File(['x'], 'a.png')] }));
    const over = drag(right, 'dragover', transfer({ files: [new File(['x'], 'a.png')] }));
    expect(over.defaultPrevented).toBe(true);
    const banner = host.querySelector('[data-pane="right"] [data-drop-target]');
    expect(banner?.textContent).toBe('Drop to attach to omp worker');
    expect(host.querySelector('[data-pane="left"] [data-drop-target]')).toBeNull();

    drag(right, 'dragleave', transfer({ files: [] }));
    expect(host.querySelector('[data-drop-target]')).toBeNull();

    const text = drag(right, 'dragover', transfer({ types: ['text/plain'] }));
    expect(text.defaultPrevented).toBe(false);
    expect(host.querySelector('[data-drop-target]')).toBeNull();
  });

  it('an HTML5 drop uploads the files and types their saved paths into that pane, in order with keys', async () => {
    await renderSplit();
    fetchMock.mockImplementation(async (url: string, init: RequestInit) => {
      const name = decodeURIComponent((init.headers as Record<string, string>)['X-Sambl-File-Name']);
      expect(url).toContain('/panes/right/attachments');
      return new Response(JSON.stringify({ path: `C:\\scratch\\right\\attachments\\${name}` }), { status: 200 });
    });
    const right = termHost('right');
    drag(right, 'drop', transfer({ files: [new File(['a'], 'shot.png', { type: 'image/png' }), new File(['b'], 'my report.pdf')] }));
    await flush();

    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(vi.mocked(sendSession).mock.calls.every(([, agent]) => agent === 'agent-right')).toBe(true);
    expect(sent()).toBe('\x1b[200~C:\\scratch\\right\\attachments\\shot.png "C:\\scratch\\right\\attachments\\my report.pdf"\x1b[201~');
    expect(host.querySelector('[data-drop-target]')).toBeNull();
  });

  it('a desktop (Tauri) drop types the local paths into the pane under the cursor, without uploading', async () => {
    await renderSplit();
    const left = termHost('left');
    const right = termHost('right');
    const pointAt = vi.fn((x: number) => (x < 400 ? [left.firstElementChild ?? left, left] : [right]));
    Object.defineProperty(document, 'elementsFromPoint', { value: pointAt, configurable: true });
    cleanupPoint = () => { delete (document as { elementsFromPoint?: unknown }).elementsFromPoint; };

    act(() => handleShellDragDrop({ type: 'enter', paths: ['C:\\pics\\a.png'], position: { x: 1000, y: 100 } }, 2));
    expect(host.querySelector('[data-pane="right"] [data-drop-target]')).not.toBeNull();
    act(() => handleShellDragDrop({ type: 'over', position: { x: 200, y: 100 } }, 2));
    expect(host.querySelector('[data-pane="right"] [data-drop-target]')).toBeNull();
    expect(host.querySelector('[data-pane="left"] [data-drop-target]')?.textContent).toBe('Drop to attach to Claude Code');

    act(() => handleShellDragDrop({ type: 'drop', paths: ['C:\\pics\\a.png', 'C:\\My Docs\\b.pdf'], position: { x: 200, y: 100 } }, 2));
    await flush();
    expect(fetchMock).not.toHaveBeenCalled();
    expect(vi.mocked(sendSession).mock.calls.map(([, agent]) => agent)).toEqual(['agent-left']);
    expect(sent()).toBe('\x1b[200~C:\\pics\\a.png "C:\\My Docs\\b.pdf"\x1b[201~');
    expect(host.querySelector('[data-drop-target]')).toBeNull();

    // Outside every pane: nothing.
    pointAt.mockReturnValue([document.body]);
    act(() => handleShellDragDrop({ type: 'drop', paths: ['C:\\x.png'], position: { x: 5, y: 5 } }));
    await flush();
    expect(vi.mocked(sendSession)).toHaveBeenCalledTimes(1);
  });

  it('a refused upload shows an inline error and types nothing', async () => {
    await renderSplit();
    fetchMock.mockResolvedValue(new Response(JSON.stringify({ error: 'no open pane right' }), { status: 404 }));
    drag(termHost('right'), 'drop', transfer({ files: [new File(['a'], 'a.png')] }));
    await flush();

    expect(sent()).toBe('');
    const error = host.querySelector('[data-pane="right"] [data-attach-error]');
    expect(error?.textContent).toMatch(/Upload of a\.png failed: .*no open pane right/);
  });

  it('a file over the attachment cap is refused before it is sent', async () => {
    usePool.setState({ globalSettings: { ...usePool.getState().globalSettings, attachment_max_mb: 1 } });
    await renderSplit();
    const big = new File([new Uint8Array(2 * (1 << 20))], 'big.pdf');
    drag(termHost('left'), 'drop', transfer({ files: [big] }));
    await flush();

    expect(fetchMock).not.toHaveBeenCalled();
    expect(sent()).toBe('');
    expect(host.querySelector('[data-pane="left"] [data-attach-error]')?.textContent).toBe('big.pdf is too big to attach: 2 MB, the limit is 1 MB.');
  });
});
