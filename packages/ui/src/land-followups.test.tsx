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
import { LandButton, LandDialog, PlanBranchLine, railBranchText } from './LandControl';
import { PlanSettingsPanel } from './PlanSettingsPanel';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';
import { loadTerminals } from './terminals-lazy';
import { DEFAULT_PLAN_SETTINGS, type RunSummary } from './runs-model';
import { formatBytes, orderedCandidates, prunablePaths, type AttentionItem } from './attention-model';
import { landCommand, landState, branchStatuses, previewWarnings, type LandingPreview, type RepoLandingPreview } from './landing';
import type { Stage } from './pipeline-model';
import type { PlanRepoBranch } from './wire/snapshot';

const GiB = 1024 ** 3;
const branch = (repo: string, patch: Partial<PlanRepoBranch> = {}): PlanRepoBranch => ({
  repo, base_branch: 'main', plan_branch: 'sambl/plan/run-1', worktree: `C:/wt/plan/${repo}`, forked_from: `${repo}-base0`, ...patch,
});
const repoPreview = (patch: Partial<RepoLandingPreview> = {}): RepoLandingPreview => ({
  repo: '', base_branch: 'main', plan_branch: 'sambl/plan/run-1', base_sha: 'base0', plan_sha: 'plan9',
  commits: [{ sha: 'c2bbbbbbbb', subject: 'Second' }, { sha: 'c1cccccccc', subject: 'First' }],
  files: ['src/a.ts', 'prisma/migrations/20260927_add/migration.sql', 'README.md'],
  blocking: [], push_triggers: [], pending_migrations: [], warnings: [],
  ...patch,
});
const deployPreview = (): LandingPreview => ({
  run_id: 'run-1',
  confirmation: 'Landing is local: main moves to the plan tip in this repository and nothing is pushed.',
  repos: [repoPreview({
    push_triggers: [
      { file: '.github/workflows/ci.yml', name: 'CI', class: 'ci', evidence: '.github/workflows/ci.yml:9: run: pnpm test' },
      { file: '.github/workflows/deploy.yml', name: 'Deploy to production', class: 'deploy', evidence: '.github/workflows/deploy.yml:24: run: vercel deploy --prod' },
    ],
    other_ci: ['vercel.json'],
    pending_migrations: [{ tool: 'prisma', path: 'prisma/migrations/20260927_add/migration.sql' }],
    warnings: [
      '1 new migration (20260927_add); the deploy workflow has no prisma migrate step. Apply them to the target database yourself.',
      'pushing main runs .github/workflows/deploy.yml (deploy); evidence .github/workflows/deploy.yml:24: run: vercel deploy --prod',
    ],
  })],
});
const partialPreview = (): LandingPreview => ({
  run_id: 'run-1',
  partially_landed: true,
  confirmation: 'Landing is local. The plan is partially landed.',
  repos: [
    repoPreview({ repo: 'api', base_sha: 'api-landed', plan_sha: 'api-landed', commits: [], files: [], blocking: ['sambl/plan/run-1 has no commits that are not on main; nothing to land'] }),
    repoPreview({ repo: 'web', base_sha: 'web-base0', plan_sha: 'web-plan', files: ['web/index.ts'] }),
  ],
});

const step = (id: string): Stage => ({ id, kind: 'implementor', title: `Step ${id}`, spec: '', status: 'done', done: 1, total: 1, owner: '', accepted: true });
const plan = (patch: Partial<RunSummary> = {}): RunSummary => ({
  id: 'run-1', title: 'Checkout', root: 'C:\\Repo', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS },
  branches: [branch('')], baseBranches: [], ...patch,
});
const partialBranches = [
  branch('api', { landed: { from: 'api-base0', to: 'api-landed', at: '1' } }),
  branch('web', { forked_from: 'web-base0' }),
];

