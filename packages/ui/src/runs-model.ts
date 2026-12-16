/**
 * Plan summaries and workspace grouping shared by Orchestrator, sidebar,
 * palette, and plan selection.
 */
import type { AfterRestart, AgentCli, GlobalSettings, NotificationSettings, PlanForkOrigin, PlanOwnership, PlanRepoBranch, PlanWait, RepoBase, Run as WireRun, MemoryLimits, SliderSuggestion, UserContact } from './wire/snapshot';
import type { Command } from './wire/command';

export type PlanSettings = NonNullable<WireRun['settings']>;

export const DEFAULT_PLAN_SETTINGS: PlanSettings = {
  granularity: 'balanced',
  worker_assignment: 'fresh',
  start_policy: 'auto',
  worktree_policy: 'main',
  keep_completed_workers: false,
};


/** Daemon defaults; `memory_limit_mb` has none of its own (unset = the machine's automatic cap). */
export const DEFAULT_GLOBAL_SETTINGS: Required<Pick<GlobalSettings, 'default_cli' | 'archived_idle_sleep_minutes' | 'orchestrator_idle_sleep_minutes' | 'auto_accept_claude_trust' | 'worker_stall_minutes' | 'claude_skip_permissions' | 'auto_accept_stages' | 'auto_accept_knowledge' | 'brief_escalation_minutes' | 'notifications'>> & { notifications: Required<NotificationSettings> } = {
  default_cli: 'omp',
  notifications: { questions: true, replies: true, briefs: true, quiet_hours: null, quiet_hours_blocking: false, fyi_digest: 'off' },
  claude_skip_permissions: false,
  auto_accept_stages: false,
  auto_accept_knowledge: false,
  archived_idle_sleep_minutes: 15,
  orchestrator_idle_sleep_minutes: 60,
  auto_accept_claude_trust: true,
  worker_stall_minutes: 10,
  brief_escalation_minutes: 3,
};

/** Choices for "Orchestrator triage" (minutes; 0 = off), with `current` kept when it is another value. */
export function escalationChoices(current: number): number[] {
  const choices = [0, 1, 3, 5, 10, 30];
  return choices.includes(current) ? choices : [...choices, current].sort((a, b) => a - b);
}

/** "Off: straight to you", "3 minutes", ... */
export function escalationLabel(minutes: number): string {
  if (minutes === 0) return 'Off: straight to you';
  return `${minutes} minute${minutes === 1 ? '' : 's'}`;
}

/** Which desktop notifications Settings asks for, every missing value at its default (on). */
export function notificationSettings(global: GlobalSettings | undefined): Required<NotificationSettings> {
  return { ...DEFAULT_GLOBAL_SETTINGS.notifications, ...global?.notifications };
}

/** Whether the daemon answers Claude Code's folder trust prompt in a workspace: its override, else Settings. */
export function claudeTrustAutoAccepted(workspaceOverride: boolean | undefined, global: GlobalSettings | undefined): boolean {
  return workspaceOverride ?? global?.auto_accept_claude_trust ?? DEFAULT_GLOBAL_SETTINGS.auto_accept_claude_trust;
}

/** Idle-sleep timeouts offered in Settings and Plan settings, in minutes; 0 = never. */
export const IDLE_SLEEP_MINUTES = [0, 5, 15, 30, 60, 120, 240, 480];

/** "Never", "15 minutes", "2 hours". */
export function idleSleepLabel(minutes: number): string {
  if (minutes <= 0) return 'Never';
  if (minutes % 60 === 0) return minutes === 60 ? '1 hour' : `${minutes / 60} hours`;
  return minutes === 1 ? '1 minute' : `${minutes} minutes`;
}

/** The offered timeouts plus `current` when it is none of them (set from the CLI). */
export function idleSleepChoices(current?: number | null): number[] {
  return current == null || IDLE_SLEEP_MINUTES.includes(current)
    ? IDLE_SLEEP_MINUTES
    : [...IDLE_SLEEP_MINUTES, current].sort((a, b) => a - b);
}

/** Pane memory limits offered in Settings and Plan settings, in MiB; 0 = no limit. */
export const MEMORY_LIMIT_MB = [0, 2048, 4096, 8192, 12288, 16384, 24576, 32768];

