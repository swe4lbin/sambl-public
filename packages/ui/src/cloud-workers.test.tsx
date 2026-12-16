// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { StepView } from './StepView';
import { StepComposer } from './StepComposer';
import { StepDetailModal } from './StepDetail';
import { CLOUD_STATE_LABEL, cloudBranches, cloudRepoBranches, cloudState, githubBranchUrl, parseDenyPaths, sessionChecksLogUrl } from './cloud-model';
import { usePool } from './store';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS } from './runs-model';
import { fetchSnapshot, postCmd } from './daemon';
import type { Brief, CloudAttempt, Snapshot, StageAttempt, WorkspaceCloudWorkers } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));

/*
 * Cloud workers, build stage 6 (docs/adr/009-cloud-workers.md): the cloud
 * attempt card the step view shows instead of a terminal, the Local/Cloud
 * chip of the step forms (only where cloud workers are on). The settings
 * are tested in cloud-workers-settings.test.tsx (private build only).
 */

const WS = 'root:c:/repo';
const ago = (minutes: number) => String(Date.now() - minutes * 60_000);
const CLOUD: CloudAttempt = {
  repo: '', origin: 'https://github.com/o/r.git', branch: 'sambl/cloud/run-1/att-c', result_branch: 'sambl/cloud/run-1/att-c-result',
  status_branch: 'sambl/cloud/run-1/att-c-status', brief_commit: 'b'.repeat(40), base_commit: 'a'.repeat(40), pushed_at: ago(9),
  start_begun_at: ago(9), started_at: ago(8), session: 'session_01abc', url: 'https://claude.ai/code/session_01abc',
  status_note: 'progress 40%', status_at: ago(2),
};
const attempt = (patch: Partial<StageAttempt>): StageAttempt => ({ id: 'att-c', number: 1, run_id: 'run-1', stage_id: 'stage-cloud', status: 'running', started_at: ago(9), cloud: CLOUD, ...patch });

function snapshot(attempts: StageAttempt[], cloud?: WorkspaceCloudWorkers, globalOn = false, briefs: Brief[] = []): Snapshot {
  return {
    cursor: 1,
    runs: [{ id: 'run-1', title: 'Plan', status: 'running', root: 'C:/repo', archived: false,
      pipeline: { stages: ['stage-cloud'] }, settings: { ...DEFAULT_PLAN_SETTINGS } }],
    workspaces: [],
    workspace_settings: cloud ? [{ workspace_id: WS, cloud_workers: cloud }] : [],
    stages: [{ id: 'stage-cloud', kind: 'implementor', title: 'Cloud step', status: attempts[0]?.status === 'failed' ? 'failed' : 'running', accepted: true,
      done_items: 0, total_items: 0, progress: 0, gate: false, proposed_by: 'human', runs_on: 'cloud' }],
    agents: [], panes: [], attention: [], artifacts: [], messages: [], briefs,
    attempts,
    settings: { ...DEFAULT_GLOBAL_SETTINGS, cloud_workers: { enabled: globalOn, max_parallel: 2, poll_seconds: 60 } },
  };
}

