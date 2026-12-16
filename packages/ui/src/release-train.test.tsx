// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ReleaseTrain } from './ReleaseTrain';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { postCmd } from './daemon';
import { DEMO_COORDINATOR_RUN, DEMO_ROLE_WORKSPACE, demoReleases, demoRoles } from './demo-roles';
import type { Brief, RepoRelease } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(async () => { throw new Error('offline'); }),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));

const ago = (seconds: number) => String(Date.now() - seconds * 1000);
const post = vi.mocked(postCmd);
let host: HTMLDivElement;
let root: Root;

const releaseBrief: Brief = {
  id: 'brief-release-1', run_id: DEMO_COORDINATOR_RUN, from: 'daemon', to: 'user', source: 'journal', status: 'open', urgency: 'soon', kind: 'release',
  answer_spec: 'action', created_at: ago(60), updated_at: ago(60), title: 'Release the repo: push main 2d9d6a5..9a0298a',
  blocks: [{ type: 'markdown', text: '2 landed plans, 4 commits.' }],
  actions: [
    { id: 'push', label: 'Push main', command: { kind: 'release-push', workspace_id: DEMO_ROLE_WORKSPACE, repo: '', base_branch: 'main', from: '2d9d6a5', to: '9a0298a' } },
    { id: 'not-yet', label: 'Not yet' },
  ],
};

function seed(releases: RepoRelease[], briefs: Brief[] = []) {
  usePool.setState({
    core: new PanePoolCore(), conn: 'live', roles: demoRoles(ago), releases, briefs, agents: [], runs: [], sessions: [],
    roleErrors: {}, rolePending: {}, briefPending: {}, briefErrors: {}, briefDesk: {}, briefOutcome: {},
  });
  act(() => { root.render(<ReleaseTrain workspaceId={DEMO_ROLE_WORKSPACE} />); });
}
const propose = () => host.querySelector<HTMLButtonElement>('.rt-propose')!;

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  post.mockReset();
  post.mockImplementation(async () => ({}));
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('the release train', () => {
  it('lists landed plans with their after-landing checks, commits and what a push triggers', () => {
    seed(demoReleases(ago));
    const repo = host.querySelector('.rt-repo')!;
    expect(repo.querySelector('.rt-range')?.textContent).toBe('main 2d9d6a5..9a0298a');
    expect(repo.querySelector('.rt-ahead')?.textContent).toBe('4 commits to push');
    const plans = [...repo.querySelectorAll('.rt-plan')];
    expect(plans.map((plan) => [plan.querySelector('.rl-tx')?.textContent, plan.getAttribute('data-check')])).toEqual([['Fix loop', 'pass'], ['Billing CSV export', 'running']]);
    expect(plans[0].querySelector('.rt-check')?.textContent).toContain('After landing: passed');
    expect(repo.querySelectorAll('.rt-commits li')).toHaveLength(4);
    const deploy = repo.querySelector('.rt-trigger.deploy');
    expect(deploy?.classList.contains('prod')).toBe(true);
    expect(deploy?.querySelector('.rt-tag')?.textContent).toBe('production deploy');
    expect(repo.querySelector('.rt-migration')?.textContent).toContain('prisma/migrations/20261104_export_jobs/migration.sql');
    expect(repo.querySelector('.rt-migration')?.textContent).toContain('applied by Deploy production');
    expect(repo.querySelector('.rt-warn')?.textContent).toContain('deploys production');
    expect(repo.querySelector('.rt-last')?.textContent).toMatch(/Last pushed main 5b4c3d2\.\.2d9d6a5 3d ago, approved by you/);
  });

  it('shows the last release, and a repo unchanged since it has nothing to release', () => {
    seed(demoReleases(ago));
    const line = host.querySelector('.rt-released')!;
    expect(line.textContent).toMatch(/Last release 2d9d6a5 to main 3d ago \(brief-release-9\), tree 7f1e2d3\. Checks reuse chk-demo-verify-210 while it is unchanged/);
    expect(line.hasAttribute('data-unchanged')).toBe(false);
    expect(propose().disabled).toBe(false);

    const [release] = demoReleases(ago);
    seed([{ ...release, unchanged_since_release: true }]);
    expect(host.querySelector('.rt-ahead')?.textContent).toBe('unchanged since its last release');
    expect(host.querySelector('.rt-released')?.getAttribute('data-unchanged')).toBe('true');
    expect(host.querySelector('.rt-released')?.textContent).toContain(': unchanged since, nothing to release');
    expect(propose().disabled).toBe(true);
    expect(propose().title).toBe('Unchanged since its last release: nothing to release');
    expect(host.querySelector('.rt-empty')?.textContent).toBe('Nothing landed waits for a push.');
  });

  it('marks a failed after-landing check', () => {
    const [release] = demoReleases(ago);
    seed([{ ...release, checks: [{ check_id: 'c', run_id: 'run-218', status: 'fail', failing_command: 'npm test' }] }]);
    const failed = host.querySelector('.rt-plan[data-check="fail"] .rt-check');
    expect(failed?.classList.contains('bad')).toBe(true);
    expect(host.querySelector('.rt-plan[data-check="missing"]')?.textContent).toContain('No after-landing check');
  });

  it('proposes a release, and shows a refusal', async () => {
    seed(demoReleases(ago));
    expect(propose().disabled).toBe(false);
    await act(async () => { propose().click(); });
    expect(post).toHaveBeenCalledWith('http://daemon.test', { kind: 'release-propose', workspace_id: DEMO_ROLE_WORKSPACE, repo: null });
    post.mockImplementationOnce(async () => { throw new Error('a release brief for main is open already'); });
    await act(async () => { propose().click(); });
    expect(host.querySelector('.rl-err')?.textContent).toBe('a release brief for main is open already');
  });

  it('cannot propose with nothing to push', () => {
    const [release] = demoReleases(ago);
    seed([{ ...release, ahead: 0, commits: [], plans: [], checks: [] }]);
    expect(propose().disabled).toBe(true);
    expect(propose().title).toBe('Nothing to push');
    expect(host.querySelector('.rt-empty')?.textContent).toBe('Nothing landed waits for a push.');
  });

  it('shows the open release brief with Push and Not yet', () => {
    seed(demoReleases(ago), [releaseBrief, { ...releaseBrief, id: 'other', run_id: 'role-coordinator-elsewhere' }]);
    const briefs = host.querySelector('.rt-briefs')!;
    expect(briefs.querySelectorAll('.brief-card')).toHaveLength(1);
    const labels = [...briefs.querySelectorAll('button')].map((button) => button.textContent?.trim());
    expect(labels).toContain('Push main');
    expect(labels).toContain('Not yet');
  });

  it('answers Push through the brief, never by a push of its own', async () => {
    seed(demoReleases(ago), [releaseBrief]);
    const push = [...host.querySelectorAll<HTMLButtonElement>('.rt-briefs button')].find((button) => button.textContent?.trim() === 'Push main')!;
    await act(async () => { push.click(); });
    const kinds = post.mock.calls.map(([, params]) => (params as { kind: string }).kind);
    expect(kinds).toContain('brief-answer');
    expect(kinds).not.toContain('release-push');
    expect(post.mock.calls.find(([, params]) => (params as { kind: string }).kind === 'brief-answer')?.[1]).toMatchObject({ brief_id: 'brief-release-1', answer: { action: 'push' } });
  });
});
