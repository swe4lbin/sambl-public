// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Sidebar } from './Sidebar';
import { TopBar } from './TopBar';
import { Palette } from './Palette';
import { SettingsModal } from './SettingsModal';
import { SessionView } from './SessionView';
import { LaunchModal } from './LaunchModal';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_PLAN_SETTINGS, groupLabel, workspaceLabel } from './runs-model';
import type { Run, Snapshot } from './wire/snapshot';

vi.mock('./branch-model', async (original) => ({
  ...(await original<typeof import('./branch-model')>()),
  useRepoBranches: () => ({ status: 'loading' }),
}));
vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));
import { fetchSnapshot, postCmd } from './daemon';

const BOOKING = 'root:c:/src/booking';

/** Two plans in C:/src/booking and one in C:/src/other; `names` are display names by workspace id. */
function snapshot(cursor: number, names: Record<string, string> = {}): Snapshot {
  const run = (id: string, title: string, root: string) => ({
    id, title, status: 'running' as const, root, archived: false, pipeline: { stages: [] }, settings: DEFAULT_PLAN_SETTINGS,
  });
  return {
    cursor,
    runs: [run('run-1', 'Booking UI', 'C:/src/booking'), run('run-2', 'Screenshots', 'C:/src/booking'), run('run-3', 'Other', 'C:/src/other')],
    workspace_settings: Object.entries(names).map(([workspace_id, display_name]) => ({ workspace_id, base_branches: [], display_name })),
    workspaces: [], stages: [], agents: [], panes: [], attention: [], artifacts: [], attempts: [], messages: [],
  };
}