let host: HTMLDivElement;
let root: Root;
const render = (node: React.ReactNode) => act(() => root.render(node));
const load = (snap: Snapshot) => act(() => { usePool.getState().applySnapshot(snap); usePool.setState({ conn: 'live', runId: 'run-1' }); });
const card = () => host.querySelector<HTMLElement>('.sv-cloud-card');
const click = async (element: Element | undefined | null) => {
  expect(element).toBeTruthy();
  await act(async () => { element!.dispatchEvent(new MouseEvent('click', { bubbles: true })); await Promise.resolve(); await Promise.resolve(); });
};
const step = () => <StepView runId="run-1" stageId="stage-cloud" paneId={null} onMove={() => {}} onClose={() => {}} />;

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  window.localStorage.clear();
  window.matchMedia = vi.fn().mockImplementation((query: string) => ({ matches: false, media: query, addEventListener: () => undefined, removeEventListener: () => undefined }));
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  vi.mocked(fetchSnapshot).mockReset().mockImplementation(() => new Promise(() => {}));
  usePool.setState({ runId: null, conn: 'boot', snapshotCursor: -1, stageStatusErrors: {}, briefs: [], workspaceCloudWorkers: {} });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('cloud attempt state', () => {
  it('reads the attempt, its start and its intake', () => {
    expect(cloudState(attempt({}))).toBe('running');
    expect(cloudState(attempt({}), true)).toBe('asking');
    expect(cloudState(attempt({ status: 'created', cloud: { ...CLOUD, start_begun_at: null, started_at: null } }))).toBe('pushed');
    expect(cloudState(attempt({ status: 'created', cloud: { ...CLOUD, started_at: null } }))).toBe('starting');
    expect(cloudState(attempt({ status: 'created', cloud: { ...CLOUD, start_held: 'usage limit reached' } }))).toBe('held');
    const intake = (phase: 'landing' | 'checking' | 'returned' | 'checks-failed') => attempt({ cloud: { ...CLOUD, intake: { round: 1, phase, summary: 's' } } });
    expect(cloudState(intake('checks-failed'), true)).toBe('checks-failed');
    expect(cloudState(intake('landing'), true)).toBe('landing');
    expect(cloudState(intake('checking'))).toBe('checking');
    expect(cloudState(intake('returned'))).toBe('returned');
    expect(cloudState(intake('returned'), true)).toBe('asking');
    expect(cloudState(attempt({ status: 'succeeded' }))).toBe('done');
    expect(cloudState(attempt({ status: 'failed' }))).toBe('failed');
    expect(cloudState(attempt({ status: 'cancelled' }))).toBe('cancelled');
  });

  it('lists every branch left on GitHub once, with its page', () => {
    const rebased = { ...CLOUD, intake: { round: 2, phase: 'returned' as const, summary: 's', rebases: [{ branch: 'sambl/cloud/run-1/att-c-base2', brief_commit: 'c', base_commit: 'd', pushed_at: '1' }] } };
    expect(cloudBranches(rebased)).toEqual(['sambl/cloud/run-1/att-c', 'sambl/cloud/run-1/att-c-result', 'sambl/cloud/run-1/att-c-status', 'sambl/cloud/run-1/att-c-base2']);
    expect(githubBranchUrl('https://github.com/o/r.git', 'sambl/cloud/x')).toBe('https://github.com/o/r/tree/sambl/cloud/x');
    expect(githubBranchUrl('git@github.com:o/r.git', 'b')).toBe('https://github.com/o/r/tree/b');
    expect(githubBranchUrl('C:/fake/origin.git', 'b')).toBeUndefined();
    expect(parseDenyPaths(' a.yml\n\n*.secret\r\na.yml\nprivate/ ')).toEqual(['a.yml', '*.secret', 'private/']);
  });
});

