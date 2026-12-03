// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Sidebar } from './Sidebar';
import { LaunchModal } from './LaunchModal';
import { Palette } from './Palette';
import { SessionView } from './SessionView';
import { NeedsDrawer } from './NeedsDrawer';
import { TIP_CHECK_MS, usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS, workspaceKey } from './runs-model';
import { CLAUDE_TRUST_HINT, MAIN_MODE_WARNING, SESSION_DIRTY_CHECKOUT, openSessions, workspaceRoots, type SessionSummary } from './sessions-model';
import type { LandingPreview } from './landing';
import type { Run, Snapshot } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(),
  isDemo: () => false,
  openStream: () => () => {},
}));
import { fetchSnapshot, postCmd } from './daemon';

const PREVIEW: LandingPreview = {
  run_id: 'session-1', confirmation: '',
  repos: [{
    repo: '', base_branch: 'main', plan_branch: 'sambl/session-1', base_sha: 'base', plan_sha: 'tip',
    commits: [{ sha: '1111111aaa', subject: 'Fix the login wait' }, { sha: '2222222bbb', subject: 'Retry on 429' }],
    files: ['e2e/login.spec.ts', 'e2e/auth.ts', 'e2e/wait.ts'],
    blocking: [], push_triggers: [], pending_migrations: [], warnings: [],
  }],
};

const WORKTREE: SessionSummary = {
  id: 'session-1', title: 'Fix login', root: 'C:/repo', agentCli: 'claude', mode: 'worktree', state: 'open',
  cwd: 'C:/wt/session-1', branch: 'sambl/session-1', baseBranch: 'main', archived: false,
};
const MAIN: SessionSummary = {
  id: 'session-2', title: 'Shell', root: 'C:/repo', agentCli: null, mode: 'main', state: 'open', cwd: 'C:/repo', archived: false,
};
const LANDED: SessionSummary = { ...WORKTREE, id: 'session-0', title: 'Old work', state: 'landed', archived: true };
const PLAN = { id: 'run-1', title: 'Plan one', root: 'C:/repo', attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS };

const planRun: Run = { id: 'run-1', title: 'Plan one', status: 'running', root: 'C:/repo', archived: false, pipeline: { stages: [] } };
function sessionRun(id: string, root: string, mode: 'worktree' | 'main', agentCli: 'omp' | 'claude' | null): Run {
  return {
    id, title: `${agentCli ?? 'terminal'} session`, status: 'running', root, archived: false, pipeline: { stages: [] }, kind: 'session',
    session: { cwd: mode === 'main' ? root : `C:/wt/${id}`, mode, agent_cli: agentCli, state: 'open' },
    branches: mode === 'main' ? [] : [{ repo: '', base_branch: 'main', plan_branch: `sambl/${id}`, worktree: `C:/wt/${id}`, forked_from: 'base' }],
  };
}
function snapshot(runs: Run[], extra: Partial<Snapshot> = {}): Snapshot {
  return { cursor: 1, runs, workspaces: [], stages: [], agents: [], panes: [], attention: [], artifacts: [], attempts: [], messages: [], ...extra };
}

let host: HTMLDivElement;
let root: Root;
const commands = () => vi.mocked(postCmd).mock.calls.map(([, command]) => command as Record<string, unknown>);
const sent = (kind: string) => commands().filter((command) => command.kind === kind);
const flush = () => act(async () => { for (let i = 0; i < 5; i += 1) await Promise.resolve(); });
function button(name: string): HTMLButtonElement {
  const found = [...host.querySelectorAll('button')].find((item) => item.textContent?.trim().startsWith(name) || item.getAttribute('aria-label') === name);
  if (!found) throw new Error(`Missing button: ${name}`);
  return found;
}
const click = (name: string) => act(() => button(name).dispatchEvent(new MouseEvent('click', { bubbles: true })));
function type(input: HTMLInputElement, value: string) {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(input, value);
  act(() => { input.dispatchEvent(new Event('input', { bubbles: true })); });
}

