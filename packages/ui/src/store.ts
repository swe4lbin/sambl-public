import { create } from 'zustand';
import { PanePoolCore } from './pool-core';
import { moveStage, removeStage, acceptStage, type Stage } from './pipeline-model';
import type { ClaudeAccountStatus, MemoryLimits, PreviousPanes, RunsOn, UsageSnapshot, UserContact } from './wire/snapshot';
import { demoClaudeAccounts, type ClaudeAccountEdit, type NewClaudeAccount } from './claude-accounts-model';
import type { UsageReport } from './wire/usage_report';
import { DEMO_ACCOUNTS, demoUsage, demoUsageCase, demoUsageReport } from './demo-usage';
import { clockTime } from './usage-model';
import type { AgentCli, AttentionItem as WireAttention, Brief, BriefAnswer, Check as WireCheck, Agent as WireAgent, GlobalSettings, TestingSettings, PlanSlider, PlanSliderDefaults, KnowledgeEntry, KnowledgeProposal, KnowledgeReview, KnowledgeScope, KnowledgeSection, RiskyPath, TestCommands, OrchestrationMessage as WireMessage, Pane as WirePane, PaneSleep as WirePaneSleep, PaneTrustAccepted as WirePaneTrustAccepted, Run as WireRun, Stage as WireStage, StageAttempt as WireAttempt, Workspace as WireWorkspace, WorkspaceSettings as WireWorkspaceSettings, RepoBase, RepoSetup, SnapshotOmitted, CheckHost, WorkspaceCheckHost, WorkspaceCloudWorkers } from './wire/snapshot';
import type { CheckHostPower } from './wire/check_host_power';
import { daemonBase, fetchSnapshot, isDemo, openStream, postCmd } from './daemon';
import { isRemoteUi, useDevice } from './remote';
import { coalesce } from './coalesce';
import { liveStream, type AgentActivity } from './live-stream';
import { countByRun, deepEqual, share, shareRecord } from './selectors';
import { LANDING_CONFLICT, WAITING, resolutionKey, type AttentionItem } from './attention-model';
import { markSeen as withSeen, waitingKey, type SeenMarks } from './overview-tree';
import { resolveView } from './deep-links';
import { groupStatus, planStatus, stagesForRun, type GroupStatusSummary, type PlanStatusSummary } from './plan-status';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS, WORKSPACE_NAME_MAX, childrenOf, effectiveAgentCli, effectiveClaudeSkipPermissions, forkCommand, forkTitle, unreleasedWaits, workspaceKey, type PlanSettings, type RunSummary } from './runs-model';
import { landCommand, type LandingPreview } from './landing';
import { defaultSessionMode, isSessionRun, previewBehindTips, openSessions, promotedOrchestratorTitle, sessionCreateCommand, sessionFromRun, sessionPromoteCommand, workspaceRoots, type BranchTip, type SessionMode, type SessionSummary, type StartingSession } from './sessions-model';
import { answeredElsewhere, type BriefOutcome, type PendingAnswer } from './briefs-model';
import { demoBriefs } from './demo-briefs';
import { DEMO_ROLE_PANES, demoProduction, demoReleases, demoRoleBriefs, demoRoleCommand, demoRoleHistory, demoRoleLog, demoRoleMessages, demoRoles } from './demo-roles';
import type { RoleRef } from './roles-model';
import type { RoleInfo, RoleLogEntry } from './wire/role_info';
import type { RepoRelease, Role } from './wire/snapshot';
import type { RoleStateHistory } from './wire/role_state_history';
import type { ProdShow } from './wire/prod_show';
import type { ProdLog } from './wire/prod_log';
import type { ArchiveSuggestion, ArchiveSuggestions } from './wire/archive_suggestions';
import { KNOWLEDGE_BODY_MAX, KNOWLEDGE_TITLE_MAX, TEST_COMMANDS_TITLE, charCount, compactCommands, draftProblem, isPending, normalizeGlob } from './knowledge-model';
import type { TestLevel } from './testing-model';
import { applyStop } from './slider-model';
import { SETTLE_CAP_MS, SLOW_HINT, SLOW_MS, STAGE_LABEL, WORKER_SLOW_HINT, approvingLabel, knowledgeKey, runKey, stageKey, type Inflight, type StageAction } from './inflight';

/** Main-area views: Home (the overview the app opens on), the plan (orchestrator), the terminal board and a plan-less session. */
export type ViewMode = 'home' | 'orch' | 'work' | 'session' | 'role';
/** The view under the Overview: the one it returns to. */
export type UnderView = Exclude<ViewMode, 'home'>;
/** Overview tabs: the plan and session board, or every terminal. */
export type HomeTab = 'plans' | 'terminals';
export type Conn = 'boot' | 'live' | 'offline' | 'demo';
export type LaunchKind = 'terminal' | 'agent';
/** Where a new session goes; the default root is the selected session's or plan's workspace. */
export interface SessionLaunchOptions {
  root?: string;
  /** Defaults to main for a terminal, worktree for an agent. */
  mode?: SessionMode;
  /** One session per pane instead of one session with every pane. */
  separate?: boolean;
  /** Claude Code only: launch with skip-permissions; left out, the daemon follows Settings. */
  skipPermissions?: boolean;
  /** Claude Code only: the Claude account its panes start on; left out, the workspace's. */
  claudeAccount?: string | null;
}
/** A session land or discard in flight. */
export type SessionAction = 'land' | 'discard' | 'promote';
export type AgentKind = AgentCli;
export type TerminalFilter = 'agents' | 'terminals' | 'all';
export type PaneKind = 'agent' | 'terminal' | 'unknown';
export type HistoricalPaneKind = Exclude<PaneKind, 'unknown'>;
/** `sleeping`: the daemon stopped the pane's agent and keeps its conversation to resume (`Pane.sleeping`). */
export type PaneLifecycle = 'live' | 'stopped' | 'sleeping' | 'unknown';
/** The control a pause or resume came from; its error shows beside that control. */
export type PauseSource = 'plan' | 'home' | 'sidebar' | 'palette';
export interface PauseError { message: string; source: PauseSource; paused: boolean }
/** One plan's result in a batch archive (`runs-set-archived`): refused says why. */
export interface PlanArchiveResult { run_id: string; refused?: string | null }
/** A `run-edit`: omitted fields stay unchanged; parent "" makes the plan top-level; waits [] clears them. */
export interface PlanEdit { title?: string; parent?: string; waits?: { run_id: string; until: 'done' | 'landed' }[] }
/** Fields a resolver changes while accepting a knowledge proposal ("edit & accept"); omitted fields keep the proposal's. */
export interface KnowledgeEditFields { section?: KnowledgeSection; title?: string; body?: string; paths?: string[]; repos?: string[]; risky?: RiskyPath | null; test_commands?: TestCommands | null }
/** A direct user write (`knowledge-write`): a new entry without entryId, else a rewrite or, with retire, retirement. */
export interface KnowledgeWriteFields {
  workspaceId: string;
  entryId?: string;
  section: KnowledgeSection;
  title: string;
  body: string;
  paths?: string[];
  repos?: string[];
  /** Risky-paths entries: the glob and the level it needs. */
  risky?: RiskyPath | null;
  /** Test-commands entries: what to run per level. */
  test_commands?: TestCommands | null;
  retire?: boolean;
  /** Plan scope: undefined keeps the entry's, null makes it workspace-wide, a scope limits it to that plan and its subplans. */
  scope?: KnowledgeScope | null;
}
/** Verify an entry (it still works), or flag it stale with a reason. */
export type KnowledgeMark = { verify: true } | { staleReason: string };
/** Error-slot key of a new entry's editor in knowledgeErrors. */
export const newKnowledgeKey = (workspaceId: string) => `new:${workspaceId}`;
/** In-flight key of Wake previous panes. */
export const WAKE_PREVIOUS_KEY = 'wake-previous';
/** Error-slot key of a plan's knowledge review in knowledgeErrors. */
export const knowledgeReviewKey = (runId: string) => `review:${runId}`;
/** A plan's latest landing preview; `key` is the plan state it was fetched for. */
export interface LandPreviewState { preview?: LandingPreview; error?: string; loading: boolean; key?: string }

export interface PaneTelemetry {
  /** Latest snapshot classification; activity and binding follow current state. */
  kind: PaneKind;
  /** Monotonic identity evidence retained across snapshot/runtime changes. */
  historicalKinds?: HistoricalPaneKind[];
  lifecycle: PaneLifecycle;
  sessionId?: string;
  activityTitle?: string;
  /** While the pane sleeps: since when, why, its saved last screen, and whether it can resume. */
  sleep?: WirePaneSleep;
  /** The last time the daemon answered Claude Code's folder trust prompt in this pane. */
  trustAccepted?: WirePaneTrustAccepted;
  /** Claude Code launched with `--dangerously-skip-permissions`. */
  skipPermissions?: boolean;
  /** The Claude account its session runs under (its restart profile), by id; unset on older panes = the default one. */
  claudeAccount?: string;
  /** The account a move of its conversation waits to go to (end of its turn, or its wake), by id (`Pane.account_move`). */
  accountMove?: string;
  /** Set when that move was the daemon's, because the pane's account is at its limit or switch threshold. */
  accountMoveAuto?: boolean;
  /** Why that move waits although the pane could move (its account is not set up or at its limit now). */
  accountMoveWaits?: string;
  /** The agent CLI the pane launches, from its restart profile. */
  agentCli?: AgentCli;
  /** The PTY's size as the daemon last recorded it (launch or resize); viewers that never resize render at it. */
  size?: { cols: number; rows: number };
  /** The folder the pane runs in (its restart record): relative paths in its terminal and briefs resolve here. */
  cwd?: string;
  /** What its agent is doing, by the daemon's turns (`event: activity`); preferred over output times. */
  activity?: AgentActivity;
}

const GENERIC_TERMINAL_TITLE = /^(terminal|shell|powershell|pwsh|cmd|command prompt|bash|zsh|fish|omp|codex|claude)$/i;

export function meaningfulPaneTitle(title: string | undefined, paneTitle = ''): string | null {
  const normalized = title?.replace(/\s+/g, ' ').trim();
  if (!normalized || normalized === paneTitle.trim() || GENERIC_TERMINAL_TITLE.test(normalized)) return null;
  return normalized.slice(0, 120);
}

/**
 * Working or waiting by the daemon's word on the agent's turns
 * (`meta.activity`), else (a shell, an older daemon) by output this window
 * saw: `lastOutputAt` comes from `paneOutputAt`, kept apart from paneMeta so
 * output ticks leave paneMeta alone. Output alone misjudged panes off screen
 * (they stream nothing here) and quiet tool runs.
 */
export function paneActivityState(meta: PaneTelemetry | undefined, lastOutputAt: number | undefined, now = Date.now(), activeMs = 15_000): 'Working' | 'Waiting' | 'Stopped' | 'Sleeping' {
  if (meta?.lifecycle === 'sleeping') return 'Sleeping';
  if (meta?.lifecycle === 'stopped') return 'Stopped';
  const daemon = meta?.activity;
  if (meta?.lifecycle === 'live' && daemon && (!meta.sessionId || meta.sessionId === daemon.agentId)) {
    return daemon.state === 'working' ? 'Working' : 'Waiting';
  }
  return meta?.lifecycle === 'live' && lastOutputAt !== undefined && now - lastOutputAt <= activeMs
    ? 'Working'
    : 'Waiting';
}

/** A pane's badge. `inSession`: the pane belongs to a plan-less session, whose agent is no plan's worker (once promoted, it is the plan's orchestrator). */
export function terminalPaneRole(paneId: string, orchestratorPaneId: string | null, kind: PaneKind, inSession = false): 'Orchestrator' | 'Session' | 'Worker' | 'Shell' | 'Terminal' {
  if (paneId === orchestratorPaneId) return 'Orchestrator';
  if (kind === 'agent') return inSession ? 'Session' : 'Worker';
  if (kind === 'terminal') return 'Shell';
  return 'Terminal';
}

export function paneKindFromSnapshot(pane: Pick<WirePane, 'restart'>): PaneKind {
  if (!pane.restart) return 'unknown';
  return pane.restart.profile.binary.trim() ? 'agent' : 'terminal';
}

/** The daemon's `AgentCli::from_binary`: the executable's file stem, any case. */
export function agentCliFromBinary(binary: string | undefined): AgentCli | undefined {
  const stem = binary?.trim().split(/[\\/]/).pop()?.replace(/\.[^.]*$/, '').toLowerCase();
  return stem === 'omp' || stem === 'claude' ? stem : undefined;
}

export function mergePaneIdentity(previous: PaneTelemetry | undefined, observedKind: PaneKind): Pick<PaneTelemetry, 'kind' | 'historicalKinds'> {
  const kind = observedKind === 'unknown' ? (previous?.kind ?? 'unknown') : observedKind;
  const historicalKinds = new Set<HistoricalPaneKind>(previous?.historicalKinds);
  if (previous?.kind && previous.kind !== 'unknown') historicalKinds.add(previous.kind);
  if (observedKind !== 'unknown') historicalKinds.add(observedKind);
  return { kind, historicalKinds: [...historicalKinds] };
}

export function paneMatchesTerminalFilter(meta: PaneTelemetry | undefined, filter: TerminalFilter): boolean {
  if (filter === 'all') return true;
  const expected: HistoricalPaneKind = filter === 'agents' ? 'agent' : 'terminal';
  return meta?.kind === expected || meta?.historicalKinds?.includes(expected) === true;
}
export interface TermHandle {
  focus: () => void;
  serialize: () => string;
  readVisible: () => string;
  /** Re-fit a mounted pane after its container becomes visible. */
  refit: () => void;
  dispose: () => void;
}