describe('cloud attempt card', () => {
  it('shows a running session instead of a terminal: link, state, last status and branches', async () => {
    const rebases = [{ branch: 'sambl/cloud/run-1/att-c-base2', brief_commit: 'c', base_commit: 'd', pushed_at: '1' }];
    load(snapshot([attempt({ cloud: { ...CLOUD, intake: { round: 2, phase: 'returned', summary: 's', returned: 'the intake check failed', rebases } } })]));
    render(step());
    const shown = card()!;
    expect(shown).not.toBeNull();
    expect(host.querySelector('.sv-term-body')).toBeNull();
    expect(shown.dataset.cloudState).toBe('returned');
    expect(shown.querySelector('.sv-cloud-state')?.textContent).toBe(`${CLOUD_STATE_LABEL.returned} · round 2`);
    expect(shown.querySelector('[data-cloud-session-link]')?.getAttribute('href')).toBe('https://claude.ai/code/session_01abc');
    expect(shown.querySelector('[data-cloud-note]')?.textContent).toContain('progress 40%');
    expect(shown.textContent).toContain('Sent back: the intake check failed');
    const branches = [...shown.querySelectorAll<HTMLElement>('[data-cloud-branch]')];
    expect(branches.map((item) => item.dataset.cloudBranch)).toEqual(['sambl/cloud/run-1/att-c', 'sambl/cloud/run-1/att-c-result', 'sambl/cloud/run-1/att-c-status', 'sambl/cloud/run-1/att-c-base2']);
    expect(branches[1].querySelector('a')?.getAttribute('href')).toBe('https://github.com/o/r/tree/sambl/cloud/run-1/att-c-result');
    expect(shown.textContent).toContain('Sambl never deletes them');
    // A running session offers neither Run locally nor Start again.
    expect(shown.querySelector('[data-cloud-action]')).toBeNull();
  });

  it('says a session asked a question while its brief is open', () => {
    const question: Brief = {
      id: 'brief-q', run_id: 'run-1', stage_id: 'stage-cloud', attempt_id: 'att-c', from: 'stage-cloud', to: 'orchestrator', urgency: 'soon',
      title: 'Which table?', answer_spec: 'text', status: 'open', created_at: ago(1), updated_at: ago(1),
    };
    load(snapshot([attempt({})], undefined, false, [question]));
    render(step());
    expect(card()!.dataset.cloudState).toBe('asking');
  });

  it('offers Start in the cloud again and Run locally on a start held by a usage limit', async () => {
    load(snapshot([attempt({ status: 'created', cloud: { ...CLOUD, started_at: null, session: null, url: null, status_note: null, start_held: 'cloud start failed: usage limit reached' } })]));
    render(step());
    const shown = card()!;
    expect(shown.dataset.cloudState).toBe('held');
    expect(shown.querySelector('[data-cloud-held]')?.textContent).toBe('cloud start failed: usage limit reached');
    expect(shown.textContent).toContain('Session not confirmed yet');
    await click(shown.querySelector('[data-cloud-action="start-again"]'));
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', { kind: 'cloud-start-retry', attempt_id: 'att-c' });
    await click(shown.querySelector('[data-cloud-action="run-locally"]'));
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', { kind: 'stage-run-locally', run_id: 'run-1', stage_id: 'stage-cloud' });
  });

  it('offers Run locally on a failed cloud attempt and on a held cloud step, and shows a refusal', async () => {
    load(snapshot([attempt({ status: 'failed', exit_reason: 'cloud start failed: Error: boom' })]));
    render(step());
    expect(card()!.dataset.cloudState).toBe('failed');
    expect(card()!.querySelector('[data-cloud-action="start-again"]')).toBeNull();
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('stage is running'));
    await click(card()!.querySelector('[data-cloud-action="run-locally"]'));
    expect(card()!.querySelector('[role="alert"]')?.textContent).toBe('stage is running');

    const HELD = 'Waiting for cloud: waiting for a free cloud slot (2 of 2 cloud sessions run)';
    load(snapshot([{ id: 'att-h', number: 1, run_id: 'run-1', stage_id: 'stage-cloud', status: 'created', exit_reason: HELD }]));
    render(step());
    expect(card()!.dataset.cloudState).toBe('waiting');
    expect(card()!.textContent).toContain(HELD);
    expect(card()!.querySelector('[data-cloud-branch]')).toBeNull();
    await click(card()!.querySelector('[data-cloud-action="run-locally"]'));
    expect(postCmd).toHaveBeenLastCalledWith('http://daemon.test', { kind: 'stage-run-locally', run_id: 'run-1', stage_id: 'stage-cloud' });
  });

  it("shows the session's own checks as self-reported, per command, with the log on GitHub", () => {
    const session_checks = {
      state: 'passed' as const, commit: 'c'.repeat(40), log: 'checks.log',
      commands: [
        { command: 'cargo fmt --all -- --check', exit_code: 0, duration_ms: 4000 },
        { command: 'npm test', repo: 'acme-web', exit_code: 0, duration_ms: 150_000 },
      ],
    };
    load(snapshot([attempt({ cloud: { ...CLOUD, intake: { round: 1, phase: 'checking', summary: 's', session_checks } } })]));
    render(step());
    const checks = card()!.querySelector<HTMLElement>('[data-session-checks]')!;
    expect(checks.dataset.sessionChecks).toBe('passed');
    expect(checks.textContent).toContain('Checks run in the cloud session (self-reported): passed');
    const lines = [...checks.querySelectorAll('li')].map((line) => line.textContent);
    expect(lines).toEqual(['cargo fmt --all -- --check: passed, 4 s', 'npm test in acme-web: passed, 3 min']);
    expect(checks.querySelector('[data-session-checks-log]')?.getAttribute('href')).toBe(`https://github.com/o/r/blob/${'c'.repeat(40)}/checks.log`);
    expect(checks.textContent).toContain('Advisory only');
    // Landed and checking: no Run locally.
    expect(card()!.querySelector('[data-cloud-action]')).toBeNull();
  });

  it('holds a result whose session checks failed: the failing command, not run when missing, and Run locally', async () => {
    const failed = {
      state: 'failed' as const, commit: 'c'.repeat(40), log: 'checks.log',
      commands: [{ command: 'cargo test -p acme-api', exit_code: 101, duration_ms: 80_000 }],
    };
    load(snapshot([attempt({ cloud: { ...CLOUD, intake: { round: 1, phase: 'checks-failed', summary: 's', session_checks: failed } } })]));
    render(step());
    const shown = card()!;
    expect(shown.dataset.cloudState).toBe('checks-failed');
    expect(shown.querySelector('.sv-cloud-state')?.textContent).toBe(CLOUD_STATE_LABEL['checks-failed']);
    expect(shown.querySelector('[data-session-check]')?.textContent).toBe('cargo test -p acme-api: failed, exit 101, 80 s');
    await click(shown.querySelector('[data-cloud-action="run-locally"]'));
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', { kind: 'stage-run-locally', run_id: 'run-1', stage_id: 'stage-cloud' });

    const notRun = { state: 'not-run' as const, commit: 'c'.repeat(40), note: 'no checks.json in its done commit' };
    load(snapshot([attempt({ cloud: { ...CLOUD, origin: 'C:/fake/origin.git', intake: { round: 1, phase: 'checking', summary: 's', session_checks: notRun } } })]));
    render(step());
    const checks = card()!.querySelector<HTMLElement>('[data-session-checks]')!;
    expect(checks.textContent).toContain('(self-reported): not run · no checks.json in its done commit');
    expect(checks.querySelector('li')).toBeNull();
    expect(checks.querySelector('[data-session-checks-log]')).toBeNull();
    expect(sessionChecksLogUrl('C:/fake/origin.git', { commit: 'c', log: 'checks.log' })).toBeUndefined();
    expect(sessionChecksLogUrl('git@github.com:o/r.git', { commit: 'c', log: null })).toBeUndefined();
  });

  it('leaves a local step its terminal', () => {
    load(snapshot([{ id: 'att-l', number: 1, run_id: 'run-1', stage_id: 'stage-cloud', status: 'created', exit_reason: 'Waiting for a free worker slot (max workers 1)' }]));
    render(step());
    expect(card()).toBeNull();
    expect(host.querySelector('.sv-term')).not.toBeNull();
  });
});