/** The shell's launch slot: the New session dialog while one is asked for. */
function LaunchSlot() {
  const kind = usePool((s) => s.launchKind);
  return kind ? <LaunchModal kind={kind} onClose={() => usePool.getState().setLaunch(null)} /> : null;
}

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockImplementation(async (_base, command) => (
    (command as { kind: string }).kind === 'run-land-preview' ? { result: PREVIEW } : {}
  ));
  vi.mocked(fetchSnapshot).mockReset().mockReturnValue(new Promise(() => {}));
  usePool.setState({
    ...usePool.getInitialState(), core: new PanePoolCore(), conn: 'live', view: 'orch', globalSettings: DEFAULT_GLOBAL_SETTINGS,
    runs: [PLAN], runId: 'run-1', orchestratorPaneId: 'pane-orch',
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('sessions in the store', () => {
  it('keeps session runs out of the plans and never selects one as the plan', () => {
    const snap = snapshot([sessionRun('session-1', 'C:/repo', 'worktree', 'claude'), planRun, sessionRun('session-2', 'C:/repo', 'main', null)]);
    usePool.setState({ runs: [], runId: null });
    act(() => usePool.getState().applySnapshot(snap));
    const state = usePool.getState();
    expect(state.runs.map((run) => run.id)).toEqual(['run-1']);
    expect(state.runId).toBe('run-1');
    expect(state.sessions.map((session) => [session.id, session.mode, session.agentCli])).toEqual([
      ['session-1', 'worktree', 'claude'],
      ['session-2', 'main', null],
    ]);

    usePool.setState({ runs: [], runId: null });
    act(() => usePool.getState().applySnapshot(snapshot([sessionRun('session-1', 'C:/repo', 'worktree', 'claude')], { cursor: 2 })));
    expect(usePool.getState().runId).toBeNull();
    expect(usePool.getState().runs).toEqual([]);
  });

  it('leaves the Session view when its session ends elsewhere', () => {
    usePool.setState({ sessions: [WORKTREE] });
    usePool.getState().selectSession('session-1');
    expect(usePool.getState()).toMatchObject({ view: 'session', sessionId: 'session-1' });
    const ended = sessionRun('session-1', 'C:/repo', 'worktree', 'claude');
    ended.session = { ...ended.session!, state: 'discarded' };
    act(() => usePool.getState().applySnapshot(snapshot([planRun, ended], { cursor: 3 })));
    expect(usePool.getState()).toMatchObject({ view: 'home', sessionId: null });
  });

  it('keeps the orchestrator launch plan-bound', () => {
    usePool.setState({ orchestratorPaneId: null });
    usePool.getState().ensureOrchestrator();
    expect(sent('agent-spawn')).toHaveLength(1);
    expect(sent('agent-spawn')[0]).toMatchObject({ run_id: 'run-1' });
    expect(sent('session-create')).toHaveLength(0);
  });
});

describe('sidebar sessions', () => {
  beforeEach(() => {
    usePool.setState({
      sessions: [WORKTREE, MAIN, LANDED],
      agents: [{ id: 'agent-s1', pane_id: 'pane-session-1', run_id: 'session-1', profile: 'claude' }],
    });
  });

  it('lists open sessions above the plans with agent, mode, branch, live/idle and changed files', async () => {
    act(() => root.render(<Sidebar />));
    await flush();
    const labels = [...host.querySelectorAll('.scroll .lbl')].map((el) => el.textContent);
    expect(labels.slice(0, 2)).toEqual(['Sessions', 'Workspaces']);
    const rows = [...host.querySelectorAll<HTMLElement>('[data-session]')];
    expect(rows.map((row) => row.dataset.session)).toEqual(['session-1', 'session-2']);
    expect(rows[0].querySelector('.t')?.textContent).toBe('Fix login');
    expect(rows[0].querySelector('.session-meta')?.textContent).toBe('Claude Code · worktree · sambl/session-1 · 3 files changed');
    expect(rows[0].querySelector('.session-state')?.textContent).toBe('live');
    expect(rows[1].querySelector('.session-meta')?.textContent).toBe('Terminal · main checkout · workspace checkout');
    expect(rows[1].querySelector('.session-state')?.textContent).toBe('idle');
    // Only a worktree session has a branch to preview.
    expect(sent('run-land-preview')).toEqual([{ kind: 'run-land-preview', run_id: 'session-1' }]);
  });

  it('opens a session in the Session view', () => {
    act(() => root.render(<Sidebar />));
    act(() => host.querySelector<HTMLButtonElement>('[data-session="session-2"] button')!.click());
    expect(usePool.getState()).toMatchObject({ view: 'session', sessionId: 'session-2' });
    expect(host.querySelector('[data-session="session-2"] button')?.getAttribute('aria-current')).toBe('true');
  });

  it('shows an empty Sessions list when none are open', () => {
    usePool.setState({ sessions: [LANDED] });
    act(() => root.render(<Sidebar />));
    expect(host.querySelector('.sessions .plan-empty')?.textContent).toBe('No open sessions.');
  });
});

describe('launching a session with no plan selected', () => {
  beforeEach(() => {
    usePool.setState({ runs: [], runId: null, sessions: [], orchestratorPaneId: null });
  });

  it('starts a terminal session in a typed folder from the sidebar, in main mode with a warning', async () => {
    const created = sessionRun('session-5', 'C:/fresh', 'main', null);
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot([created], { cursor: 4 }));
    act(() => root.render(<><Sidebar /><LaunchSlot /></>));
    click('New session');
    expect(host.querySelector('.launch-dialog')).not.toBeNull();
    type(host.querySelector<HTMLInputElement>('input[aria-label="Workspace folder"]')!, 'C:/fresh');
    // An agent defaults to a worktree of its own, a plain terminal to the checkout.
    expect(host.textContent).not.toContain(MAIN_MODE_WARNING);
    act(() => host.querySelector<HTMLButtonElement>('.launch-kind button:last-child')!.click());
    expect(button('Main checkout').className).toBe('choice-trigger');
    expect(host.querySelector('.launch-warning')?.textContent).toBe(MAIN_MODE_WARNING);
    click('Open terminal');
    expect(sent('session-create')).toEqual([{ kind: 'session-create', root: 'C:/fresh', mode: 'main', agent_cli: null }]);
    expect(sent('agent-spawn')).toEqual([]);
    expect(host.querySelector('.launch-dialog')).toBeNull();
    await flush();
    expect(usePool.getState()).toMatchObject({ view: 'session', sessionId: 'session-5', runId: null });
  });

  it('shows the session as starting at once, then swaps in the created one', async () => {
    let answer: (value: unknown) => void = () => {};
    vi.mocked(postCmd).mockImplementation(() => new Promise((resolve) => { answer = resolve; }));
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot([sessionRun('session-6', 'C:/repo', 'worktree', 'claude')], { cursor: 5 }));
    usePool.setState({ sessions: [MAIN], view: 'orch' });
    act(() => root.render(<><Sidebar /><SessionView /></>));
    act(() => usePool.getState().spawnTerminals('agent', 1, 'claude', undefined, { root: 'C:/repo' }));
    // Before the daemon answers: a starting row, selected, and the Session view's starting header.
    expect(usePool.getState()).toMatchObject({ view: 'session', sessionId: null, sessionStarting: { root: 'C:/repo', agentCli: 'claude', mode: 'worktree', count: 1 } });
    const row = host.querySelector('.sessions [data-starting] .session-item');
    expect(row?.textContent).toContain('Starting Claude Code…');
    expect(row?.getAttribute('aria-current')).toBe('true');
    expect(host.querySelector('.session-head[data-starting]')?.textContent).toContain('Creating its worktree and branch, then starting Claude Code');
    expect(button('New session').disabled).toBe(true);
    // A snapshot in the meantime keeps the view.
    await act(async () => { await usePool.getState().applySnapshot(snapshot([sessionRun('session-2', 'C:/repo', 'main', null)])); });
    expect(usePool.getState().view).toBe('session');
    answer({});
    await flush();
    expect(usePool.getState()).toMatchObject({ view: 'session', sessionId: 'session-6', sessionStarting: null });
    expect(host.querySelector('.sessions [data-starting]')).toBeNull();
    expect(host.querySelector('.session-head[data-session="session-6"]')).not.toBeNull();
  });

  it('goes back where the user was when the session cannot start', async () => {
    vi.mocked(postCmd).mockRejectedValue(new Error('session could not start: spawn claude exited 1'));
    usePool.setState({ sessions: [MAIN], view: 'orch' });
    act(() => root.render(<Sidebar />));
    act(() => usePool.getState().spawnTerminals('agent', 1, 'claude', undefined, { root: 'C:/repo' }));
    expect(usePool.getState().view).toBe('session');
    await flush();
    expect(usePool.getState()).toMatchObject({ view: 'orch', sessionStarting: null, sessionCreateError: 'session could not start: spawn claude exited 1' });
    expect(host.querySelector('[role="alert"]')?.textContent).toContain('spawn claude exited 1');
  });

  it('defaults the agent to the Settings default and the folder to a known workspace', () => {
    usePool.setState({ sessions: [MAIN], globalSettings: { default_cli: 'claude' } });
    act(() => root.render(<LaunchModal kind="agent" onClose={() => {}} />));
    expect([...host.querySelectorAll('.choice-trigger')].map((el) => el.textContent)).toEqual(['Claude Code ⌄', 'repo ⌄', 'Own worktree ⌄', '1 ⌄']);
    click('Open agent');
    // The dialog sends its skip-permissions choice for Claude Code.
    expect(sent('session-create')).toEqual([{ kind: 'session-create', root: 'C:/repo', mode: 'worktree', agent_cli: 'claude', claude_skip_permissions: false }]);
  });

  it('still lets a terminal pick its own worktree', () => {
    usePool.setState({ sessions: [MAIN] });
    act(() => root.render(<LaunchModal kind="terminal" onClose={() => {}} />));
    click('Main checkout');
    click('Own worktree');
    expect(host.textContent).not.toContain(MAIN_MODE_WARNING);
    click('Open terminal');
    expect(sent('session-create')).toEqual([{ kind: 'session-create', root: 'C:/repo', mode: 'worktree', agent_cli: null }]);
  });

  it('opens plain terminals in the workspace root and agents in a worktree', () => {
    usePool.setState({ sessions: [MAIN] });
    usePool.getState().spawnTerminals('terminal', 1);
    usePool.getState().spawnTerminals('agent', 1, 'claude');
    expect(sent('session-create')).toEqual([
      { kind: 'session-create', root: 'C:/repo', mode: 'main', agent_cli: null },
      { kind: 'session-create', root: 'C:/repo', mode: 'worktree', agent_cli: 'claude' },
    ]);
  });

  it('opens several panes as one session', () => {
    usePool.setState({ sessions: [MAIN] });
    usePool.getState().spawnTerminals('agent', 3, 'claude');
    usePool.getState().spawnTerminals('terminal', 2);
    expect(sent('session-create')).toEqual([
      { kind: 'session-create', root: 'C:/repo', mode: 'worktree', agent_cli: 'claude', panes: 3 },
      { kind: 'session-create', root: 'C:/repo', mode: 'main', agent_cli: null, panes: 2 },
    ]);
  });

  it('opens one session per pane when asked for separate sessions', () => {
    usePool.setState({ sessions: [MAIN] });
    usePool.getState().spawnTerminals('agent', 2, 'omp', undefined, { separate: true });
    expect(sent('session-create')).toEqual([
      { kind: 'session-create', root: 'C:/repo', mode: 'worktree', agent_cli: 'omp' },
      { kind: 'session-create', root: 'C:/repo', mode: 'worktree', agent_cli: 'omp' },
    ]);
  });

  it('launches a multi-pane agent from the dialog as one session unless separate is ticked', () => {
    usePool.setState({ sessions: [MAIN], globalSettings: { default_cli: 'claude' } });
    act(() => root.render(<LaunchModal kind="agent" onClose={() => {}} />));
    expect(host.querySelector('.launch-check')).toBeNull();
    click('1');
    click('3');
    expect(host.textContent).toContain('One session with 3 panes.');
    click('Open agent');
    act(() => root.render(<></>));
    act(() => root.render(<LaunchModal kind="agent" onClose={() => {}} />));
    click('1');
    click('2');
    act(() => host.querySelector<HTMLInputElement>('.launch-check input')!.click());
    expect(host.textContent).toContain('2 sessions with one pane each.');
    click('Open agent');
    expect(sent('session-create')).toEqual([
      { kind: 'session-create', root: 'C:/repo', mode: 'worktree', agent_cli: 'claude', panes: 3, claude_skip_permissions: false },
      { kind: 'session-create', root: 'C:/repo', mode: 'worktree', agent_cli: 'claude', claude_skip_permissions: false },
      { kind: 'session-create', root: 'C:/repo', mode: 'worktree', agent_cli: 'claude', claude_skip_permissions: false },
    ]);
  });

  it('asks for a folder when no workspace is known', () => {
    usePool.getState().spawnTerminals('agent', 1);
    expect(sent('session-create')).toEqual([]);
    expect(usePool.getState().sessionCreateError).toMatch(/workspace folder/);
  });

  it('offers New session and open sessions in the palette', () => {
    usePool.setState({ sessions: [WORKTREE], paletteOpen: true });
    act(() => root.render(<Palette />));
    // v4 groups the row under "Sessions"; its hint reads the agent, mode and state.
    const row = button('Fix login');
    expect(row.getAttribute('data-group')).toBe('Sessions');
    expect(row.textContent).toContain('claude code · worktree · idle');
    click('New session…');
    expect(usePool.getState().launchKind).toBe('agent');
  });
});

