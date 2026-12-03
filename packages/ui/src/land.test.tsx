// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
// @ts-expect-error Node types are intentionally absent from the browser bundle.
import { readFileSync } from 'node:fs';
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(() => Promise.reject(new Error('no snapshot'))),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: vi.fn(),
}));
vi.mock('./PaneView', () => ({ PaneView: ({ id }: { id: string }) => <div data-terminal-pane={id} /> }));

import { postCmd } from './daemon';
import { NeedsDrawer } from './NeedsDrawer';
import { LandButton, LandDialog, PlanBranchLine } from './LandControl';
import { OrchView } from './OrchView';
import { PlanSettingsPanel } from './PlanSettingsPanel';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';
import { loadTerminals } from './terminals-lazy';
import { DEFAULT_PLAN_SETTINGS, type RunSummary } from './runs-model';
import { aheadBehindLabel, branchStatuses, landDisabledReason, landExpectations, previewBlocking, type LandingPreview } from './landing';
import type { Stage } from './pipeline-model';
import type { PlanRepoBranch, StageAttempt } from './wire/snapshot';

const branch: PlanRepoBranch = { repo: '', base_branch: 'main', plan_branch: 'sambl/plan/run-1', worktree: 'C:/wt/plan', forked_from: 'base0' };
const preview = (patch: Partial<LandingPreview['repos'][number]> = {}): LandingPreview => ({
  run_id: 'run-1',
  confirmation: 'Landing is local; nothing is pushed.',
  repos: [{
    repo: '', base_branch: 'main', plan_branch: 'sambl/plan/run-1', base_sha: 'base1', plan_sha: 'plan9',
    commits: [{ sha: 'c3aaaaaaaa', subject: 'Third' }, { sha: 'c2bbbbbbbb', subject: 'Second' }, { sha: 'c1cccccccc', subject: 'First' }],
    files: ['src/a.ts'], blocking: [], push_triggers: [], pending_migrations: [], warnings: [],
    ...patch,
  }],
});
const step = (id: string, patch: Partial<Stage> = {}): Stage => ({ id, kind: 'implementor', title: `Step ${id}`, spec: '', status: 'done', done: 1, total: 1, owner: '', accepted: true, ...patch });
const plan = (patch: Partial<RunSummary> = {}): RunSummary => ({ id: 'run-1', title: 'Checkout', root: 'C:/repo', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS }, branches: [branch], baseBranches: [], ...patch });
const running: StageAttempt = { id: 'att-1', number: 1, run_id: 'run-1', stage_id: 'a', status: 'running' };

