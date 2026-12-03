// The Terminals view and app chrome (v4 docs/mockups/v4/03-terminals.html, v6 docs/mockups/v6/03-terminals.html, 05-palette.html):
// the v6 tile header and status bar, the sleep card, the keyboard, the daemon health popover and the grouped palette.
// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Board, paneKeyAction } from './Board';
import { DaemonHealth } from './DaemonHealth';
import { Palette } from './Palette';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';
import { fetchHealth, fetchSnapshot } from './daemon';
import { movePane, paneCounts, paneMark, paneTileState, paneWhere, shortAgo, sleepCardText } from './terminals-model';
import { TerminalsStatusBar } from './WorkFilterBar';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test:4499',
  fetchSnapshot: vi.fn(),
  fetchHealth: vi.fn(async () => ({ version: '0.9.3', protocol_version: 2, pid: 4242, stalled: [] })),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));
vi.mock('./PaneView', () => ({ PaneView: ({ id }: { id: string }) => <div data-terminal-pane={id}>live terminal {id}</div> }));

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  // A refresh after a wake that fails settles the pending flag; one that hangs would not.
  vi.mocked(fetchSnapshot).mockReset().mockRejectedValue(new Error('offline'));
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

const stages = [{ id: 'st-1', title: 'Audit' }, { id: 'st-2', title: 'Replace literals' }];

describe('terminals model', () => {
  it('names a worker pane\'s plan and step, by attempt pane id or by its agent', () => {
    const attempts = [
      { id: 'att-1', run_id: 'run-1', stage_id: 'st-2', agent_id: 'agent-w', status: 'running' as const },
      { id: 'att-0', run_id: 'run-1', stage_id: 'st-1', agent_id: 'agent-old', status: 'succeeded' as const },
    ];
    const agents = [{ id: 'agent-w', pane_id: 'pane-w' }];
    expect(paneWhere({ paneId: 'pane-w', runId: 'run-1', runTitle: 'Plan', stages, attempts, agents })).toEqual({ runId: 'run-1', runTitle: 'Plan', stepId: 'st-2', stepTitle: 'Replace literals', stepNumber: 2 });
    expect(paneWhere({ paneId: 'pane-att-0', runId: 'run-1', runTitle: 'Plan', stages, attempts, agents })).toMatchObject({ stepId: 'st-1', stepNumber: 1 });
    // An orchestrator or shell: the plan only; no plan title: nothing.
    expect(paneWhere({ paneId: 'pane-orch', runId: 'run-1', runTitle: 'Plan', stages, attempts, agents })).toEqual({ runId: 'run-1', runTitle: 'Plan' });
    expect(paneWhere({ paneId: 'pane-orch', runId: 'run-1', runTitle: undefined, stages, attempts, agents })).toBeNull();
  });

  it('marks pane states in grey: amber and red stay for needs-you and failures', () => {
    expect(paneMark('Working')).toBe('running');
    expect(paneMark('Waiting')).toBe('queued');
    expect(paneMark('Sleeping')).toBe('asleep');
    expect(paneMark('Stopped')).toBe('skipped');
    expect(paneMark('Idle')).toBe('queued');
  });

  it('says a tile\'s state in a grey word with its time: asks you, running, idle, asleep', () => {
    const now = 10 * 3_600_000;
    expect(paneTileState({ activity: 'Working', asks: false, startedAt: now - 2 * 3_600_000, now })).toEqual({ mark: 'running', word: 'running', time: '2h' });
    expect(paneTileState({ activity: 'Working', asks: false, now })).toEqual({ mark: 'running', word: 'running', time: '' });
    expect(paneTileState({ activity: 'Waiting', asks: false, outputAt: now - 3 * 60_000, now })).toEqual({ mark: 'queued', word: 'idle', time: '3m' });
    // An open question of the pane's agent wins over running or idle; asleep and stopped win over it.
    expect(paneTileState({ activity: 'Working', asks: true, startedAt: now, now })).toEqual({ mark: 'need', word: 'asks you', time: '' });
    expect(paneTileState({ activity: 'Sleeping', asks: true, now })).toEqual({ mark: 'asleep', word: 'asleep', time: '' });
    expect(paneTileState({ activity: 'Stopped', asks: false, now })).toEqual({ mark: 'skipped', word: 'stopped', time: '' });
    expect(paneCounts(['live', 'live', 'sleeping', undefined, 'stopped'])).toEqual({ panes: 5, live: 2, asleep: 1 });
  });

  it('says what a sleeping pane does when woken', () => {
    expect(sleepCardText({ reason: 'idle', at: '1' }, '14m')).toEqual({ text: '14m · wakes on message', fresh: false });
    expect(sleepCardText({ reason: 'idle', at: '1' }, null)).toEqual({ text: 'wakes on message', fresh: false });
    expect(sleepCardText({ reason: 'restart', at: '1', cannot_resume: 'Claude Code never wrote a transcript for this pane, so there is no conversation to resume' }, '2h'))
      .toEqual({ text: 'never prompted · wakes into a fresh conversation', fresh: true });
    expect(sleepCardText({ reason: 'restart', at: '1', cannot_resume: 'legacy omp pane without a session directory' }, '2h'))
      .toEqual({ text: 'cannot resume · wakes into a fresh conversation', fresh: true });
    expect(shortAgo('5m ago')).toBe('5m');
    expect(shortAgo('just now')).toBe('now');
  });

  it('moves between panes with the arrows, a row at a time up and down, stopping at the edges', () => {
    const ids = ['a', 'b', 'c', 'd', 'e'];
    expect(movePane(ids, null, 'ArrowRight', 2)).toBe('a');
    expect(movePane(ids, 'a', 'ArrowRight', 2)).toBe('b');
    expect(movePane(ids, 'a', 'ArrowLeft', 2)).toBe('a');
    expect(movePane(ids, 'a', 'ArrowDown', 2)).toBe('c');
    expect(movePane(ids, 'd', 'ArrowUp', 2)).toBe('b');
    expect(movePane(ids, 'e', 'ArrowDown', 2)).toBe('e');
    expect(movePane([], 'a', 'ArrowDown', 2)).toBeNull();
  });
});

