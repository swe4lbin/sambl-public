import { parseTime } from './plan-status';
import type { Brief, CloudAttempt, CloudChecksState, CloudSessionCheck, CloudSessionChecks, CloudWorkers, StageAttempt, WorkspaceCloudWorkers } from './wire/snapshot';

/*
 * Cloud workers in the UI (docs/adr/009-cloud-workers.md): whether a
 * workspace offers them, what a cloud attempt is doing as its mailbox and
 * attempt record say, the branches it left on GitHub, and where the
 * workspace's push approval stands.
 */

/** The daemon's `DEFAULT_CLOUD_MAX_PARALLEL`. */
export const DEFAULT_CLOUD_MAX_PARALLEL = 2;
/** The daemon's `DEFAULT_CLOUD_POLL_SECONDS`. */
export const DEFAULT_CLOUD_POLL_SECONDS = 60;
/** Where the Claude GitHub App is installed (a cloud session clones through it). */
export const CLAUDE_GITHUB_APP_URL = 'https://github.com/apps/claude';

/** Whether a workspace's steps may run in the cloud: its own choice, else the machine's. */
export function cloudWorkersOn(global: CloudWorkers | undefined, own: WorkspaceCloudWorkers | undefined): boolean {
  return own?.enabled ?? global?.enabled ?? false;
}

/** The daemon's `cloud_mailbox::REPO_APPROVED`: the action of a repo approval brief once the user allowed `add_repo` on claude.ai. */
export const REPO_APPROVED = 'approved-on-claude';
/** The daemon's `BRIEF_ACTION_RUN_LOCALLY`. */
export const RUN_LOCALLY = 'run-locally';

/** What a cloud attempt is doing, as one word for the card's state line. */
export type CloudState = 'pushed' | 'starting' | 'running' | 'approval' | 'asking' | 'landing' | 'checking' | 'returned' | 'checks-failed' | 'held' | 'done' | 'failed' | 'cancelled';

export const CLOUD_STATE_LABEL: Record<CloudState, string> = {
  pushed: 'Pushed, waiting to start',
  starting: 'Starting the cloud session',
  running: 'Running in the cloud',
  approval: 'Waiting for your approval on claude.ai',
  asking: 'Asked a question, waiting for the answer',
  landing: 'Done; landing its result on the plan branch',
  checking: 'Landed; the intake check runs here',
  returned: 'Sent back to the session for another round',
  'checks-failed': 'Its own checks failed; nothing landed, waiting for you',
  held: 'Start held by a usage limit',
  done: 'Done',
  failed: 'Failed',
  cancelled: 'Cancelled',
};

/**
 * The state of a cloud attempt; `asking` when an open question of it waits,
 * `approval` while its session waits for the user to allow `add_repo` on
 * claude.ai (an open repo approval brief).
 */
export function cloudState(attempt: Pick<StageAttempt, 'status'> & { cloud?: CloudAttempt | null }, asking = false, approval = false): CloudState {
  const cloud = attempt.cloud;
  if (attempt.status === 'succeeded') return 'done';
  if (attempt.status === 'failed') return 'failed';
  if (attempt.status === 'cancelled') return 'cancelled';
  if (!cloud) return 'pushed';
  if (cloud.start_held) return 'held';
  if (attempt.status === 'created') return cloud.start_begun_at ? 'starting' : 'pushed';
  if (cloud.intake?.phase === 'landing') return 'landing';
  if (cloud.intake?.phase === 'checking') return 'checking';
  if (cloud.intake?.phase === 'checks-failed') return 'checks-failed';
  if (approval) return 'approval';
  if (asking) return 'asking';
  if (cloud.intake?.phase === 'returned') return 'returned';
  return 'running';
}

