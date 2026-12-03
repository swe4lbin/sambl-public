// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { OrchView } from './OrchView';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';
import { fetchSnapshot, postCmd } from './daemon';
import type { Snapshot } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));
vi.mock('./PaneView', () => ({ PaneView: () => null }));

function snapshot(cursor: number): Snapshot {
  return {
    cursor,
    runs: [{ id: 'run-1', title: 'Plan', status: 'running', root: 'C:/repo', archived: false,
      pipeline: { stages: [] }, settings: { ...DEFAULT_PLAN_SETTINGS, worktree_policy: 'main' } }],
    workspaces: [], stages: [], agents: [], panes: [], attention: [], artifacts: [], attempts: [], messages: [],
  };
}

let host: HTMLDivElement;
let root: Root;
function openSettings() {
  const gear = host.querySelector<HTMLButtonElement>('button[aria-label="Plan settings"]');
  if (!gear) throw new Error('Missing Plan settings button');
  act(() => gear.click());
}
function checkoutSelect() {
  const label = [...host.querySelectorAll('.ps-name')].find((item) => item.textContent === 'Worker checkout');
  const select = label?.closest('.ps-field')?.querySelector('select');
  if (!select) throw new Error('Missing Worker checkout select');
  return select;
}
function choose(select: HTMLSelectElement, value: string) {
  act(() => {
    select.value = value;
    select.dispatchEvent(new Event('change', { bubbles: true }));
  });
}

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  vi.mocked(fetchSnapshot).mockReset();
  usePool.setState({
    core: new PanePoolCore(), runId: 'run-1', conn: 'live', snapshotCursor: -1,
    orchestratorPaneId: null, orchestratorSpawnPending: false, paneMeta: {}, messages: [], stages: [],
    runs: [{ id: 'run-1', title: 'Plan', root: 'C:/repo', 
      attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS, worktree_policy: 'isolated' } }],
    planSettingsErrors: {}, planSettingsOpen: false, view: 'orch', spawnTerminals: vi.fn(), setView: vi.fn(),
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('plan settings command feedback', () => {
  it('shows a rejected checkout-policy update and clears it after the corrected setting snapshot', async () => {
    act(() => root.render(<OrchView />));
    openSettings();
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('settings command rejected'));
    choose(checkoutSelect(), 'main');
    expect(checkoutSelect().value).toBe('main');
    await act(async () => { await Promise.resolve(); await Promise.resolve(); });
    // The rejection sits beside the field it belongs to, and the control reverts.
    const alert = checkoutSelect().closest('.ps-field')?.querySelector('[role="alert"]');
    expect(alert?.textContent).toContain('settings command rejected');
    expect(host.querySelectorAll('[role="alert"]')).toHaveLength(1);
    expect(checkoutSelect().value).toBe('isolated');
    expect(usePool.getState().runs[0]?.settings.worktree_policy).toBe('isolated');

    vi.mocked(fetchSnapshot).mockResolvedValueOnce(snapshot(2));
    choose(checkoutSelect(), 'main');
    await act(async () => {
      await vi.waitFor(() => expect(fetchSnapshot).toHaveBeenCalledOnce());
    });
    expect(usePool.getState().runs[0]?.settings.worktree_policy).toBe('main');
    expect(host.querySelector('[role="alert"]')).toBeNull();
    expect(checkoutSelect().closest('.ps-field')?.querySelector('[role="status"]')?.textContent).toBe('Saved');
  });

  it('shows an unapplied change in the header while the panel is closed', () => {
    usePool.setState({ planSettingsErrors: { 'run-1': 'daemon offline' } });
    act(() => root.render(<OrchView />));
    expect(host.querySelector('.orch-head [role="alert"]')?.textContent).toBe('Plan settings were not applied: daemon offline');
  });
});
