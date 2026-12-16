// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { OrchView } from './OrchView';
import { Board } from './Board';
import { SettingsModal } from './SettingsModal';
import { loadTerminals } from './terminals-lazy';
import { paneActivityState, usePool } from './store';
import { PanePoolCore } from './pool-core';
import { agentCounts } from './overview-model';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS } from './runs-model';
import { fetchSnapshot, postCmd } from './daemon';
import type { Pane, PaneSleep, Snapshot } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
  tailSession: vi.fn(async () => ({ tail: '', cursor: 0, alive: true })),
  resizeSession: vi.fn(async () => ({})),
  sendSession: vi.fn(async () => ({})),
}));
vi.mock('./PaneView', () => ({ PaneView: ({ id }: { id: string }) => <div data-terminal-pane={id}>live terminal {id}</div> }));

const restart = (binary: string) => ({ cwd: 'C:/repo', cols: 100, rows: 30, profile: { name: binary, binary, args: [], profile: '' } });
const asleep = (patch: Partial<PaneSleep> = {}): PaneSleep => ({
  reason: 'archived',
  at: String(Date.now() - 5 * 60_000),
  screen: '> earlier question\nearlier answer',
  ...patch,
});

function snapshot(panes: Pane[], agents: Snapshot['agents'] = [], attempts: Snapshot['attempts'] = []): Snapshot {
  return {
    cursor: 1,
    runs: [{ id: 'run-1', title: 'Plan', status: 'running', root: 'C:/repo', archived: false, pipeline: { stages: [] }, settings: DEFAULT_PLAN_SETTINGS }],
    workspaces: [], stages: [], agents, panes, attention: [], artifacts: [], attempts, messages: [],
    settings: DEFAULT_GLOBAL_SETTINGS,
  };
}

let host: HTMLDivElement;
let root: Root;
const commands = () => vi.mocked(postCmd).mock.calls.map(([, command]) => command as Record<string, unknown>);
// A button by its label; the sleep card's Wake carries a kbd hint (W) after the word.
const button = (name: string) => {
  const found = [...host.querySelectorAll('button')].find((item) => item.textContent?.trim() === name || (name === 'Wake' && item.classList.contains('pane-wake')));
  if (!found) throw new Error(`Missing button: ${name}`);
  return found;
};
const click = async (name: string) => {
  await act(async () => { button(name).dispatchEvent(new MouseEvent('click', { bubbles: true })); });
};

