// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { StepView } from './StepView';
import { StepComposer } from './StepComposer';
import { StepDetailModal } from './StepDetail';
import { CloudWorkersSettings, WorkspaceCloudSettings } from './CloudWorkers';
import { CLOUD_STATE_LABEL, cloudBranches, cloudState, githubBranchUrl, parseDenyPaths, pushApproval } from './cloud-model';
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
 * chip of the step forms (only where cloud workers are on), and the
 * settings: the machine's switch and caps, a workspace's switch, push
 * approval (with Ask again) and extra secret paths.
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
const buttonOf = (scope: ParentNode, label: string) => [...scope.querySelectorAll('button')].find((button) => button.textContent === label);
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
    const intake = (phase: 'landing' | 'checking' | 'returned') => attempt({ cloud: { ...CLOUD, intake: { round: 1, phase, summary: 's' } } });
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

  it('leaves a local step its terminal', () => {
    load(snapshot([{ id: 'att-l', number: 1, run_id: 'run-1', stage_id: 'stage-cloud', status: 'created', exit_reason: 'Waiting for a free worker slot (max workers 1)' }]));
    render(step());
    expect(card()).toBeNull();
    expect(host.querySelector('.sv-term')).not.toBeNull();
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
});

describe('cloud worker settings', () => {
  const approvalBrief = (id: string, patch: Partial<Brief>): Brief => ({
    id, run_id: 'run-1', from: 'daemon', kind: 'approval', to: 'user', urgency: 'soon', title: 'Let Sambl push?', answer_spec: 'action',
    status: 'open', created_at: ago(30), updated_at: ago(30),
    actions: [
      { id: 'allow', label: 'Allow pushes', command: { kind: 'cloud-push-approve', workspace_id: WS, repo: '', origin: 'https://github.com/o/r.git' } },
      { id: 'not-now', label: 'Not now' },
    ],
    ...patch,
  });

  it('reads the push approval: not asked, waiting, declined (until Ask again), approved', () => {
    expect(pushApproval(WS, undefined, []).state).toBe('not-asked');
    expect(pushApproval(WS, undefined, [approvalBrief('b1', {})])).toEqual({ state: 'waiting', briefId: 'b1' });
    const declined = approvalBrief('b1', { status: 'answered', answer: { action: 'not-now' }, updated_at: ago(20) });
    expect(pushApproval(WS, undefined, [declined]).state).toBe('declined');
    expect(pushApproval(WS, undefined, [approvalBrief('b2', { status: 'dismissed', dismissed_at: ago(20) })]).state).toBe('declined');
    // Asked again after it: forgotten; another workspace's brief never counts.
    expect(pushApproval(WS, { push_asked_again_at: ago(10) }, [declined]).state).toBe('not-asked');
    expect(pushApproval('root:d:/other', undefined, [declined]).state).toBe('not-asked');
    expect(pushApproval(WS, { push_approved: { origin: 'https://github.com/o/r.git', approved_at: ago(5) } }, [declined]).state).toBe('approved');
  });

  it('shows the workspace state, asks again after Not now and saves the deny paths', async () => {
    const declined = approvalBrief('brief-a', { status: 'answered', answer: { action: 'not-now' }, updated_at: ago(20) });
    load(snapshot([], { enabled: true, deny_paths: ['config/prod.yml'] }, false, [declined]));
    render(<WorkspaceCloudSettings workspaceId={WS} live />);
    const approval = host.querySelector<HTMLElement>('[data-push-approval]')!;
    expect(approval.dataset.pushApproval).toBe('declined');
    expect(approval.textContent).toContain('you said Not now');
    expect(host.textContent).toContain('https://github.com/apps/claude');
    expect(host.querySelector<HTMLSelectElement>('select')!.value).toBe('on');
    await click(host.querySelector('[data-cloud-action="ask-again"]'));
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', { kind: 'cloud-push-ask-again', workspace_id: WS });

    const area = host.querySelector<HTMLTextAreaElement>('textarea')!;
    expect(area.value).toBe('config/prod.yml');
    const save = buttonOf(host, 'Save paths')!;
    expect(save.disabled).toBe(true);
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!;
      setter.call(area, 'config/prod.yml\n*.secret\n\n');
      area.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(save.disabled).toBe(false);
    await act(async () => { host.querySelector('form.cloud-deny')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })); await Promise.resolve(); });
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', { kind: 'workspace-set-cloud-deny-paths', workspace_id: WS, deny_paths: ['config/prod.yml', '*.secret'] });

    await act(async () => {
      const select = host.querySelector<HTMLSelectElement>('select')!;
      select.value = 'follow';
      select.dispatchEvent(new Event('change', { bubbles: true }));
      await Promise.resolve();
    });
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', { kind: 'workspace-set-cloud-workers', workspace_id: WS, enabled: null });
  });

  it('shows an approved origin and a waiting brief without Ask again', () => {
    load(snapshot([], { push_approved: { origin: 'https://github.com/o/r.git', approved_at: ago(5) } }));
    render(<WorkspaceCloudSettings workspaceId={WS} live />);
    expect(host.querySelector<HTMLElement>('[data-push-approval]')!.dataset.pushApproval).toBe('approved');
    expect(host.querySelector('[data-push-approval]')!.textContent).toContain('https://github.com/o/r.git');
    load(snapshot([], { enabled: true }, false, [approvalBrief('brief-w', {})]));
    render(<WorkspaceCloudSettings workspaceId={WS} live />);
    expect(host.querySelector<HTMLElement>('[data-push-approval]')!.dataset.pushApproval).toBe('waiting');
    expect(host.querySelector('[data-cloud-action="ask-again"]')).toBeNull();
  });

  it('turns cloud workers on for the machine with the cap and poll interval kept', async () => {
    load(snapshot([]));
    render(<CloudWorkersSettings live demo={false} />);
    const toggle = host.querySelector<HTMLButtonElement>('[role="switch"]')!;
    expect(toggle.getAttribute('aria-checked')).toBe('false');
    await click(toggle);
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', expect.objectContaining({
      kind: 'settings-set', settings: expect.objectContaining({ cloud_workers: { enabled: true, max_parallel: 2, poll_seconds: 60 } }),
    }));
    await act(async () => {
      const select = host.querySelector<HTMLSelectElement>('select[aria-label="Cloud sessions at once"]')!;
      select.value = '1';
      select.dispatchEvent(new Event('change', { bubbles: true }));
      await Promise.resolve();
    });
    expect(postCmd).toHaveBeenLastCalledWith('http://daemon.test', expect.objectContaining({
      settings: expect.objectContaining({ cloud_workers: { enabled: false, max_parallel: 1, poll_seconds: 60 } }),
    }));
  });
});
