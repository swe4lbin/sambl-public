// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { OrchView } from './OrchView';
import { SettingsModal } from './SettingsModal';
import { loadTerminals } from './terminals-lazy';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS, memoryLimitChoices, memoryLimitLabel } from './runs-model';
import { fetchSnapshot, postCmd } from './daemon';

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

let host: HTMLDivElement;
let root: Root;
const commands = () => vi.mocked(postCmd).mock.calls.map(([, command]) => command as Record<string, unknown>);
const settingsSets = () => commands().filter((command) => command.kind === 'settings-set');
const choose = async (select: HTMLSelectElement, value: string) => {
  await act(async () => { select.value = value; select.dispatchEvent(new Event('change', { bubbles: true })); });
};

beforeAll(() => loadTerminals());

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  vi.mocked(fetchSnapshot).mockReset().mockRejectedValue(new Error('offline'));
  usePool.setState({
    core: new PanePoolCore(), runId: 'run-1', conn: 'live', snapshotCursor: -1, closedPanes: [],
    orchestratorPaneId: null, orchestratorSpawnPending: false, orchestratorSpawnError: null, paneMeta: {}, messages: [], stages: [], agents: [], attempts: [],
    runs: [{ id: 'run-1', title: 'Plan', root: 'C:/repo', attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS }],
    globalSettings: DEFAULT_GLOBAL_SETTINGS, globalSettingsError: null, memoryLimits: null, settingsOpen: false,
    planSettingsErrors: {}, planSettingsOpen: false, view: 'orch', panePending: {}, paneSleepErrors: {}, handles: {},
    sessions: [], sessionId: null, terminalFilter: 'all', maximizedId: null,
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('pane memory limit', () => {
  it('labels sizes and keeps a custom value selectable', () => {
    expect(memoryLimitLabel(0)).toBe('No limit');
    expect(memoryLimitLabel(8192)).toBe('8 GiB');
    expect(memoryLimitLabel(300)).toBe('300 MiB');
    expect(memoryLimitChoices(300)).toContain(300);
    expect(memoryLimitChoices(null)).not.toContain(300);
  });

  it('is automatic in Settings until set, and 0 lifts it', async () => {
    usePool.setState({ settingsOpen: true });
    act(() => root.render(<SettingsModal />));
    const select = [...host.querySelectorAll('label')].find((item) => item.textContent?.startsWith('Memory limit per pane'))!.querySelector('select')!;
    expect(select.selectedOptions[0]?.textContent).toBe('Automatic');
    await choose(select, '8192');
    expect(settingsSets().at(-1)).toEqual({ kind: 'settings-set', settings: { ...DEFAULT_GLOBAL_SETTINGS, memory_limit_mb: 8192 } });
    await choose(select, '0');
    expect(settingsSets().at(-1)).toMatchObject({ kind: 'settings-set', settings: { memory_limit_mb: 0 } });
    act(() => usePool.setState({ globalSettings: { ...DEFAULT_GLOBAL_SETTINGS, memory_limit_mb: 8192 } }));
    await choose(select, 'auto');
    expect(settingsSets().at(-1)).toMatchObject({ kind: 'settings-set', settings: { memory_limit_mb: null } });
  });

  it('shows what Automatic is on this machine and sets the worker cap, the budget and the cache trim', async () => {
    const GiB = 2 ** 30;
    usePool.setState({
      settingsOpen: true,
      globalSettings: { ...DEFAULT_GLOBAL_SETTINGS, memory_limit_mb: 8192 },
      memoryLimits: {
        total_ram: 14 * GiB, commit_limit: 40 * GiB, pane_limit: 8 * GiB, worker_limit: 8 * GiB, budget: 30 * GiB,
        default_pane_limit: 14 * GiB, default_worker_limit: 10 * GiB, default_budget: 30 * GiB,
        commit_floor: 1.5 * GiB, agent_commit_reserve: 1.75 * GiB,
        leaked_tokens: 1612345, leaked_token_bytes: 4.2 * GiB, token_leak_warn: 1500000,
      },
    });
    act(() => root.render(<SettingsModal />));
    expect(host.textContent).toContain('Windows kernel token leak: 1,612,345 tokens, ~4.2 GiB of paged pool (only a restart of Windows frees them; a brief warns at 1,500,000).');
    const field = (label: string) => [...host.querySelectorAll('label')].find((item) => item.textContent?.startsWith(label))!.querySelector('select')!;
    expect(field('Memory limit per pane').options[0]?.textContent).toBe('Automatic (14.0 GiB)');
    // A worker's automatic cap never exceeds the pane cap set above.
    expect(field('Memory limit per worker').selectedOptions[0]?.textContent).toBe('Automatic (8.0 GiB)');
    expect(field('Memory budget for all panes').selectedOptions[0]?.textContent).toBe('Automatic (30.0 GiB)');
    expect(host.textContent).toContain('Now in effect: 8.0 GiB per pane, 8.0 GiB per worker, 30.0 GiB for all together; heavy work stops at 3.3 GiB free, agents at 1.5 GiB.');
    await choose(field('Memory limit per worker'), '4096');
    expect(settingsSets().at(-1)).toMatchObject({ kind: 'settings-set', settings: { memory_limit_mb: 8192, worker_memory_limit_mb: 4096 } });
    await choose(field('Memory budget for all panes'), '16384');
    expect(settingsSets().at(-1)).toMatchObject({ kind: 'settings-set', settings: { memory_budget_mb: 16384 } });
    expect(field('Trim build caches above').selectedOptions[0]?.textContent).toBe('Automatic (2 GiB)');
    await choose(field('Trim build caches above'), '0');
    expect(settingsSets().at(-1)).toMatchObject({ kind: 'settings-set', settings: { cache_trim_mb: 0 } });
    act(() => usePool.setState({ globalSettings: { ...DEFAULT_GLOBAL_SETTINGS, cache_trim_mb: 0 } }));
    expect(field('Trim caches of checkouts idle for').disabled).toBe(true);
    act(() => usePool.setState({ globalSettings: { ...DEFAULT_GLOBAL_SETTINGS } }));
    await choose(field('Trim caches of checkouts idle for'), '168');
    expect(settingsSets().at(-1)).toMatchObject({ kind: 'settings-set', settings: { cache_trim_idle_hours: 168 } });

    // Memory-aware dispatch and heavy jobs.
    expect(field('Memory kept free when starting a worker').selectedOptions[0]?.textContent).toBe('Automatic (2 GiB)');
    await choose(field('Memory kept free when starting a worker'), '0');
    expect(settingsSets().at(-1)).toMatchObject({ kind: 'settings-set', settings: { dispatch_memory_reserve_mb: 0 } });
    expect(field('Memory a starting worker needs').selectedOptions[0]?.textContent).toBe('Automatic (4.0 GiB)');
    await choose(field('Memory a starting worker needs'), '4096');
    expect(settingsSets().at(-1)).toMatchObject({ kind: 'settings-set', settings: { worker_memory_estimate_mb: 4096 } });
    // The commit floors: the daemon's, and what heavy work leaves to agents.
    expect(field('Commit kept for the daemon').selectedOptions[0]?.textContent).toBe('Automatic (1.5 GiB)');
    await choose(field('Commit kept for the daemon'), '0');
    expect(settingsSets().at(-1)).toMatchObject({ kind: 'settings-set', settings: { commit_floor_mb: 0 } });
    expect(field('Commit heavy work leaves to agents').selectedOptions[0]?.textContent).toBe('Automatic (1.8 GiB now)');
    await choose(field('Commit heavy work leaves to agents'), '2048');
    expect(settingsSets().at(-1)).toMatchObject({ kind: 'settings-set', settings: { agent_commit_reserve_mb: 2048 } });
    // Heavy work's estimate and the late memory-wait brief.
    expect(field('Memory a check or setup command needs').selectedOptions[0]?.textContent).toBe('Automatic (from its last runs, else 2 GiB)');
    await choose(field('Memory a check or setup command needs'), '0');
    expect(settingsSets().at(-1)).toMatchObject({ kind: 'settings-set', settings: { check_memory_estimate_mb: 0 } });
    expect(field('Brief after waiting for memory').selectedOptions[0]?.textContent).toBe('Automatic (45 min)');
    await choose(field('Brief after waiting for memory'), '0');
    expect(settingsSets().at(-1)).toMatchObject({ kind: 'settings-set', settings: { memory_wait_brief_minutes: 0 } });
    expect(field('Heavy jobs at once').selectedOptions[0]?.textContent).toBe('1 (one at a time)');
    await choose(field('Heavy jobs at once'), '0');
    expect(settingsSets().at(-1)).toMatchObject({ kind: 'settings-set', settings: { max_heavy_jobs: 0 } });
  });

  it('is overridden per plan, or follows Settings', async () => {
    usePool.setState({ planSettingsOpen: true, globalSettings: { ...DEFAULT_GLOBAL_SETTINGS, memory_limit_mb: 4096 } });
    act(() => root.render(<OrchView />));
    const field = [...host.querySelectorAll<HTMLElement>('.ps-field')].find((item) => item.textContent?.includes('Memory limit per pane'))!;
    const select = field.querySelector('select')!;
    expect(select.selectedOptions[0]?.textContent).toBe('Settings default (4 GiB)');
    await choose(select, '0');
    expect(commands().filter((command) => command.kind === 'run-set-settings').at(-1)).toMatchObject({ kind: 'run-set-settings', run_id: 'run-1', settings: { memory_limit_mb: 0 } });
  });
});
