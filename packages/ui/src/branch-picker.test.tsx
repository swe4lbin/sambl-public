// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(() => Promise.reject(new Error('no snapshot'))),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: vi.fn(),
}));

import { postCmd } from './daemon';
import { BranchPicker, type BranchChoice } from './BranchPicker';
import { branchSections, deployState, suggestedBranch, UNCHECKED_HINT, type BranchInfo, type BranchListing, type RepoBranchList } from './branch-model';
import { CreateWorkspace } from './CreateWorkspace';
import { SettingsModal } from './SettingsModal';
import { PlanSettingsPanel } from './PlanSettingsPanel';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS, type RunSummary } from './runs-model';

const DEPLOY = { class: 'deploy' as const, file: '.github/workflows/deploy.yml', name: 'Deploy', evidence: '.github/workflows/deploy.yml:4: branches: [main]' };
const info = (name: string, committed: string, patch: Partial<BranchInfo> = {}): BranchInfo => ({ name, sha: `${name}-sha`, committed_at: committed, ...patch });
/** In the daemon's order: sambl last, recommended first, local before remote-only. */
const BRANCHES: BranchInfo[] = [
  info('develop', '2026-09-20T10:00:00Z', { recommended: true, deploy_triggers: [] }),
  info('main', '2026-09-26T10:00:00Z', { checked_out: true, origin_head: true, deploy_triggers: [DEPLOY], warning: 'a push of main runs .github/workflows/deploy.yml (deploy; .github/workflows/deploy.yml:4: branches: [main])' }),
  info('feature/old', '2026-08-01T10:00:00Z'),
  info('feature/new', '2026-09-25T10:00:00Z'),
  info('release/2.3', '2026-09-10T10:00:00Z', { remote_only: true }),
  info('sambl/plan/run-1', '2026-09-26T12:00:00Z', { sambl_owned: true }),
  info('sambl/run-1/attempt-2', '2026-09-26T11:00:00Z', { sambl_owned: true }),
];
const repoList = (repo: string, branches: BranchInfo[] = BRANCHES, patch: Partial<RepoBranchList> = {}): RepoBranchList => ({
  repo, path: `C:/w/${repo}`, checked_out: 'main', origin_head: 'main', branches, ...patch,
});

let host: HTMLDivElement;
let root: Root;
const sent = () => vi.mocked(postCmd).mock.calls.map(([, params]) => params as Record<string, unknown>);
const click = (element: Element | null | undefined) => {
  if (!element) throw new Error('missing element');
  act(() => { element.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
};
const key = (target: Element | null, name: string) => {
  if (!target) throw new Error('missing key target');
  const event = new KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true });
  act(() => { target.dispatchEvent(event); });
  return event;
};
const type = (input: HTMLInputElement, value: string) => act(() => {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value);
  input.dispatchEvent(new Event('input', { bubbles: true }));
});
const flush = async () => { for (let i = 0; i < 5; i += 1) await act(async () => { await Promise.resolve(); }); };
const wait = (ms: number) => act(async () => { await new Promise((resolve) => setTimeout(resolve, ms)); });
const options = (scope: ParentNode = host) => [...scope.querySelectorAll<HTMLElement>('[role="option"]')];
const optionNames = (scope: ParentNode = host) => options(scope).map((row) => row.querySelector('code')?.textContent ?? row.querySelector('.bp-name')?.textContent);
const option = (name: string, scope: ParentNode = host) => options(scope).find((row) => row.querySelector('code')?.textContent === name)!;
const filterInput = (scope: ParentNode = host) => scope.querySelector<HTMLInputElement>('.bp-filter')!;
const activeRow = (scope: ParentNode = host) => {
  const id = filterInput(scope).getAttribute('aria-activedescendant');
  return id ? document.getElementById(id) : null;
};

/** Mocks `repo-branches` (by target) and records everything else as accepted. */
function daemonWith(listing: (params: Record<string, unknown>) => BranchListing | Error) {
  vi.mocked(postCmd).mockImplementation(async (_base, params) => {
    const p = params as Record<string, unknown>;
    if (p.kind === 'repo-branches') {
      const result = listing(p);
      if (result instanceof Error) throw result;
      return { result };
    }
    return { result: { seqs: [1] } };
  });
}

