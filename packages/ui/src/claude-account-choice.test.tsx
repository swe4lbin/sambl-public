// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SettingsModal } from './SettingsModal';
import { PlanSettingsPanel } from './PlanSettingsPanel';
import { LaunchModal } from './LaunchModal';
import { ClaudeAccountsSettings } from './ClaudeAccountsSettings';
import { AccountChip, PlanAccountChip, paneAccountId } from './AccountChip';
import { accountLabel, accountsShown, inheritLabel, pickableAccounts, planAccountChain, resolveAccount } from './claude-accounts-model';
import { sessionCreateCommand } from './sessions-model';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS, type PlanSettings, type RunSummary } from './runs-model';
import { fetchSnapshot, postCmd } from './daemon';
import type { ClaudeAccountStatus, Snapshot } from './wire/snapshot';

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

const account = (id: string, label: string, patch: Partial<ClaudeAccountStatus> = {}): ClaudeAccountStatus => ({
  id, label, folder: `C:\\Users\\me\\.claude-${id}`, enabled: true, state: 'ready', usage_account: `C:\\Users\\me\\.claude-${id}`, ...patch,
});
const main = account('main', 'Main', { default: true, folder: 'C:\\Users\\me\\.claude', usage_account: 'C:\\Users\\me\\.claude' });
const work = account('work', 'Work');
const home = account('home', 'Home');
const setup = account('new', 'New', { state: 'needs-setup', reason: 'not signed in' });
const off = account('old', 'Old', { enabled: false, state: 'disabled' });

const plan = (id: string, settings: Partial<PlanSettings> = {}, parent?: string): RunSummary => ({
  id, title: id, root: 'C:/repo', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS, ...settings }, ...(parent ? { parent } : {}),
});

let host: HTMLDivElement;
let root: Root;
const commands = () => vi.mocked(postCmd).mock.calls.map(([, command]) => command as Record<string, unknown>);
const flush = () => act(async () => { for (let i = 0; i < 5; i++) await Promise.resolve(); });
const render = (node: React.ReactNode) => act(() => root.render(node));
const selectLabelled = (label: string) => [...host.querySelectorAll<HTMLSelectElement>('select')]
  .find((select) => select.labels?.[0]?.textContent === label || document.getElementById(select.getAttribute('aria-labelledby') ?? '')?.textContent === label);