describe('session land and discard', () => {
  beforeEach(() => {
    const core = new PanePoolCore();
    core.register('pane-session-1', 'session-1', 'claude');
    core.register('pane-plan', 'run-1', 'terminal');
    usePool.setState({ core, sessions: [WORKTREE, MAIN], agents: [{ id: 'agent-s1', pane_id: 'pane-session-1', run_id: 'session-1', profile: 'claude' }] });
    usePool.getState().selectSession('session-1');
  });

  it('lands a worktree session after previewing it', async () => {
    act(() => root.render(<SessionView />));
    await flush();
    expect(host.querySelector('.session-facts')?.textContent).toBe('LiveClaude Codeworktree3 files changed');
    click('Land Fix login');
    await flush();
    expect(host.querySelector('.land-dialog h2')?.textContent).toBe('Land Fix login?');
    click('Land 2 commits');
    expect(sent('session-land')).toEqual([{ kind: 'session-land', run_id: 'session-1' }]);
    await flush();
    expect(usePool.getState()).toMatchObject({ view: 'home', sessionId: null });
    expect(usePool.getState().core.ordered().map((pane) => pane.id)).toEqual(['pane-plan']);
  });

  it('discards only after the confirm', async () => {
    act(() => root.render(<SessionView />));
    click('Discard');
    const dialog = host.querySelector('[role="alertdialog"]');
    expect(dialog?.textContent).toContain('branch sambl/session-1 are deleted');
    expect(sent('session-discard')).toEqual([]);
    click('Cancel');
    expect(host.querySelector('[role="alertdialog"]')).toBeNull();
    expect(sent('session-discard')).toEqual([]);

    click('Discard');
    click('Discard session');
    expect(sent('session-discard')).toEqual([{ kind: 'session-discard', run_id: 'session-1' }]);
    await flush();
    expect(usePool.getState()).toMatchObject({ view: 'home', sessionId: null });
  });

  it('keeps the session and shows why when the daemon refuses', async () => {
    vi.mocked(postCmd).mockImplementation(async (_base, command) => {
      if ((command as { kind: string }).kind === 'session-discard') throw new Error('could not remove the session worktree');
      return (command as { kind: string }).kind === 'run-land-preview' ? { result: PREVIEW } : {};
    });
    act(() => root.render(<SessionView />));
    click('Discard');
    click('Discard session');
    await flush();
    expect(host.querySelector('[role="alertdialog"] [role="alert"]')?.textContent).toBe('Not discarded: could not remove the session worktree');
    expect(usePool.getState()).toMatchObject({ view: 'session', sessionId: 'session-1' });
  });

  it('explains that a main-mode session has nothing to land', () => {
    usePool.getState().selectSession('session-2');
    act(() => root.render(<SessionView />));
    const land = button('Land Shell');
    expect(land.getAttribute('aria-disabled')).toBe('true');
    expect(host.querySelector('.land-why')?.textContent).toMatch(/workspace checkout/);
    expect(host.querySelector('.session-warning')?.textContent).toBe(MAIN_MODE_WARNING);
    act(() => land.click());
    expect(host.querySelector('.land-dialog')).toBeNull();
    expect(sent('session-land')).toEqual([]);
  });
});

