// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ForkPlanHost, ForkedFrom } from './ForkPlanDialog';
import { Sidebar } from './Sidebar';
import { Palette } from './Palette';
import { usePool } from './store';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS, forkCommand, type RunSummary } from './runs-model';
import { fetchSnapshot, postCmd } from './daemon';
import type { Stage } from './pipeline-model';
import type { GlobalSettings, Run, Snapshot } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));

const ROOT = 'C:/repo';
const step = (id: string, status: Stage['status']): Stage => ({
  id, kind: 'implementor', title: `Step ${id}`, spec: '', status, done: status === 'done' ? 2 : 0, total: 2, owner: 'omp', accepted: true,
});
const STAGES = [step('s1', 'done'), step('s2', 'running'), step('s3', 'queued')];
const plan = (id: string, title: string, extra: Partial<RunSummary> = {}): RunSummary => ({
  id, title, root: ROOT, attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS, ...extra,
});
const wireRun = (id: string, title: string, extra: Partial<Run> = {}): Run => ({
  id, title, status: 'running', root: ROOT, archived: false, pipeline: { stages: [] }, settings: DEFAULT_PLAN_SETTINGS, ...extra,
});
const snapshot = (runs: Run[]): Snapshot => ({
  cursor: 2, runs, workspaces: [], workspace_settings: [],
  stages: [], agents: [], panes: [], attention: [], artifacts: [], attempts: [], messages: [],
  settings: { ...DEFAULT_GLOBAL_SETTINGS } as GlobalSettings,
});

let host: HTMLDivElement;
let root: Root;
const flush = async () => { for (let i = 0; i < 8; i += 1) await act(async () => { await Promise.resolve(); }); };
const dialog = () => document.querySelector<HTMLFormElement>('.fork-dialog');
const nameInput = () => dialog()!.querySelector<HTMLInputElement>('.pd-field input')!;
const copyUnfinished = () => dialog()!.querySelector<HTMLInputElement>('.fork-check input')!;
const submitButton = () => dialog()!.querySelector<HTMLButtonElement>('button[type="submit"]')!;
const forkCalls = () => vi.mocked(postCmd).mock.calls.map(([, params]) => params as Record<string, unknown>).filter((params) => params.kind === 'run-fork');
function click(element: Element | null | undefined) {
  if (!element) throw new Error('missing element');
  act(() => element.dispatchEvent(new MouseEvent('click', { bubbles: true })));
}
function setValue(input: HTMLInputElement, value: string) {
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}
function openFork(runId: string) {
  act(() => root.render(<ForkPlanHost />));
  act(() => usePool.getState().setForkForm(runId));
}
function paletteLabels(): string[] {
  act(() => root.render(<Palette />));
  act(() => usePool.getState().setPalette(true));
  return [...host.querySelectorAll('.pal-list .row .t')].map((row) => row.textContent ?? '');
}

