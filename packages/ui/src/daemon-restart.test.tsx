// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { NeedsDrawer } from './NeedsDrawer';
import { TopBar } from './TopBar';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';
import type { Snapshot } from './wire/snapshot';
import { fetchSnapshot, openStream, postCmd } from './daemon';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: vi.fn(() => () => {}),
}));

const snapshot = (cursor: number, attention: Snapshot['attention'] = []): Snapshot => ({
  cursor, agents: [], panes: [], attempts: [], messages: [], stages: [], artifacts: [], attention, workspaces: [],
  runs: [{ id: 'alpha', title: 'alpha', status: 'running', root: 'C:/repo', archived: false, pipeline: { stages: [] } }],
});

let host: HTMLDivElement;
let root: Root;
let stop = () => {};

beforeEach(() => {
  vi.useFakeTimers();
  vi.mocked(fetchSnapshot).mockReset();
  vi.mocked(openStream).mockClear();
  vi.mocked(postCmd).mockClear();
  usePool.setState({ core: new PanePoolCore(), closedPanes: [], conn: 'boot', connReason: null, reconnecting: false, attention: [], snapshotCursor: -1 });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  stop();
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
});

const pill = () => host.querySelector('.top .pill[class*="conn-"]');

describe('daemon restart', () => {
  it('shows Reconnecting, not an error, while a daemon that was live is down, then goes live again', async () => {
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot(1));
    stop = usePool.getState().connect();
    await vi.waitFor(() => expect(usePool.getState().conn).toBe('live'));
    act(() => root.render(<TopBar onLaunch={() => {}} />));
    expect(pill()).toBeNull();

    // The daemon dies: the stream drops and snapshots are refused.
    vi.mocked(fetchSnapshot).mockRejectedValue(new Error('fetch failed: ECONNREFUSED'));
    const { onError } = vi.mocked(openStream).mock.calls[0][2];
    act(() => onError?.(new Event('error')));
    expect(usePool.getState()).toMatchObject({ conn: 'offline', reconnecting: true });
    expect(pill()?.textContent).toContain('reconnecting');
    expect(pill()?.className).toContain('reconnecting');
    expect(pill()?.getAttribute('title')).toMatch(/restarted within seconds/);

    // Its supervisor brings it back; the next retry finds it.
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot(2));
    await act(async () => { await vi.advanceTimersByTimeAsync(1_000); });
    expect(usePool.getState()).toMatchObject({ conn: 'live', reconnecting: false });
    expect(pill()).toBeNull();
  });

  it('stays offline, not reconnecting, when the daemon was never reached', async () => {
    vi.mocked(fetchSnapshot).mockRejectedValue(new Error('fetch failed: ECONNREFUSED'));
    stop = usePool.getState().connect();
    await act(async () => { await vi.advanceTimersByTimeAsync(1_100); });
    expect(usePool.getState()).toMatchObject({ conn: 'offline', reconnecting: false });
    act(() => root.render(<TopBar onLaunch={() => {}} />));
    expect(pill()?.textContent).toContain('offline');
  });

  it('shows a restart as an attention item that Dismiss clears in the daemon', async () => {
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot(3, [{
      id: 'daemon-restarted-1790000000000', kind: 'daemon-restarted', cost_estimate: null,
      label: 'The daemon crashed (exit code 0xC0000409) at 2026-09-28T15:52:42.000Z and was restarted. Log: C:/data/logs/sambld-1.log',
      exit_code: 3221226505, log_path: 'C:/data/logs/sambld-1.log',
    }]));
    stop = usePool.getState().connect();
    await vi.waitFor(() => expect(usePool.getState().attention).toHaveLength(1));
    expect(usePool.getState().attention[0]).toMatchObject({ kind: 'daemon-restarted', exitCode: 3221226505, logPath: 'C:/data/logs/sambld-1.log' });
    act(() => { usePool.setState({ needsOpen: true }); root.render(<NeedsDrawer />); });
    const row = host.querySelector('.need-card[data-attention-kind="daemon-restarted"]');
    expect(row?.querySelector('.need-title')?.textContent).toContain('0xC0000409');
    const dismiss = [...(row?.querySelectorAll('button') ?? [])].find((b) => b.textContent?.trim() === 'Dismiss');
    expect(dismiss?.getAttribute('title')).toContain('C:/data/logs/sambld-1.log');
    act(() => { dismiss?.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
    expect(vi.mocked(postCmd).mock.calls.map(([, params]) => params)).toContainEqual({ kind: 'attention-dismiss', id: 'daemon-restarted-1790000000000' });
    expect(usePool.getState().attention).toEqual([]);
  });

  it('offers Wake previous panes with its count on the restart item, once', async () => {
    const item = {
      id: 'daemon-restarted-1790000000001', kind: 'daemon-restarted', cost_estimate: null,
      label: 'The daemon crashed (exit code 1) and was restarted.',
    };
    const previous = { restarted_at: '1790000000500', awake: ['pane-a', 'pane-b', 'pane-c', 'pane-w'], asleep: ['pane-a', 'pane-b', 'pane-c'] };
    vi.mocked(fetchSnapshot).mockResolvedValue({ ...snapshot(4, [item]), previous_panes: previous });
    stop = usePool.getState().connect();
    await vi.waitFor(() => expect(usePool.getState().previousPanes?.asleep).toHaveLength(3));
    act(() => { usePool.setState({ needsOpen: true }); root.render(<NeedsDrawer />); });
    const row = () => host.querySelector('.need-card[data-attention-kind="daemon-restarted"]');
    const wake = () => [...(row()?.querySelectorAll('button') ?? [])].find((b) => b.textContent?.startsWith('Wake previous panes'));
    expect(wake()?.textContent).toBe('Wake previous panes (3)');
    expect(wake()?.hasAttribute('disabled')).toBe(false);

    // The daemon takes it; the next snapshot says it was used.
    vi.mocked(fetchSnapshot).mockResolvedValue({ ...snapshot(5, [item]), previous_panes: { ...previous, asleep: [], woken_at: '1790000009000' } });
    await act(async () => { wake()?.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
    expect(vi.mocked(postCmd).mock.calls.map(([, params]) => params)).toContainEqual({ kind: 'panes-wake-previous' });
    await vi.waitFor(() => expect(usePool.getState().previousPanes?.woken_at).toBe('1790000009000'));
    await act(async () => { await vi.advanceTimersByTimeAsync(50); });
    expect(wake()).toBeUndefined();
    expect([...(row()?.querySelectorAll('button') ?? [])].some((b) => b.textContent?.trim() === 'Dismiss')).toBe(true);
  });

  it('has no Wake previous panes when nothing from before the restart sleeps', async () => {
    vi.mocked(fetchSnapshot).mockResolvedValue({
      ...snapshot(6, [{ id: 'daemon-restarted-2', kind: 'daemon-restarted', cost_estimate: null, label: 'The daemon crashed and was restarted.' }]),
      previous_panes: { restarted_at: '1', awake: ['pane-w'], asleep: [] },
    });
    stop = usePool.getState().connect();
    await vi.waitFor(() => expect(usePool.getState().attention).toHaveLength(1));
    act(() => { usePool.setState({ needsOpen: true }); root.render(<NeedsDrawer />); });
    const buttons = [...(host.querySelector('.need-card[data-attention-kind="daemon-restarted"]')?.querySelectorAll('button') ?? [])];
    expect(buttons.map((b) => b.textContent?.trim())).not.toContain('Wake previous panes (0)');
    expect(buttons.some((b) => b.textContent?.startsWith('Wake previous'))).toBe(false);
  });

});
