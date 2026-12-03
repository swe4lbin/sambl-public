/**
 * landing: what landing a plan into its base branch would do, and whether the
 * Land action is available. Pure; the store fetches previews and sends
 * `run-land`.
 *
 * The wire schema leaves RPC results untyped, so the preview types mirror
 * `sambl_wire::LandingPreview`. Ahead is the preview's commit count
 * (`base..plan`). The daemon reports no behind count: the base "moved" when
 * its tip is neither the commit the plan branch forked from nor the last
 * landing's, and landing brings those commits in first.
 */
import type { LandExpectation } from './wire/command';
import type { PlanRepoBranch } from './wire/snapshot';
import type { PlanStatusSummary } from './plan-status';

export interface PreviewCommit {
  sha: string;
  subject: string;
}

export interface PushTrigger {
  file: string;
  name: string;
  class: 'deploy' | 'ci' | 'unknown';
  evidence: string;
}

export interface PendingMigration {
  tool: string;
  path: string;
  applied_by?: string | null;
}

/** The plan's latest passing final verification against one repo's plan tip. */
export interface LandingVerification {
  check_id: string;
  /** The plan commit it checked. */
  verified_sha: string;
  /** Plan commits since then the base lacks; 0 = the tip is what was verified. */
  commits_since: number;
}

/** `RunLandPreview` for one repo. */
export interface RepoLandingPreview {
  repo: string;
  base_branch: string;
  plan_branch: string;
  base_sha: string;
  plan_sha: string;
  /** Commits the base would gain, newest first. */
  commits: PreviewCommit[];
  files: string[];
  base_checked_out_at?: string | null;
  base_checkout_clean?: boolean | null;
  /** Why landing would be refused right now. Empty = it can land. */
  blocking: string[];
  push_triggers: PushTrigger[];
  other_ci?: string[];
  pending_migrations: PendingMigration[];
  warnings: string[];
  verification?: LandingVerification | null;
}

/** A repo whose preview failed or did not finish in time; landing refuses while it cannot be checked. */
export interface RepoPreviewFailure {
  repo: string;
  /** Names the repo; for a preview out of time, the deadline and the step it was at. */
  error: string;
}

export interface LandingPreview {
  run_id: string;
  repos: RepoLandingPreview[];
  partially_landed?: boolean;
  /** Text to confirm with: landing is local, and what a later push runs. */
  confirmation: string;
  /** Repos that could not be previewed; `repos` has the others. */
  failed?: RepoPreviewFailure[];
}

/** Commits landing would add to the bases, over every repo. */
export function landCommitCount(preview: LandingPreview): number {
  return preview.repos.reduce((sum, repo) => sum + repo.commits.length, 0);
}

/** The base and plan tips the preview showed; `run-land` refuses without them. */
export function landExpectations(preview: LandingPreview): LandExpectation[] {
  return preview.repos.map((repo) => ({ repo: repo.repo, base_sha: repo.base_sha, plan_sha: repo.plan_sha }));
}

/**
 * Why the previewed landing would be refused, deduplicated. Repos that could
 * not be previewed come first: landing refuses them. Repos with nothing to
 * land are skipped by the daemon, so their reasons only count when no repo
 * has anything to land. Multi-repo reasons name their repo.
 */
export function previewBlocking(preview: LandingPreview): string[] {
  const multi = preview.repos.some((repo) => repo.repo !== '') || !!preview.failed?.some((failed) => failed.repo !== '');
  const todo = preview.repos.filter((repo) => repo.commits.length > 0);
  const reasons = (preview.failed ?? []).map((failed) =>
    multi && !failed.error.startsWith(`repo ${failed.repo}:`) ? `${failed.repo}: ${failed.error}` : failed.error);
  reasons.push(...(todo.length ? todo : preview.repos).flatMap((repo) => repo.blocking.map((reason) =>
    multi && !reason.startsWith('plan ') ? `${repo.repo}: ${reason}` : reason)));
  if (!todo.length && !reasons.length) reasons.push('Nothing to land: the base already has every commit of the plan branch');
  return [...new Set(reasons)];
}

