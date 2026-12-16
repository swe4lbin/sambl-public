/**
 * sessions-model: plan-less agent and terminal sessions. A session is a run
 * of kind `session` with no stages; its first pane is spawned by the daemon
 * on `session-create`. Worktree sessions work on `sambl/session-<n>` in a
 * checkout of their own and land like a plan; main sessions work in the
 * workspace root checkout, which plans also merge and land into. Pure; the
 * store sends the commands.
 */
import type { AgentCli, Agent as WireAgent, Run as WireRun, SessionMode, SessionState } from './wire/snapshot';
import type { AttentionItem } from './attention-model';
import type { LandingPreview } from './landing';
import { agentCliLabel, workspaceKey, type RunSummary } from './runs-model';

export type { SessionMode, SessionState };

export interface SessionSummary {
  id: string;
  title: string;
  /** Workspace folder the session belongs to. */
  root: string;
  /** Agent CLI of the first pane; null = a plain terminal. */
  agentCli: AgentCli | null;
  mode: SessionMode;
  state: SessionState;
  /** Where the panes run: the session worktree, or the root checkout. */
  cwd: string;
  /** Session branch and its base; worktree mode only. */
  branch?: string;
  baseBranch?: string;
  archived: boolean;
}

/** Attention kind of a plan merge held by a dirty main-mode session checkout. */
export const SESSION_DIRTY_CHECKOUT = 'session-dirty-checkout';

/** The daemon's mode when a session names none. */
export const DEFAULT_SESSION_MODE: SessionMode = 'worktree';

/**
 * Where a new session works unless the user picks otherwise: coding agents
 * get a worktree of their own, plain terminals run in the workspace root
 * with no branch to land or discard.
 */
export function defaultSessionMode(agentCli: AgentCli | null): SessionMode {
  return agentCli ? 'worktree' : 'main';
}

export const SESSION_MODES: { value: SessionMode; label: string }[] = [
  { value: 'worktree', label: 'Own worktree' },
  { value: 'main', label: 'Main checkout' },
];

/** Shown whenever main mode is picked: it shares the checkout plans merge into. */
export const MAIN_MODE_WARNING = 'Main mode works directly in the workspace checkout, the same one plans merge and land into. While it has uncommitted changes, plan merges wait until you commit, land or discard.';

export function isSessionRun(run: Pick<WireRun, 'kind' | 'session'>): boolean {
  return run.kind === 'session' || (!run.kind && !!run.session);
}

export function sessionFromRun(run: WireRun): SessionSummary {
  const branch = run.branches?.[0];
  return {
    id: run.id,
    title: run.title,
    root: run.root ?? '',
    agentCli: run.session?.agent_cli ?? null,
    mode: run.session?.mode ?? DEFAULT_SESSION_MODE,
    state: run.session?.state ?? 'open',
    cwd: run.session?.cwd ?? run.root ?? '',
    ...(branch ? { branch: branch.plan_branch, baseBranch: branch.base_branch } : {}),
    archived: !!run.archived,
  };
}

/** Sessions still working: not landed, discarded or archived. */
export function openSessions(sessions: readonly SessionSummary[]): SessionSummary[] {
  return sessions.filter((session) => session.state === 'open' && !session.archived);
}

/** Live while an agent or shell process runs in one of its panes. */
export function sessionLive(sessionId: string, agents: readonly Pick<WireAgent, 'run_id'>[]): boolean {
  return agents.some((agent) => agent.run_id === sessionId);
}

/**
 * When a session's panes last printed anything (`recordPaneOutput`), or
 * undefined before any output. An agent's commit shows in its pane, so
 * this is the cue to check whether the session branch moved.
 */
export function sessionOutputAt(
  sessionId: string,
  agents: readonly Pick<WireAgent, 'run_id' | 'pane_id'>[],
  paneOutputAt: Readonly<Record<string, number | undefined>>,
): number | undefined {
  let latest: number | undefined;
  for (const agent of agents) {
    const at = agent.run_id === sessionId ? paneOutputAt[agent.pane_id] : undefined;
    if (at !== undefined && (latest === undefined || at > latest)) latest = at;
  }
  return latest;
}