/** "No limit", "8 GiB", "300 MiB". */
export function memoryLimitLabel(mb: number): string {
  if (mb <= 0) return 'No limit';
  return mb % 1024 === 0 ? `${mb / 1024} GiB` : `${mb} MiB`;
}

/** The offered limits plus `current` when it is none of them (set from the CLI). */
export function memoryLimitChoices(current?: number | null): number[] {
  return current == null || MEMORY_LIMIT_MB.includes(current)
    ? MEMORY_LIMIT_MB
    : [...MEMORY_LIMIT_MB, current].sort((a, b) => a - b);
}

/** Budgets for every pane together offered in Settings, in MiB; 0 = none. */
export const MEMORY_BUDGET_MB = [0, 8192, 16384, 24576, 32768, 49152, 65536];

/** The offered budgets plus `current` when it is none of them (set from the CLI). */
export function memoryBudgetChoices(current?: number | null): number[] {
  return withChoice(MEMORY_BUDGET_MB, current);
}

/** Build-cache trim thresholds offered in Settings, in MiB; 0 = never trim. */
export const CACHE_TRIM_MB = [0, 512, 1024, 2048, 4096, 8192, 16384];
/** The daemon's threshold and idle time when unset (`DEFAULT_CACHE_TRIM_*` in sambl-wire). */
export const DEFAULT_CACHE_TRIM_MB = 2048;
export const DEFAULT_CACHE_TRIM_IDLE_HOURS = 24;
/** Idle times after which a checkout's build caches may go, in hours. */
export const CACHE_TRIM_IDLE_HOURS = [1, 6, 12, 24, 48, 168];

/** "Never", "2 GiB". */
export function cacheTrimLabel(mb: number): string {
  return mb <= 0 ? 'Never' : memoryLimitLabel(mb);
}

export function cacheTrimChoices(current?: number | null): number[] {
  return withChoice(CACHE_TRIM_MB, current);
}

/** "1 hour", "24 hours", "7 days". */
export function idleHoursLabel(hours: number): string {
  if (hours === 1) return '1 hour';
  if (hours >= 48 && hours % 24 === 0) return `${hours / 24} days`;
  return `${hours} hours`;
}

export function idleHoursChoices(current?: number | null): number[] {
  return withChoice(CACHE_TRIM_IDLE_HOURS, current);
}

function withChoice(list: number[], current?: number | null): number[] {
  return current == null || list.includes(current) ? list : [...list, current].sort((a, b) => a - b);
}

/** Bytes as the memory fields show them: "13.9 GiB", "0" = "No limit". */
export function capLabel(bytes: number): string {
  if (bytes <= 0) return 'No limit';
  return bytes < 2 ** 30 ? `${Math.floor(bytes / 2 ** 20)} MiB` : `${(bytes / 2 ** 30).toFixed(1)} GiB`;
}

/**
 * What "Automatic" gives a worker pane: the machine's worker default, never
 * more than a pane cap set in Settings (`memory_limit_mb`, MiB; 0 = none).
 */
export function automaticWorkerLimit(memory: MemoryLimits, paneMb: number | null | undefined): number {
  if (paneMb == null || paneMb <= 0) return memory.default_worker_limit;
  return Math.min(memory.default_worker_limit, paneMb * 2 ** 20);
}

/** Supported coding-agent CLIs, in picker order. */
/** `after_restart`: which agent panes wake on their own after a daemon restart. */
export const AFTER_RESTART: { value: AfterRestart; label: string }[] = [
  { value: 'workers', label: 'Running workers' },
  { value: 'previous', label: 'Every pane that was awake' },
  { value: 'none', label: 'Nothing' },
];

export function afterRestartLabel(value: AfterRestart | null | undefined): string {
  return (AFTER_RESTART.find((option) => option.value === (value ?? 'workers')) ?? AFTER_RESTART[0]).label;
}

export function isAfterRestart(value: string): value is AfterRestart {
  return AFTER_RESTART.some((option) => option.value === value);
}