describe('pane tiles', () => {
  function boardState() {
    const core = new PanePoolCore();
    core.register('pane-orch', 'run-1', 'omp · retry');
    core.register('pane-att-1', 'run-1', 'claude · notes');
    core.register('pane-sleepy', 'run-1', 'claude · helper');
    usePool.setState({
      core, runId: 'run-1', view: 'work', conn: 'live', orchestratorPaneId: 'pane-orch', terminalFilter: 'all', maximizedId: null,
      sessions: [], sessionId: null, panePending: {}, paneSleepErrors: {}, paletteOpen: false, needsOpen: false, settingsOpen: false, launchKind: null, workspaceOpen: false, knowledgeWorkspace: null,
      runs: [{ id: 'run-1', title: 'WF Migration', root: 'C:/repo', attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS }],
      stages: stages.map((stage) => ({ ...stage, status: 'running', kind: 'implementor', accepted: true, gate: false, progress: 0, done_items: 0, proposed_by: 'user' })) as never,
      attempts: [{ id: 'att-1', run_id: 'run-1', stage_id: 'st-2', number: 1, status: 'running', agent_id: 'agent-w' }] as never,
      agents: [{ id: 'agent-o', run_id: 'run-1', pane_id: 'pane-orch', profile: 'omp' }, { id: 'agent-w', run_id: 'run-1', pane_id: 'pane-att-1', profile: 'claude' }] as never,
      paneOutputAt: { 'pane-orch': Date.now(), 'pane-att-1': Date.now() },
      paneMeta: {
        'pane-orch': { kind: 'agent', lifecycle: 'live' },
        'pane-att-1': { kind: 'agent', lifecycle: 'live' },
        'pane-sleepy': { kind: 'agent', lifecycle: 'sleeping', sleep: { reason: 'idle', at: String(Date.now() - 14 * 60_000), screen: '> hello' } },
      },
    });
    core.focus('pane-orch');
    return core;
  }
  const tile = (id: string) => host.querySelector<HTMLElement>(`.tile[data-pane="${id}"]`)!;

  it('heads each tile with the agent glyph, who and what, and the state as a mark and a grey word', () => {
    boardState();
    act(() => root.render(<Board onLaunch={() => {}} />));
    const worker = tile('pane-att-1');
    expect(worker.querySelector('.th .ag')?.textContent).toBe('C');
    expect(tile('pane-orch').querySelector('.th .ag')?.textContent).toBe('O');
    expect(worker.querySelector('.th .state .smark')?.getAttribute('data-mark')).toBe('running');
    expect(worker.querySelector('.th .state .smark')?.getAttribute('aria-label')).toBe('running');
    expect(worker.querySelector('.th .state-word')?.textContent).toBe('running');
    expect(worker.querySelector('.th .pane-role')?.textContent).toBe('Worker');
    // A worker says its step; its title stays for screen readers and lookups.
    expect(worker.querySelector('.th .nm')?.className).toContain('sr-only');
    expect(worker.querySelector('.th .nm b')?.textContent).toBe('claude · notes');
    expect(tile('pane-orch').querySelector('.th .nm')?.className).not.toContain('sr-only');
    expect(worker.querySelector('.th')?.getAttribute('title')).toContain('Worker · claude · notes · WF Migration · 2 Replace literals');
    expect(worker.querySelector('.tp-step')?.textContent).toBe('2 Replace literals');
    expect(worker.querySelector('.tp-plan')?.textContent).toBe('WF Migration');
    // The orchestrator's pane is its plan: no plan link, no step.
    expect(tile('pane-orch').querySelector('.tp-link')).toBeNull();
    expect(tile('pane-sleepy').querySelector('.th .state .smark')?.getAttribute('data-mark')).toBe('asleep');
    expect(tile('pane-sleepy').querySelector('.th .state-word')?.textContent).toBe('asleep');
    expect(tile('pane-sleepy').querySelector('.sleep-card-text')?.textContent).toBe('14m · wakes on message');

    act(() => worker.querySelector<HTMLButtonElement>('.tp-step')!.click());
    expect(usePool.getState()).toMatchObject({ view: 'orch', focusStageId: 'st-2' });
  });

  it('says "asks you" with the amber mark while the pane\'s agent has an open question, and only the focused tile is marked', () => {
    boardState();
    usePool.setState({ briefs: [{ id: 'b-1', kind: 'question', title: 'Keep the cap?', status: 'open', to: 'user', from: 'agent-w', urgency: 'blocking', created_at: '1', run_id: 'run-1' }] as never });
    act(() => root.render(<Board onLaunch={() => {}} />));
    expect(tile('pane-att-1').querySelector('.th .state')?.getAttribute('data-tile-state')).toBe('need');
    expect(tile('pane-att-1').querySelector('.th .state-word')?.textContent).toBe('asks you');
    expect(tile('pane-orch').querySelector('.th .state-word')?.textContent).toMatch(/^running/);
    expect([...host.querySelectorAll('.tile.focus')].map((el) => (el as HTMLElement).dataset.pane)).toEqual(['pane-orch']);
    usePool.setState({ briefs: [] });
  });

  it('counts the plan\'s panes and shows the memory budget and keys in the status bar', () => {
    boardState();
    usePool.setState({ memoryLimits: { total_ram: 16 * 2 ** 30, commit_limit: 24 * 2 ** 30, budget: 12 * 2 ** 30, pane_limit: 0, worker_limit: 0, default_budget: 0, default_pane_limit: 0, default_worker_limit: 0 } });
    act(() => root.render(<TerminalsStatusBar />));
    expect(host.querySelector('.term-status .ts-panes')?.textContent).toBe('3 panes · 2 live · 1 asleep');
    expect(host.querySelector('.term-status .ts-memory')?.textContent).toBe('memory budget 12.0 GiB of 16.0 GiB');
    expect([...host.querySelectorAll('.term-status .ts-key')].map((el) => el.textContent)).toEqual(['Ctrl1 Plan', '←→ panes', '⏎ zoom']);
    // Without the daemon's numbers: no memory, never an estimate.
    act(() => usePool.setState({ memoryLimits: null }));
    expect(host.querySelector('.term-status .ts-memory')).toBeNull();
  });

  it('arrows select the next pane without taking the keyboard, Enter zooms it, W wakes a sleeping one', () => {
    const core = boardState();
    act(() => root.render(<Board onLaunch={() => {}} />));
    const board = host.querySelector<HTMLElement>('.board')!;
    const grid = { ids: ['pane-orch', 'pane-att-1', 'pane-sleepy'], columns: 2 };
    const press = (key: string) => {
      const action = paneKeyAction(key, usePool.getState(), grid);
      if (action) act(action);
      return !!action;
    };
    expect(board).not.toBeNull();
    expect(press('ArrowLeft')).toBe(false);
    expect(core.focusedId).toBe('pane-orch');
    expect(press('ArrowRight')).toBe(true);
    expect(core.focusedId).toBe('pane-att-1');
    expect(tile('pane-att-1').className).toContain('focus');
    expect(document.activeElement).toBe(document.body);
    press('ArrowDown');
    expect(core.focusedId).toBe('pane-sleepy');
    expect(press('ArrowDown')).toBe(false);
    press('Enter');
    expect(usePool.getState().maximizedId).toBe('pane-sleepy');
    press('Enter');
    expect(usePool.getState().maximizedId).toBeNull();
    press('w');
    expect(usePool.getState().panePending['pane-sleepy']).toBe('wake');
    // W on an awake pane does nothing.
    press('ArrowLeft');
    expect(core.focusedId).toBe('pane-att-1');
    expect(press('w')).toBe(false);
  });

  it('answers the window\'s keys only while nothing else has the keyboard', () => {
    boardState();
    act(() => root.render(<><input aria-label="field" /><Board onLaunch={() => {}} /></>));
    const key = (target: EventTarget, name: string) => {
      const event = new KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true });
      act(() => { target.dispatchEvent(event); });
      return event.defaultPrevented;
    };
    expect(key(document.body, 'ArrowRight')).toBe(true);
    expect(usePool.getState().core.focusedId).toBe('pane-att-1');
    expect(key(host.querySelector('input')!, 'ArrowRight')).toBe(false);
    expect(usePool.getState().core.focusedId).toBe('pane-att-1');
    act(() => usePool.setState({ paletteOpen: true }));
    expect(key(document.body, 'ArrowRight')).toBe(false);
  });
});

