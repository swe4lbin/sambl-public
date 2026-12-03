// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type * as Daemon from './daemon';
import type { OutputSubscription } from './live-stream';
import { TerminalPeek } from './TerminalPeek';
import { PanePoolCore } from './pool-core';
import { loadTerminals } from './terminals-lazy';
import { usePool } from './store';
import { DEFAULT_PLAN_SETTINGS, type RunSummary } from './runs-model';
import type { Stage } from './pipeline-model';
import { PEEK_CLOSE_MS, PEEK_HIDE_MS, PEEK_HOVER_MS, PEEK_KEY_MS, PEEK_WARM_MS, peekModel, placePeek, tailLines } from './peek-model';

/*
 * The terminal peek: hover delay, keyboard open and close, Enter navigation,
 * and that a live peek keeps at most one output subscription open.
 */

vi.mock('@xterm/xterm', () => ({
  Terminal: class {
    buffer = { active: { baseY: 0, viewportY: 0 } };
    rows = 14;
    private output = document.createElement('pre');
    private disposed = false;
    open(host: HTMLElement) { host.append(this.output); }
    reset() { this.output.textContent = ''; }
    write(data: string, done?: () => void) {
      if (this.disposed) throw new Error('write after terminal disposal');
      this.output.append(document.createTextNode(data));
      done?.();
    }
    onData() { return { dispose() {} }; }
    onRender() { return { dispose() {} }; }
    attachCustomKeyEventHandler() {}
    scrollToLine() {}
    scrollToBottom() {}
    dispose() { this.disposed = true; this.output.remove(); }
  },
}));
// The terminals chunk: only the peek's live screen, so the Board and PaneView stay out of this test.
vi.mock('./terminals', async () => ({ PeekTerm: (await import('./PeekTerm')).PeekTerm }));

const subs = vi.hoisted(() => ({ open: 0, opened: 0, closed: 0, maxOpen: 0, tails: 0 }));
vi.mock('./daemon', async (importOriginal) => ({
  ...await importOriginal<typeof Daemon>(),
  daemonBase: () => 'http://daemon.test',
  isDemo: () => false,
  tailSession: vi.fn(async () => { subs.tails += 1; return { tail: 'replayed screen\r\n', cursor: 10, truncated: false, alive: true }; }),
  subscribePaneOutput: vi.fn((): OutputSubscription => {
    subs.open += 1; subs.opened += 1; subs.maxOpen = Math.max(subs.maxOpen, subs.open);
    let closed = false;
    return { close() { if (closed) return; closed = true; subs.open -= 1; subs.closed += 1; } };
  }),
}));

const plan = (id: string, title: string): RunSummary => ({ id, title, root: 'C:\\repo', attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS } as RunSummary);
const stage = (id: string, title: string, status: Stage['status'], accepted = true): Stage => ({ id, kind: 'code', title, spec: '', status, done: 0, total: 0, owner: 'claude', accepted } as Stage);

let host: HTMLDivElement;
let fixture: HTMLDivElement;
let root: Root;

function seed(conn: 'demo' | 'live') {
  const core = new PanePoolCore();
  core.register('pane-2', 'run-1', 'claude · retry');
  core.register('pane-6', 'run-1', 'claude · summary');
  core.register('pane-z', 'run-1', 'claude · asleep');
  usePool.setState({
    conn, core, view: 'work', runId: 'run-1', focusStageId: null, stepViewId: null, handles: {},
    runs: [plan('run-1', 'Retry queue')], sessions: [],
    runStages: { 'run-1': [stage('st-a', 'Architecture', 'done'), stage('st-b', 'Implement retry', 'running'), stage('st-c', 'Screenshots', 'queued'), stage('st-d', 'Summary', 'running')] },
    stages: [],
    attempts: [
      { id: 'att-a', number: 1, run_id: 'run-1', stage_id: 'st-a', status: 'succeeded', started_at: String(Date.now() - 3_600_000), finished_at: String(Date.now() - 1_800_000) },
      { id: 'att-b', number: 1, run_id: 'run-1', stage_id: 'st-b', agent_id: 'agent-b', status: 'running', started_at: String(Date.now() - 600_000) },
      { id: 'att-d', number: 1, run_id: 'run-1', stage_id: 'st-d', agent_id: 'agent-d', status: 'running', started_at: String(Date.now() - 60_000) },
    ],
    agents: [
      { id: 'agent-b', profile: 'claude', run_id: 'run-1', pane_id: 'pane-2' },
      { id: 'agent-d', profile: 'claude', run_id: 'run-1', pane_id: 'pane-6' },
    ],
    paneMeta: {
      'pane-2': { kind: 'agent', lifecycle: 'live', size: { cols: 100, rows: 30 } },
      'pane-6': { kind: 'agent', lifecycle: 'live' },
      'pane-z': { kind: 'agent', lifecycle: 'sleeping', sleep: { reason: 'idle', at: String(Date.now() - 7_200_000), screen: 'line one\nline two\nlast line of the sleeper\n\n' } },
    },
    paneOutputAt: {}, briefs: [], attention: [],
  });
}