export const AFTER_RESTART_HELP = 'After Sambl restarts or crashes every agent comes back asleep; these wake again on their own, a few at a time (running workers first, then orchestrators, then sessions). Nothing: running workers stay asleep in their steps until woken or their plan is resumed. Archived plans never wake, paused plans only their running workers. Agents with messages waiting always wake.';

export const AGENT_CLIS: { value: AgentCli; label: string }[] = [
  { value: 'omp', label: 'OMP' },
  { value: 'claude', label: 'Claude Code' },
];

export function agentCliLabel(cli: AgentCli): string {
  return AGENT_CLIS.find((option) => option.value === cli)?.label ?? cli;
}

export function isAgentCli(value: string): value is AgentCli {
  return AGENT_CLIS.some((option) => option.value === value);
}

/** Plan override first, then the daemon-wide default. Mirrors the daemon. */
export function effectiveAgentCli(settings: PlanSettings | undefined, global: GlobalSettings | undefined): AgentCli {
  return settings?.agent_cli ?? global?.default_cli ?? DEFAULT_GLOBAL_SETTINGS.default_cli;
}

/** Claude Code skip-permissions: plan override first, then the daemon-wide setting. Mirrors the daemon. */
export function effectiveClaudeSkipPermissions(settings: PlanSettings | undefined, global: GlobalSettings | undefined): boolean {
  return settings?.claude_skip_permissions ?? global?.claude_skip_permissions ?? DEFAULT_GLOBAL_SETTINGS.claude_skip_permissions;
}

/** Auto-accept of proposed stages: plan override first, then the daemon-wide setting. Mirrors the daemon. */
export function effectiveAutoAcceptStages(settings: PlanSettings | undefined, global: GlobalSettings | undefined): boolean {
  return settings?.auto_accept_stages ?? global?.auto_accept_stages ?? DEFAULT_GLOBAL_SETTINGS.auto_accept_stages;
}

/** Auto-accept of knowledge proposals: plan override first, then the daemon-wide setting. Mirrors the daemon. */
export function effectiveAutoAcceptKnowledge(settings: PlanSettings | undefined, global: GlobalSettings | undefined): boolean {
  return settings?.auto_accept_knowledge ?? global?.auto_accept_knowledge ?? DEFAULT_GLOBAL_SETTINGS.auto_accept_knowledge;
}

/** Shown wherever skip-permissions is on. */
export const SKIP_PERMISSIONS_WARNING = 'Claude Code runs every tool without asking, including file edits and shell commands. Permission prompts are skipped for this agent, so none become briefs.';

/** Status and progress are not stored here; derive them with plan-status. */
export interface RunSummary {
  id: string;
  title: string;
  attention: number;
  /** attached files/reports/URLs on this run */
  artifacts: number;
  /** Canonical workspace folder; plans sharing it are siblings. */
  root?: string;
  /** Archived plans remain in history but are hidden from active lists. */
  archived?: boolean;
  /** Workspace-level archival; independent of each plan's archive flag. */
  workspaceArchived?: boolean;
  /** Workspace display name (`workspace-rename`); unset = the folder name. */
  workspaceName?: string | null;
  /** Paused plans start no steps; running steps may still finish. */
  paused?: boolean;
  /** When the plan was paused: epoch-millisecond string from the daemon, ISO in demo data. */
  pausedAt?: string | null;
  /** Durable plan-level execution preferences from the latest snapshot. */
  settings: PlanSettings;
  /** Plan branches, one per repo; empty until the first dispatch creates them. */
  branches?: PlanRepoBranch[];
  /** Plan override of the base branch per repo. */
  baseBranches?: RepoBase[];
  /** Repos of a multi-repo workspace; null/undefined = single repo, [] = none found. */
  workspaceRepos?: string[] | null;
  /** Parent plan in the same workspace; null/undefined = top-level plan. */
  parent?: string | null;
  /** Sibling plans this plan waits for before any of its steps start. */
  waits?: PlanWait[];
  /** Plan notes (markdown): standing instructions for every worker; "" = none. */
  notes?: string;
  /** The orchestrator's open suggestions to move a slider, at most one per slider. */
  sliderSuggestions?: SliderSuggestion[];
  /** The plan this one was forked from (`run-fork`); null/undefined = not a fork. */
  forkedFrom?: PlanForkOrigin | null;
  /** Its owner and who set its plan-level fields (ADR-008); unset = the Coordinator owns it, nothing attributed. */
  ownership?: PlanOwnership;
  /** The user's keep pin (`run-set-kept`): archive suggestions and automatic cleanup skip it. */
  kept?: boolean;
  /** When the user last typed into, chatted with or answered the plan; unset = no recorded contact. */
  lastUserContact?: UserContact | null;
  /** Contact is recorded since the plan began, so no contact means never (else unknown). */
  contactRecorded?: boolean;
}

