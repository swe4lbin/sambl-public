import { useEffect, useState } from 'react';
import { daemonBase, isDemo, postCmd } from './daemon';
import type { BaseCandidate } from './attention-model';
import type { BranchInfo, BranchListing, RepoBranchList } from './wire/branch_listing';
import type { RepoBase } from './wire/snapshot';

export type { BranchInfo, BranchListing, RepoBranchList };

/**
 * branch-model: the branches a plan could be based on (`repo-branches`), in
 * the order the BranchPicker shows them, and what a push of each one runs.
 */

export type BranchGroup = 'recommended' | 'local' | 'remote' | 'sambl';

export interface BranchSection {
  group: BranchGroup;
  label: string;
  branches: BranchInfo[];
}

const SECTION_LABELS: Record<BranchGroup, string> = {
  recommended: 'Recommended',
  local: 'Local',
  remote: 'Only on origin',
  sambl: 'Sambl branches',
};

const time = (branch: BranchInfo) => {
  const parsed = Date.parse(branch.committed_at);
  return Number.isFinite(parsed) ? parsed : 0;
};
const newestFirst = (branches: BranchInfo[]) =>
  [...branches].sort((a, b) => time(b) - time(a) || a.name.localeCompare(b.name));

/**
 * Recommended first (in the daemon's order), then local branches by last
 * commit, then branches only on origin, then sambl-owned ones. Empty
 * sections are left out.
 */
export function branchSections(branches: readonly BranchInfo[]): BranchSection[] {
  const recommended = branches.filter((branch) => branch.recommended && !branch.sambl_owned);
  const rest = branches.filter((branch) => !recommended.includes(branch));
  const groups: [BranchGroup, BranchInfo[]][] = [
    ['recommended', recommended],
    ['local', newestFirst(rest.filter((branch) => !branch.sambl_owned && !branch.remote_only))],
    ['remote', newestFirst(rest.filter((branch) => !branch.sambl_owned && branch.remote_only))],
    ['sambl', newestFirst(rest.filter((branch) => branch.sambl_owned))],
  ];
  return groups.filter(([, list]) => list.length).map(([group, list]) => ({ group, label: SECTION_LABELS[group], branches: list }));
}

/** Case-insensitive match on the name; every space-separated word must appear. */
export function matchesBranch(name: string, query: string): boolean {
  const words = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  const lower = name.toLowerCase();
  return words.every((word) => lower.includes(word));
}

/**
 * What a push of the branch runs. `deploy_triggers` null means the daemon
 * did not check it (it reads only the likely bases), which is not the same
 * as deploy-free.
 */
export type DeployState =
  | { kind: 'deploys'; headline: string; summary: string; evidence: string[] }
  | { kind: 'clear' }
  | { kind: 'unchecked' };

export const UNCHECKED_HINT = 'Deploy workflows were not checked for this branch.';

export function deployState(branch: Pick<BranchInfo, 'deploy_triggers' | 'warning'>): DeployState {
  const triggers = branch.deploy_triggers;
  if (triggers == null) {
    return branch.warning
      ? { kind: 'deploys', headline: 'Deploys on push', summary: branch.warning, evidence: [] }
      : { kind: 'unchecked' };
  }
  if (!triggers.length) return branch.warning ? { kind: 'deploys', headline: 'Deploys on push', summary: branch.warning, evidence: [] } : { kind: 'clear' };
  const deploys = triggers.some((trigger) => trigger.class === 'deploy');
  // The daemon's warning repeats the evidence; the picker shows the files here and each evidence line under them.
  return {
    kind: 'deploys',
    headline: deploys ? 'Deploys on push' : 'Push runs an unclassified workflow',
    summary: `runs ${triggers.map((trigger) => `${trigger.file} (${trigger.class})`).join(', ')}`,
    evidence: triggers.map((trigger) => trigger.evidence),
  };
}

/** A base-branch attention candidate as a picker entry. It carries no deploy check beyond its warning. */
export function candidateBranch(candidate: BaseCandidate): BranchInfo {
  return {
    name: candidate.branch,
    sha: '',
    committed_at: '',
    recommended: !!candidate.recommended,
    remote_only: !!candidate.remote_only,
    note: candidate.note ?? '',
    ...(candidate.warning ? { warning: candidate.warning } : {}),
  };
}

/**
 * The branch to preselect for a repo: its recommended branch, else the
 * checked-out branch, else origin/HEAD's, else the newest local one. The
 * fallbacks only take a branch checked to be deploy-free: a branch that
 * deploys on push, or was not checked, needs a deliberate choice, so then
 * nothing is preselected.
 */