export interface PoolState {
  core: PanePoolCore;
  /** Mounted xterm handles keyed by pane ID; orchestrator ownership moves between views. */
  handles: Record<string, TermHandle>;
  view: ViewMode;
  /** reconciled stage projections for every run, so switching plans never reuses stale stages */
  stages: Stage[];
  runStages: Record<string, Stage[]>;
  attempts: WireAttempt[];
  /** Rejected stage status commands, shown beside that stage's action. */
  stageStatusErrors: Record<string, string>;
  /** Plan settings command or confirming snapshot errors, keyed by run ID. */
  planSettingsErrors: Record<string, string>;
  /** Rejected `run-edit` commands (parent, waits, title), keyed by run ID. */
  planEditErrors: Record<string, string>;
  /** Plans with a `run-edit` in flight. */
  planEditPending: Record<string, boolean>;
  /** Rejected `run-set-notes` commands, keyed by run ID. */
  planNotesErrors: Record<string, string>;
  /** Plans with a `run-set-notes` in flight. */
  planNotesPending: Record<string, boolean>;
  /** Daemon-wide preferences (default agent CLI) from the latest snapshot. */
  globalSettings: GlobalSettings & { default_cli: AgentCli };
  globalSettingsError: string | null;
  /** Memory caps in effect and the machine's defaults; null from older daemons. */
  memoryLimits: MemoryLimits | null;
  /** The panes awake when the daemon last stopped (`previous_panes`); null before the first restart that recorded them, and from older daemons. */
  previousPanes: PreviousPanes | null;
  /** Claude usage per account (the snapshot's slim `usage`); null before the first reading, and from older daemons. */
  usage: UsageSnapshot | null;
  /** The registered Claude accounts and their state (the snapshot's `claude_accounts`); empty from older daemons. */
  claudeAccounts: ClaudeAccountStatus[];
  settingsOpen: boolean;
  /** Plan settings side panel in the Plan view, for the selected plan. */
  planSettingsOpen: boolean;
  /** Durable coordinator/worker inbox across runs; consumers filter by selected run. */
  messages: WireMessage[];
  /** Older messages per run the recent snapshot left out (`Snapshot.omitted`). */
  omittedMessages: Record<string, number>;
  /**
   * Fetch the full snapshot (every message, archived runs' details) instead
   * of the recent one, for the selected plan's message history. Only while
   * the Plan view's Messages tab is open: closing it, leaving the Plan view
   * or selecting another plan resets it. An archived selected plan fetches
   * full only while the Plan view shows it.
   */
  fullHistory: boolean;
  attention: AttentionItem[];
  /** Every brief of the snapshot: journaled ones, then daemon items seen as briefs. */
  briefs: Brief[];
  /** Answers sent and not yet confirmed: the brief reads as answered meanwhile (briefs-model effectiveBrief). */
  briefPending: Record<string, PendingAnswer>;
  /** Why an answer (or desk mark) was refused, by brief; shown on its card. */
  briefErrors: Record<string, string>;
  /** How this window's answer ended: `sent`, `dismissed` here, or `elsewhere` when someone answered first. */
  briefOutcome: Record<string, BriefOutcome>;
  /** Why Restore of a dismissed brief was refused (its asker is gone), by brief; shown in History. */
  briefRestoreErrors: Record<string, string>;
  /** "Wait until I'm at my desk" on daemon items, which are not journaled: kept in this window. */
  briefDesk: Record<string, true>;
  /** The brief the needs-you drawer focuses when it opens next (openBrief). */
  briefFocusId: string | null;
  /** workspace plan summaries; sessions are listed apart */
  runs: RunSummary[];
  /** Plan-less agent and terminal sessions, every state; `openSessions` lists the working ones. */
  sessions: SessionSummary[];
  /** The session the Session view shows; independent of the selected plan. */
  sessionId: string | null;
  /** The open New session dialog, by first-pane kind. */
  launchKind: LaunchKind | null;
  /** A New session the daemon is still creating; null when none. */
  sessionStarting: StartingSession | null;
  sessionCreateError: string | null;
  /** Session lands, discards and promotions in flight. */
  sessionPending: Record<string, SessionAction>;
  /** Refused session lands, discards and promotions, keyed by session ID. */
  sessionErrors: Record<string, string>;
  /** active PTY sessions for coding agents and plain terminals */
  agents: WireAgent[];
  /** The selected workspace's dedicated orchestrator pane (plan's agent CLI). */
  orchestratorPaneId: string | null;
  /** The worker pane the Plan view shows in its terminal tabs; outside Terminals the Board leaves it to the Plan view, like the orchestrator. */
  orchViewPaneId: string | null;
  orchestratorSpawnPending: boolean;
  orchestratorSpawnError: string | null;
  /** durable pane classification, observed lifecycle, and conservative xterm telemetry */
  paneMeta: Record<string, PaneTelemetry>;
  /**
   * When each pane last printed (at most one update per second per pane).
   * Apart from paneMeta so busy panes re-render only what reads output times.
   */
  paneOutputAt: Record<string, number>;
  /** Active Terminal subset; hidden worker panes remain mounted. */
  terminalFilter: TerminalFilter;
  /** spawn/bind failures keyed by paneId — shown in the placeholder */
  paneErrors: Record<string, string>;
  /**
   * Panes the daemon closed at the user's request: never re-registered by a
   * snapshot fetched before the close. Each entry goes once a snapshot no
   * longer lists the pane, so the list stays short.
   */
  closedPanes: string[];
  /** fullscreen tile; null = grid. Sidebar is outside the board, unaffected */
  maximizedId: string | null;
  /** cockpit run backing the orch view; null until a snapshot lands */
  runId: string | null;
  /** Changes only for explicit plan selection, not snapshot reconciliation. */
  selectionRevision: number;
  /** Highest daemon snapshot cursor applied; rejects out-of-order fetches. */
  snapshotCursor: number;
  /** daemon connection state; gates live commands vs demo-only mutations */
  conn: Conn;
  /** why we are not live: connection refused vs handshake mismatch */
  connReason: string | null;
  /** offline after having been live, retrying on its own: the supervisor restarts a crashed daemon */
  reconnecting: boolean;
  /** The view the Overview (Home) opened from; the main area keeps showing it underneath. */
  homeFrom: UnderView;
  /** Overview tab: Plans (the board) or Terminals (every terminal). */
  homeTab: HomeTab;
  /** Counts Overview openings: the board takes its urgency order once per opening. */
  homeOpenCount: number;
  /** Workspaces the user expanded (true) or collapsed (false), by workspace id; the sidebar and the Overview share them. */
  openGroups: Record<string, boolean>;
  /** When the user last opened each plan or session (the Overview's "new" dot), kept in localStorage. */
  seen: SeenMarks;
  /** The needs-you drawer (header pill, sidebar Briefs, palette). */
  needsOpen: boolean;
  /** The plan (or session) the drawer shows alone, with its subplans; null = everything. Cleared when it closes. */
  needsRunFilter: string | null;
  paletteOpen: boolean;
  sideOpen: boolean;
  /** Step the Plan view should expand and scroll to next; consumed by its card. */
  focusStageId: string | null;
  /** Step the Plan view should open in its step view (StepView) next; consumed by the Plan view. */
  stepViewId: string | null;
  workspaceOpen: boolean;
  workspaceError: string | null;
  /** Refused workspace renames, keyed by workspace id. */
  workspaceRenameErrors: Record<string, string>;
  /** Workspace display names, keyed by workspace id; unnamed workspaces are absent. */
  workspaceNames: Record<string, string>;
  /** The workspace whose name the sidebar is editing inline. */
  renamingWorkspaceId: string | null;
  /** The top-level plan whose inline "New subplan" form the sidebar shows. */
  subplanFormFor: string | null;
  /** The plan the Fork plan dialog forks; null = closed. */
  forkFormFor: string | null;
  /** Workspace knowledge entries (active and retired) from the snapshot. */
  knowledge: KnowledgeEntry[];
  /** Checks the daemon ran or runs itself (`sambl check`, Verify plan, after landing), oldest first. */
  checks: WireCheck[];
  /** Pending knowledge proposals from the snapshot. */
  knowledgeProposals: KnowledgeProposal[];
  /** The latest knowledge review of each plan that has one (opened after landing or a passed final verification). */
  knowledgeReviews: KnowledgeReview[];
  /** The workspace whose knowledge panel is open. */
  knowledgeWorkspace: string | null;
  /** Every workspace's roles (ADR-008), each with its latest state. */
  roles: Role[];
  /** Each workspace repo's release train (landed, not pushed). */
  releases: RepoRelease[];
  /** The role the Role page shows. */
  roleShown: RoleRef | null;
  /** Refused role and release commands, keyed by `roleKey` or `release:<workspace>:<repo>`. */
  roleErrors: Record<string, string>;
  /** Role and release commands in flight, keyed like roleErrors. */
  rolePending: Record<string, boolean>;
  /** Refused knowledge commands, keyed by proposal id, entry id, or newKnowledgeKey(workspace) for a new entry. */
  knowledgeErrors: Record<string, string>;
  commandError: string | null;
  archivePlanError: string | null;
  /** Plans with an archive or restore in flight (several may be). */
  archivingPlanIds: string[];
  /** Plans with a keep pin change in flight. */
  keepPending: Record<string, boolean>;
  /** A refused keep pin change: the plan and why. */
  keepError: { runId: string; message: string } | null;
  /** Plans worth archiving (`plan-archive-suggestions`); null until asked. Only a list: nothing archives without a click. */
  archiveSuggestions: ArchiveSuggestion[] | null;
  /** Failed pause/resume per plan, with the control that asked. */
  pauseErrors: Record<string, PauseError>;
  /** Plans with a pause or resume in flight. */
  pausePending: Record<string, boolean>;
  /** Commands in flight by target key (inflight.ts), until the snapshot shows them. */
  inflight: Record<string, Inflight>;
  /** Landing previews per plan: the header's ahead/behind and the Land dialog read them. */
  landPreviews: Record<string, LandPreviewState>;
  /** The plan whose Land dialog is open. */
  landDialogRunId: string | null;
  /** Plans with a landing in flight. */
  landPending: Record<string, boolean>;
  /** Refused landings per plan, shown in the Land dialog. */
  landErrors: Record<string, string>;
  /** Rejected base-branch choices, keyed by `${runId}
${repo}`. */
  baseBranchErrors: Record<string, string>;
  /** Workspace base branch per repo (`workspace_settings`), keyed like `workspaceKey`. */
  workspaceBases: Record<string, RepoBase[]>;
  /** Workspace overrides of `auto_accept_claude_trust` (`workspace_settings`), keyed like `workspaceKey`; absent = follow Settings. */
  workspaceClaudeTrust: Record<string, boolean>;
  /** Workspace choice of Claude account (`workspace_settings`), keyed like `workspaceKey`; absent = the global default. */
  workspaceClaudeAccount: Record<string, string>;
  /** Worktree setup command per repo (`workspace_settings`), keyed like `workspaceKey`. */
  workspaceSetups: Record<string, RepoSetup[]>;
  /** The workspace layer of the testing chain (`workspace_settings`), keyed like `workspaceKey`; absent = unset. */
  workspaceTesting: Record<string, TestingSettings>;
  /** Where a new plan's sliders start, per workspace (`plan_slider_defaults`). */
  workspaceSliderDefaults: Record<string, PlanSliderDefaults>;
  /** Each workspace's override of the machine's check host (`check_host`, docs/adr/007-remote-check-host.md), keyed like `workspaceKey`; absent = it uses the host as it is. The host itself is `globalSettings.check_host`. */
  workspaceCheckHosts: Record<string, WorkspaceCheckHost>;
  /** Each workspace's cloud worker record (`cloud_workers`: its on/off, push approval, deny paths), keyed like `workspaceKey`; absent = it follows Settings and has none. */
  workspaceCloudWorkers: Record<string, WorkspaceCloudWorkers>;
  /** A `worktree-prune` is in flight. */
  prunePending: boolean;
  /** A refused or partial `worktree-prune`, shown with the disk items. */
  pruneError: string | null;
  /** The attention item whose detail panel (base-branch choice, disk space) is open under the strip. */
  attentionDetailId: string | null;
  /** Landing conflicts with a `run-add-resolution-stage` in flight, keyed by `resolutionKey`. */
  resolutionPending: Record<string, boolean>;
  /** Refused resolution stages, keyed by `resolutionKey`. */
  resolutionErrors: Record<string, string>;
  /** Stage the daemon returned per conflict, until its item carries `stage_id`. */
  resolutionStages: Record<string, string>;
  setView: (v: ViewMode) => void;
  /** Apply a view id from outside the app (deep link, stored value). */
  openView: (raw: string | null | undefined) => void;
  setTerminalFilter: (filter: TerminalFilter) => void;
  setNeedsOpen: (open: boolean) => void;
  /** Open the drawer filtered to one plan (its subplans included) or session: a card's needs-you badge. */
  openNeedsFor: (runId: string) => void;
  setPalette: (open: boolean) => void;
  setSide: (open: boolean) => void;
  /** Open the Overview (on its Plans board unless `tab` says Terminals) and close the sidebar drawer; on the Overview, switch to `tab`. */
  goHome: (tab?: HomeTab) => void;
  /** Close the Overview, back to the view it opened from (see homeExitView). */
  leaveHome: () => void;
  /** The Overview button and Mod+Shift+D: open the Overview, or close it. */
  toggleHome: () => void;
  setHomeTab: (tab: HomeTab) => void;
  /** Expand or collapse a workspace in the sidebar and the Overview alike (kept across reloads). */
  setGroupOpen: (workspaceId: string, open: boolean) => void;
  /** Remember that the user looked at a plan or session now, with the waiting items it shows. */
  markSeen: (id: string) => void;
  setWorkspace: (open: boolean) => void;
  setSettingsOpen: (open: boolean) => void;
  setPlanSettingsOpen: (open: boolean) => void;
  /** Select a plan in the Plan view and open its settings panel. */
  openPlanSettings: (runId: string) => void;
  /** boot: demo seed behind `?demo=1`, else live connect with reconcile */
  connect: () => () => void;
  /** `force` takes a snapshot whose cursor is behind the last one: a reconnect to a restarted daemon. */
  applySnapshot: (snap: { stages: WireStage[]; panes: WirePane[]; attention: WireAttention[]; briefs?: Brief[]; runs: WireRun[]; workspaces?: WireWorkspace[]; workspace_settings?: WireWorkspaceSettings[]; knowledge?: KnowledgeEntry[]; knowledge_proposals?: KnowledgeProposal[]; knowledge_reviews?: KnowledgeReview[]; checks?: WireCheck[]; attempts: WireAttempt[]; agents: WireAgent[]; messages: WireMessage[]; artifacts: { run_id: string }[]; cursor: number; settings?: GlobalSettings; omitted?: SnapshotOmitted | null; memory?: MemoryLimits | null; previous_panes?: PreviousPanes | null; usage?: UsageSnapshot | null; claude_accounts?: ClaudeAccountStatus[]; roles?: Role[]; releases?: RepoRelease[] }, options?: { force?: boolean }) => void;
  /** Load the full message history (and archived details) while the Messages tab is open. */
  loadFullHistory: () => void;
  /** The Messages tab closed: back to the recent snapshot. */
  closeFullHistory: () => void;
  loadDemo: () => void;
  dismissAttention: (id: string) => void;
  /**
   * Answer a brief (`brief-answer`). Optimistic: it reads as answered at once
   * and rolls back with the error on its card if the daemon refuses; a brief
   * someone answered first is noted as answered elsewhere, not as an error.
   */
  answerBrief: (briefId: string, answer: BriefAnswer) => Promise<boolean>;
  /**
   * Dismiss a brief without answering (`brief-dismiss`), on every device:
   * optimistic like answerBrief; the daemon tells its agent or applies its
   * default. Someone answering first counts as answered elsewhere.
   */
  dismissBrief: (briefId: string) => Promise<boolean>;
  /** Dismiss several briefs at once (the drawer's Updates "Clear all"), each as dismissBrief, with one snapshot refresh after; how many were dismissed. */
  dismissBriefs: (briefIds: readonly string[]) => Promise<number>;
  /** Reopen a dismissed brief (`brief-restore`); refused once its asker is gone (briefRestoreErrors). */
  restoreBrief: (briefId: string) => Promise<boolean>;
  /** "Wait until I'm at my desk": keep the brief open and mark it needs_desk. */
  markBriefForDesk: (briefId: string) => void;
  /** Open the needs-you drawer at one brief, to answer it in place. */
  openBrief: (briefId: string) => void;
  /**
   * Open a brief in context (a /brief/<id> deep link, a notification click):
   * its plan selected (or its session), the drawer open and the brief focused.
   */
  focusBrief: (briefId: string) => void;
  /** Dismiss an informational item (daemon-restarted, memory-limit, over-budget), in the journal too when live. */
  dismissDaemonRestart: (id: string) => void;
  /** Wake, once, the panes that were awake before the last daemon restart and still sleep (`panes-wake-previous`). */
  wakePreviousPanes: () => void;
  /** Type the stall nudge into a running attempt's worker again. */
  nudgeAttempt: (attemptId: string) => void;
  /** Type the text held for an agent's pane although Sambl does not recognise its input box (`input-held` with `typeAnyway`). */
  typeAnyway: (agentId: string) => void;
  /** Stop a running attempt's worker and start its step again in a new attempt. */
  restartAttempt: (attemptId: string) => void;
  /**
   * Answer a merge held for risky paths (`attempt-risky-resolve`): raise the
   * step to the level they need (a live worker is told, else the step reruns
   * at it), or with acceptRisk merge them at the step's level.
   */
  resolveRisky: (attemptId: string, acceptRisk: boolean) => void;
  /** The commands below resolve to the daemon's refusal (also shown on the step) or null. */
  stageMove: (id: string, to: number) => Promise<string | null>;
  stageRemove: (id: string) => Promise<string | null>;
  /** Approve a proposed step; runId defaults to the selected plan. */
  stageAccept: (id: string, runId?: string) => Promise<string | null>;
  /** Approve steps one after another, counting them in inflight[runKey(runId, 'accept-all')]. */
  stageAcceptAll: (ids: string[], runId?: string) => Promise<void>;
  /** `runsOn`: where its worker runs, sent only when chosen (cloud workers on). */
  stageAdd: (kind: string, title?: string, spec?: string, parallelGroup?: string, runsOn?: RunsOn) => void;
  stageInsert: (kind: string, to: number) => void;
  /** Start/retry (running) or finish a step; runId defaults to the selected plan. */
  stageStatus: (id: string, status: 'running' | 'done', runId?: string) => Promise<string | null>;
  /** `runsOn` is sent only when it changes the step's choice. */
  stageEdit: (id: string, fields: { kind: string; title: string; spec: string; parallelGroup?: string; runsOn?: RunsOn }) => Promise<string | null>;
  /** Set a step's testing level as the user (any level; `null` = back to the plan's default) with a one-line reason. */
  stageSetTestLevel: (id: string, level: TestLevel | null, reason: string) => void;
  /** Where a step's worker runs (`runs_on`): "Run locally" on a held cloud step. */
  stageSetRunsOn: (id: string, runsOn: RunsOn) => void;
  /** Run a cloud step here instead (`stage-run-locally`): local from now on, its waiting cloud attempt cancelled, a failed step queued again. Resolves null once accepted, else the refusal. */
  stageRunLocally: (runId: string, stageId: string) => Promise<string | null>;
  /** Start a cloud attempt's session again after a usage limit held it (`cloud-start-retry`). Resolves null once accepted, else the refusal. */
  cloudStartRetry: (attemptId: string) => Promise<string | null>;
  /** Archive or restore a plan; others may be in flight meanwhile. */
  archivePlan: (planId?: string, archived?: boolean) => void;
  /**
   * Archive several plans in one batch request (`runs-set-archived`: the
   * Overview's Tidy up, Archive all); single archives go on meanwhile.
   * Resolves each plan's result (refused: why), or null when the request
   * failed (archivePlanError says why).
   */
  archivePlans: (planIds: string[]) => Promise<PlanArchiveResult[] | null>;
  /** Pin a plan to keep it, or take the pin off (`run-set-kept`). Resolves null once accepted, else the refusal (also in keepError). */
  setPlanKept: (runId: string, kept: boolean) => Promise<string | null>;
  /** Ask the daemon which plans are worth archiving (`plan-archive-suggestions`) into archiveSuggestions. */
  loadArchiveSuggestions: () => Promise<void>;
  /** Pause a plan: nothing new starts. `stopWorkers` also stops its running workers (their steps go back to queued). */
  pausePlan: (runId: string, options?: { stopWorkers?: boolean; source?: PauseSource }) => void;
  resumePlan: (runId: string, options?: { source?: PauseSource }) => void;
  clearPauseError: (runId: string) => void;
  archiveWorkspace: (workspaceId: string, archived: boolean) => void;
  /**
   * Set a workspace's display name (`workspace-rename`); "" restores the
   * folder name. Only the label changes. Resolves null once accepted, else
   * the refusal, which also lands in workspaceRenameErrors.
   */
  renameWorkspace: (workspaceId: string, name: string) => Promise<string | null>;
  /** Open (or with null, close) the sidebar's inline name editor for a workspace. */
  setRenamingWorkspace: (workspaceId: string | null) => void;
  /** Open (or with null, close) the sidebar's inline "New subplan" form under a plan. */
  setSubplanForm: (runId: string | null) => void;
  /** Open (or with null, close) the Fork plan dialog for a plan. */
  setForkForm: (runId: string | null) => void;
  /**
   * Fork a plan into a new paused plan (`run-fork`), then open the fork.
   * Resolves null once forked, else the refusal. Demo mode forks locally.
   */
  forkPlan: (runId: string, title: string, includeUnfinished: boolean) => Promise<string | null>;
  /** Open a workspace's knowledge panel; null closes it. */
  openKnowledge: (workspaceId: string | null) => void;
  /** Open a role's page (closing the Overview). */
  openRole: (workspaceId: string, roleId: string) => void;
  /**
   * A role command as the user (`role-edit`, `role-save`, `role-revert`),
   * or a release one (`release-propose`), tracked under `key` in
   * rolePending and roleErrors. Resolves null once done, else the refusal.
   * Demo mode applies it locally where it can.
   */
  roleCommand: (key: string, params: Record<string, unknown>) => Promise<string | null>;
  /** A role's state history (`role-state-history`) or log (`role-show --log`); null when not live or refused. */
  fetchRoleHistory: (workspaceId: string, roleId: string) => Promise<RoleStateHistory | null>;
  /** The workspace's production config with each command's last run, and its runs and pushes (`workspace-prod-show`, `prod-log`); null when unreachable. */
  fetchProduction: (workspaceId: string) => Promise<{ show: ProdShow; log: ProdLog } | null>;
  fetchRoleLog: (workspaceId: string, roleId: string) => Promise<RoleLogEntry[] | null>;
  /**
   * Accept (optionally with edits) or reject a pending proposal
   * (`knowledge-resolve`). Resolves null once accepted, else the refusal,
   * which also lands in knowledgeErrors under the proposal id.
   */
  resolveKnowledge: (proposalId: string, accept: boolean, edit?: KnowledgeEditFields, note?: string) => Promise<string | null>;
  /** Add, rewrite or retire an entry as the user (`knowledge-write`). Resolves null or the refusal. */
  writeKnowledge: (write: KnowledgeWriteFields) => Promise<string | null>;
  /** Verify an entry or flag it stale (`knowledge-mark`). Resolves null or the refusal. */
  markKnowledge: (entryId: string, mark: KnowledgeMark) => Promise<string | null>;
  /** Pin an entry (it goes in full into every brief, first) or unpin it (`knowledge-pin`); the user only. Resolves null or the refusal. */
  pinKnowledge: (entryId: string, pinned: boolean) => Promise<string | null>;
  /** Reopen a plan's closed knowledge review for its orchestrator (`knowledge-review` with reopen). Resolves null or the refusal. */
  reopenKnowledgeReview: (runId: string) => Promise<string | null>;
  setPlanSettings: (planId: string, settings: PlanSettings) => void;
  /**
   * Apply (writes the suggested stop, as `run-set-settings` does) or dismiss
   * the orchestrator's open suggestion for one slider
   * (`run-resolve-slider-suggestion`). Resolves null or the refusal.
   */
  resolveSliderSuggestion: (runId: string, slider: PlanSlider, apply: boolean) => Promise<string | null>;
  /**
   * Edit a plan's title, parent ("" = top-level) or waits (`run-edit`);
   * omitted fields stay. Resolves true once the daemon accepted it; a
   * refusal (empty title, cycle, depth, not a sibling) lands in planEditErrors.
   */
  editPlan: (runId: string, edit: PlanEdit) => Promise<boolean>;
  /**
   * Replace a plan's notes ("" clears them) as the user (`run-set-notes`).
   * Resolves true once the daemon accepted them; a refusal (a secret, too
   * long) lands in planNotesErrors.
   */
  setPlanNotes: (runId: string, notes: string) => Promise<boolean>;
  /** Ask the daemon what landing a plan would do; `key` records the plan state it is for. */
  fetchLandPreview: (runId: string, key?: string) => Promise<LandingPreview | null>;
  /**
   * Re-fetch a plan's landing preview once its branch tips moved
   * (`run-branch-tips`, which the daemon reads from ref files without git).
   * At most one check per TIP_CHECK_MS per plan; a call inside that window
   * runs once at its end.
   */
  checkBranchTips: (runId: string, key?: string) => void;
  /** Open a plan's Land dialog in the Plan view. */
  openLand: (runId: string) => void;
  closeLand: () => void;
  /** Land a plan with the base and plan SHAs its preview showed. Resolves true once landed. */
  landPlan: (runId: string, preview: LandingPreview) => Promise<boolean>;
  /**
   * Choose the base branch for one repo ("" = single-repo workspace): for
   * the plan (`run-set-base-branch`) or every plan of its workspace
   * (`workspace-set-base-branch`). Resolves true once the daemon accepted it.
   */
  setBaseBranch: (runId: string, repo: string, branch: string, createLocal?: boolean, scope?: 'plan' | 'workspace') => Promise<boolean>;
  /** Workspace default base for one repo (`workspace-set-base-branch`). Resolves null once accepted, else the refusal. */
  setWorkspaceBaseBranch: (workspaceId: string, repo: string, branch: string, createLocal?: boolean) => Promise<string | null>;
  /** Workspace choice for answering Claude Code's folder trust prompt (`workspace-set-claude-trust`); null follows Settings. Resolves null once accepted, else the refusal. */
  setWorkspaceClaudeTrust: (workspaceId: string, autoAccept: boolean | null) => Promise<string | null>;
  /** Workspace Claude account (`workspace-set-claude-account`); null follows the global default. Resolves null once accepted, else the refusal. */
  setWorkspaceClaudeAccount: (workspaceId: string, account: string | null) => Promise<string | null>;
  /** Replace the workspace layer of the testing chain (`workspace-set-testing`); resolves to a refusal or null. */
  setWorkspaceTesting: (workspaceId: string, testing: TestingSettings) => Promise<string | null>;
  /** Where a new plan's sliders start in the workspace (`workspace-set-plan-slider-defaults`); resolves to a refusal or null. */
  setWorkspaceSliderDefaults: (workspaceId: string, defaults: PlanSliderDefaults) => Promise<string | null>;
  /** A repo's worktree setup command (`workspace-set-setup-command`); "" removes it, a null timeout is the default. Resolves null once accepted, else the refusal. */
  setWorkspaceSetupCommand: (workspaceId: string, repo: string, command: string, timeoutSecs: number | null) => Promise<string | null>;
  /** Set or (with null) remove the machine's remote check host (`set-check-host`). Resolves null once accepted, else the refusal. */
  setCheckHost: (host: CheckHost | null) => Promise<string | null>;
  /** Register a Claude account (`claude-account-add`): its folder, the copy of Main's settings, a login brief. Resolves null once accepted, else the refusal. */
  addClaudeAccount: (account: NewClaudeAccount) => Promise<string | null>;
  /** Rename a Claude account or turn it on or off (`claude-account-edit`). Resolves null once accepted, else the refusal. */
  editClaudeAccount: (accountId: string, edit: ClaudeAccountEdit) => Promise<string | null>;
  /** Open a Claude account's setup terminal (`claude-account-setup`), in the selected plan. Resolves null once accepted, else the refusal. */
  openClaudeAccountSetup: (accountId: string) => Promise<string | null>;
  /** Set or (with null) remove a workspace's override of the check host (`workspace-set-check-host`). Resolves null once accepted, else the refusal. */
  setWorkspaceCheckHost: (workspaceId: string, own: WorkspaceCheckHost | null) => Promise<string | null>;
  /** A workspace's cloud workers on, off or (null) following Settings (`workspace-set-cloud-workers`). Resolves null once accepted, else the refusal. */
  setWorkspaceCloudWorkers: (workspaceId: string, enabled: boolean | null) => Promise<string | null>;
  /** Replace a workspace's own secret paths the cloud preflight refuses (`workspace-set-cloud-deny-paths`). Resolves null once accepted, else the refusal. */
  setWorkspaceCloudDenyPaths: (workspaceId: string, denyPaths: string[]) => Promise<string | null>;
  /** Ask the push approval brief again after a "Not now" (`cloud-push-ask-again`). Resolves null once accepted, else the refusal. */
  cloudPushAskAgain: (workspaceId: string) => Promise<string | null>;
  /** Fetch the snapshot again now (after a command whose effect the stream may bring late). */
  reloadSnapshot: () => void;
  /** The check host's power (`check-host-power`): its state, or power it on or off now. Rejects with the refusal. */
  checkHostPower: (action?: 'status' | 'on' | 'off') => Promise<CheckHostPower>;
  /** Open (or with null, close) an item's detail panel under the strip, leaving Home for its plan. */
  openAttentionDetail: (id: string | null) => void;
  /** Remove worktrees the stale-worktrees report lists. Resolves true once all are gone. */
  pruneWorktrees: (paths: string[]) => Promise<boolean>;
  /**
   * Add (or find the unfinished) stage that resolves a plan's landing
   * conflict (`run-add-resolution-stage`); `repo` for multi-repo plans.
   * Resolves the stage id once the daemon accepted it, else null.
   */
  addResolutionStage: (runId: string, repo?: string) => Promise<string | null>;
  /** Replaces the daemon-wide settings; fields left out keep their current values. */
  setGlobalSettings: (settings: Partial<GlobalSettings>) => void;
  /** Agent CLI for a plan: its override, else the global default. */
  agentCliFor: (runId: string | null) => AgentKind;
  /** Claude Code skip-permissions for a plan: its override, else the global setting. */
  claudeSkipPermissionsFor: (runId: string | null) => boolean;
  deletePlan: () => void;
  ensureOrchestrator: () => void;
  ensure: (id: string, runId: string, title: string) => void;
  attachInstance: (id: string, h: TermHandle) => () => void;
  recordPaneTitle: (id: string, title: string) => void;
  recordPaneOutput: (id: string, at?: number) => void;
  /** The daemon's activity map (`event: activity`): each pane's entry, or none. */
  applyActivity: (panes: Record<string, AgentActivity>) => void;
  focusPane: (id: string) => void;
  /** Select a pane's plan, show it in the Terminals view, and focus it. */
  openPane: (id: string) => void;
  /** Select a plan; callers may retain their current view. */
  selectRun: (runId: string, view?: ViewMode) => void;
  /** Open a plan in the Plan view with one step expanded. */
  openStage: (runId: string, stageId: string) => void;
  /** Open a plan in the Plan view with one step in its wide step view (details beside its terminal). */
  openStepView: (runId: string, stageId: string) => void;
  /** Open a plan in the Plan view with its orchestrator terminal focused, to answer a worker. */
  replyInPlan: (runId: string) => void;
  /**
   * Answer an agent that waits for a reply (a `waiting` item; notification
   * clicks too): open that agent's own terminal with the cursor in it.
   */
  replyToAgent: (item: Pick<AttentionItem, 'runId' | 'agentId' | 'paneId' | 'stageId' | 'attemptId'>) => void;
  /**
   * mint a run from a folder, as a subplan when `parent` is given; runId comes from the next snapshot.
   * `workspaceName` names the workspace only when the folder starts a new one.
   */
  /** `testing`: the new plan's testing layer, e.g. from a preset (`presetTesting`). */
  /**
   * `run-create`, then the plan's other `settings` (when given) with
   * `run-set-settings` as soon as the new plan is in the snapshot. Resolves
   * null once the plan is created, else the refusal.
   */
  createRun: (name: string, root: string, baseBranches?: RepoBase[], parent?: string, workspaceName?: string, testing?: TestingSettings, settings?: PlanSettings) => Promise<string | null>;
  /** attention Resolve: release the lease through the daemon, then drop it */
  resolveAttention: (id: string) => void;
  /** tile send row → live agent stdin; no-op unless live + bound. A refusal lands in commandError. */
  sendToPane: (paneId: string, text: string) => void;
  /**
   * tile × : pane-close intent (kills bound agent, drops pane row). Live, the
   * pane stays until the daemon accepted the close; a refusal lands in
   * commandError and the pane keeps running.
   */
  closePane: (paneId: string) => void;
  /** Panes with a pane-close in flight. */
  paneClosing: Record<string, boolean>;
  /** Stop a live pane's agent and keep its conversation (`pane-sleep`). */
  sleepPane: (paneId: string) => void;
  /** Resume a sleeping pane's conversation (`pane-wake`); `fresh` starts a new one when there is none to resume. */
  wakePane: (paneId: string, fresh?: boolean) => void;
  /** Move a Claude pane's conversation to another account (`pane-move-account`): now when idle, else at its turn end or wake; its own account calls a waiting move off. */
  moveAccount: (paneId: string, accountId: string) => void;
  /** Sleep and wake commands in flight, by pane. */
  panePending: Record<string, 'sleep' | 'wake' | 'move'>;
  /** Refused sleep and wake commands, by pane. */
  paneSleepErrors: Record<string, string>;
  /** tile ⤢ : fullscreen one terminal, sidebar stays */
  toggleMaximize: (paneId: string) => void;
  /**
   * Open one or more sessions, each a plain shell or coding-agent CLI, with no
   * plan needed (`session-create`). Only the orchestrator pane is plan-bound.
   */
  spawnTerminals: (kind: LaunchKind, count: number, agent?: AgentKind, role?: 'orchestrator', options?: SessionLaunchOptions) => void;
  /** Open (or with null, close) the New session dialog. */
  setLaunch: (kind: LaunchKind | null) => void;
  /** Show a session and its panes in the Session view. */
  selectSession: (sessionId: string) => void;
  /** Land a worktree session's branch into its base (`session-land`). Resolves true once landed. */
  landSession: (sessionId: string) => Promise<boolean>;
  /** End a session, deleting its worktree and branch in worktree mode (`session-discard`). Resolves true once gone. */
  discardSession: (sessionId: string) => Promise<boolean>;
  /**
   * Turn a session into a plan with the same ID (`session-promote`), then open
   * it in the Plan view: its agent pane is that plan's orchestrator. Resolves
   * true once promoted.
   */
  promoteSession: (sessionId: string, title: string) => Promise<boolean>;
};

const DEMO_STAGES: Stage[] = [
  { id: 'st-arch', kind: 'architect', title: 'Survey retry literals', spec: 'List every hard-coded retry delay and attempt count in the case-notes handlers.\n\nAcceptance: a table of file, line, value and the policy it should use, in `docs/retry-survey.md`.', status: 'done', done: 4, total: 4, owner: 'omp', accepted: true },
  { id: 'st-impl', kind: 'implementor', title: 'Replace literals in case notes', spec: 'Replace the retry literals the survey found with the shared `RetryPolicy` (exponential backoff, capped, with jitter).\n\n- `src/retry.ts`: one `delayFor(attempt)` built on `base`, `factor`, `capMs` and `jitter`.\n- Case-notes handlers call it instead of `base * attempt`.\n- Keep the public error shape.\n\nAcceptance: `npx vitest run src/retry.test.ts` green with tests for the cap and the jitter range; no literal delay left in `src/handlers/`.', status: 'running', done: 3, total: 8, owner: 'omp', accepted: true },
  { id: 'st-rev', kind: 'reviewer', title: 'Review handler diffs', spec: '', status: 'queued', done: 0, total: 5, owner: 'omp', accepted: true },
  { id: 'st-par', kind: 'parity-sweep', title: 'Re-run parity sweep', spec: '', status: 'queued', done: 0, total: 19, owner: 'omp', accepted: true },
  { id: 'st-bt', kind: 'browser-test', title: 'Browser smoke on admin pages', spec: '', status: 'queued', done: 0, total: 3, owner: 'omp', accepted: false },
];
const DEMO_STAGES_BY_RUN: Record<string, Stage[]> = {
  'run-214': DEMO_STAGES,
  'run-213': [
    { id: 'st-endpoint', kind: 'architect', title: 'Map endpoint regressions', spec: '', status: 'done', done: 5, total: 5, owner: 'omp', accepted: true },
    { id: 'st-contract', kind: 'reviewer', title: 'Resolve API contract blockers', spec: '', status: 'running', done: 2, total: 6, owner: 'omp', accepted: true },
    { id: 'st-smoke', kind: 'browser-test', title: 'Run endpoint smoke tests', spec: '', status: 'queued', done: 0, total: 4, owner: 'omp', accepted: true },
  ],
  'run-212': [
    { id: 'st-loop', kind: 'implementor', title: 'Fix retry loop', spec: '', status: 'done', done: 2, total: 2, owner: 'omp', accepted: true },
    { id: 'st-verify', kind: 'verify', title: 'Verify failure recovery', spec: '', status: 'failed', done: 0, total: 4, owner: 'omp', accepted: true },
  ],
  'run-215': [
    { id: 'st-audit', kind: 'architect', title: 'Audit checkout flow', spec: '', status: 'done', done: 3, total: 3, owner: 'omp', accepted: true },
    { id: 'st-price', kind: 'implementor', title: 'Extract price helpers', spec: '', status: 'done', done: 4, total: 4, owner: 'omp', accepted: true },
    { id: 'st-layout', kind: 'implementor', title: 'Draft cart layout', spec: '', status: 'done', done: 2, total: 2, owner: 'omp', accepted: true },
    { id: 'st-summary', kind: 'implementor', title: 'Build cart summary', spec: '', status: 'running', done: 5, total: 9, owner: 'claude', accepted: true, parallelGroup: 'cart-ui' },
    { id: 'st-payment', kind: 'implementor', title: 'Build payment form', spec: '', status: 'running', done: 2, total: 6, owner: 'omp', accepted: true, parallelGroup: 'cart-ui' },
    { id: 'st-events', kind: 'implementor', title: 'Wire analytics events', spec: '', status: 'queued', done: 0, total: 5, owner: 'omp', accepted: true },
    { id: 'st-browsers', kind: 'browser-test', title: 'Cross-browser pass', spec: '', status: 'queued', done: 0, total: 4, owner: 'omp', accepted: true },
    { id: 'st-notes', kind: 'brief', title: 'Release notes', spec: '', status: 'queued', done: 0, total: 1, owner: 'omp', accepted: true },
  ],
  // A fork of "Checkout redesign": its done steps, the rest queued again, paused.
  'run-216': [
    { id: 'st-fork-audit', kind: 'architect', title: 'Audit checkout flow', spec: '', status: 'done', done: 3, total: 3, owner: 'omp', accepted: true },
    { id: 'st-fork-price', kind: 'implementor', title: 'Extract price helpers', spec: '', status: 'done', done: 4, total: 4, owner: 'omp', accepted: true },
    { id: 'st-fork-layout', kind: 'implementor', title: 'Draft cart layout', spec: '', status: 'done', done: 2, total: 2, owner: 'omp', accepted: true },
    { id: 'st-fork-summary', kind: 'implementor', title: 'Build cart summary', spec: '', status: 'queued', done: 0, total: 9, owner: 'omp', accepted: true },
    { id: 'st-fork-payment', kind: 'implementor', title: 'Build payment form with Stripe Elements', spec: '', status: 'queued', done: 0, total: 6, owner: 'omp', accepted: true },
  ],
  'run-211': [
    { id: 'st-tailwind', kind: 'implementor', title: 'Upgrade Tailwind packages', spec: '', status: 'done', done: 4, total: 4, owner: 'omp', accepted: true },
    { id: 'st-visual', kind: 'browser-test', title: 'Check visual regressions', spec: '', status: 'done', done: 2, total: 2, owner: 'omp', accepted: true },
  ],
  // A long plan in progress: eight steps done, a parallel pair running (the Plan view folds the done ones and follows the current step).
  'run-217': [
    { id: 'st-sr-audit', kind: 'architect', title: 'Audit search queries', spec: '', status: 'done', done: 3, total: 3, owner: 'omp', accepted: true },
    { id: 'st-sr-schema', kind: 'architect', title: 'Index schema v2', spec: '', status: 'done', done: 3, total: 3, owner: 'omp', accepted: true },
    { id: 'st-sr-tokens', kind: 'implementor', title: 'Tokenizer for Swedish compounds', spec: '', status: 'done', done: 3, total: 3, owner: 'omp', accepted: true, parallelGroup: 'index' },
    { id: 'st-sr-ingest', kind: 'implementor', title: 'Batch ingest worker', spec: '', status: 'done', done: 3, total: 3, owner: 'omp', accepted: true, parallelGroup: 'index' },
    { id: 'st-sr-backfill', kind: 'implementor', title: 'Backfill old documents', spec: '', status: 'done', done: 3, total: 3, owner: 'omp', accepted: true },
    { id: 'st-sr-ranking', kind: 'implementor', title: 'Ranking signals', spec: '', status: 'done', done: 3, total: 3, owner: 'omp', accepted: true },
    { id: 'st-sr-facets', kind: 'implementor', title: 'Facet counts', spec: '', status: 'done', done: 3, total: 3, owner: 'omp', accepted: true },
    { id: 'st-sr-api', kind: 'implementor', title: 'Search API v2 endpoints', spec: '', status: 'done', done: 3, total: 3, owner: 'omp', accepted: true },
    { id: 'st-sr-ui-box', kind: 'implementor', title: 'Search box with suggestions', spec: '', status: 'running', done: 1, total: 3, owner: 'omp', accepted: true, parallelGroup: 'search-ui' },
    { id: 'st-sr-ui-results', kind: 'implementor', title: 'Results list and filters', spec: '', status: 'running', done: 1, total: 3, owner: 'omp', accepted: true, parallelGroup: 'search-ui' },
    { id: 'st-sr-perf', kind: 'verify', title: 'Query latency budget', spec: '', status: 'queued', done: 0, total: 3, owner: 'omp', accepted: true },
    { id: 'st-sr-e2e', kind: 'browser-test', title: 'Search e2e pass', spec: '', status: 'queued', done: 0, total: 3, owner: 'omp', accepted: true },
    { id: 'st-sr-cutover', kind: 'implementor', title: 'Cut over and drop old index', spec: '', status: 'queued', done: 0, total: 3, owner: 'omp', accepted: true },
    { id: 'st-sr-notes', kind: 'brief', title: 'Release notes', spec: '', status: 'queued', done: 0, total: 3, owner: 'omp', accepted: true },
  ],
  // A done plan: every step finished and landed (the Plan view shows its compact overview).
  'run-218': [
    { id: 'st-bx-audit', kind: 'architect', title: 'Audit invoice exports', spec: '', status: 'done', done: 3, total: 3, owner: 'omp', accepted: true },
    { id: 'st-bx-format', kind: 'architect', title: 'CSV column contract', spec: '', status: 'done', done: 3, total: 3, owner: 'omp', accepted: true },
    { id: 'st-bx-query', kind: 'implementor', title: 'Export query with paging', spec: '', status: 'done', done: 3, total: 3, owner: 'omp', accepted: true },
    { id: 'st-bx-writer', kind: 'implementor', title: 'Streaming CSV writer', spec: '', status: 'done', done: 3, total: 3, owner: 'omp', accepted: true },
    { id: 'st-bx-vat', kind: 'implementor', title: 'VAT and currency columns', spec: '', status: 'done', done: 3, total: 3, owner: 'omp', accepted: true },
    { id: 'st-bx-ui', kind: 'implementor', title: 'Export button and dialog', spec: '', status: 'done', done: 3, total: 3, owner: 'omp', accepted: true, parallelGroup: 'export-ui' },
    { id: 'st-bx-mail', kind: 'implementor', title: 'Mail the file when ready', spec: '', status: 'done', done: 3, total: 3, owner: 'omp', accepted: true, parallelGroup: 'export-ui' },
    { id: 'st-bx-tests', kind: 'verify', title: 'Export contract tests', spec: '', status: 'done', done: 3, total: 3, owner: 'omp', accepted: true },
    { id: 'st-bx-docs', kind: 'brief', title: 'Admin docs for exports', spec: '', status: 'skipped', done: 0, total: 3, owner: 'omp', accepted: true },
    { id: 'st-bx-verify', kind: 'verify', title: 'Verify plan', spec: '', status: 'done', done: 3, total: 3, owner: 'omp', accepted: true, autoAdded: true },
  ],
  // A parent plan with three subplans; "Admin UI" waits for "Admin API".
  'run-220': [],
  'run-221': [
    { id: 'st-api-schema', kind: 'architect', title: 'Design admin API schema', spec: '', status: 'done', done: 3, total: 3, owner: 'omp', accepted: true },
    { id: 'st-api-routes', kind: 'implementor', title: 'Implement admin routes', spec: '', status: 'running', done: 2, total: 5, owner: 'omp', accepted: true },
    { id: 'st-api-tests', kind: 'verify', title: 'API contract tests', spec: '', status: 'queued', done: 0, total: 3, owner: 'omp', accepted: true },
  ],
  'run-222': [
    { id: 'st-ui-shell', kind: 'implementor', title: 'Admin shell and routing', spec: '', status: 'queued', done: 0, total: 4, owner: 'omp', accepted: true },
    { id: 'st-ui-tables', kind: 'implementor', title: 'User and tenant tables', spec: '', status: 'queued', done: 0, total: 6, owner: 'omp', accepted: true },
  ],
  'run-223': [
    { id: 'st-docs-outline', kind: 'brief', title: 'Admin guide outline', spec: '', status: 'done', done: 1, total: 1, owner: 'omp', accepted: true },
    { id: 'st-docs-screens', kind: 'brief', title: 'Screenshots and captions', spec: '', status: 'queued', done: 0, total: 2, owner: 'omp', accepted: true },
  ],
};