describe('session land preview follows the branch tip', () => {
  const EMPTY: LandingPreview = { ...PREVIEW, repos: [{ ...PREVIEW.repos[0], plan_sha: 'base', commits: [], files: [] }] };
  let tip = 'base';
  beforeEach(() => {
    tip = 'base';
    vi.mocked(postCmd).mockImplementation(async (_base, command) => {
      const kind = (command as { kind: string }).kind;
      if (kind === 'run-land-preview') return { result: tip === 'base' ? EMPTY : { ...PREVIEW, repos: [{ ...PREVIEW.repos[0], plan_sha: tip }] } };
      if (kind === 'run-branch-tips') return { result: { tips: [{ repo: '', branch: 'sambl/session-1', sha: tip }] } };
      return {};
    });
    const core = new PanePoolCore();
    core.register('pane-session-1', 'session-1', 'claude');
    usePool.setState({ core, sessions: [WORKTREE], agents: [{ id: 'agent-s1', pane_id: 'pane-session-1', run_id: 'session-1', profile: 'claude' }] });
    usePool.getState().selectSession('session-1');
  });

  it('enables Land as soon as the agent commits, without waiting for the periodic refresh (F2)', async () => {
    act(() => root.render(<SessionView />));
    await flush();
    expect(button('Land Fix login').getAttribute('aria-disabled')).toBe('true');
    expect(sent('run-land-preview')).toHaveLength(1);

    // The agent commits; its pane prints. Output triggers a cheap tip check, and the moved tip a new preview.
    tip = 'after-commit';
    act(() => usePool.getState().recordPaneOutput('pane-session-1'));
    await flush();
    expect(sent('run-branch-tips')).toEqual([{ kind: 'run-branch-tips', run_id: 'session-1' }]);
    expect(sent('run-land-preview')).toHaveLength(2);
    await flush();
    expect(button('Land Fix login').getAttribute('aria-disabled')).toBeNull();
    expect(host.querySelector('.session-facts')?.textContent).toContain('3 files changed');
  });

  it('checks tips at most once per TIP_CHECK_MS and re-reads the preview only when a tip moved', async () => {
    vi.useFakeTimers();
    try {
      usePool.setState({ landPreviews: { 'session-9': { preview: { ...PREVIEW, run_id: 'session-9' }, loading: false, key: 'sambl/session-9' } } });
      tip = 'tip';
      const check = () => usePool.getState().checkBranchTips('session-9', 'sambl/session-9');
      check(); check(); check();
      await flush();
      expect(sent('run-branch-tips')).toHaveLength(1);
      // Same tip as the preview: nothing to re-read.
      expect(sent('run-land-preview')).toHaveLength(0);
      tip = 'moved';
      await act(async () => { await vi.advanceTimersByTimeAsync(TIP_CHECK_MS); });
      await flush();
      expect(sent('run-branch-tips')).toHaveLength(2);
      expect(sent('run-land-preview')).toEqual([{ kind: 'run-land-preview', run_id: 'session-9' }]);
    } finally {
      vi.useRealTimers();
    }
  });

  it('never checks tips for a main-mode session', async () => {
    usePool.setState({ sessions: [WORKTREE, MAIN], agents: [{ id: 'agent-s2', pane_id: 'pane-session-2', run_id: 'session-2', profile: '' }] });
    usePool.getState().selectSession('session-2');
    act(() => root.render(<SessionView />));
    act(() => usePool.getState().recordPaneOutput('pane-session-2'));
    await flush();
    expect(sent('run-branch-tips')).toEqual([]);
  });
});