export function suggestedBranch(repo: Pick<RepoBranchList, 'branches'>): string | null {
  const usable = repo.branches.filter((branch) => !branch.sambl_owned);
  const recommended = usable.find((branch) => branch.recommended && deployState(branch).kind !== 'deploys');
  if (recommended) return recommended.name;
  const safe = usable.filter((branch) => branch.deploy_triggers != null && !branch.warning
    && !branch.deploy_triggers.some((trigger) => trigger.class === 'deploy' || trigger.class === 'unknown'));
  return safe.find((branch) => branch.checked_out)?.name
    ?? safe.find((branch) => branch.origin_head)?.name
    ?? branchSections(safe)[0]?.branches[0]?.name
    ?? null;
}

/** Short relative age of a commit, e.g. "3d"; empty when unknown. */
export function commitAge(committedAt: string, now = Date.now()): string {
  const at = Date.parse(committedAt);
  if (!Number.isFinite(at)) return '';
  const minutes = Math.max(0, Math.round((now - at) / 60000));
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.round(minutes / 60);
  if (hours < 48) return `${hours}h`;
  const days = Math.round(hours / 24);
  if (days < 60) return `${days}d`;
  const months = Math.round(days / 30);
  return months < 24 ? `${months}mo` : `${Math.round(days / 365)}y`;
}

/** Workspace base per repo from the snapshot's workspace settings. */
export function workspaceBaseOf(bases: readonly RepoBase[] | undefined, repo: string): string | undefined {
  return bases?.find((base) => base.repo === repo)?.base_branch;
}

export type BranchTarget = { root: string } | { workspace_id: string } | { run_id: string };

export type BranchLoad =
  | { status: 'idle' }
  | { status: 'loading' }
  | { status: 'ready'; listing: BranchListing }
  | { status: 'error'; error: string };

/** `repo-branches`: read-only, never fetches from origin. */
export async function fetchRepoBranches(target: BranchTarget): Promise<BranchListing> {
  if (isDemo()) return demoListing(target);
  const response = (await postCmd(daemonBase(), { kind: 'repo-branches', ...target })) as { result?: BranchListing } | null;
  if (!response?.result || !Array.isArray(response.result.repos)) throw new Error('the daemon returned no branch list');
  return response.result;
}

/**
 * Loads the branches for `target` (null = nothing to load). `delayMs`
 * debounces a typed folder; `reload` re-reads after a change. Answers for
 * an older target are dropped.
 */
export function useRepoBranches(target: BranchTarget | null, { delayMs = 0, reload = 0, enabled = true }: { delayMs?: number; reload?: number; enabled?: boolean } = {}): BranchLoad {
  const key = target && enabled ? JSON.stringify(target) : null;
  const [state, setState] = useState<{ key: string | null; load: BranchLoad }>({ key: null, load: { status: 'idle' } });
  useEffect(() => {
    if (!key) return;
    let current = true;
    setState((previous) => (previous.key === key && previous.load.status === 'ready' ? previous : { key, load: { status: 'loading' } }));
    const timer = setTimeout(() => {
      fetchRepoBranches(JSON.parse(key) as BranchTarget)
        .then((listing) => { if (current) setState({ key, load: { status: 'ready', listing } }); })
        .catch((error: unknown) => { if (current) setState({ key, load: { status: 'error', error: error instanceof Error ? error.message : String(error) } }); });
    }, delayMs);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [key, delayMs, reload]);
  if (!key) return { status: 'idle' };
  return state.key === key ? state.load : { status: 'loading' };
}

const DAY = 86_400_000;
const demoBranch = (name: string, ageDays: number, patch: Partial<BranchInfo> = {}): BranchInfo => ({
  name, sha: `${name.length}a1b2c3d4e5f6`, committed_at: new Date(Date.now() - ageDays * DAY).toISOString(), ...patch,
});

/** `?demo=1` data: a repo whose checked-out main deploys on push. */
function demoListing(target: BranchTarget): BranchListing {
  const root = 'root' in target ? target.root : 'C:\\src\\demo';
  return {
    root,
    repos: [{
      repo: '', path: root, checked_out: 'main', origin_head: 'main', workspace_base: 'develop',
      branches: [
        demoBranch('develop', 1, { recommended: true, deploy_triggers: [] }),
        demoBranch('main', 0.2, {
          checked_out: true, origin_head: true,
          deploy_triggers: [{ class: 'deploy', file: '.github/workflows/deploy.yml', name: 'Deploy', evidence: '.github/workflows/deploy.yml:4: branches: [main]' }],
          warning: 'a push of main runs .github/workflows/deploy.yml (deploy; .github/workflows/deploy.yml:4: branches: [main])',
        }),
        demoBranch('feature/checkout', 2),
        demoBranch('release/2.3', 9, { remote_only: true }),
        demoBranch('sambl/plan/run-1', 0.1, { sambl_owned: true }),
      ],
    }],
  };
}