beforeEach(() => {
  vi.useFakeTimers();
  subs.open = 0; subs.opened = 0; subs.closed = 0; subs.maxOpen = 0; subs.tails = 0;
  host = document.createElement('div');
  fixture = document.createElement('div');
  fixture.innerHTML = `
    <div class="ov-row" data-plan="run-1">
      <i class="ms running" id="seg-b" data-peek="" data-step="st-b" data-pane="pane-2"></i>
      <i class="ms queued" id="seg-c" data-peek="" data-step="st-c"></i>
      <i class="ms done" id="seg-a" data-peek="" data-step="st-a"></i>
    </div>
    <button type="button" id="row-b" class="agent-row" data-peek="" data-run="run-1" data-pane="pane-2" data-stage="st-b">worker</button>
    <button type="button" id="row-d" class="agent-row" data-peek="" data-run="run-1" data-pane="pane-6" data-stage="st-d">worker 2</button>
    <button type="button" id="row-z" class="agent-row" data-peek="" data-run="run-1" data-pane="pane-z">sleeper</button>
    <button type="button" id="plain">no peek</button>`;
  document.body.append(fixture, host);
  root = createRoot(host);
  act(() => { root.render(<TerminalPeek />); });
});

afterEach(() => {
  act(() => { root.unmount(); });
  host.remove();
  fixture.remove();
  vi.useRealTimers();
});

const peek = () => document.querySelector<HTMLElement>('.peek');
const isOn = () => peek()?.classList.contains('on') ?? false;
const hover = (element: Element) => { act(() => { element.dispatchEvent(new MouseEvent('mouseover', { bubbles: true })); }); };
const tick = (ms: number) => { act(() => { vi.advanceTimersByTime(ms); }); };
const key = (k: string) => {
  const event = new KeyboardEvent('keydown', { key: k, bubbles: true, cancelable: true });
  act(() => { (document.activeElement ?? document.body).dispatchEvent(event); });
  return event;
};