/** Whether two workspace name maps hold the same names. */
function sameNames(a: Record<string, string>, b: Record<string, string>): boolean {
  const keys = Object.keys(b);
  return Object.keys(a).length === keys.length && keys.every((key) => a[key] === b[key]);
}

/** Demo: the machine's remote Linux box (docs/adr/007-remote-check-host.md); repo-a keeps its e2e scripts here. */
const DEMO_CHECK_HOST_WORKSPACE = 'root:c:/demo/repo-a';
const DEMO_CHECK_HOST: CheckHost = {
  destination: 'sambl@51.15.1.2', base_dir: '/srv/sambl', slots: 2,
  enabled: true,
  power: { provider: { kind: 'scaleway', zone: 'nl-ams-1', server_id: '11111111-2222-3333-4444-555555555555' }, power_on: 'auto', idle_minutes: 30 },
};
const DEMO_WORKSPACE_CHECK_HOST: WorkspaceCheckHost = { enabled: true, local_commands: ['node scripts/verify-*-e2e.mjs'] };

/** Demo: the power of the check host, as the daemon would report it. */
function demoCheckHostPower(host: CheckHost | null | undefined, action: 'status' | 'on' | 'off'): CheckHostPower {
  return {
    host_id: 'demo1a2b3c4d', destination: host?.destination ?? '',
    ...(host?.power ? {
      provider: `Scaleway server ${host.power.provider.server_id} in ${host.power.provider.zone}`,
      state: action === 'off' ? 'stopping' as const : action === 'on' ? 'starting' as const : 'up' as const,
      since: String(Date.now()), token_set: true, token_file: 'C:\\demo\\data\\check-hosts\\scaleway-token',
      power_on: host.power.power_on ?? 'auto', idle_minutes: host.power.idle_minutes ?? 30,
    } : {}),
  };
}

/** Demo checks of run-214: one ran on the check host, one fell back to this PC. */
function demoChecks(): WireCheck[] {
  const at = (minutes: number) => String(Date.now() - minutes * 60_000);
  const commands = [
    { command: 'npm ci --prefer-offline', dir: 'C:\\demo\\repo-a', kind: 'setup' as const, remote: true },
    { command: 'npm test', dir: 'C:\\demo\\repo-a', remote: true },
  ];
  const base = { run_id: 'run-214', purpose: 'attempt' as const, stage_id: 'st-impl', level: 'change-only' as const, commands, timeout_secs: 1800, log_path: 'C:\\demo\\data\\check-logs\\check-demo.log', started_by: 'agent-demo-impl' };
  return [
    { ...base, id: 'check-demo-1', started_at: at(22), status: 'fail', duration_ms: 95_000, failing_command: 'npm test',
      last_lines: ' FAIL  src/cart/checkout.test.ts > rounds the total\nAssertionError: expected 19.99 to be 20\n Tests  1 failed | 43 passed (44)',
      remote: { host: DEMO_CHECK_HOST.destination },
      results: [
        { index: 0, status: 'pass', duration_ms: 31_000, host: DEMO_CHECK_HOST.destination },
        { index: 1, status: 'fail', duration_ms: 64_000, detail: 'exited with code 1', host: DEMO_CHECK_HOST.destination },
      ] },
    { ...base, id: 'check-demo-2', started_at: at(9), status: 'pass', duration_ms: 140_000,
      remote: { host: DEMO_CHECK_HOST.destination, fallback: 'sambl@51.15.1.2 still booting after 5 min: ran here' },
      results: [{ index: 0, status: 'pass', duration_ms: 52_000 }, { index: 1, status: 'pass', duration_ms: 88_000 }] },
    // Running on the check host now; its live log is a demo text (checks-model demoCheckLog).
    { ...base, id: 'check-demo-3', started_at: at(4), status: 'running', level: 'affected', remote: { host: DEMO_CHECK_HOST.destination },
      results: [{ index: 0, status: 'pass', duration_ms: 29_000, host: DEMO_CHECK_HOST.destination }] },
    // Queued on this PC behind the heavy-job slot (`max_heavy_jobs` = 1 in the demo).
    { ...base, id: 'check-demo-4', started_at: at(2), status: 'running', purpose: 'final-verification', stage_id: 'st-verify', level: null, mode: 'full-suites-e2e',
      commands: [
        { command: 'npm test', dir: 'C:\\demo\\repo-a' },
        { command: 'node scripts/verify-cart-e2e.mjs', dir: 'C:\\demo\\repo-a' },
      ],
      waiting_for: `the heavy-job slot held by check-demo-5 (stage 'Sweep' (st-sweep) of plan "Cart totals" (run-215))` },
  ];
}

/** Demo checks of the done plan run-218: worker checks (one failed, then passed) and its Verify plan. */
function demoDoneChecks(): WireCheck[] {
  const at = (minutes: number) => String(Date.now() - minutes * 60_000);
  const commands = [{ command: 'npm test', dir: 'C:\\demo\\repo-b' }];
  const base = { run_id: 'run-218', purpose: 'attempt' as const, level: 'affected' as const, commands, timeout_secs: 1800, log_path: 'C:\\demo\\data\\check-logs\\check-demo.log', started_by: 'agent-demo-export' };
  return [
    { ...base, id: 'check-bx-1', stage_id: 'st-bx-query', started_at: at(26 * 60), status: 'pass', duration_ms: 84_000 },
    { ...base, id: 'check-bx-2', stage_id: 'st-bx-writer', started_at: at(25 * 60), status: 'fail', duration_ms: 132_000, failing_command: 'npm test' },
    { ...base, id: 'check-bx-3', stage_id: 'st-bx-writer', started_at: at(24 * 60), status: 'pass', duration_ms: 118_000 },
    { ...base, id: 'check-bx-4', stage_id: 'st-bx-vat', started_at: at(23 * 60), status: 'pass', duration_ms: 91_000 },
    { ...base, id: 'check-bx-5', stage_id: 'st-bx-tests', started_at: at(21 * 60), status: 'pass', duration_ms: 240_000 },
    { ...base, id: 'check-bx-6', stage_id: 'st-bx-verify', purpose: 'final-verification', level: null, started_at: at(20 * 60), status: 'pass', duration_ms: 410_000 },
  ];
}

function demoAgo(seconds: number): string {
  return new Date(Date.now() - seconds * 1000).toISOString();
}

/** Demo: a user contact `seconds` ago. */
function demoContact(seconds: number, kind: UserContact['kind'], backfilled = false): UserContact {
  return { at: String(Date.now() - seconds * 1000), kind, ...(backfilled ? { backfilled: true } : {}) };
}

/** Demo: the daemon's archive suggestions: landed plans that are neither archived nor kept, oldest contact first. */
function demoArchiveSuggestions(runs: readonly RunSummary[], now: number): ArchiveSuggestion[] {
  const DAY = 86_400_000;
  return runs
    .filter((run) => !run.archived && !run.kept && run.branches?.some((branch) => branch.landed))
    .map((run) => {
      const landed = Math.max(...run.branches!.flatMap((branch) => branch.landed ? [Number(branch.landed.at)] : []));
      return {
        run_id: run.id, title: run.title, root: run.root ?? '', workspace_id: workspaceKey(run.root, run.id), after_days: 7,
        landed_at: String(landed), released: { state: 'released' as const, at: String(Math.min(now, landed + DAY / 2)) },
        last_user_contact: run.lastUserContact ?? null, contact_recorded: run.contactRecorded ?? false,
      };
    })
    .sort((a, b) => Number(a.last_user_contact?.at ?? 0) - Number(b.last_user_contact?.at ?? 0));
}

function demoStagesFor(runId: string): Stage[] {
  return (DEMO_STAGES_BY_RUN[runId] ?? []).map((stage) => ({ ...stage }));
}

/** A fork's steps as the daemon copies them: done and skipped stay, the rest restart queued (or are left out with `includeUnfinished` off). */
function forkedStages(stages: readonly Stage[], includeUnfinished: boolean, forkId: string): Stage[] {
  return stages
    .filter((stage) => includeUnfinished || stage.status === 'done')
    .map((stage) => {
      const kept = stage.status === 'done' || stage.status === 'skipped';
      return { ...stage, id: `${forkId}:${stage.id}`, status: kept ? stage.status : 'queued', done: stage.status === 'done' ? stage.done : 0, owner: kept ? stage.owner : 'omp' };
    });
}

/** Demo: the plan `run-fork` journals, paused, with its lineage. */
function demoFork(source: RunSummary, id: string, title: string, stages: readonly Stage[], at = new Date().toISOString()): RunSummary {
  return {
    ...source, id, title, attention: 0, artifacts: 0, archived: false, paused: true, pausedAt: at, branches: [], sliderSuggestions: [],
    forkedFrom: { run_id: source.id, title: source.title, at: String(Date.parse(at)), done_stages: stages.filter((stage) => stage.status === 'done').map((stage) => stage.title) },
  };
}
const DEMO_PANES = [
  { id: 'pane-1', runId: 'run-214', title: 'omp · retry' },
  { id: 'pane-2', runId: 'run-214', title: 'claude · case notes' },
  { id: 'pane-3', runId: 'run-214', title: 'pwsh' },
  { id: 'pane-4', runId: 'run-213', title: 'vite dev' },
  { id: 'pane-5', runId: 'run-212', title: 'node server' },
  { id: 'pane-6', runId: 'run-215', title: 'claude · cart summary' },
];
const DEMO_SESSIONS: SessionSummary[] = [
  {
    id: 'session-7', title: 'Fix flaky login test', root: 'C:\\demo\\repo-a', agentCli: 'claude', mode: 'worktree', state: 'open',
    cwd: 'C:\\demo\\sambl-plans\\session-7', branch: 'sambl/session-7', baseBranch: 'main', archived: false,
  },
  {
    id: 'session-8', title: 'Scratch shell', root: 'C:\\demo\\repo-b', agentCli: null, mode: 'main', state: 'open',
    cwd: 'C:\\demo\\repo-b', archived: false,
  },
];
const DEMO_SESSION_PANES = [
  { id: 'pane-session-7', runId: 'session-7', title: 'claude' },
  { id: 'pane-session-8', runId: 'session-8', title: 'terminal' },
];
/** What landing session-7 would do, so its changed-files count and Land read naturally. */
const DEMO_SESSION_PREVIEW: LandingPreview = {
  run_id: 'session-7',
  confirmation: '',
  repos: [{
    repo: '', base_branch: 'main', plan_branch: 'sambl/session-7', base_sha: 'demo-base', plan_sha: 'demo-session',
    commits: [
      { sha: '5e7a1c0d9b', subject: 'Wait for the session cookie before asserting' },
      { sha: '2b9d4f6a13', subject: 'Retry login fixture on 429' },
    ],
    files: ['e2e/login.spec.ts', 'e2e/fixtures/auth.ts', 'e2e/support/wait.ts'],
    blocking: [], push_triggers: [], pending_migrations: [], warnings: [],
  }],
};
let demoSessionN = 8;

let stageN = 0;
/** The local reason a step chosen to run here in the app records: a
 * workspace that runs steps in the cloud by default asks for one. */
const APP_LOCAL_REASON = 'chosen in the app';

function insertStage(stages: Stage[], kind: string, to: number, title?: string, spec?: string, parallelGroup?: string, runsOn?: RunsOn): Stage[] {
  const s: Stage = {
    id: 'st-new' + ++stageN,
    kind, title: title ?? 'New ' + kind, spec: spec ?? '', status: 'queued', done: 0, total: 0, owner: 'omp', accepted: true,
    parallelGroup: parallelGroup || undefined,
    ...(runsOn ? { runsOn } : {}),
  };
  return stages.toSpliced(Math.max(0, Math.min(to, stages.length)), 0, s);
}

function mapStage(s: WireStage): Stage {
  return {
    id: s.id, kind: s.kind, title: s.title, spec: s.spec ?? '', status: s.status,
    done: s.done_items, total: s.total_items, owner: s.owner ?? '—', accepted: s.accepted,
    parallelGroup: s.parallel_group ?? undefined,
    ...(s.auto_accepted ? { autoAccepted: true } : {}),
    ...(s.test_level ? { testLevel: s.test_level } : {}),
    ...(s.test_level_reason ? { testLevelReason: s.test_level_reason } : {}),
    ...(s.test_level_set_by ? { testLevelSetBy: s.test_level_set_by } : {}),
    ...(s.auto_added ? { autoAdded: true } : {}),
    ...(s.runs_on ? { runsOn: s.runs_on } : {}),
    ...(s.local_reason ? { localReason: s.local_reason } : {}),
  };
}

export type ReplyTarget =
  | { kind: 'session'; runId: string; paneId?: string }
  | { kind: 'orchestrator'; runId: string; paneId: string }
  | { kind: 'pane'; runId: string; paneId: string }
  | { kind: 'plan'; runId: string };

/**
 * Where Reply to a waiting agent goes: its session, its plan's orchestrator
 * terminal in the Plan view, or (workers, extra agents) its pane in the work
 * view. The pane is the item's, else the agent's; without one, the plan's
 * orchestrator.
 */
export function replyTarget(
  item: Pick<AttentionItem, 'runId' | 'agentId' | 'paneId' | 'stageId' | 'attemptId'>,
  state: { agents: WireAgent[]; attempts: WireAttempt[]; sessions: readonly { id: string }[]; core: { ordered(): readonly { id: string; runId: string; title: string }[] } },
): ReplyTarget | null {
  const agent = item.agentId ? state.agents.find((candidate) => candidate.id === item.agentId) : undefined;
  const paneId = item.paneId ?? agent?.pane_id;
  const panes = state.core.ordered();
  const runId = item.runId ?? agent?.run_id ?? panes.find((pane) => pane.id === paneId)?.runId;
  if (!runId) return null;
  if (state.sessions.some((session) => session.id === runId)) return { kind: 'session', runId, paneId };
  if (!paneId) return { kind: 'plan', runId };
  const worker = !!item.stageId || !!item.attemptId || state.attempts.some((attempt) => attempt.agent_id === item.agentId || paneId === `pane-${attempt.id}`);
  if (!worker) {
    const orchestrator = findOrchestrator(runId, state.agents, state.attempts, panes.map((pane) => ({ id: pane.id, title: pane.title })));
    if (!orchestrator || orchestrator.pane_id === paneId) return { kind: 'orchestrator', runId, paneId };
  }
  return { kind: 'pane', runId, paneId };
}

export function findOrchestrator(
  runId: string | null,
  agents: WireAgent[],
  attempts: WireAttempt[],
  panes: readonly Pick<WirePane, 'id' | 'title'>[],
): WireAgent | undefined {
  return agents.find((agent) => {
    if (agent.run_id !== runId) return false;
    if (attempts.some((attempt) => attempt.agent_id === agent.id || agent.pane_id === `pane-${attempt.id}`)) return false;
    const pane = panes.find((candidate) => candidate.id === agent.pane_id);
    return agent.profile.toLowerCase().includes('orchestrator')
      || pane?.title.toLowerCase().includes('orchestrator') === true;
  });
}
/**
 * A plan's sleeping orchestrator pane: kept with its conversation while no
 * agent runs in it. It is the plan's orchestrator (no new one is started);
 * the Plan view offers Wake.
 */
export function findSleepingOrchestrator(
  runId: string | null,
  panes: readonly { id: string; title: string; run_id?: string; runId?: string }[],
  attempts: WireAttempt[],
  sleeping: (paneId: string) => boolean,
): string | undefined {
  return [...panes].reverse().find((pane) => (pane.run_id ?? pane.runId) === runId
    && pane.title.toLowerCase().includes('orchestrator')
    && !attempts.some((attempt) => pane.id === `pane-${attempt.id}`)
    && sleeping(pane.id))?.id;
}
const ORPHANED_ORCHESTRATOR = 'No live agent process is bound to this plan. Starting a new orchestrator will create a new conversation.';

function hasUnboundOrchestrator(
  runId: string | null,
  panes: readonly { id: string; title: string; run_id?: string; runId?: string }[],
  attempts: WireAttempt[],
  agents: WireAgent[],
  sleeping: (paneId: string) => boolean = () => false,
): boolean {
  return panes.some((pane) => (pane.run_id ?? pane.runId) === runId
    && pane.title.toLowerCase().includes('orchestrator')
    && !attempts.some((attempt) => pane.id === `pane-${attempt.id}`)
    && !agents.some((agent) => agent.pane_id === pane.id)
    && !sleeping(pane.id));
}

/**
 * Whether the store needs the full snapshot: a screen shows a message
 * history (`fullHistory`: the Plan view's Messages tab, the phone's Chat;
 * each closes it when it goes), or the Plan view shows an archived plan
 * (whose steps and messages only the full snapshot carries). Otherwise the
 * recent snapshot, so a stream event never refetches everything.
 */
export function wantsFullSnapshot(state: Pick<PoolState, 'fullHistory' | 'runId' | 'runs' | 'view'>): boolean {
  if (state.fullHistory) return true;
  if (state.view !== 'orch') return false;
  const selected = state.runId ? state.runs.find((run) => run.id === state.runId) : undefined;
  return !!selected && (!!selected.archived || !!selected.workspaceArchived);
}

function savedRunId(): string | null {
  try {
    return typeof window === 'undefined' ? null : window.localStorage.getItem(`sambl:selected-run:${daemonBase()}`);
  } catch {
    return null;
  }
}

const OPEN_GROUPS_KEY = 'sambl:open-groups';
const SEEN_KEY = 'sambl:seen';

function loadJson(key: string): unknown {
  try {
    const raw = typeof window === 'undefined' ? null : window.localStorage?.getItem(key);
    return raw ? JSON.parse(raw) : null;
  } catch {
    return null;
  }
}

function saveJson(key: string, value: unknown): void {
  try {
    if (typeof window !== 'undefined') window.localStorage?.setItem(key, JSON.stringify(value));
  } catch {
    // Storage can be disabled by the browser or unavailable in embedded views.
  }
}

function loadOpenGroups(): Record<string, boolean> {
  const stored = loadJson(OPEN_GROUPS_KEY);
  if (!stored || typeof stored !== 'object') return {};
  return Object.fromEntries(Object.entries(stored).filter(([, open]) => typeof open === 'boolean')) as Record<string, boolean>;
}

/** Seen marks from the last session; the first run starts them now, so nothing older reads as new. */
function loadSeen(): SeenMarks {
  const stored = loadJson(SEEN_KEY) as Partial<SeenMarks> | null;
  if (stored && typeof stored.baseline === 'number' && stored.marks && typeof stored.marks === 'object') return { baseline: stored.baseline, marks: stored.marks };
  const seen = { baseline: Date.now(), marks: {} };
  saveJson(SEEN_KEY, seen);
  return seen;
}

function saveRunId(runId: string): void {
  try {
    if (typeof window !== 'undefined') window.localStorage.setItem(`sambl:selected-run:${daemonBase()}`, runId);
  } catch {
    // Storage can be disabled by the browser or unavailable in embedded views.
  }
}

/** Title and body limits the daemon enforces, checked before asking it. */
function draftLimits(fields: { title?: string; body?: string }): string | null {
  if (fields.title !== undefined && charCount(fields.title) > KNOWLEDGE_TITLE_MAX) return `The title is longer than ${KNOWLEDGE_TITLE_MAX} characters`;
  if (fields.body !== undefined && charCount(fields.body) > KNOWLEDGE_BODY_MAX) return `The body is longer than ${KNOWLEDGE_BODY_MAX} characters`;
  return null;
}

let knowledgeN = 0;

/**
 * Demo knowledge for the Acme workspace: a flagged entry, an unverified
 * one, one pending landing, one a landing review left unreviewed, a retired
 * one, two pending proposals (one new, one edit), and two knowledge reviews
 * (Admin docs landed and closed its review; Admin API passed its final
 * verification and its review is open).
 */
const DEMO_KNOWLEDGE_WORKSPACE = 'root:c:/demo/acme';
function demoKnowledge(): { knowledge: KnowledgeEntry[]; knowledgeProposals: KnowledgeProposal[]; knowledgeReviews: KnowledgeReview[] } {
  const ago = (days: number) => String(Math.round(Date.now() - days * 24 * 60 * 60 * 1000));
  const worker = (agent: string) => ({ role: 'worker' as const, agent_id: agent });
  const entry = (id: string, section: KnowledgeSection, title: string, body: string, days: number, extra: Partial<KnowledgeEntry> = {}): KnowledgeEntry => ({
    id, workspace_id: DEMO_KNOWLEDGE_WORKSPACE, section, title, body, status: 'active', version: 1,
    author: worker('agent-demo-api'), accepted_by: { role: 'orchestrator', agent_id: 'agent-demo-orch' },
    source: { run_id: 'run-221', stage_id: 'st-api-schema' }, created_at: ago(days + 3), updated_at: ago(days), verified_at: ago(days), ...extra,
  });
  return {
    knowledge: [
      entry('kn-1', 'git', 'Base each stage on the previous stage', "Branch every stage from the previous stage's tip branch (`sambl/plan/<run>`), never from `main`.", 2, { author: { role: 'user' }, accepted_by: null, source: {} }),
      entry('kn-2', 'run', 'Start the local stack', "`docker compose up -d db`, then `npm run dev` in `api/` and `web/`. API on :5001, admin web on :4200. The seed admin's password is in `api/.env.local` (`SEED_ADMIN_PASSWORD`).", 5, {
        paths: ['docker-compose.yml', 'api/.env.local'], version: 3,
        anchors: { commands: ['docker compose up -d db', 'npm run dev'] },
        verified_evidence: 'Ran `docker compose up -d db` and `npm run dev`; GET :5001/health answered 200 and the admin web loaded on :4200.',
      }),
      entry('kn-3', 'test', 'Headless unit tests', '`npx ng test --watch=false --browsers=ChromeHeadless` in `web/`. Karma needs Chrome; CI uses the same flags.', 9, {
        anchors: { commands: ['npx ng test --watch=false --browsers=ChromeHeadless'], settings: ['memory_limit_mb'] },
        needs_review: { run_id: 'run-223', plan_title: 'Admin docs', review_id: 'kr-1', since: ago(1) },
      }),
      entry('kn-4', 'screenshots', 'Admin screenshots', 'Run `node tools/shots.cjs --admin` with the stack up; images land in `docs/shots/`.', 12, {
        paths: ['tools/shots.cjs'],
        stale: { reason: 'tools/shots.cjs moved to scripts/shots.cjs', at: ago(1), by: worker('agent-demo-docs') },
      }),
      entry('kn-5', 'environment', 'No Docker Desktop on the build VM', 'Use `podman compose` instead of `docker compose` on the build VM; the flags are the same.', 41),
      entry('kn-6', 'planning', 'Split API and UI work', 'Plan API and UI as sibling subplans; the UI plan waits for the API plan to be done.', 3, {
        author: { role: 'orchestrator', agent_id: 'agent-demo-orch' }, accepted_by: { role: 'user' }, anchors: { cli: ['sambl plan create --parent', 'sambl plan wait'] },
      }),
      entry('kn-7', 'setup', 'Regenerate the API client', 'After changing an API route, run `npm run gen:api` in `web/`; it reads `api/openapi.json`, which `npm run build` in `api/` writes.', 0.2, {
        paths: ['api/openapi.json'], anchors: { commands: ['npm run gen:api'] },
        origin: { run_id: 'run-221', repo: '', commit: '4f2c9a1e7b3d5c8f0a6e2d4b9c1f3a5e7d9b0c2e' },
      }),
      entry('kn-8', 'test', 'Mock the payments API', 'Start `node tools/payments-mock.cjs` before the checkout tests.', 6, {
        status: 'retired', retired_reason: 'Its origin plan “Admin payments” was discarded before landing.',
      }),
    ],
    knowledgeProposals: [
      {
        id: 'kp-1', workspace_id: DEMO_KNOWLEDGE_WORKSPACE, section: 'test', title: 'API contract tests',
        body: '`npm run test:contract` in `api/` with the stack up. It resets the `acme_test` database first.',
        reason: 'Had to find the contract suite and its database reset; ran it green twice.',
        author: worker('agent-demo-api'), source: { run_id: 'run-221', stage_id: 'st-api-routes', attempt_id: 'att-demo-routes' },
        proposed_at: ago(0.1), status: 'pending',
      },
      {
        id: 'kp-2', workspace_id: DEMO_KNOWLEDGE_WORKSPACE, target: 'kn-2', base_version: 3, section: 'run', title: 'Start the local stack',
        body: "`docker compose up -d db`, then `npm run dev` in `api/` and `web/`. API on :5002 (5001 is taken by the license service), admin web on :4200. The seed admin's password is in `api/.env.local` (`SEED_ADMIN_PASSWORD`).",
        reason: 'The API failed to bind :5001 on this machine; moved it to :5002 in `api/.env.local` and the stack came up.',
        author: worker('agent-demo-docs'), source: { run_id: 'run-223', stage_id: 'st-docs-screens' },
        proposed_at: ago(0.05), status: 'pending',
      },
    ],
    knowledgeReviews: [
      {
        id: 'kr-1', workspace_id: DEMO_KNOWLEDGE_WORKSPACE, run_id: 'run-223', plan_title: 'Admin docs', trigger: 'landing',
        opened_at: ago(1.2), closed_at: ago(1), closed_by: { role: 'orchestrator', agent_id: 'agent-demo-orch' },
        commits: [{ repo: '', base_branch: 'main', from: '8d1e0c7a52', to: 'b2f4a61c09' }],
        changed_files: ['scripts/shots.cjs', 'docs/admin.md', 'docker-compose.yml'], changed_files_total: 3, changed_symbols: ['--admin', 'shotsDir'],
        obsolete_workarounds: ['Copying admin screenshots into docs/shots/ by hand'],
        items: [
          { entry_id: 'kn-4', group: 're-verify', matched: ['path tools/shots.cjs'], section: 'screenshots', title: 'Admin screenshots', version: 1, outcome: 'updated', note: 'The script moved to scripts/shots.cjs; proposed the edit.' },
          { entry_id: 'kn-2', group: 're-verify', matched: ['path docker-compose.yml'], section: 'run', title: 'Start the local stack', version: 3, outcome: 're-verified', note: 'Stack came up; :5001/health answered 200.' },
          { entry_id: 'kn-1', group: 'read', section: 'git', title: 'Base each stage on the previous stage', version: 1, outcome: 'unchanged' },
          { entry_id: 'kn-5', group: 'read', section: 'environment', title: 'No Docker Desktop on the build VM', version: 1, outcome: 'unchanged' },
          { entry_id: 'kn-6', group: 'read', section: 'planning', title: 'Split API and UI work', version: 1, outcome: 'unchanged' },
          { entry_id: 'kn-3', group: 'read', section: 'test', title: 'Headless unit tests', version: 1, outcome: 'unreviewed' },
        ],
      },
      {
        id: 'kr-2', workspace_id: DEMO_KNOWLEDGE_WORKSPACE, run_id: 'run-221', plan_title: 'Admin API', trigger: 'final-verification',
        opened_at: ago(0.1),
        commits: [{ repo: '', base_branch: 'main', from: 'b2f4a61c09', to: '4f2c9a1e7b' }],
        changed_files: ['api/openapi.json', 'api/src/routes/users.ts', 'api/.env.local'], changed_files_total: 3, changed_symbols: ['listUsers', '--port'],
        items: [
          { entry_id: 'kn-2', group: 're-verify', matched: ['path api/.env.local', 'command npm run dev'], section: 'run', title: 'Start the local stack', version: 3 },
          { entry_id: 'kn-7', group: 're-verify', matched: ['path api/openapi.json'], section: 'setup', title: 'Regenerate the API client', version: 1 },
          { entry_id: 'kn-1', group: 'read', section: 'git', title: 'Base each stage on the previous stage', version: 1 },
          { entry_id: 'kn-3', group: 'read', section: 'test', title: 'Headless unit tests', version: 1 },
          { entry_id: 'kn-4', group: 'read', section: 'screenshots', title: 'Admin screenshots', version: 1 },
          { entry_id: 'kn-5', group: 'read', section: 'environment', title: 'No Docker Desktop on the build VM', version: 1 },
          { entry_id: 'kn-6', group: 'read', section: 'planning', title: 'Split API and UI work', version: 1 },
        ],
      },
    ],
  };
}

let previousStop: (() => void) | null = null;
/** Least time between two `run-branch-tips` checks of one plan or session. */
export const TIP_CHECK_MS = 2_000;
/** Most tombstones kept for closed panes; older ones are long confirmed. */
const CLOSED_PANES_MAX = 200;

