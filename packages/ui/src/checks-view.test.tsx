// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PlanChecks, CHECK_LOG_POLL_MS } from './ChecksView';
import { NeedsDrawer } from './NeedsDrawer';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_PLAN_SETTINGS, type RunSummary } from './runs-model';
import { appendLog, checkLanes, checkPlace, checkTitle, checksOfRun, formatDuration, isQueued, laneOrder, queueWait } from './checks-model';
import type { Check } from './wire/snapshot';
import type { Stage } from './pipeline-model';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(() => Promise.reject(new Error('no snapshot'))),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: vi.fn(),
}));
import { postCmd } from './daemon';

const plan = (id: string): RunSummary => ({ id, title: `Plan ${id}`, root: 'C:/repo', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS } });

function check(id: string, extra: Partial<Check> = {}): Check {
  return {
    id, run_id: 'run-1', purpose: 'final-verification', stage_id: 'stage-v',
    commands: [
      { command: 'git merge --no-ff abc  # main into sambl/plan/run-1', dir: 'C:/plan', kind: 'merge' },
      { command: 'cargo test --workspace', dir: 'C:/plan' },
      { command: 'npm test', dir: 'C:/plan' },
    ],
    timeout_secs: 7200, memory_limit: 0, log_path: `C:/data/check-logs/${id}.log`,
    started_at: String(Date.now() - 65_000), started_by: 'daemon', status: 'running',
    ...extra,
  };
}

const passed = check('check-2', {
  status: 'pass', duration_ms: 125_000,
  results: [{ index: 0, status: 'pass', duration_ms: 20 }, { index: 1, status: 'pass', duration_ms: 100_000 }, { index: 2, status: 'pass', duration_ms: 24_000 }],
});
const failed = check('check-3', {
  status: 'fail', duration_ms: 9_000, failing_command: 'cargo test --workspace',
  last_lines: 'thread panicked at src/lib.rs\nerror: test failed',
  results: [{ index: 0, status: 'pass', duration_ms: 20 }, { index: 1, status: 'fail', duration_ms: 7_000, detail: 'exited with code 101' }],
});
const workerCheck = check('check-4', { purpose: 'attempt', stage_id: 'stage-w', level: 'change-only', status: 'timeout', duration_ms: 45 * 60_000, attempt_id: 'attempt-9' });
const running = check('check-5');