let nextPreview: LandingPreview;
let host: HTMLDivElement;
let root: Root;
const sent = () => vi.mocked(postCmd).mock.calls.map(([, params]) => params as Record<string, unknown>);
const byText = (label: string) => [...document.querySelectorAll<HTMLButtonElement>('button')].find((b) => b.textContent?.trim() === label);
const click = (element: Element | null | undefined) => {
  if (!element) throw new Error('missing element');
  act(() => { element.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
};
const flush = async () => { for (let i = 0; i < 5; i += 1) await act(async () => { await Promise.resolve(); }); };
const render = (node: React.ReactNode) => act(() => root.render(node));

beforeAll(() => loadTerminals());

beforeEach(() => {
  nextPreview = preview();
  vi.mocked(postCmd).mockReset();
  vi.mocked(postCmd).mockImplementation(async (_base, params) => {
    const kind = (params as { kind: string }).kind;
    if (kind === 'run-land-preview') return { result: nextPreview };
    return { result: { seqs: [1] } };
  });
  usePool.setState({
    core: new PanePoolCore(), handles: {}, paneMeta: {}, agents: [], messages: [], attempts: [], closedPanes: [],
    runs: [plan()], runStages: { 'run-1': [step('a'), step('b')] }, stages: [step('a'), step('b')], runId: 'run-1', view: 'orch', conn: 'live',
    orchestratorPaneId: null, orchestratorSpawnPending: false, orchestratorSpawnError: null, attention: [],
    landPreviews: {}, landDialogRunId: null, landPending: {}, landErrors: {}, baseBranchErrors: {}, planSettingsErrors: {},
    resolutionPending: {}, resolutionErrors: {}, resolutionStages: {}, focusStageId: null,
    ensureOrchestrator: () => {},
  });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => { act(() => root.unmount()); host.remove(); });

describe('landing model', () => {
  const complete = { done: 2, total: 2, needsApproval: 0, failed: 0, blocked: 0 };
  it('says why Land is unavailable, most basic reason first', () => {
    expect(landDisabledReason({ conn: 'offline', branches: 1, activeAttempts: 0, plan: complete })).toMatch(/Connect to the daemon/);
    expect(landDisabledReason({ conn: 'live', branches: 0, activeAttempts: 0, plan: complete })).toMatch(/no plan branch yet/);
    expect(landDisabledReason({ conn: 'live', branches: 1, activeAttempts: 2, plan: complete })).toBe('2 attempts are running; land once they finish, or pause the plan and stop them');
    expect(landDisabledReason({ conn: 'live', branches: 1, activeAttempts: 0, plan: { ...complete, done: 1 } })).toBe('The plan is not complete: 1 of 2 steps done');
    expect(landDisabledReason({ conn: 'live', branches: 1, activeAttempts: 0, plan: { ...complete, needsApproval: 1 } })).toMatch(/1 proposed step waits for approval/);
    expect(landDisabledReason({ conn: 'live', branches: 1, activeAttempts: 0, plan: complete })).toBeNull();
  });

  it('counts ahead from the preview and flags a base that moved since the fork or the last landing', () => {
    expect(branchStatuses([branch])[0].ahead).toBeUndefined();
    const [moved] = branchStatuses([branch], preview());
    expect(aheadBehindLabel(moved)).toBe('3 ahead · behind');
    const [same] = branchStatuses([branch], preview({ base_sha: 'base0' }));
    expect(aheadBehindLabel(same)).toBe('3 ahead');
    const [landed] = branchStatuses([{ ...branch, landed: { from: 'base0', to: 'base1', at: '1' } }], preview({ commits: [] }));
    expect(aheadBehindLabel(landed)).toBe('landed');
  });

  it('sends every repo’s previewed SHAs and names repos in multi-repo blocking reasons', () => {
    const multi: LandingPreview = { ...preview(), repos: [
      { ...preview().repos[0], repo: 'api', blocking: ['base checkout is dirty'] },
      { ...preview().repos[0], repo: 'web', base_sha: 'b2', plan_sha: 'p2', commits: [], blocking: ['nothing to land'] },
    ] };
    expect(landExpectations(multi)).toEqual([{ repo: 'api', base_sha: 'base1', plan_sha: 'plan9' }, { repo: 'web', base_sha: 'b2', plan_sha: 'p2' }]);
    expect(previewBlocking(multi)).toEqual(['api: base checkout is dirty']);
  });

  it('refuses a landing while a repo could not be previewed, naming it first', () => {
    const partial: LandingPreview = { ...preview(), repos: [{ ...preview().repos[0], repo: 'web' }], failed: [
      { repo: 'acme-web', error: 'repo acme-web: the landing preview did not finish within 120 s; it was still listing the worktrees.' },
      { repo: 'capacitor-igloohome', error: 'plan branch sambl/plan/run-1 is missing in capacitor-igloohome' },
    ] };
    expect(previewBlocking(partial)).toEqual([
      'repo acme-web: the landing preview did not finish within 120 s; it was still listing the worktrees.',
      'capacitor-igloohome: plan branch sambl/plan/run-1 is missing in capacitor-igloohome',
    ]);
  });
});

describe('Land action', () => {
  it('is enabled for a complete plan with no running attempts and opens the dialog', () => {
    render(<LandButton runId="run-1" title="Checkout" />);
    const button = host.querySelector<HTMLButtonElement>('.land-btn')!;
    expect(button.getAttribute('aria-disabled')).toBeNull();
    expect(host.querySelector('.land-why')).toBeNull();
    click(button);
    expect(usePool.getState().landDialogRunId).toBe('run-1');
  });

  it('is disabled with a reason while attempts run, and stays keyboard-focusable', () => {
    usePool.setState({ attempts: [running] });
    render(<LandButton runId="run-1" title="Checkout" />);
    const button = host.querySelector<HTMLButtonElement>('.land-btn')!;
    expect(button.getAttribute('aria-disabled')).toBe('true');
    expect(button.disabled).toBe(false);
    const why = document.getElementById(button.getAttribute('aria-describedby')!);
    expect(why?.textContent).toBe('1 attempt is running; land once it finishes, or pause the plan and stop it');
    act(() => button.focus());
    expect(document.activeElement).toBe(button);
    click(button);
    expect(usePool.getState().landDialogRunId).toBeNull();
  });

  it('is disabled with a reason while the plan is not complete', () => {
    usePool.setState({ runStages: { 'run-1': [step('a'), step('b', { status: 'queued', done: 0 })] }, stages: [step('a'), step('b', { status: 'queued', done: 0 })] });
    render(<LandButton runId="run-1" title="Checkout" />);
    const button = host.querySelector<HTMLButtonElement>('.land-btn')!;
    expect(button.getAttribute('aria-disabled')).toBe('true');
    expect(host.querySelector('.land-why')?.textContent).toBe('The plan is not complete: 1 of 2 steps done');
  });

  it('is disabled when the preview shows nothing to land', () => {
    render(<LandButton runId="run-1" title="Checkout" preview={preview({ commits: [], blocking: ['sambl/plan/run-1 has no commits that are not on main; nothing to land'] })} />);
    expect(host.querySelector('.land-why')?.textContent).toMatch(/nothing to land/);
  });
});

describe('Land confirm dialog', () => {
  it('fetches a fresh preview, lists the base branch and commit count, and lands with the previewed SHAs', async () => {
    usePool.setState({ landDialogRunId: 'run-1' });
    render(<LandDialog />);
    expect(document.querySelector('.land-body')?.textContent).toContain('Checking what landing would do');
    await flush();
    expect(sent()).toContainEqual({ kind: 'run-land-preview', run_id: 'run-1' });
    const dialog = document.querySelector('[role="dialog"]')!;
    expect(dialog.textContent).toContain('Adds 3 commits to main.');
    expect(dialog.querySelector('.land-route')?.textContent).toContain('sambl/plan/run-1→main3 commits');
    expect([...dialog.querySelectorAll('.land-commits li')].map((li) => li.textContent)).toEqual(['c3aaaaa Third', 'c2bbbbb Second', 'c1ccccc First']);
    // Focus starts on Cancel, not on the destructive action.
    expect(document.activeElement?.textContent).toBe('Cancel');

    click(byText('Land 3 commits'));
    await flush();
    expect(sent()).toContainEqual({ kind: 'run-land', run_id: 'run-1', expect: [{ repo: '', base_sha: 'base1', plan_sha: 'plan9' }] });
    expect(usePool.getState().landDialogRunId).toBeNull();
  });

  it('refuses to land while the preview reports blocking reasons', async () => {
    nextPreview = preview({ blocking: ['main is checked out at C:/repo with uncommitted changes'] });
    usePool.setState({ landDialogRunId: 'run-1' });
    render(<LandDialog />);
    await flush();
    expect(document.querySelector('.land-blocking')?.textContent).toContain('uncommitted changes');
    expect(byText('Land 3 commits')?.disabled).toBe(true);
    expect(sent().some((params) => params.kind === 'run-land')).toBe(false);
  });

  it('keeps the dialog open with the refusal when landing fails', async () => {
    vi.mocked(postCmd).mockImplementation(async (_base, params) => {
      if ((params as { kind: string }).kind === 'run-land-preview') return { result: nextPreview };
      throw new Error('Landing Checkout into main conflicts in src/a.ts. Nothing was changed');
    });
    usePool.setState({ landDialogRunId: 'run-1' });
    render(<LandDialog />);
    await flush();
    click(byText('Land 3 commits'));
    await flush();
    expect(usePool.getState().landDialogRunId).toBe('run-1');
    expect(document.querySelector('.land-dialog [role="alert"]')?.textContent).toContain('Not landed: Landing Checkout into main conflicts in src/a.ts');
  });

  it('warns when the plan tip moved past its latest passing verification, and still lands', async () => {
    nextPreview = preview({ verification: { check_id: 'check-4', verified_sha: 'f00dfeed1234', commits_since: 2 } });
    usePool.setState({ landDialogRunId: 'run-1' });
    render(<LandDialog />);
    await flush();
    const warning = document.querySelector('.land-dialog .land-unverified')!;
    expect(warning.textContent).toBe('The final verification is behind: verified at f00dfee, 2 commits since. Landing still works, but ships them unverified.');
    expect(document.querySelector('.land-refusal')).toBeNull();
    click(byText('Land 3 commits'));
    await flush();
    expect(sent()).toContainEqual({ kind: 'run-land', run_id: 'run-1', expect: [{ repo: '', base_sha: 'base1', plan_sha: 'plan9' }] });
  });

  it('shows no verification warning when the tip is what was verified', async () => {
    nextPreview = preview({ verification: { check_id: 'check-4', verified_sha: 'plan9', commits_since: 0 } });
    usePool.setState({ landDialogRunId: 'run-1' });
    render(<LandDialog />);
    await flush();
    expect(document.querySelector('.land-dialog')?.textContent).toContain('Adds 3 commits');
    expect(document.querySelector('.land-unverified')).toBeNull();
  });

  it('refuses to land while the Verify plan checks run', async () => {
    nextPreview = preview({ blocking: ['plan run-1: the Verify plan checks are running (check-7); land once they pass, or stop them with `sambl check cancel --check check-7`'] });
    usePool.setState({ landDialogRunId: 'run-1' });
    render(<LandDialog />);
    await flush();
    expect(document.querySelector('[aria-label="Why the plan cannot land"]')?.textContent).toContain('Verify plan checks are running (check-7)');
    expect(byText('Land 3 commits')?.disabled).toBe(true);
  });

  it('shows why it cannot land while attempts run, even with a clean preview', async () => {
    usePool.setState({ landDialogRunId: 'run-1', attempts: [running] });
    render(<LandDialog />);
    await flush();
    const refusal = document.querySelector('.land-refusal')!;
    expect(refusal.textContent).toMatch(/1 attempt is running/);
    const land = byText('Land 3 commits')!;
    expect(land.disabled).toBe(true);
    expect(land.getAttribute('aria-describedby')).toBe(refusal.id);
  });
});

describe('plan branch status', () => {
  it('shows the base and ahead/behind as one chip in the plan header, the branch name behind it', async () => {
    render(<OrchView />);
    await flush();
    const chip = host.querySelector('.orch-head summary.orch-branch')!;
    expect(chip.querySelector('.orch-branch-base')?.textContent).toBe('into main');
    expect(chip.querySelector('.orch-branch-diff')?.textContent).toBe('3 ahead · behind');
    // The long branch name is detail: it opens from the chip.
    expect(chip.querySelector('.orch-branch-name')).toBeNull();
    const details = chip.closest('details')!;
    expect(details.open).toBe(false);
    expect(details.querySelector('.orch-branch-pop .orch-branch-name')?.textContent).toBe('sambl/plan/run-1');
    expect(host.querySelector('.orch-title-row .land-btn')).not.toBeNull();
  });

  it('shows ahead/behind on the collapsed plan rail', async () => {
    window.localStorage.setItem('sambl:plan-panel:collapsed', 'true');
    try {
      render(<OrchView />);
      await flush();
      expect(host.querySelector('.plan-rail-branch')?.textContent).toBe('+3 behind');
      expect(host.querySelector('.plan-rail-button')?.getAttribute('title')).toContain('sambl/plan/run-1 into main · 3 ahead · behind');
    } finally {
      window.localStorage.removeItem('sambl:plan-panel:collapsed');
    }
  });

  it('shows nothing for a plan without a plan branch, and asks the daemon nothing', () => {
    usePool.setState({ runs: [plan({ branches: [] })] });
    render(<PlanBranchLine runId="run-1" />);
    expect(host.querySelector('.orch-branch')).toBeNull();
    expect(sent()).toEqual([]);
  });
});

describe('landing conflicts in the attention strip', () => {
  const conflict = { id: 'landing-conflict-run-1', kind: 'landing-conflict', runId: 'run-1', label: 'Landing Checkout into main conflicts in src/a.ts. Nothing was changed; merge main into sambl/plan/run-1 in C:/wt/plan and resolve, then land again.' };

  it('renders the conflict with Land again, not a lease Resolve, and reopens the Land dialog', () => {
    usePool.setState({ attention: [conflict], view: 'home' });
    { usePool.setState({ needsOpen: true }); render(<NeedsDrawer />); };
    const row = host.querySelector('.need-card[data-attention-kind="landing-conflict"]')!;
    expect(row.querySelector('.need-title')?.textContent).toContain('conflicts in src/a.ts');
    expect([...row.querySelectorAll('button')].map((b) => b.textContent)).toEqual(['Land again', 'Add resolution stage', 'Open plan']);
    click(byText('Land again'));
    expect(usePool.getState()).toMatchObject({ landDialogRunId: 'run-1', view: 'orch' });
    expect(sent().some((params) => params.kind === 'lease-release')).toBe(false);
  });

  it('keeps the conflict kind from the snapshot', () => {
    usePool.getState().applySnapshot({
      stages: [], panes: [], agents: [], messages: [], artifacts: [], attempts: [], cursor: 9,
      runs: [{ id: 'run-1', title: 'Checkout', status: 'running', pipeline: { stages: [] }, root: 'C:/repo', branches: [branch] }],
      attention: [{ id: conflict.id, label: conflict.label, run_id: 'run-1', kind: 'landing-conflict' }],
    });
    expect(usePool.getState().attention).toEqual([{ id: conflict.id, label: conflict.label, runId: 'run-1', kind: 'landing-conflict' }]);
    expect(usePool.getState().runs[0].branches).toEqual([branch]);
  });

  it('keeps the resolution stage of the conflict from the snapshot', () => {
    usePool.getState().applySnapshot({
      stages: [], panes: [], agents: [], messages: [], artifacts: [], attempts: [], cursor: 9,
      runs: [{ id: 'run-1', title: 'Checkout', status: 'running', pipeline: { stages: [] }, root: 'C:/repo', branches: [branch] }],
      attention: [{ id: conflict.id, label: conflict.label, run_id: 'run-1', kind: 'landing-conflict', stage_id: 'fix' }],
    });
    expect(usePool.getState().attention).toEqual([{ id: conflict.id, label: conflict.label, runId: 'run-1', kind: 'landing-conflict', stageId: 'fix' }]);
  });
});

describe('resolution stage for a landing conflict', () => {
  const conflict = { id: 'landing-conflict-run-1', kind: 'landing-conflict', runId: 'run-1', label: 'Landing Checkout into main conflicts in src/a.ts.' };
  const fixTitle = 'Resolve landing conflict: main into sambl/plan/run-1';
  const withFix = (status: Stage['status']) => {
    const stages = [step('a'), step('fix', { title: fixTitle, status })];
    return { stages, runStages: { 'run-1': stages } };
  };
  const add = () => byText('Add resolution stage') ?? byText('Adding…') ?? byText('Stage added');

  it('adds the stage in one click, busy until the daemon answers, then links to it', async () => {
    let answer!: (value: unknown) => void;
    vi.mocked(postCmd).mockImplementation((_base, params) => (params as { kind: string }).kind === 'run-add-resolution-stage'
      ? new Promise((resolve) => { answer = resolve; })
      : Promise.resolve({ result: { seqs: [1] } }));
    usePool.setState({ attention: [conflict] });
    { usePool.setState({ needsOpen: true }); render(<NeedsDrawer />); };
    expect(add()?.disabled).toBe(false);
    expect(byText('View stage')).toBeUndefined();
    click(add());
    expect(sent()).toContainEqual({ kind: 'run-add-resolution-stage', run_id: 'run-1' });
    expect(add()).toMatchObject({ textContent: 'Adding…', disabled: true });
    expect(add()?.getAttribute('aria-busy')).toBe('true');
    click(add());
    expect(sent().filter((params) => params.kind === 'run-add-resolution-stage')).toHaveLength(1);

    await act(async () => { answer({ result: { seqs: [2], stage_id: 'fix', created: true } }); });
    await flush();
    expect(add()).toMatchObject({ textContent: 'Add resolution stage', disabled: false });
    expect(add()?.hasAttribute('aria-busy')).toBe(false);
    click(byText('View stage'));
    expect(usePool.getState()).toMatchObject({ runId: 'run-1', view: 'orch', focusStageId: 'fix' });
  });

  it('waits while the linked stage is unfinished and opens it', () => {
    usePool.setState({ attention: [{ ...conflict, stageId: 'fix' }], view: 'home', ...withFix('queued') });
    { usePool.setState({ needsOpen: true }); render(<NeedsDrawer />); };
    expect(add()).toMatchObject({ textContent: 'Stage added', disabled: true });
    expect(add()?.title).toContain(fixTitle);
    const view = byText('View stage')!;
    expect(view.title).toBe(`Open ${fixTitle}`);
    act(() => usePool.setState(withFix('running')));
    expect(add()?.disabled).toBe(true);
    act(() => usePool.setState(withFix('done')));
    expect(add()).toMatchObject({ textContent: 'Add resolution stage', disabled: false });
    click(byText('View stage'));
    expect(usePool.getState()).toMatchObject({ runId: 'run-1', view: 'orch', focusStageId: 'fix' });
    expect(sent()).toEqual([]);
  });

  it('names the repo of a multi-repo conflict', () => {
    usePool.setState({ attention: [{ ...conflict, id: 'landing-conflict-run-1-api', repo: 'api' }] });
    { usePool.setState({ needsOpen: true }); render(<NeedsDrawer />); };
    click(add());
    expect(sent()).toContainEqual({ kind: 'run-add-resolution-stage', run_id: 'run-1', repo: 'api' });
  });

  it('shows a refusal and lets the user try again', async () => {
    vi.mocked(postCmd).mockImplementation(async () => { throw new Error('plan is archived'); });
    usePool.setState({ attention: [conflict] });
    { usePool.setState({ needsOpen: true }); render(<NeedsDrawer />); };
    click(add());
    await flush();
    expect(host.querySelector('.need-card [role="alert"]')?.textContent).toBe('Not added: plan is archived');
    expect(add()?.disabled).toBe(false);
    expect(byText('View stage')).toBeUndefined();
  });

  it('is unavailable without the daemon', () => {
    usePool.setState({ attention: [conflict], conn: 'offline' });
    { usePool.setState({ needsOpen: true }); render(<NeedsDrawer />); };
    expect(add()?.disabled).toBe(true);
    expect(byText('Land again')?.disabled).toBe(false);
  });
});

describe('base branch in plan settings', () => {
  it('chooses the base before the plan branch exists with RunSetBaseBranch', async () => {
    usePool.setState({
      runs: [plan({ branches: [] })],
      attention: [{ id: 'base-branch-run-1', kind: 'base-branch', runId: 'run-1', label: 'Choose a base', baseCandidates: [{ branch: 'main', recommended: true }, { branch: 'release', remote_only: true }] }],
    });
    render(<PlanSettingsPanel run={usePool.getState().runs[0]} onClose={() => {}} />);
    await flush();
    const field = [...host.querySelectorAll('.ps-field')].find((el) => el.querySelector('.ps-name')?.textContent === 'Base branch')!;
    // The branch list could not be loaded here, so the offered candidates stand in.
    click(field.querySelector('.bp-trigger'));
    await flush();
    click([...field.querySelectorAll('[role="option"]')].find((option) => option.querySelector('code')?.textContent === 'release'));
    expect(sent()).toContainEqual({ kind: 'run-set-base-branch', run_id: 'run-1', repo: '', base_branch: 'release', create_local: true });

    click(field.querySelector('.bp-trigger'));
    await flush();
    const filter = field.querySelector<HTMLInputElement>('.bp-filter')!;
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(filter, 'develop');
      filter.dispatchEvent(new Event('input', { bubbles: true }));
    });
    act(() => { filter.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); });
    expect(sent()).toContainEqual({ kind: 'run-set-base-branch', run_id: 'run-1', repo: '', base_branch: 'develop' });
  });

  it('shows the base as fixed once the plan branch exists', () => {
    render(<PlanSettingsPanel run={usePool.getState().runs[0]} onClose={() => {}} />);
    const field = [...host.querySelectorAll('.ps-field')].find((el) => el.querySelector('.ps-name')?.textContent === 'Base branch')!;
    expect(field.querySelector('.ps-value')?.textContent).toBe('main');
    expect(field.querySelector('input')).toBeNull();
    expect(field.querySelector('.ps-help')?.textContent).toContain('Fixed when sambl/plan/run-1 was created');
  });

  it('offers one base per repo in a multi-repo workspace', () => {
    usePool.setState({ runs: [plan({ branches: [], workspaceRepos: ['api', 'web'] })] });
    render(<PlanSettingsPanel run={usePool.getState().runs[0]} onClose={() => {}} />);
    expect([...host.querySelectorAll('.ps-name')].map((el) => el.textContent).filter((name) => name?.startsWith('Base'))).toEqual(['Base branch · api', 'Base branch · web']);
  });
});

describe('keyboard focus on the new controls', () => {
  const css = ['app.css', 'plan-view.css', 'tokens.css'].map((file) => readFileSync(`src/${file}`, 'utf8') as string).join('\n');
  it('never removes the focus ring from Land, the dialog or the base-branch controls', () => {
    for (const selector of ['.land-btn', '.land-dialog', '.land-body', '.bp-trigger', '.bp-opt', '.bp-pop', '.orch-branch', '.plan-rail-branch']) {
      const rules = css.split('}').filter((rule) => rule.split('{')[0].includes(selector));
      for (const rule of rules) expect(rule, selector).not.toMatch(/outline:\s*(0|none)/);
    }
    expect(css).toMatch(/:focus-visible \{ outline: 1px solid var\(--focus\)/);
    // The reason for an unavailable Land shows on keyboard focus, not only on hover.
    expect(css).toContain('.land-btn:focus-visible + .land-why');
  });
});
