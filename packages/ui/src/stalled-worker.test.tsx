// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { NeedsDrawer } from './NeedsDrawer';
import { StepPanel } from './StepPanel';
import { SettingsModal } from './SettingsModal';
import { PlanSettingsPanel } from './PlanSettingsPanel';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS } from './runs-model';
import { WORKER_STALLED, type AttentionItem } from './attention-model';
import { stalledSince, stallMinutesChoices, stallMinutesLabel } from './stall-model';
import { fetchSnapshot, postCmd } from './daemon';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));

let host: HTMLDivElement;
let root: Root;
const commands = () => vi.mocked(postCmd).mock.calls.map(([, command]) => command as Record<string, unknown>);
const click = (element: Element | null | undefined) => {
  if (!element) throw new Error('missing element');
  act(() => (element as HTMLElement).dispatchEvent(new MouseEvent('click', { bubbles: true })));
};
const button = (label: string) => [...host.querySelectorAll('button')].find((item) => item.textContent?.trim() === label);

const STALLED_AT = Date.now() - 23 * 60_000;
const running = (stalled: boolean) => ({
  id: 'attempt-7', number: 1, run_id: 'run-1', stage_id: 'stage-1', agent_id: 'agent-7', status: 'running' as const,
  started_at: String(STALLED_AT - 60_000), ...(stalled ? { stalled_since: String(STALLED_AT) } : {}),
});
const stalledItem: AttentionItem = {
  id: 'worker-stalled-attempt-7',
  kind: WORKER_STALLED,
  label: "Worker agent-7 of 'Build feature' (attempt-7) made no visible progress for 23 minutes and did not react to a nudge.",
  runId: 'run-1',
  attemptId: 'attempt-7',
  agentId: 'agent-7',
  screenLines: ['Do you want to proceed?', '> 1. Yes', '  2. No'],
};

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  vi.mocked(fetchSnapshot).mockReset().mockRejectedValue(new Error('offline'));
  const core = new PanePoolCore();
  core.register('pane-attempt-7', 'run-1', 'worker · Build feature');
  usePool.setState({
    core, runId: 'run-1', conn: 'live', snapshotCursor: -1, stageStatusErrors: {}, orchestratorSpawnPending: false,
    stages: [{ id: 'stage-1', kind: 'implementor', title: 'Build feature', spec: '', status: 'running', done: 0, total: 3, owner: '', accepted: true }],
    attempts: [running(true)],
    agents: [{ id: 'agent-7', profile: 'worker', run_id: 'run-1', pane_id: 'pane-attempt-7' }],
    runs: [{ id: 'run-1', title: 'Plan', root: 'C:/repo', attention: 1, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS }],
    attention: [], attentionDetailId: null, sessions: [],
    globalSettings: DEFAULT_GLOBAL_SETTINGS, globalSettingsError: null, settingsOpen: false,
    spawnTerminals: vi.fn(),
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('stalled worker', () => {
  it('knows a running attempt is stalled only while stalled_since is set', () => {
    expect(stalledSince(running(true))).toBe(STALLED_AT);
    expect(stalledSince(running(false))).toBeUndefined();
    expect(stalledSince({ ...running(true), status: 'succeeded' })).toBeUndefined();
    expect(stallMinutesLabel(0)).toBe('Off');
    expect(stallMinutesLabel(10)).toBe('10 min');
    expect(stallMinutesChoices(7)).toContain(7);
  });

  it('badges the step in the plan view, and drops the badge once it makes progress', () => {
    act(() => root.render(<StepPanel stageId="stage-1" paneId={null} onOpenStep={() => {}} onOpenTerminal={() => {}} onOpenChecks={() => {}} />));
    const badge = host.querySelector('[data-step="stage-1"] .stalled-badge');
    expect(badge?.textContent).toBe('Stalled');
    expect(badge?.getAttribute('title')).toContain('No visible progress for 23 min');
    act(() => usePool.setState({ attempts: [running(false)] }));
    expect(host.querySelector('.stalled-badge')).toBeNull();
  });

  it('offers the last screen, Open pane, Nudge again and Restart attempt', () => {
    const openPane = vi.fn();
    usePool.setState({ attention: [stalledItem], openPane });
    act(() => { usePool.setState({ needsOpen: true }); root.render(<NeedsDrawer />); });
    const item = host.querySelector(`.need-card[data-attention-kind="${WORKER_STALLED}"]`);
    expect(item?.textContent).toContain('made no visible progress for 23 minutes');

    click(button('Last screen'));
    expect(host.querySelector('.attn-screen')?.textContent).toBe('Do you want to proceed?\n> 1. Yes\n  2. No');
    click(button('Last screen'));
    expect(host.querySelector('.attn-screen')).toBeNull();

    click(button('Open pane'));
    expect(openPane).toHaveBeenCalledWith('pane-attempt-7');
    // Open pane leaves the drawer for the pane; open it again.
    act(() => usePool.setState({ needsOpen: true }));

    click(button('Nudge again'));
    expect(commands()).toEqual([{ kind: 'attempt-nudge', attempt_id: 'attempt-7' }]);

    // Restarting stops the worker: it takes a second click.
    click(button('Restart attempt'));
    expect(commands()).toHaveLength(1);
    click(button('Confirm restart'));
    expect(commands().at(-1)).toEqual({ kind: 'attempt-restart', attempt_id: 'attempt-7' });
    expect(button('Restart attempt')).toBeDefined();
  });

  it('keeps the actions off while the daemon is not connected', () => {
    usePool.setState({ attention: [stalledItem], conn: 'offline' });
    act(() => { usePool.setState({ needsOpen: true }); root.render(<NeedsDrawer />); });
    expect(button('Nudge again')?.hasAttribute('disabled')).toBe(true);
    expect(button('Restart attempt')?.hasAttribute('disabled')).toBe(true);
    expect(button('Open pane')?.hasAttribute('disabled')).toBe(false);
  });

  it('maps the daemon item, with its attempt, agent and screen lines', () => {
    usePool.getState().applySnapshot({
      cursor: 1, stages: [], panes: [], runs: [], attempts: [], agents: [], messages: [], artifacts: [],
      attention: [{
        id: 'worker-stalled-attempt-7', label: 'stalled', cost_estimate: null, kind: WORKER_STALLED, run_id: 'run-1',
        attempt_id: 'attempt-7', agent_id: 'agent-7', screen_lines: ['a', 'b'],
      }],
    });
    expect(usePool.getState().attention).toEqual([expect.objectContaining({ attemptId: 'attempt-7', agentId: 'agent-7', screenLines: ['a', 'b'] })]);
  });

  it('sets the stall minutes in Settings (10 by default, Off turns it off)', async () => {
    usePool.setState({ settingsOpen: true });
    act(() => root.render(<SettingsModal />));
    const select = [...host.querySelectorAll('label')].find((item) => item.textContent?.startsWith('Stalled worker after'))!.querySelector('select')!;
    expect(select.selectedOptions[0]?.textContent).toBe('10 min');
    await act(async () => { select.value = '0'; select.dispatchEvent(new Event('change', { bubbles: true })); });
    expect(commands().filter((command) => command.kind === 'settings-set').at(-1)).toMatchObject({ settings: { worker_stall_minutes: 0 } });
  });

  it('is overridden per plan, or follows Settings', async () => {
    usePool.setState({ globalSettings: { ...DEFAULT_GLOBAL_SETTINGS, worker_stall_minutes: 20 } });
    act(() => root.render(<PlanSettingsPanel run={usePool.getState().runs[0]!} onClose={() => {}} />));
    const field = [...host.querySelectorAll<HTMLElement>('.ps-field')].find((item) => item.textContent?.includes('Stalled worker after'))!;
    const select = field.querySelector('select')!;
    expect(select.selectedOptions[0]?.textContent).toBe('Settings default (20 min)');
    await act(async () => { select.value = '5'; select.dispatchEvent(new Event('change', { bubbles: true })); });
    expect(commands().filter((command) => command.kind === 'run-set-settings').at(-1)).toMatchObject({ run_id: 'run-1', settings: { worker_stall_minutes: 5 } });
  });
});