let host: HTMLDivElement;
let root: Root;
function render() {
  act(() => root.render(<><TopBar onLaunch={() => {}} /><Sidebar /></>));
}
function q<T extends HTMLElement = HTMLButtonElement>(selector: string): T {
  const el = host.querySelector<T>(selector);
  if (!el) throw new Error(`Missing element: ${selector}`);
  return el;
}
function type(input: HTMLInputElement, value: string) {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(input, value);
  act(() => { input.dispatchEvent(new Event('input', { bubbles: true })); });
}
function key(target: EventTarget, init: KeyboardEventInit) {
  act(() => { target.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init })); });
}
async function settle() {
  await act(async () => { for (let i = 0; i < 5; i++) await Promise.resolve(); });
}
const workspaceLabels = () => [...host.querySelectorAll('.ws .t')].map((el) => el.textContent);
const crumb = () => q<HTMLElement>('.crumb-ws');
const renameInput = () => q<HTMLInputElement>('input[aria-label="Workspace name"]');

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  vi.mocked(fetchSnapshot).mockReset();
  usePool.setState({
    core: new PanePoolCore(), runId: 'run-1', view: 'orch', conn: 'live', connReason: null, snapshotCursor: -1,
    workspaceError: null, workspaceRenameErrors: {}, renamingWorkspaceId: null, runs: [], stages: [], runStages: {},
    attention: [], messages: [], attempts: [], agents: [], paneMeta: {}, ensureOrchestrator: vi.fn(),
  });
  usePool.getState().applySnapshot(snapshot(1));
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('workspace display names', () => {
  it('labels fall back to the folder name and prefer the display name', () => {
    expect(workspaceLabel('C:\\src\\booking', 'Plan')).toBe('booking');
    expect(workspaceLabel('C:\\src\\booking', 'Plan', 'Booking')).toBe('Booking');
    expect(workspaceLabel('C:\\src\\booking', 'Plan', '   ')).toBe('booking');
    expect(workspaceLabel(undefined, 'Plan', null)).toBe('Plan');
    const runs = usePool.getState().runs;
    expect(groupLabel(runs.filter((run) => run.root === 'C:/src/booking'))).toBe('booking');
  });

  it('existing workspaces keep their folder name until renamed', () => {
    render();
    expect(usePool.getState().runs.map((run) => run.workspaceName)).toEqual([null, null, null]);
    expect(workspaceLabels()).toEqual(['booking', 'other']);
    expect(crumb().textContent).toBe('booking');
  });

  it('the snapshot display name relabels the sidebar and crumb; folders and roots stay', () => {
    usePool.getState().applySnapshot(snapshot(2, { [BOOKING]: 'Booking' }));
    render();
    const runs = usePool.getState().runs;
    expect(runs.map((run) => [run.id, run.root, run.workspaceName])).toEqual([
      ['run-1', 'C:/src/booking', 'Booking'],
      ['run-2', 'C:/src/booking', 'Booking'],
      ['run-3', 'C:/src/other', null],
    ]);
    expect(workspaceLabels()).toEqual(['Booking', 'other']);
    expect(q('.ws.current').title).toBe('C:/src/booking');
    expect(crumb().textContent).toBe('Booking');
    expect(crumb().title).toBe('C:/src/booking');
    expect(host.querySelector('[aria-label="Plans in Booking"]')).not.toBeNull();
  });

  it('sessions and the New session modal use the display name too', () => {
    const session: Run = {
      id: 'session-1', title: 'Fix login', status: 'running', root: 'C:/src/booking', archived: false, pipeline: { stages: [] }, kind: 'session',
      session: { cwd: 'C:/src/booking', mode: 'main', agent_cli: null, state: 'open' },
    };
    const snap = snapshot(2, { [BOOKING]: 'Booking' });
    usePool.getState().applySnapshot({ ...snap, runs: [...snap.runs, session] });
    usePool.setState({ view: 'session', sessionId: 'session-1' });
    act(() => root.render(<><TopBar onLaunch={() => {}} /><SessionView /><LaunchModal kind="terminal" onClose={() => {}} /></>));
    expect(crumb().textContent).toBe('Booking');
    expect(q<HTMLElement>('.session-head .eyebrow').textContent).toBe('Session · Booking');
    expect(q('.launch-dialog .choice-trigger').textContent).toBe('Booking ⌄');
    expect(q<HTMLElement>('.launch-dialog small[title]').textContent).toBe('C:/src/booking');
  });

  it('renames inline: Enter saves, the refreshed snapshot relabels everything', async () => {
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot(2, { [BOOKING]: 'Booking' }));
    render();
    act(() => q('[aria-label="Rename booking workspace"]').click());
    const input = renameInput();
    expect(input.value).toBe('');
    expect(input.placeholder).toBe('booking');
    type(input, '  Booking  ');
    act(() => input.form!.requestSubmit());
    await settle();
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', { kind: 'workspace-rename', workspace_id: BOOKING, name: 'Booking' });
    expect(host.querySelector('input[aria-label="Workspace name"]')).toBeNull();
    expect(workspaceLabels()).toEqual(['Booking', 'other']);
    expect(crumb().textContent).toBe('Booking');
    expect(usePool.getState().runs.map((run) => run.root)).toEqual(['C:/src/booking', 'C:/src/booking', 'C:/src/other']);
  });

  it('Escape cancels without a command; the editor starts at the current name', () => {
    usePool.getState().applySnapshot(snapshot(2, { [BOOKING]: 'Booking' }));
    render();
    act(() => q('[aria-label="Rename Booking workspace"]').click());
    expect(renameInput().value).toBe('Booking');
    type(renameInput(), 'Something else');
    key(renameInput(), { key: 'Escape' });
    expect(host.querySelector('input[aria-label="Workspace name"]')).toBeNull();
    expect(postCmd).not.toHaveBeenCalled();
    expect(workspaceLabels()).toEqual(['Booking', 'other']);
  });

  it('an empty name restores the folder name', async () => {
    usePool.getState().applySnapshot(snapshot(2, { [BOOKING]: 'Booking' }));
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot(3));
    render();
    act(() => q('[aria-label="Rename Booking workspace"]').click());
    type(renameInput(), '   ');
    act(() => renameInput().form!.requestSubmit());
    await settle();
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', { kind: 'workspace-rename', workspace_id: BOOKING, name: '' });
    expect(workspaceLabels()).toEqual(['booking', 'other']);
  });

  it('duplicate names are allowed; the folder path tells them apart', async () => {
    usePool.getState().applySnapshot(snapshot(2, { [BOOKING]: 'Shop', 'root:c:/src/other': 'Shop' }));
    render();
    expect(workspaceLabels()).toEqual(['Shop', 'Shop']);
    expect([...host.querySelectorAll<HTMLButtonElement>('.ws')].map((ws) => ws.title)).toEqual(['C:/src/booking', 'C:/src/other']);
  });

  it('a refusal keeps the editor open and shows the reason', async () => {
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('unknown workspace root:c:/src/booking'));
    render();
    act(() => q('[aria-label="Rename booking workspace"]').click());
    type(renameInput(), 'Booking');
    act(() => renameInput().form!.requestSubmit());
    await settle();
    expect(renameInput().value).toBe('Booking');
    expect(q<HTMLElement>('[role="alert"]').textContent).toContain('unknown workspace');
    key(renameInput(), { key: 'Escape' });
    expect(host.querySelector('[role="alert"]')).toBeNull();
  });

  it('refuses names over 80 characters before asking the daemon', async () => {
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot(2));
    expect(await usePool.getState().renameWorkspace(BOOKING, 'x'.repeat(81))).toContain('longer than 80');
    expect(postCmd).not.toHaveBeenCalled();
    expect(await usePool.getState().renameWorkspace(BOOKING, 'ä'.repeat(80))).toBeNull();
  });

  it('offline disables rename; demo mode renames in place', async () => {
    usePool.setState({ conn: 'offline' });
    render();
    expect(q('[aria-label="Rename booking workspace"]').disabled).toBe(true);
    expect(await usePool.getState().renameWorkspace(BOOKING, 'Booking')).toContain('Connect to the daemon');
    act(() => usePool.setState({ conn: 'demo' }));
    expect(await usePool.getState().renameWorkspace(BOOKING, 'Booking')).toBeNull();
    expect(postCmd).not.toHaveBeenCalled();
    render();
    expect(workspaceLabels()).toEqual(['Booking', 'other']);
  });

  it('the palette opens the sidebar editor for the current workspace', () => {
    usePool.setState({ paletteOpen: true });
    act(() => root.render(<><Palette /><Sidebar /></>));
    const row = [...host.querySelectorAll<HTMLButtonElement>('.pal-list .row')].find((button) => button.textContent?.startsWith('Rename workspace…'));
    expect(row?.textContent).toContain('booking');
    act(() => row!.click());
    expect(usePool.getState().renamingWorkspaceId).toBe(BOOKING);
    expect(renameInput().placeholder).toBe('booking');
  });

  it('Settings has a Workspace name field that renames the display name only', async () => {
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot(2, { [BOOKING]: 'Booking' }));
    usePool.setState({ settingsOpen: true });
    act(() => root.render(<SettingsModal />));
    const input = q<HTMLInputElement>('.settings-dialog input[placeholder="booking"]');
    expect(input.closest('.settings-section')?.querySelector('h3')?.textContent).toBe('booking');
    expect(host.textContent).toContain('the folder C:/src/booking and its plans keep their paths');
    type(input, 'Booking');
    act(() => input.form!.requestSubmit());
    await settle();
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', { kind: 'workspace-rename', workspace_id: BOOKING, name: 'Booking' });
    expect(input.closest('.settings-section')?.querySelector('h3')?.textContent).toBe('Booking');
    expect(input.value).toBe('Booking');
  });
});