beforeEach(() => {
  // A live fork selects the fork, and the store's orchestrator spawn retries
  // its snapshot refresh on timers. Fake timers drop those with the test, so
  // a later test never gets an earlier test's snapshot applied.
  vi.useFakeTimers();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  vi.mocked(fetchSnapshot).mockReset().mockResolvedValue(snapshot([wireRun('run-src', 'Checkout')]));
  usePool.setState({
    runId: 'run-src', view: 'orch', conn: 'live', connReason: null, snapshotCursor: -1, forkFormFor: null, paletteOpen: false, subplanFormFor: null,
    openGroups: {}, attention: [], sessions: [], selectionRevision: 0,
    runs: [plan('run-src', 'Checkout'), plan('run-old', 'Old checkout', { archived: true })],
    stages: STAGES, runStages: { 'run-src': STAGES },
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
});

describe('fork plan dialog', () => {
  it('starts with "<source> (fork)", Copy unfinished steps on, and says the fork starts paused without running workers\' results', () => {
    openFork('run-src');
    expect(dialog()!.querySelector('.eyebrow')!.textContent).toBe('Fork plan');
    expect(dialog()!.querySelector('h2')!.textContent).toBe('From Checkout');
    expect(nameInput().value).toBe('Checkout (fork)');
    expect(copyUnfinished().checked).toBe(true);
    expect(dialog()!.querySelector('.fork-check small')!.textContent).toBe('1 done step stays done; 2 unfinished steps start again from queued.');
    const note = dialog()!.querySelector('.fork-note')!.textContent;
    expect(note).toContain('starts paused, from the current plan branch of Checkout');
    expect(note).toContain('Results of workers still running are not included.');
    expect(submitButton().disabled).toBe(false);
  });

  it('sends run-fork with include_unfinished true by default, then opens the fork', async () => {
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot([
      wireRun('run-src', 'Checkout'),
      wireRun('run-new', 'Checkout (fork)', { paused: true, forked_from: { run_id: 'run-src', title: 'Checkout', at: '1' } }),
    ]));
    openFork('run-src');
    act(() => submitButton().click());
    await flush();
    expect(forkCalls()).toEqual([{ kind: 'run-fork', run_id: 'run-src', title: 'Checkout (fork)', include_unfinished: true, by: 'user' }]);
    expect(usePool.getState().runId).toBe('run-new');
    expect(usePool.getState().forkFormFor).toBeNull();
    expect(dialog()).toBeNull();
    expect(usePool.getState().runs.find((run) => run.id === 'run-new')!.forkedFrom).toEqual({ run_id: 'run-src', title: 'Checkout', at: '1' });
  });

  it('maps an unchecked Copy unfinished steps to include_unfinished false and sends the edited title', async () => {
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot([wireRun('run-src', 'Checkout')]));
    openFork('run-src');
    click(copyUnfinished());
    expect(copyUnfinished().checked).toBe(false);
    expect(dialog()!.querySelector('.fork-check small')!.textContent).toBe("Only the 1 done step; the fork's orchestrator plans the rest.");
    setValue(nameInput(), '  Checkout v2  ');
    act(() => submitButton().click());
    await flush();
    expect(forkCalls()).toEqual([{ kind: 'run-fork', run_id: 'run-src', title: 'Checkout v2', include_unfinished: false, by: 'user' }]);
  });

  it('keeps the dialog open with the refusal, and needs a name', async () => {
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('repo api of plan run-src is missing'));
    openFork('run-src');
    setValue(nameInput(), '   ');
    expect(submitButton().disabled).toBe(true);
    setValue(nameInput(), 'Checkout (fork)');
    act(() => submitButton().click());
    await flush();
    expect(dialog()!.querySelector('[role="alert"]')!.textContent).toBe('repo api of plan run-src is missing');
    expect(usePool.getState().runId).toBe('run-src');
  });

  it('builds the command from the checkbox', () => {
    expect(forkCommand('run-1', 'A (fork)', true)).toEqual({ kind: 'run-fork', run_id: 'run-1', title: 'A (fork)', include_unfinished: true, by: 'user' });
    expect(forkCommand('run-1', 'A (fork)', false).include_unfinished).toBe(false);
  });

  it('shows nothing for an archived plan', () => {
    openFork('run-old');
    expect(dialog()).toBeNull();
  });

  it('forks locally in demo mode: a paused plan with its lineage and the copied steps', async () => {
    // Time passes as in a loaded full suite: no earlier test's retry timer may fire here.
    await act(async () => { await vi.advanceTimersByTimeAsync(30_000); });
    usePool.setState({ conn: 'demo' });
    openFork('run-src');
    click(copyUnfinished());
    act(() => submitButton().click());
    await flush();
    await act(async () => { await vi.advanceTimersByTimeAsync(30_000); });
    expect(postCmd).not.toHaveBeenCalled();
    const state = usePool.getState();
    const fork = state.runs.find((run) => run.id === state.runId)!;
    expect(fork.title).toBe('Checkout (fork)');
    expect(fork.paused).toBe(true);
    expect(fork.forkedFrom).toMatchObject({ run_id: 'run-src', title: 'Checkout', done_stages: ['Step s1'] });
    expect(state.stages.map((stage) => [stage.title, stage.status])).toEqual([['Step s1', 'done']]);
  });
});

