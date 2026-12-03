// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SessionView } from './SessionView';
import { terminalPaneRole, usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS } from './runs-model';
import { promoteConsequence, sessionPromoteCommand, type SessionSummary } from './sessions-model';
import type { Run, Snapshot } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(),
  isDemo: () => false,
  openStream: () => () => {},
}));
import { fetchSnapshot, postCmd } from './daemon';

const WORKTREE: SessionSummary = {
  id: 'session-1', title: 'Fix login', root: 'C:/repo', agentCli: 'claude', mode: 'worktree', state: 'open',
  cwd: 'C:/wt/session-1', branch: 'sambl/session-1', baseBranch: 'main', archived: false,
};
const MAIN: SessionSummary = {
  id: 'session-2', title: 'Shell', root: 'C:/repo', agentCli: null, mode: 'main', state: 'open', cwd: 'C:/repo', archived: false,
};
const PLAN = { id: 'run-1', title: 'Plan one', root: 'C:/repo', attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS };
const planRun: Run = { id: 'run-1', title: 'Plan one', status: 'running', root: 'C:/repo', archived: false, pipeline: { stages: [] } };

/** What the daemon reports once session-1 was promoted: a plan whose agent pane is the orchestrator. */
function promotedSnapshot(title: string): Snapshot {
  const promoted: Run = {
    id: 'session-1', title, status: 'running', root: 'C:/repo', archived: false, pipeline: { stages: [] }, kind: 'plan',
    session: { cwd: 'C:/wt/session-1', mode: 'worktree', agent_cli: 'claude', state: 'promoted' },
    settings: { ...DEFAULT_PLAN_SETTINGS, worktree_policy: 'isolated', agent_cli: 'claude' },
    branches: [{ repo: '', base_branch: 'main', plan_branch: 'sambl/session-1', worktree: 'C:/wt/session-1', forked_from: 'base' }],
  };
  return {
    cursor: 5, runs: [planRun, promoted], workspaces: [], stages: [], attention: [], artifacts: [], attempts: [], messages: [],
    agents: [
      { id: 'agent-orch', profile: 'orchestrator · claude', run_id: 'run-1', pane_id: 'pane-orch' },
      { id: 'agent-s1', profile: 'claude', run_id: 'session-1', pane_id: 'pane-session-1' },
    ],
    panes: [
      { id: 'pane-orch', run_id: 'run-1', title: 'orchestrator · claude' },
      { id: 'pane-session-1', run_id: 'session-1', title: 'orchestrator · claude' },
    ],
  };
}