let nextPreview: LandingPreview;
let host: HTMLDivElement;
let root: Root;
const sent = () => vi.mocked(postCmd).mock.calls.map(([, params]) => params as Record<string, unknown>);
const buttons = (scope: ParentNode = document) => [...scope.querySelectorAll<HTMLButtonElement>('button')];
const byText = (label: string, scope: ParentNode = document) => buttons(scope).find((b) => b.textContent?.trim() === label);
const click = (element: Element | null | undefined) => {
  if (!element) throw new Error('missing element');
  act(() => { element.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
};
const flush = async () => { for (let i = 0; i < 5; i += 1) await act(async () => { await Promise.resolve(); }); };
const render = (node: React.ReactNode) => act(() => root.render(node));

beforeAll(() => loadTerminals());

beforeEach(() => {
  nextPreview = deployPreview();
  vi.mocked(postCmd).mockReset();
  vi.mocked(postCmd).mockImplementation(async (_base, params) => {
    if ((params as { kind: string }).kind === 'run-land-preview') return { result: nextPreview };
    return { result: { seqs: [1] } };
  });
  usePool.setState({
    core: new PanePoolCore(), handles: {}, paneMeta: {}, agents: [], messages: [], attempts: [], closedPanes: [],
    runs: [plan()], runStages: { 'run-1': [step('a')] }, stages: [step('a')], runId: 'run-1', view: 'orch', conn: 'live',
    orchestratorPaneId: null, orchestratorSpawnPending: false, orchestratorSpawnError: null, attention: [],
    landPreviews: {}, landDialogRunId: null, landPending: {}, landErrors: {}, baseBranchErrors: {}, planSettingsErrors: {},
    prunePending: false, pruneError: null, planSettingsOpen: false, attentionDetailId: null,
    ensureOrchestrator: () => {},
  });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => { act(() => root.unmount()); host.remove(); });

describe('Land preview in the confirm dialog', () => {
  it('shows base, counts, the deploy a push would trigger with its evidence, and the unapplied migration', async () => {
    usePool.setState({ landDialogRunId: 'run-1' });
    render(<LandDialog />);
    await flush();
    const dialog = document.querySelector('.land-dialog')!;
    expect(dialog.querySelector('.land-local')?.textContent).toMatch(/^Landing is local: .*nothing is pushed\./);
    expect(dialog.querySelector('.land-route')?.textContent).toContain('→main2 commits · 3 files');

    const triggers = [...dialog.querySelectorAll('.land-trigger')];
    // Deploys first, highlighted, with the workflow line that decided it.
    expect(triggers.map((li) => li.querySelector('.land-trigger-name')?.textContent)).toEqual(['Deploy to production', 'CI']);
    expect(triggers[0].getAttribute('data-deploy')).toBe('true');
    expect(triggers[0].querySelector('.land-trigger-class')?.textContent).toBe('deploys');
    expect(triggers[0].querySelector('.land-evidence')?.textContent).toBe('.github/workflows/deploy.yml:24: run: vercel deploy --prod');
    expect(triggers[1].getAttribute('data-deploy')).toBeNull();
    expect(dialog.textContent).toContain('Also found, not analysed: vercel.json');
    expect(dialog.querySelector('.land-local')?.textContent).toContain('A later push of the base runs the deploys listed below.');

    const migrations = dialog.querySelector('.land-migrations')!;
    expect(migrations.getAttribute('data-unapplied')).toBe('true');
    expect(migrations.querySelector('.land-sub')?.textContent).toBe('1 Prisma migration not applied by any workflow');
    expect(migrations.querySelector('code')?.textContent).toBe('prisma/migrations/20260927_add/migration.sql');
    // The migration warning shows once; the deploy restated as a warning stays with its trigger.
    expect([...migrations.querySelectorAll('.land-warning')].map((p) => p.textContent)).toEqual([
      '1 new migration (20260927_add); the deploy workflow has no prisma migrate step. Apply them to the target database yourself.',
    ]);

    click(byText('Land 2 commits'));
    await flush();
    expect(sent()).toContainEqual({ kind: 'run-land', run_id: 'run-1', expect: [{ repo: '', base_sha: 'base0', plan_sha: 'plan9' }] });
  });

  it('disables Land with the blocking reason beside it', async () => {
    nextPreview = { ...deployPreview(), repos: [repoPreview({ blocking: ['main is checked out in C:/Repo with uncommitted changes; commit or stash them, then land again. Nothing was changed'] })] };
    usePool.setState({ landDialogRunId: 'run-1' });
    render(<LandDialog />);
    await flush();
    expect(document.querySelector('.land-repo .land-blocking')?.textContent).toContain('uncommitted changes');
    const land = byText('Land 2 commits')!;
    expect(land.disabled).toBe(true);
    const refusal = document.getElementById(land.getAttribute('aria-describedby')!);
    expect(refusal?.textContent).toMatch(/^main is checked out in C:\/Repo with uncommitted changes/);
    click(land);
    expect(sent().some((params) => params.kind === 'run-land')).toBe(false);
  });

  it('says a push triggers nothing when no workflow runs', async () => {
    nextPreview = { ...deployPreview(), repos: [repoPreview()] };
    usePool.setState({ landDialogRunId: 'run-1' });
    render(<LandDialog />);
    await flush();
    expect(document.querySelector('.land-trigger')).toBeNull();
    expect(document.querySelector('.land-dialog')?.textContent).toContain('A push of main triggers no GitHub workflow.');
    expect(document.querySelector('.land-local')?.textContent).not.toContain('deploys');
  });

  it('keeps only non-trigger warnings for the migration block', () => {
    expect(previewWarnings({ base_branch: 'main', warnings: ['pushing main runs x.yml (deploy); evidence x', 'other'] })).toEqual(['other']);
  });
});

describe('partially landed multi-repo plans', () => {
  beforeEach(() => {
    nextPreview = partialPreview();
    usePool.setState({ runs: [plan({ branches: partialBranches, workspaceRepos: ['api', 'web'] })] });
  });

  it('shows the partial state and each repo’s status in the header', () => {
    render(<PlanBranchLine runId="run-1" preview={partialPreview()} />);
    expect(host.querySelector('.orch-branch-state')?.textContent).toBe('partially landed · 1 of 2');
    expect(host.querySelector('.orch-branch-repos')?.textContent).toBe('2 repos');
    const rows = [...host.querySelectorAll('.orch-branch-per-repo li')];
    expect(rows.map((li) => li.textContent)).toEqual(['apimain · landed', 'webmain · 2 ahead']);
    expect(rows[0].getAttribute('data-landed')).toBe('true');
  });

  it('shows the partial state on the collapsed rail', () => {
    const rail = railBranchText(partialBranches, partialPreview())!;
    expect(rail.text).toBe('1/2 landed');
    expect(rail.title).toContain('Partially landed');
    expect(rail.title).toContain('web: sambl/plan/run-1 into main · 2 ahead');
  });

  it('knows the partial state from landing records before a preview arrives', () => {
    expect(landState(branchStatuses(partialBranches))).toBe('partial');
    expect(landState(branchStatuses([branch('api')]))).toBe('none');
    expect(landState(branchStatuses([branch('api', { landed: { from: 'a', to: 'b', at: '1' } })]))).toBe('landed');
  });

  it('offers Land for the remaining repos and retries only those', async () => {
    render(<LandButton runId="run-1" title="Checkout" preview={partialPreview()} />);
    const button = host.querySelector<HTMLButtonElement>('.land-btn')!;
    expect(button.textContent).toBe('Land rest');
    expect(button.getAttribute('aria-label')).toBe('Land the remaining repos of Checkout');
    click(button);
    render(<LandDialog />);
    await flush();
    const dialog = document.querySelector('.land-dialog')!;
    expect(dialog.querySelector('.land-partial')?.textContent).toBe('Partially landed: api already landed. Landing again lands only web.');
    const [api, web] = [...dialog.querySelectorAll('.land-repo')];
    expect(api.getAttribute('data-skipped')).toBe('true');
    expect(api.querySelector('.land-count')?.textContent).toBe('landed');
    // The landed repo's "nothing to land" does not block the rest.
    expect(api.querySelector('.land-blocking')).toBeNull();
    expect(web.querySelector('.land-count')?.textContent).toBe('2 commits · 1 file');
    expect(dialog.querySelector('.land-refusal')).toBeNull();

    click(byText('Land remaining 1 repo'));
    await flush();
    expect(sent()).toContainEqual({ kind: 'run-land', run_id: 'run-1', repos: ['web'], expect: [{ repo: 'web', base_sha: 'web-base0', plan_sha: 'web-plan' }] });
  });

  it('knows unchanged repos from the snapshot before a preview arrives', () => {
    const docs = branch('docs', { unchanged: true });
    expect(landState(branchStatuses([partialBranches[0], docs]))).toBe('landed');
    expect(landState(branchStatuses([...partialBranches, docs]))).toBe('partial');
    usePool.setState({ runs: [plan({ branches: [...partialBranches, docs], workspaceRepos: ['api', 'docs', 'web'] })] });
    render(<PlanBranchLine runId="run-1" />);
    expect(host.querySelector('.orch-branch-state')?.textContent).toBe('partially landed · 1 of 2');
    expect([...host.querySelectorAll('.orch-branch-per-repo li')].map((li) => li.textContent)).toEqual(['apimain · landed', 'docsmain · no changes', 'webmain']);
    usePool.setState({ runs: [plan({ branches: [partialBranches[0], docs], workspaceRepos: ['api', 'docs'] })] });
    render(<LandButton runId="run-1" title="Checkout" />);
    expect(host.querySelector('.land-btn')?.textContent).toBe('Land');
    // A preview that finds commits outranks an older snapshot.
    const moved = { ...partialPreview(), partially_landed: false, repos: [partialPreview().repos[0], repoPreview({ repo: 'docs' })] };
    expect(landState(branchStatuses([partialBranches[0], docs], moved), moved)).toBe('partial');
  });

  it('a repo the plan never changed is not a repo left to land', () => {
    const untouched = repoPreview({ repo: 'docs', base_sha: 'docs-base0', plan_sha: 'docs-base0', commits: [], files: [], blocking: ['sambl/plan/run-1 has no commits that are not on main; nothing to land'] });
    const landed = { ...partialPreview(), partially_landed: false, repos: [partialPreview().repos[0], untouched] };
    const branches = [partialBranches[0], branch('docs')];
    usePool.setState({ runs: [plan({ branches, workspaceRepos: ['api', 'docs'] })] });
    expect(landState(branchStatuses(branches, landed), landed)).toBe('landed');
    render(<PlanBranchLine runId="run-1" preview={landed} />);
    expect(host.querySelector('.orch-branch-state')).toBeNull();
    expect(host.querySelector('.orch-branch-diff')?.textContent).toBe('landed');
    expect(railBranchText(branches, landed)?.text).toBe('landed');
    render(<LandButton runId="run-1" title="Checkout" preview={landed} />);
    expect(host.querySelector('.land-btn')?.textContent).toBe('Land');
  });

  it('counts and names only changed repos while partially landed', async () => {
    const untouched = repoPreview({ repo: 'docs', base_sha: 'docs-base0', plan_sha: 'docs-base0', commits: [], files: [], blocking: ['sambl/plan/run-1 has no commits that are not on main; nothing to land'] });
    nextPreview = { ...partialPreview(), repos: [partialPreview().repos[0], untouched, partialPreview().repos[1]] };
    const branches = [...partialBranches, branch('docs')];
    usePool.setState({ runs: [plan({ branches, workspaceRepos: ['api', 'docs', 'web'] })] });
    render(<PlanBranchLine runId="run-1" preview={nextPreview} />);
    expect(host.querySelector('.orch-branch-state')?.textContent).toBe('partially landed · 1 of 2');
    expect(railBranchText(branches, nextPreview)?.text).toBe('1/2 landed');
    usePool.setState({ landDialogRunId: 'run-1' });
    render(<LandDialog />);
    await flush();
    const dialog = document.querySelector('.land-dialog')!;
    expect(dialog.querySelector('.land-partial')?.textContent).toBe('Partially landed: api already landed. Landing again lands only web.');
    const docs = [...dialog.querySelectorAll('.land-repo')].find((section) => section.getAttribute('aria-label')?.startsWith('docs:'))!;
    expect(docs.querySelector('.land-count')?.textContent).toBe('nothing to land');
  });

  it('lands every repo when nothing landed yet', () => {
    const fresh = { ...partialPreview(), partially_landed: false };
    expect(landCommand('run-1', fresh)).toEqual({ kind: 'run-land', run_id: 'run-1', expect: [
      { repo: 'api', base_sha: 'api-landed', plan_sha: 'api-landed' }, { repo: 'web', base_sha: 'web-base0', plan_sha: 'web-plan' },
    ] });
  });
});

describe('base-branch attention item', () => {
  const item: AttentionItem = {
    id: 'base-branch-run-1-web', kind: 'base-branch', runId: 'run-1', repo: 'web',
    label: 'web: choose the base branch for Checkout; the checked-out branch deploys on push',
    baseCandidates: [
      { branch: 'production', note: 'checked out', warning: 'pushing production runs .github/workflows/deploy.yml (deploy)' },
      { branch: 'main', recommended: true, note: 'origin/HEAD' },
      { branch: 'develop', remote_only: true },
    ],
  };
  beforeEach(() => usePool.setState({ attention: [item], runs: [plan({ branches: [], workspaceRepos: ['api', 'web'] })] }));

  const openPicker = () => {
    { usePool.setState({ needsOpen: true }); render(<NeedsDrawer />); };
    const toggle = byText('Choose base')!;
    expect(toggle.getAttribute('aria-expanded')).toBe('false');
    click(toggle);
    expect(toggle.getAttribute('aria-expanded')).toBe('true');
    const panel = document.getElementById(toggle.getAttribute('aria-controls')!)!;
    expect(panel).not.toBeNull();
    return panel;
  };
  const option = (panel: HTMLElement, name: string) => [...panel.querySelectorAll<HTMLElement>('[role="option"]')].find((row) => row.querySelector('code')?.textContent === name)!;
  const choose = (input: HTMLInputElement) => click(input);

  it('lists the recommended candidate first and selected, with the deploy warning on the checked-out branch', async () => {
    const panel = openPicker();
    await flush();
    const names = [...panel.querySelectorAll('[role="option"] code')].map((code) => code.textContent);
    expect(names).toEqual(['main', 'production', 'develop']);
    expect(option(panel, 'main').hasAttribute('data-current')).toBe(true);
    const [main, production, develop] = [...panel.querySelectorAll('[role="option"]')];
    expect(main.textContent).toContain('recommended');
    expect(production.textContent).toContain('checked out');
    expect(production.querySelector('.bp-deploys')?.textContent).toBe('deploys');
    click(production);
    expect(panel.querySelector('.bp-detail .bp-warning')?.textContent).toBe('Deploys on push: pushing production runs .github/workflows/deploy.yml (deploy)');
    click(develop);
    expect(panel.querySelector('.bp-detail')?.textContent).toContain('Creates develop from origin/develop');
    expect(panel.querySelector('.attn-legend')?.textContent).toBe('Base branch for web · Checkout');
  });

  it('sends RunSetBaseBranch for the plan and closes on success', async () => {
    const panel = openPicker();
    await flush();
    click(option(panel, 'develop'));
    click(byText('Use develop', panel));
    await flush();
    expect(sent()).toContainEqual({ kind: 'run-set-base-branch', run_id: 'run-1', repo: 'web', base_branch: 'develop', create_local: true });
    expect(document.querySelector('.attn-detail')).toBeNull();
  });

  it('sends WorkspaceSetBaseBranch for every plan of the workspace', async () => {
    const panel = openPicker();
    const scope = [...panel.querySelectorAll<HTMLLabelElement>('.attn-scope label')].find((label) => label.textContent?.includes('Every plan'))!;
    choose(scope.querySelector('input')!);
    click(byText('Use main', panel));
    await flush();
    expect(sent()).toContainEqual({ kind: 'workspace-set-base-branch', workspace_id: 'root:c:/repo', repo: 'web', base_branch: 'main' });
  });

  it('keeps the picker open with the refusal', async () => {
    vi.mocked(postCmd).mockImplementation(async () => { throw new Error('main does not exist'); });
    const panel = openPicker();
    click(byText('Use main', panel));
    await flush();
    expect(document.querySelector('.attn-detail [role="alert"]')?.textContent).toBe('Not applied: main does not exist');
  });

  it('lists every branch of the repo once they load', async () => {
    vi.mocked(postCmd).mockImplementation(async (_base, params) => {
      if ((params as { kind: string }).kind === 'repo-branches') {
        return { result: { root: 'C:/Repo', repos: [{ repo: 'web', path: 'C:/Repo/web', branches: [
          { name: 'main', sha: 'a', committed_at: '2026-09-20T10:00:00Z', recommended: true, deploy_triggers: [] },
          { name: 'feature/x', sha: 'b', committed_at: '2026-09-25T10:00:00Z' },
        ] }] } };
      }
      return { result: { seqs: [1] } };
    });
    const panel = openPicker();
    await flush();
    expect(sent()).toContainEqual({ kind: 'repo-branches', run_id: 'run-1' });
    expect([...panel.querySelectorAll('[role="option"] code')].map((code) => code.textContent)).toEqual(['main', 'feature/x']);
  });

  it('preselects nothing when no candidate is recommended, until one is picked', async () => {
    usePool.setState({ attention: [{ ...item, baseCandidates: item.baseCandidates!.map((candidate) => ({ ...candidate, recommended: false })) }] });
    const panel = openPicker();
    await flush();
    expect(panel.querySelector('[role="option"][data-current]')).toBeNull();
    expect(panel.querySelector<HTMLButtonElement>('.attn-actions button')?.disabled).toBe(true);
    click(option(panel, 'production'));
    expect(panel.querySelector('.bp-detail .bp-warning')?.textContent).toBe('Deploys on push: pushing production runs .github/workflows/deploy.yml (deploy)');
    click(byText('Use production', panel));
    await flush();
    expect(sent()).toContainEqual({ kind: 'run-set-base-branch', run_id: 'run-1', repo: 'web', base_branch: 'production' });
  });

  it('orders candidates without dropping any', () => {
    expect(orderedCandidates(item.baseCandidates!).map((candidate) => candidate.branch)).toEqual(['main', 'production', 'develop']);
  });

  it('plan settings list the offered candidates recommended first and show the base per repo', () => {
    usePool.setState({ runs: [plan({ branches: [branch('api')], baseBranches: [{ repo: 'web', base_branch: 'develop' }], workspaceRepos: ['api', 'web'] })] });
    render(<PlanSettingsPanel run={usePool.getState().runs[0]} onClose={() => {}} />);
    const fields = [...host.querySelectorAll('.ps-field')].filter((el) => el.querySelector('.ps-name')?.textContent?.startsWith('Base branch'));
    expect(fields[0].querySelector('.ps-value')?.textContent).toBe('main');
    expect(fields[1].querySelector('.ps-help')?.textContent).toContain('forks from develop');
    click(fields[1].querySelector('.bp-trigger'));
    expect([...fields[1].querySelectorAll('[role="option"]')].map((row) => row.querySelector('code')?.textContent ?? row.textContent)).toEqual(['Workspace default', 'main', 'production', 'develop']);
  });
});

describe('disk attention items', () => {
  const stale: AttentionItem = {
    id: 'stale-worktrees', kind: 'stale-worktrees', label: '2 worktrees kept: they may hold work or are not referenced by Sambl. Prune the ones you don\'t need',
    worktrees: [
      { path: 'C:\\Temp\\sambl-worktrees\\i1\\run-7-attempt-3', reason: 'unmerged commits', branch: 'sambl/run-7/attempt-3', repo: 'C:/Repo', bytes: 3 * GiB },
      { path: 'C:\\Temp\\sambl-worktrees\\i1\\stray', reason: 'not referenced by the journal', bytes: 512 * 1024 ** 2 },
    ],
  };
  const lowDisk: AttentionItem = {
    id: 'low-disk-run-1', kind: 'low-disk', runId: 'run-1',
    label: 'Waiting for disk space: 2.0 GiB free on the worktree volume (C:\\Temp), a new worktree needs 6.5 GiB',
    freeBytes: 2 * GiB, neededBytes: 6.5 * GiB,
    worktrees: [
      { path: 'C:\\Temp\\sambl-plans\\i1\\run-4', reason: "plan checkout of 'Old plan'; removed when the plan is archived", run_id: 'run-4', bytes: 4 * GiB, cache_bytes: 2.5 * GiB },
      { path: 'c:/temp/sambl-worktrees/i1/run-7-attempt-3/', reason: 'unmerged commits', bytes: 3 * GiB },
    ],
  };

  it('low-disk shows free and needed space and the reclaimable worktrees; only stale ones can be pruned', async () => {
    usePool.setState({ attention: [lowDisk, stale] });
    { usePool.setState({ needsOpen: true }); render(<NeedsDrawer />); };
    click(byText('Free space'));
    const panel = document.querySelector<HTMLElement>('.attn-detail[data-kind="low-disk"]')!;
    const space = [...panel.querySelectorAll('.attn-space div')].map((row) => row.textContent);
    expect(space).toEqual(['Free2.0 GiB', 'Needed6.5 GiB', 'Short by4.5 GiB']);
    expect(panel.querySelector('legend')?.textContent).toBe('Largest reclaimable worktrees');
    const rows = [...panel.querySelectorAll('.attn-choice')];
    expect(rows[0].getAttribute('data-kept')).toBe('true');
    expect(rows[0].querySelector('input')).toBeNull();
    expect(rows[0].textContent).toContain('removed when the plan is archived');
    expect(rows[0].textContent).toContain('4.0 GiB');
    expect(rows[0].textContent).toContain('2.5 GiB build caches');
    expect(rows[1].textContent).not.toContain('build caches');
    const prune = byText('Prune selected', panel)!;
    expect(prune.disabled).toBe(true);
    click(rows[1].querySelector('input'));
    click(byText('Prune 1 (3.0 GiB)', panel));
    await flush();
    expect(sent()).toContainEqual({ kind: 'worktree-prune', paths: ['c:/temp/sambl-worktrees/i1/run-7-attempt-3/'] });
  });

  it('stale-worktrees lists the kept entries with a Prune action for the selected ones', async () => {
    usePool.setState({ attention: [stale] });
    { usePool.setState({ needsOpen: true }); render(<NeedsDrawer />); };
    const row = document.querySelector('.need-card[data-attention-kind="stale-worktrees"]')!;
    expect([...row.querySelectorAll('button')].map((b) => b.textContent)).toEqual(['Review']);
    click(byText('Review'));
    const panel = document.querySelector<HTMLElement>('.attn-detail[data-kind="stale-worktrees"]')!;
    expect(panel.querySelector('.attn-space')).toBeNull();
    const boxes = [...panel.querySelectorAll<HTMLInputElement>('input[type="checkbox"]')];
    expect(boxes).toHaveLength(2);
    expect(panel.textContent).toContain('C:/Repo · sambl/run-7/attempt-3 · unmerged commits');
    click(boxes[0]);
    click(boxes[1]);
    click(byText('Prune 2 (3.5 GiB)', panel));
    await flush();
    expect(sent()).toContainEqual({ kind: 'worktree-prune', paths: stale.worktrees!.map((entry) => entry.path) });
    expect(sent().some((params) => params.kind === 'lease-release')).toBe(false);
  });

  it('shows a refused prune', async () => {
    vi.mocked(postCmd).mockImplementation(async () => { throw new Error('removed 0 of 1 selected worktree; c:/w/old kept: in use'); });
    usePool.setState({ attention: [stale] });
    { usePool.setState({ needsOpen: true }); render(<NeedsDrawer />); };
    click(byText('Review'));
    click(document.querySelector('.attn-detail input[type="checkbox"]'));
    click(byText('Prune 1 (3.0 GiB)'));
    await flush();
    expect(document.querySelector('.attn-detail [role="alert"]')?.textContent).toBe('Not all pruned: removed 0 of 1 selected worktree; c:/w/old kept: in use');
    expect(usePool.getState().prunePending).toBe(false);
  });

  it('keeps disk fields from the snapshot', () => {
    usePool.getState().applySnapshot({
      stages: [], panes: [], agents: [], messages: [], artifacts: [], attempts: [], cursor: 5,
      runs: [{ id: 'run-1', title: 'Checkout', status: 'running', pipeline: { stages: [] }, root: 'C:/Repo' }],
      attention: [{ id: lowDisk.id, label: lowDisk.label, run_id: 'run-1', kind: 'low-disk', free_bytes: lowDisk.freeBytes, needed_bytes: lowDisk.neededBytes, worktrees: lowDisk.worktrees }],
    });
    expect(usePool.getState().attention[0]).toEqual({ id: lowDisk.id, label: lowDisk.label, runId: 'run-1', kind: 'low-disk', freeBytes: lowDisk.freeBytes, neededBytes: lowDisk.neededBytes, worktrees: lowDisk.worktrees });
  });

  it('formats sizes and matches prunable paths across separators and case', () => {
    expect(formatBytes(512 * 1024 ** 2)).toBe('512 MiB');
    expect(formatBytes(6.5 * GiB)).toBe('6.5 GiB');
    expect(formatBytes(null)).toBe('—');
    expect([...prunablePaths(lowDisk.worktrees!, [stale])]).toEqual(['c:/temp/sambl-worktrees/i1/run-7-attempt-3/']);
  });
});

describe('keyboard focus on the follow-up controls', () => {
  const css = ['app.css', 'plan-view.css', 'tokens.css'].map((file) => readFileSync(`src/${file}`, 'utf8') as string).join('\n');

  it('never removes the focus ring from the new controls', () => {
    for (const selector of ['.attn-detail', '.attn-form', '.attn-choice', '.attn-scope', '.attn-actions', '.land-trigger', '.land-evidence', '.land-refusal', '.orch-branch-per-repo']) {
      const rules = css.split('}').filter((rule) => rule.split('{')[0].includes(selector));
      expect(rules.length, selector).toBeGreaterThan(0);
      for (const rule of rules) expect(rule, selector).not.toMatch(/outline:\s*(0|none)|box-shadow:\s*none/);
    }
    expect(css).toMatch(/:focus-visible \{ outline: 1px solid var\(--focus\)/);
  });

  it('uses native, tabbable controls for the picker and prune list', () => {
    usePool.setState({ attention: [
      { id: 'base-branch-run-1', kind: 'base-branch', runId: 'run-1', label: 'Choose a base', baseCandidates: [{ branch: 'main', recommended: true }] },
    ] });
    { usePool.setState({ needsOpen: true }); render(<NeedsDrawer />); };
    const toggle = byText('Choose base')!;
    act(() => toggle.focus());
    expect(document.activeElement).toBe(toggle);
    click(toggle);
    const controls = [...document.querySelectorAll<HTMLElement>('.attn-detail input, .attn-detail button')];
    expect(controls.length).toBeGreaterThan(3);
    for (const control of controls) {
      expect(control.tabIndex, control.outerHTML).toBe(0);
      act(() => control.focus());
      expect(document.activeElement).toBe(control);
    }
  });
});
