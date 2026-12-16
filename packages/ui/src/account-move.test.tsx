// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { MoveAccountAction } from './AccountChip';
import { usePool, type PaneTelemetry } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS } from './runs-model';
import { fetchSnapshot, postCmd } from './daemon';
import type { ClaudeAccountStatus, Snapshot } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));

const account = (id: string, label: string, patch: Partial<ClaudeAccountStatus> = {}): ClaudeAccountStatus => ({
  id, label, folder: `C:\\Users\\me\\.claude-${id}`, enabled: true, state: 'ready', usage_account: `C:\\Users\\me\\.claude-${id}`, ...patch,
});
const main = account('main', 'Main', { default: true, folder: 'C:\\Users\\me\\.claude', usage_account: 'C:\\Users\\me\\.claude' });
const work = account('work', 'Work');
const setup = account('new', 'New', { state: 'needs-setup', reason: 'not signed in' });

let host: HTMLDivElement;
let root: Root;
const commands = () => vi.mocked(postCmd).mock.calls.map(([, command]) => command as Record<string, unknown>);
const render = (meta: PaneTelemetry) => act(() => root.render(<MoveAccountAction paneId="pane-1" title="worker" meta={meta} />));
const buttons = () => [...host.querySelectorAll('button')].map((button) => button.textContent?.trim());
const click = (name: string) => {
  const found = [...host.querySelectorAll('button')].find((button) => button.textContent?.trim() === name || button.getAttribute('aria-label') === name);
  if (!found) throw new Error(`no button ${name}: ${buttons().join(', ')}`);
  act(() => { found.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
};

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockImplementation(async () => ({}));
  vi.mocked(fetchSnapshot).mockReset().mockReturnValue(new Promise(() => {}));
  usePool.setState({
    ...usePool.getInitialState(), core: new PanePoolCore(), conn: 'live', runId: 'run-1',
    globalSettings: DEFAULT_GLOBAL_SETTINGS, claudeAccounts: [main, work, setup],
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('Move to <account>', () => {
  it('offers the other ready accounts and sends the move', () => {
    render({ kind: 'agent', lifecycle: 'live', agentCli: 'claude' });
    click('Move to…');
    // Main is where it is; New is not set up.
    expect(buttons()).toEqual(['Move to…', 'Move to Work']);
    click('Move to Work');
    expect(commands()).toEqual([{ kind: 'pane-move-account', pane_id: 'pane-1', account_id: 'work' }]);
  });

  it('shows a waiting move with where it goes, and calls it off', () => {
    render({ kind: 'agent', lifecycle: 'live', agentCli: 'claude', claudeAccount: 'main', accountMove: 'work' });
    const chip = host.querySelector<HTMLElement>('.account-move-chip')!;
    expect(chip.textContent).toContain('→ Work');
    expect(chip.title).toContain('when its turn ends');
    click('Call off the move of worker to Work');
    expect(commands()).toEqual([{ kind: 'pane-move-account', pane_id: 'pane-1', account_id: 'main' }]);
    render({ kind: 'agent', lifecycle: 'sleeping', agentCli: 'claude', claudeAccount: 'main', accountMove: 'work' });
    expect(host.querySelector<HTMLElement>('.account-move-chip')!.title).toContain('when it wakes');
  });

  it('is not offered with one enabled account or on panes that are no Claude Code', () => {
    render({ kind: 'agent', lifecycle: 'live', agentCli: 'omp' });
    expect(host.textContent).toBe('');
    act(() => usePool.setState({ claudeAccounts: [main, setup] }));
    render({ kind: 'agent', lifecycle: 'live', agentCli: 'claude' });
    expect(host.textContent).toBe('');
  });

  it('reads a waiting move from the snapshot', () => {
    const snap: Snapshot = {
      cursor: 1,
      runs: [{ id: 'run-1', title: 'Plan', status: 'running', root: 'C:/repo', archived: false, pipeline: { stages: [] }, settings: DEFAULT_PLAN_SETTINGS }],
      workspaces: [], stages: [], attention: [], artifacts: [], attempts: [], messages: [], agents: [],
      panes: [{
        id: 'pane-1', run_id: 'run-1', title: 'claude',
        restart: { profile: { name: 'agent', binary: 'claude', args: [], profile: '' }, cwd: 'C:/repo', cols: 80, rows: 24 },
        account_move: { to: { id: 'work', config_dir: 'C:\\Users\\me\\.claude-work' }, at: '1' },
      }],
      settings: DEFAULT_GLOBAL_SETTINGS,
      claude_accounts: [main, work],
    };
    act(() => usePool.getState().applySnapshot(snap));
    expect(usePool.getState().paneMeta['pane-1']?.accountMove).toBe('work');
    expect(usePool.getState().paneMeta['pane-1']?.accountMoveAuto).toBeUndefined();
    const automatic = { ...snap, panes: [{ ...snap.panes[0], account_move: { ...snap.panes[0].account_move!, auto: true, waits: 'Claude account work is disabled' } }] };
    act(() => usePool.getState().applySnapshot(automatic));
    expect(usePool.getState().paneMeta['pane-1']?.accountMoveAuto).toBe(true);
    expect(usePool.getState().paneMeta['pane-1']?.accountMoveWaits).toBe('Claude account work is disabled');
  });
});