beforeAll(() => loadTerminals());

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  // A refresh that fails settles pending flags; one that hangs would not.
  vi.mocked(fetchSnapshot).mockReset().mockRejectedValue(new Error('offline'));
  usePool.setState({
    core: new PanePoolCore(), runId: 'run-1', conn: 'live', snapshotCursor: -1, closedPanes: [],
    orchestratorPaneId: null, orchestratorSpawnPending: false, orchestratorSpawnError: null, paneMeta: {}, messages: [], stages: [], agents: [], attempts: [],
    runs: [{ id: 'run-1', title: 'Plan', root: 'C:/repo', attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS }],
    globalSettings: DEFAULT_GLOBAL_SETTINGS, globalSettingsError: null, settingsOpen: false,
    planSettingsErrors: {}, planSettingsOpen: false, view: 'orch', panePending: {}, paneSleepErrors: {}, handles: {},
    sessions: [], sessionId: null, terminalFilter: 'all', maximizedId: null,
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('a sleeping orchestrator', () => {
  const orchestrator = (sleep: PaneSleep): Pane => ({ id: 'pane-orch', run_id: 'run-1', title: 'orchestrator · claude', restart: restart('claude'), sleeping: sleep });

  it('stays the plan orchestrator: no new one is started and no orphan error shows', async () => {
    await act(async () => usePool.getState().applySnapshot(snapshot([orchestrator(asleep())])));
    const state = usePool.getState();
    expect(state.orchestratorPaneId).toBe('pane-orch');
    expect(state.orchestratorSpawnError).toBeNull();
    expect(state.paneMeta['pane-orch']?.lifecycle).toBe('sleeping');
    state.selectRun('run-1');
    await act(async () => {});
    expect(commands().some((command) => command.kind === 'agent-spawn')).toBe(false);
    expect(usePool.getState().orchestratorPaneId).toBe('pane-orch');
  });

  it('shows its last screen, when and why it slept, and Wake resumes it', async () => {
    await act(async () => usePool.getState().applySnapshot(snapshot([orchestrator(asleep())])));
    act(() => root.render(<OrchView />));
    const pane = host.querySelector('.pane-sleeping')!;
    expect(pane.querySelector('.sleep-badge')?.textContent).toBe('Sleeping');
    expect(pane.querySelector('.pane-sleeping-screen')?.textContent).toContain('earlier answer');
    expect(pane.querySelector('.pane-sleeping-why')?.textContent).toMatch(/Went to sleep 5m ago because its plan was archived/);
    expect(pane.querySelector('.sleep-card-text')?.textContent).toBe('5m · wakes on message');
    expect(pane.querySelector('time')).not.toBeNull();
    expect(host.querySelector('.orch-agent-state')?.textContent).toBe('Sleeping');
    expect(host.querySelector('[data-terminal-pane]')).toBeNull();

    await click('Wake');
    expect(commands().at(-1)).toEqual({ kind: 'pane-wake', pane_id: 'pane-orch', fresh: false });
    expect(usePool.getState().panePending).toEqual({});
  });

  it('shows a pane whose agent died as asleep with Wake, not as a dead pane', async () => {
    await act(async () => usePool.getState().applySnapshot(snapshot([orchestrator(asleep({ reason: 'exited' }))])));
    act(() => root.render(<OrchView />));
    const pane = host.querySelector('.pane-sleeping')!;
    expect(pane.querySelector('.pane-sleeping-why')?.textContent).toMatch(/Went to sleep 5m ago because its agent exited/);
    expect(pane.querySelector('.sleep-card-text')?.textContent).toBe('5m · wakes on message');
    await click('Wake');
    expect(commands().at(-1)).toEqual({ kind: 'pane-wake', pane_id: 'pane-orch', fresh: false });
  });

  it('says when it cannot resume and offers a new orchestrator instead', async () => {
    const reason = 'Claude Code never wrote a transcript for this pane, so there is no conversation to resume';
    await act(async () => usePool.getState().applySnapshot(snapshot([orchestrator(asleep({ reason: 'restart', cannot_resume: reason }))])));
    act(() => root.render(<OrchView />));
    expect(host.querySelector('.sleep-cannot')?.textContent).toBe('Cannot resume');
    expect(host.querySelector('.pane-sleeping-note')?.textContent).toContain(reason);
    expect(host.querySelector('.pane-sleeping-why')?.textContent).toContain('the daemon restarted');
    expect(host.querySelector('.pane-wake')).toBeNull();
    expect(host.querySelector('.sleep-card-text')?.textContent).toBe('never prompted · wakes into a fresh conversation');
    await click('Start new orchestrator');
    expect(commands().at(-1)).toEqual({ kind: 'pane-wake', pane_id: 'pane-orch', fresh: true });
  });

  it('shows a refused wake beside the pane', async () => {
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('pane pane-orch did not wake: spawn claude exited 1'));
    await act(async () => usePool.getState().applySnapshot(snapshot([orchestrator(asleep())])));
    act(() => root.render(<OrchView />));
    await click('Wake');
    expect(host.querySelector('.pane-sleeping-error')?.textContent).toContain('did not wake');
  });

  it('a live orchestrator can be put to sleep', async () => {
    const live: Pane = { id: 'pane-orch', run_id: 'run-1', title: 'orchestrator · claude', restart: restart('claude') };
    await act(async () => usePool.getState().applySnapshot(snapshot([live], [{ id: 'agent-1', run_id: 'run-1', pane_id: 'pane-orch', profile: 'orchestrator · claude' }])));
    act(() => root.render(<OrchView />));
    expect(host.querySelector('[data-terminal-pane="pane-orch"]')).not.toBeNull();
    await click('Sleep');
    expect(commands().at(-1)).toEqual({ kind: 'pane-sleep', pane_id: 'pane-orch' });
  });
});

describe('sleeping panes on the Terminals board and Home', () => {
  it('shows a sleeping tile with Wake, and Sleep only on live agent panes that are not workers', async () => {
    const panes: Pane[] = [
      { id: 'pane-orch', run_id: 'run-1', title: 'orchestrator · omp', restart: restart('omp'), sleeping: asleep({ reason: 'idle' }) },
      { id: 'pane-helper', run_id: 'run-1', title: 'claude · helper', restart: restart('claude') },
      { id: 'pane-attempt-1', run_id: 'run-1', title: 'worker · build', restart: restart('omp') },
    ];
    const agents = [
      { id: 'agent-2', run_id: 'run-1', pane_id: 'pane-helper', profile: 'claude' },
      { id: 'agent-3', run_id: 'run-1', pane_id: 'pane-attempt-1', profile: 'worker · build' },
    ];
    const attempts = [{ id: 'attempt-1', run_id: 'run-1', stage_id: 's', number: 1, status: 'running' as const, agent_id: 'agent-3' }];
    await act(async () => usePool.getState().applySnapshot(snapshot(panes, agents, attempts)));
    usePool.setState({ view: 'work' });
    act(() => root.render(<Board onLaunch={() => {}} />));
    const tile = (id: string) => host.querySelector(`[data-terminal-pane="${id}"]`)?.closest('.tile') ?? host.querySelector(`.pane-sleeping[data-pane="${id}"]`)?.closest('.tile');
    const sleepingTile = tile('pane-orch')!;
    expect(sleepingTile.querySelector('.th .state-word')?.textContent).toBe('asleep');
    expect(sleepingTile.querySelector('.th .state .smark')?.getAttribute('data-mark')).toBe('asleep');
    expect(sleepingTile.querySelector('.pane-sleeping-why')?.textContent).toContain('it was idle');
    expect(tile('pane-helper')!.querySelector('.pane-sleep')).not.toBeNull();
    expect(tile('pane-attempt-1')!.querySelector('.pane-sleep')).toBeNull();

    await act(async () => { tile('pane-helper')!.querySelector<HTMLButtonElement>('.pane-sleep')!.click(); });
    expect(commands().at(-1)).toEqual({ kind: 'pane-sleep', pane_id: 'pane-helper' });
    await act(async () => { sleepingTile.querySelector<HTMLButtonElement>('.pane-wake')!.click(); });
    expect(commands().at(-1)).toEqual({ kind: 'pane-wake', pane_id: 'pane-orch', fresh: false });
  });

  it('marks sleeping panes and never counts them as live', () => {
    const meta = { kind: 'agent' as const, lifecycle: 'sleeping' as const };
    expect(paneActivityState(meta, undefined)).toBe('Sleeping');
    // A sleeping orchestrator keeps its pane but is no live agent: the header counter leaves it out.
    const counts = agentCounts({
      agents: [{ id: 'agent-1', run_id: 'run-1', pane_id: 'pane-live' }],
      paneMeta: { 'pane-orch': meta, 'pane-live': { kind: 'agent', lifecycle: 'live' } },
      sessionIds: new Set(),
      isOrchestrator: () => false,
      isWaiting: () => true,
      paneIds: ['pane-orch', 'pane-live'],
    });
    expect(counts).toMatchObject({ total: 1, asleep: 1, waiting: 1 });
  });
});

describe('idle sleep settings', () => {
  it('sets the global timeouts, sending every setting', async () => {
    usePool.setState({ settingsOpen: true });
    act(() => root.render(<SettingsModal />));
    const select = (label: string) => [...host.querySelectorAll('label')].find((item) => item.textContent?.startsWith(label))!.querySelector('select')!;
    const orchestrator = select('Sleep idle orchestrators after');
    expect(orchestrator.selectedOptions[0]?.textContent).toBe('1 hour');
    expect(select('Sleep woken agents of archived plans after').selectedOptions[0]?.textContent).toBe('15 minutes');
    await act(async () => { orchestrator.value = '0'; orchestrator.dispatchEvent(new Event('change', { bubbles: true })); });
    expect(commands().filter((command) => command.kind === 'settings-set').at(-1)).toEqual({ kind: 'settings-set', settings: { ...DEFAULT_GLOBAL_SETTINGS, default_cli: 'omp', archived_idle_sleep_minutes: 15, orchestrator_idle_sleep_minutes: 0, auto_accept_claude_trust: true } });
  });

  it('overrides them per plan, or follows Settings', async () => {
    usePool.setState({ planSettingsOpen: true });
    act(() => root.render(<OrchView />));
    const field = (name: string) => host.querySelector<HTMLSelectElement>(`.ps-field[data-field$="${name}"] select`) ?? [...host.querySelectorAll<HTMLElement>('.ps-field')].find((item) => item.textContent?.includes(name))!.querySelector('select')!;
    const orchestrator = field('Orchestrator idle sleep');
    expect(orchestrator.selectedOptions[0]?.textContent).toBe('Settings default (1 hour)');
    await act(async () => { orchestrator.value = '120'; orchestrator.dispatchEvent(new Event('change', { bubbles: true })); });
    expect(commands().filter((command) => command.kind === 'run-set-settings').at(-1)).toMatchObject({ kind: 'run-set-settings', run_id: 'run-1', settings: { orchestrator_idle_sleep_minutes: 120, archived_idle_sleep_minutes: null } });
  });
});

describe('after a restart setting', () => {
  it('sets what wakes after a restart in Settings', async () => {
    usePool.setState({ settingsOpen: true });
    act(() => root.render(<SettingsModal />));
    const select = [...host.querySelectorAll('label')].find((item) => item.textContent?.startsWith('After a restart, wake'))!.querySelector('select')!;
    expect(select.selectedOptions[0]?.textContent).toBe('Running workers');
    await act(async () => { select.value = 'previous'; select.dispatchEvent(new Event('change', { bubbles: true })); });
    expect(commands().filter((command) => command.kind === 'settings-set').at(-1)).toMatchObject({ kind: 'settings-set', settings: { after_restart: 'previous', orchestrator_idle_sleep_minutes: 60 } });
  });

  it('overrides it per plan, or follows Settings', async () => {
    usePool.setState({ planSettingsOpen: true });
    act(() => root.render(<OrchView />));
    const select = host.querySelector<HTMLSelectElement>('.ps-field[data-field$="after_restart"] select')!;
    expect(select.selectedOptions[0]?.textContent).toBe('Settings default (Running workers)');
    await act(async () => { select.value = 'none'; select.dispatchEvent(new Event('change', { bubbles: true })); });
    expect(commands().filter((command) => command.kind === 'run-set-settings').at(-1)).toMatchObject({ kind: 'run-set-settings', run_id: 'run-1', settings: { after_restart: 'none' } });
  });
});