let host: HTMLDivElement;
let root: Root;
const buttons = (scope: ParentNode = host) => [...scope.querySelectorAll<HTMLButtonElement>('button')];
const byText = (label: string, scope: ParentNode = host) => buttons(scope).find((button) => button.textContent?.trim() === label);
const click = (element: Element | undefined) => {
  if (!element) throw new Error('missing element');
  act(() => { element.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
};
const flush = () => act(async () => { await Promise.resolve(); await Promise.resolve(); await Promise.resolve(); });
const calls = () => vi.mocked(postCmd).mock.calls.map(([, params]) => params as Record<string, unknown>);

const STAGES: Stage[] = [
  { id: 'stage-v', kind: 'verify', title: 'Verify plan', spec: '', status: 'running', done: 0, total: 0, owner: '—', accepted: true, autoAdded: true },
  { id: 'stage-w', kind: 'implementor', title: 'Store work', spec: '', status: 'running', done: 0, total: 0, owner: '—', accepted: true },
];

function seed(checks: Check[], settings: Record<string, unknown> = {}) {
  usePool.setState({
    globalSettings: { ...usePool.getState().globalSettings, check_host: null, max_heavy_jobs: 0, ...settings },
    workspaceCheckHosts: {},
    core: new PanePoolCore(), handles: {}, paneMeta: {}, agents: [], messages: [], attempts: [], closedPanes: [],
    runs: [plan('run-1')], runStages: { 'run-1': STAGES }, runId: 'run-1', view: 'orch', conn: 'live',
    orchestratorPaneId: null, attention: [], checks, stages: STAGES,
  });
}

function render(node: React.ReactNode) {
  act(() => root.render(node));
}

beforeEach(() => {
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
});

describe('checks model', () => {
  it('formats durations, keeps the log tail and lists a plan newest first', () => {
    expect(formatDuration(4_200)).toBe('4 s');
    expect(formatDuration(125_000)).toBe('2 min 5 s');
    expect(formatDuration(3_780_000)).toBe('1 h 3 min');
    // The last 5 characters, from a whole line on.
    expect(appendLog('a\nb\n', 'c\nd\n', 5)).toBe('c\nd\n');
    expect(appendLog('a\nbcd', 'ef', 4)).toBe('cdef');
    expect(appendLog('ab', 'cd')).toBe('abcd');
    const other = check('check-9', { run_id: 'run-2' });
    expect(checksOfRun([passed, failed, other], 'run-1').map((c) => c.id)).toEqual(['check-3', 'check-2']);
    expect(checkTitle(workerCheck, 'Store work')).toBe('Worker check · change-only · Store work');
    expect(checkTitle(check('x', { purpose: 'after-landing' }))).toBe('After landing');
  });

  it('groups checks into a lane per place they run', () => {
    const onHost = check('check-20', { remote: { host: 'sambl@box' } });
    const fellBack = check('check-21', { status: 'pass', duration_ms: 1_000, remote: { host: 'sambl@box', fallback: 'sambl@box cannot be reached: ran here' } });
    const waitsHost = check('check-22', { host_wait: { host: 'sambl@box', reason: 'down', down_since: '0', probe_every_secs: 60 } });
    const waitsSlot = check('check-23', { waiting_for: 'the heavy-job slot held by check-5' });
    const elsewhere = check('check-24', { status: 'fail', duration_ms: 5_000, remote: { host: 'sambl@old' } });
    expect(checkPlace(onHost)).toBe('sambl@box');
    expect(checkPlace(fellBack)).toBeNull();
    expect(checkPlace(waitsHost)).toBe('sambl@box');
    expect(checkPlace(waitsSlot)).toBeNull();
    expect(isQueued(waitsSlot)).toBe(true);
    expect(isQueued(running)).toBe(false);
    expect(isQueued(passed)).toBe(false);
    expect(queueWait(waitsSlot, Number(waitsSlot.started_at) + 30_000)).toBe(30_000);
    expect(queueWait(running, Date.now())).toBeNull();

    // This PC first, then the configured host, then any other host a check ran on.
    const lanes = checkLanes([waitsSlot, elsewhere, fellBack, onHost, running, waitsHost, passed], { heavySlots: 2, host: { destination: 'sambl@box', slots: 3 } });
    expect(lanes.map((lane) => [lane.host, lane.slots, lane.running.map((c) => c.id), lane.queued.map((c) => c.id), lane.finished.map((c) => c.id)])).toEqual([
      [null, 2, ['check-5'], ['check-23'], ['check-21', 'check-2']],
      ['sambl@box', 3, ['check-20'], ['check-22'], []],
      ['sambl@old', null, [], [], ['check-24']],
    ]);
    expect(laneOrder(lanes).map((c) => c.id)).toEqual(['check-5', 'check-23', 'check-21', 'check-2', 'check-20', 'check-22', 'check-24']);
    // No host configured and no limit: one lane, no slot count; the host lane appears once a check is on it.
    expect(checkLanes([passed], { heavySlots: 0 })).toEqual([{ host: null, slots: null, running: [], queued: [], finished: [passed] }]);
    expect(checkLanes([onHost]).map((lane) => [lane.host, lane.slots])).toEqual([[null, null], ['sambl@box', null]]);
    // A configured host has a lane even without checks on it.
    expect(checkLanes([], { host: { destination: 'sambl@box', slots: 1 } }).map((lane) => lane.host)).toEqual([null, 'sambl@box']);
  });
});

describe('PlanChecks', () => {
  it('renders nothing for a plan without checks', () => {
    seed([]);
    render(<PlanChecks runId="run-1" />);
    expect(host.querySelector('.checks')).toBeNull();
  });

  it('shows the running check with its live log and cancels it', async () => {
    vi.useFakeTimers();
    seed([passed, running]);
    vi.mocked(postCmd)
      .mockResolvedValueOnce({ text: '$ cargo test --workspace\nrunning 3 tests\n', start: 0, end: 40, size: 40, running: true })
      .mockResolvedValueOnce({ text: 'test a ... ok\n', start: 40, end: 54, size: 54, running: true });
    render(<PlanChecks runId="run-1" />);
    await flush();
    const card = host.querySelector('.check-running')!;
    expect(card.getAttribute('aria-label')).toBe('Verify plan: running');
    expect(card.textContent).toContain('check-5');
    // Its commands, none run yet; the row and the detail wear the accent spinner.
    expect([...card.querySelectorAll('.check-steps li')].map((step) => step.textContent)).toEqual([
      'merge: git merge --no-ff abc  # main into sambl/plan/run-1not run', 'cargo test --workspacenot run', 'npm testnot run',
    ]);
    expect(card.querySelector('.check-mark')?.getAttribute('aria-label')).toBe('Running');
    expect(card.querySelector('.check-mark')?.getAttribute('data-state')).toBe('running');
    const row = host.querySelector('.check-row[data-state="running"] .check-row-head')!;
    expect(row.getAttribute('aria-selected')).toBe('true');
    expect(row.querySelector('.check-mark')?.getAttribute('data-mark')).toBe('running');
    expect(row.querySelector('.check-row-commands')?.textContent).toBe('cargo test --workspace · npm test');
    expect(row.querySelector('.check-duration')?.textContent).toBe('1 min 5 s');
    const log = () => host.querySelector('pre[aria-label="Log of check-5"]')?.textContent;
    expect(log()).toBe('$ cargo test --workspace\nrunning 3 tests\n');
    expect(calls()[0]).toEqual({ kind: 'check-log', check_id: 'check-5', max_bytes: 32768 });

    // The log is followed from where it ended.
    await act(async () => { await vi.advanceTimersByTimeAsync(CHECK_LOG_POLL_MS); });
    expect(calls()[1]).toEqual({ kind: 'check-log', check_id: 'check-5', after: 40 });
    expect(log()).toBe('$ cargo test --workspace\nrunning 3 tests\ntest a ... ok\n');
    expect(host.querySelector('.attempt-live')?.textContent).toBe('1 running');

    vi.mocked(postCmd).mockResolvedValue({});
    click(byText('Cancel', card));
    expect(calls()).toContainEqual({ kind: 'check-cancel', check_id: 'check-5' });
    expect(byText('Cancelling…', card)?.disabled).toBe(true);
  });

  it('says who holds the heavy-job slot a queued check waits for', async () => {
    const holder = "the heavy-job slot of this PC (max_heavy_jobs 1) is in use (check-4: stage 'Store work' (stage-w) of plan \"Plan run-1\" (run-1))";
    seed([check('check-6', { waiting_for: holder })]);
    vi.mocked(postCmd).mockResolvedValue({ text: `# queued: ${holder}; starts once a slot is free\n`, start: 0, end: 10, size: 10, running: true });
    render(<PlanChecks runId="run-1" />);
    await flush();
    const card = host.querySelector('.check-running')!;
    expect(card.getAttribute('aria-label')).toBe('Verify plan: queued');
    expect(card.querySelector('.check-queued')?.textContent).toBe(`Queued: ${holder}. It starts by itself when a slot is free.`);
    // The row: a grey mark, how long it has waited, in this PC's lane.
    const row = host.querySelector('.check-lane[data-place="local"] .check-row[data-queued] .check-row-head')!;
    expect(row.querySelector('.check-mark')?.getAttribute('data-state')).toBe('queued');
    expect(row.querySelector('.check-duration')?.textContent).toBe('waited 1 min 5 s');
    // Once it runs, the line goes.
    act(() => usePool.setState({ checks: [check('check-6')] }));
    expect(card.querySelector('.check-queued')).toBeNull();
    expect(card.getAttribute('aria-label')).toBe('Verify plan: running');
  });

  it('says a queued check waits for memory on this PC, not for a slot', async () => {
    const reason = 'waiting: memory, 3.0 GiB free, 6.0 GiB needed (2.0 GiB reserve + 4.0 GiB for a check); it starts by itself once that is free';
    seed([check('check-8', { waiting_for: reason })]);
    vi.mocked(postCmd).mockResolvedValue({ text: `# queued: ${reason}\n`, start: 0, end: 10, size: 10, running: true });
    render(<PlanChecks runId="run-1" />);
    await flush();
    const card = host.querySelector('.check-running')!;
    expect(card.getAttribute('aria-label')).toBe('Verify plan: queued');
    expect(card.querySelector('.check-queued')?.textContent).toBe(
      'Queued: waiting for memory, 3.0 GiB free, 6.0 GiB needed (2.0 GiB reserve + 4.0 GiB for a check); it starts by itself once that is free.',
    );
  });

  it('says a light check takes no slot and waits for memory at the commit floor', async () => {
    const noSlot = 'its one command that runs is light ([sambl light]): it takes no heavy-job slot and only waits for memory';
    const reason = 'waiting: memory, 2.0 GiB free, 2.5 GiB needed (1.5 GiB commit floor + 1.0 GiB for a light check); it starts by itself once that is free';
    seed([check('check-9', { waiting_for: reason, no_slot: noSlot })]);
    vi.mocked(postCmd).mockResolvedValue({ text: `# ${noSlot}\n# queued: ${reason}\n`, start: 0, end: 10, size: 10, running: true });
    render(<PlanChecks runId="run-1" />);
    await flush();
    const card = host.querySelector('.check-running')!;
    expect(card.querySelector('.check-queued')?.textContent).toBe(
      'Queued: waiting for memory, 2.0 GiB free, 2.5 GiB needed (1.5 GiB commit floor + 1.0 GiB for a light check); it starts by itself once that is free.',
    );
    expect(card.querySelector('.check-no-slot')?.textContent).toBe(`Light: ${noSlot}`);
  });

  it('says a check waits for its check host, why and since when', async () => {
    const downSince = new Date(2026, 9, 14, 23, 5).getTime();
    const wait = {
      host: 'sambl@203.0.113.10', reason: 'sambl@203.0.113.10 cannot be reached (Connection timed out)',
      down_since: String(downSince), probe_every_secs: 120,
    };
    seed([check('check-7', { waiting_for: `the check host ${wait.host} (${wait.reason})`, host_wait: wait })]);
    vi.mocked(postCmd).mockResolvedValue({ text: '', start: 0, end: 0, size: 0, running: true });
    render(<PlanChecks runId="run-1" />);
    await flush();
    const card = host.querySelector('.check-running')!;
    expect(card.getAttribute('aria-label')).toBe('Verify plan: waiting for the check host');
    const line = card.querySelector('.check-queued')!;
    expect(line.getAttribute('data-host-wait')).toBe('true');
    // It waits in the host's lane, which names the host.
    const lane = host.querySelector('.check-lane[data-host="sambl@203.0.113.10"]')!;
    expect(lane.querySelector('.check-lane-name')?.textContent).toBe('sambl@203.0.113.10');
    expect(lane.querySelector('.check-lane-facts')?.textContent).toBe('1 queued');
    expect(lane.querySelector('.check-row[data-queued] .check-mark')?.getAttribute('data-state')).toBe('queued');
    const time = new Date(downSince).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
    expect(line.textContent).toBe(`Waiting for the check host sambl@203.0.113.10: sambl@203.0.113.10 cannot be reached (Connection timed out). Down since ${time}, probing it every 2 min. It runs there once the host answers, never on this PC; its time limit runs only while it runs.`);
    // Once the host answers, the line goes.
    act(() => usePool.setState({ checks: [check('check-7')] }));
    expect(card.querySelector('.check-queued')).toBeNull();
    expect(card.getAttribute('aria-label')).toBe('Verify plan: running');
  });

  it('lists the history with state and duration, and opens a failure', async () => {
    seed([passed, failed, workerCheck]);
    render(<PlanChecks runId="run-1" />);
    const rows = [...host.querySelectorAll('.check-row')];
    expect(rows.map((row) => [
      row.getAttribute('data-state'),
      row.querySelector('.check-mark')?.getAttribute('data-state'),
      row.querySelector('.check-row-kind')?.textContent,
      [...row.querySelectorAll('.check-link')].map((link) => link.textContent),
      row.querySelector('.check-level')?.textContent ?? null,
      row.querySelector('.check-duration')?.textContent,
    ])).toEqual([
      ['timeout', 'timeout', 'Worker check', ['Store work'], 'change-only', '45 min'],
      ['fail', 'fail', 'Verify plan', ['Verify plan'], null, '9 s'],
      ['pass', 'pass', 'Verify plan', ['Verify plan'], null, '2 min 5 s'],
    ]);
    // Red marks only for failures; a pass is the grey done mark. Each mark says its state in words.
    expect(rows.map((row) => row.querySelector('.check-mark')?.getAttribute('data-mark'))).toEqual(['failed', 'failed', 'done']);
    expect(rows.map((row) => row.querySelector('.check-mark')?.getAttribute('aria-label'))).toEqual(['Timed out', 'Fail', 'Pass']);
    expect(host.querySelector('.checks-last-failed')?.textContent).toBe('last timed out');
    expect(rows[1].querySelector('.check-failing')?.textContent).toBe('cargo test --workspace');
    expect(rows[2].querySelector('.check-failing')).toBeNull();
    // Without a running check the newest is selected; a click selects another.
    expect(rows[0].querySelector('.check-row-head')?.getAttribute('aria-selected')).toBe('true');
    click(rows[1].querySelector('.check-row-head')!);
    expect(rows[1].querySelector('.check-row-head')?.getAttribute('aria-selected')).toBe('true');
    const detail = host.querySelector('.check-detail')!;
    expect(detail.getAttribute('aria-label')).toBe('Verify plan: fail');
    // The detail names the plan and the step as links.
    expect([...detail.querySelectorAll('.check-where .check-link')].map((link) => [link.getAttribute('data-what'), link.textContent])).toEqual([['plan', 'Plan run-1'], ['step', 'Verify plan']]);
    const steps = [...detail.querySelectorAll('.check-steps li')].map((step) => step.textContent);
    expect(steps).toEqual([
      'merge: git merge --no-ff abc  # main into sambl/plan/run-1Pass · 0 s',
      'cargo test --workspaceFail · 7 s · exited with code 101',
      'npm testnot run',
    ]);
    // Both parts are cut with an ellipsis in a narrow panel: hover shows them whole.
    const failedStep = detail.querySelectorAll('.check-steps li')[1];
    expect(failedStep.querySelector('code')?.getAttribute('title')).toBe('cargo test --workspace');
    expect(failedStep.querySelector('small')?.getAttribute('title')).toBe('Fail · 7 s · exited with code 101');
    expect(detail.querySelector('pre')?.textContent).toContain('error: test failed');
    expect(detail.textContent).toContain('C:/data/check-logs/check-3.log');
    click(byText('Run again', detail));
    await flush();
    expect(calls()).toContainEqual({ kind: 'check-rerun', check_id: 'check-3' });

    // The step link opens the step in the plan.
    click(rows[0].querySelector('.check-link')!);
    expect(usePool.getState().focusStageId).toBe('stage-w');
    // A worker's own check runs again from its session, not from here.
    click(rows[0].querySelector('.check-row-head')!);
    expect(host.querySelector('.check-detail')?.getAttribute('aria-label')).toBe('Worker check · change-only · Store work: timed out');
    expect(byText('Run again', host.querySelector('.check-detail')!)).toBeUndefined();
    // Not repeated when it is the only command.
    act(() => usePool.setState({ checks: [check('check-15', { status: 'fail', duration_ms: 1_000, failing_command: 'npm test', commands: [{ command: 'npm test', dir: 'C:/plan' }] })] }));
    expect(host.querySelector('.check-row .check-failing')).toBeNull();
    act(() => usePool.setState({ checks: [passed, failed, workerCheck] }));
  });

  it('reads a finished check whole when the recent snapshot left its steps and log tail out', async () => {
    const trimmed = check('check-30', { status: 'fail', duration_ms: 9_000, failing_command: 'cargo test --workspace' });
    seed([trimmed]);
    vi.mocked(postCmd).mockResolvedValue({ check: { ...failed, id: 'check-30' }, progress: null });
    render(<PlanChecks runId="run-1" />);
    await flush();
    expect(calls()).toContainEqual({ kind: 'check-status', check_id: 'check-30' });
    const detail = host.querySelector('.check-detail')!;
    expect([...detail.querySelectorAll('.check-steps li')].map((step) => step.textContent)[1]).toBe('cargo test --workspaceFail · 7 s · exited with code 101');
    expect(detail.querySelector('pre')?.textContent).toContain('error: test failed');

    // A check that came whole is not read again.
    vi.mocked(postCmd).mockClear();
    act(() => usePool.setState({ checks: [failed] }));
    await flush();
    expect(calls().filter((call) => call.kind === 'check-status')).toEqual([]);
  });

  it('names the repos an incremental verification kept and runs it again in full', async () => {
    const kept = check('check-20', {
      status: 'pass', duration_ms: 30_000,
      commands: [
        { command: 'git merge --no-ff abc  # main into sambl/plan/run-1', dir: 'C:/plan', kind: 'merge', repo: 'app' },
        { command: 'ng test', dir: 'C:/plan/app', repo: 'app' },
        { command: 'npm run qa:browsers', dir: 'C:/plan/site', repo: 'site', unchanged_since: 'check-2' },
      ],
      trees: [
        { repo: 'app', tree: 'a'.repeat(40), reason: 'changed since check-2 (tree 0000000000 -> aaaaaaaaaa)' },
        { repo: 'site', tree: 's'.repeat(40), unchanged_since: 'check-2', reason: 'unchanged since check-2 (tree ssssssssss)' },
      ],
      results: [
        { index: 0, status: 'pass', duration_ms: 20 },
        { index: 1, status: 'pass', duration_ms: 30_000 },
        { index: 2, status: 'pass', duration_ms: 0, detail: 'unchanged since check-2 (tree ssssssssss)' },
      ],
    });
    seed([kept]);
    render(<PlanChecks runId="run-1" />);
    await flush();
    const detail = host.querySelector('.check-detail')!;
    expect([...detail.querySelectorAll('.check-tree')].map((note) => [note.textContent, note.getAttribute('data-kept')])).toEqual([
      ['app: changed since check-2 (tree 0000000000 -> aaaaaaaaaa)', null],
      ['site: unchanged since check-2 (tree ssssssssss)', 'true'],
    ]);
    expect(detail.querySelectorAll('.check-steps li')[2].textContent).toBe('npm run qa:browsersPass · 0 s · unchanged since check-2 (tree ssssssssss)');
    click(byText('Run in full', detail));
    await flush();
    expect(calls()).toContainEqual({ kind: 'check-rerun', check_id: 'check-20', full: true });
    // A check that ran everything offers no full run.
    act(() => usePool.setState({ checks: [passed] }));
    expect(byText('Run in full', host.querySelector('.check-detail')!)).toBeUndefined();
  });

  it('moves the selection with J and K across lanes', () => {
    seed([passed, failed, check('check-14', { status: 'pass', duration_ms: 2_000, remote: { host: 'sambl@box' }, results: [] })]);
    render(<PlanChecks runId="run-1" />);
    const body = host.querySelector<HTMLElement>('.checks-body')!;
    const selectedId = () => host.querySelector('.check-row-head[aria-selected="true"]')?.getAttribute('data-check');
    const press = (key: string) => act(() => { body.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true })); });
    // Lanes: this PC (check-3, check-2), then sambl@box (check-14); the newest local check starts selected.
    expect([...host.querySelectorAll('.check-row-head')].map((row) => row.getAttribute('data-check'))).toEqual(['check-3', 'check-2', 'check-14']);
    expect(selectedId()).toBe('check-3');
    press('j');
    expect(selectedId()).toBe('check-2');
    press('j');
    expect(selectedId()).toBe('check-14');
    press('j');
    expect(selectedId()).toBe('check-14');
    press('k');
    expect(selectedId()).toBe('check-2');
    press('ArrowUp');
    expect(selectedId()).toBe('check-3');
    press('k');
    expect(selectedId()).toBe('check-3');
  });

  it('shows the configured check host as a lane with its slots, even before a check runs there', () => {
    seed([passed], { check_host: { destination: 'sambl@51.15.1.2', base_dir: '/srv/sambl', slots: 2, enabled: true }, max_heavy_jobs: 1 });
    render(<PlanChecks runId="run-1" />);
    const lanes = [...host.querySelectorAll('.check-lane')];
    expect(lanes.map((lane) => [lane.getAttribute('data-place'), lane.querySelector('.check-lane-name')?.textContent, lane.querySelector('.check-lane-facts')?.textContent ?? null])).toEqual([
      ['local', 'This PC', '1 heavy slot'],
      ['host', 'sambl@51.15.1.2', '2 slots'],
    ]);
    expect(lanes[1].querySelector('.check-lane-empty')?.textContent).toBe('No check here yet');
    // The workspace turned the host off: no lane for it.
    act(() => usePool.setState({ workspaceCheckHosts: { 'root:c:/repo': { enabled: false } } }));
    expect(host.querySelectorAll('.check-lane')).toHaveLength(1);
  });

  it('shows where a check ran: on the check host, or why it ran here', async () => {
    const remote = check('check-10', {
      status: 'pass', duration_ms: 60_000, remote: { host: 'sambl@51.15.1.2' },
      results: [
        { index: 0, status: 'pass', duration_ms: 20 },
        { index: 1, status: 'pass', duration_ms: 40_000, host: 'sambl@51.15.1.2' },
        { index: 2, status: 'pass', duration_ms: 19_000, host: 'sambl@51.15.1.2' },
      ],
    });
    const fellBack = check('check-11', {
      status: 'pass', duration_ms: 90_000,
      remote: { host: 'sambl@51.15.1.2', fallback: 'sambl@51.15.1.2 still booting after 5 min: ran here' },
      results: [{ index: 0, status: 'pass', duration_ms: 20 }, { index: 1, status: 'pass', duration_ms: 50_000 }, { index: 2, status: 'pass', duration_ms: 30_000 }],
    });
    const runningRemote = check('check-12', { remote: { host: 'sambl@51.15.1.2' } });
    seed([passed, remote, fellBack, runningRemote]);
    vi.mocked(postCmd).mockResolvedValue({ text: '', start: 0, end: 0, size: 0, running: true });
    render(<PlanChecks runId="run-1" />);
    await flush();

    // The host's lane holds what ran there; the one that fell back sits with this PC's checks.
    const laneRows = (place: string) => [...host.querySelectorAll(`.check-lane[data-place="${place}"] .check-row-head`)].map((row) => row.getAttribute('data-check'));
    expect(laneRows('local')).toEqual(['check-11', 'check-2']);
    expect(laneRows('host')).toEqual(['check-12', 'check-10']);
    expect(host.querySelector('.check-lane[data-place="host"] .check-lane-facts')?.textContent).toBe('1 running');
    // The running one is selected: its detail says where it runs.
    expect(host.querySelector('.check-running .check-remote')?.textContent).toBe('on sambl@51.15.1.2');

    const select = (id: string) => click(host.querySelector(`.check-row-head[data-check="${id}"]`)!);
    select('check-11');
    const detail = () => host.querySelector('.check-detail')!;
    expect(detail().querySelector('.check-remote')?.textContent).toBe('sambl@51.15.1.2 still booting after 5 min: ran here');
    expect(detail().querySelector('.check-remote')?.hasAttribute('data-fallback')).toBe(true);
    expect(detail().querySelectorAll('.check-step-host')).toHaveLength(0);
    // The steps that ran there say so; the merge ran here.
    select('check-10');
    expect(detail().querySelector('.check-remote')?.textContent).toBe('on sambl@51.15.1.2');
    expect(detail().querySelector('.check-remote')?.hasAttribute('data-fallback')).toBe(false);
    expect([...detail().querySelectorAll('.check-steps li')].map((step) => step.querySelector('.check-step-host')?.textContent ?? null))
      .toEqual([null, 'on sambl@51.15.1.2', 'on sambl@51.15.1.2']);
    select('check-2');
    expect(detail().querySelector('.check-remote')).toBeNull();
  });

  it('names a fallback reason without its own "ran here"', () => {
    seed([check('check-13', { status: 'fail', duration_ms: 1_000, remote: { host: 'sambl@box', fallback: 'the host key changed' } })]);
    render(<PlanChecks runId="run-1" />);
    expect(host.querySelector('.check-detail .check-remote')?.textContent).toBe('ran here: the host key changed');
  });

  it('collapses', () => {
    seed([passed]);
    render(<PlanChecks runId="run-1" />);
    click(host.querySelector('.checks > .attempt-head')!);
    expect(host.querySelector('.checks-body')).toBeNull();
  });
});

describe('after-landing attention', () => {
  it('asks where the fix stage goes and proposes it there', async () => {
    seed([]);
    usePool.setState({
      attention: [{
        id: 'after-landing-check:run-1', runId: 'run-1', kind: 'after-landing-check', checkId: 'check-7',
        label: 'Checks after landing Plan run-1 failed: check-7 fail. Nothing was reverted. Fix it in this plan or in a new plan?',
      }],
    });
    usePool.setState({ needsOpen: true });
    render(<NeedsDrawer />);
    const row = host.querySelector('.need-card[data-attention-kind="after-landing-check"]')!;
    expect(buttons(row).map((button) => button.textContent)).toEqual(['Fix in this plan', 'Fix in a new plan', 'Open plan']);
    click(byText('Fix in a new plan', row));
    await flush();
    expect(calls()).toContainEqual({ kind: 'check-propose-fix', check_id: 'check-7', target: 'new-plan' });
    click(byText('Fix in this plan', row));
    await flush();
    expect(calls()).toContainEqual({ kind: 'check-propose-fix', check_id: 'check-7', target: 'this-plan' });
  });
});