/** A pane's new telemetry, or the previous object when nothing in it changed. */
function keepMeta(prev: PaneTelemetry | undefined, next: PaneTelemetry): PaneTelemetry {
  const defined = Object.fromEntries(Object.entries(next).filter(([, value]) => value !== undefined)) as unknown as PaneTelemetry;
  return prev && deepEqual(prev, defined) ? prev : defined;
}

/** The previous paneMeta record when every entry kept its identity. */
function shareMeta(prev: Record<string, PaneTelemetry>, next: Record<string, PaneTelemetry>): Record<string, PaneTelemetry> {
  const keys = Object.keys(next);
  return keys.length === Object.keys(prev).length && keys.every((id) => prev[id] === next[id]) ? prev : next;
}

/** `next`, or `prev` when it holds the same JSON value, so subscribers skip an unchanged snapshot. */
function reuse<T>(prev: T, next: T): T {
  return deepEqual(prev, next) ? prev : next;
}

/** connReason prefix while the daemon refuses this device's token. */
export const UNPAIRED_REASON = 'not paired: ';

/** The previous size object when unchanged, so pane meta stays referentially stable. */
function sameSize(previous: { cols: number; rows: number } | undefined, cols: number, rows: number) {
  return previous && previous.cols === cols && previous.rows === rows ? previous : { cols, rows };
}