/*
 * A multi-repo cloud stage (ADR-009 amendment 2026-12, A8 stage 6): the
 * session starts in acme-web and attaches acme-api with add_repo, which
 * waits for the user's tap on claude.ai (the daemon's repo approval brief).
 */
const MULTI: CloudAttempt = {
  ...CLOUD, repo: 'acme-web', origin: 'https://github.com/o/acme-web.git',
  repos: [
    { repo: 'acme-web', origin: 'https://github.com/o/acme-web.git', brief_commit: 'b'.repeat(40), base_commit: 'a'.repeat(40), pushed_at: ago(9),
      stray_branches: ['claude/work-x1y2'] },
    { repo: 'acme-api', origin: 'https://github.com/o/acme-api.git', brief_commit: 'c'.repeat(40), base_commit: 'd'.repeat(40), pushed_at: ago(9) },
  ],
};
const repoApproval = (patch: Partial<Brief> = {}): Brief => ({
  id: 'brief-repos', run_id: 'run-1', stage_id: 'stage-cloud', attempt_id: 'att-c', from: 'daemon', kind: 'approval', to: 'user', urgency: 'blocking',
  title: "Approve o/acme-api for the cloud step 'Cloud step' on claude.ai?", answer_spec: 'action', status: 'open', created_at: ago(1), updated_at: ago(1),
  actions: [
    { id: 'approved-on-claude', label: 'Approved on claude.ai', recommended: true },
    { id: 'run-locally', label: 'Run locally', command: { kind: 'stage-run-locally', run_id: 'run-1', stage_id: 'stage-cloud' } },
  ],
  ...patch,
});

