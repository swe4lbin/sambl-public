// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { OrchView } from './OrchView';
import { LaunchModal } from './LaunchModal';
import { SettingsModal } from './SettingsModal';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS, effectiveAgentCli, type PlanSettings } from './runs-model';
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

function snapshot(settings: PlanSettings, defaultCli: 'omp' | 'claude'): Snapshot {
  return {
    cursor: 1,
    runs: [{ id: 'run-1', title: 'Plan', status: 'running', root: 'C:/repo', archived: false, pipeline: { stages: [] }, settings }],
    workspaces: [], stages: [], agents: [], panes: [], attention: [], artifacts: [], attempts: [], messages: [],
    settings: { default_cli: defaultCli },
  };
}

let host: HTMLDivElement;
let root: Root;
function click(name: string) {
  const button = [...host.querySelectorAll('button')].find((item) => item.textContent?.trim().startsWith(name));
  if (!button) throw new Error(`Missing button: ${name}`);
  act(() => button.dispatchEvent(new MouseEvent('click', { bubbles: true })));
}
const commands = () => vi.mocked(postCmd).mock.calls.map(([, command]) => command as Record<string, unknown>);

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  vi.mocked(fetchSnapshot).mockReset().mockReturnValue(new Promise(() => {}));
  usePool.setState({
    core: new PanePoolCore(), runId: 'run-1', conn: 'live', snapshotCursor: -1,
    orchestratorPaneId: 'pane-orch', orchestratorSpawnPending: false, paneMeta: {}, messages: [], stages: [], agents: [],
    runs: [{ id: 'run-1', title: 'Plan', root: 'C:/repo', 
      attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS }],
    globalSettings: DEFAULT_GLOBAL_SETTINGS, globalSettingsError: null, settingsOpen: false,
    planSettingsErrors: {}, planSettingsOpen: false, view: 'orch', setView: vi.fn(),
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('agent CLI selection', () => {
  it('resolves a plan override before the global default', () => {
    expect(effectiveAgentCli(DEFAULT_PLAN_SETTINGS, undefined)).toBe('omp');
    expect(effectiveAgentCli(DEFAULT_PLAN_SETTINGS, { default_cli: 'claude' })).toBe('claude');
    expect(effectiveAgentCli({ ...DEFAULT_PLAN_SETTINGS, agent_cli: 'omp' }, { default_cli: 'claude' })).toBe('omp');
    expect(effectiveAgentCli({ ...DEFAULT_PLAN_SETTINGS, agent_cli: null }, { default_cli: 'claude' })).toBe('claude');
  });

  it('applies the daemon default and launches orchestrators with the effective CLI', () => {
    usePool.setState({ orchestratorPaneId: null });
    act(() => usePool.getState().applySnapshot(snapshot(DEFAULT_PLAN_SETTINGS, 'claude')));
    expect(usePool.getState().globalSettings.default_cli).toBe('claude');
    expect(usePool.getState().agentCliFor('run-1')).toBe('claude');

    usePool.setState({ orchestratorPaneId: null, orchestratorSpawnPending: false });
    usePool.getState().ensureOrchestrator();
    const spawn = commands().find((command) => command.kind === 'agent-spawn');
    expect(spawn?.profile).toEqual({ name: 'orchestrator · claude', binary: 'claude', args: [], profile: '' });

    // Plain agents are plan-less sessions; only the orchestrator stays plan-bound.
    vi.mocked(postCmd).mockClear();
    usePool.getState().spawnTerminals('agent', 1, 'omp');
    expect(commands()[0]).toEqual({ kind: 'session-create', root: 'C:/repo', mode: 'worktree', agent_cli: 'omp' });
  });

  it('stores a plan override and can return the plan to the global default', () => {
    usePool.setState({ globalSettings: { default_cli: 'claude', claude_skip_permissions: false, auto_accept_stages: false, auto_accept_knowledge: false } });
    act(() => root.render(<OrchView />));
    expect(host.querySelector('.orch-settings-summary')?.getAttribute('aria-label')).toMatch(/^Plan settings: Claude Code · /);
    act(() => host.querySelector<HTMLButtonElement>('.orch-settings-summary')!.click());
    const select = () => host.querySelector<HTMLSelectElement>('.plan-settings select')!;
    expect(select().selectedOptions[0]?.textContent).toBe('Global default (Claude Code)');
    act(() => { select().value = 'omp'; select().dispatchEvent(new Event('change', { bubbles: true })); });
    expect(commands().at(-1)).toMatchObject({ kind: 'run-set-settings', run_id: 'run-1', settings: { agent_cli: 'omp' } });

    act(() => usePool.setState({ runs: [{ ...usePool.getState().runs[0]!, settings: { ...DEFAULT_PLAN_SETTINGS, agent_cli: 'omp' } }] }));
    expect(host.querySelector('.orch-settings-summary')?.getAttribute('aria-label')).toMatch(/^Plan settings: OMP · /);
    act(() => { select().value = 'global'; select().dispatchEvent(new Event('change', { bubbles: true })); });
    expect(commands().at(-1)).toMatchObject({ kind: 'run-set-settings', settings: { agent_cli: null } });
  });

  it('changes the global default from Settings', () => {
    usePool.setState({ settingsOpen: true });
    act(() => root.render(<SettingsModal />));
    click('OMP');
    click('Claude Code');
    // settings-set replaces the record, so every field goes along unchanged.
    expect(commands().at(-1)).toEqual({ kind: 'settings-set', settings: { default_cli: 'claude', claude_skip_permissions: false, auto_accept_stages: false, auto_accept_knowledge: false, archived_idle_sleep_minutes: 15, orchestrator_idle_sleep_minutes: 60, auto_accept_claude_trust: true, worker_stall_minutes: 10, brief_escalation_minutes: 3, notifications: { questions: true, replies: true, briefs: true, quiet_hours: null, quiet_hours_blocking: false, fyi_digest: 'off' } } });
  });

  it('defaults the launch picker to the plan CLI and still allows another', () => {
    usePool.setState({ runs: [{ ...usePool.getState().runs[0]!, settings: { ...DEFAULT_PLAN_SETTINGS, agent_cli: 'claude' } }] });
    act(() => root.render(<LaunchModal kind="agent" onClose={() => {}} />));
    expect(host.querySelector('.choice-trigger')?.textContent).toContain('Claude Code');
    click('Open agent');
    expect(commands()[0]).toMatchObject({ kind: 'session-create', agent_cli: 'claude' });

    vi.mocked(postCmd).mockClear();
    act(() => root.render(<LaunchModal key="second" kind="agent" onClose={() => {}} />));
    click('Claude Code');
    click('OMP');
    click('Open agent');
    expect(commands()[0]).toMatchObject({ kind: 'session-create', agent_cli: 'omp' });
  });
});