export const usePool = create<PoolState>((set, get, api) => {
  // Per store, not per module: a second store (tests) never sees this one's tokens or timers.
  let landPreviewToken = 0;
  const landPreviewTokens: Record<string, number> = {};
  const tipChecks: Record<string, { last: number; timer?: ReturnType<typeof setTimeout> }> = {};
  /** Fire a plan intent at the daemon; the stream reconcile is the truth. */
  const reportCommandError = (error: unknown) => {
    set({ commandError: error instanceof Error ? error.message : String(error) });
  };
  /** Fire a plan intent at the daemon; the stream reconcile is the truth. */
  /** A pane sleep or wake: pending until the daemon answers, refusals kept by pane. Demo mode flips the pane locally. */
  const paneCommand = (paneId: string, action: 'sleep' | 'wake' | 'move', params: unknown) => {
    const state = get();
    if (state.panePending[paneId]) return;
    if (state.conn === 'demo' && action === 'move') {
      const meta = state.paneMeta[paneId];
      const accountId = (params as { account_id: string }).account_id;
      set({ paneMeta: { ...state.paneMeta, [paneId]: { ...meta, kind: meta?.kind ?? 'agent', lifecycle: meta?.lifecycle ?? 'live', claudeAccount: accountId, accountMove: undefined } } });
      return;
    }
    if (state.conn === 'demo') {
      const meta = state.paneMeta[paneId];
      set({ paneMeta: { ...state.paneMeta, [paneId]: {
        ...meta,
        kind: meta?.kind ?? 'agent',
        lifecycle: action === 'sleep' ? 'sleeping' : 'live',
        sleep: action === 'sleep' ? { reason: 'requested', at: String(Date.now()), screen: state.handles[paneId]?.readVisible() ?? '' } : undefined,
      } } });
      return;
    }
    if (state.conn !== 'live') return;
    const withoutError = { ...state.paneSleepErrors };
    delete withoutError[paneId];
    set({ panePending: { ...state.panePending, [paneId]: action }, paneSleepErrors: withoutError });
    const settle = (error?: string) => set((s) => {
      const panePending = { ...s.panePending };
      delete panePending[paneId];
      return { panePending, ...(error ? { paneSleepErrors: { ...s.paneSleepErrors, [paneId]: error } } : {}) };
    });
    const base = daemonBase();
    postCmd(base, params)
      .then(() => refreshSnapshot(base).catch(() => {}).finally(() => settle()))
      .catch((error) => {
        settle(error instanceof Error ? error.message : String(error));
        // A refused wake records why (cannot resume): show it.
        refreshSnapshot(base).catch(() => {});
      });
  };
  const errorText = (error: unknown) => (error instanceof Error ? error.message : String(error));
  const paneTitle = (paneId: string) => get().core.ordered().find((pane) => pane.id === paneId)?.title ?? paneId;
  /** Forget a pane this window registered but the daemon never took. */
  const dropPhantom = (paneId: string) => {
    get().core.remove(paneId);
    get().handles[paneId]?.dispose();
    set((s) => {
      const { [paneId]: _meta, ...paneMeta } = s.paneMeta;
      const { [paneId]: _error, ...paneErrors } = s.paneErrors;
      const { [paneId]: _handle, ...handles } = s.handles;
      return { paneMeta, paneErrors, handles };
    });
  };
  const intent = (params: unknown) => {
    if (get().conn === 'live') postCmd(daemonBase(), params).catch(reportCommandError);
  };
  // In-flight commands: per key a generation (a newer command replaces an
  // older one's entry), its timers and subscription, and the open request.
  let inflightGeneration = 0;
  const inflightOwner: Record<string, number> = {};
  const inflightCleanup: Record<string, (() => void)[]> = {};
  const inflightRuns: Record<string, Promise<string | null>> = {};
  const endInflight = (key: string, generation: number) => {
    if (inflightOwner[key] !== generation) return;
    delete inflightOwner[key];
    for (const cleanup of inflightCleanup[key] ?? []) cleanup();
    delete inflightCleanup[key];
    set((s) => {
      if (!s.inflight[key]) return {};
      const { [key]: _done, ...inflight } = s.inflight;
      return { inflight };
    });
  };
  /** Record a command in flight under `key`; it turns slow after SLOW_MS. Returns its generation for endInflight. */
  const beginInflight = (key: string, entry: Omit<Inflight, 'slow'>) => {
    const previous = inflightOwner[key];
    if (previous !== undefined) endInflight(key, previous);
    const generation = ++inflightGeneration;
    inflightOwner[key] = generation;
    const slow = setTimeout(() => set((s) => (inflightOwner[key] === generation && s.inflight[key]
      ? { inflight: { ...s.inflight, [key]: { ...s.inflight[key], slow: true } } }
      : {})), SLOW_MS);
    inflightCleanup[key] = [() => clearTimeout(slow)];
    set((s) => ({ inflight: { ...s.inflight, [key]: { ...entry, slow: false } } }));
    return generation;
  };
  const patchInflight = (key: string, patch: Partial<Inflight>) => set((s) => (s.inflight[key] ? { inflight: { ...s.inflight, [key]: { ...s.inflight[key], ...patch } } } : {}));
  /**
   * Post a command as pending under `key`: on success refresh the snapshot
   * and stay pending until `settled` holds (or SETTLE_CAP_MS passes); on a
   * refusal clear it and hand the message to `onError` (the control's inline
   * error; the global toast without one). A second call before the daemon
   * answered the first gets the first's promise unless `replace` (settings,
   * edits: the newer value wins). Resolves once the daemon answered: null, or
   * its refusal.
   */
  const track = (key: string, params: unknown, options: {
    action: string; label: string; hint?: string; settled?: (state: PoolState) => boolean; onError?: (message: string) => void; replace?: boolean;
  }): Promise<string | null> => {
    // A repeat while the daemon works on the first gets the first's answer;
    // once it answered, a new command replaces the settling entry.
    const open = inflightRuns[key];
    if (open && !options.replace) return open;
    if (get().conn !== 'live') return Promise.resolve(null);
    const generation = beginInflight(key, { action: options.action, label: options.label, hint: options.hint ?? SLOW_HINT });
    const base = daemonBase();
    const forget = () => { if (inflightRuns[key] === run) delete inflightRuns[key]; };
    const run: Promise<string | null> = postCmd(base, params).then(() => {
      forget();
      const settled = options.settled;
      if (inflightOwner[key] !== generation) return null;
      const done = () => endInflight(key, generation);
      const cap = setTimeout(done, SETTLE_CAP_MS);
      inflightCleanup[key] = [...(inflightCleanup[key] ?? []), () => clearTimeout(cap)];
      const refresh = Promise.resolve().then(() => refreshSnapshot(base)).catch(() => {});
      if (!settled) refresh.then(done);
      else if (settled(get())) done();
      else {
        const unsubscribe = api.subscribe((state) => { if (settled(state)) done(); });
        inflightCleanup[key] = [...(inflightCleanup[key] ?? []), unsubscribe];
      }
      return null;
    }, (error) => {
      forget();
      const message = errorText(error);
      endInflight(key, generation);
      if (options.onError) options.onError(message);
      else reportCommandError(error);
      return message;
    });
    inflightRuns[key] = run;
    return run;
  };
  /** A step command: pending under stageKey(id, action), a refusal shown on the step. */
  const stageCommand = (id: string, runId: string, action: StageAction, params: unknown, options: {
    label?: string; hint?: string; actionName?: string; settled?: (stage: Stage | undefined) => boolean; replace?: boolean;
  } = {}) => {
    set((current) => {
      if (!current.stageStatusErrors[id]) return {};
      const { [id]: _cleared, ...stageStatusErrors } = current.stageStatusErrors;
      return { stageStatusErrors };
    });
    const settled = options.settled;
    return track(stageKey(id, action), params, {
      action: options.actionName ?? action,
      label: options.label ?? STAGE_LABEL[action],
      hint: options.hint,
      settled: settled && ((state) => settled(stagesForRun(state, runId).find((stage) => stage.id === id))),
      onError: (message) => set((current) => ({ stageStatusErrors: { ...current.stageStatusErrors, [id]: message } })),
      replace: options.replace,
    });
  };
  /**
   * Answer (`brief-answer`) or dismiss (`brief-dismiss`) an open brief.
   * Optimistic: it reads as answered or dismissed at once (pending) and
   * rolls back with the error on its card if the daemon refuses; a brief
   * someone answered first is noted as answered elsewhere. Once accepted it
   * counts as resolved right away (a daemon item's need too), before the
   * next snapshot.
   */
  const resolveBrief = (briefId: string, answer: BriefAnswer, dismiss: boolean, refresh = true): Promise<boolean> => {
    const state = get();
    const brief = state.briefs.find((candidate) => candidate.id === briefId);
    if (!brief || brief.status !== 'open' || state.briefPending[briefId]) return Promise.resolve(false);
    const { [briefId]: _error, ...briefErrors } = state.briefErrors;
    // A paired phone answers as its device (the daemon stamps it from the token as well).
    const deviceId = isRemoteUi() ? useDevice.getState().deviceId : null;
    const by = isRemoteUi() ? { by: 'device' as const, ...(deviceId ? { by_id: deviceId } : {}) } : {};
    const responder = isRemoteUi() ? 'device' as const : 'user' as const;
    const outcome: BriefOutcome = dismiss ? 'dismissed' : 'sent';
    const resolved = (s: PoolState): Partial<PoolState> => ({
      briefs: s.briefs.map((candidate) => (candidate.id !== briefId || candidate.status !== 'open' ? candidate
        : dismiss
          ? { ...candidate, status: 'dismissed' as const, dismissed_by: responder, dismissed_by_id: deviceId, dismissed_at: String(Date.now()), updated_at: String(Date.now()) }
          : { ...candidate, status: 'answered' as const, answer, answered_by: responder, answered_by_id: deviceId ?? candidate.answered_by_id, updated_at: String(Date.now()) })),
      // A daemon item's need goes with its brief; the next snapshot brings it back if it stays.
      ...(brief.source === 'attention' || brief.kind === 'question'
        ? { attention: s.attention.filter((item) => item.id !== briefId && !(brief.kind === 'question' && item.id === `question-${brief.attempt_id}`)) }
        : {}),
      briefOutcome: { ...s.briefOutcome, [briefId]: outcome },
    });
    if (state.conn === 'demo') {
      set((s) => ({ briefErrors, ...resolved(s) }));
      return Promise.resolve(true);
    }
    if (state.conn !== 'live') return Promise.resolve(false);
    set((s) => ({ briefErrors, briefPending: { ...s.briefPending, [briefId]: { answer, at: Date.now(), ...(dismiss ? { dismiss } : {}) } } }));
    const settle = (patch: (s: PoolState) => Partial<PoolState>) => set((s) => {
      const { [briefId]: _done, ...briefPending } = s.briefPending;
      return { briefPending, ...patch(s) };
    });
    const base = daemonBase();
    const command = dismiss ? { kind: 'brief-dismiss', brief_id: briefId, ...by } : { kind: 'brief-answer', brief_id: briefId, answer, ...by };
    return postCmd(base, command)
      .then(() => {
        // Resolved until the next snapshot says how (and a daemon item clears).
        settle(resolved);
        if (refresh) refreshSnapshot(base).catch(() => {});
        return true;
      })
      .catch((error) => {
        const message = error instanceof Error ? error.message : String(error);
        settle((s) => (answeredElsewhere(message)
          ? { briefOutcome: { ...s.briefOutcome, [briefId]: 'elsewhere' } }
          : { briefErrors: { ...s.briefErrors, [briefId]: message } }));
        if (refresh) refreshSnapshot(base).catch(() => {});
        return false;
      });
  };
  /**
   * An older in-flight fetch must not displace a selection made after it
   * began, and a recent snapshot must not replace details a full one is
   * about to bring (the selection or history request that wants it already
   * asked for it).
   */
  const refreshSnapshot = (base: string, isActive?: () => boolean, options?: { force?: boolean }) => {
    const revision = get().selectionRevision;
    const full = wantsFullSnapshot(get());
    return (full ? fetchSnapshot(base, { full }) : fetchSnapshot(base)).then((snapshot) => {
      const current = get();
      if (isActive?.() !== false && (full || !wantsFullSnapshot(current))
        && (revision === current.selectionRevision || !current.runId || snapshot.runs.some((run) => run.id === current.runId))) {
        current.applySnapshot(snapshot, options);
      }
      return snapshot;
    });
  };
  /** Add-stage commands reconcile their response immediately instead of waiting for SSE. */
  /** Demo edits to any plan: the selected plan's live list, else its snapshot list. */
  const updateRunStages = (runId: string, update: (stages: Stage[]) => Stage[]) => {
    set((s) => s.runId === runId
      ? { stages: update(s.stages) }
      : { runStages: { ...s.runStages, [runId]: update(s.runStages[runId] ?? []) } });
  };
  /**
   * Pause or resume through the daemon; the snapshot is the truth. Demo mode
   * applies it locally, stopping workers as the daemon would: their attempts
   * become cancelled and their steps go back to queued.
   */
  const setPaused = (runId: string, paused: boolean, stopWorkers: boolean, source: PauseSource) => {
    const state = get();
    if (!state.runs.some((run) => run.id === runId) || state.pausePending[runId]) return;
    state.clearPauseError(runId);
    if (state.conn === 'demo') {
      const at = new Date().toISOString();
      set((s) => ({ runs: s.runs.map((run) => run.id === runId ? { ...run, paused, pausedAt: paused ? at : null } : run) }));
      if (!stopWorkers) return;
      const stopped = new Set(state.attempts
        .filter((attempt) => attempt.run_id === runId && attempt.agent_id && (attempt.status === 'created' || attempt.status === 'running'))
        .map((attempt) => attempt.stage_id));
      set((s) => ({
        attempts: s.attempts.map((attempt) => attempt.run_id === runId && stopped.has(attempt.stage_id) && (attempt.status === 'created' || attempt.status === 'running')
          ? { ...attempt, status: 'cancelled', finished_at: at, exit_reason: 'Plan paused; worker stopped' }
          : attempt),
      }));
      updateRunStages(runId, (stages) => stages.map((stage) => stopped.has(stage.id) && stage.status === 'running' ? { ...stage, status: 'queued' } : stage));
      return;
    }
    const fail = (message: string) => set((s) => ({ pauseErrors: { ...s.pauseErrors, [runId]: { message, source, paused } } }));
    if (state.conn !== 'live') {
      fail(`Connect to the daemon to ${paused ? 'pause' : 'resume'} plans`);
      return;
    }
    set((s) => ({ pausePending: { ...s.pausePending, [runId]: true } }));
    const action = paused ? (stopWorkers ? 'stop' : 'pause') : 'resume';
    track(runKey(runId, 'pause'), { kind: 'run-set-paused', run_id: runId, paused, stop_workers: stopWorkers, by: 'user' }, {
      action,
      label: action === 'stop' ? 'Stopping workers…' : paused ? 'Pausing…' : 'Resuming…',
      settled: (s) => !!s.runs.find((run) => run.id === runId)?.paused === paused,
      onError: fail,
    }).finally(() => set((s) => {
      const { [runId]: _done, ...pausePending } = s.pausePending;
      return { pausePending };
    }));
  };
  /** Drop a session's panes from the pool once the daemon closed them. */
  const dropSessionPanes = (sessionId: string) => {
    const ids = get().core.ordered().filter((pane) => pane.runId === sessionId).map((pane) => pane.id);
    for (const id of ids) {
      get().core.remove(id);
      get().handles[id]?.dispose();
    }
    set((s) => ({
      agents: s.agents.filter((agent) => agent.run_id !== sessionId),
      handles: Object.fromEntries(Object.entries(s.handles).filter(([id]) => !ids.includes(id))),
      maximizedId: s.maximizedId && ids.includes(s.maximizedId) ? null : s.maximizedId,
    }));
  };
  /** The Session view closes when its session ends. */
  const leaveSession = (sessionId: string) => set((s) => (s.sessionId === sessionId
    ? { sessionId: null, ...(s.view === 'session' ? { view: 'home' as const, homeFrom: 'orch' as const } : {}), ...(s.homeFrom === 'session' ? { homeFrom: 'orch' as const } : {}) }
    : {}));
  /**
   * `session-create` for one session with `total` panes (or, with
   * `separate`, one session per pane), then show the newest session. Demo
   * mode adds them locally.
   */
  const createSessions = (agentCli: AgentKind | null, total: number, options: SessionLaunchOptions) => {
    const state = get();
    const selected = state.sessions.find((session) => session.id === state.sessionId);
    const root = options.root?.trim()
      || (state.view === 'session' ? selected?.root : undefined)
      || state.runs.find((run) => run.id === state.runId)?.root
      || workspaceRoots(state.runs, state.sessions)[0];
    const mode = options.mode ?? defaultSessionMode(agentCli);
    const sessionCount = options.separate ? total : 1;
    const panes = options.separate ? 1 : total;
    if (!root) {
      set({ sessionCreateError: 'Choose a workspace folder for the session' });
      return;
    }
    if (state.conn === 'demo') {
      let last = '';
      for (let index = 0; index < sessionCount; index += 1) {
        const id = `session-${++demoSessionN}`;
        const name = agentCli ?? 'terminal';
        const kind: HistoricalPaneKind = agentCli ? 'agent' : 'terminal';
        const paneIds = Array.from({ length: panes }, (_, n) => (n ? `pane-${id}-${n + 1}` : `pane-${id}`));
        for (const paneId of paneIds) get().core.register(paneId, id, name);
        set((s) => ({
          sessions: [...s.sessions, {
            id, title: `${name} session`, root, agentCli, mode, state: 'open', archived: false,
            cwd: mode === 'main' ? root : `${root}\\.sambl\\${id}`,
            ...(mode === 'worktree' ? { branch: `sambl/${id}`, baseBranch: 'main' } : {}),
          }],
          paneMeta: { ...s.paneMeta, ...Object.fromEntries(paneIds.map((paneId) => [paneId, { kind, historicalKinds: [kind], lifecycle: 'live' as const }])) },
        }));
        last = id;
      }
      get().selectSession(last);
      return;
    }
    if (state.conn !== 'live') {
      set({ sessionCreateError: 'Connect to the daemon to start sessions' });
      return;
    }
    // The daemon takes seconds (worktree, then panes): show the session as
    // starting at once, in the sidebar and the Session view, and swap in the
    // real one when it is there, unless the user went elsewhere meanwhile.
    const back = { view: state.view, homeFrom: state.homeFrom, sessionId: state.sessionId };
    set({
      sessionStarting: { root, agentCli, mode, count: sessionCount },
      sessionCreateError: null,
      view: 'session',
      sessionId: null,
      maximizedId: null,
      selectionRevision: state.selectionRevision + 1,
    });
    const selectionRevision = get().selectionRevision;
    const stillStarting = () => get().selectionRevision === selectionRevision;
    const goBack = () => { if (stillStarting()) set(back); };
    const before = new Set(state.sessions.map((session) => session.id));
    const base = daemonBase();
    const command = sessionCreateCommand({ root, agentCli, mode, panes, skipPermissions: options.skipPermissions, claudeAccount: options.claudeAccount });
    const creates = Array.from({ length: sessionCount }, () => postCmd(base, command));
    Promise.all(creates)
      .then(() => refreshSnapshot(base))
      .then(() => {
        const created = get().sessions.filter((session) => !before.has(session.id) && session.root === command.root);
        const newest = created.at(-1);
        if (newest && stillStarting()) get().selectSession(newest.id);
        else if (!newest) goBack();
      })
      .catch((error) => {
        set({ sessionCreateError: error instanceof Error ? error.message : String(error) });
        goBack();
        refreshSnapshot(base).catch(() => {});
      })
      .finally(() => set({ sessionStarting: null }));
  };
  const setSessionError = (sessionId: string, message: string | null) => set((s) => {
    const { [sessionId]: _cleared, ...sessionErrors } = s.sessionErrors;
    return { sessionErrors: message ? { ...sessionErrors, [sessionId]: message } : sessionErrors };
  });
  const settleSession = (sessionId: string) => set((s) => {
    const { [sessionId]: _done, ...sessionPending } = s.sessionPending;
    return { sessionPending };
  });
  /** Land or discard a session through the daemon; demo mode ends it locally. */
  const endSession = (sessionId: string, action: 'land' | 'discard'): Promise<boolean> => {
    const state = get();
    const session = state.sessions.find((candidate) => candidate.id === sessionId);
    if (!session || state.sessionPending[sessionId]) return Promise.resolve(false);
    const setError = (message: string | null) => setSessionError(sessionId, message);
    setError(null);
    const ended = () => {
      dropSessionPanes(sessionId);
      leaveSession(sessionId);
    };
    if (state.conn === 'demo') {
      set((s) => ({ sessions: s.sessions.map((candidate) => candidate.id === sessionId
        ? { ...candidate, state: action === 'land' ? 'landed' : 'discarded', archived: true }
        : candidate) }));
      ended();
      return Promise.resolve(true);
    }
    if (state.conn !== 'live') {
      setError(`Connect to the daemon to ${action} sessions`);
      return Promise.resolve(false);
    }
    set((s) => ({ sessionPending: { ...s.sessionPending, [sessionId]: action } }));
    const done = () => settleSession(sessionId);
    const base = daemonBase();
    return postCmd(base, { kind: action === 'land' ? 'session-land' : 'session-discard', run_id: sessionId })
      .then(() => {
        done();
        ended();
        refreshSnapshot(base).catch(() => {});
        return true;
      })
      .catch((error) => {
        done();
        setError(error instanceof Error ? error.message : String(error));
        refreshSnapshot(base).catch(() => {});
        return false;
      });
  };
  /**
   * Promote a session into a plan. The daemon keeps its ID, panes and (in
   * worktree mode) branch, and retitles its agent pane as the orchestrator,
   * so once the snapshot says so the Plan view binds that pane instead of
   * starting another orchestrator. Demo mode converts it locally.
   */
  const promoteSession = (sessionId: string, title: string): Promise<boolean> => {
    const state = get();
    const session = state.sessions.find((candidate) => candidate.id === sessionId);
    if (!session || state.sessionPending[sessionId]) return Promise.resolve(false);
    setSessionError(sessionId, null);
    const openPlan = () => {
      leaveSession(sessionId);
      get().selectRun(sessionId, 'orch');
    };
    if (state.conn === 'demo') {
      const plan: RunSummary = {
        id: sessionId, title: title.trim() || session.title, root: session.root, attention: 0, artifacts: 0,
        archived: false, workspaceArchived: false,
        settings: {
          ...DEFAULT_PLAN_SETTINGS,
          ...(session.mode === 'worktree' ? { worktree_policy: 'isolated' as const } : {}),
          ...(session.agentCli ? { agent_cli: session.agentCli } : {}),
        },
        branches: session.branch
          ? [{ repo: '', base_branch: session.baseBranch ?? 'main', plan_branch: session.branch, worktree: session.cwd, forked_from: 'demo-base' }]
          : [],
      };
      if (session.agentCli) get().core.retitle(`pane-${sessionId}`, promotedOrchestratorTitle(session.agentCli));
      set((s) => ({
        sessions: s.sessions.filter((candidate) => candidate.id !== sessionId),
        runs: [...s.runs, plan],
        runStages: { ...s.runStages, [sessionId]: [] },
      }));
      openPlan();
      return Promise.resolve(true);
    }
    if (state.conn !== 'live') {
      setSessionError(sessionId, 'Connect to the daemon to promote sessions');
      return Promise.resolve(false);
    }
    set((s) => ({ sessionPending: { ...s.sessionPending, [sessionId]: 'promote' } }));
    const base = daemonBase();
    return postCmd(base, sessionPromoteCommand(sessionId, title))
      .then(() => refreshSnapshot(base).catch(() => {}))
      .then(() => {
        settleSession(sessionId);
        openPlan();
        return true;
      })
      .catch((error) => {
        settleSession(sessionId);
        setSessionError(sessionId, error instanceof Error ? error.message : String(error));
        refreshSnapshot(base).catch(() => {});
        return false;
      });
  };
  /**
   * Post a knowledge command; a refusal lands in knowledgeErrors[key]. Demo
   * mode has no daemon: `demo` applies the change locally instead.
   */
  const knowledgeCommand = (key: string, params: Record<string, unknown>, demo: () => void, check?: string | null,
    pending: { action: string; label: string; settled?: (state: PoolState) => boolean } = { action: 'save', label: 'Saving…' }): Promise<string | null> => {
    const refuse = (message: string) => {
      set((s) => ({ knowledgeErrors: { ...s.knowledgeErrors, [key]: message } }));
      return message;
    };
    if (check) return Promise.resolve(refuse(check));
    set((s) => {
      const { [key]: _cleared, ...knowledgeErrors } = s.knowledgeErrors;
      return { knowledgeErrors };
    });
    const conn = get().conn;
    if (conn === 'demo') {
      demo();
      return Promise.resolve(null);
    }
    if (conn !== 'live') return Promise.resolve(refuse('Connect to the daemon to change workspace knowledge'));
    return track(knowledgeKey(key), params, { ...pending, onError: refuse });
  };
  /** Demo: write an entry as the daemon would. */
  const demoUpsertEntry = (entry: KnowledgeEntry) => set((s) => {
    const index = s.knowledge.findIndex((candidate) => candidate.id === entry.id);
    return { knowledge: index < 0 ? [...s.knowledge, entry] : s.knowledge.map((candidate, i) => i === index ? entry : candidate) };
  });
  /** Demo: keep the workspace's "N knowledge proposals" attention item in step with its pending proposals. */
  const demoSyncKnowledgeAttention = (workspaceId: string) => set((s) => {
    const id = `knowledge:${workspaceId}`;
    const n = s.knowledgeProposals.filter((proposal) => proposal.workspace_id === workspaceId).length;
    return {
      attention: n
        ? s.attention.map((item) => item.id === id ? { ...item, label: item.label.replace(/^\d+ knowledge proposals?/, `${n} knowledge proposal${n === 1 ? '' : 's'}`) } : item)
        : s.attention.filter((item) => item.id !== id),
    };
  });
  const addStage = (params: unknown) => {
    if (get().conn !== 'live') return;
    const base = daemonBase();
    postCmd(base, params)
      .then(() => refreshSnapshot(base))
      .catch(reportCommandError);
  };
  return {
  core: new PanePoolCore(),
  handles: {},
  view: 'home',
  homeFrom: 'orch',
  homeTab: 'plans',
  homeOpenCount: 0,
  openGroups: loadOpenGroups(),
  seen: loadSeen(),
  stages: [],
  runStages: {},
  attempts: [],
  messages: [],
  omittedMessages: {},
  fullHistory: false,
  attention: [],
  briefs: [],
  briefPending: {},
  briefErrors: {},
  briefOutcome: {},
  briefRestoreErrors: {},
  briefDesk: {},
  briefFocusId: null,
  runs: [],
  sessions: [],
  sessionId: null,
  launchKind: null,
  sessionStarting: null,
  sessionCreateError: null,
  sessionPending: {},
  sessionErrors: {},
  planSettingsErrors: {},
  planEditErrors: {},
  planEditPending: {},
  planNotesErrors: {},
  planNotesPending: {},
  globalSettings: DEFAULT_GLOBAL_SETTINGS,
  globalSettingsError: null,
  memoryLimits: null,
  previousPanes: null,
  usage: null,
  claudeAccounts: [],
  settingsOpen: false,
  planSettingsOpen: false,
  stageStatusErrors: {},
  agents: [],
  orchestratorPaneId: null,
  orchViewPaneId: null,
  orchestratorSpawnPending: false,
  orchestratorSpawnError: null,
  panePending: {},
  paneSleepErrors: {},
  paneClosing: {},
  paneMeta: {},
  paneOutputAt: {},
  archivePlanError: null,
  archivingPlanIds: [],
  keepPending: {},
  keepError: null,
  archiveSuggestions: null,
  pauseErrors: {},
  pausePending: {},
  inflight: {},
  landPreviews: {},
  landDialogRunId: null,
  landPending: {},
  landErrors: {},
  baseBranchErrors: {},
  workspaceBases: {},
  workspaceClaudeTrust: {},
  workspaceClaudeAccount: {},
  workspaceSetups: {},
  workspaceTesting: {},
  workspaceSliderDefaults: {},
  workspaceCheckHosts: {},
  workspaceCloudWorkers: {},
  prunePending: false,
  pruneError: null,
  attentionDetailId: null,
  resolutionPending: {},
  resolutionErrors: {},
  resolutionStages: {},
  terminalFilter: 'agents',
  paneErrors: {},
  closedPanes: [],
  maximizedId: null,
  runId: null,
  selectionRevision: 0,
  snapshotCursor: -1,
  conn: 'boot',
  connReason: null,
  reconnecting: false,
  needsOpen: false,
  needsRunFilter: null,
  paletteOpen: false,
  sideOpen: false,
  focusStageId: null,
  stepViewId: null,
  workspaceOpen: false,
  workspaceError: null,
  workspaceRenameErrors: {},
  workspaceNames: {},
  renamingWorkspaceId: null,
  subplanFormFor: null,
  forkFormFor: null,
  knowledge: [],
  knowledgeProposals: [],
  knowledgeReviews: [],
  checks: [],
  knowledgeWorkspace: null,
  knowledgeErrors: {},
  roles: [],
  releases: [],
  roleShown: null,
  roleErrors: {},
  rolePending: {},
  commandError: null,
  setView: (view) => (view === 'home' ? get().goHome() : set({ view })),
  openView: (raw) => {
    const next = resolveView(raw);
    if (next.view === 'home') get().goHome();
    else set(next);
  },
  setTerminalFilter: (terminalFilter) => set({ terminalFilter }),
  setNeedsOpen: (needsOpen) => set({ needsOpen, needsRunFilter: null }),
  openNeedsFor: (runId) => set({ needsOpen: true, needsRunFilter: runId }),
  setPalette: (paletteOpen) => set({ paletteOpen }),
  setSettingsOpen: (settingsOpen) => set({ settingsOpen }),
  setPlanSettingsOpen: (planSettingsOpen) => set({ planSettingsOpen }),
  openPlanSettings: (runId) => {
    get().selectRun(runId, 'orch');
    if (get().runId !== runId) return;
    set({ planSettingsOpen: true });
  },
  setSide: (sideOpen) => set({ sideOpen }),
  goHome: (tab) => {
    const state = get();
    if (state.view === 'home') {
      if (tab) set({ homeTab: tab });
      return;
    }
    // What the user was looking at is read up to now.
    const lookedAt = state.view === 'session' ? state.sessionId : state.runId;
    if (lookedAt) state.markSeen(lookedAt);
    // Always on the Plans board, unless asked (the agents counter asks for Terminals).
    set({ view: 'home', homeFrom: state.view, homeTab: tab ?? 'plans', homeOpenCount: state.homeOpenCount + 1, sideOpen: false, needsOpen: false });
  },
  leaveHome: () => {
    const state = get();
    if (state.view === 'home') set({ view: homeExitView(state) });
  },
  toggleHome: () => (get().view === 'home' ? get().leaveHome() : get().goHome()),
  setHomeTab: (homeTab) => set({ homeTab }),
  setGroupOpen: (workspaceId, open) => {
    const openGroups = { ...get().openGroups, [workspaceId]: open };
    set({ openGroups });
    saveJson(OPEN_GROUPS_KEY, openGroups);
  },
  markSeen: (id) => {
    const state = get();
    const waiting = state.attention.filter((item) => item.runId === id && item.kind === WAITING).map(waitingKey);
    const seen = withSeen(state.seen, id, Date.now(), waiting);
    set({ seen });
    saveJson(SEEN_KEY, seen);
  },
  setWorkspace: (workspaceOpen) => set({ workspaceOpen, workspaceError: null }),
  connect: () => {
    if (previousStop) previousStop();
    if (isDemo()) {
      get().loadDemo();
      return () => {};
    }
    // Live is the normal path. An empty journal stays live and simply has no
    // workspaces yet; it must never silently swap in demo panes.
    const base = daemonBase();
    const ATTEMPTS = 3;
    const BACKOFF_MS = 500;
    const MAX_RECONNECT_MS = 8_000;
    // Honest status: separate "nothing is listening" from "something is
    // listening but speaks a different protocol".
    const reasonOf = (e: unknown) => {
      const msg = e instanceof Error ? e.message : String(e);
      if (e instanceof Error && e.name === 'UnpairedError') return UNPAIRED_REASON + msg;
      if (/handshake|version|schema|unsupported/i.test(msg)) return 'handshake mismatch: ' + msg;
      if (/refused|ECONNREFUSED|fetch|network/i.test(msg)) return 'connection refused at ' + base;
      return msg ? msg : 'unreachable at ' + base;
    };
    let stop = () => {};
    let reconnectTimer: number | undefined;
    let reconnectAttempt = 0;
    let alive = true;
    let wasLive = false;
    const clearReconnect = () => {
      if (reconnectTimer !== undefined) {
        clearTimeout(reconnectTimer);
        reconnectTimer = undefined;
      }
    };
    const scheduleReconnect = (reason: string) => {
      if (!alive) return;
      stop();
      stop = () => {};
      // A refused device token never heals by retrying: pairing again does (RemoteGate).
      if (reason.startsWith(UNPAIRED_REASON)) {
        set({ conn: 'offline', connReason: reason, reconnecting: false });
        return;
      }
      set({ conn: 'offline', connReason: reason, reconnecting: wasLive && !reason.startsWith('handshake mismatch') });
      if (reconnectTimer !== undefined) return;
      const delay = Math.min(BACKOFF_MS * 2 ** reconnectAttempt, MAX_RECONNECT_MS);
      reconnectAttempt += 1;
      reconnectTimer = setTimeout(() => {
        reconnectTimer = undefined;
        attempt(0);
      }, delay) as unknown as number;
    };
    const attempt = (n: number) => {
      if (!alive) return;
      // A (re)connect may reach a restarted daemon whose cursor starts over:
      // its first snapshot replaces whatever the old daemon left.
      refreshSnapshot(base, () => alive, { force: true }).then((snap) => {
        if (!alive) return;
        reconnectAttempt = 0;
        wasLive = true;
        set({ conn: 'live', connReason: null, reconnecting: false });
        // Events come in bursts (a worker's heartbeat, progress and message
        // land together): one refresh in flight, trailing the last event.
        // A refresh that fails after a later reconnect (it hung until its deadline) leaves that one be.
        const refresher = coalesce(() => refreshSnapshot(base, () => alive)
          .catch((e) => { if (stop === stopThis) scheduleReconnect(reasonOf(e)); }));
        const closeStream = openStream(base, snap.cursor, {
          onEvent: refresher.trigger,
          onActivity: (panes) => { if (alive) get().applyActivity(panes); },
          onError: (e) => scheduleReconnect(e instanceof Error ? `${e.message} at ${base}` : `stream disconnected at ${base}`),
        });
        const stopThis = () => {
          refresher.cancel();
          closeStream();
        };
        stop = stopThis;
      }).catch((e) => {
        if (!alive) return;
        // The daemon may still be binding its port while the window opens.
        if (n + 1 < ATTEMPTS) { setTimeout(() => attempt(n + 1), BACKOFF_MS); return; }
        scheduleReconnect(reasonOf(e));
      });
    };
    attempt(0);
    // Back from the background (Safari freezes a hidden page and its sockets
    // may have died meanwhile) or back online: a reconnect waiting out its
    // backoff goes now, and a live stream is checked for silence.
    const wake = () => {
      if (!alive || (typeof document !== 'undefined' && document.visibilityState === 'hidden')) return;
      if (reconnectTimer !== undefined) {
        clearReconnect();
        reconnectAttempt = 0;
        attempt(0);
        return;
      }
      liveStream.check();
    };
    const wakeEvents: Array<[EventTarget, string]> = typeof window === 'undefined' ? [] : [
      [document, 'visibilitychange'], [document, 'resume'], [window, 'pageshow'], [window, 'online'],
    ];
    for (const [target, type] of wakeEvents) target.addEventListener(type, wake);
    const stopThisConnect = () => {
      alive = false;
      for (const [target, type] of wakeEvents) target.removeEventListener(type, wake);
      clearReconnect();
      stop();
    };
    previousStop = stopThisConnect;
    return stopThisConnect;
  },
  applySnapshot: (snap, options) => {
    if (!options?.force && snap.cursor < get().snapshotCursor) return;
    const marks = typeof performance !== 'undefined' && typeof performance.mark === 'function';
    if (marks) performance.mark('sambl:apply-snapshot:start');
    // Sessions are runs too, but never a selectable plan.
    const planRuns = snap.runs.filter((candidate) => !isSessionRun(candidate));
    const sessions = snap.runs.filter(isSessionRun).map(sessionFromRun);
    const byId = new Map(snap.stages.map((s) => [s.id, mapStage(s)] as const));
    const workspaceStates = new Map((snap.workspaces ?? []).map((workspace) => [workspace.id, workspace.archived]));
    const workspaceNames = new Map((snap.workspace_settings ?? []).map((settings) => [settings.workspace_id, settings.display_name ?? null]));
    const selected = get().runId;
    const workspaceId = (candidate: WireRun) => candidate.root?.trim()
      ? `root:${candidate.root.trim().replaceAll('\\', '/').replace(/\/+$/, '').toLowerCase()}`
      : `run:${candidate.id}`;
    const eligible = (candidate: WireRun) => !candidate.archived && !workspaceStates.get(workspaceId(candidate));
    const selectedRun = selected ? planRuns.find((r) => r.id === selected) : null;
    const keep = selectedRun && !workspaceStates.get(workspaceId(selectedRun)) ? selectedRun : null;
    const preferred = !selected ? savedRunId() : null;
    const run = keep
      ?? (preferred ? planRuns.find((candidate) => candidate.id === preferred && eligible(candidate)) : null)
      ?? planRuns.find((candidate) => eligible(candidate) && findOrchestrator(candidate.id, snap.agents, snap.attempts, snap.panes))
      ?? planRuns.find((r) => eligible(r) && (r.status === 'running' || r.status === 'blocked'))
      ?? planRuns.find((r) => !workspaceStates.get(workspaceId(r)))
      ?? null;
    // A session that landed or was discarded (here or from the CLI) leaves the Session view.
    const sessionId = get().sessionId;
    // The Session view of a session still starting has no session yet: it stays.
    const sessionOpen = sessionId ? openSessions(sessions).some((session) => session.id === sessionId) : !!get().sessionStarting;
    const closed = new Set(get().closedPanes);
    const previousMeta = get().paneMeta;
    const activeByPane = new Map(snap.agents.map((agent) => [agent.pane_id, agent] as const));
    const workerPaneIds = new Set(snap.attempts.map((attempt) => `pane-${attempt.id}`));
    const workerAgentIds = new Set(snap.attempts.map((attempt) => attempt.agent_id).filter((id): id is string => !!id));
    const keepCompletedWorkersByRun = Object.fromEntries(snap.runs.map((candidate) => [
      candidate.id,
      candidate.settings?.keep_completed_workers ?? false,
    ])) as Record<string, boolean>;
    const paneMeta: Record<string, PaneTelemetry> = {};
    const dropped = new Set<string>();
    for (const p of snap.panes) {
      const active = activeByPane.get(p.id);
      const worker = workerPaneIds.has(p.id) || (active && workerAgentIds.has(active.id));
      // A running worker's pane sleeps between a daemon restart and its wake: keep it.
      if (closed.has(p.id) || (worker && !active && !p.sleeping && !keepCompletedWorkersByRun[p.run_id])) {
        dropped.add(p.id);
        continue;
      }
      get().core.register(p.id, p.run_id, p.title);
      get().core.retitle(p.id, p.title);
      const previous = previousMeta[p.id];
      const identity = mergePaneIdentity(previous, worker ? 'agent' : paneKindFromSnapshot(p));
      const lifecycle: PaneLifecycle = active
        ? 'live'
        : p.sleeping
          ? 'sleeping'
          : identity.kind === 'agent' && (previous?.lifecycle === 'live' || previous?.lifecycle === 'sleeping' || !!p.restart)
            ? 'stopped'
            : previous?.lifecycle === 'sleeping' ? 'stopped' : previous?.lifecycle ?? 'unknown';
      paneMeta[p.id] = keepMeta(previous, {
        ...previous,
        ...identity,
        lifecycle,
        sleep: active ? undefined : p.sleeping ?? undefined,
        trustAccepted: p.trust_accepted ?? undefined,
        sessionId: active?.id ?? previous?.sessionId,
        // Recorded on Claude pane profiles; older panes without it keep what the launch knew.
        skipPermissions: p.restart?.profile.skip_permissions ?? previous?.skipPermissions,
        claudeAccount: p.restart ? p.restart.profile.claude_account?.id : previous?.claudeAccount,
        accountMove: p.account_move?.to.id,
        accountMoveAuto: p.account_move?.auto || undefined,
        accountMoveWaits: p.account_move?.waits ?? undefined,
        agentCli: p.restart ? agentCliFromBinary(p.restart.profile.binary) : previous?.agentCli,
        size: p.restart ? sameSize(previous?.size, p.restart.cols, p.restart.rows) : previous?.size,
        cwd: p.restart?.cwd || previous?.cwd,
      });
    }
    // The daemon is the truth for panes: one it no longer lists was closed
    // elsewhere (CLI, another window) or never launched. Only the
    // orchestrator this window is starting may be ahead of the daemon.
    const listed = new Set(snap.panes.map((p) => p.id));
    const spawning = get().orchestratorSpawnPending ? get().orchestratorPaneId : null;
    for (const pane of get().core.ordered()) {
      if (!listed.has(pane.id) && pane.id !== spawning) dropped.add(pane.id);
    }
    if (spawning && previousMeta[spawning] && !paneMeta[spawning]) paneMeta[spawning] = previousMeta[spawning];
    const handles = get().handles;
    for (const id of dropped) {
      get().core.remove(id);
      handles[id]?.dispose();
    }
    const droppedHandles = [...dropped].some((id) => handles[id]);
    const isSleeping = (paneId: string) => paneMeta[paneId]?.lifecycle === 'sleeping';
    const selectedOrchestrator = findOrchestrator(run?.id ?? null, snap.agents, snap.attempts, snap.panes);
    const sleepingOrchestrator = selectedOrchestrator ? undefined : findSleepingOrchestrator(run?.id ?? null, snap.panes, snap.attempts, isSleeping);
    const unboundOrchestrator = hasUnboundOrchestrator(run?.id ?? null, snap.panes, snap.attempts, snap.agents, isSleeping);
    const sameRun = run?.id === selected;
    const ownerByStage = new Map(
      snap.attempts
        .filter((attempt) => (attempt.status === 'created' || attempt.status === 'running') && attempt.agent_id)
        .map((attempt) => [attempt.stage_id, attempt.agent_id!] as const),
    );
    const runStages = shareRecord(get().runStages, Object.fromEntries(snap.runs.map((r) => [r.id, r.pipeline.stages
      .map((id) => {
        const stage = byId.get(id);
        if (!stage) return undefined;
        const owner = ownerByStage.get(id);
        return owner ? { ...stage, owner } : stage;
      })
      .filter((stage): stage is Stage => !!stage)])));
    // A dismissed daemon item is hidden until it changes: only its brief (dismissed, in History) shows it.
    const liveAttention = snap.attention.filter((a) => !a.dismissed);
    const attentionFor = countByRun(liveAttention);
    const artifactsFor = countByRun(snap.artifacts);
    const previous = get();
    const namedWorkspaces = Object.fromEntries([...workspaceNames].filter((entry): entry is [string, string] => !!entry[1]?.trim()).map(([id, name]) => [id, name.trim()]));
    // Output times and errors of panes that are gone go with them.
    const prune = <T,>(record: Record<string, T>): Record<string, T> => {
      if (!Object.keys(record).some((id) => !paneMeta[id] && id !== spawning)) return record;
      return Object.fromEntries(Object.entries(record).filter(([id]) => !!paneMeta[id] || id === spawning));
    };
    // A tombstone goes once a snapshot no longer lists its pane: later ones never will.
    const closedPanes = previous.closedPanes.filter((id) => listed.has(id));
    set({
      // `conn` leaves boot here, but goes back to live only through connect():
      // a snapshot a command fetched while the stream is down proves nothing.
      ...(previous.conn === 'boot' ? { conn: 'live' as const } : {}),
      ...(droppedHandles ? { handles: Object.fromEntries(Object.entries(previous.handles).filter(([id]) => !dropped.has(id))) } : {}),
      ...(closedPanes.length !== previous.closedPanes.length ? { closedPanes } : {}),
      ...(previous.maximizedId && dropped.has(previous.maximizedId) ? { maximizedId: null } : {}),
      paneOutputAt: prune(previous.paneOutputAt),
      paneErrors: prune(previous.paneErrors),
      runId: run?.id ?? null,
      sessions: share(previous.sessions, sessions),
      workspaceNames: sameNames(previous.workspaceNames, namedWorkspaces) ? previous.workspaceNames : namedWorkspaces,
      ...(sessionOpen ? {} : { sessionId: null, ...(get().view === 'session' ? { view: 'home' as const } : {}), ...(get().view === 'session' || get().homeFrom === 'session' ? { homeFrom: 'orch' as const } : {}) }),
      orchestratorPaneId: selectedOrchestrator?.pane_id ?? sleepingOrchestrator ?? (sameRun && get().orchestratorSpawnPending ? get().orchestratorPaneId : null),
      orchestratorSpawnPending: !selectedOrchestrator && !sleepingOrchestrator && sameRun && get().orchestratorSpawnPending,
      orchestratorSpawnError: selectedOrchestrator || sleepingOrchestrator || (sameRun && get().orchestratorSpawnPending) ? null : unboundOrchestrator ? ORPHANED_ORCHESTRATOR : sameRun ? get().orchestratorSpawnError : null,
      // Unchanged arrays keep their identity, so memoised selectors and
      // components that read them skip this snapshot.
      agents: share(previous.agents, snap.agents),
      stages: (run ? runStages[run.id] : undefined) ?? share(previous.stages, []),
      runStages,
      attempts: share(previous.attempts, snap.attempts),
      messages: share(previous.messages, snap.messages),
      omittedMessages: reuse(previous.omittedMessages, Object.fromEntries((snap.omitted?.messages ?? []).map((entry) => [entry.run_id, entry.count]))),
      attention: share(previous.attention, liveAttention.map((a) => ({
        id: a.id, label: a.label, cost: a.cost_estimate ?? undefined, runId: a.run_id ?? undefined,
        ...(a.kind ? { kind: a.kind } : {}),
        ...(a.repo != null ? { repo: a.repo } : {}),
        ...(a.base_candidates?.length ? { baseCandidates: a.base_candidates } : {}),
        ...(a.free_bytes != null ? { freeBytes: a.free_bytes } : {}),
        ...(a.needed_bytes != null ? { neededBytes: a.needed_bytes } : {}),
        ...(a.worktrees?.length ? { worktrees: a.worktrees } : {}),
        ...(a.exit_code != null ? { exitCode: a.exit_code } : {}),
        ...(a.log_path != null ? { logPath: a.log_path } : {}),
        ...(a.attempt_id != null ? { attemptId: a.attempt_id } : {}),
        ...(a.agent_id != null ? { agentId: a.agent_id } : {}),
        ...(a.screen_lines?.length ? { screenLines: a.screen_lines } : {}),
        ...(a.type_anyway ? { typeAnyway: true } : {}),
        ...(a.stage_id ? { stageId: a.stage_id } : {}),
        ...(a.waiting ? { waiting: a.waiting } : {}),
        ...(a.pane_id ? { paneId: a.pane_id } : {}),
        ...(a.route?.to === 'orchestrator' ? { withOrchestrator: true } : {}),
        ...(a.route?.note ? { escalationNote: a.route.note } : {}),
        ...(a.test_level ? { testLevel: a.test_level } : {}),
        ...(a.risky?.length ? { risky: a.risky } : {}),
        ...(a.check_id ? { checkId: a.check_id } : {}),
      }))),
      // Older daemons send none.
      briefs: share(previous.briefs, snap.briefs ?? []),
      // A brief open again (restored, or a waiting agent's next turn under the same id) starts afresh.
      ...(Object.keys(previous.briefOutcome).some((id) => !previous.briefPending[id] && (snap.briefs ?? []).some((brief) => brief.id === id && brief.status === 'open'))
        ? { briefOutcome: Object.fromEntries(Object.entries(previous.briefOutcome).filter(([id]) => previous.briefPending[id] || !(snap.briefs ?? []).some((brief) => brief.id === id && brief.status === 'open'))) }
        : {}),
      // A returned stage outlives neither its conflict nor the item's own stage_id.
      resolutionStages: reuse(previous.resolutionStages, Object.fromEntries(Object.entries(previous.resolutionStages).filter(([key]) => snap.attention.some((a) =>
        a.kind === LANDING_CONFLICT && !a.stage_id && a.run_id && resolutionKey(a.run_id, a.repo) === key)))),
      paneMeta: shareMeta(previousMeta, paneMeta),
      runs: share(previous.runs, planRuns.map((r) => ({
        id: r.id, title: r.title, root: r.root, archived: r.archived,
        workspaceArchived: workspaceStates.get(workspaceId(r)) ?? false,
        workspaceName: workspaceNames.get(workspaceId(r)) ?? null,
        settings: r.settings ?? DEFAULT_PLAN_SETTINGS,
        paused: r.paused ?? false,
        pausedAt: r.paused_at ?? null,
        branches: r.branches ?? [],
        baseBranches: r.base_branches ?? [],
        workspaceRepos: r.workspace_repos ?? null,
        parent: r.parent ?? null,
        waits: r.waits ?? [],
        notes: r.notes ?? '',
        // Older daemons send none.
        sliderSuggestions: r.slider_suggestions ?? [],
        forkedFrom: r.forked_from ?? null,
        ...(r.ownership && Object.values(r.ownership).some(Boolean) ? { ownership: r.ownership } : {}),
        // Older daemons send none: not kept, no recorded contact (unknown).
        ...(r.kept ? { kept: true } : {}),
        ...(r.last_user_contact ? { lastUserContact: r.last_user_contact } : {}),
        ...(r.contact_recorded ? { contactRecorded: true } : {}),
        attention: attentionFor(r.id),
        artifacts: artifactsFor(r.id),
      }))),
      globalSettings: reuse(previous.globalSettings, { ...DEFAULT_GLOBAL_SETTINGS, ...snap.settings }),
      memoryLimits: reuse(previous.memoryLimits, snap.memory ?? null),
      previousPanes: reuse(previous.previousPanes, snap.previous_panes ?? null),
      usage: reuse(previous.usage, snap.usage ?? null),
      claudeAccounts: share(previous.claudeAccounts, snap.claude_accounts ?? []),
      workspaceBases: reuse(previous.workspaceBases, Object.fromEntries((snap.workspace_settings ?? []).map((settings) => [settings.workspace_id, settings.base_branches ?? []]))),
      // Older daemons send neither; the snapshot lists pending proposals only.
      knowledge: share(previous.knowledge, snap.knowledge ?? []),
      // Older daemons send none.
      checks: share(previous.checks, snap.checks ?? []),
      knowledgeProposals: share(previous.knowledgeProposals, (snap.knowledge_proposals ?? []).filter(isPending)),
      // Older daemons send none.
      knowledgeReviews: share(previous.knowledgeReviews, snap.knowledge_reviews ?? []),
      // Older daemons send neither.
      roles: share(previous.roles, snap.roles ?? []),
      releases: share(previous.releases, snap.releases ?? []),
      workspaceClaudeTrust: reuse(previous.workspaceClaudeTrust, Object.fromEntries((snap.workspace_settings ?? []).flatMap((settings) => typeof settings.auto_accept_claude_trust === 'boolean' ? [[settings.workspace_id, settings.auto_accept_claude_trust]] : []))),
      workspaceClaudeAccount: reuse(previous.workspaceClaudeAccount, Object.fromEntries((snap.workspace_settings ?? []).flatMap((settings) => settings.claude_account ? [[settings.workspace_id, settings.claude_account]] : []))),
      workspaceSetups: reuse(previous.workspaceSetups, Object.fromEntries((snap.workspace_settings ?? []).map((settings) => [settings.workspace_id, settings.setup_commands ?? []]))),
      workspaceTesting: reuse(previous.workspaceTesting, Object.fromEntries((snap.workspace_settings ?? []).flatMap((settings) => settings.testing ? [[settings.workspace_id, settings.testing]] : []))),
      // Older daemons send none.
      workspaceSliderDefaults: reuse(previous.workspaceSliderDefaults, Object.fromEntries((snap.workspace_settings ?? []).flatMap((settings) => settings.plan_slider_defaults ? [[settings.workspace_id, settings.plan_slider_defaults]] : []))),
      // Older daemons send none.
      workspaceCheckHosts: reuse(previous.workspaceCheckHosts, Object.fromEntries((snap.workspace_settings ?? []).flatMap((settings) => settings.check_host ? [[settings.workspace_id, settings.check_host]] : []))),
      // Older daemons send none.
      workspaceCloudWorkers: reuse(previous.workspaceCloudWorkers, Object.fromEntries((snap.workspace_settings ?? []).flatMap((settings) => settings.cloud_workers ? [[settings.workspace_id, settings.cloud_workers]] : []))),
      snapshotCursor: snap.cursor,
    });
    if (marks) {
      performance.mark('sambl:apply-snapshot:end');
      try {
        performance.measure('sambl:apply-snapshot', 'sambl:apply-snapshot:start', 'sambl:apply-snapshot:end');
      } catch { /* marks cleared meanwhile */ }
    }
    if (!selectedOrchestrator && !sleepingOrchestrator && !unboundOrchestrator) queueMicrotask(() => get().ensureOrchestrator());
    // The recent snapshot left out the details of the plan now selected (an archived plan).
    if (snap.omitted && wantsFullSnapshot(get())) queueMicrotask(() => refreshSnapshot(daemonBase()).catch(() => {}));
  },
  loadFullHistory: () => {
    if (get().fullHistory) return;
    set({ fullHistory: true });
    if (get().conn === 'live') refreshSnapshot(daemonBase()).catch(() => {});
  },
  closeFullHistory: () => {
    if (get().fullHistory) set({ fullHistory: false });
  },
  loadDemo: () => {
    for (const p of [...DEMO_PANES, ...DEMO_SESSION_PANES, ...DEMO_ROLE_PANES]) get().core.register(p.id, p.runId, p.title);
    set({
      sessions: DEMO_SESSIONS.map((session) => ({ ...session })),
      landPreviews: { 'session-7': { preview: DEMO_SESSION_PREVIEW, loading: false } },
      conn: 'demo', runId: 'run-214', stages: demoStagesFor('run-214'), runStages: DEMO_STAGES_BY_RUN,
      agents: [
        { id: 'agent-demo-omp', profile: 'orchestrator · omp', run_id: 'run-214', pane_id: 'pane-1' },
        // The worker of the running step: its pane is a terminal tab of the Plan view.
        { id: 'agent-demo-impl', profile: 'claude', run_id: 'run-214', pane_id: 'pane-2' },
        { id: 'agent-demo-cart', profile: 'claude', run_id: 'run-215', pane_id: 'pane-6' },
        { id: 'agent-demo-session', profile: 'claude', run_id: 'session-7', pane_id: 'pane-session-7' },
      ],
      // Relative timestamps so Home's activity feed reads naturally.
      attempts: [
        { id: 'att-demo-arch', number: 1, run_id: 'run-214', stage_id: 'st-arch', status: 'succeeded', started_at: demoAgo(64 * 60), finished_at: demoAgo(30 * 60) },
        { id: 'att-demo-impl', number: 1, run_id: 'run-214', stage_id: 'st-impl', agent_id: 'agent-demo-impl', status: 'running', started_at: demoAgo(26 * 60), heartbeat_at: demoAgo(40) },
        { id: 'att-demo-contract', number: 1, run_id: 'run-213', stage_id: 'st-contract', agent_id: 'agent-demo-contract', status: 'running', started_at: demoAgo(50 * 60), heartbeat_at: demoAgo(3 * 60) },
        { id: 'att-demo-verify', number: 1, run_id: 'run-212', stage_id: 'st-verify', status: 'failed', started_at: demoAgo(40 * 60), finished_at: demoAgo(12 * 60), exit_reason: 'Retry test timed out after 120s' },
        { id: 'att-demo-summary', number: 1, run_id: 'run-215', stage_id: 'st-summary', agent_id: 'agent-demo-cart', status: 'running', started_at: demoAgo(18 * 60), heartbeat_at: demoAgo(20) },
        { id: 'att-demo-sr-audit', number: 1, run_id: 'run-217', stage_id: 'st-sr-audit', status: 'succeeded', started_at: demoAgo(420 * 60), finished_at: demoAgo(385 * 60) },
        { id: 'att-demo-sr-schema', number: 1, run_id: 'run-217', stage_id: 'st-sr-schema', status: 'succeeded', started_at: demoAgo(380 * 60), finished_at: demoAgo(345 * 60) },
        { id: 'att-demo-sr-tokens', number: 1, run_id: 'run-217', stage_id: 'st-sr-tokens', status: 'succeeded', started_at: demoAgo(340 * 60), finished_at: demoAgo(305 * 60) },
        { id: 'att-demo-sr-ingest', number: 1, run_id: 'run-217', stage_id: 'st-sr-ingest', status: 'succeeded', started_at: demoAgo(300 * 60), finished_at: demoAgo(265 * 60) },
        { id: 'att-demo-sr-backfill', number: 1, run_id: 'run-217', stage_id: 'st-sr-backfill', status: 'succeeded', started_at: demoAgo(260 * 60), finished_at: demoAgo(225 * 60) },
        { id: 'att-demo-sr-ranking', number: 1, run_id: 'run-217', stage_id: 'st-sr-ranking', status: 'succeeded', started_at: demoAgo(220 * 60), finished_at: demoAgo(185 * 60) },
        { id: 'att-demo-sr-facets', number: 1, run_id: 'run-217', stage_id: 'st-sr-facets', status: 'succeeded', started_at: demoAgo(180 * 60), finished_at: demoAgo(145 * 60) },
        { id: 'att-demo-sr-api', number: 1, run_id: 'run-217', stage_id: 'st-sr-api', status: 'succeeded', started_at: demoAgo(140 * 60), finished_at: demoAgo(105 * 60) },
        { id: 'att-demo-sr-ui-box', number: 1, run_id: 'run-217', stage_id: 'st-sr-ui-box', agent_id: 'agent-demo-sr-ui-box', status: 'running', started_at: demoAgo(100 * 60), heartbeat_at: demoAgo(30) },
        { id: 'att-demo-sr-ui-results', number: 1, run_id: 'run-217', stage_id: 'st-sr-ui-results', agent_id: 'agent-demo-sr-ui-results', status: 'running', started_at: demoAgo(100 * 60), heartbeat_at: demoAgo(30) },
        { id: 'att-demo-bx-audit', number: 1, run_id: 'run-218', stage_id: 'st-bx-audit', status: 'succeeded', started_at: demoAgo(1800 * 60), finished_at: demoAgo(1775 * 60) },
        { id: 'att-demo-bx-format', number: 1, run_id: 'run-218', stage_id: 'st-bx-format', status: 'succeeded', started_at: demoAgo(1768 * 60), finished_at: demoAgo(1743 * 60) },
        { id: 'att-demo-bx-query', number: 1, run_id: 'run-218', stage_id: 'st-bx-query', status: 'succeeded', started_at: demoAgo(1736 * 60), finished_at: demoAgo(1711 * 60) },
        { id: 'att-demo-bx-writer-1', number: 1, run_id: 'run-218', stage_id: 'st-bx-writer', status: 'failed', started_at: demoAgo(1704 * 60), finished_at: demoAgo(1684 * 60), exit_reason: 'Out of memory on the 2 GB fixture' },
        { id: 'att-demo-bx-writer-2', number: 2, run_id: 'run-218', stage_id: 'st-bx-writer', status: 'succeeded', started_at: demoAgo(1682 * 60), finished_at: demoAgo(1652 * 60) },
        { id: 'att-demo-bx-vat', number: 1, run_id: 'run-218', stage_id: 'st-bx-vat', status: 'succeeded', started_at: demoAgo(1650 * 60), finished_at: demoAgo(1625 * 60) },
        { id: 'att-demo-bx-ui', number: 1, run_id: 'run-218', stage_id: 'st-bx-ui', status: 'succeeded', started_at: demoAgo(1618 * 60), finished_at: demoAgo(1593 * 60) },
        { id: 'att-demo-bx-mail', number: 1, run_id: 'run-218', stage_id: 'st-bx-mail', status: 'succeeded', started_at: demoAgo(1586 * 60), finished_at: demoAgo(1561 * 60) },
        { id: 'att-demo-bx-tests', number: 1, run_id: 'run-218', stage_id: 'st-bx-tests', status: 'succeeded', started_at: demoAgo(1554 * 60), finished_at: demoAgo(1529 * 60) },
        { id: 'att-demo-bx-verify', number: 1, run_id: 'run-218', stage_id: 'st-bx-verify', status: 'succeeded', started_at: demoAgo(1522 * 60), finished_at: demoAgo(1497 * 60) },
      ],
      messages: [
        { id: 'msg-demo-1', run_id: 'run-213', stage_id: 'st-contract', from: 'reviewer', to: 'orchestrator', message_type: 'message', subject: 'Two endpoints still return the old error shape', body: '', created_at: demoAgo(4 * 60) },
        { id: 'msg-demo-3', run_id: 'run-213', stage_id: 'st-contract', attempt_id: 'att-demo-contract', from: 'reviewer', to: 'orchestrator', message_type: 'question', subject: 'Worker question', body: 'Should the v1 error shape stay for one more release, or can the handlers switch now?', created_at: demoAgo(6 * 60) },
        { id: 'msg-demo-arch-done', run_id: 'run-214', stage_id: 'st-arch', attempt_id: 'att-demo-arch', from: 'agent-demo-arch', to: 'orchestrator', message_type: 'worker_done', subject: 'Survey retry literals completed',
          body: 'Found **14** retry literals in 6 handlers; the table is in `docs/retry-survey.md`.\n\n- 9 use `base * attempt` (linear, no cap)\n- 3 retry forever on 409\n- 2 sleep a fixed 30 s\n\nTests: `npx vitest run src/handlers` 48 passed. Nothing left outside the scratch dir.', created_at: demoAgo(30 * 60) },
        { id: 'msg-demo-arch-q', run_id: 'run-214', stage_id: 'st-arch', attempt_id: 'att-demo-arch', from: 'agent-demo-arch', to: 'orchestrator', message_type: 'question', subject: 'Worker question', body: 'Do the admin handlers count, or only case notes?', created_at: demoAgo(52 * 60) },
        { id: 'msg-demo-arch-a', run_id: 'run-214', stage_id: 'st-arch', attempt_id: 'att-demo-arch', from: 'orchestrator', to: 'agent-demo-arch', message_type: 'message', subject: 'Re: Worker question', body: 'Case notes only; admin moves in the next plan.', created_at: demoAgo(50 * 60) },
        { id: 'msg-demo-impl-progress', run_id: 'run-214', stage_id: 'st-impl', attempt_id: 'att-demo-impl', from: 'agent-demo-impl', to: 'orchestrator', message_type: 'progress', subject: 'Progress 0.6', body: 'Retry loop in place, writing the backoff tests.', created_at: demoAgo(6 * 60) },
        { id: 'msg-demo-verify-done', run_id: 'run-212', stage_id: 'st-loop', from: 'agent-demo-loop', to: 'orchestrator', message_type: 'worker_done', subject: 'Fix retry loop completed', body: 'The loop now stops after `maxTries`; 2 regression tests added.', created_at: demoAgo(45 * 60) },
        { id: 'msg-demo-2', run_id: 'run-215', stage_id: 'st-summary', from: 'claude · cart summary', to: 'orchestrator', message_type: 'message', subject: 'Totals and tax rows render; wiring discounts next', body: '', created_at: demoAgo(2 * 60) },
        ...demoRoleMessages(demoAgo),
      ],
      attention: [
        { id: 'attn-demo-contract', label: 'Approve the API contract change', runId: 'run-213' },
        { id: `knowledge:${DEMO_KNOWLEDGE_WORKSPACE}`, label: '2 knowledge proposals in acme', runId: 'run-220', kind: 'knowledge-proposals' },
        // The daemon's own items, as Needs you shows them: a stalled worker, a memory limit, held messages, a restart.
        { id: 'worker-stalled-att-demo-contract', kind: 'worker-stalled', runId: 'run-213', attemptId: 'att-demo-contract', agentId: 'agent-demo-contract',
          label: "Worker agent-demo-contract of 'API contract' (att-demo-contract) made no visible progress for 14 minutes and did not react to a nudge.",
          screenLines: ['● Bash(cargo test -p api contract::)', '  ⎿  Compiling api v0.9.0', '  ⎿  Running… (13m 52s)', '✻ Waiting for cargo… (14m 08s · esc to interrupt)'] },
        { id: 'memory-limit-att-demo-summary', kind: 'memory-limit', runId: 'run-215', attemptId: 'att-demo-summary', agentId: 'agent-demo-cart',
          label: 'ng test in Cart summary hit the 8 GB memory limit after 9m 47s and was stopped; the worker was told to run a narrower command.' },
        { id: 'messages-waiting-pane-2', kind: 'messages-waiting', label: '2 messages wait for the sleeping orchestrator of Tailwind v4 upgrade (archived): wake the pane, or discard them.' },
        // Claude usage (demo-usage.ts): the second account near its 5-hour limit, and a worker that hit it.
        { id: 'usage-near-limit-claude-work', kind: 'usage-near-limit', label: `Claude usage near its limit: session 93% · resets ${clockTime(Date.now() + 47 * 60_000)} (${DEMO_ACCOUNTS[1]})` },
        { id: 'usage-limit-pane-6', kind: 'usage-limit', runId: 'run-215', agentId: 'agent-demo-cart', paneId: 'pane-6',
          label: `Claude usage limit hit (session limit) · resets ${clockTime(Date.now() + 47 * 60_000)}` },
        { id: 'daemon-restarted-demo', kind: 'daemon-restarted', exitCode: 1, logPath: 'C:\\Users\\you\\AppData\\Roaming\\sambl\\logs\\sambld.log', label: 'Sambl restarted after the PC slept; 6 panes were open and sleep now, conversations kept.' },
      ],
      briefs: [...demoBriefs(demoAgo), ...demoRoleBriefs(demoAgo)],
      roles: demoRoles(demoAgo),
      releases: demoReleases(demoAgo),
      ...demoKnowledge(),
      checks: [...demoChecks(), ...demoDoneChecks()],
      workspaceCheckHosts: { [DEMO_CHECK_HOST_WORKSPACE]: DEMO_WORKSPACE_CHECK_HOST },
      globalSettings: { ...get().globalSettings, check_host: DEMO_CHECK_HOST, max_heavy_jobs: 1 },
      orchestratorPaneId: 'pane-1',
      // The restart item's "Wake previous panes (6)": the demo's six plan panes were open before the (demo) restart 27 minutes ago.
      previousPanes: { restarted_at: String(Date.now() - 27 * 60_000), awake: DEMO_PANES.map((p) => p.id), asleep: DEMO_PANES.map((p) => p.id) },
      // Claude usage: two accounts, the second near its 5-hour limit (`&usage=` picks another case, demo-usage.ts).
      usage: demoUsage(Date.now(), demoUsageCase()),
      claudeAccounts: demoClaudeAccounts(),
      orchestratorSpawnPending: false,
      paneOutputAt: { 'pane-1': Date.now(), 'pane-2': Date.now() - 2_000, 'pane-6': Date.now() - 8_000, 'pane-session-7': Date.now() - 4_000 },
      paneMeta: {
        'pane-role-coordinator-1a2b3c4d': { kind: 'agent', historicalKinds: ['agent'], lifecycle: 'live', agentCli: 'claude', activityTitle: 'Ordering the cart plans' },
        'pane-role-check-host-1a2b3c4d': { kind: 'agent', historicalKinds: ['agent'], lifecycle: 'sleeping', agentCli: 'claude', sleep: { reason: 'idle', at: String(Date.now() - 2 * 60_000), screen: '' } },
        'pane-1': { kind: 'agent', historicalKinds: ['agent'], lifecycle: 'live', activityTitle: 'Reviewing retry handlers' },
        'pane-2': { kind: 'agent', historicalKinds: ['agent'], lifecycle: 'live', activityTitle: 'Replacing retry literals' },
        'pane-3': { kind: 'terminal', historicalKinds: ['terminal'], lifecycle: 'live', sessionId: 'terminal-demo' },
        'pane-4': { kind: 'agent', historicalKinds: ['agent'], lifecycle: 'live', sessionId: 'agent-vite' },
        'pane-5': { kind: 'terminal', historicalKinds: ['terminal'], lifecycle: 'live', sessionId: 'server-demo' },
        'pane-6': { kind: 'agent', historicalKinds: ['agent'], lifecycle: 'live', activityTitle: 'Rendering tax rows' },
        'pane-session-7': { kind: 'agent', historicalKinds: ['agent'], lifecycle: 'live', activityTitle: 'Stabilising login spec' },
        'pane-session-8': { kind: 'terminal', historicalKinds: ['terminal'], lifecycle: 'stopped' },
      },
      runs: [
        { id: 'run-214', title: 'WF Migration · retry', attention: 1, artifacts: 2, root: 'C:\\demo\\repo-a', settings: DEFAULT_PLAN_SETTINGS, lastUserContact: demoContact(25 * 60, 'pane_input'), contactRecorded: true },
        { id: 'run-213', title: 'Endpoint sweep', attention: 1, artifacts: 0, root: 'C:\\demo\\repo-a', settings: DEFAULT_PLAN_SETTINGS, lastUserContact: demoContact(3 * 3600, 'chat'), contactRecorded: true },
        { id: 'run-215', title: 'Checkout redesign', attention: 0, artifacts: 0, root: 'C:\\demo\\repo-a', settings: DEFAULT_PLAN_SETTINGS, kept: true, lastUserContact: demoContact(2 * 86400, 'brief_answer'), contactRecorded: true,
          sliderSuggestions: [{ slider: 'testing', to: 'careful', by: 'agent-demo-cart-orch', created_at: demoAgo(2 * 60), reason: 'Step "Cart summary" changes `src/billing/totals.ts`, which the workspace marks as a risky path (at least Affected).' }] },
        { id: 'run-216', title: 'Checkout redesign · Stripe Elements', attention: 0, artifacts: 0, root: 'C:\\demo\\repo-a', settings: DEFAULT_PLAN_SETTINGS, contactRecorded: true,
          paused: true, pausedAt: demoAgo(20 * 60),
          forkedFrom: { run_id: 'run-215', title: 'Checkout redesign', at: String(Date.now() - 20 * 60_000), done_stages: ['Audit checkout flow', 'Extract price helpers', 'Draft cart layout'] } },
        { id: 'run-212', title: 'Fix loop', attention: 0, artifacts: 1, root: 'C:\\demo\\repo-b', settings: DEFAULT_PLAN_SETTINGS, lastUserContact: demoContact(9 * 86400, 'chat', true) },
        { id: 'run-217', title: 'Search index rewrite', attention: 0, artifacts: 0, root: 'C:\\demo\\repo-b', settings: DEFAULT_PLAN_SETTINGS, lastUserContact: demoContact(86400, 'pane_input'), contactRecorded: true },
        { id: 'run-218', title: 'Billing CSV export', attention: 0, artifacts: 0, root: 'C:\\demo\\repo-b', settings: DEFAULT_PLAN_SETTINGS, lastUserContact: demoContact(12 * 86400, 'brief_answer', true),
          branches: [{ repo: '', plan_branch: 'sambl/plan/run-218', base_branch: 'main', forked_from: '9c1e2f0a', worktree: 'C:\\demo\\worktrees\\run-218',
            landed: { at: String(Date.now() - 19 * 3_600_000), from: '9c1e2f0a', to: '4b7d3e21' } }] },
        { id: 'run-211', title: 'Tailwind v4 upgrade', attention: 0, artifacts: 0, root: 'C:\\demo\\repo-b', archived: true, settings: DEFAULT_PLAN_SETTINGS },
        { id: 'run-220', title: 'Acme Admin', attention: 0, artifacts: 0, root: 'C:\\demo\\acme', settings: DEFAULT_PLAN_SETTINGS, kept: true, lastUserContact: demoContact(4 * 86400, 'chat'), contactRecorded: true },
        { id: 'run-221', title: 'Admin API', attention: 0, artifacts: 0, root: 'C:\\demo\\acme', parent: 'run-220', settings: DEFAULT_PLAN_SETTINGS },
        { id: 'run-222', title: 'Admin UI', attention: 0, artifacts: 0, root: 'C:\\demo\\acme', parent: 'run-220', waits: [{ run_id: 'run-221', until: 'done' }], settings: DEFAULT_PLAN_SETTINGS },
        { id: 'run-223', title: 'Admin docs', attention: 0, artifacts: 0, root: 'C:\\demo\\acme', parent: 'run-220', settings: DEFAULT_PLAN_SETTINGS },
      ],
    });
  },
  dismissAttention: (id) => set((s) => ({ attention: s.attention.filter((a) => a.id !== id) })),
  answerBrief: (briefId, answer) => resolveBrief(briefId, answer, false),
  dismissBrief: (briefId) => resolveBrief(briefId, {}, true),
  dismissBriefs: async (briefIds) => {
    const done = await Promise.all(briefIds.map((briefId) => resolveBrief(briefId, {}, true, false)));
    if (get().conn === 'live') refreshSnapshot(daemonBase()).catch(() => {});
    return done.filter(Boolean).length;
  },
  restoreBrief: (briefId) => {
    const state = get();
    const brief = state.briefs.find((candidate) => candidate.id === briefId);
    if (!brief || brief.status !== 'dismissed') return Promise.resolve(false);
    const { [briefId]: _error, ...briefRestoreErrors } = state.briefRestoreErrors;
    const reopen = (s: PoolState) => {
      const { [briefId]: _outcome, ...briefOutcome } = s.briefOutcome;
      return {
        briefOutcome,
        briefs: s.briefs.map((candidate) => (candidate.id === briefId && candidate.status === 'dismissed'
          ? { ...candidate, status: 'open' as const, dismissed_by: null, dismissed_by_id: null, dismissed_at: null, updated_at: String(Date.now()) }
          : candidate)),
      };
    };
    // Focus goes to the reopened card (the History row and its Restore button go).
    if (state.conn === 'demo') {
      set((s) => ({ briefRestoreErrors, ...reopen(s), briefFocusId: briefId }));
      return Promise.resolve(true);
    }
    if (state.conn !== 'live') return Promise.resolve(false);
    set({ briefRestoreErrors });
    const base = daemonBase();
    return postCmd(base, { kind: 'brief-restore', brief_id: briefId })
      .then(() => {
        set((s) => ({ ...reopen(s), briefFocusId: briefId }));
        refreshSnapshot(base).catch(() => {});
        return true;
      })
      .catch((error) => {
        set((s) => ({ briefRestoreErrors: { ...s.briefRestoreErrors, [briefId]: error instanceof Error ? error.message : String(error) } }));
        return false;
      });
  },
  openBrief: (briefId) => set({ briefFocusId: briefId, needsOpen: true, needsRunFilter: null }),
  focusBrief: (briefId) => {
    const state = get();
    const runId = state.briefs.find((brief) => brief.id === briefId)?.run_id;
    if (runId && openSessions(state.sessions).some((session) => session.id === runId)) state.selectSession(runId);
    else if (runId && state.runs.some((run) => run.id === runId)) state.selectRun(runId, state.view === 'work' ? 'work' : 'orch');
    get().openBrief(briefId);
  },
  markBriefForDesk: (briefId) => {
    const state = get();
    const brief = state.briefs.find((candidate) => candidate.id === briefId);
    if (!brief || brief.status !== 'open' || brief.needs_desk || state.briefDesk[briefId]) return;
    const { [briefId]: _error, ...briefErrors } = state.briefErrors;
    set((s) => ({ briefErrors, briefDesk: { ...s.briefDesk, [briefId]: true } }));
    // Daemon items are not journaled: their mark stays in this window.
    if (state.conn !== 'live' || brief.source === 'attention') return;
    const base = daemonBase();
    postCmd(base, { kind: 'brief-set-needs-desk', brief_id: briefId, needs_desk: true })
      .then(() => refreshSnapshot(base).catch(() => {}))
      .catch((error) => set((s) => {
        const { [briefId]: _undone, ...briefDesk } = s.briefDesk;
        return { briefDesk, briefErrors: { ...s.briefErrors, [briefId]: error instanceof Error ? error.message : String(error) } };
      }));
  },
  dismissDaemonRestart: (id) => {
    intent({ kind: 'attention-dismiss', id });
    set((s) => ({ attention: s.attention.filter((a) => a.id !== id) }));
  },
  wakePreviousPanes: () => {
    void track(WAKE_PREVIOUS_KEY, { kind: 'panes-wake-previous' }, {
      action: 'wake',
      label: 'Waking…',
      settled: (s) => !!s.previousPanes?.woken_at,
    });
  },
  nudgeAttempt: (attemptId) => intent({ kind: 'attempt-nudge', attempt_id: attemptId }),
  typeAnyway: (agentId) => intent({ kind: 'input-type-anyway', agent_id: agentId }),
  restartAttempt: (attemptId) => intent({ kind: 'attempt-restart', attempt_id: attemptId }),
  resolveRisky: (attemptId, acceptRisk) => intent({ kind: 'attempt-risky-resolve', attempt_id: attemptId, accept_risk: acceptRisk }),
  resolveAttention: (id) => {
    if (get().conn === 'live') {
      postCmd(daemonBase(), { kind: 'lease-release', lease_id: id }).catch(() => {});
    }
    set((s) => ({ attention: s.attention.filter((a) => a.id !== id) }));
  },
  stageMove: (id, to) => {
    const runId = get().runId;
    // `to` is a drop slot that counts the dragged step itself; the daemon
    // takes the step next to which it lands.
    const { stages } = get();
    const from = stages.findIndex((s) => s.id === id);
    if (get().conn === 'demo') {
      set((s) => ({ stages: moveStage(s.stages, id, to) }));
      return Promise.resolve(null);
    }
    if (!runId || from < 0 || to === from || to === from + 1) return Promise.resolve(null);
    const anchor = to < stages.length
      ? { before: stages[to].id }
      : { after: stages[stages.length - 1].id };
    return stageCommand(id, runId, 'move', { kind: 'plan-move-stage', run_id: runId, stage_id: id, ...anchor }, { replace: true });
  },
  stageRemove: (id) => {
    const runId = get().runId;
    if (get().conn === 'demo') {
      set((s) => ({ stages: removeStage(s.stages, id) }));
      return Promise.resolve(null);
    }
    if (!runId) return Promise.resolve(null);
    return stageCommand(id, runId, 'remove', { kind: 'plan-remove-stage', run_id: runId, stage_id: id }, { settled: (stage) => !stage });
  },
  archivePlan: (planId, requestedArchived) => {
    const plan = get().runs.find((run) => run.id === (planId ?? get().runId));
    if (!plan) return;
    const archived = requestedArchived ?? !plan.archived;
    if (get().conn === 'demo') {
      set((s) => ({ runs: s.runs.map((run) => run.id === plan.id ? { ...run, archived } : run) }));
      return;
    }
    if (get().conn !== 'live') {
      set({ archivePlanError: 'Connect to the daemon to archive or restore plans' });
      return;
    }
    // Other plans' archives may be in flight; only this plan's own waits.
    if (get().archivingPlanIds.includes(plan.id)) return;
    set((s) => ({ archivePlanError: null, archivingPlanIds: [...s.archivingPlanIds, plan.id] }));
    postCmd(daemonBase(), { kind: 'run-set-archived', run_id: plan.id, archived })
      .then(() => refreshSnapshot(daemonBase()))
      .catch((error) => set({ archivePlanError: error instanceof Error ? error.message : String(error) }))
      .finally(() => set((s) => ({ archivingPlanIds: s.archivingPlanIds.filter((id) => id !== plan.id) })));
  },
  archivePlans: async (planIds) => {
    if (get().conn === 'demo') {
      set((s) => ({
        runs: s.runs.map((run) => planIds.includes(run.id) ? { ...run, archived: true } : run),
        archiveSuggestions: s.archiveSuggestions?.filter((suggestion) => !planIds.includes(suggestion.run_id)) ?? null,
      }));
      return planIds.map((run_id) => ({ run_id }));
    }
    if (get().conn !== 'live') {
      set({ archivePlanError: 'Connect to the daemon to archive or restore plans' });
      return null;
    }
    // Every chosen plan shows as archiving until the batch is done.
    const ids = planIds.filter((id) => !get().archivingPlanIds.includes(id));
    if (!ids.length) return [];
    set((s) => ({ archivePlanError: null, archivingPlanIds: [...s.archivingPlanIds, ...ids] }));
    try {
      const reply = await postCmd(daemonBase(), { kind: 'runs-set-archived', run_ids: ids, archived: true }) as { result?: { plans?: PlanArchiveResult[] } } | undefined;
      // Each plan asked for is in the answer; one missing from it counts as archived (the request was accepted).
      const plans = reply?.result?.plans ?? [];
      return ids.map((id) => plans.find((plan) => plan.run_id === id) ?? { run_id: id });
    } catch (error) {
      set({ archivePlanError: error instanceof Error ? error.message : String(error) });
      return null;
    } finally {
      set((s) => ({ archivingPlanIds: s.archivingPlanIds.filter((id) => !ids.includes(id)) }));
      // The results do not wait for the rows to update.
      void refreshSnapshot(daemonBase()).catch(() => {});
    }
  },
  setPlanKept: async (runId, kept) => {
    if (get().conn === 'demo') {
      set((s) => ({
        runs: s.runs.map((run) => run.id === runId ? { ...run, kept } : run),
        archiveSuggestions: kept ? s.archiveSuggestions?.filter((suggestion) => suggestion.run_id !== runId) ?? null : s.archiveSuggestions,
      }));
      return null;
    }
    if (get().conn !== 'live') {
      const message = 'Connect to the daemon to keep plans';
      set({ keepError: { runId, message } });
      return message;
    }
    if (get().keepPending[runId]) return null;
    set((s) => ({ keepError: s.keepError?.runId === runId ? null : s.keepError, keepPending: { ...s.keepPending, [runId]: true } }));
    try {
      await postCmd(daemonBase(), { kind: 'run-set-kept', run_id: runId, kept });
      // A kept plan is no longer suggested.
      if (kept) set((s) => ({ archiveSuggestions: s.archiveSuggestions?.filter((suggestion) => suggestion.run_id !== runId) ?? null }));
      await refreshSnapshot(daemonBase()).catch(() => {});
      return null;
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      set({ keepError: { runId, message } });
      return message;
    } finally {
      set((s) => {
        const { [runId]: _done, ...keepPending } = s.keepPending;
        return { keepPending };
      });
    }
  },
  loadArchiveSuggestions: async () => {
    const state = get();
    if (state.conn === 'demo') {
      set({ archiveSuggestions: demoArchiveSuggestions(state.runs, Date.now()) });
      return;
    }
    if (state.conn !== 'live') return;
    try {
      const reply = await postCmd(daemonBase(), { kind: 'plan-archive-suggestions' }) as { result?: ArchiveSuggestions } | undefined;
      set({ archiveSuggestions: reply?.result?.suggestions ?? [] });
    } catch {
      // An older daemon does not know the request: no suggestions.
      set({ archiveSuggestions: [] });
    }
  },
  pausePlan: (runId, options = {}) => setPaused(runId, true, !!options.stopWorkers, options.source ?? 'plan'),
  resumePlan: (runId, options = {}) => setPaused(runId, false, false, options.source ?? 'plan'),
  clearPauseError: (runId) => set((s) => {
    const { [runId]: _cleared, ...pauseErrors } = s.pauseErrors;
    return { pauseErrors };
  }),
  archiveWorkspace: (workspaceId, archived) => {
    if (get().conn !== 'live') {
      set({ workspaceError: 'Connect to the daemon to archive or restore workspaces' });
      return;
    }
    set({ workspaceError: null });
    postCmd(daemonBase(), { kind: 'workspace-set-archived', workspace_id: workspaceId, archived })
      .then(() => refreshSnapshot(daemonBase()))
      .catch((error) => set({ workspaceError: error instanceof Error ? error.message : String(error) }));
  },
  setSubplanForm: (subplanFormFor) => set({ subplanFormFor }),
  setForkForm: (forkFormFor) => set({ forkFormFor }),
  forkPlan: (runId, title, includeUnfinished) => {
    const state = get();
    const source = state.runs.find((run) => run.id === runId);
    if (!source) return Promise.resolve(`Unknown plan ${runId}`);
    const name = title.trim() || forkTitle(source);
    if (state.conn === 'demo') {
      const id = `${runId}-fork-${Date.now().toString(36)}`;
      const stages = state.runId === runId ? state.stages : state.runStages[runId] ?? [];
      set((s) => ({
        runs: [...s.runs, demoFork(source, id, name, stages)],
        runStages: { ...s.runStages, [id]: forkedStages(stages, includeUnfinished, id) },
      }));
      get().selectRun(id);
      return Promise.resolve(null);
    }
    if (state.conn !== 'live') return Promise.resolve('Connect to the daemon to fork plans');
    const base = daemonBase();
    const before = new Set(state.runs.map((run) => run.id));
    const selectionRevision = state.selectionRevision;
    return postCmd(base, forkCommand(runId, name, includeUnfinished)).then(
      () => refreshSnapshot(base).then((snapshot) => {
        const fork = [...snapshot.runs].reverse().find((run) => !before.has(run.id) && run.forked_from?.run_id === runId);
        if (fork && get().selectionRevision === selectionRevision) get().selectRun(fork.id);
        return null;
      }, () => null),
      (error) => (error instanceof Error ? error.message : String(error)),
    );
  },
  setRenamingWorkspace: (renamingWorkspaceId) => set((s) => {
    if (renamingWorkspaceId) return { renamingWorkspaceId };
    const { [s.renamingWorkspaceId ?? '']: _cleared, ...workspaceRenameErrors } = s.workspaceRenameErrors;
    return { renamingWorkspaceId, workspaceRenameErrors };
  }),
  renameWorkspace: (workspaceId, name) => {
    const trimmed = name.trim();
    const refuse = (message: string) => {
      set((s) => ({ workspaceRenameErrors: { ...s.workspaceRenameErrors, [workspaceId]: message } }));
      return Promise.resolve(message);
    };
    if ([...trimmed].length > WORKSPACE_NAME_MAX) return refuse(`Workspace name is longer than ${WORKSPACE_NAME_MAX} characters`);
    set((s) => {
      const { [workspaceId]: _cleared, ...workspaceRenameErrors } = s.workspaceRenameErrors;
      return { workspaceRenameErrors };
    });
    const conn = get().conn;
    if (conn === 'demo') {
      // Demo data has no daemon: rename in place.
      set((s) => {
        const { [workspaceId]: _renamed, ...workspaceNames } = s.workspaceNames;
        return {
          runs: s.runs.map((run) => workspaceKey(run.root, run.id) === workspaceId ? { ...run, workspaceName: trimmed || null } : run),
          workspaceNames: trimmed ? { ...workspaceNames, [workspaceId]: trimmed } : workspaceNames,
        };
      });
      return Promise.resolve(null);
    }
    if (conn !== 'live') return refuse('Connect to the daemon to rename workspaces');
    const base = daemonBase();
    return postCmd(base, { kind: 'workspace-rename', workspace_id: workspaceId, name: trimmed })
      .then(() => {
        refreshSnapshot(base).catch(() => {});
        return null;
      }, (error) => refuse(error instanceof Error ? error.message : String(error)));
  },
  openKnowledge: (knowledgeWorkspace) => set({ knowledgeWorkspace }),
  openRole: (workspaceId, roleId) => {
    const state = get();
    set({ roleShown: { workspaceId, roleId }, view: 'role', maximizedId: null, selectionRevision: state.selectionRevision + 1 });
  },
  roleCommand: (key, params) => {
    const settle = (error: string | null) => {
      set((s) => {
        const { [key]: _done, ...rolePending } = s.rolePending;
        const { [key]: _old, ...roleErrors } = s.roleErrors;
        return { rolePending, roleErrors: error ? { ...roleErrors, [key]: error } : roleErrors };
      });
      return error;
    };
    const conn = get().conn;
    if (conn === 'demo') {
      set((s) => demoRoleCommand(s, params));
      return Promise.resolve(settle(null));
    }
    if (conn !== 'live') return Promise.resolve(settle('Connect to the daemon first'));
    set((s) => ({ rolePending: { ...s.rolePending, [key]: true } }));
    const base = daemonBase();
    return postCmd(base, params).then(() => {
      refreshSnapshot(base).catch(() => {});
      return settle(null);
    }, (error) => settle(error instanceof Error ? error.message : String(error)));
  },
  fetchProduction: (workspaceId) => {
    const conn = get().conn;
    if (conn === 'demo') return Promise.resolve(demoProduction(workspaceId));
    if (conn !== 'live') return Promise.resolve(null);
    const base = daemonBase();
    return Promise.all([
      postCmd(base, { kind: 'workspace-prod-show', workspace_id: workspaceId }).then((json) => rpcResult<ProdShow>(json, 'workspace-prod-show')),
      postCmd(base, { kind: 'prod-log', workspace_id: workspaceId }).then((json) => rpcResult<ProdLog>(json, 'prod-log')),
    ]).then(([show, log]) => (show && log ? { show, log } : null), () => null);
  },
  fetchRoleHistory: (workspaceId, roleId) => {
    const conn = get().conn;
    if (conn === 'demo') return Promise.resolve(demoRoleHistory(get().roles, workspaceId, roleId));
    if (conn !== 'live') return Promise.resolve(null);
    return postCmd(daemonBase(), { kind: 'role-state-history', workspace_id: workspaceId, role_id: roleId })
      .then((json) => rpcResult<RoleStateHistory>(json, 'role-state-history'), () => null);
  },
  fetchRoleLog: (workspaceId, roleId) => {
    const conn = get().conn;
    if (conn === 'demo') return Promise.resolve(demoRoleLog(roleId));
    if (conn !== 'live') return Promise.resolve(null);
    return postCmd(daemonBase(), { kind: 'role-show', workspace_id: workspaceId, role_id: roleId, log: true })
      .then((json) => rpcResult<RoleInfo>(json, 'role-show')?.log ?? [], () => null);
  },
  resolveKnowledge: (proposalId, accept, edit, note) => {
    const fields: KnowledgeEditFields = Object.fromEntries(Object.entries({
      ...edit,
      ...(edit?.title !== undefined ? { title: edit.title.trim() } : {}),
      ...(edit?.body !== undefined ? { body: edit.body.trim() } : {}),
    }).filter(([, value]) => value !== undefined));
    const edited = accept && Object.keys(fields).length > 0;
    const params = {
      kind: 'knowledge-resolve', proposal_id: proposalId, accept,
      ...(edited ? { edit: fields } : {}),
      ...(note?.trim() ? { note: note.trim() } : {}),
    };
    return knowledgeCommand(proposalId, params, () => {
      const proposal = get().knowledgeProposals.find((candidate) => candidate.id === proposalId);
      if (!proposal) return;
      // Accepting supersedes the other pending proposals for the same entry.
      set((s) => ({ knowledgeProposals: s.knowledgeProposals.filter((candidate) => candidate.id !== proposalId && !(accept && proposal.target && candidate.target === proposal.target)) }));
      if (accept) {
        const now = String(Date.now());
        const target = proposal.target ? get().knowledge.find((entry) => entry.id === proposal.target) : undefined;
        const content = {
          section: proposal.section, title: proposal.title, body: proposal.body, paths: proposal.paths ?? [], repos: proposal.repos ?? [],
          ...(proposal.risky ? { risky: proposal.risky } : {}), ...(proposal.test_commands ? { test_commands: proposal.test_commands } : {}),
          ...(edited ? fields : {}),
        };
        demoUpsertEntry(target
          ? { ...target, ...(proposal.retire ? { status: 'retired' as const } : content), version: target.version + 1, author: proposal.author, accepted_by: { role: 'user' }, source: proposal.source ?? {}, updated_at: now, verified_at: now, stale: null }
          : { id: `kn-demo-${++knowledgeN}`, workspace_id: proposal.workspace_id, ...content, status: 'active', version: 1, author: proposal.author, accepted_by: { role: 'user' }, source: proposal.source ?? {}, created_at: now, updated_at: now, verified_at: now });
      }
      demoSyncKnowledgeAttention(proposal.workspace_id);
    }, accept ? draftLimits(fields) : null, {
      action: !accept ? 'reject' : edited ? 'edit-accept' : 'accept',
      label: accept ? 'Accepting…' : 'Rejecting…',
      // Settled once the proposal left the pending list.
      settled: (state) => !state.knowledgeProposals.some((proposal) => proposal.id === proposalId),
    });
  },
  writeKnowledge: ({ workspaceId, entryId, section, title, body, paths = [], repos = [], risky = null, test_commands = null, retire = false, scope }) => {
    const riskyPath = section === 'risky-paths' && risky ? { glob: normalizeGlob(risky.glob), min_level: risky.min_level } : null;
    const commands = section === 'test-commands' ? compactCommands(test_commands) : null;
    const defaultTitle = riskyPath?.glob ?? (section === 'test-commands' ? TEST_COMMANDS_TITLE : '');
    const content = {
      section, title: title.trim() || defaultTitle, body: body.trim(), paths, repos,
      ...(riskyPath ? { risky: riskyPath } : {}),
      ...(section === 'test-commands' ? { test_commands: commands } : {}),
    };
    // Absent keeps the entry's scope; null widens it to the workspace.
    const scoped = scope === undefined ? {} : { scope };
    const params = { kind: 'knowledge-write', workspace_id: workspaceId, ...(entryId ? { entry_id: entryId } : {}), ...content, retire, ...scoped };
    return knowledgeCommand(entryId ?? newKnowledgeKey(workspaceId), params, () => {
      const now = String(Date.now());
      const current = entryId ? get().knowledge.find((entry) => entry.id === entryId) : undefined;
      demoUpsertEntry(current
        ? { ...current, ...content, ...scoped, status: retire ? 'retired' : 'active', version: current.version + 1, author: { role: 'user' }, accepted_by: null, updated_at: now, verified_at: now, stale: null, needs_review: null }
        : { id: `kn-demo-${++knowledgeN}`, workspace_id: workspaceId, ...content, ...scoped, status: retire ? 'retired' : 'active', version: 1, author: { role: 'user' }, source: {}, created_at: now, updated_at: now, verified_at: now });
    }, retire ? null : draftProblem({ ...content, risky: riskyPath, test_commands: commands }));
  },
  markKnowledge: (entryId, mark) => {
    const verify = 'verify' in mark;
    const reason = 'staleReason' in mark ? mark.staleReason.trim() : '';
    const params = verify
      ? { kind: 'knowledge-mark', entry_id: entryId, verify: true }
      : { kind: 'knowledge-mark', entry_id: entryId, verify: false, stale_reason: reason };
    return knowledgeCommand(entryId, params, () => {
      const now = String(Date.now());
      set((s) => ({
        knowledge: s.knowledge.map((entry) => entry.id !== entryId ? entry : verify
          ? { ...entry, verified_at: now, stale: null, needs_review: null }
          : { ...entry, stale: { reason, at: now, by: { role: 'user' } } }),
      }));
    }, !verify && !reason ? 'Say why the entry is stale' : null);
  },
  pinKnowledge: (entryId, pinned) => knowledgeCommand(entryId, { kind: 'knowledge-pin', entry_id: entryId, pinned }, () => {
    set((s) => ({ knowledge: s.knowledge.map((entry) => entry.id === entryId ? { ...entry, pinned } : entry) }));
  }),
  reopenKnowledgeReview: (runId) => knowledgeCommand(knowledgeReviewKey(runId), { kind: 'knowledge-review', run_id: runId, reopen: true }, () => {
    const now = String(Date.now());
    set((s) => ({
      knowledgeReviews: s.knowledgeReviews.map((review) => review.run_id !== runId ? review : {
        ...review, opened_at: now, closed_at: null, closed_by: null, obsolete_workarounds: [],
        items: review.items.map((item) => ({ ...item, outcome: null, note: null })),
      }),
    }));
  }),
  setPlanSettings: (planId, settings) => {
    if (!get().runs.some((run) => run.id === planId)) return;
    if (get().conn === 'demo') {
      set((current) => ({ runs: current.runs.map((run) => run.id === planId ? { ...run, settings } : run) }));
      return;
    }
    if (get().conn !== 'live') return;
    set((current) => {
      const planSettingsErrors = { ...current.planSettingsErrors };
      delete planSettingsErrors[planId];
      return { planSettingsErrors };
    });
    void track(runKey(planId, 'settings'), { kind: 'run-set-settings', run_id: planId, settings }, {
      action: 'settings',
      label: 'Saving…',
      replace: true,
      onError: (message) => set((current) => ({ planSettingsErrors: { ...current.planSettingsErrors, [planId]: message } })),
    });
  },
  resolveSliderSuggestion: async (runId, slider, apply) => {
    const state = get();
    const run = state.runs.find((candidate) => candidate.id === runId);
    const suggestion = run?.sliderSuggestions?.find((candidate) => candidate.slider === slider);
    if (!run || !suggestion) return 'That suggestion is no longer open.';
    if (state.conn === 'demo') {
      set((current) => ({
        runs: current.runs.map((candidate) => candidate.id !== runId ? candidate : {
          ...candidate,
          settings: apply ? applyStop(slider, suggestion.to, candidate.settings) : candidate.settings,
          sliderSuggestions: (candidate.sliderSuggestions ?? []).filter((open) => open.slider !== slider),
        }),
      }));
      return null;
    }
    if (state.conn !== 'live') return 'Connect to the daemon first.';
    const base = daemonBase();
    try {
      await postCmd(base, { kind: 'run-resolve-slider-suggestion', run_id: runId, slider, apply });
      await refreshSnapshot(base);
      return null;
    } catch (error) {
      return error instanceof Error ? error.message : String(error);
    }
  },
  editPlan: async (runId, edit) => {
    const state = get();
    const plan = state.runs.find((run) => run.id === runId);
    if (!plan || state.planEditPending[runId]) return false;
    const clearError = (current: PoolState) => {
      const { [runId]: _cleared, ...planEditErrors } = current.planEditErrors;
      return planEditErrors;
    };
    // Refused like the daemon does, also in demo and offline.
    if (edit.title !== undefined && !edit.title.trim()) {
      set((current) => ({ planEditErrors: { ...current.planEditErrors, [runId]: 'Plan title must not be empty' } }));
      return false;
    }
    if (state.conn === 'demo') {
      set((current) => ({
        planEditErrors: clearError(current),
        runs: current.runs.map((run) => run.id !== runId ? run : {
          ...run,
          ...(edit.title !== undefined ? { title: edit.title.trim() } : {}),
          ...(edit.parent !== undefined ? { parent: edit.parent || null } : {}),
          ...(edit.waits !== undefined ? {
            waits: edit.waits.map((spec) => run.waits?.find((wait) => wait.run_id === spec.run_id && (wait.until ?? 'done') === spec.until) ?? { run_id: spec.run_id, until: spec.until }),
          } : {}),
        }),
      }));
      return true;
    }
    if (state.conn !== 'live') {
      set((current) => ({ planEditErrors: { ...current.planEditErrors, [runId]: 'Connect to the daemon to edit plans' } }));
      return false;
    }
    set((current) => ({ planEditErrors: clearError(current), planEditPending: { ...current.planEditPending, [runId]: true } }));
    const base = daemonBase();
    try {
      await postCmd(base, {
        kind: 'run-edit', run_id: runId,
        ...(edit.title !== undefined ? { title: edit.title } : {}),
        ...(edit.parent !== undefined ? { parent: edit.parent } : {}),
        ...(edit.waits !== undefined ? { waits: edit.waits } : {}),
      });
      // The snapshot brings the edit; the command's acceptance is the answer.
      void refreshSnapshot(base).catch(() => {});
      return true;
    } catch (error) {
      set((current) => ({ planEditErrors: { ...current.planEditErrors, [runId]: error instanceof Error ? error.message : String(error) } }));
      return false;
    } finally {
      set((current) => {
        const { [runId]: _done, ...planEditPending } = current.planEditPending;
        return { planEditPending };
      });
    }
  },
  setPlanNotes: async (runId, notes) => {
    const state = get();
    if (!state.runs.some((run) => run.id === runId) || state.planNotesPending[runId]) return false;
    const clearError = (current: PoolState) => {
      const { [runId]: _cleared, ...planNotesErrors } = current.planNotesErrors;
      return planNotesErrors;
    };
    if (state.conn === 'demo') {
      set((current) => ({
        planNotesErrors: clearError(current),
        runs: current.runs.map((run) => run.id !== runId ? run : { ...run, notes: notes.trim() }),
      }));
      return true;
    }
    if (state.conn !== 'live') {
      set((current) => ({ planNotesErrors: { ...current.planNotesErrors, [runId]: 'Connect to the daemon to edit plan notes' } }));
      return false;
    }
    set((current) => ({ planNotesErrors: clearError(current), planNotesPending: { ...current.planNotesPending, [runId]: true } }));
    const base = daemonBase();
    try {
      await postCmd(base, { kind: 'run-set-notes', run_id: runId, notes });
      void refreshSnapshot(base).catch(() => {});
      return true;
    } catch (error) {
      set((current) => ({ planNotesErrors: { ...current.planNotesErrors, [runId]: error instanceof Error ? error.message : String(error) } }));
      return false;
    } finally {
      set((current) => {
        const { [runId]: _done, ...planNotesPending } = current.planNotesPending;
        return { planNotesPending };
      });
    }
  },
  setGlobalSettings: (settings) => {
    if (get().conn === 'demo') {
      set((s) => ({ globalSettings: { ...s.globalSettings, ...settings }, globalSettingsError: null }));
      return;
    }
    if (get().conn !== 'live') return;
    set({ globalSettingsError: null });
    const base = daemonBase();
    // settings-set replaces the whole record: send every field.
    postCmd(base, { kind: 'settings-set', settings: { ...DEFAULT_GLOBAL_SETTINGS, ...get().globalSettings, ...settings } })
      .then(() => refreshSnapshot(base))
      .catch((error) => set({ globalSettingsError: error instanceof Error ? error.message : String(error) }));
  },
  fetchLandPreview: (runId, key) => {
    if (get().conn !== 'live') return Promise.resolve(null);
    set((s) => ({ landPreviews: { ...s.landPreviews, [runId]: { ...s.landPreviews[runId], loading: true, key } } }));
    // A newer request for the same plan wins; an older answer is dropped.
    const token = ++landPreviewToken;
    landPreviewTokens[runId] = token;
    const settle = (next: Omit<LandPreviewState, 'loading' | 'key'>) => {
      if (landPreviewTokens[runId] !== token) return;
      set((s) => ({ landPreviews: { ...s.landPreviews, [runId]: { ...next, loading: false, key } } }));
    };
    return postCmd(daemonBase(), { kind: 'run-land-preview', run_id: runId })
      .then((response) => {
        const preview = (response as { result?: LandingPreview } | null)?.result;
        if (!preview || !Array.isArray(preview.repos)) throw new Error('The daemon sent no landing preview');
        settle({ preview });
        return landPreviewTokens[runId] === token ? preview : null;
      })
      .catch((error) => {
        settle({ error: error instanceof Error ? error.message : String(error) });
        return null;
      });
  },
  checkBranchTips: (runId, key) => {
    if (get().conn !== 'live') return;
    const entry = (tipChecks[runId] ??= { last: 0 });
    if (entry.timer !== undefined) return;
    const check = () => {
      entry.timer = undefined;
      entry.last = Date.now();
      postCmd(daemonBase(), { kind: 'run-branch-tips', run_id: runId })
        .then((response) => {
          const tips = (response as { result?: { tips?: BranchTip[] } } | null)?.result?.tips;
          const state = get().landPreviews[runId];
          if (!Array.isArray(tips) || state?.loading) return;
          if (previewBehindTips(state?.preview, tips)) void get().fetchLandPreview(runId, key);
        })
        .catch(() => { /* the periodic preview refresh covers a failed check */ });
    };
    const wait = entry.last + TIP_CHECK_MS - Date.now();
    if (wait <= 0) check();
    else entry.timer = setTimeout(check, wait);
  },
  openLand: (runId) => {
    get().selectRun(runId, 'orch');
    if (get().runId !== runId) return;
    set((s) => {
      const { [runId]: _cleared, ...landErrors } = s.landErrors;
      return { landDialogRunId: runId, landErrors };
    });
  },
  closeLand: () => set({ landDialogRunId: null }),
  landPlan: (runId, preview) => {
    const state = get();
    if (state.conn !== 'live' || state.landPending[runId]) return Promise.resolve(false);
    set((s) => {
      const { [runId]: _cleared, ...landErrors } = s.landErrors;
      return { landErrors, landPending: { ...s.landPending, [runId]: true } };
    });
    const base = daemonBase();
    const done = () => set((s) => {
      const { [runId]: _done, ...landPending } = s.landPending;
      return { landPending };
    });
    return postCmd(base, landCommand(runId, preview))
      .then(() => {
        done();
        set((s) => ({ landDialogRunId: s.landDialogRunId === runId ? null : s.landDialogRunId }));
        refreshSnapshot(base).catch(() => {});
        return true;
      })
      .catch((error) => {
        done();
        set((s) => ({ landErrors: { ...s.landErrors, [runId]: error instanceof Error ? error.message : String(error) } }));
        // The refusal may be a moved base or a conflict (now an attention item): show both fresh.
        refreshSnapshot(base).catch(() => {});
        get().fetchLandPreview(runId, get().landPreviews[runId]?.key);
        return false;
      });
  },
  setBaseBranch: (runId, repo, branch, createLocal, scope = 'plan') => {
    const key = `${runId}
${repo}`;
    const clear = () => set((s) => {
      const { [key]: _cleared, ...baseBranchErrors } = s.baseBranchErrors;
      return { baseBranchErrors };
    });
    const run = get().runs.find((candidate) => candidate.id === runId);
    if (get().conn !== 'live' || !run) return Promise.resolve(false);
    clear();
    const base = daemonBase();
    const target = scope === 'workspace'
      ? { kind: 'workspace-set-base-branch', workspace_id: workspaceKey(run.root, run.id) }
      : { kind: 'run-set-base-branch', run_id: runId };
    return postCmd(base, { ...target, repo, base_branch: branch.trim(), ...(createLocal ? { create_local: true } : {}) })
      .then(() => {
        refreshSnapshot(base).catch(() => {});
        return true;
      })
      .catch((error) => {
        set((s) => ({ baseBranchErrors: { ...s.baseBranchErrors, [key]: error instanceof Error ? error.message : String(error) } }));
        return false;
      });
  },
  setWorkspaceBaseBranch: (workspaceId, repo, branch, createLocal) => {
    if (get().conn !== 'live') return Promise.resolve('Connect to the daemon to change the workspace base.');
    const base = daemonBase();
    return postCmd(base, { kind: 'workspace-set-base-branch', workspace_id: workspaceId, repo, base_branch: branch.trim(), ...(createLocal ? { create_local: true } : {}) })
      .then(() => {
        refreshSnapshot(base).catch(() => {});
        return null;
      })
      .catch((error) => (error instanceof Error ? error.message : String(error)));
  },
  setWorkspaceClaudeAccount: (workspaceId, account) => {
    if (get().conn === 'demo') {
      set((s) => {
        const { [workspaceId]: _was, ...rest } = s.workspaceClaudeAccount;
        return { workspaceClaudeAccount: account ? { ...rest, [workspaceId]: account } : rest };
      });
      return Promise.resolve(null);
    }
    if (get().conn !== 'live') return Promise.resolve('Connect to the daemon to change workspace settings.');
    const base = daemonBase();
    return postCmd(base, { kind: 'workspace-set-claude-account', workspace_id: workspaceId, account })
      .then(() => {
        refreshSnapshot(base).catch(() => {});
        return null;
      })
      .catch((error) => (error instanceof Error ? error.message : String(error)));
  },
  setWorkspaceClaudeTrust: (workspaceId, autoAccept) => {
    if (get().conn !== 'live') return Promise.resolve('Connect to the daemon to change workspace settings.');
    const base = daemonBase();
    return postCmd(base, { kind: 'workspace-set-claude-trust', workspace_id: workspaceId, auto_accept: autoAccept })
      .then(() => {
        refreshSnapshot(base).catch(() => {});
        return null;
      })
      .catch((error) => (error instanceof Error ? error.message : String(error)));
  },
  setWorkspaceTesting: (workspaceId, testing) => {
    if (get().conn === 'demo') {
      set((s) => ({ workspaceTesting: { ...s.workspaceTesting, [workspaceId]: testing } }));
      return Promise.resolve(null);
    }
    if (get().conn !== 'live') return Promise.resolve('Connect to the daemon to change workspace settings.');
    const base = daemonBase();
    return postCmd(base, { kind: 'workspace-set-testing', workspace_id: workspaceId, testing })
      .then(() => {
        refreshSnapshot(base).catch(() => {});
        return null;
      })
      .catch((error) => (error instanceof Error ? error.message : String(error)));
  },
  setWorkspaceSliderDefaults: (workspaceId, defaults) => {
    if (get().conn === 'demo') {
      set((s) => ({ workspaceSliderDefaults: { ...s.workspaceSliderDefaults, [workspaceId]: defaults } }));
      return Promise.resolve(null);
    }
    if (get().conn !== 'live') return Promise.resolve('Connect to the daemon to change workspace settings.');
    const base = daemonBase();
    return postCmd(base, { kind: 'workspace-set-plan-slider-defaults', workspace_id: workspaceId, defaults })
      .then(() => {
        refreshSnapshot(base).catch(() => {});
        return null;
      })
      .catch((error) => (error instanceof Error ? error.message : String(error)));
  },
  setWorkspaceSetupCommand: (workspaceId, repo, command, timeoutSecs) => {
    if (get().conn !== 'live') return Promise.resolve('Connect to the daemon to change workspace settings.');
    const base = daemonBase();
    return postCmd(base, { kind: 'workspace-set-setup-command', workspace_id: workspaceId, repo, command, timeout_secs: timeoutSecs })
      .then(() => {
        refreshSnapshot(base).catch(() => {});
        return null;
      })
      .catch((error) => (error instanceof Error ? error.message : String(error)));
  },
  addClaudeAccount: (account) => {
    if (get().conn === 'demo') {
      set((s) => ({ claudeAccounts: [...s.claudeAccounts, ...demoClaudeAccounts(account)] }));
      return Promise.resolve(null);
    }
    if (get().conn !== 'live') return Promise.resolve('Connect to the daemon to change settings.');
    const base = daemonBase();
    return postCmd(base, { kind: 'claude-account-add', id: account.id || null, label: account.label || null, copy_settings: account.copySettings })
      .then(() => {
        refreshSnapshot(base).catch(() => {});
        return null;
      })
      .catch((error) => (error instanceof Error ? error.message : String(error)));
  },
  editClaudeAccount: (accountId, edit) => {
    if (get().conn === 'demo') {
      set((s) => ({ claudeAccounts: s.claudeAccounts.map((a) => (a.id === accountId ? { ...a, ...(edit.label ? { label: edit.label } : {}), ...(edit.enabled !== undefined ? { enabled: edit.enabled, state: a.state === 'ready' || a.state === 'disabled' ? (edit.enabled ? 'ready' : 'disabled') : a.state } : {}), ...(edit.cloudReady !== undefined ? { cloud_ready: edit.cloudReady } : {}) } : a)) }));
      return Promise.resolve(null);
    }
    if (get().conn !== 'live') return Promise.resolve('Connect to the daemon to change settings.');
    const base = daemonBase();
    return postCmd(base, { kind: 'claude-account-edit', account_id: accountId, label: edit.label ?? null, enabled: edit.enabled ?? null, ...(edit.cloudReady !== undefined ? { cloud_ready: edit.cloudReady } : {}) })
      .then(() => {
        refreshSnapshot(base).catch(() => {});
        return null;
      })
      .catch((error) => (error instanceof Error ? error.message : String(error)));
  },
  openClaudeAccountSetup: (accountId) => {
    if (get().conn === 'demo') return Promise.resolve(null);
    if (get().conn !== 'live') return Promise.resolve('Connect to the daemon to open the setup terminal.');
    const base = daemonBase();
    return postCmd(base, { kind: 'claude-account-setup', account_id: accountId, run_id: get().runId ?? null })
      .then(() => {
        refreshSnapshot(base).catch(() => {});
        return null;
      })
      .catch((error) => (error instanceof Error ? error.message : String(error)));
  },
  setCheckHost: (host) => {
    if (get().conn === 'demo') {
      set((s) => ({ globalSettings: { ...s.globalSettings, check_host: host } }));
      return Promise.resolve(null);
    }
    if (get().conn !== 'live') return Promise.resolve('Connect to the daemon to change settings.');
    const base = daemonBase();
    return postCmd(base, { kind: 'set-check-host', host })
      .then(() => {
        refreshSnapshot(base).catch(() => {});
        return null;
      })
      .catch((error) => (error instanceof Error ? error.message : String(error)));
  },
  setWorkspaceCheckHost: (workspaceId, own) => {
    if (get().conn === 'demo') {
      set((s) => {
        const hosts = { ...s.workspaceCheckHosts };
        if (own) hosts[workspaceId] = own;
        else delete hosts[workspaceId];
        return { workspaceCheckHosts: hosts };
      });
      return Promise.resolve(null);
    }
    if (get().conn !== 'live') return Promise.resolve('Connect to the daemon to change workspace settings.');
    const base = daemonBase();
    return postCmd(base, { kind: 'workspace-set-check-host', workspace_id: workspaceId, host: own })
      .then(() => {
        refreshSnapshot(base).catch(() => {});
        return null;
      })
      .catch((error) => (error instanceof Error ? error.message : String(error)));
  },
  setWorkspaceCloudWorkers: (workspaceId, enabled) => {
    if (get().conn === 'demo') {
      set((s) => ({ workspaceCloudWorkers: { ...s.workspaceCloudWorkers, [workspaceId]: { ...s.workspaceCloudWorkers[workspaceId], enabled } } }));
      return Promise.resolve(null);
    }
    if (get().conn !== 'live') return Promise.resolve('Connect to the daemon to change workspace settings.');
    const base = daemonBase();
    return postCmd(base, { kind: 'workspace-set-cloud-workers', workspace_id: workspaceId, enabled })
      .then(() => {
        refreshSnapshot(base).catch(() => {});
        return null;
      })
      .catch((error) => (error instanceof Error ? error.message : String(error)));
  },
  setWorkspaceCloudDenyPaths: (workspaceId, denyPaths) => {
    if (get().conn === 'demo') {
      set((s) => ({ workspaceCloudWorkers: { ...s.workspaceCloudWorkers, [workspaceId]: { ...s.workspaceCloudWorkers[workspaceId], deny_paths: denyPaths } } }));
      return Promise.resolve(null);
    }
    if (get().conn !== 'live') return Promise.resolve('Connect to the daemon to change workspace settings.');
    const base = daemonBase();
    return postCmd(base, { kind: 'workspace-set-cloud-deny-paths', workspace_id: workspaceId, deny_paths: denyPaths })
      .then(() => {
        refreshSnapshot(base).catch(() => {});
        return null;
      })
      .catch((error) => (error instanceof Error ? error.message : String(error)));
  },
  cloudPushAskAgain: (workspaceId) => {
    if (get().conn !== 'live') return Promise.resolve('Connect to the daemon to ask again.');
    const base = daemonBase();
    return postCmd(base, { kind: 'cloud-push-ask-again', workspace_id: workspaceId })
      .then(() => {
        refreshSnapshot(base).catch(() => {});
        return null;
      })
      .catch((error) => (error instanceof Error ? error.message : String(error)));
  },
  reloadSnapshot: () => {
    if (get().conn !== 'live') return;
    refreshSnapshot(daemonBase()).catch(() => {});
  },
  checkHostPower: async (action = 'status') => {
    if (get().conn === 'demo') return demoCheckHostPower(get().globalSettings.check_host, action);
    if (get().conn !== 'live') throw new Error('Connect to the daemon to see the power of the check host.');
    const response = await postCmd(daemonBase(), { kind: 'check-host-power', action });
    const power = (response as { result?: CheckHostPower } | null)?.result;
    if (!power || typeof power.host_id !== 'string') throw new Error('The daemon sent no power state');
    return power;
  },
  openAttentionDetail: (id) => {
    const item = id ? get().attention.find((candidate) => candidate.id === id) : undefined;
    // Detail panels live in the needs-you drawer: opening one opens the drawer, wherever the user is.
    set({ attentionDetailId: item ? item.id : null, ...(item ? { needsOpen: true } : {}) });
  },
  pruneWorktrees: (paths) => {
    if (get().conn !== 'live' || get().prunePending || !paths.length) return Promise.resolve(false);
    set({ prunePending: true, pruneError: null });
    const base = daemonBase();
    return postCmd(base, { kind: 'worktree-prune', paths })
      .then(() => true, (error) => {
        set({ pruneError: error instanceof Error ? error.message : String(error) });
        return false;
      })
      .then((ok) => {
        set({ prunePending: false });
        // A partial prune still removed folders: refresh the report either way.
        refreshSnapshot(base).catch(() => {});
        return ok;
      });
  },
  addResolutionStage: (runId, repo) => {
    const key = resolutionKey(runId, repo);
    const state = get();
    if (state.conn !== 'live' || state.resolutionPending[key]) return Promise.resolve(null);
    set((s) => {
      const { [key]: _cleared, ...resolutionErrors } = s.resolutionErrors;
      return { resolutionErrors, resolutionPending: { ...s.resolutionPending, [key]: true } };
    });
    const base = daemonBase();
    return postCmd(base, { kind: 'run-add-resolution-stage', run_id: runId, ...(repo ? { repo } : {}) })
      .then((response) => {
        const stageId = (response as { result?: { stage_id?: string } } | null)?.result?.stage_id ?? null;
        if (stageId) set((s) => ({ resolutionStages: { ...s.resolutionStages, [key]: stageId } }));
        return stageId;
      }, (error) => {
        set((s) => ({ resolutionErrors: { ...s.resolutionErrors, [key]: error instanceof Error ? error.message : String(error) } }));
        return null;
      })
      .then((stageId) => {
        set((s) => {
          const { [key]: _done, ...resolutionPending } = s.resolutionPending;
          return { resolutionPending };
        });
        if (stageId) refreshSnapshot(base).catch(() => {});
        return stageId;
      });
  },
  agentCliFor: (runId) => {
    const state = get();
    return effectiveAgentCli(state.runs.find((run) => run.id === runId)?.settings, state.globalSettings);
  },
  claudeSkipPermissionsFor: (runId) => {
    const state = get();
    return effectiveClaudeSkipPermissions(state.runs.find((run) => run.id === runId)?.settings, state.globalSettings);
  },
  deletePlan: () => {
    const ids = get().stages.map((stage) => stage.id);
    for (const id of ids) get().stageRemove(id);
  },
  ensureOrchestrator: () => {
    const state = get();
    if (state.conn !== 'live' || !state.runId || state.orchestratorPaneId || state.orchestratorSpawnPending) return;
    set({ orchestratorSpawnPending: true, orchestratorSpawnError: null });
    state.spawnTerminals('agent', 1, state.agentCliFor(state.runId), 'orchestrator');
  },
  stageAccept: (id, requestedRunId) => {
    const runId = requestedRunId ?? get().runId;
    if (!runId) return Promise.resolve(null);
    if (get().conn === 'demo') {
      updateRunStages(runId, (stages) => acceptStage(stages, id));
      return Promise.resolve(null);
    }
    // Shown as approved at once (inflight); the snapshot's accepted flag settles it.
    return stageCommand(id, runId, 'accept', { kind: 'plan-accept-proposed', run_id: runId, stage_id: id },
      { hint: WORKER_SLOW_HINT, settled: (stage) => !stage || stage.accepted });
  },
  stageAcceptAll: async (ids, requestedRunId) => {
    const runId = requestedRunId ?? get().runId;
    if (!runId || !ids.length) return;
    if (get().conn !== 'live') {
      for (const id of ids) void get().stageAccept(id, runId);
      return;
    }
    const key = runKey(runId, 'accept-all');
    if (get().inflight[key]) return;
    // One after another: the daemon dispatches each under its lock anyway, and the count stays true.
    const total = ids.length;
    const generation = beginInflight(key, { action: 'accept-all', label: approvingLabel(0, total), hint: WORKER_SLOW_HINT, progress: { done: 0, total }, queued: ids.slice(1) });
    for (const [done, id] of ids.entries()) {
      patchInflight(key, { label: approvingLabel(done, total), progress: { done, total }, queued: ids.slice(done + 1) });
      await get().stageAccept(id, runId);
    }
    endInflight(key, generation);
  },
  stageAdd: (kind, title, spec, parallelGroup, runsOn) => {
    const state = get();
    const runId = state.runId;
    if (runId) addStage({ kind: 'plan-add-stage', run_id: runId, stage_kind: kind, title: title ?? `New ${kind}`, spec: spec ?? '', after: null, parallel_group: parallelGroup || null, ...(runsOn ? { runs_on: runsOn } : {}), ...(runsOn === 'local' ? { local_reason: APP_LOCAL_REASON } : {}) });
    if (state.conn === 'demo') set((s) => ({ stages: insertStage(s.stages, kind, s.stages.length, title, spec, parallelGroup, runsOn) }));
  },
  stageInsert: (kind, to) => {
    const state = get();
    const runId = state.runId;
    const after = to > 0 ? state.stages[to - 1]?.id ?? null : null;
    if (runId) addStage({ kind: 'plan-add-stage', run_id: runId, stage_kind: kind, title: `New ${kind}`, spec: '', after });
    if (state.conn === 'demo') set((s) => ({ stages: insertStage(s.stages, kind, to) }));
  },
  stageStatus: (id, status, requestedRunId) => {
    const state = get();
    const runId = requestedRunId ?? state.runId;
    const cur = runId ? stagesForRun(state, runId).find((stage) => stage.id === id) : undefined;
    if (!cur || !runId) return Promise.resolve(null);
    const done = status === 'done' ? cur.total : cur.done;
    const total = cur.total;
    if (state.conn === 'demo') {
      set((current) => {
        const { [id]: _cleared, ...stageStatusErrors } = current.stageStatusErrors;
        return { stageStatusErrors };
      });
      updateRunStages(runId, (stages) => stages.map((stage) => stage.id === id ? { ...stage, status, done } : stage));
      return Promise.resolve(null);
    }
    if (state.conn !== 'live') return Promise.resolve(null);
    const starting = status === 'running';
    return stageCommand(id, runId, 'status', {
      kind: 'plan-update-stage', run_id: runId, stage_id: id, status,
      progress: total ? done / total : status === 'done' ? 1 : 0,
      done_items: done, total_items: total,
    }, {
      actionName: status,
      label: !starting ? 'Marking done…' : cur.status === 'queued' ? 'Starting…' : 'Retrying…',
      hint: starting ? WORKER_SLOW_HINT : undefined,
      settled: (stage) => !stage || stage.status === status,
    });
  },
  stageEdit: (id, fields) => {
    const state = get();
    const runId = state.runId;
    const stage = state.stages.find((item) => item.id === id);
    if (!stage || stage.status === 'running' || stage.status === 'done' || !fields.title.trim()) return Promise.resolve(null);
    if (state.conn === 'live' && runId) {
      return stageCommand(id, runId, 'edit', {
        kind: 'plan-edit-stage', run_id: runId, stage_id: id,
        stage_kind: fields.kind as WireStage['kind'], title: fields.title.trim(),
        spec: fields.spec,
        // The daemon keeps the group on null and clears it on "".
        parallel_group: fields.parallelGroup === undefined ? null : fields.parallelGroup.trim(),
        // Unchanged, it stays out: a step without a choice keeps none.
        ...(fields.runsOn && fields.runsOn !== (stage.runsOn ?? 'local') ? { runs_on: fields.runsOn } : {}),
        ...(fields.runsOn === 'local' && stage.runsOn === 'cloud' ? { local_reason: APP_LOCAL_REASON } : {}),
      }, { replace: true });
    }
    if (state.conn === 'demo') {
      set((current) => ({
        stages: current.stages.map((item) => item.id === id ? {
          ...item, kind: fields.kind, title: fields.title.trim(), spec: fields.spec,
          parallelGroup: fields.parallelGroup?.trim() || undefined,
          ...(fields.runsOn && fields.runsOn !== (item.runsOn ?? 'local') ? { runsOn: fields.runsOn } : {}),
        } : item),
      }));
    }
    return Promise.resolve(null);
  },
  stageSetTestLevel: (id, level, reason) => {
    const state = get();
    const runId = state.runId;
    const stage = state.stages.find((item) => item.id === id);
    if (!stage || !runId || stage.status === 'running' || stage.status === 'done' || stage.status === 'skipped') return;
    set((current) => {
      const { [id]: _cleared, ...stageStatusErrors } = current.stageStatusErrors;
      return { stageStatusErrors };
    });
    if (state.conn === 'demo') {
      set((current) => ({
        stages: current.stages.map((item) => item.id === id ? {
          ...item, testLevel: level ?? undefined, testLevelReason: reason.trim() || undefined, testLevelSetBy: { role: 'user' },
        } : item),
      }));
      return;
    }
    if (state.conn !== 'live') return;
    const base = daemonBase();
    // No `by`: the user may choose any level.
    postCmd(base, {
      kind: 'plan-edit-stage', run_id: runId, stage_id: id,
      ...(level ? { test_level: level } : { clear_test_level: true }),
      test_level_reason: reason.trim(),
    })
      .then(() => refreshSnapshot(base).catch(() => {}))
      .catch((error) => set((current) => ({
        stageStatusErrors: {
          ...current.stageStatusErrors,
          [id]: error instanceof Error ? error.message : String(error),
        },
      })));
  },
  stageSetRunsOn: (id, runsOn) => {
    const state = get();
    const runId = state.runId;
    const stage = state.stages.find((item) => item.id === id);
    if (!stage || !runId || stage.status === 'running' || stage.status === 'done' || stage.status === 'skipped') return;
    set((current) => {
      const { [id]: _cleared, ...stageStatusErrors } = current.stageStatusErrors;
      return { stageStatusErrors };
    });
    if (state.conn === 'demo') {
      set((current) => ({ stages: current.stages.map((item) => item.id === id ? { ...item, runsOn } : item) }));
      return;
    }
    if (state.conn !== 'live') return;
    const base = daemonBase();
    postCmd(base, { kind: 'plan-edit-stage', run_id: runId, stage_id: id, runs_on: runsOn, ...(runsOn === 'local' ? { local_reason: APP_LOCAL_REASON } : {}) })
      .then(() => refreshSnapshot(base).catch(() => {}))
      .catch((error) => set((current) => ({
        stageStatusErrors: {
          ...current.stageStatusErrors,
          [id]: error instanceof Error ? error.message : String(error),
        },
      })));
  },
  stageRunLocally: (runId, stageId) => {
    if (get().conn !== 'live') return Promise.resolve('Connect to the daemon to run the step locally.');
    const base = daemonBase();
    return postCmd(base, { kind: 'stage-run-locally', run_id: runId, stage_id: stageId })
      .then(() => {
        refreshSnapshot(base).catch(() => {});
        return null;
      })
      .catch((error) => (error instanceof Error ? error.message : String(error)));
  },
  cloudStartRetry: (attemptId) => {
    if (get().conn !== 'live') return Promise.resolve('Connect to the daemon to start the cloud session again.');
    const base = daemonBase();
    return postCmd(base, { kind: 'cloud-start-retry', attempt_id: attemptId })
      .then(() => {
        refreshSnapshot(base).catch(() => {});
        return null;
      })
      .catch((error) => (error instanceof Error ? error.message : String(error)));
  },
  sendToPane: (paneId, text) => {
    if (get().conn !== 'live' || !text.trim()) return;
    const agent = get().agents.find((a) => a.pane_id === paneId);
    if (!agent) return;
    postCmd(daemonBase(), { kind: 'session-send', agent_id: agent.id, text: text.trim() })
      .catch((error) => reportCommandError(new Error(`Could not send to ${paneTitle(paneId)}: ${errorText(error)}`)));
  },
  sleepPane: (paneId) => paneCommand(paneId, 'sleep', { kind: 'pane-sleep', pane_id: paneId }),
  wakePane: (paneId, fresh = false) => paneCommand(paneId, 'wake', { kind: 'pane-wake', pane_id: paneId, fresh }),
  moveAccount: (paneId, accountId) => paneCommand(paneId, 'move', { kind: 'pane-move-account', pane_id: paneId, account_id: accountId }),
  closePane: (paneId) => {
    const state = get();
    if (paneId === state.orchestratorPaneId || state.paneClosing[paneId]) return;
    const drop = () => {
      const agent = get().agents.find((a) => a.pane_id === paneId);
      get().core.remove(paneId);
      get().handles[paneId]?.dispose();
      set((s) => {
        const { [paneId]: _meta, ...paneMeta } = s.paneMeta;
        const { [paneId]: _output, ...paneOutputAt } = s.paneOutputAt;
        const closedPanes = s.closedPanes.includes(paneId) ? s.closedPanes : [...s.closedPanes, paneId];
        return {
          agents: agent ? s.agents.filter((a) => a.id !== agent.id) : s.agents,
          paneMeta,
          paneOutputAt,
          closedPanes: closedPanes.slice(-CLOSED_PANES_MAX),
          maximizedId: s.maximizedId === paneId ? null : s.maximizedId,
          handles: Object.fromEntries(Object.entries(s.handles).filter(([id]) => id !== paneId)),
        };
      });
    };
    if (state.conn === 'demo') {
      drop();
      return;
    }
    if (state.conn !== 'live') {
      reportCommandError(new Error(`Connect to the daemon to close ${paneTitle(paneId)}`));
      return;
    }
    // Durable close: the daemon drops the pane row (PaneClosed) and kills
    // the bound agent. The pane leaves only once the daemon accepted, and its
    // tombstone keeps a snapshot fetched before that from bringing it back.
    const settle = () => set((s) => {
      const { [paneId]: _done, ...paneClosing } = s.paneClosing;
      return { paneClosing };
    });
    set((s) => ({ paneClosing: { ...s.paneClosing, [paneId]: true } }));
    postCmd(daemonBase(), { kind: 'pane-close', pane_id: paneId })
      .then(() => {
        settle();
        drop();
      }, (error) => {
        settle();
        reportCommandError(new Error(`Could not close ${paneTitle(paneId)}: ${errorText(error)}`));
      });
  },
  toggleMaximize: (paneId) => {
    set((s) => ({ maximizedId: s.maximizedId === paneId ? null : paneId }));
    get().core.focus(paneId);
  },
  spawnTerminals: (kind, count, requestedAgent, role, options = {}) => {
    const runId = get().runId;
    const agent = requestedAgent ?? get().agentCliFor(runId);
    const total = Math.max(1, Math.min(4, Math.trunc(count) || 1));
    if (role !== 'orchestrator') {
      createSessions(kind === 'agent' ? agent : null, total, options);
      return;
    }
    // The orchestrator pane is the one launch that stays plan-bound.
    if (get().conn !== 'live' || !runId) return;
    const paneId = `pane-${Date.now().toString(36)}-0`;
    const title = `orchestrator · ${agent}`;
    // Claude Code follows the user's own model/settings; the daemon adds session flags.
    const profile = { name: title, binary: agent, args: agent === 'omp' ? ['--model', 'default'] : [], profile: '' };
    get().core.register(paneId, runId, title);
    set({ orchestratorPaneId: paneId });
    set((s) => ({
      paneMeta: {
        ...s.paneMeta,
        [paneId]: {
          ...s.paneMeta[paneId],
          kind,
          historicalKinds: mergePaneIdentity(s.paneMeta[paneId], kind).historicalKinds,
          lifecycle: 'unknown',
        },
      },
    }));
    get().core.focus(paneId);
    set((s) => {
      const paneErrors = { ...s.paneErrors };
      delete paneErrors[paneId];
      return { paneErrors };
    });
    postCmd(daemonBase(), {
      kind: 'agent-spawn', run_id: runId, pane_id: paneId, profile,
    }).then(() => {
      const refresh = (attempt: number) => {
        refreshSnapshot(daemonBase()).then(() => {
          const bound = get().agents.some((candidate) => candidate.pane_id === paneId);
          if (!bound && attempt < 8 && get().runId === runId) {
            setTimeout(() => refresh(attempt + 1), Math.min(250 * 2 ** attempt, 2_000));
          } else if (!bound && get().runId === runId) {
            set((s) => ({
              orchestratorPaneId: null,
              orchestratorSpawnPending: false,
              orchestratorSpawnError: 'The orchestrator did not start. Retry the launch.',
              paneErrors: { ...s.paneErrors, [paneId]: 'The orchestrator did not start' },
            }));
            // Reconcile once more: a pane the daemon does not list is a phantom
            // and goes; one it lists stays as the unbound orchestrator.
            refreshSnapshot(daemonBase()).catch(() => {});
          }
        }).catch((error) => {
          if (get().runId === runId) {
            set({
              orchestratorPaneId: null,
              orchestratorSpawnPending: false,
              orchestratorSpawnError: errorText(error),
            });
          }
        });
      };
      refresh(0);
    }).catch((error) => {
      // The daemon never took the pane: drop it, so each retry leaves no phantom tile.
      dropPhantom(paneId);
      set((s) => (s.orchestratorPaneId === paneId
        ? { orchestratorPaneId: null, orchestratorSpawnPending: false, orchestratorSpawnError: errorText(error) }
        : {}));
    });
  },
  setLaunch: (launchKind) => set({ launchKind, ...(launchKind ? { sessionCreateError: null } : {}) }),
  selectSession: (sessionId) => {
    const state = get();
    if (!openSessions(state.sessions).some((session) => session.id === sessionId)) return;
    set({ sessionId, view: 'session', maximizedId: null, selectionRevision: state.selectionRevision + 1 });
    get().markSeen(sessionId);
    const first = state.core.ordered().find((pane) => pane.runId === sessionId);
    if (first) get().focusPane(first.id);
  },
  landSession: (sessionId) => endSession(sessionId, 'land'),
  discardSession: (sessionId) => endSession(sessionId, 'discard'),
  promoteSession,
  ensure: (id, runId, title) => {
    get().core.register(id, runId, title);
    set({});
  },
  recordPaneTitle: (id, title) => {
    const activityTitle = meaningfulPaneTitle(title);
    if (!activityTitle || get().paneMeta[id]?.activityTitle === activityTitle) return;
    set((s) => ({
      paneMeta: {
        ...s.paneMeta,
        [id]: s.paneMeta[id]
          ? { ...s.paneMeta[id], activityTitle }
          : { kind: 'unknown', lifecycle: 'unknown', activityTitle },
      },
    }));
  },
  applyActivity: (panes) => {
    const previous = get().paneMeta;
    const next: Record<string, PaneTelemetry> = {};
    for (const [paneId, meta] of Object.entries(previous)) {
      next[paneId] = keepMeta(meta, { ...meta, activity: panes[paneId] });
    }
    const paneMeta = shareMeta(previous, next);
    if (paneMeta !== previous) set({ paneMeta });
  },
  recordPaneOutput: (id, at = Date.now()) => {
    const previous = get().paneOutputAt[id];
    if (previous !== undefined && at - previous < 1_000) return;
    set((s) => ({ paneOutputAt: { ...s.paneOutputAt, [id]: at } }));
  },
  focusPane: (id) => {
    get().core.focus(id);
    get().handles[id]?.focus();
    set({});
  },
  openPane: (id) => {
    const pane = get().core.ordered().find((candidate) => candidate.id === id);
    if (!pane) return;
    if (get().sessions.some((session) => session.id === pane.runId)) {
      get().selectSession(pane.runId);
      if (get().sessionId === pane.runId) get().focusPane(id);
      return;
    }
    get().selectRun(pane.runId, 'work');
    if (get().runId !== pane.runId) return;
    const meta = get().paneMeta[id];
    set((s) => ({
      view: 'work',
      terminalFilter: paneMatchesTerminalFilter(meta, s.terminalFilter) ? s.terminalFilter : 'all',
      maximizedId: s.maximizedId === id ? id : null,
    }));
    get().focusPane(id);
    // The board leaves `inert` and mounts the plan's panes on the next commit.
    if (typeof requestAnimationFrame === 'function') {
      requestAnimationFrame(() => {
        if (get().core.focusedId === id) get().handles[id]?.focus();
      });
    }
  },
  openStage: (runId, stageId) => {
    get().selectRun(runId, 'orch');
    if (get().runId !== runId) return;
    set({ focusStageId: stageId });
  },
  openStepView: (runId, stageId) => {
    get().selectRun(runId, 'orch');
    if (get().runId !== runId) return;
    set({ stepViewId: stageId });
  },
  replyInPlan: (runId) => {
    get().selectRun(runId, 'orch');
    if (get().runId !== runId) return;
    const focusOrchestrator = () => {
      const paneId = get().orchestratorPaneId;
      if (!paneId) return;
      get().core.focus(paneId);
      get().handles[paneId]?.focus();
    };
    focusOrchestrator();
    // The Plan view mounts the orchestrator xterm on the next commit.
    if (typeof requestAnimationFrame === 'function') requestAnimationFrame(focusOrchestrator);
  },
  replyToAgent: (item) => {
    const state = get();
    const target = replyTarget(item, state);
    if (!target) return;
    const focusLater = (paneId: string) => {
      const focus = () => { get().core.focus(paneId); get().handles[paneId]?.focus(); set({}); };
      focus();
      // The view mounts the pane's xterm on the next commit.
      if (typeof requestAnimationFrame === 'function') requestAnimationFrame(focus);
    };
    switch (target.kind) {
      case 'session':
        get().selectSession(target.runId);
        if (get().sessionId === target.runId && target.paneId) focusLater(target.paneId);
        return;
      case 'orchestrator':
        get().selectRun(target.runId, 'orch');
        if (get().runId === target.runId) focusLater(target.paneId);
        return;
      case 'pane':
        get().openPane(target.paneId);
        return;
      case 'plan':
        get().replyInPlan(target.runId);
    }
  },
  selectRun: (runId, view = 'orch') => {
    const state = get();
    const target = state.runs.find((run) => run.id === runId);
    if (!target || target.workspaceArchived) return;
    const sameRun = state.runId === runId;
    const panes = state.core.ordered();
    const isSleeping = (paneId: string) => state.paneMeta[paneId]?.lifecycle === 'sleeping';
    const orchestrator = findOrchestrator(runId, state.agents, state.attempts, panes);
    const sleeping = orchestrator ? undefined : findSleepingOrchestrator(runId, panes, state.attempts, isSleeping);
    const unboundOrchestrator = hasUnboundOrchestrator(runId, panes, state.attempts, state.agents, isSleeping);
    set({
      runId,
      selectionRevision: state.selectionRevision + 1,
      ...(sameRun ? {} : { fullHistory: false }),
      stages: state.runStages[runId] ?? [],
      orchestratorPaneId: orchestrator?.pane_id ?? sleeping ?? (sameRun && state.orchestratorSpawnPending ? state.orchestratorPaneId : null),
      orchestratorSpawnPending: orchestrator || sleeping ? false : sameRun ? state.orchestratorSpawnPending : false,
      orchestratorSpawnError: orchestrator || sleeping || (sameRun && state.orchestratorSpawnPending) ? null : unboundOrchestrator ? ORPHANED_ORCHESTRATOR : sameRun ? state.orchestratorSpawnError : null,
      view,
    });
    get().markSeen(runId);
    if (state.conn === 'live') saveRunId(runId);
    // An archived plan's steps and messages come only with the full snapshot.
    if (state.conn === 'live' && target.archived) refreshSnapshot(daemonBase()).catch(() => {});
    // A sleeping orchestrator is the plan's orchestrator: Wake it, never replace it.
    if (!orchestrator && !sleeping && !unboundOrchestrator) queueMicrotask(() => get().ensureOrchestrator());
  },
  createRun: (name, root, baseBranches, parent, workspaceName, testing, settings) => {
    if (get().conn !== 'live') {
      const offline = 'Daemon offline — start sambl up first';
      set({ workspaceError: offline });
      return Promise.resolve(offline);
    }
    set({ workspaceError: null });
    const selectionRevision = get().selectionRevision;
    const named = workspaceName?.trim();
    const base = daemonBase();
    const before = new Set(get().runs.map((run) => run.id));
    return postCmd(base, {
      kind: 'run-create', name, root,
      ...(baseBranches?.length ? { base_branches: baseBranches } : {}),
      ...(parent ? { parent } : {}),
      ...(named ? { workspace_name: named } : {}),
      ...(testing && Object.keys(testing).length ? { testing } : {}),
    }).then(() => {
      set({ workspaceOpen: false, workspaceError: null });
      refreshSnapshot(base).then(async (snapshot) => {
        const created = [...snapshot.runs].reverse().find((run) => !before.has(run.id) && run.root === root && run.title === name)
          ?? [...snapshot.runs].reverse().find((run) => run.root === root && run.title === name);
        if (!created) return;
        // The rest of the plan settings follow at once, as `run-create` takes only testing. They
        // land before the plan is selected, so the orchestrator that selecting it starts already
        // gets the plan's agent CLI and Claude Code permission mode.
        if (settings && !before.has(created.id)) {
          await postCmd(base, { kind: 'run-set-settings', run_id: created.id, settings: { ...settings, testing: testing ?? settings.testing ?? {} } })
            .then(() => refreshSnapshot(base))
            .catch((error) => set((current) => ({
              planSettingsErrors: { ...current.planSettingsErrors, [created.id]: error instanceof Error ? error.message : String(error) },
            })));
        }
        if (get().selectionRevision === selectionRevision) get().selectRun(created.id);
      }).catch(() => {});
      return null;
    }).catch((e) => {
      const message = e instanceof Error ? e.message : String(e);
      set({ workspaceError: message });
      return message;
    });
  },
  attachInstance: (id, h) => {
    set((s) => ({ handles: { ...s.handles, [id]: h } }));
    return () => {
      h.dispose();
      set((s) => {
        if (s.handles[id] !== h) return s;
        const next = { ...s.handles };
        delete next[id];
        return { handles: next };
      });
    };
  },
  };
});

