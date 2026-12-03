// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
// @ts-expect-error Node types are intentionally absent from the browser bundle.
import { readFileSync } from 'node:fs';
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { LaunchModal } from './LaunchModal';
import { SettingsModal } from './SettingsModal';
import { PlanSettingsPanel, planSettingsSummary } from './PlanSettingsPanel';
import { Board } from './Board';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS, effectiveClaudeSkipPermissions, SKIP_PERMISSIONS_WARNING, type PlanSettings, type RunSummary } from './runs-model';
import { fetchSnapshot, postCmd } from './daemon';
import type { GlobalSettings, Snapshot } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));
vi.mock('./PaneView', () => ({ PaneView: () => null }));

const plan = (settings: PlanSettings = DEFAULT_PLAN_SETTINGS): RunSummary => ({
  id: 'run-1', title: 'Plan', root: 'C:/repo', attention: 0, artifacts: 0, settings,
});

let host: HTMLDivElement;
let root: Root;
// The settings modal's scratch section lists scratch folders on open (read-only): not a change.
const commands = () => vi.mocked(postCmd).mock.calls.map(([, command]) => command as Record<string, unknown>).filter((command) => command.kind !== 'scratch-list');
// The launch modal opens sessions: the choice travels in session-create.
const creates = () => commands().filter((command) => command.kind === 'session-create');
const checkbox = () => host.querySelector<HTMLInputElement>('.check-row input[type=checkbox]');
const warning = () => host.querySelector('.skip-warn');
function click(element: Element | null | undefined) {
  if (!element) throw new Error('missing element');
  act(() => { element.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
}
function button(name: string) {
  return [...host.querySelectorAll('button')].find((item) => item.textContent?.trim().startsWith(name));
}
function setup(settings: PlanSettings, global: Partial<GlobalSettings>) {
  usePool.setState({
    runs: [plan(settings)],
    globalSettings: { ...DEFAULT_GLOBAL_SETTINGS, ...global } as Required<GlobalSettings>,
  });
}
function launch(kind: 'agent' | 'terminal' = 'agent') {
  act(() => root.render(<LaunchModal key={Math.random()} kind={kind} onClose={() => {}} />));
}

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  vi.mocked(fetchSnapshot).mockReset().mockReturnValue(new Promise(() => {}));
  usePool.setState({
    core: new PanePoolCore(), runId: 'run-1', conn: 'live', snapshotCursor: -1,
    orchestratorPaneId: null, orchestratorSpawnPending: false, paneMeta: {}, messages: [], stages: [], agents: [],
    runs: [plan()], globalSettings: DEFAULT_GLOBAL_SETTINGS, globalSettingsError: null, settingsOpen: false,
    planSettingsErrors: {}, planSettingsOpen: false, view: 'work', terminalFilter: 'all', maximizedId: null,
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('effective skip-permissions', () => {
  it('uses the plan override before the global setting', () => {
    expect(effectiveClaudeSkipPermissions(DEFAULT_PLAN_SETTINGS, undefined)).toBe(false);
    expect(effectiveClaudeSkipPermissions(DEFAULT_PLAN_SETTINGS, { claude_skip_permissions: true })).toBe(true);
    expect(effectiveClaudeSkipPermissions({ ...DEFAULT_PLAN_SETTINGS, claude_skip_permissions: false }, { claude_skip_permissions: true })).toBe(false);
    expect(effectiveClaudeSkipPermissions({ ...DEFAULT_PLAN_SETTINGS, claude_skip_permissions: null }, { claude_skip_permissions: true })).toBe(true);
  });

  it('leaves skip-permissions out of the plan summary: the Autonomy slider shows it', () => {
    expect(planSettingsSummary({ ...DEFAULT_PLAN_SETTINGS, claude_skip_permissions: true }, 'claude')[0]).toBe('Claude Code');
    expect(planSettingsSummary({ ...DEFAULT_PLAN_SETTINGS, claude_skip_permissions: true }, 'omp')[0]).toBe('OMP');
  });
});

describe('launch modal: skip permissions', () => {
  it('presets the checkbox from the plan, else global, and sends the choice in session-create', () => {
    setup({ ...DEFAULT_PLAN_SETTINGS, agent_cli: 'claude', claude_skip_permissions: true }, { claude_skip_permissions: false });
    launch();
    expect(checkbox()?.checked).toBe(true);
    expect(warning()?.textContent).toBe(SKIP_PERMISSIONS_WARNING);
    click(button('Open agent'));
    expect(creates()[0]).toMatchObject({ agent_cli: 'claude', claude_skip_permissions: true });

    vi.mocked(postCmd).mockClear();
    setup({ ...DEFAULT_PLAN_SETTINGS, agent_cli: 'claude', claude_skip_permissions: null }, { claude_skip_permissions: true });
    launch();
    expect(checkbox()?.checked).toBe(true);
    // Unchecking sends an explicit false so this agent asks even though the default skips.
    act(() => checkbox()!.click());
    expect(checkbox()?.checked).toBe(false);
    expect(warning()).toBeNull();
    click(button('Open agent'));
    expect(creates()[0]).toMatchObject({ agent_cli: 'claude', claude_skip_permissions: false });

    vi.mocked(postCmd).mockClear();
    setup({ ...DEFAULT_PLAN_SETTINGS, agent_cli: null }, { default_cli: 'claude', claude_skip_permissions: false });
    launch();
    expect(checkbox()?.checked).toBe(false);
    act(() => checkbox()!.click());
    click(button('Open agent'));
    expect(creates()[0]).toMatchObject({ agent_cli: 'claude', claude_skip_permissions: true });
  });

  it('is hidden for omp and terminals, which never send it', () => {
    setup({ ...DEFAULT_PLAN_SETTINGS, agent_cli: 'omp', claude_skip_permissions: true }, { claude_skip_permissions: true });
    launch();
    expect(checkbox()).toBeNull();
    click(button('Open agent'));
    expect(creates()[0]).toMatchObject({ agent_cli: 'omp' });
    expect(creates()[0]).not.toHaveProperty('claude_skip_permissions');

    vi.mocked(postCmd).mockClear();
    setup({ ...DEFAULT_PLAN_SETTINGS, agent_cli: 'claude', claude_skip_permissions: true }, { default_cli: 'claude', claude_skip_permissions: true });
    launch('terminal');
    expect(checkbox()).toBeNull();
    click(button('Open terminal'));
    expect(creates()[0]).toMatchObject({ agent_cli: null });
    expect(creates()[0]).not.toHaveProperty('claude_skip_permissions');

    // Switching the picker from Claude Code to omp hides the checkbox and drops the flag.
    vi.mocked(postCmd).mockClear();
    launch();
    expect(checkbox()?.checked).toBe(true);
    click(button('Claude Code'));
    click(button('OMP'));
    expect(checkbox()).toBeNull();
    click(button('Open agent'));
    expect(creates()[0]).not.toHaveProperty('claude_skip_permissions');
  });

  it('never sends it for omp even when asked to', () => {
    usePool.getState().spawnTerminals('agent', 1, 'omp', undefined, { skipPermissions: true });
    usePool.getState().spawnTerminals('terminal', 1, 'claude', undefined, { skipPermissions: true });
    expect(creates()).toHaveLength(2);
    expect(creates()).not.toContainEqual(expect.objectContaining({ claude_skip_permissions: true }));
  });
});

describe('app settings: skip-permissions switch', () => {
  const toggle = () => host.querySelector<HTMLButtonElement>('button[role=switch]');

  it('saves GlobalSettings.claude_skip_permissions and warns while on', () => {
    usePool.setState({ settingsOpen: true, globalSettings: { default_cli: 'claude', claude_skip_permissions: false, auto_accept_stages: false, auto_accept_knowledge: false } });
    act(() => root.render(<SettingsModal />));
    expect(toggle()?.getAttribute('aria-checked')).toBe('false');
    expect(toggle()?.disabled).toBe(false);
    expect(warning()).toBeNull();
    click(toggle());
    // settings-set sends every field.
    expect(commands().at(-1)).toEqual({ kind: 'settings-set', settings: { ...DEFAULT_GLOBAL_SETTINGS, default_cli: 'claude', claude_skip_permissions: true, auto_accept_stages: false, auto_accept_knowledge: false } });

    act(() => usePool.setState({ globalSettings: { default_cli: 'claude', claude_skip_permissions: true, auto_accept_stages: false, auto_accept_knowledge: false } }));
    expect(toggle()?.getAttribute('aria-checked')).toBe('true');
    expect(warning()?.textContent).toBe(SKIP_PERMISSIONS_WARNING);
    click(toggle());
    // settings-set sends every field.
    expect(commands().at(-1)).toEqual({ kind: 'settings-set', settings: { ...DEFAULT_GLOBAL_SETTINGS, default_cli: 'claude', claude_skip_permissions: false, auto_accept_stages: false, auto_accept_knowledge: false } });
  });

  it('is disabled with the reason Claude Code only while the default CLI is omp', () => {
    usePool.setState({ settingsOpen: true, globalSettings: { default_cli: 'omp', claude_skip_permissions: true, auto_accept_stages: false, auto_accept_knowledge: false } });
    act(() => root.render(<SettingsModal />));
    expect(toggle()?.disabled).toBe(true);
    const help = document.getElementById(toggle()!.getAttribute('aria-describedby')!);
    expect(help?.textContent).toMatch(/^Claude Code only/);
    expect(warning()).toBeNull();
    click(toggle());
    expect(commands()).toEqual([]);
  });
});

describe('plan settings: skip-permissions tri-state', () => {
  const select = () => {
    const name = [...host.querySelectorAll('.ps-name')].find((item) => item.textContent === 'Claude Code: skip permissions');
    return name?.closest('.ps-field')?.querySelector<HTMLSelectElement>('select') ?? null;
  };
  const choose = (value: string) => act(() => {
    select()!.value = value;
    select()!.dispatchEvent(new Event('change', { bubbles: true }));
  });
  const render = (run: RunSummary) => act(() => root.render(<PlanSettingsPanel run={run} onClose={() => {}} />));

  it('shows the inherited value and saves null, true and false', () => {
    setup({ ...DEFAULT_PLAN_SETTINGS, agent_cli: 'claude' }, { claude_skip_permissions: true });
    render(usePool.getState().runs[0]!);
    expect([...select()!.options].map((option) => option.textContent)).toEqual(['Follow app default (On)', 'On', 'Off']);
    expect(select()!.value).toBe('global');
    expect(select()!.disabled).toBe(false);
    // Inherited on: the warning shows.
    expect(warning()?.textContent).toBe(SKIP_PERMISSIONS_WARNING);
    expect(select()!.closest('.ps-field')?.querySelector('.ps-help')?.textContent).toBe('For new Claude Code sessions; running ones keep theirs.');

    choose('false');
    expect(commands().at(-1)).toMatchObject({ kind: 'run-set-settings', run_id: 'run-1', settings: { agent_cli: 'claude', claude_skip_permissions: false } });
    expect(warning()).toBeNull();

    // The daemon confirms: Saved beside the field.
    const confirmed = plan({ ...DEFAULT_PLAN_SETTINGS, agent_cli: 'claude', claude_skip_permissions: false });
    usePool.setState({ runs: [confirmed] });
    render(confirmed);
    expect(select()!.value).toBe('false');
    expect(select()!.closest('.ps-field')?.querySelector('.ps-saved')?.textContent).toBe('Saved');

    choose('true');
    expect(commands().at(-1)).toMatchObject({ kind: 'run-set-settings', settings: { claude_skip_permissions: true } });
    choose('global');
    expect(commands().at(-1)).toMatchObject({ kind: 'run-set-settings', settings: { claude_skip_permissions: null } });
  });

  it('follows an off app default and is Claude Code only for omp plans', () => {
    setup({ ...DEFAULT_PLAN_SETTINGS, agent_cli: null }, { default_cli: 'claude', claude_skip_permissions: false });
    render(usePool.getState().runs[0]!);
    expect(select()!.options[0]?.textContent).toBe('Follow app default (Off)');
    expect(warning()).toBeNull();

    setup({ ...DEFAULT_PLAN_SETTINGS, agent_cli: 'omp', claude_skip_permissions: true }, { default_cli: 'claude', claude_skip_permissions: true });
    render(usePool.getState().runs[0]!);
    expect(select()!.disabled).toBe(true);
    expect(select()!.closest('.ps-field')?.querySelector('.ps-help')?.textContent).toMatch(/^Claude Code only/);
    expect(warning()).toBeNull();
  });
});

describe('plan settings: Claude Code permission mode', () => {
  const select = () => {
    const name = [...host.querySelectorAll('.ps-name')].find((item) => item.textContent === 'Claude Code: permission mode');
    return name?.closest('.ps-field')?.querySelector<HTMLSelectElement>('select') ?? null;
  };
  const help = () => select()!.closest('.ps-field')?.querySelector('.ps-help')?.textContent;
  const choose = (value: string) => act(() => {
    select()!.value = value;
    select()!.dispatchEvent(new Event('change', { bubbles: true }));
  });
  const render = (run: RunSummary) => act(() => root.render(<PlanSettingsPanel run={run} onClose={() => {}} />));

  it('sits after skip permissions, pins Always ask, and leaves the field out for Claude’s own default', () => {
    // A plan from an older daemon: no field at all.
    setup({ ...DEFAULT_PLAN_SETTINGS, agent_cli: 'claude' }, {});
    render(usePool.getState().runs[0]!);
    const names = [...host.querySelectorAll('.ps-name')].map((item) => item.textContent);
    expect(names.indexOf('Claude Code: permission mode')).toBe(names.indexOf('Claude Code: skip permissions') + 1);
    expect([...select()!.options].map((option) => option.textContent)).toEqual(['Claude’s own default', 'Always ask']);
    expect(select()!.value).toBe('follow');
    expect(help()).toMatch(/^Always ask: Claude Code asks before running commands, even with auto mode on/);

    // Another field's change does not send the field the plan never set.
    act(() => {
      const start = [...host.querySelectorAll('.ps-name')].find((item) => item.textContent === 'Step start')!.closest('.ps-field')!;
      [...start.querySelectorAll('button')].find((button) => button.textContent === 'Manual')!.click();
    });
    expect(commands().at(-1)).toMatchObject({ kind: 'run-set-settings', settings: { start_policy: 'manual' } });
    expect(JSON.stringify(commands().at(-1))).not.toContain('claude_permission_mode');

    choose('default');
    expect(commands().at(-1)).toMatchObject({ kind: 'run-set-settings', run_id: 'run-1', settings: { claude_permission_mode: 'default' } });

    const pinned = plan({ ...DEFAULT_PLAN_SETTINGS, agent_cli: 'claude', claude_permission_mode: 'default' });
    usePool.setState({ runs: [pinned] });
    render(pinned);
    expect(select()!.value).toBe('default');
    choose('follow');
    expect(JSON.stringify(commands().at(-1))).not.toContain('claude_permission_mode');
  });

  it('names Settings’ pin, says when skip permissions makes it moot, and is Claude Code only', () => {
    setup({ ...DEFAULT_PLAN_SETTINGS, agent_cli: 'claude', claude_skip_permissions: true }, { claude_permission_mode: 'default' });
    render(usePool.getState().runs[0]!);
    expect(select()!.options[0]?.textContent).toBe('Follow Settings (Always ask)');
    expect(help()).toBe('Not used while Claude Code skips permissions.');

    setup({ ...DEFAULT_PLAN_SETTINGS, agent_cli: 'omp' }, { default_cli: 'claude' });
    render(usePool.getState().runs[0]!);
    expect(select()!.disabled).toBe(true);
    expect(help()).toMatch(/^Claude Code only/);
  });
});

describe('skip-permissions pane marker', () => {
  const snap = (skip: boolean | undefined): Snapshot => ({
    cursor: 1,
    runs: [{ id: 'run-1', title: 'Plan', status: 'running', root: 'C:/repo', archived: false, pipeline: { stages: [] }, settings: DEFAULT_PLAN_SETTINGS }],
    workspaces: [], stages: [], agents: [], attention: [], artifacts: [], attempts: [], messages: [],
    panes: [
      { id: 'pane-claude', run_id: 'run-1', title: 'claude · 1', restart: { cols: 80, rows: 24, cwd: 'C:/repo', profile: { name: 'claude · 1', binary: 'claude', args: [], profile: '', skip_permissions: skip } } },
      { id: 'pane-shell', run_id: 'run-1', title: 'terminal · 2', restart: { cols: 80, rows: 24, cwd: 'C:/repo', profile: { name: 'terminal · 2', binary: '', args: [], profile: '' } } },
    ],
    settings: { default_cli: 'claude' },
  });

  it('marks panes whose recorded profile skips permissions', () => {
    act(() => usePool.getState().applySnapshot(snap(true)));
    expect(usePool.getState().paneMeta['pane-claude']?.skipPermissions).toBe(true);
    act(() => root.render(<Board onLaunch={vi.fn()} />));
    const marked = [...host.querySelectorAll('.tile')].filter((tile) => tile.querySelector('.pane-skip'));
    expect(marked.map((tile) => tile.querySelector('.nm')?.textContent)).toEqual(['claude · 1']);

    act(() => usePool.getState().applySnapshot({ ...snap(false), cursor: 2 }));
    expect(host.querySelector('.pane-skip')).toBeNull();
  });
});

describe('keyboard focus on the skip-permissions controls', () => {
  const css = ['app.css', 'tokens.css'].map((file) => readFileSync(`src/${file}`, 'utf8') as string).join('\n');

  it('keeps a visible focus ring on the checkbox, switch and plan select', () => {
    for (const selector of ['.check-row input', '.switch', '.ps-select']) {
      expect(css, selector).toMatch(new RegExp(`${selector.replace('.', '\\.')}:focus-visible[^{]*\\{[^}]*(outline: 1px solid var\\(--(accent|focus)\\)|border-color: var\\(--accent-line\\))`));
    }
    for (const selector of ['.check-row', '.switch', '.skip-field', '.skip-warn', '.pane-skip']) {
      const rules = css.split('}').filter((rule) => rule.split('{')[0].includes(selector));
      for (const rule of rules) expect(rule, selector).not.toMatch(/outline:\s*(0|none)/);
    }
  });

  it('reaches each control from the keyboard', () => {
    setup({ ...DEFAULT_PLAN_SETTINGS, agent_cli: 'claude' }, { default_cli: 'claude' });
    launch();
    act(() => checkbox()!.focus());
    expect(document.activeElement).toBe(checkbox());
    expect(checkbox()!.tabIndex).toBe(0);
    act(() => { root.render(<></>); });

    usePool.setState({ settingsOpen: true });
    act(() => root.render(<SettingsModal />));
    const toggle = host.querySelector<HTMLButtonElement>('button[role=switch]')!;
    act(() => toggle.focus());
    expect(document.activeElement).toBe(toggle);
    expect(toggle.tabIndex).toBe(0);
  });
});
