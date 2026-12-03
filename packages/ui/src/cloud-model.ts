import { parseTime } from './plan-status';
import type { Brief, CloudAttempt, CloudWorkers, StageAttempt, WorkspaceCloudWorkers } from './wire/snapshot';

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

/** What a cloud attempt is doing, as one word for the card's state line. */
export type CloudState = 'pushed' | 'starting' | 'running' | 'asking' | 'landing' | 'checking' | 'returned' | 'held' | 'done' | 'failed' | 'cancelled';

export const CLOUD_STATE_LABEL: Record<CloudState, string> = {
  pushed: 'Pushed, waiting to start',
  starting: 'Starting the cloud session',
  running: 'Running in the cloud',
  asking: 'Asked a question, waiting for the answer',
  landing: 'Done; landing its result on the plan branch',
  checking: 'Landed; the intake check runs here',
  returned: 'Sent back to the session for another round',
  held: 'Start held by a usage limit',
  done: 'Done',
  failed: 'Failed',
  cancelled: 'Cancelled',
};

/** The state of a cloud attempt; `asking` when an open question of it waits. */
export function cloudState(attempt: Pick<StageAttempt, 'status'> & { cloud?: CloudAttempt | null }, asking = false): CloudState {
  const cloud = attempt.cloud;
  if (attempt.status === 'succeeded') return 'done';
  if (attempt.status === 'failed') return 'failed';
  if (attempt.status === 'cancelled') return 'cancelled';
  if (!cloud) return 'pushed';
  if (cloud.start_held) return 'held';
  if (attempt.status === 'created') return cloud.start_begun_at ? 'starting' : 'pushed';
  if (cloud.intake?.phase === 'landing') return 'landing';
  if (cloud.intake?.phase === 'checking') return 'checking';
  if (asking) return 'asking';
  if (cloud.intake?.phase === 'returned') return 'returned';
  return 'running';
}

/** The branches a cloud attempt left on GitHub, in push order: Sambl never deletes them. */
export function cloudBranches(cloud: CloudAttempt): string[] {
  const all = [cloud.branch, cloud.result_branch, cloud.status_branch, ...(cloud.intake?.rebases ?? []).map((rebase) => rebase.branch)];
  return all.filter((branch, index) => branch && all.indexOf(branch) === index);
}

/** A branch's page on GitHub, for an `https://github.com/<owner>/<repo>(.git)` origin; else none. */
export function githubBranchUrl(origin: string, branch: string): string | undefined {
  const match = /^https:\/\/(?:www\.)?github\.com\/([^/]+)\/([^/]+?)(?:\.git)?\/?$/i.exec(origin.trim())
    ?? /^(?:ssh:\/\/)?git@github\.com[:/]([^/]+)\/([^/]+?)(?:\.git)?\/?$/i.exec(origin.trim());
  return match ? `https://github.com/${match[1]}/${match[2]}/tree/${branch.split('/').map(encodeURIComponent).join('/')}` : undefined;
}

/** Whether an open question of this attempt waits (a brief it asked, not yet answered). */
export function attemptAsking(briefs: readonly Brief[], attemptId: string): boolean {
  return briefs.some((brief) => brief.status === 'open' && brief.attempt_id === attemptId && brief.from !== 'daemon');
}

/** Where a workspace's push approval stands. */
export type PushApproval =
  | { state: 'approved'; origin: string; at?: number }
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
  if (own?.push_approved) return { state: 'approved', origin: own.push_approved.origin, at: parseTime(own.push_approved.approved_at) };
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
