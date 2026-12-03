// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SettingsModal } from './SettingsModal';
import { Board } from './Board';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS, claudeTrustAutoAccepted } from './runs-model';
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
vi.mock('./branch-model', async (original) => ({
  ...(await original<typeof import('./branch-model')>()),
  useRepoBranches: () => ({ status: 'idle' }),
}));

let host: HTMLDivElement;
let root: Root;
const commands = () => vi.mocked(postCmd).mock.calls.map(([, command]) => command as Record<string, unknown>);
const flush = () => act(async () => { await Promise.resolve(); await Promise.resolve(); });

function snapshot(patch: Partial<Snapshot> = {}): Snapshot {
  return {
    cursor: 1,
    runs: [{ id: 'run-1', title: 'Plan', status: 'running', root: 'C:/repo', archived: false, pipeline: { stages: [] }, settings: DEFAULT_PLAN_SETTINGS }],
    workspaces: [], stages: [], agents: [], panes: [], attention: [], artifacts: [], attempts: [], messages: [],
    settings: DEFAULT_GLOBAL_SETTINGS,
    ...patch,
  };
}

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  vi.mocked(fetchSnapshot).mockReset().mockReturnValue(new Promise(() => {}));
  usePool.setState({
    ...usePool.getInitialState(), core: new PanePoolCore(), conn: 'live', runId: 'run-1', view: 'work',
    orchestratorPaneId: 'pane-orch', orchestratorSpawnPending: false, settingsOpen: true,
    runs: [{ id: 'run-1', title: 'Plan', root: 'C:/repo', attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS }],
    globalSettings: DEFAULT_GLOBAL_SETTINGS,
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

const globalBox = () => [...host.querySelectorAll<HTMLLabelElement>('label.launch-check')]
  .find((label) => label.textContent?.includes('Auto-accept Claude Code folder trust for workspace folders'))
  ?.querySelector<HTMLInputElement>('input[type="checkbox"]');
const workspaceSelect = () => [...host.querySelectorAll<HTMLSelectElement>('.settings-section select')]
  .find((select) => select.labels?.[0]?.textContent === 'Auto-accept Claude Code folder trust');

describe('Claude Code folder trust setting', () => {
  it('follows the workspace override, else the global setting, on by default', () => {
    expect(DEFAULT_GLOBAL_SETTINGS.auto_accept_claude_trust).toBe(true);
    expect(claudeTrustAutoAccepted(undefined, undefined)).toBe(true);
    expect(claudeTrustAutoAccepted(undefined, { auto_accept_claude_trust: false })).toBe(false);
    expect(claudeTrustAutoAccepted(true, { auto_accept_claude_trust: false })).toBe(true);
    expect(claudeTrustAutoAccepted(false, { auto_accept_claude_trust: true })).toBe(false);
  });

  it('turns auto-accept off and on in Settings, sending every global field', () => {
    act(() => root.render(<SettingsModal />));
    const box = globalBox();
    expect(box?.checked).toBe(true);
    act(() => box!.click());
    expect(commands().at(-1)).toEqual({
      kind: 'settings-set',
      settings: { ...DEFAULT_GLOBAL_SETTINGS, auto_accept_claude_trust: false },
    });
    act(() => usePool.setState({ globalSettings: { ...DEFAULT_GLOBAL_SETTINGS, auto_accept_claude_trust: false } }));
    expect(globalBox()?.checked).toBe(false);
    act(() => globalBox()!.click());
    expect(commands().at(-1)).toMatchObject({ kind: 'settings-set', settings: { auto_accept_claude_trust: true } });
  });

  it('sets the workspace override, or follows Settings again', async () => {
    act(() => root.render(<SettingsModal />));
    const select = workspaceSelect()!;
    expect(select.value).toBe('follow');
    expect(select.selectedOptions[0]?.textContent).toBe('Follow Settings (on)');
    act(() => { select.value = 'off'; select.dispatchEvent(new Event('change', { bubbles: true })); });
    expect(commands().at(-1)).toEqual({ kind: 'workspace-set-claude-trust', workspace_id: 'root:c:/repo', auto_accept: false });
    await flush();
    // The daemon's answer comes back in the snapshot.
    act(() => usePool.getState().applySnapshot(snapshot({ workspace_settings: [{ workspace_id: 'root:c:/repo', auto_accept_claude_trust: false }] })));
    expect(usePool.getState().workspaceClaudeTrust).toEqual({ 'root:c:/repo': false });
    expect(workspaceSelect()!.value).toBe('off');
    expect(host.textContent).toContain('wait at the trust prompt for you');
    act(() => { workspaceSelect()!.value = 'follow'; workspaceSelect()!.dispatchEvent(new Event('change', { bubbles: true })); });
    expect(commands().at(-1)).toEqual({ kind: 'workspace-set-claude-trust', workspace_id: 'root:c:/repo', auto_accept: null });
  });

  it('shows a refused workspace change', async () => {
    act(() => root.render(<SettingsModal />));
    // After the render: opening the modal sends scratch-list first.
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('unknown workspace root:c:/repo'));
    act(() => { workspaceSelect()!.value = 'on'; workspaceSelect()!.dispatchEvent(new Event('change', { bubbles: true })); });
    await flush();
    expect(host.querySelector('.settings-error')?.textContent).toBe('Not applied: unknown workspace root:c:/repo');
  });
});

describe('an accepted trust prompt in the pane', () => {
  it('marks the pane "Folder trusted" with the folder and time', () => {
    act(() => usePool.getState().applySnapshot(snapshot({
      agents: [{ id: 'agent-1', pane_id: 'pane-1', run_id: 'run-1', profile: 'claude' }],
      panes: [
        { id: 'pane-1', run_id: 'run-1', title: 'claude', trust_accepted: { folder: 'C:\\repo', at: '1790000000000' } },
        { id: 'pane-2', run_id: 'run-1', title: 'shell' },
      ],
    })));
    expect(usePool.getState().paneMeta['pane-1']?.trustAccepted).toEqual({ folder: 'C:\\repo', at: '1790000000000' });
    act(() => root.render(<Board onLaunch={() => {}} />));
    const chips = host.querySelectorAll('.pane-trust');
    expect(chips).toHaveLength(1);
    expect(chips[0]?.textContent).toBe('Folder trusted');
    expect(chips[0]?.getAttribute('title')).toContain('for C:\\repo (');
    expect(chips[0]?.getAttribute('title')).toContain('"Yes, I trust this folder"');
  });
});