let host: HTMLDivElement;
let root: Root;
const commands = () => vi.mocked(postCmd).mock.calls.map(([, command]) => command as Record<string, unknown>);
const sent = (kind: string) => commands().filter((command) => command.kind === kind);
const flush = () => act(async () => { for (let i = 0; i < 8; i += 1) await Promise.resolve(); });
function button(name: string): HTMLButtonElement {
  const found = [...host.querySelectorAll('button')].find((item) => item.textContent?.trim() === name || item.getAttribute('aria-label') === name);
  if (!found) throw new Error(`Missing button: ${name}`);
  return found;
}
const click = (name: string) => act(() => button(name).dispatchEvent(new MouseEvent('click', { bubbles: true })));
function type(input: HTMLInputElement, value: string) {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(input, value);
  act(() => { input.dispatchEvent(new Event('input', { bubbles: true })); });
}
const dialog = () => host.querySelector<HTMLFormElement>('.session-promote');

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  vi.mocked(fetchSnapshot).mockReset().mockReturnValue(new Promise(() => {}));
  const core = new PanePoolCore();
  core.register('pane-orch', 'run-1', 'orchestrator · claude');
  core.register('pane-session-1', 'session-1', 'claude');
  usePool.setState({
    ...usePool.getInitialState(), core, conn: 'live', view: 'orch', globalSettings: DEFAULT_GLOBAL_SETTINGS,
    runs: [PLAN], runId: 'run-1', orchestratorPaneId: 'pane-orch', sessions: [WORKTREE, MAIN],
    agents: [
      { id: 'agent-orch', profile: 'orchestrator · claude', run_id: 'run-1', pane_id: 'pane-orch' },
      { id: 'agent-s1', profile: 'claude', run_id: 'session-1', pane_id: 'pane-session-1' },
    ],
  });
  usePool.getState().selectSession('session-1');
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('Promote to plan', () => {
  it('promotes after naming the plan and binds the session agent pane as its orchestrator', async () => {
    vi.mocked(fetchSnapshot).mockResolvedValue(promotedSnapshot('Login rework'));
    act(() => root.render(<SessionView />));
    click('Promote to plan');
    expect(dialog()?.querySelector('h2')?.textContent).toBe('Turn Fix login into a plan?');
    expect(dialog()?.textContent).toContain(promoteConsequence(WORKTREE));
    const input = dialog()!.querySelector('input')!;
    expect(input.value).toBe('Fix login');
    expect(sent('session-promote')).toEqual([]);

    type(input, 'Login rework');
    act(() => dialog()!.requestSubmit());
    expect(sent('session-promote')).toEqual([sessionPromoteCommand('session-1', 'Login rework')]);
    expect(sent('session-promote')[0]).toEqual({ kind: 'session-promote', run_id: 'session-1', title: 'Login rework' });
    await flush();

    // It is a plan now, open in the Plan view with the same pane as orchestrator.
    const state = usePool.getState();
    expect(state).toMatchObject({ view: 'orch', runId: 'session-1', sessionId: null, orchestratorPaneId: 'pane-session-1' });
    expect(state.sessions.some((session) => session.id === 'session-1')).toBe(false);
    expect(state.runs.find((run) => run.id === 'session-1')).toMatchObject({ title: 'Login rework', settings: { worktree_policy: 'isolated' } });
    expect(state.core.ordered().find((pane) => pane.id === 'pane-session-1')?.title).toBe('orchestrator · claude');
    expect(terminalPaneRole('pane-session-1', state.orchestratorPaneId, 'agent')).toBe('Orchestrator');
    expect(state.orchestratorSpawnPending).toBe(false);
    // The live agent is kept: no second orchestrator is started for the plan.
    expect(sent('agent-spawn').filter((command) => command.run_id === 'session-1')).toEqual([]);
    expect(state.agents.find((agent) => agent.pane_id === 'pane-session-1')?.id).toBe('agent-s1');
    expect(state.sessionPending).toEqual({});
  });

  it('keeps the session and shows why when the daemon refuses', async () => {
    vi.mocked(postCmd).mockRejectedValue(new Error('could not commit the session work'));
    act(() => root.render(<SessionView />));
    click('Promote to plan');
    act(() => dialog()!.requestSubmit());
    await flush();
    expect(dialog()?.querySelector('[role="alert"]')?.textContent).toBe('Not promoted: could not commit the session work');
    expect(usePool.getState()).toMatchObject({ view: 'session', sessionId: 'session-1', runId: 'run-1' });
    expect(usePool.getState().sessionPending).toEqual({});
  });

  it('sends nothing when cancelled', () => {
    act(() => root.render(<SessionView />));
    click('Promote to plan');
    click('Cancel');
    expect(dialog()).toBeNull();
    expect(sent('session-promote')).toEqual([]);
  });

  it('tells a main-mode terminal session that its checkout stays and a new orchestrator starts', () => {
    usePool.getState().selectSession('session-2');
    act(() => root.render(<SessionView />));
    click('Promote to plan');
    const text = dialog()?.textContent ?? '';
    expect(text).toContain('starts an orchestrator of its own');
    expect(text).toContain('workspace checkout, which is left as it is');
  });

  it('is unavailable while offline', () => {
    usePool.setState({ conn: 'offline' });
    act(() => root.render(<SessionView />));
    expect(button('Promote to plan').disabled).toBe(true);
  });

  it('promotes a demo session locally with its pane as orchestrator', async () => {
    usePool.setState({ ...usePool.getInitialState(), core: new PanePoolCore() });
    usePool.getState().loadDemo();
    usePool.getState().selectSession('session-7');
    expect(await usePool.getState().promoteSession('session-7', 'Login flake')).toBe(true);
    const state = usePool.getState();
    expect(state).toMatchObject({ view: 'orch', runId: 'session-7', orchestratorPaneId: 'pane-session-7' });
    expect(state.runs.find((run) => run.id === 'session-7')?.title).toBe('Login flake');
    expect(state.sessions.some((session) => session.id === 'session-7')).toBe(false);
    expect(postCmd).not.toHaveBeenCalled();
  });
});