/** The branches a cloud attempt left on GitHub, in push order: Sambl never deletes them. */
export function cloudBranches(cloud: CloudAttempt): string[] {
  const all = [cloud.branch, cloud.result_branch, cloud.status_branch, ...(cloud.intake?.rebases ?? []).map((rebase) => rebase.branch)];
  return all.filter((branch, index) => branch && all.indexOf(branch) === index);
}

/** One repo's branches of a cloud attempt, for the card and its "delete them" list. */
export interface CloudRepoBranches {
  /** The repo, relative to the plan root ("" = a single-repo workspace's root). */
  repo: string;
  origin: string;
  /** The repo the session started in and reports through (its status branch lives there). */
  primary: boolean;
  /** `sambl/cloud/*` branches in push order. */
  branches: string[];
  /** `claude/*` branches a session's harness pushed during the attempt (never landed). */
  stray: string[];
}

/**
 * Every repo's branches of a cloud attempt. A single-repo attempt is one
 * entry. In a multi-repo one each repo has the brief branch, its
 * `-result` unless the intake found it unchanged, its own conflict
 * rebases, and only the primary (the first) the `-status` branch.
 */
export function cloudRepoBranches(cloud: CloudAttempt): CloudRepoBranches[] {
  const repos = cloud.repos ?? [];
  if (repos.length === 0) {
    return [{ repo: cloud.repo ?? '', origin: cloud.origin, primary: true, branches: cloudBranches(cloud), stray: cloud.stray_branches ?? [] }];
  }
  return repos.map((entry, index) => {
    const primary = index === 0;
    const unchanged = !!cloud.intake && !entry.result_commit;
    const all = [cloud.branch, ...(unchanged ? [] : [cloud.result_branch]), ...(primary ? [cloud.status_branch] : []), ...(entry.rebases ?? []).map((rebase) => rebase.branch)];
    return {
      repo: entry.repo,
      origin: entry.origin,
      primary,
      branches: all.filter((branch, at) => branch && all.indexOf(branch) === at),
      stray: entry.stray_branches ?? [],
    };
  });
}

/** `https://github.com/<owner>/<repo>` of a GitHub origin (https or ssh); else none. */
function githubRepoUrl(origin: string): string | undefined {
  const match = /^https:\/\/(?:www\.)?github\.com\/([^/]+)\/([^/]+?)(?:\.git)?\/?$/i.exec(origin.trim())
    ?? /^(?:ssh:\/\/)?git@github\.com[:/]([^/]+)\/([^/]+?)(?:\.git)?\/?$/i.exec(origin.trim());
  return match ? `https://github.com/${match[1]}/${match[2]}` : undefined;
}

const urlPath = (path: string) => path.split('/').map(encodeURIComponent).join('/');

/** A branch's page on GitHub, for an `https://github.com/<owner>/<repo>(.git)` origin; else none. */
export function githubBranchUrl(origin: string, branch: string): string | undefined {
  const repo = githubRepoUrl(origin);
  return repo ? `${repo}/tree/${urlPath(branch)}` : undefined;
}

/** Whether `brief` is the daemon's repo approval brief: a multi-repo session waits for `add_repo` approvals on claude.ai. */
export function isRepoApproval(brief: Brief): boolean {
  return brief.from === 'daemon' && brief.kind === 'approval' && (brief.actions ?? []).some((action) => action.id === REPO_APPROVED);
}

/** The open repo approval brief of this attempt, if its session waits for one. */
export function repoApprovalOf(briefs: readonly Brief[], attemptId: string): Brief | undefined {
  return briefs.find((brief) => brief.status === 'open' && brief.attempt_id === attemptId && isRepoApproval(brief));
}

/** The repos a multi-repo session attaches with `add_repo` (all but the primary), by their path in the workspace. */
export function attachedRepos(cloud: CloudAttempt): string[] {
  return (cloud.repos ?? []).slice(1).map((entry) => entry.repo);
}

/** Whether an open question of this attempt waits (a brief it asked, not yet answered). */
export function attemptAsking(briefs: readonly Brief[], attemptId: string): boolean {
  return briefs.some((brief) => brief.status === 'open' && brief.attempt_id === attemptId && brief.from !== 'daemon');
}