describe('daemon health popover', () => {
  it('lists the daemon\'s state, version, uptime, memory and check host from what the app has', async () => {
    usePool.setState({
      conn: 'live', connReason: null, reconnecting: false, checks: [],
      previousPanes: { restarted_at: String(Date.now() - 27 * 60_000), awake: [], asleep: [] },
      memoryLimits: { total_ram: 16 * 2 ** 30, commit_limit: 24 * 2 ** 30, budget: 12 * 2 ** 30, pane_limit: 8 * 2 ** 30, worker_limit: 4 * 2 ** 30, default_budget: 0, default_pane_limit: 0, default_worker_limit: 0 },
      globalSettings: { ...usePool.getState().globalSettings, check_host: { destination: 'sambl@51.15.1.2', base_dir: '/srv/sambl', enabled: true, host_key: 'ssh-ed25519 AAAA' } },
    });
    act(() => root.render(<DaemonHealth />));
    const button = host.querySelector<HTMLButtonElement>('.sb-daemon')!;
    expect(button.textContent).toBe('sambld');
    expect(button.querySelector('.sdot')?.className).toContain('live');
    await act(async () => { button.click(); });
    const row = (name: string) => host.querySelector(`.hpop .hp-r[data-row="${name}"] b`)?.textContent;
    expect(vi.mocked(fetchHealth)).toHaveBeenCalledWith('http://daemon.test:4499');
    expect(host.querySelector('.hpop .hp-state')?.textContent).toBe('healthy');
    expect(row('version')).toBe('sambld 0.9.3 · protocol 2');
    expect(row('pid')).toBe('4242');
    expect(row('uptime')).toMatch(/^27m · since \d/);
    expect(row('memory')).toBe('16.0 GiB RAM · 24.0 GiB commit');
    expect(row('caps')).toBe('8.0 GiB pane · 4.0 GiB worker · 12.0 GiB all');
    expect(row('check-host')).toBe('sambl@51.15.1.2 · on · 0 running');
    act(() => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })); });
    expect(host.querySelector('.hpop')).toBeNull();
  });

  it('shows nothing invented offline or in demo mode', async () => {
    vi.mocked(fetchHealth).mockClear();
    usePool.setState({ conn: 'offline', connReason: 'fetch failed', reconnecting: true, previousPanes: null, memoryLimits: null, globalSettings: { ...usePool.getState().globalSettings, check_host: null } });
    act(() => root.render(<DaemonHealth />));
    await act(async () => { host.querySelector<HTMLButtonElement>('.sb-daemon')!.click(); });
    expect(vi.mocked(fetchHealth)).not.toHaveBeenCalled();
    expect(host.querySelector('.hpop .hp-state')?.textContent).toBe('reconnecting');
    expect(host.querySelector('.hpop [data-row="reason"]')?.textContent).toBe('fetch failed');
    expect(host.querySelector('.hpop [data-row="version"]')).toBeNull();
    expect(host.querySelector('.hpop [data-row="memory"]')).toBeNull();
    expect(host.querySelector('.hpop [data-row="check-host"] b')?.textContent).toBe('none · checks run on this PC');
  });
});

