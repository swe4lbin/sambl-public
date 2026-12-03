// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PlanSegments, Sidebar } from './Sidebar';
import { Palette } from './Palette';
import { usePool } from './store';
import { DEFAULT_PLAN_SETTINGS, type RunSummary } from './runs-model';
import type { Stage } from './pipeline-model';
import type { Snapshot } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
}));
import { fetchSnapshot, postCmd } from './daemon';

let host: HTMLDivElement;
let root: Root;
const selectRun = vi.fn();
const createRun = vi.fn();

const plan = (id: string, root: string, extra: Partial<RunSummary> = {}): RunSummary => ({
  id, title: `Plan ${id}`, root, attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS, ...extra,
});

const step = (id: string, status: Stage['status']): Stage => ({
  id, kind: 'implementor', title: id, spec: '', status, done: 0, total: 0, owner: 'omp', accepted: true,
});
/** a: running, 1 of 4 done; b: all 3 done. */
const STAGES_A = [step('a1', 'done'), step('a2', 'running'), step('a3', 'queued'), step('a4', 'queued')];
const STAGES_B = [step('b1', 'done'), step('b2', 'done'), step('b3', 'skipped')];

function fixtureRuns(): RunSummary[] {
  return [
    plan('a', 'C:/one'),
    plan('b', 'C:/one'),
    plan('old', 'C:/one', { archived: true }),
    plan('x', 'C:/two'),
  ];
}