/** Status and step progress of one plan, from the same steps every surface reads. */
/** The view the main area shows: the Overview lies over the view it opened from. */
/** The result of a JSON-RPC answer from `/cmd`; null when it has none. */
function rpcResult<T>(json: unknown, _kind: string): T | null {
  return (json as { result?: T } | null)?.result ?? null;
}

export function mainView(state: Pick<PoolState, 'view' | 'homeFrom'>): UnderView {
  return state.view === 'home' ? state.homeFrom : state.view;
}

/**
 * Where closing the Overview goes: where the user was; from its Terminals
 * tab, the selected plan's Terminals view.
 */
export function homeExitView(state: Pick<PoolState, 'homeFrom' | 'homeTab' | 'runId'>): UnderView {
  return state.homeTab === 'terminals' && state.runId ? 'work' : state.homeFrom;
}

export function usePlanStatus(runId: string): PlanStatusSummary {
  const stages = usePool((s) => stagesForRun(s, runId));
  const paused = usePool((s) => !!s.runs.find((run) => run.id === runId)?.paused);
  const waiting = usePool((s) => unreleasedWaits(s.runs.find((run) => run.id === runId) ?? {}).length > 0);
  return planStatus(stages, { paused, waiting });
}

type StatusSource = Pick<PoolState, 'runId' | 'stages' | 'runStages'>;