describe('palette', () => {
  it('groups rows, hints shortcuts with kbd (Enter on the active row) and counts the results', () => {
    usePool.setState({ core: new PanePoolCore(), closedPanes: [] });
    usePool.getState().loadDemo();
    act(() => root.render(<Palette />));
    act(() => usePool.setState({ view: 'work', paletteOpen: true }));
    const groups = [...host.querySelectorAll('.pal-g')].map((el) => el.textContent);
    expect(groups).toEqual(['Views', 'Panes', 'Plans', 'Sessions', 'Actions']);
    const rows = [...host.querySelectorAll<HTMLElement>('.pal-i')];
    expect(rows.every((row) => row.getAttribute('role') === 'option')).toBe(true);
    expect(rows[0].getAttribute('aria-selected')).toBe('true');
    expect([...rows[2].querySelectorAll('.kbd')].map((el) => el.textContent)).toEqual(['Ctrl', '2']);
    expect(host.querySelector('.pal-foot .pal-count')?.textContent).toBe(`${rows.length} results`);
    expect(host.querySelector('.pal-in .kbd')?.textContent).toBe('Esc');
    // The active row says Enter runs it unless it shows a shortcut of its own; the hint sits after the label.
    expect(rows[0].querySelector('.pal-enter')).toBeNull();
    const plan = host.querySelector<HTMLElement>('#pal-run-run-214')!;
    act(() => { plan.dispatchEvent(new MouseEvent('mousemove', { bubbles: true })); });
    expect(plan.getAttribute('aria-selected')).toBe('true');
    expect(plan.querySelector('.pal-enter .kbd')?.textContent).toBe('↵');
    expect(plan.querySelector(':scope > .tag')?.textContent).toMatch(/\d\/\d/);
    expect(host.querySelector('.pal-foot .pal-anywhere')?.textContent).toBe('Ctrl K anywhere');
    // Every command of the old palette is still there.
    const labels = rows.map((row) => row.querySelector('.t')?.textContent);
    for (const label of ['Go to Overview', 'Go to Plan', 'Go to Terminals', 'New session…', 'Pause plan', 'Rename workspace…', 'Fork plan…', 'Workspace knowledge', 'What needs you']) expect(labels).toContain(label);
    // A sleeping pane shows the asleep mark (rows are built when the palette opens).
    act(() => usePool.getState().sleepPane('pane-2'));
    act(() => usePool.setState({ paletteOpen: false }));
    act(() => usePool.setState({ paletteOpen: true }));
    expect(host.querySelector('#pal-pane-pane-2 .smark')?.getAttribute('data-mark')).toBe('asleep');
    expect(host.querySelector('#pal-pane-pane-2 .smark')?.getAttribute('aria-label')).toBe('Asleep');
    expect(host.querySelector('#pal-run-run-214 .smark')).not.toBeNull();
  });
});