function render() { act(() => root.render(<Sidebar />)); }
function q<T extends HTMLElement = HTMLButtonElement>(selector: string): T {
  const el = host.querySelector<T>(selector);
  if (!el) throw new Error(`Missing element: ${selector}`);
  return el;
}
function click(selector: string) {
  const button = q(selector);
  act(() => button.click());
}
function type(input: HTMLInputElement, value: string) {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(input, value);
  act(() => { input.dispatchEvent(new Event('input', { bubbles: true })); });
}
function key(target: EventTarget, init: KeyboardEventInit) {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
  act(() => { target.dispatchEvent(event); });
  return event;
}
const flush = async () => { for (let i = 0; i < 5; i += 1) await act(async () => { await Promise.resolve(); }); };
/** The create-plan dialog (on the body), its name field and its Create plan button. */
const dialog = () => document.querySelector<HTMLElement>('.pd-dialog');
const dialogName = () => dialog()!.querySelector<HTMLInputElement>('.pd-field input')!;
const createButton = () => [...dialog()!.querySelectorAll('button')].find((button) => button.textContent === 'Create plan')!;
const planTitles = () => [...host.querySelectorAll('.plan-item .t')].map((el) => el.textContent);

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  selectRun.mockReset();
  createRun.mockReset();
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  vi.mocked(fetchSnapshot).mockReset();
  usePool.setState({
    runId: 'a', view: 'orch', conn: 'live', connReason: null, workspaceError: null, archivePlanError: null, archivingPlanIds: [],
    snapshotCursor: -1, needsOpen: false, settingsOpen: false, attention: [{ id: 'q1', label: 'Approve', runId: 'x' }, { id: 'q2', label: 'Approve', runId: 'b' }],
    runs: fixtureRuns(), stages: STAGES_A, runStages: { a: STAGES_A, b: STAGES_B }, selectRun, createRun, spawnTerminals: vi.fn(),
    subplanFormFor: null, paletteOpen: false, openGroups: {},
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('sidebar plan navigator', () => {
  it('groups active plans under workspaces, every workspace expanded', () => {
    render();
    const workspaces = [...host.querySelectorAll<HTMLButtonElement>('.ws-group > .ws-row > .ws')];
    expect(workspaces.map((ws) => ws.textContent)).toEqual(['Oone›', 'Ttwo›']);
    expect(workspaces.map((ws) => ws.getAttribute('aria-expanded'))).toEqual(['true', 'true']);
    expect(workspaces[0].classList.contains('current')).toBe(true);
    expect(planTitles()).toEqual(['Plan a', 'Plan b', 'Plan x']);

    const selected = q('.plan-item.on');
    expect(selected.getAttribute('aria-current')).toBe('true');
    expect(selected.textContent).toContain('Plan a');
    expect(selected.querySelector('.plan-mark')?.getAttribute('aria-label')).toBe('Running');
    expect(selected.querySelector('.plan-count')?.textContent).toBe('1/4');
    expect(selected.querySelectorAll('.plan-segs i')).toHaveLength(4);
    expect(selected.querySelectorAll('.plan-segs i.on')).toHaveLength(1);
    // The running step gets its own colour right after the done one.
    expect([...selected.querySelectorAll('.plan-segs i')].map((seg) => seg.className)).toEqual(['on', 'run', '', '']);
    expect(selected.querySelector('.plan-progress')?.getAttribute('title')).toBe('Running · 1 of 4 steps done, 1 running');
    const other = [...host.querySelectorAll('.plan-item')][1];
    expect(other.querySelector('.plan-count')?.textContent).toBe('3/3');
    expect(other.querySelector('.badge.need')?.textContent).toBe('1');
    // A collapsed workspace carries its plans' attention on the row.
    click('[aria-controls="ws-plans-1"]');
    expect(q('[aria-controls="ws-plans-1"]').querySelector('.badge.need')?.textContent).toBe('1');
  });

  it('switches plans on click and collapses and expands workspaces', () => {
    render();
    act(() => [...host.querySelectorAll<HTMLButtonElement>('.plan-item')][1].click());
    expect(selectRun).toHaveBeenCalledWith('b');

    click('[aria-controls="ws-plans-1"]');
    expect(q('[aria-controls="ws-plans-1"]').getAttribute('aria-expanded')).toBe('false');
    expect(host.querySelector('#ws-plans-1')).toBeNull();
    click('[aria-controls="ws-plans-1"]');
    expect(q('#ws-plans-1').textContent).toContain('Plan x');
    click('[aria-controls="ws-plans-0"]');
    expect(host.querySelector('#ws-plans-0')).toBeNull();
  });

  it('no longer lists panes or the Library section', () => {
    render();
    expect(host.querySelector('.sub')).toBeNull();
    expect(host.textContent).not.toContain('Library');
  });

  it('collapses archived plans behind a per-workspace toggle with Restore', () => {
    render();
    const toggle = q('.plan-archived-toggle');
    expect(toggle.textContent).toBe('+ 1 archived');
    expect(toggle.getAttribute('aria-expanded')).toBe('false');
    expect(planTitles()).not.toContain('Plan old');

    act(() => toggle.click());
    expect(q('.plan-archived-toggle').textContent).toBe('− 1 archived');
    expect(planTitles()).toContain('Plan old');
    expect(q('.plan-item.archived').textContent).toContain('Plan old');
    expect(host.querySelector('[aria-label="Restore plan Plan old"]')).not.toBeNull();
  });

  it('creates a plan in the workspace root from the create dialog', async () => {
    render();
    click('[aria-label="New plan in two"]');
    expect(q('[aria-controls="ws-plans-1"]').getAttribute('aria-expanded')).toBe('true');
    expect(dialog()!.querySelector('h2')!.textContent).toBe('In two');
    expect(createButton().disabled).toBe(true);
    type(dialogName(), '  Ship it  ');
    await act(async () => createButton().click());
    await flush();
    expect(createRun).toHaveBeenCalledWith('Ship it', 'C:/two', undefined, undefined, undefined, {},
      expect.objectContaining({ testing: {}, start_policy: 'auto', auto_accept_stages: true, granularity: 'balanced', max_workers: 2, worktree_policy: 'isolated' }));
    expect(dialog()).toBeNull();

    click('[aria-label="New plan in one"]');
    key(dialogName(), { key: 'Escape' });
    expect(dialog()).toBeNull();
    expect(createRun).toHaveBeenCalledTimes(1);
  });

  it('archives a plan into the archived list, then restores it after snapshot refresh', async () => {
    const snapshot = (cursor: number, archived: boolean): Snapshot => ({
      cursor,
      runs: [{ id: 'a', title: 'Plan a', status: 'running', root: 'C:/one', archived, pipeline: { stages: [] }, settings: DEFAULT_PLAN_SETTINGS }],
      workspaces: [], stages: [], agents: [], panes: [], attention: [], artifacts: [], attempts: [], messages: [],
    });
    usePool.setState({ runs: [plan('a', 'C:/one')], attention: [] });
    render();
    vi.mocked(fetchSnapshot).mockResolvedValueOnce(snapshot(8, true));
    await act(async () => {
      q('[aria-label="Archive plan Plan a"]').click();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', { kind: 'run-set-archived', run_id: 'a', archived: true });
    expect(usePool.getState().runs[0]?.archived).toBe(true);
    expect(host.querySelector('#ws-plans-0')?.textContent).toContain('No active plans');

    click('.plan-archived-toggle');
    vi.mocked(fetchSnapshot).mockResolvedValueOnce(snapshot(9, false));
    await act(async () => {
      q('[aria-label="Restore plan Plan a"]').click();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', { kind: 'run-set-archived', run_id: 'a', archived: false });
    expect(usePool.getState().runs[0]?.archived).toBe(false);
    expect(planTitles()).toEqual(['Plan a']);
  });

  it('shows archive errors beside the plan with a Retry that repeats the request', async () => {
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('daemon said no'));
    render();
    await act(async () => { q('[aria-label="Archive plan Plan b"]').click(); });
    const alert = q<HTMLElement>('.plan-note[role="alert"]');
    expect(alert.textContent).toContain('daemon said no');
    expect(alert.closest('.plan-slot')?.textContent).toContain('Plan b');

    vi.mocked(fetchSnapshot).mockResolvedValueOnce({
      cursor: 3,
      runs: [
        { id: 'a', title: 'Plan a', status: 'running', root: 'C:/one', pipeline: { stages: [] }, settings: DEFAULT_PLAN_SETTINGS },
        { id: 'b', title: 'Plan b', status: 'done', root: 'C:/one', archived: true, pipeline: { stages: [] }, settings: DEFAULT_PLAN_SETTINGS },
      ],
      workspaces: [], stages: [], agents: [], panes: [], attention: [], artifacts: [], attempts: [], messages: [],
    });
    await act(async () => { q('.plan-note button').click(); });
    expect(postCmd).toHaveBeenCalledTimes(2);
    expect(vi.mocked(postCmd).mock.calls[1]).toEqual(['http://daemon.test', { kind: 'run-set-archived', run_id: 'b', archived: true }]);
    expect(usePool.getState().archivePlanError).toBeNull();
    expect(host.querySelector('.plan-note')).toBeNull();
    expect(planTitles()).toEqual(['Plan a']);
  });

  it('disables plan creation and archive controls while offline', () => {
    usePool.setState({ conn: 'offline' });
    render();
    click('.plan-archived-toggle');
    for (const label of ['New plan in one', 'New plan in two', 'Archive plan Plan a', 'Restore plan Plan old', 'Archive one workspace']) {
      const button = q(`[aria-label="${label}"]`);
      expect(button.disabled).toBe(true);
    }
    expect(q('[aria-label="New plan in one"]').title).toContain('Connect to the daemon');
    // Switching plans still works offline.
    act(() => q('.plan-item:not(.on)').click());
    expect(selectRun).toHaveBeenCalledWith('b');
  });

  it('keeps Briefs and Settings as footer icon buttons beside the connection status', () => {
    render();
    const footer = q<HTMLElement>('.sfoot-row');
    expect(footer.querySelector('.sfoot-conn')).not.toBeNull();
    act(() => q('.sfoot-row [aria-label="Briefs"]').click());
    expect(usePool.getState().needsOpen).toBe(true);
    expect(q('.sfoot-row [aria-label="Briefs"]').getAttribute('aria-pressed')).toBe('true');
    act(() => q('.sfoot-row [aria-label="Settings"]').click());
    expect(usePool.getState().settingsOpen).toBe(true);
  });
});

describe('plan cycling shortcut', () => {
  it('cycles active plans in sidebar order with Mod+Alt+ArrowUp/ArrowDown', () => {
    render();
    const down = key(document.body, { key: 'ArrowDown', ctrlKey: true, altKey: true });
    expect(down.defaultPrevented).toBe(true);
    expect(selectRun).toHaveBeenLastCalledWith('b', 'orch');

    usePool.setState({ runId: 'x', view: 'work' });
    key(document.body, { key: 'ArrowDown', ctrlKey: true, altKey: true });
    expect(selectRun).toHaveBeenLastCalledWith('a', 'work');
    key(document.body, { key: 'ArrowUp', ctrlKey: true, altKey: true });
    expect(selectRun).toHaveBeenLastCalledWith('b', 'work');
  });

  it('ignores the combo while typing and other keys', () => {
    render();
    const input = document.createElement('input');
    document.body.append(input);
    const typed = key(input, { key: 'ArrowDown', ctrlKey: true, altKey: true });
    expect(typed.defaultPrevented).toBe(false);
    key(document.body, { key: 'ArrowDown', ctrlKey: true });
    key(document.body, { key: 'ArrowDown', altKey: true });
    key(document.body, { key: 'ArrowRight', ctrlKey: true, altKey: true });
    expect(selectRun).not.toHaveBeenCalled();
    input.remove();
  });

  it('switches from a focused terminal without stealing other keys from xterm', () => {
    render();
    const term = document.createElement('div');
    term.className = 'xterm';
    const textarea = document.createElement('textarea');
    textarea.className = 'xterm-helper-textarea';
    term.append(textarea);
    document.body.append(term);
    const seen: string[] = [];
    textarea.addEventListener('keydown', (event) => seen.push(event.key));

    key(textarea, { key: 'ArrowDown', ctrlKey: true, altKey: true });
    expect(selectRun).toHaveBeenCalledWith('b', 'orch');
    const plain = key(textarea, { key: 'ArrowDown' });
    const ctrl = key(textarea, { key: 'ArrowUp', ctrlKey: true });
    expect(plain.defaultPrevented || ctrl.defaultPrevented).toBe(false);
    expect(seen).toEqual(['ArrowDown', 'ArrowUp']);
    term.remove();
  });
});

describe('sidebar subplans', () => {
  /** "Admin" groups three subplans; "UI" waits for "API". "Flat" stays a plain plan. */
  const STAGES_API = [step('api1', 'done'), step('api2', 'running'), step('api3', 'queued')];
  const STAGES_UI = [step('ui1', 'queued'), step('ui2', 'queued'), step('ui3', 'queued'), step('ui4', 'queued')];
  const STAGES_DOCS = [step('docs1', 'done'), step('docs2', 'queued')];
  beforeEach(() => {
    usePool.setState({
      runId: 'flat', attention: [],
      runs: [
        plan('admin', 'C:/q', { title: 'Admin' }),
        plan('flat', 'C:/q', { title: 'Flat' }),
        plan('api', 'C:/q', { title: 'API', parent: 'admin' }),
        plan('ui', 'C:/q', { title: 'UI', parent: 'admin', waits: [{ run_id: 'api', until: 'done' }] }),
        plan('docs', 'C:/q', { title: 'Docs', parent: 'admin' }),
      ],
      stages: [], runStages: { api: STAGES_API, ui: STAGES_UI, docs: STAGES_DOCS },
    });
  });

  it('nests three subplans under their parent with combined progress and a waiting child', () => {
    render();
    expect(planTitles()).toEqual(['Admin', 'API', 'UI', 'Docs', 'Flat']);
    const group = q<HTMLElement>('[role="group"][aria-label="Subplans of Admin"]');
    expect([...group.querySelectorAll('.plan-item .t')].map((el) => el.textContent)).toEqual(['API', 'UI', 'Docs']);

    // The parent reads its group: 2 of 9 steps, running.
    const parent = q('[data-plan="admin"] .plan-item');
    expect(parent.querySelector('.plan-count')?.textContent).toBe('2/9');
    expect(parent.querySelector('.plan-mark')?.getAttribute('data-status')).toBe('running');
    expect(parent.querySelector('.plan-progress')?.getAttribute('title')).toContain('3 subplans · 1 running · 1 waiting · 1 ready');

    // The waiting child shows the dashed waiting mark and what it waits for.
    const waiting = q('[data-plan="ui"] .plan-item');
    expect(waiting.querySelector('.plan-mark')?.getAttribute('data-mark')).toBe('waiting');
    expect(waiting.querySelector('.plan-mark')?.getAttribute('aria-label')).toBe('Waiting for API. Its steps start when "API" finishes.');
    expect(q<HTMLElement>('[data-plan="ui"] + .plan-wait-note').textContent).toBe('Waiting for API');
    expect(host.querySelectorAll('.plan-wait-note')).toHaveLength(1);

    // Collapse hides the subplans.
    click('[aria-label="Hide subplans of Admin"]');
    expect(planTitles()).toEqual(['Admin', 'Flat']);
    click('[aria-label="Show subplans of Admin"]');
    expect(planTitles()).toEqual(['Admin', 'API', 'UI', 'Docs', 'Flat']);
  });

  it('leaves flat top-level plans as they were: no caret, no group, no wait note', () => {
    render();
    const flat = q<HTMLElement>('[data-plan="flat"]').closest('.plan-slot')!;
    expect(flat.className).toBe('plan-slot');
    expect(flat.querySelector('.plan-caret, .plan-children, .plan-wait-note')).toBeNull();
    expect(flat.querySelector('.plan-mark')?.getAttribute('data-status')).toBe('ready');
    expect(flat.querySelector('.plan-mark')?.getAttribute('aria-label')).toBe('Ready');
  });

  it('creates a subplan under a top-level plan, not under a subplan', async () => {
    render();
    expect(host.querySelector('[aria-label="New subplan of API"]')).toBeNull();
    click('[aria-label="New subplan of Flat"]');
    expect(dialog()!.querySelector('h2')!.textContent).toBe('Under Flat');
    type(dialogName(), ' Split ');
    await act(async () => dialogName().form!.requestSubmit());
    await flush();
    expect(createRun).toHaveBeenCalledWith('Split', 'C:/q', undefined, 'flat', undefined, undefined, expect.objectContaining({ granularity: 'balanced' }));
    expect(dialog()).toBeNull();
  });

  it('the palette offers New subplan for the current top-level plan and opens the create dialog', async () => {
    const paletteRows = () => [...host.querySelectorAll<HTMLButtonElement>('.pal-list .row')];
    const newSubplan = () => paletteRows().find((row) => row.textContent?.startsWith('New subplan…'));
    const openPalette = () => {
      act(() => usePool.setState({ paletteOpen: false }));
      act(() => usePool.setState({ paletteOpen: true }));
    };
    act(() => root.render(<><Palette /><Sidebar /></>));
    openPalette();
    const row = newSubplan();
    expect(row?.textContent).toContain('under Flat');
    act(() => row!.click());
    expect(usePool.getState().paletteOpen).toBe(false);
    expect(usePool.getState().subplanFormFor).toBe('flat');
    type(dialogName(), 'Split');
    await act(async () => dialogName().form!.requestSubmit());
    await flush();
    expect(createRun).toHaveBeenCalledWith('Split', 'C:/q', undefined, 'flat', undefined, undefined, expect.objectContaining({ granularity: 'balanced' }));
    expect(dialog()).toBeNull();
    expect(usePool.getState().subplanFormFor).toBeNull();

    // A parent with subplans takes more; a subplan never nests.
    act(() => usePool.setState({ runId: 'admin' }));
    openPalette();
    expect(newSubplan()?.textContent).toContain('under Admin');
    act(() => usePool.setState({ runId: 'api' }));
    openPalette();
    expect(newSubplan()).toBeUndefined();
    // Offline, like the sidebar button, it is not offered.
    act(() => usePool.setState({ runId: 'flat', conn: 'offline' }));
    openPalette();
    expect(newSubplan()).toBeUndefined();
  });

  it('hides the whole group when the parent is archived and lists it under archived', () => {
    usePool.setState({ runs: usePool.getState().runs.map((run) => run.id === 'admin' ? { ...run, archived: true } : run) });
    render();
    expect(planTitles()).toEqual(['Flat']);
    click('.plan-archived-toggle');
    expect(planTitles()).toEqual(['Flat', 'Admin', 'API', 'UI', 'Docs']);
    // Subplans hidden with their parent are restored with it, not one by one.
    expect(host.querySelector('[aria-label="Restore plan API"]')).toBeNull();
    expect(host.querySelector('[aria-label="Restore plan Admin"]')).not.toBeNull();
  });
});

describe('plan segment bar', () => {
  const classes = (done: number, total: number, running: number) => {
    act(() => root.render(<PlanSegments done={done} total={total} running={running} />));
    return [...host.querySelectorAll('.plan-segs i')].map((seg) => seg.className);
  };

  it('compresses long plans and keeps one segment for running steps', () => {
    expect(classes(4, 16, 4)).toEqual(['on', 'on', 'run', 'run', '', '', '', '']);
    expect(classes(4, 16, 1)).toEqual(['on', 'on', 'run', '', '', '', '', '']);
    expect(classes(15, 16, 1)).toEqual(['on', 'on', 'on', 'on', 'on', 'on', 'on', 'on']);
    expect(classes(0, 3, 0)).toEqual(['', '', '']);
  });
});