/** Where a workspace's push approval stands. */
export type PushApproval =
  | { state: 'approved'; origin: string; origins: string[]; at?: number }
  | { state: 'waiting'; briefId: string }
  | { state: 'declined'; briefId: string; at?: number }
  | { state: 'not-asked' };

/** The `cloud-push-approve` of a daemon approval brief for `workspaceId`. */
function approvalOf(brief: Brief, workspaceId: string): boolean {
  if (brief.from !== 'daemon' || brief.kind !== 'approval') return false;
  return (brief.actions ?? []).some((action) => action.command?.kind === 'cloud-push-approve' && action.command.workspace_id === workspaceId);
}

/**
 * The workspace's push approval: approved (the record), waiting (an open
 * approval brief), declined (a later "Not now" or dismissal than the last
 * "Ask again"), or not asked yet.
 */
export function pushApproval(workspaceId: string, own: WorkspaceCloudWorkers | undefined, briefs: readonly Brief[]): PushApproval {
  if (own?.push_approved) {
    const { origin, origins = [] } = own.push_approved;
    // `origins` lists every approved origin; an older record has `origin` alone.
    const all = origins.includes(origin) ? origins : [origin, ...origins];
    return { state: 'approved', origin, origins: all, at: parseTime(own.push_approved.approved_at) };
  }
  const mine = briefs.filter((brief) => approvalOf(brief, workspaceId));
  const open = mine.find((brief) => brief.status === 'open');
  if (open) return { state: 'waiting', briefId: open.id };
  const askedAgain = parseTime(own?.push_asked_again_at) ?? -Infinity;
  const declined = mine
    .filter((brief) => brief.status === 'dismissed' || (brief.status === 'answered' && brief.answer?.action !== 'allow'))
    .map((brief) => ({ brief, at: parseTime(brief.dismissed_at) ?? parseTime(brief.updated_at) }))
    .filter(({ at }) => (at ?? Infinity) > askedAgain)
    .sort((a, b) => (b.at ?? 0) - (a.at ?? 0))[0];
  if (declined) return { state: 'declined', briefId: declined.brief.id, at: declined.at };
  return { state: 'not-asked' };
}

/** Deny paths from the editor: one per line, trimmed, blanks and repeats dropped. */
export function parseDenyPaths(text: string): string[] {
  const lines = text.split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
  return lines.filter((line, index) => lines.indexOf(line) === index);
}

/** How the card words the session's own checks: self-reported, never the trusted gate. */
export const SESSION_CHECKS_LABEL: Record<CloudChecksState, string> = {
  passed: 'passed',
  failed: 'failed',
  'not-run': 'not run',
};

/** One command of the session's own checks as a line: passed, failed (exit), or not run, and how long. */
export function sessionCheckLine(check: CloudSessionCheck): string {
  const code = check.exit_code;
  const state = code === 0 ? 'passed' : code === undefined || code === null ? 'not run' : `failed, exit ${code}`;
  const ms = check.duration_ms ?? undefined;
  const took = ms === undefined ? '' : ms < 1000 ? `, ${ms} ms` : ms < 120_000 ? `, ${Math.round(ms / 1000)} s` : `, ${Math.round(ms / 60_000)} min`;
  return `${state}${took}`;
}

/**
 * The full log of a session's own checks: its page on GitHub (the `checks.log`
 * blob of its done commit) for a GitHub origin; else none (the report says how
 * to show it from the workspace repo).
 */
export function sessionChecksLogUrl(origin: string, checks: Pick<CloudSessionChecks, 'commit' | 'log'>): string | undefined {
  if (!checks.commit || !checks.log) return undefined;
  const repo = githubRepoUrl(origin);
  return repo ? `${repo}/blob/${checks.commit}/${urlPath(checks.log)}` : undefined;
}