/** Workspace roots define which runs are sibling plans. Legacy empty roots stay isolated. */
export function workspaceKey(root: string | undefined, runId: string): string {
  const normalized = root?.trim().replaceAll('\\', '/').replace(/\/+$/, '').toLowerCase();
  return normalized ? `root:${normalized}` : `run:${runId}`;
}

export function plansInWorkspace(runs: RunSummary[], runId: string): RunSummary[] {
  const selected = runs.find((run) => run.id === runId);
  if (!selected) return [];
  const key = workspaceKey(selected.root, selected.id);
  return runs.filter((run) => workspaceKey(run.root, run.id) === key);
}

export function groupRunsByWorkspace(runs: RunSummary[]): RunSummary[][] {
  const groups = new Map<string, RunSummary[]>();
  for (const run of runs) {
    const key = workspaceKey(run.root, run.id);
    const group = groups.get(key) ?? [];
    group.push(run);
    groups.set(key, group);
  }
  return [...groups.values()];
}


/**
 * Short workspace name: the display name when the workspace was renamed,
 * else the root folder's basename, else the fallback.
 */
export function workspaceLabel(root: string | undefined, fallback: string, displayName?: string | null): string {
  if (displayName?.trim()) return displayName.trim();
  const parts = root?.replaceAll('\\', '/').split('/').filter(Boolean);
  return parts?.at(-1) ?? fallback;
}

/** A workspace group's label (its display name, else its folder name). */
export function groupLabel(group: readonly RunSummary[]): string {
  const first = group.find((run) => !run.archived) ?? group[0];
  const root = group.find((run) => run.root)?.root;
  return workspaceLabel(root, first?.title ?? '', first?.workspaceName);
}

/** Longest workspace display name the daemon accepts (`WORKSPACE_NAME_MAX`). */
export const WORKSPACE_NAME_MAX = 80;

/** A plan and its subplans, as the sidebar and Home nest them. */
export interface PlanNode {
  run: RunSummary;
  children: RunSummary[];
}

/**
 * Plans as a tree: top-level plans in snapshot order, each with its
 * subplans. A subplan whose parent is not among `runs` (another list, e.g.
 * archived vs active) stands at the top level, so no plan disappears.
 */
export function planTree(runs: readonly RunSummary[]): PlanNode[] {
  const ids = new Set(runs.map((run) => run.id));
  return runs
    .filter((run) => !run.parent || !ids.has(run.parent))
    .map((run) => ({ run, children: runs.filter((child) => child.parent === run.id && child.id !== run.id) }));
}

/** How recently a plan was active: a worker runs in it now, and its latest news (`newsAt` in overview-tree). */
export interface PlanActivity {
  running: boolean;
  at: number | undefined;
}


/**
 * Plans most recently active first: those with a worker running now, then
 * by their latest news; a plan counts its subplans' activity, and its
 * subplans sort the same way. Heartbeats are left out, so the list only
 * moves when something happens. Ties keep snapshot order.
 */
export function byActivity(nodes: readonly PlanNode[], activity: (runId: string) => PlanActivity): PlanNode[] {
  const rank = <T,>(items: readonly T[], of: (item: T) => PlanActivity[]): T[] => items
    .map((item, index) => {
      const all = of(item);
      const times = all.map((one) => one.at).filter((at): at is number => at !== undefined);
      return { item, index, running: all.some((one) => one.running), at: times.length ? Math.max(...times) : undefined };
    })
    .sort((a, b) => Number(b.running) - Number(a.running)
      || (b.at ?? -Infinity) - (a.at ?? -Infinity) || a.index - b.index)
    .map(({ item }) => item);
  return rank(nodes, (node) => [node.run, ...node.children].map((run) => activity(run.id)))
    .map((node) => ({ run: node.run, children: rank(node.children, (child) => [activity(child.id)]) }));
}