beforeEach(() => {
  vi.mocked(postCmd).mockReset().mockResolvedValue({ result: { seqs: [1] } });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('branch ordering and deploy state', () => {
  it('puts recommended first, then local by last commit, then origin-only, then sambl branches', () => {
    const sections = branchSections(BRANCHES);
    expect(sections.map((section) => [section.group, section.branches.map((branch) => branch.name)])).toEqual([
      ['recommended', ['develop']],
      ['local', ['main', 'feature/new', 'feature/old']],
      ['remote', ['release/2.3']],
      ['sambl', ['sambl/plan/run-1', 'sambl/run-1/attempt-2']],
    ]);
  });

  it('tells deploying, deploy-free and unchecked branches apart', () => {
    expect(deployState(BRANCHES[1])).toMatchObject({ kind: 'deploys', headline: 'Deploys on push', evidence: [DEPLOY.evidence] });
    expect(deployState(BRANCHES[0])).toEqual({ kind: 'clear' });
    // Not read by the daemon: never shown as deploy-free.
    expect(deployState(BRANCHES[3])).toEqual({ kind: 'unchecked' });
    expect(deployState({ deploy_triggers: null })).toEqual({ kind: 'unchecked' });
  });

  it('suggests the recommended branch, else the checked-out one', () => {
    expect(suggestedBranch(repoList(''))).toBe('develop');
    const safeMain = { ...BRANCHES[1], deploy_triggers: [], warning: undefined };
    expect(suggestedBranch(repoList('', [safeMain, ...BRANCHES.slice(2)]))).toBe('main');
  });

  it('never falls back to a branch that deploys on push, runs an unknown workflow, or was not checked', () => {
    const notRecommended = BRANCHES.map((branch) => ({ ...branch, recommended: false }));
    // main is checked out but deploys: the newest checked, deploy-free branch instead.
    expect(suggestedBranch(repoList('', notRecommended))).toBe('develop');
    expect(suggestedBranch(repoList('', [BRANCHES[1]]))).toBeNull();
    const unknown = { ...DEPLOY, class: 'unknown' as const };
    expect(suggestedBranch(repoList('', [info('main', '2026-09-26T10:00:00Z', { checked_out: true, deploy_triggers: [unknown] })]))).toBeNull();
    // Unchecked (null or missing) and sambl-owned branches are not preselected either.
    expect(suggestedBranch(repoList('', [info('main', '2026-09-26T10:00:00Z', { checked_out: true, origin_head: true, deploy_triggers: null }), BRANCHES[3], BRANCHES[5]]))).toBeNull();
    expect(suggestedBranch(repoList('', [info('sambl/plan/run-1', '2026-09-26T12:00:00Z', { sambl_owned: true, deploy_triggers: [] })]))).toBeNull();
    // A recommended branch that deploys is not preselected.
    expect(suggestedBranch(repoList('', [{ ...BRANCHES[1], recommended: true }]))).toBeNull();
  });
});

function Harness({ initial = null as string | null, onPick = vi.fn(), defaultOption }: { initial?: string | null; onPick?: (choice: BranchChoice) => void; defaultOption?: { label: string } }) {
  const [value, setValue] = useState<string | null>(initial);
  return <>
    <span id="lbl">Base</span>
    <BranchPicker labelledBy="lbl" branches={BRANCHES} value={value} defaultOption={defaultOption}
      onChange={(choice) => { onPick(choice); setValue(choice.kind === 'branch' ? choice.branch.name : null); }} />
  </>;
}

describe('BranchPicker', () => {
  const trigger = () => host.querySelector<HTMLButtonElement>('.bp-trigger')!;

  it('lists branches in order, marks the checked-out branch and collapses sambl branches', async () => {
    act(() => root.render(<Harness initial="develop" />));
    click(trigger());
    await flush();
    expect(optionNames()).toEqual(['develop', 'main', 'feature/new', 'feature/old', 'release/2.3', 'Show 2 sambl branches']);
    expect([...host.querySelectorAll('.bp-group-label')].map((label) => label.textContent)).toEqual(['Recommended', 'Local', 'Only on origin']);
    expect(option('main').textContent).toContain('checked out');
    expect(option('develop').textContent).not.toContain('checked out');
    expect(option('release/2.3').textContent).toContain('origin only');
    expect(option('develop').hasAttribute('data-current')).toBe(true);
    click(options().at(-1));
    expect(optionNames().slice(-2)).toEqual(['sambl/plan/run-1', 'sambl/run-1/attempt-2']);
  });

  it('filters as you type, including sambl branches, and says when nothing matches', async () => {
    act(() => root.render(<Harness />));
    click(trigger());
    await flush();
    type(filterInput(), 'feat');
    expect(optionNames()).toEqual(['feature/new', 'feature/old']);
    type(filterInput(), 'sambl plan');
    expect(optionNames()).toEqual(['sambl/plan/run-1']);
    type(filterInput(), 'nope');
    expect(options()).toHaveLength(0);
    expect(host.querySelector('.bp-empty')?.textContent).toBe('No branch matches “nope”.');
  });

  it('works with the keyboard: arrows move, Enter picks, Escape closes, typing filters', async () => {
    const onPick = vi.fn();
    const onDocumentKey = vi.fn();
    document.addEventListener('keydown', onDocumentKey);
    act(() => root.render(<Harness initial="develop" onPick={onPick} />));
    act(() => trigger().focus());
    key(trigger(), 'ArrowDown');
    await flush();
    expect(trigger().getAttribute('aria-expanded')).toBe('true');
    expect(document.activeElement).toBe(filterInput());
    expect(activeRow()?.querySelector('code')?.textContent).toBe('develop');
    key(filterInput(), 'ArrowDown');
    key(filterInput(), 'ArrowDown');
    expect(activeRow()?.querySelector('code')?.textContent).toBe('feature/new');
    expect(activeRow()?.getAttribute('aria-selected')).toBe('true');
    key(filterInput(), 'ArrowUp');
    const enter = key(filterInput(), 'Enter');
    expect(enter.defaultPrevented).toBe(true);
    expect(onPick).toHaveBeenLastCalledWith({ kind: 'branch', branch: expect.objectContaining({ name: 'main' }) });
    await flush();
    expect(host.querySelector('.bp-pop')).toBeNull();
    expect(document.activeElement).toBe(trigger());
    expect(trigger().textContent).toContain('main');

    // Escape closes the list only: a dialog around it must not see the key.
    key(trigger(), 'ArrowDown');
    await flush();
    onDocumentKey.mockClear();
    key(filterInput(), 'Escape');
    await flush();
    expect(host.querySelector('.bp-pop')).toBeNull();
    expect(onDocumentKey).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(trigger());
    expect(onPick).toHaveBeenCalledTimes(1);

    // Typing on the closed picker opens it filtered; Enter takes the first match.
    key(trigger(), 'r');
    await flush();
    expect(filterInput().value).toBe('r');
    type(filterInput(), 'rel');
    key(filterInput(), 'Enter');
    expect(onPick).toHaveBeenLastCalledWith({ kind: 'branch', branch: expect.objectContaining({ name: 'release/2.3', remote_only: true }) });
    document.removeEventListener('keydown', onDocumentKey);
  });

  it('shows the deploy warning with its evidence, and a neutral hint for unchecked branches', async () => {
    act(() => root.render(<Harness initial="main" />));
    // The chosen branch keeps its warning under the closed picker.
    expect(host.querySelector('.bp-selected-facts .bp-warning')?.textContent).toBe('Deploys on push: runs .github/workflows/deploy.yml (deploy)');
    expect(host.querySelector('.bp-selected-facts .bp-evidence')?.textContent).toBe(DEPLOY.evidence);
    click(trigger());
    await flush();
    expect(option('main').querySelector('.bp-deploys')?.textContent).toBe('deploys');
    expect(host.querySelector('.bp-detail .bp-evidence')?.textContent).toBe(DEPLOY.evidence);
    // Unchecked: no deploy tag, and no "clear" look; highlighting it says it was not checked.
    expect(option('feature/new').querySelector('.bp-deploys')).toBeNull();
    key(filterInput(), 'ArrowDown');
    expect(activeRow()?.querySelector('code')?.textContent).toBe('feature/new');
    expect(host.querySelector('.bp-detail')?.textContent).toBe(UNCHECKED_HINT);
    // Checked and deploy-free: nothing to say.
    key(filterInput(), 'Home');
    expect(activeRow()?.querySelector('code')?.textContent).toBe('develop');
    expect(host.querySelector('.bp-detail')?.textContent).toBe('');
  });

  it('says an unchecked branch was not checked once it is picked', () => {
    act(() => root.render(<Harness initial="feature/new" />));
    expect(host.querySelector('.bp-selected-facts')?.textContent).toBe(UNCHECKED_HINT);
    expect(host.querySelector('.bp-selected-facts .bp-warning')).toBeNull();
  });

  it('offers the default option first', async () => {
    const onPick = vi.fn();
    act(() => root.render(<Harness initial="main" onPick={onPick} defaultOption={{ label: 'Workspace default (develop)' }} />));
    click(trigger());
    await flush();
    expect(optionNames()[0]).toBe('Workspace default (develop)');
    click(options()[0]);
    expect(onPick).toHaveBeenLastCalledWith({ kind: 'default' });
    expect(trigger().textContent).toContain('Workspace default (develop)');
  });
});

const baseState = (runs: RunSummary[] = []) => usePool.setState({
  core: new PanePoolCore(), runs, runId: runs[0]?.id ?? null, view: 'orch', conn: 'live', attention: [], stages: [], runStages: {},
  agents: [], attempts: [], messages: [], paneMeta: {}, baseBranchErrors: {}, workspaceBases: {}, planSettingsErrors: {},
  globalSettings: DEFAULT_GLOBAL_SETTINGS, workspaceError: null, snapshotCursor: -1, ensureOrchestrator: () => {},
});

describe('create workspace: default base branch', () => {
  const openDialog = async (folder: string) => {
    act(() => root.render(<CreateWorkspace />));
    act(() => usePool.getState().setWorkspace(true));
    const input = host.querySelector<HTMLInputElement>('.wsform-f input')!;
    type(input, folder);
    await wait(400);
    await flush();
  };
  const create = async () => {
    click([...host.querySelectorAll('button')].find((button) => button.textContent === 'Create'));
    await flush();
    return sent().find((params) => params.kind === 'run-create');
  };
  beforeEach(() => baseState());

  it('preselects the recommended branch of a single repo and sends it', async () => {
    daemonWith(() => ({ root: 'C:/w/app', repos: [repoList('')] }));
    await openDialog('C:/w/app');
    expect(sent()).toContainEqual({ kind: 'repo-branches', root: 'C:/w/app' });
    const fields = [...host.querySelectorAll('.wsform-base')];
    expect(fields.map((field) => field.querySelector('span')?.textContent)).toEqual(['Default base branch']);
    expect(fields[0].querySelector('.bp-trigger')?.textContent).toContain('develop');
    expect(await create()).toEqual({ kind: 'run-create', name: 'app', root: 'C:/w/app', base_branches: [{ repo: '', base_branch: 'develop' }] });
  });

  it('shows one field per repo and sends each choice, create_local for an origin-only branch', async () => {
    daemonWith(() => ({ root: 'C:/w/multi', repos: [repoList('api'), repoList('web', BRANCHES.map((branch) => ({ ...branch, recommended: false })))] }));
    await openDialog('C:/w/multi');
    const fields = [...host.querySelectorAll<HTMLElement>('.wsform-base')];
    expect(fields.map((field) => field.querySelector('span')?.textContent)).toEqual(['Default base branch · api', 'Default base branch · web']);
    // No recommendation and main deploys: the deploy-free develop instead.
    expect(fields[1].querySelector('.bp-trigger')?.textContent).toContain('develop');
    click(fields[1].querySelector('.bp-trigger'));
    await flush();
    click(option('release/2.3', fields[1]));
    expect(fields[1].querySelector('.bp-selected-facts')?.textContent).toContain('Creates release/2.3 from origin/release/2.3');
    expect(await create()).toEqual({
      kind: 'run-create', name: 'multi', root: 'C:/w/multi',
      base_branches: [{ repo: 'api', base_branch: 'develop' }, { repo: 'web', base_branch: 'release/2.3', create_local: true }],
    });
  });

  it('preselects nothing when the only branch deploys on push, and sends no base for that repo', async () => {
    daemonWith(() => ({ root: 'C:/w/suite', repos: [repoList('api'), repoList('web', [{ ...BRANCHES[1] }])] }));
    await openDialog('C:/w/suite');
    const web = host.querySelector<HTMLElement>('.wsform-base[data-repo="web"]')!;
    expect(web.querySelector('.bp-trigger')?.textContent).toContain('Choose later');
    expect(web.querySelector('.bp-selected-facts')).toBeNull();
    expect(await create()).toEqual({ kind: 'run-create', name: 'suite', root: 'C:/w/suite', base_branches: [{ repo: 'api', base_branch: 'develop' }] });
  });

  it('sends no base at all when the single repo only has a deploying main', async () => {
    daemonWith(() => ({ root: 'C:/w/web', repos: [repoList('', [{ ...BRANCHES[1] }])] }));
    await openDialog('C:/w/web');
    expect(host.querySelector('.wsform-base .bp-trigger')?.textContent).toContain('Choose later');
    expect(await create()).toEqual({ kind: 'run-create', name: 'web', root: 'C:/w/web' });
  });

  it('preselects develop over a deploying checked-out main', async () => {
    const develop = info('develop', '2026-09-20T10:00:00Z', { deploy_triggers: [] });
    daemonWith(() => ({ root: 'C:/w/web', repos: [repoList('', [{ ...BRANCHES[1] }, develop])] }));
    await openDialog('C:/w/web');
    expect(host.querySelector('.wsform-base .bp-trigger')?.textContent).toContain('develop');
    expect(await create()).toEqual({ kind: 'run-create', name: 'web', root: 'C:/w/web', base_branches: [{ repo: '', base_branch: 'develop' }] });
  });

  it('sends a deploying main when it is picked explicitly, and keeps its warning visible', async () => {
    daemonWith(() => ({ root: 'C:/w/web', repos: [repoList('', [{ ...BRANCHES[1] }])] }));
    await openDialog('C:/w/web');
    const field = host.querySelector<HTMLElement>('.wsform-base')!;
    click(field.querySelector('.bp-trigger'));
    await flush();
    click(option('main', field));
    await flush();
    expect(field.querySelector('.bp-trigger')?.textContent).toContain('main');
    expect(field.querySelector('.bp-selected-facts .bp-warning')?.textContent).toBe('Deploys on push: runs .github/workflows/deploy.yml (deploy)');
    expect(await create()).toEqual({ kind: 'run-create', name: 'web', root: 'C:/w/web', base_branches: [{ repo: '', base_branch: 'main' }] });
  });

  it('still creates when the branches cannot be loaded, and says why', async () => {
    daemonWith(() => new Error('root is not a directory: C:/w/missing'));
    await openDialog('C:/w/missing');
    expect(host.querySelector('.wsform-bases')?.textContent).toContain('Branches could not be loaded: root is not a directory: C:/w/missing');
    expect(host.querySelector('.wsform-bases')?.textContent).toContain('optional');
    expect(host.querySelector('.bp')).toBeNull();
    expect(await create()).toEqual({ kind: 'run-create', name: 'missing', root: 'C:/w/missing' });
  });

  it('sends the Name as the plan title and workspace_name of a new workspace', async () => {
    daemonWith(() => ({ root: 'C:/w/web', repos: [] }));
    await openDialog('C:/w/web');
    const name = host.querySelector<HTMLInputElement>('input[aria-describedby="workspace-name-hint"]')!;
    expect(name.placeholder).toBe('web');
    expect(host.querySelector('#workspace-name-hint')?.textContent).toContain('A folder that is already a workspace keeps its name.');
    type(name, '  Booking UI ');
    expect(await create()).toEqual({ kind: 'run-create', name: 'Booking UI', root: 'C:/w/web', workspace_name: 'Booking UI' });
  });

  it('sends the Name beside the chosen base branch, and nothing extra without a name', async () => {
    daemonWith(() => ({ root: 'C:/w/app', repos: [repoList('')] }));
    await openDialog('C:/w/app');
    const name = host.querySelector<HTMLInputElement>('input[aria-describedby="workspace-name-hint"]')!;
    type(name, 'Booking');
    expect(await create()).toEqual({
      kind: 'run-create', name: 'Booking', root: 'C:/w/app',
      base_branches: [{ repo: '', base_branch: 'develop' }], workspace_name: 'Booking',
    });
    // A blank name leaves the folder name: no workspace_name at all.
    vi.mocked(postCmd).mockClear();
    act(() => root.unmount());
    root = createRoot(host);
    baseState();
    await openDialog('C:/w/app');
    type(host.querySelector<HTMLInputElement>('input[aria-describedby="workspace-name-hint"]')!, '   ');
    expect(await create()).toEqual({ kind: 'run-create', name: 'app', root: 'C:/w/app', base_branches: [{ repo: '', base_branch: 'develop' }] });
  });

  it('hints when the folder holds no Git repository', async () => {
    daemonWith(() => ({ root: 'C:/w/empty', repos: [] }));
    await openDialog('C:/w/empty');
    expect(host.querySelector('.wsform-bases')?.textContent).toContain('No Git repository was found in this folder');
    expect(await create()).toEqual({ kind: 'run-create', name: 'empty', root: 'C:/w/empty' });
  });
});

const plan = (patch: Partial<RunSummary> = {}): RunSummary => ({
  id: 'run-1', title: 'Checkout', root: 'C:/repo', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS }, branches: [], baseBranches: [], ...patch,
});

describe('workspace settings: default base', () => {
  beforeEach(() => baseState([plan()]));

  it('shows the workspace base per repo and changes it with WorkspaceSetBaseBranch', async () => {
    daemonWith(() => ({ root: 'C:/repo', workspace_id: 'root:c:/repo', repos: [repoList('', BRANCHES, { workspace_base: 'develop' })] }));
    act(() => root.render(<SettingsModal />));
    act(() => usePool.getState().setSettingsOpen(true));
    await flush();
    expect(sent()).toContainEqual({ kind: 'repo-branches', workspace_id: 'root:c:/repo' });
    const field = host.querySelector<HTMLElement>('.settings-field[data-repo]')!;
    expect(field.closest('.settings-section')?.querySelector('h3')?.textContent).toBe('repo');
    expect(field.querySelector('.settings-label')?.textContent).toContain('Default base branch');
    expect(field.querySelector('.bp-trigger')?.textContent).toContain('develop');
    click(field.querySelector('.bp-trigger'));
    await flush();
    click(option('main', field));
    await flush();
    expect(sent()).toContainEqual({ kind: 'workspace-set-base-branch', workspace_id: 'root:c:/repo', repo: '', base_branch: 'main' });
    expect(field.querySelector('.ps-saved')?.textContent).toBe('Saved');
    // The next snapshot carries the new base.
    act(() => usePool.setState({ workspaceBases: { 'root:c:/repo': [{ repo: '', base_branch: 'main' }] } }));
    expect(field.querySelector('.bp-trigger')?.textContent).toContain('main');
  });

  it('shows the refusal beside the field', async () => {
    vi.mocked(postCmd).mockImplementation(async (_base, params) => {
      const p = params as Record<string, unknown>;
      if (p.kind === 'repo-branches') return { result: { root: 'C:/repo', repos: [repoList('')] } };
      throw new Error('branch main is checked out elsewhere');
    });
    act(() => root.render(<SettingsModal />));
    act(() => usePool.getState().setSettingsOpen(true));
    await flush();
    const field = host.querySelector<HTMLElement>('.settings-field[data-repo]')!;
    click(field.querySelector('.bp-trigger'));
    await flush();
    click(option('main', field));
    await flush();
    expect(field.querySelector('[role="alert"]')?.textContent).toBe('Not applied: branch main is checked out elsewhere');
  });

  it('keeps workspace bases from the snapshot', () => {
    usePool.getState().applySnapshot({
      stages: [], panes: [], agents: [], messages: [], artifacts: [], attempts: [], attention: [], cursor: 3,
      runs: [{ id: 'run-1', title: 'Checkout', status: 'running', pipeline: { stages: [] }, root: 'C:/repo' }],
      workspace_settings: [{ workspace_id: 'root:c:/repo', base_branches: [{ repo: '', base_branch: 'develop' }] }],
    });
    expect(usePool.getState().workspaceBases).toEqual({ 'root:c:/repo': [{ repo: '', base_branch: 'develop' }] });
  });
});

describe('plan settings: base defaults to the workspace base', () => {
  const baseField = () => [...host.querySelectorAll<HTMLElement>('.ps-field')].find((el) => el.querySelector('.ps-name')?.textContent === 'Base branch')!;

  it('shows Workspace default (<branch>) first and selected when the plan has no base of its own', async () => {
    baseState([plan()]);
    usePool.setState({ workspaceBases: { 'root:c:/repo': [{ repo: '', base_branch: 'develop' }] } });
    daemonWith(() => ({ root: 'C:/repo', repos: [repoList('', BRANCHES, { workspace_base: 'develop' })] }));
    act(() => root.render(<PlanSettingsPanel run={usePool.getState().runs[0]} onClose={() => {}} />));
    await flush();
    expect(sent()).toContainEqual({ kind: 'repo-branches', run_id: 'run-1' });
    const field = baseField();
    expect(field.querySelector('.bp-trigger')?.textContent).toContain('Workspace default (develop)');
    expect(field.querySelector('.ps-help')?.textContent).toBe('Uses the workspace default, develop. Change it in Settings.');
    click(field.querySelector('.bp-trigger'));
    await flush();
    expect(optionNames(field)[0]).toBe('Workspace default (develop)');
    expect(options(field)[0].hasAttribute('data-current')).toBe(true);
    click(option('feature/new', field));
    expect(sent()).toContainEqual({ kind: 'run-set-base-branch', run_id: 'run-1', repo: '', base_branch: 'feature/new' });
  });

  it('names the checked-out branch when the workspace has no base, and a plan base can go back to the default branch', async () => {
    baseState([plan({ baseBranches: [{ repo: '', base_branch: 'feature/new' }] })]);
    daemonWith(() => ({ root: 'C:/repo', repos: [repoList('')] }));
    act(() => root.render(<PlanSettingsPanel run={usePool.getState().runs[0]} onClose={() => {}} />));
    await flush();
    const field = baseField();
    expect(field.querySelector('.bp-trigger')?.textContent).toContain('feature/new');
    click(field.querySelector('.bp-trigger'));
    await flush();
    expect(optionNames(field)[0]).toBe('Workspace default (main)');
    click(options(field)[0]);
    expect(sent()).toContainEqual({ kind: 'run-set-base-branch', run_id: 'run-1', repo: '', base_branch: 'main' });
  });

  it('stays read-only once the plan branch exists and lists no branches', async () => {
    baseState([plan({ branches: [{ repo: '', base_branch: 'develop', plan_branch: 'sambl/plan/run-1', worktree: 'C:/wt', forked_from: 'abc' }] })]);
    act(() => root.render(<PlanSettingsPanel run={usePool.getState().runs[0]} onClose={() => {}} />));
    await flush();
    expect(baseField().querySelector('.ps-value')?.textContent).toBe('develop');
    expect(baseField().querySelector('.bp')).toBeNull();
    expect(sent().some((params) => params.kind === 'repo-branches')).toBe(false);
  });
});