const choose = (select: HTMLSelectElement, value: string) => act(() => { select.value = value; select.dispatchEvent(new Event('change', { bubbles: true })); });
const click = (name: string) => {
  // A menu's trigger reads "Home ⌄".
  const found = [...host.querySelectorAll('button')].find((item) => [name, `${name} ⌄`].includes(item.textContent?.trim() ?? ''));
  if (!found) throw new Error(`no button ${name}`);
  act(() => { found.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
};

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockImplementation(async () => ({}));
  vi.mocked(fetchSnapshot).mockReset().mockReturnValue(new Promise(() => {}));
  usePool.setState({
    ...usePool.getInitialState(), core: new PanePoolCore(), conn: 'live', runId: 'run-1', view: 'work', settingsOpen: false,
    runs: [plan('run-1')], globalSettings: DEFAULT_GLOBAL_SETTINGS, globalSettingsError: null, planSettingsErrors: {},
    claudeAccounts: [main, work, home, setup, off],
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('account choice model', () => {
  it('resolves plan, parent plan, workspace, global default, default account', () => {
    const accounts = [main, work, home, off];
    expect(resolveAccount(accounts, [null], null, null)).toEqual({ id: 'main', label: 'Main', source: 'default' });
    expect(resolveAccount(accounts, [null], null, 'work')).toEqual({ id: 'work', label: 'Work', source: 'global' });
    expect(resolveAccount(accounts, [null], 'home', 'work')).toEqual({ id: 'home', label: 'Home', source: 'workspace' });
    // A role passes no plan.
    expect(resolveAccount(accounts, [], 'home', 'work').source).toBe('workspace');
    expect(resolveAccount(accounts, ['work'], 'home', null)).toEqual({ id: 'work', label: 'Work', source: 'plan' });
    expect(resolveAccount(accounts, [null, null, 'main'], 'home', null)).toEqual({ id: 'main', label: 'Main', source: 'parent-plan' });
    // Disabled or removed picks are passed over; no registry is the default account alone.
    expect(resolveAccount(accounts, ['old'], null, 'gone')).toEqual({ id: 'main', label: 'Main', source: 'default' });
    expect(resolveAccount([], ['work'], null, null)).toEqual({ id: 'main', label: 'Main', source: 'default' });
    expect(inheritLabel({ id: 'home', label: 'Home', source: 'workspace' })).toBe('Inherit (Home, from workspace)');
  });

  it('walks a plan up to its parents', () => {
    const runs = [plan('a', { claude_account: 'work' }), plan('b', {}, 'a'), plan('c', { claude_account: 'home' }, 'b')];
    expect(planAccountChain(runs, 'c')).toEqual(['home', null, 'work']);
    expect(planAccountChain(runs, 'missing')).toEqual([]);
    // A cycle ends the walk.
    expect(planAccountChain([plan('x', {}, 'y'), plan('y', {}, 'x')], 'x')).toEqual([null, null]);
  });

  it('offers enabled ready accounts and names accounts only while several are enabled', () => {
    expect(pickableAccounts([main, work, setup, off]).map((a) => a.id)).toEqual(['main', 'work']);
    expect(accountsShown([main, off])).toBe(false);
    expect(accountsShown([main, work])).toBe(true);
    expect(accountLabel([main, work], 'work')).toBe('Work');
    expect(accountLabel([], 'main')).toBe('Main');
    expect(accountLabel([main], 'gone')).toBe('gone');
    expect(paneAccountId({ kind: 'agent', lifecycle: 'live', agentCli: 'claude' })).toBe('main');
    expect(paneAccountId({ kind: 'agent', lifecycle: 'live', agentCli: 'claude', claudeAccount: 'work' })).toBe('work');
    expect(paneAccountId({ kind: 'terminal', lifecycle: 'live' })).toBeNull();
  });

  it('sends the launch pick for Claude sessions only', () => {
    expect(sessionCreateCommand({ root: 'C:/repo', agentCli: 'claude', claudeAccount: 'work' })).toMatchObject({ claude_account: 'work' });
    expect(sessionCreateCommand({ root: 'C:/repo', agentCli: 'omp', claudeAccount: 'work' })).not.toHaveProperty('claude_account');
    expect(sessionCreateCommand({ root: 'C:/repo', agentCli: 'claude' })).not.toHaveProperty('claude_account');
  });
});

describe('snapshot', () => {
  it('reads the workspace pick and each pane\'s recorded account', () => {
    const snap: Snapshot = {
      cursor: 1,
      runs: [{ id: 'run-1', title: 'Plan', status: 'running', root: 'C:/repo', archived: false, pipeline: { stages: [] }, settings: { ...DEFAULT_PLAN_SETTINGS, claude_account: 'work', claude_stay_on_account: true } }],
      workspaces: [], stages: [], attention: [], artifacts: [], attempts: [], messages: [],
      agents: [{ id: 'agent-1', pane_id: 'pane-1', run_id: 'run-1', profile: 'claude' }],
      panes: [
        { id: 'pane-1', run_id: 'run-1', title: 'claude', restart: { profile: { name: 'agent', binary: 'claude', args: [], profile: '', claude_account: { id: 'work', config_dir: 'C:\\Users\\me\\.claude-work' } }, argv: [], cwd: 'C:/repo', cols: 80, rows: 24 } },
        { id: 'pane-2', run_id: 'run-1', title: 'claude', restart: { profile: { name: 'agent', binary: 'claude', args: [], profile: '' }, argv: [], cwd: 'C:/repo', cols: 80, rows: 24 } },
      ],
      settings: { ...DEFAULT_GLOBAL_SETTINGS, claude_default_account: 'home' },
      workspace_settings: [{ workspace_id: 'root:c:/repo', claude_account: 'home' }],
      claude_accounts: [main, work, home],
    };
    act(() => usePool.getState().applySnapshot(snap));
    const state = usePool.getState();
    expect(state.workspaceClaudeAccount).toEqual({ 'root:c:/repo': 'home' });
    expect(state.globalSettings.claude_default_account).toBe('home');
    expect(state.runs[0]!.settings).toMatchObject({ claude_account: 'work', claude_stay_on_account: true });
    expect(state.paneMeta['pane-1']?.claudeAccount).toBe('work');
    expect(state.paneMeta['pane-2']?.claudeAccount).toBeUndefined();
    expect(paneAccountId(state.paneMeta['pane-2'])).toBe('main');
  });
});

describe('Plan settings: Claude account', () => {
  const accountSelect = () => selectLabelled('Claude account')!;

  it('inherits the workspace account by name and picks another or stays', () => {
    usePool.setState({ workspaceClaudeAccount: { 'root:c:/repo': 'home' } });
    render(<PlanSettingsPanel run={usePool.getState().runs[0]!} onClose={() => {}} />);
    const select = accountSelect();
    expect(select.value).toBe('inherit');
    expect([...select.options].map((option) => option.textContent)).toEqual(['Inherit (Home, from workspace)', 'Main', 'Work', 'Home']);
    choose(select, 'work');
    expect(commands().at(-1)).toMatchObject({ kind: 'run-set-settings', run_id: 'run-1', settings: { claude_account: 'work' } });
    expect(commands().at(-1)!.settings).not.toHaveProperty('claude_stay_on_account');
    click('On');
    expect(commands().at(-1)).toMatchObject({ kind: 'run-set-settings', settings: { claude_stay_on_account: true } });
  });

  it('sends inherit as no account, names a parent plan\'s pick, and keeps an unavailable one shown', () => {
    usePool.setState({ runs: [plan('run-0', { claude_account: 'work' }), plan('run-1', { claude_account: 'old' }, 'run-0')] });
    render(<PlanSettingsPanel run={usePool.getState().runs[1]!} onClose={() => {}} />);
    const select = accountSelect();
    expect(select.value).toBe('old');
    expect(select.options[0]?.textContent).toBe('Inherit (Work, from parent plan)');
    expect(select.selectedOptions[0]?.textContent).toBe('Old (not available)');
    choose(select, 'inherit');
    expect(commands().at(-1)!.settings).not.toHaveProperty('claude_account');
  });

  it('is hidden with one enabled account and nothing picked', () => {
    usePool.setState({ claudeAccounts: [main, off] });
    render(<PlanSettingsPanel run={usePool.getState().runs[0]!} onClose={() => {}} />);
    expect(selectLabelled('Claude account')).toBeUndefined();
    expect(host.textContent).not.toContain('Stay on this account');
  });
});

describe('Settings: workspace and global default', () => {
  it('sets and clears the workspace account', async () => {
    usePool.setState({ settingsOpen: true, globalSettings: { ...DEFAULT_GLOBAL_SETTINGS, claude_default_account: 'work' } });
    render(<SettingsModal />);
    const select = () => [...host.querySelectorAll<HTMLSelectElement>('.settings-section select')].find((item) => item.labels?.[0]?.textContent === 'Claude account')!;
    expect(select().value).toBe('inherit');
    expect(select().options[0]?.textContent).toBe('Inherit (Work, from global default)');
    choose(select(), 'home');
    expect(commands().at(-1)).toEqual({ kind: 'workspace-set-claude-account', workspace_id: 'root:c:/repo', account: 'home' });
    await flush();
    act(() => usePool.setState({ workspaceClaudeAccount: { 'root:c:/repo': 'home' } }));
    expect(select().value).toBe('home');
    choose(select(), 'inherit');
    expect(commands().at(-1)).toEqual({ kind: 'workspace-set-claude-account', workspace_id: 'root:c:/repo', account: null });
  });

  it('picks the global default among ready accounts', () => {
    render(<ClaudeAccountsSettings live demo={false} />);
    const select = [...host.querySelectorAll<HTMLSelectElement>('select')].find((item) => item.labels?.[0]?.textContent === 'Default account')!;
    expect([...select.options].map((option) => option.textContent)).toEqual(['Main (the default one)', 'Work', 'Home']);
    choose(select, 'work');
    expect(commands().at(-1)).toEqual({ kind: 'settings-set', settings: { ...DEFAULT_GLOBAL_SETTINGS, claude_default_account: 'work' } });
    act(() => usePool.setState({ globalSettings: { ...DEFAULT_GLOBAL_SETTINGS, claude_default_account: 'work' } }));
    choose(select, '');
    expect(commands().at(-1)).toMatchObject({ kind: 'settings-set', settings: { claude_default_account: null } });
  });
});

describe('chips', () => {
  it('name the account on panes and the plan header only while several are enabled', () => {
    const opened = vi.fn();
    usePool.setState({ runs: [plan('run-1', { claude_account: 'work', claude_stay_on_account: true })] });
    render(<><AccountChip accountId="work" /><PlanAccountChip runId="run-1" onOpen={opened} /></>);
    expect(host.querySelector('.account-chip')?.textContent).toBe('Work');
    const header = host.querySelector<HTMLButtonElement>('.account-chip-plan')!;
    expect(header.textContent).toBe('ClaudeWork');
    expect(header.title).toContain('set on this plan');
    expect(header.title).toContain('stays on it');
    act(() => header.click());
    expect(opened).toHaveBeenCalled();
    act(() => usePool.setState({ claudeAccounts: [main, off] }));
    expect(host.querySelector('.account-chip')).toBeNull();
    expect(host.querySelector('.account-chip-plan')).toBeNull();
  });
});

describe('launch modal', () => {
  it('offers an account picker for Claude, defaulting to the workspace\'s', () => {
    usePool.setState({ runs: [plan('run-1', { agent_cli: 'claude' })], workspaceClaudeAccount: { 'root:c:/repo': 'home' } });
    render(<LaunchModal kind="agent" onClose={() => {}} />);
    expect(host.textContent).toContain('Claude account');
    expect(host.textContent).toContain("Defaults to this workspace's account (Home).");
    // The workspace's account: nothing of the session's own is sent.
    click('Open agent');
    expect(commands().at(-1)).toMatchObject({ kind: 'session-create', agent_cli: 'claude' });
    expect(commands().at(-1)).not.toHaveProperty('claude_account');

    vi.mocked(postCmd).mockClear();
    render(<LaunchModal key="second" kind="agent" onClose={() => {}} />);
    click('Home');
    click('Work');
    click('Open agent');
    expect(commands().at(-1)).toMatchObject({ kind: 'session-create', agent_cli: 'claude', claude_account: 'work' });
  });

  it('has no picker with one enabled account or for other agents', () => {
    usePool.setState({ runs: [plan('run-1', { agent_cli: 'omp' })] });
    render(<LaunchModal kind="agent" onClose={() => {}} />);
    expect(host.textContent).not.toContain('Claude account');
  });
});