/**
 * Shown while a Claude pane asks whether to trust its folder and
 * auto-accept is off for the session's workspace. Claude asks once per
 * folder it hasn't seen (every new session worktree), and its preselected
 * answer can end the session. With auto-accept on (the default), the daemon
 * chooses "Yes, I trust this folder" itself (docs/c4.md, "Claude Code
 * folder trust").
 */
export const CLAUDE_TRUST_HINT = 'Claude Code is asking whether to trust this folder. Its preselected answer, "No, exit", ends the session: in the pane, press Down to choose "Yes, I trust this folder", then Enter. Auto-accept is off for this workspace (Settings).';

/** "Folder trusted" chip text and its detail: when Sambl answered the prompt, for which folder. */
export function trustAcceptedDetail(trust: { folder: string; at: string }): string {
  const at = Number(trust.at);
  const when = Number.isFinite(at) && at > 0 ? new Date(at).toLocaleString() : trust.at;
  return `Sambl chose "Yes, I trust this folder" in Claude Code's folder trust prompt for ${trust.folder} (${when}).`;
}

/** True when a Claude pane's visible screen shows its folder trust prompt. */
export function claudeTrustPromptShown(screen: string | undefined): boolean {
  return !!screen && /trust this folder/i.test(screen) && /no,\s*exit/i.test(screen);
}

/** One plan or session branch tip from `run-branch-tips`; `sha` null when unreadable. */
export interface BranchTip { repo: string; branch: string; sha: string | null }

/**
 * True when `tips` show a branch at another commit than `preview` was
 * computed for, so the landing preview (and Land) is stale. Unreadable tips
 * never count: the periodic refresh covers those.
 */
export function previewBehindTips(preview: LandingPreview | undefined, tips: readonly BranchTip[]): boolean {
  if (!preview) return tips.some((tip) => tip.sha);
  return tips.some((tip) => {
    const repo = preview.repos.find((candidate) => candidate.repo === tip.repo);
    return !!tip.sha && (!repo || repo.plan_sha !== tip.sha);
  });
}

export function sessionAgentLabel(session: Pick<SessionSummary, 'agentCli'>): string {
  return session.agentCli ? agentCliLabel(session.agentCli) : 'Terminal';
}

export function sessionModeLabel(mode: SessionMode): string {
  return mode === 'main' ? 'main checkout' : 'worktree';
}

/**
 * A New session launch the daemon is still creating (its worktree, then its
 * panes). The sidebar and the Session view show it at once, so the click
 * answers before the daemon does.
 */
export interface StartingSession {
  root: string;
  agentCli: AgentCli | null;
  mode: SessionMode;
  /** Sessions being created: more than one with "Separate sessions". */
  count: number;
}

/** "Starting Claude Code…", "Starting 2 terminals…". */
export function startingSessionTitle(starting: StartingSession): string {
  const label = sessionAgentLabel(starting);
  if (starting.count === 1) return `Starting ${starting.agentCli ? label : label.toLowerCase()}…`;
  return `Starting ${starting.count} ${starting.agentCli ? `${label} sessions` : 'terminals'}…`;
}

/** What the daemon is doing for it, in the order it happens. */
export function startingSessionStep(starting: StartingSession): string {
  const what = starting.agentCli ? agentCliLabel(starting.agentCli) : 'the shell';
  return starting.mode === 'worktree'
    ? `Creating its worktree and branch, then starting ${what}`
    : `Starting ${what} in the workspace checkout`;
}

/** What the session works on: its branch, or the root checkout. */
export function sessionBranchLabel(session: Pick<SessionSummary, 'mode' | 'branch'>): string {
  return session.mode === 'main' ? 'workspace checkout' : session.branch ?? 'branch pending';
}

/** Files the session branch changed against its base, from a landing preview; undefined until known. */
export function changedFilesCount(preview: LandingPreview | undefined): number | undefined {
  if (!preview) return undefined;
  return new Set(preview.repos.flatMap((repo) => repo.files.map((file) => `${repo.repo}\n${file}`))).size;
}

/** Why Land is unavailable for a session, or null. */
export function sessionLandDisabledReason(session: SessionSummary, conn: string, preview?: LandingPreview): string | null {
  if (session.mode === 'main') return 'This session works in the workspace checkout: commit there. There is no session branch to land.';
  if (conn !== 'live') return 'Connect to the daemon to land sessions';
  if (!session.branch) return 'The session branch does not exist yet';
  if (preview && preview.repos.every((repo) => repo.commits.length === 0)) return `Nothing to land: commit in the session first, or discard it.`;
  return null;
}