/** One plan's own status, as usePlanStatus derives it. */
export function planStatusOf(state: StatusSource, run: RunSummary): PlanStatusSummary {
  return planStatus(stagesForRun(state, run.id), { paused: run.paused, waiting: unreleasedWaits(run).length > 0 });
}

/**
 * A parent's combined status over its own steps and its subplans that are
 * not archived (see groupStatus); null for a plan without subplans, whose
 * status is its own.
 */
export function groupStatusOf(state: StatusSource, runs: readonly RunSummary[], runId: string): GroupStatusSummary | null {
  const run = runs.find((candidate) => candidate.id === runId);
  const children = childrenOf(runs, runId).filter((child) => !child.archived);
  if (!run || !children.length) return null;
  return groupStatus(planStatusOf(state, run), children.map((child) => planStatusOf(state, child)));
}

/** A parent's combined status, or null for a plan without subplans. */
export function useGroupStatus(runId: string): GroupStatusSummary | null {
  const runs = usePool((s) => s.runs);
  const selected = usePool((s) => s.runId);
  const stages = usePool((s) => s.stages);
  const runStages = usePool((s) => s.runStages);
  return groupStatusOf({ runId: selected, stages, runStages }, runs, runId);
}

/**
 * The usage breakdown in `window` (`5h`, `7d`, `plan`): the daemon's `usage`
 * answer (read-only), or the demo's.
 */
export async function loadUsageReport(window: string): Promise<UsageReport> {
  if (usePool.getState().conn === 'demo') return demoUsageReport(Date.now(), window, demoUsageCase());
  const response = (await postCmd(daemonBase(), { kind: 'usage', window })) as { result?: UsageReport; error?: { message?: string } } | null;
  if (!response?.result) throw new Error(response?.error?.message ?? 'no usage answer from the daemon');
  return response.result;
}