describe('terminal peek', () => {
  it('opens after the hover delay and closes when the mouse moves away', () => {
    seed('demo');
    hover(fixture.querySelector('#row-b')!);
    tick(PEEK_HOVER_MS - 1);
    expect(isOn()).toBe(false);
    tick(1);
    expect(isOn()).toBe(true);
    expect(peek()?.dataset.pane).toBe('pane-2');
    expect(peek()?.dataset.state).toBe('running');
    expect(peek()?.querySelector('.pk-h b')?.textContent).toBe('Implement retry');
    // The demo screen's last lines show (no daemon: plain text).
    expect(peek()?.querySelector('.pk-text')?.textContent).toContain('vitest run src/retry.test.ts');
    expect(fixture.querySelector('#row-b')?.classList.contains('peeking')).toBe(true);
    // Moving to the next item is quick (warm), moving off closes after the grace.
    hover(fixture.querySelector('#row-d')!);
    tick(PEEK_WARM_MS);
    expect(peek()?.dataset.pane).toBe('pane-6');
    hover(fixture.querySelector('#plain')!);
    tick(PEEK_HIDE_MS - 1);
    expect(isOn()).toBe(true);
    tick(1);
    expect(isOn()).toBe(false);
    expect(fixture.querySelector('.peeking')).toBeNull();
  });

  it('shows the queued, done and asleep states', () => {
    seed('demo');
    hover(fixture.querySelector('#seg-c')!);
    tick(PEEK_HOVER_MS);
    expect(peek()?.dataset.state).toBe('queued');
    expect(peek()?.querySelector('.pk-note')?.textContent).toMatch(/queued/);
    expect(peek()?.querySelector('.pk-f')?.textContent).toContain('no worker yet');
    hover(fixture.querySelector('#seg-a')!);
    tick(PEEK_WARM_MS);
    expect(peek()?.dataset.state).toBe('done');
    expect(peek()?.querySelector('.pk-f')?.textContent).toContain('worker exited');
    hover(fixture.querySelector('#row-z')!);
    tick(PEEK_WARM_MS);
    expect(peek()?.dataset.state).toBe('asleep');
    expect(peek()?.querySelector('.pk-text')?.textContent).toBe('line one\nline two\nlast line of the sleeper');
    expect(peek()?.querySelector('.pk-f')?.textContent).toContain('a message wakes it');
    expect(peek()?.querySelector('.pk-s .num')?.textContent).toBe('2h');
  });

  it('opens on keyboard focus without taking it, and Escape closes it', () => {
    seed('demo');
    const row = fixture.querySelector<HTMLButtonElement>('#row-b')!;
    act(() => { row.focus(); });
    tick(PEEK_KEY_MS - 1);
    expect(isOn()).toBe(false);
    tick(1);
    expect(isOn()).toBe(true);
    expect(peek()?.dataset.kb).toBe('true');
    expect(document.activeElement).toBe(row);
    expect(peek()?.getAttribute('tabindex')).toBeNull();
    // A re-render's mouseover under a still mouse does not close a keyboard peek.
    hover(document.body);
    tick(PEEK_HIDE_MS + 10);
    expect(isOn()).toBe(true);
    const escape = key('Escape');
    expect(escape.defaultPrevented).toBe(true);
    expect(isOn()).toBe(false);
    expect(document.activeElement).toBe(row);
    // Moving the focus on reopens for the next item; focus leaving closes.
    act(() => { fixture.querySelector<HTMLButtonElement>('#row-d')!.focus(); });
    tick(PEEK_KEY_MS);
    expect(peek()?.dataset.pane).toBe('pane-6');
    act(() => { fixture.querySelector<HTMLButtonElement>('#plain')!.focus(); });
    expect(isOn()).toBe(false);
  });

  it('follows the Overview step cursor and Enter opens the step', () => {
    seed('demo');
    const segment = fixture.querySelector('#seg-b')!;
    act(() => { segment.dispatchEvent(new CustomEvent('sambl-peek', { bubbles: true })); });
    tick(PEEK_KEY_MS);
    expect(isOn()).toBe(true);
    expect(peek()?.dataset.step).toBe('st-b');
    const enter = key('Enter');
    expect(enter.defaultPrevented).toBe(true);
    expect(usePool.getState().view).toBe('orch');
    expect(usePool.getState().runId).toBe('run-1');
    expect(usePool.getState().stepViewId).toBe('st-b');
    expect(isOn()).toBe(false);
    // The cursor leaving (sambl-peek-off) closes a pending or open peek.
    act(() => { segment.dispatchEvent(new CustomEvent('sambl-peek', { bubbles: true })); });
    tick(PEEK_KEY_MS);
    expect(isOn()).toBe(true);
    act(() => { document.dispatchEvent(new CustomEvent('sambl-peek-off')); });
    expect(isOn()).toBe(false);
  });

  it('a click on the item closes the peek and leaves Enter to buttons', () => {
    seed('demo');
    const row = fixture.querySelector<HTMLButtonElement>('#row-b')!;
    act(() => { row.focus(); });
    tick(PEEK_KEY_MS);
    expect(isOn()).toBe(true);
    // Enter on a button: the button's own click opens the terminal; the peek does not navigate twice.
    const enter = key('Enter');
    expect(enter.defaultPrevented).toBe(false);
    expect(usePool.getState().view).toBe('work');
    act(() => { row.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
    expect(isOn()).toBe(false);
    // Muted until the mouse leaves the clicked item.
    hover(row);
    tick(PEEK_HOVER_MS + 10);
    expect(isOn()).toBe(false);
  });

  it('keeps one output subscription at a time and detaches on close', async () => {
    seed('live');
    // The terminals chunk loads from disk, outside the fake clock.
    await loadTerminals();
    hover(fixture.querySelector('#row-b')!);
    await act(async () => { await vi.advanceTimersByTimeAsync(PEEK_HOVER_MS + 50); });
    expect(isOn()).toBe(true);
    expect(peek()?.querySelector('.pk-live')?.getAttribute('data-agent')).toBe('agent-b');
    expect(subs.tails).toBe(1);
    expect(subs.open).toBe(1);
    expect(peek()?.querySelector('.pk-live pre')?.textContent).toContain('replayed screen');
    // Moving to another live item: the first subscription closes before the second opens.
    hover(fixture.querySelector('#row-d')!);
    await act(async () => { await vi.advanceTimersByTimeAsync(PEEK_WARM_MS + 50); });
    expect(peek()?.querySelector('.pk-live')?.getAttribute('data-agent')).toBe('agent-d');
    expect(subs.opened).toBe(2);
    expect(subs.closed).toBe(1);
    expect(subs.open).toBe(1);
    expect(subs.maxOpen).toBe(1);
    // Closing the peek detaches.
    hover(fixture.querySelector('#plain')!);
    await act(async () => { await vi.advanceTimersByTimeAsync(PEEK_HIDE_MS + 200); });
    expect(isOn()).toBe(false);
    // The box empties after the close motion; the xterm goes with it.
    await act(async () => { await vi.advanceTimersByTimeAsync(PEEK_CLOSE_MS + 10); });
    expect(peek()?.querySelector('.pk-live')).toBeNull();
    expect(subs.open).toBe(0);
    expect(subs.maxOpen).toBe(1);
  });
});

describe('peek model', () => {
  it('tails the last lines and drops trailing blanks', () => {
    expect(tailLines('a\nb\r\nc\n\n\n', 2)).toEqual(['b', 'c']);
  });

  it('places the peek right, then left, then below, inside the viewport', () => {
    const size = { width: 560, height: 300 };
    const viewport = { width: 1400, height: 900 };
    expect(placePeek({ left: 100, top: 400, right: 300, bottom: 420 }, size, viewport)).toEqual({ x: 306, y: 260, side: 'right' });
    expect(placePeek({ left: 900, top: 400, right: 1300, bottom: 420 }, size, viewport)).toEqual({ x: 334, y: 260, side: 'left' });
    expect(placePeek({ left: 100, top: 100, right: 1300, bottom: 120 }, size, viewport)).toEqual({ x: 100, y: 126, side: 'below' });
    expect(placePeek({ left: 100, top: 800, right: 1300, bottom: 820 }, size, viewport).side).toBe('above');
    // Clamped to the margin at the top.
    expect(placePeek({ left: 100, top: 10, right: 300, bottom: 30 }, size, viewport).y).toBe(8);
  });

  it('names a live agent, a sleeping pane and a queued step', () => {
    seed('live');
    const state = usePool.getState();
    const input = {
      conn: 'live', now: Date.now(), runs: state.runs, sessions: [], runStages: state.runStages, attempts: state.attempts, agents: state.agents,
      panes: state.core.ordered(), paneMeta: state.paneMeta, paneOutputAt: {}, briefs: [], attention: [], readVisible: () => '',
    };
    const live = peekModel({ ...input, target: { paneId: null, stepId: 'st-b', runId: 'run-1' } })!;
    expect(live.screen).toEqual({ kind: 'live', agentId: 'agent-b', size: { cols: 100, rows: 30 } });
    expect(live.n).toBe(2);
    expect(live.paneId).toBe('pane-2');
    expect(live.word).toBe('running');
    const asleep = peekModel({ ...input, target: { paneId: 'pane-z', stepId: null, runId: null } })!;
    expect(asleep.state).toBe('asleep');
    // A quiet pane without a step is idle, not a question.
    expect(peekModel({ ...input, target: { paneId: 'pane-6', stepId: null, runId: null } })!.state).toBe('idle');
    expect(asleep.screen.kind).toBe('text');
    expect(asleep.runTitle).toBe('Retry queue');
    const queued = peekModel({ ...input, target: { paneId: null, stepId: 'st-c', runId: 'run-1' } })!;
    expect(queued.state).toBe('queued');
    expect(queued.screen.kind).toBe('none');
    // A mounted pane's visible rows beat the stream when the daemon is not live.
    const mounted = peekModel({ ...input, conn: 'demo', readVisible: () => 'visible rows', target: { paneId: 'pane-6', stepId: 'st-d', runId: 'run-1' } })!;
    expect(mounted.screen).toEqual({ kind: 'text', text: 'visible rows' });
    expect(peekModel({ ...input, target: { paneId: null, stepId: 'nope', runId: 'run-1' } })).toBeNull();
  });
});

describe('peek live screen', () => {
  it('lifts the PTY rows left blank under the last text out of the frame', async () => {
    const { trailingBlankRows } = await import('./PeekTerm');
    const fake = (lines: string[], rows: number) => ({
      rows,
      buffer: { active: { viewportY: 0, getLine: (row: number) => (row < lines.length ? { translateToString: () => lines[row] } : undefined) } },
    }) as unknown as Parameters<typeof trailingBlankRows>[0];
    expect(trailingBlankRows(fake(['fake agent ready', '────', '❯ ', '────'], 24))).toBe(20);
    expect(trailingBlankRows(fake(Array.from({ length: 24 }, (_, i) => `line ${i}`), 24))).toBe(0);
    expect(trailingBlankRows(fake([], 24))).toBe(23);
  });
});