describe('multi-repo cloud attempt', () => {
  it('lists each repo with its own branches: the status branch only in the primary, -result unless unchanged', () => {
    const [web, api] = cloudRepoBranches(MULTI);
    expect(web).toEqual({ repo: 'acme-web', origin: 'https://github.com/o/acme-web.git', primary: true,
      branches: ['sambl/cloud/run-1/att-c', 'sambl/cloud/run-1/att-c-result', 'sambl/cloud/run-1/att-c-status'], stray: ['claude/work-x1y2'] });
    expect(api.primary).toBe(false);
    expect(api.branches).toEqual(['sambl/cloud/run-1/att-c', 'sambl/cloud/run-1/att-c-result']);
    // After the intake: a repo with no result commit was unchanged (no -result); a conflict round's base branch is per repo.
    const rebases = [{ branch: 'sambl/cloud/run-1/att-c-base2', brief_commit: 'e', base_commit: 'f', pushed_at: '1' }];
    const taken = { ...MULTI, intake: { round: 2, phase: 'returned' as const, summary: 's' },
      repos: [{ ...MULTI.repos![0], result_commit: '1'.repeat(40) }, { ...MULTI.repos![1], rebases }] };
    expect(cloudRepoBranches(taken).map((entry) => entry.branches)).toEqual([
      ['sambl/cloud/run-1/att-c', 'sambl/cloud/run-1/att-c-result', 'sambl/cloud/run-1/att-c-status'],
      ['sambl/cloud/run-1/att-c', 'sambl/cloud/run-1/att-c-base2'],
    ]);
    // A single-repo attempt is one entry, its stray branches the attempt's own.
    expect(cloudRepoBranches({ ...CLOUD, stray_branches: ['claude/a'] })).toEqual([
      { repo: '', origin: CLOUD.origin, primary: true, branches: cloudBranches(CLOUD), stray: ['claude/a'] },
    ]);
    expect(cloudState(attempt({ cloud: MULTI }), true, true)).toBe('approval');
  });

  it('shows each repo, the stray claude/ branch, the session and the approval it waits for, and answers it', async () => {
    load(snapshot([attempt({ cloud: MULTI })], undefined, false, [repoApproval()]));
    render(step());
    const shown = card()!;
    expect(shown.dataset.cloudState).toBe('approval');
    expect(shown.querySelector('.sv-cloud-state')?.textContent).toBe(CLOUD_STATE_LABEL.approval);
    expect(shown.querySelector('[data-cloud-session-link]')?.getAttribute('href')).toBe('https://claude.ai/code/session_01abc');
    expect(shown.querySelector('[data-cloud-note]')?.textContent).toContain('progress 40%');
    const wait = shown.querySelector<HTMLElement>('[data-cloud-approval]')!;
    expect(wait.dataset.cloudApproval).toBe('brief-repos');
    expect(wait.textContent).toContain('Waiting for your approval on claude.ai: acme-api.');
    expect(wait.textContent).toContain('allow add_repo for each repo: one tap per repo');
    expect(wait.querySelector('[data-cloud-approval-link]')?.getAttribute('href')).toBe('https://claude.ai/code/session_01abc');
    const repos = [...shown.querySelectorAll<HTMLElement>('[data-cloud-repo]')];
    expect(repos.map((repo) => repo.dataset.cloudRepo)).toEqual(['acme-web', 'acme-api']);
    expect(repos[0].textContent).toContain('the session starts and reports here');
    const branchesOf = (repo: HTMLElement) => [...repo.querySelectorAll<HTMLElement>('[data-cloud-branch]')].map((item) => item.dataset.cloudBranch);
    expect(branchesOf(repos[0])).toEqual(['sambl/cloud/run-1/att-c', 'sambl/cloud/run-1/att-c-result', 'sambl/cloud/run-1/att-c-status', 'claude/work-x1y2']);
    expect(branchesOf(repos[1])).toEqual(['sambl/cloud/run-1/att-c', 'sambl/cloud/run-1/att-c-result']);
    const stray = repos[0].querySelector<HTMLElement>('[data-cloud-stray]')!;
    expect(stray.textContent).toContain('pushed by the session, not landed');
    expect(stray.querySelector('a')?.getAttribute('href')).toBe('https://github.com/o/acme-web/tree/claude/work-x1y2');
    expect(repos[1].querySelector('a')?.getAttribute('href')).toBe('https://github.com/o/acme-api/tree/sambl/cloud/run-1/att-c');
    await click(wait.querySelector('[data-cloud-action="approved"]'));
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', { kind: 'brief-answer', brief_id: 'brief-repos', answer: { action: 'approved-on-claude' } });
  });

  it('runs the step locally through the approval brief, and drops the wait once it is answered', async () => {
    load(snapshot([attempt({ cloud: MULTI })], undefined, false, [repoApproval()]));
    render(step());
    await click(card()!.querySelector('[data-cloud-action="approval-run-locally"]'));
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', { kind: 'brief-answer', brief_id: 'brief-repos', answer: { action: 'run-locally' } });
    load(snapshot([attempt({ cloud: MULTI })], undefined, false, [repoApproval({ status: 'answered', answer: { action: 'approved-on-claude' } })]));
    render(step());
    expect(card()!.dataset.cloudState).toBe('running');
    expect(card()!.querySelector('[data-cloud-approval]')).toBeNull();
  });
});