export interface LandAvailability {
  conn: string;
  /** Plan branches the plan has (one per repo). */
  branches: number;
  /** Attempts of the plan that are created or running. */
  activeAttempts: number;
  plan: Pick<PlanStatusSummary, 'done' | 'total' | 'needsApproval' | 'failed' | 'blocked'>;
}

const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? '' : 's'}`;

/** Why Land is unavailable, or null when it may be offered. The preview decides the rest. */
export function landDisabledReason({ conn, branches, activeAttempts, plan }: LandAvailability): string | null {
  if (conn === 'demo') return 'The demo has no Git branches to land';
  if (conn !== 'live') return 'Connect to the daemon to land plans';
  if (!branches) return 'The plan has no plan branch yet; it gets one when its first step starts';
  if (activeAttempts > 0) {
    return `${plural(activeAttempts, 'attempt')} ${activeAttempts === 1 ? 'is' : 'are'} running; land once ${activeAttempts === 1 ? 'it finishes' : 'they finish'}, or pause the plan and stop ${activeAttempts === 1 ? 'it' : 'them'}`;
  }
  if (!plan.total) return 'The plan is not complete: it has no approved steps yet';
  if (plan.done < plan.total) return `The plan is not complete: ${plan.done} of ${plan.total} steps done`;
  if (plan.needsApproval) return `The plan is not complete: ${plural(plan.needsApproval, 'proposed step')} ${plan.needsApproval === 1 ? 'waits' : 'wait'} for approval`;
  return null;
}

/** One plan branch and how far it is from its base, when a preview is known. */
export interface RepoBranchStatus {
  repo: string;
  branch: string;
  base: string;
  /** Commits the base would gain; undefined until previewed. */
  ahead?: number;
  /** The base has commits the plan branch lacks; undefined until previewed. */
  behind?: boolean;
  landed: boolean;
  /**
   * The plan never changed this repo: never landed, and nothing to land by
   * the preview, else by the snapshot. Landing skips it, so it gets no
   * landing record.
   */
  unchanged: boolean;
}

export function branchStatuses(branches: readonly PlanRepoBranch[], preview?: LandingPreview | null): RepoBranchStatus[] {
  return [...branches].sort((a, b) => a.repo.localeCompare(b.repo)).map((branch) => {
    const repo = preview?.repos.find((candidate) => candidate.repo === branch.repo);
    return {
      repo: branch.repo,
      branch: branch.plan_branch,
      base: repo?.base_branch ?? branch.base_branch,
      ahead: repo?.commits.length,
      behind: repo ? repo.base_sha !== (branch.landed?.to ?? branch.forked_from) : undefined,
      landed: !!branch.landed,
      unchanged: !branch.landed && (repo ? repo.commits.length === 0 : !!branch.unchanged),
    };
  });
}

/** "3 ahead · behind", "landed", "up to date", or "" until previewed. */
export function aheadBehindLabel(status: Pick<RepoBranchStatus, 'ahead' | 'behind' | 'landed'>): string {
  if (status.ahead === undefined) return '';
  const parts: string[] = [];
  if (status.ahead > 0) parts.push(`${status.ahead} ahead`);
  if (status.behind) parts.push('behind');
  if (!parts.length) parts.push(status.landed ? 'landed' : 'up to date');
  return parts.join(' · ');
}

/** Repos the plan changed: all but the unchanged ones. */
export function changedRepos<T extends Pick<RepoBranchStatus, 'unchanged'>>(statuses: readonly T[]): T[] {
  return statuses.filter((status) => !status.unchanged);
}

/** Totals over every repo of a plan, for one-line summaries. */
export function branchSummary(statuses: readonly RepoBranchStatus[]): Pick<RepoBranchStatus, 'ahead' | 'behind' | 'landed'> {
  const known = statuses.every((status) => status.ahead !== undefined);
  const changed = changedRepos(statuses);
  return {
    ahead: known ? statuses.reduce((sum, status) => sum + (status.ahead ?? 0), 0) : undefined,
    behind: known ? statuses.some((status) => status.behind) : undefined,
    landed: changed.length > 0 && changed.every((status) => status.landed),
  };
}

/** Changes whenever the plan branches may have moved: attempts merge into them, landings move them. */
export function landPreviewKey(branches: readonly PlanRepoBranch[], attempts: readonly { run_id: string; id: string; status: string }[], runId: string): string {
  const moves = attempts.filter((attempt) => attempt.run_id === runId).map((attempt) => `${attempt.id}:${attempt.status}`).join(',');
  return `${JSON.stringify(branches)}|${moves}`;
}

/** Repos that still have commits to land. A partially landed plan lands only these. */
export function remainingRepos(preview: LandingPreview): RepoLandingPreview[] {
  return preview.repos.filter((repo) => repo.commits.length > 0);
}

/**
 * `run-land` for the preview shown: its SHAs, and for a partially landed plan
 * only the repos that remain, so landing again retries exactly those.
 */
export function landCommand(runId: string, preview: LandingPreview): { kind: 'run-land'; run_id: string; expect: LandExpectation[]; repos?: string[] } {
  if (!preview.partially_landed) return { kind: 'run-land', run_id: runId, expect: landExpectations(preview) };
  const remaining = remainingRepos(preview);
  return { kind: 'run-land', run_id: runId, repos: remaining.map((repo) => repo.repo), expect: landExpectations({ ...preview, repos: remaining }) };
}

/** A push-triggered workflow that deploys, or may: unclassified ones count as possible deploys. */
export function mayDeploy(trigger: Pick<PushTrigger, 'class'>): boolean {
  return trigger.class !== 'ci';
}

/**
 * Warnings to show beside the migrations. The daemon also restates every
 * deploying trigger as a warning ("pushing main runs …"); those are shown
 * with their trigger instead.
 */
export function previewWarnings(repo: Pick<RepoLandingPreview, 'warnings' | 'base_branch'>): string[] {
  return repo.warnings.filter((warning) => !warning.startsWith(`pushing ${repo.base_branch} runs `));
}

/**
 * The warning for a plan tip that moved past its latest passing final
 * verification ("verified at <sha>, N commits since"), or null. Landing is
 * not refused for it: the user decides.
 */
export function staleVerificationWarning(repo: Pick<RepoLandingPreview, 'verification'>): string | null {
  const verification = repo.verification;
  if (!verification || verification.commits_since <= 0) return null;
  const n = verification.commits_since;
  return `The final verification is behind: verified at ${verification.verified_sha.slice(0, 7)}, ${n} ${n === 1 ? 'commit' : 'commits'} since. Landing still works, but ships ${n === 1 ? 'it' : 'them'} unverified.`;
}

/** How far a plan's branches got into their bases. */
export type LandState = 'none' | 'partial' | 'landed';

/**
 * Landed repos are those whose last landing is still current (nothing new to
 * land). A plan is partially landed when some are and others still have
 * commits to land; repos it never changed count for neither. Without a
 * preview the landing records and the snapshot's unchanged repos tell.
 */
export function landState(statuses: readonly RepoBranchStatus[], preview?: Pick<LandingPreview, 'partially_landed'> | null): LandState {
  if (!statuses.length) return 'none';
  if (preview?.partially_landed) return 'partial';
  const changed = changedRepos(statuses);
  if (!changed.length) return 'none';
  const current = changed.map((status) => status.landed && (status.ahead === undefined || status.ahead === 0));
  if (current.every(Boolean)) return 'landed';
  return current.some(Boolean) ? 'partial' : 'none';
}

/** "api: main · landed", one repo per status, for multi-repo lines. */
export function repoStatusLabel(status: RepoBranchStatus): string {
  const diff = status.unchanged ? 'no changes' : aheadBehindLabel(status) || (status.landed ? 'landed' : '');
  return `${status.base}${diff ? ` · ${diff}` : ''}`;
}