describe('fork plan action', () => {
  const forkButtons = () => [...host.querySelectorAll<HTMLButtonElement>('button[aria-label^="Fork plan"]')].map((button) => button.getAttribute('aria-label'));

  it('is on every plan row in the sidebar except archived plans and sessions, and opens the dialog', () => {
    usePool.setState({
      sessions: [{ id: 'session-1', title: 'Scratch', root: ROOT, agentCli: 'claude', mode: 'main', state: 'open', cwd: ROOT, archived: false }],
      runs: [plan('run-src', 'Checkout'), plan('run-old', 'Old checkout', { archived: true }), plan('run-kid', 'Kid', { parent: 'run-dead' }), plan('run-dead', 'Dead parent', { archived: true })],
    });
    act(() => root.render(<><Sidebar /><ForkPlanHost /></>));
    // Show the archived plans too.
    click([...host.querySelectorAll('button')].find((button) => /archived$/.test(button.textContent ?? '')));
    expect(host.querySelector('[data-plan="run-old"]')).not.toBeNull();
    expect(forkButtons()).toEqual(['Fork plan Checkout']);
    click(host.querySelector('button[aria-label="Fork plan Checkout"]'));
    expect(usePool.getState().forkFormFor).toBe('run-src');
    expect(nameInput().value).toBe('Checkout (fork)');
  });

  it('is in the palette for the selected plan, not for an archived plan or a session', () => {
    expect(paletteLabels()).toContain('Fork plan…');
    act(() => usePool.getState().setPalette(false));
    usePool.setState({ runId: 'run-old' });
    expect(paletteLabels()).not.toContain('Fork plan…');
    act(() => usePool.getState().setPalette(false));
    usePool.setState({ runId: 'session-1', sessionId: 'session-1', view: 'session' });
    expect(paletteLabels()).not.toContain('Fork plan…');
  });

  it('opens the dialog from the palette', () => {
    act(() => root.render(<><Palette /><ForkPlanHost /></>));
    act(() => usePool.getState().setPalette(true));
    click([...host.querySelectorAll('.pal-list .row')].find((row) => row.querySelector('.t')?.textContent === 'Fork plan…'));
    expect(nameInput().value).toBe('Checkout (fork)');
  });

  it('is unavailable offline', () => {
    usePool.setState({ conn: 'offline' });
    act(() => root.render(<Sidebar />));
    expect(host.querySelector<HTMLButtonElement>('button[aria-label="Fork plan Checkout"]')!.disabled).toBe(true);
  });
});

describe('forked from chip', () => {
  const fork = (extra: Partial<RunSummary> = {}) => plan('run-fork', 'Checkout v2', { forkedFrom: { run_id: 'run-src', title: 'Checkout', at: '1700000000000' }, ...extra });
  const chip = () => host.querySelector<HTMLElement>('.fork-chip');

  it('names the source and opens it', () => {
    usePool.setState({ runs: [plan('run-src', 'Checkout renamed'), fork()], runId: 'run-fork' });
    act(() => root.render(<ForkedFrom run={fork()} />));
    expect(chip()!.textContent).toBe('forked fromCheckout renamed');
    expect(chip()!.dataset.forkSource).toBe('run-src');
    expect(chip()!.querySelector('.fork-id')).toBeNull();
    click(chip()!.querySelector('.fork-link'));
    expect(usePool.getState().runId).toBe('run-src');
  });

  it('shows the run ID of an archived source', () => {
    usePool.setState({ runs: [plan('run-src', 'Checkout', { archived: true }), fork()] });
    act(() => root.render(<ForkedFrom run={fork()} />));
    expect(chip()!.dataset.archived).toBe('true');
    expect(chip()!.querySelector('.fork-id')!.textContent).toBe('run-src');
    expect(chip()!.querySelector('.fork-link')).not.toBeNull();
  });

  it('falls back to the recorded title and run ID when the source is not listed, without a link', () => {
    usePool.setState({ runs: [fork()] });
    act(() => root.render(<ForkedFrom run={fork()} />));
    expect(chip()!.textContent).toBe('forked fromCheckoutrun-src');
    expect(chip()!.querySelector('.fork-link')).toBeNull();
  });

  it('is nothing for a plan that is not a fork', () => {
    act(() => root.render(<ForkedFrom run={plan('run-src', 'Checkout')} />));
    expect(host.innerHTML).toBe('');
  });

  it('shows as a hint under the fork\'s sidebar row that opens the source', () => {
    usePool.setState({ runs: [plan('run-src', 'Checkout'), fork()] });
    act(() => root.render(<Sidebar />));
    const note = host.querySelector<HTMLElement>('.plan-fork-note')!;
    expect(note.textContent).toBe('forked fromCheckout');
    expect(note.previousElementSibling?.getAttribute('data-plan')).toBe('run-fork');
    click(note.querySelector('.fork-link'));
    expect(usePool.getState().runId).toBe('run-src');
  });
});