/** Subplans of a plan, archived ones included, in snapshot order. */
export function childrenOf(runs: readonly RunSummary[], runId: string): RunSummary[] {
  return runs.filter((run) => run.parent === runId && run.id !== runId);
}

/** Archived itself, or hidden with its archived parent (whose own flag the child keeps). */
export function effectivelyArchived(run: RunSummary, runs: readonly RunSummary[]): boolean {
  return !!run.archived || (!!run.parent && !!runs.find((candidate) => candidate.id === run.parent)?.archived);
}

/** Fork plan is offered for plans that are not archived, themselves or with their parent (sessions are never in `runs`). */
export function canFork(run: RunSummary, runs: readonly RunSummary[]): boolean {
  return !run.workspaceArchived && !effectivelyArchived(run, runs);
}

/** The `run-fork` command: Copy unfinished steps off sends `include_unfinished: false` (done steps only). */
export function forkCommand(runId: string, title: string, includeUnfinished: boolean): Extract<Command, { kind: 'run-fork' }> {
  return { kind: 'run-fork', run_id: runId, title: title.trim() || null, include_unfinished: includeUnfinished, by: 'user' };
}

/** The fork dialog's starting title. */
export function forkTitle(source: Pick<RunSummary, 'title'>): string {
  return `${source.title} (fork)`;
}

/**
 * A fork's source as the lineage chip shows it: its title (from the fork
 * record when the source is not listed), whether it can be opened, and
 * whether it is archived or gone, where the chip names its run ID too (the
 * slim snapshot may not list archived plans).
 */
export function forkSource(run: RunSummary, runs: readonly RunSummary[]): { id: string; title: string; open: boolean; archived: boolean } | null {
  const origin = run.forkedFrom;
  if (!origin) return null;
  const source = runs.find((candidate) => candidate.id === origin.run_id);
  return {
    id: origin.run_id,
    title: source?.title || origin.title || origin.run_id,
    open: !!source && !source.workspaceArchived,
    archived: !source || !!source.workspaceArchived || effectivelyArchived(source, runs),
  };
}

/** Plans a plan may wait for: same workspace and same parent, itself excluded. */
export function siblingsOf(runs: readonly RunSummary[], runId: string): RunSummary[] {
  const run = runs.find((candidate) => candidate.id === runId);
  if (!run) return [];
  const key = workspaceKey(run.root, run.id);
  return runs.filter((other) => other.id !== run.id && (other.parent ?? null) === (run.parent ?? null) && workspaceKey(other.root, other.id) === key);
}

/** Waits whose condition has not been met yet. */
export function unreleasedWaits(run: Pick<RunSummary, 'waits'>): PlanWait[] {
  return (run.waits ?? []).filter((wait) => !wait.released_at);
}

/** Plans in sidebar order: non-archived workspaces, then their non-archived plans, subplans under their parent. */
export function activePlanOrder(runs: RunSummary[], activity?: (runId: string) => PlanActivity): RunSummary[] {
  return groupRunsByWorkspace(runs)
    .filter((group) => !group.some((run) => run.workspaceArchived))
    .flatMap((group) => {
      const nodes = planTree(group.filter((run) => !effectivelyArchived(run, runs)));
      return (activity ? byActivity(nodes, activity) : nodes).flatMap(({ run, children }) => [run, ...children]);
    });
}

/** Next/previous active plan in sidebar order, wrapping; null when nothing to switch to. */
export function cyclePlanId(
  runs: RunSummary[],
  runId: string | null,
  delta: 1 | -1,
  activity?: (runId: string) => PlanActivity,
): string | null {
  const order = activePlanOrder(runs, activity);
  if (!order.length) return null;
  const index = order.findIndex((run) => run.id === runId);
  if (index < 0) return order[delta > 0 ? 0 : order.length - 1].id;
  const next = order[(index + delta + order.length) % order.length];
  return next.id === runId ? null : next.id;
}