describe('Local/Cloud chip of the step forms', () => {
  const composer = () => <StepComposer onClose={() => {}} hint="" />;
  const picker = () => host.querySelector<HTMLButtonElement>('[data-runs-on-picker]');
  const type = (input: HTMLInputElement | HTMLTextAreaElement, value: string) => act(() => {
    const setter = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), 'value')!.set!;
    setter.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });

  it('is not offered while cloud workers are off; a new step then sends no runs_on', async () => {
    load(snapshot([]));
    render(composer());
    expect(picker()).toBeNull();
    type(host.querySelector<HTMLInputElement>('input[aria-label="Step title"]')!, 'Plain step');
    await act(async () => { host.querySelector('form')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })); await Promise.resolve(); });
    const sent = vi.mocked(postCmd).mock.calls.map(([, params]) => params as Record<string, unknown>).find((params) => params.kind === 'plan-add-stage')!;
    expect(sent.title).toBe('Plain step');
    expect('runs_on' in sent).toBe(false);
  });

  it('adds a cloud step where the workspace turned cloud workers on', async () => {
    load(snapshot([], { enabled: true }));
    render(composer());
    expect(picker()?.textContent).toBe('Local');
    await click(picker());
    expect(picker()?.dataset.runsOn).toBe('cloud');
    expect(picker()?.getAttribute('aria-label')).toBe('Runs on: Cloud. Switch to Local');
    type(host.querySelector<HTMLInputElement>('input[aria-label="Step title"]')!, 'Docs in the cloud');
    await act(async () => { host.querySelector('form')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })); await Promise.resolve(); });
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', expect.objectContaining({ kind: 'plan-add-stage', title: 'Docs in the cloud', runs_on: 'cloud' }));
    // The machine's switch counts too, unless the workspace turned it off.
    load(snapshot([], undefined, true));
    render(composer());
    expect(picker()).not.toBeNull();
    load(snapshot([], { enabled: false }, true));
    render(composer());
    expect(picker()).toBeNull();
  });

  it('edits where a queued step runs, sending runs_on only when it changes', async () => {
    const snap = snapshot([], { enabled: true });
    snap.stages[0] = { ...snap.stages[0], status: 'queued' };
    load(snap);
    const stage = usePool.getState().stages[0];
    const modal = () => <StepDetailModal stage={stage} index={0} tone="" statusWord="Queued" assigned="" setups={[]} actions={[]} agent={null}
      onOpenAgent={() => {}} editing onCancelEdit={() => {}} onSave={(fields) => usePool.getState().stageEdit(stage.id, fields)} onClose={() => {}} />;
    render(modal());
    const chip = () => document.querySelector<HTMLButtonElement>('[data-step-dialog] [data-runs-on-picker]');
    expect(chip()?.dataset.runsOn).toBe('cloud');
    const save = async () => act(async () => { document.querySelector('[data-step-dialog] form')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })); await Promise.resolve(); });
    await save();
    const edits = () => vi.mocked(postCmd).mock.calls.map(([, params]) => params as Record<string, unknown>).filter((params) => params.kind === 'plan-edit-stage');
    expect(edits()).toHaveLength(1);
    expect('runs_on' in edits()[0]).toBe(false);
    await click(chip());
    expect(chip()?.dataset.runsOn).toBe('local');
    await save();
    expect(edits()[1]).toEqual(expect.objectContaining({ run_id: 'run-1', stage_id: 'stage-cloud', runs_on: 'local' }));
    // Off for the workspace: the form offers no choice.
    act(() => root.unmount());
    root = createRoot(host);
    load(snapshot([], { enabled: false }));
    render(modal());
    expect(chip()).toBeNull();
  });

  it('stays offered and enabled for a multi-repo step', async () => {
    const snap = snapshot([], { enabled: true });
    snap.stages[0] = { ...snap.stages[0], status: 'queued', repos: ['acme-api', 'acme-web'], cloud_primary: 'acme-web' };
    load(snap);
    const stage = usePool.getState().stages[0];
    render(<StepDetailModal stage={stage} index={0} tone="" statusWord="Queued" assigned="" setups={[]} actions={[]} agent={null}
      onOpenAgent={() => {}} editing onCancelEdit={() => {}} onSave={(fields) => usePool.getState().stageEdit(stage.id, fields)} onClose={() => {}} />);
    const chip = document.querySelector<HTMLButtonElement>('[data-step-dialog] [data-runs-on-picker]')!;
    expect(chip.dataset.runsOn).toBe('cloud');
    expect(chip.disabled).toBe(false);
    expect(chip.title).toContain('one per repo of the step');
  });
});