describe('Claude trust prompt hint', () => {
  const PROMPT = 'Quick safety check: Is this a project you created or one you trust?\n❯ 1. No, exit\n  2. Yes, I trust this folder';

  it('explains the trust prompt while a session pane shows it and auto-accept is off, and never answers it', async () => {
    const core = new PanePoolCore();
    core.register('pane-session-1', 'session-1', 'claude');
    let screen = PROMPT;
    usePool.setState({
      core, sessions: [WORKTREE], agents: [{ id: 'agent-s1', pane_id: 'pane-session-1', run_id: 'session-1', profile: 'claude' }],
      handles: { 'pane-session-1': { readVisible: () => screen, focus: () => {} } as never },
      globalSettings: { ...DEFAULT_GLOBAL_SETTINGS, auto_accept_claude_trust: false },
    });
    usePool.getState().selectSession('session-1');
    vi.useFakeTimers();
    try {
      act(() => root.render(<SessionView />));
      act(() => usePool.getState().recordPaneOutput('pane-session-1', 10_000));
      // xterm parses output asynchronously: the screen is read once it settled.
      expect(host.querySelector('.session-trust')).toBeNull();
      await act(async () => { await vi.advanceTimersByTimeAsync(1_200); });
      expect(host.querySelector('.session-trust')?.textContent).toBe(CLAUDE_TRUST_HINT);
      expect(sent('session-send')).toEqual([]);

      screen = '> Try "fix lint errors"\n? for shortcuts';
      act(() => usePool.getState().recordPaneOutput('pane-session-1', 12_000));
      await act(async () => { await vi.advanceTimersByTimeAsync(1_200); });
      expect(host.querySelector('.session-trust')).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it('shows no hint while the daemon answers the prompt (auto-accept on, or on for the workspace)', async () => {
    const core = new PanePoolCore();
    core.register('pane-session-1', 'session-1', 'claude');
    usePool.setState({
      core, sessions: [WORKTREE], agents: [{ id: 'agent-s1', pane_id: 'pane-session-1', run_id: 'session-1', profile: 'claude' }],
      handles: { 'pane-session-1': { readVisible: () => PROMPT, focus: () => {} } as never },
      globalSettings: { ...DEFAULT_GLOBAL_SETTINGS, auto_accept_claude_trust: false },
      workspaceClaudeTrust: { [workspaceKey(WORKTREE.root, WORKTREE.id)]: true },
    });
    usePool.getState().selectSession('session-1');
    vi.useFakeTimers();
    try {
      act(() => root.render(<SessionView />));
      act(() => usePool.getState().recordPaneOutput('pane-session-1', 10_000));
      await act(async () => { await vi.advanceTimersByTimeAsync(1_200); });
      expect(host.querySelector('.session-trust')).toBeNull();
      // The workspace follows Settings again, and Settings leave it off.
      act(() => usePool.setState({ workspaceClaudeTrust: {} }));
      expect(host.querySelector('.session-trust')?.textContent).toBe(CLAUDE_TRUST_HINT);
      act(() => usePool.setState({ globalSettings: DEFAULT_GLOBAL_SETTINGS }));
      expect(host.querySelector('.session-trust')).toBeNull();
      expect(sent('session-send')).toEqual([]);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('session attention', () => {
  it('opens the session holding a dirty-checkout merge instead of offering Resolve', () => {
    usePool.setState({
      sessions: [MAIN],
      attention: [{ id: 'session-dirty-checkout-run-1', kind: SESSION_DIRTY_CHECKOUT, runId: 'run-1', label: 'Landing Plan one into C:/repo is held: session Shell (session-2) works there in main mode' }],
    });
    act(() => { usePool.setState({ needsOpen: true }); root.render(<NeedsDrawer />); });
    expect([...host.querySelectorAll('.need-card button')].map((item) => item.textContent)).toEqual(['Open session', 'Open plan']);
    click('Open session');
    expect(usePool.getState()).toMatchObject({ view: 'session', sessionId: 'session-2' });
  });
});

describe('demo sessions', () => {
  it('seeds sample sessions and ends them locally', async () => {
    usePool.setState({ ...usePool.getInitialState(), core: new PanePoolCore() });
    usePool.getState().loadDemo();
    const sessions = openSessions(usePool.getState().sessions);
    expect(sessions.map((session) => session.mode)).toEqual(['worktree', 'main']);
    // They sit in the demo plans' workspaces.
    expect(workspaceRoots(usePool.getState().runs, sessions)).toEqual(['C:\\demo\\repo-a', 'C:\\demo\\repo-b', 'C:\\demo\\acme']);
    expect(usePool.getState().core.ordered().filter((pane) => pane.runId.startsWith('session-'))).toHaveLength(2);
    usePool.getState().selectSession(sessions[0].id);
    expect(await usePool.getState().discardSession(sessions[0].id)).toBe(true);
    expect(usePool.getState().sessions.find((session) => session.id === sessions[0].id)?.state).toBe('discarded');
    expect(usePool.getState().view).toBe('home');
    expect(postCmd).not.toHaveBeenCalled();
  });

  it('opens a multi-pane demo terminal as one main-mode session', () => {
    usePool.setState({ ...usePool.getInitialState(), core: new PanePoolCore() });
    usePool.getState().loadDemo();
    usePool.getState().spawnTerminals('terminal', 3);
    const session = usePool.getState().sessions.at(-1)!;
    expect(session).toMatchObject({ mode: 'main', agentCli: null });
    expect(session.branch).toBeUndefined();
    expect(usePool.getState().core.ordered().filter((pane) => pane.runId === session.id).map((pane) => pane.id))
      .toEqual([`pane-${session.id}`, `pane-${session.id}-2`, `pane-${session.id}-3`]);
    expect(usePool.getState()).toMatchObject({ view: 'session', sessionId: session.id });
  });
});