/** What Discard removes, for its confirm. */
export function discardConsequence(session: SessionSummary): string {
  return session.mode === 'main'
    ? 'Its panes close. The workspace checkout is left as it is, uncommitted changes included.'
    : `Its panes close, and its worktree (uncommitted changes included) and ${session.branch ? `branch ${session.branch}` : 'branch'} are deleted. This cannot be undone.`;
}

/** What promoting a session into a plan does, for its confirm dialog. */
export function promoteConsequence(session: SessionSummary): string {
  const who = session.agentCli
    ? `${agentCliLabel(session.agentCli)} keeps this conversation as the plan's orchestrator and can add stages to it.`
    : 'No agent runs in this session, so the plan starts an orchestrator of its own.';
  const where = session.mode === 'main'
    ? "It worked in the workspace checkout, which is left as it is: the plan's steps branch off the base branch and don't see uncommitted changes there."
    : `Uncommitted changes in its worktree are committed to ${session.branch ?? 'the session branch'} first. Steps branch off it, and landing the plan merges it into ${session.baseBranch ?? 'the base branch'}.`;
  return `The session becomes a plan with the same panes. ${who} ${where}`;
}

/** The pane a promoted session's agent keeps running in, as the daemon retitles it. */
export function promotedOrchestratorTitle(agentCli: AgentCli): string {
  return `orchestrator · ${agentCli}`;
}

export function sessionPromoteCommand(sessionId: string, title: string) {
  return { kind: 'session-promote' as const, run_id: sessionId, title: title.trim() };
}

export interface SessionCreateOptions {
  root: string;
  agentCli: AgentCli | null;
  mode?: SessionMode;
  title?: string;
  /** Panes the session starts with, 1 (the default) to 4. */
  panes?: number;
  /** Claude Code only; left out, the session follows the global setting. */
  skipPermissions?: boolean;
  /** Claude Code only: the Claude account its panes start on; left out, the workspace's. */
  claudeAccount?: string | null;
}

export function sessionCreateCommand({ root, agentCli, mode = defaultSessionMode(agentCli), title, panes = 1, skipPermissions, claudeAccount }: SessionCreateOptions) {
  return {
    kind: 'session-create' as const,
    root: root.trim(),
    mode,
    agent_cli: agentCli,
    ...(title?.trim() ? { title: title.trim() } : {}),
    ...(panes > 1 ? { panes } : {}),
    ...(agentCli === 'claude' && skipPermissions !== undefined ? { claude_skip_permissions: skipPermissions } : {}),
    ...(agentCli === 'claude' && claudeAccount ? { claude_account: claudeAccount } : {}),
  };
}

/** Workspace folders known to the UI, from plans and sessions, first seen first. */
export function workspaceRoots(runs: readonly Pick<RunSummary, 'root' | 'id' | 'workspaceArchived'>[], sessions: readonly Pick<SessionSummary, 'root' | 'id'>[]): string[] {
  const seen = new Map<string, string>();
  for (const item of [...runs.filter((run) => !run.workspaceArchived), ...sessions]) {
    const root = item.root?.trim();
    if (!root) continue;
    const key = workspaceKey(root, item.id);
    if (!seen.has(key)) seen.set(key, root);
  }
  return [...seen.values()];
}

/**
 * The open main-mode session holding a `session-dirty-checkout` item: named
 * in its label ("session <title> (<id>)"), else the one in the held plan's
 * workspace.
 */
export function sessionForAttention(
  item: Pick<AttentionItem, 'kind' | 'label' | 'runId'>,
  sessions: readonly SessionSummary[],
  runs: readonly Pick<RunSummary, 'id' | 'root'>[],
): SessionSummary | undefined {
  if (item.kind !== SESSION_DIRTY_CHECKOUT) return undefined;
  const named = sessions.find((session) => item.label.includes(`(${session.id})`));
  if (named) return named;
  const plan = runs.find((run) => run.id === item.runId);
  if (!plan?.root) return undefined;
  const key = workspaceKey(plan.root, plan.id);
  return openSessions(sessions).find((session) => session.mode === 'main' && workspaceKey(session.root, session.id) === key);
}
