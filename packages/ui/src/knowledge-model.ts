/**
 * knowledge-model: pure helpers for workspace knowledge (the KnowledgePanel,
 * the sidebar badge and the store). Mirrors the daemon's rules: section order,
 * staleness, limits and the secret scan. The daemon stays authoritative; this
 * only lets the editor warn while typing.
 */
import type {
  KnowledgeAnchors, KnowledgeAuthor, KnowledgeEntry, KnowledgeProposal, KnowledgeReview, KnowledgeReviewItem, KnowledgeSection,
  RiskyPath, TestCommands, TestLevel,
} from './wire/snapshot';
import { parseTime } from './plan-status';

export type { KnowledgeAnchors, KnowledgeAuthor, KnowledgeEntry, KnowledgeProposal, KnowledgeReview, KnowledgeReviewItem, KnowledgeSection, RiskyPath, TestCommands };

/** Limits the daemon enforces (`KNOWLEDGE_*` in sambl-wire). */
export const KNOWLEDGE_TITLE_MAX = 100;
export const KNOWLEDGE_BODY_MAX = 1_500;
export const KNOWLEDGE_STALE_DAYS = 30;
/** Rendered knowledge block a worker's brief may carry. */
export const KNOWLEDGE_WORKER_CAP = 6_000;

const DAY_MS = 24 * 60 * 60 * 1000;

/** Injection and display order: git rules and known gaps are the most expensive to rediscover. */
export const SECTION_ORDER: readonly KnowledgeSection[] = ['git', 'environment', 'setup', 'run', 'test', 'test-commands', 'risky-paths', 'screenshots', 'planning', 'other'];

export const SECTION_LABEL: Record<KnowledgeSection, string> = {
  git: 'Git',
  environment: 'Environment',
  setup: 'Setup',
  run: 'Run',
  test: 'Test',
  'test-commands': 'Test commands',
  'risky-paths': 'Risky paths',
  screenshots: 'Screenshots',
  planning: 'Planning',
  other: 'Other',
};

export const SECTION_HINT: Record<KnowledgeSection, string> = {
  git: 'Branching and worktree rules',
  environment: 'Known environment gaps and workarounds',
  setup: 'Install, bootstrap, services to restart',
  run: 'Starting the local stack: scripts, ports, URLs, seed users (no passwords)',
  test: 'Unit, integration and e2e commands, headless flags, flaky suites',
  'test-commands': 'What to run at each testing level; worker briefs generate their testing section from it',
  'risky-paths': 'Paths whose changes need a minimum testing level; the daemon holds a merge whose diff touches one below it',
  screenshots: 'Screenshot and visual-check setup',
  planning: 'How to split and order work (orchestrators only)',
  other: 'Anything else workers keep rediscovering',
};

/** Code points, as the daemon counts characters. */
export function charCount(text: string): number {
  return [...text].length;
}

export function isActive(entry: Pick<KnowledgeEntry, 'status'>): boolean {
  return (entry.status ?? 'active') === 'active';
}

export function isPending(proposal: Pick<KnowledgeProposal, 'status'>): boolean {
  return (proposal.status ?? 'pending') === 'pending';
}

export type Staleness =
  | { kind: 'flagged'; label: string; reason: string }
  | { kind: 'unverified'; label: string; days: number };

/**
 * Why an entry may no longer hold: flagged (someone marked it stale), or
 * not verified for more than KNOWLEDGE_STALE_DAYS (a softer label, sorted
 * like fresh entries). Missing paths are only known to the daemon.
 */
export function staleness(entry: Pick<KnowledgeEntry, 'stale' | 'verified_at'>, now = Date.now()): Staleness | null {
  if (entry.stale) return { kind: 'flagged', label: 'stale', reason: entry.stale.reason };
  const verified = parseTime(entry.verified_at);
  if (verified === undefined) return null;
  const days = Math.floor((now - verified) / DAY_MS);
  return days > KNOWLEDGE_STALE_DAYS ? { kind: 'unverified', label: `unverified ${days} days`, days } : null;
}

type Sortable = Pick<KnowledgeEntry, 'id' | 'stale' | 'verified_at' | 'needs_review'>;

/** 0 fresh (or merely unverified), 1 left unreviewed by a landing review, 2 flagged stale. */
function sortRank(entry: Sortable): number {
  return entry.stale ? 2 : entry.needs_review ? 1 : 0;
}

/** Fresh (and merely unverified) entries first, then ones needing review, then flagged ones; each verified newest first. */
export function sortEntries<T extends Sortable>(entries: readonly T[]): T[] {
  return [...entries].sort((a, b) => sortRank(a) - sortRank(b)
    || (parseTime(b.verified_at) ?? 0) - (parseTime(a.verified_at) ?? 0)
    || a.id.localeCompare(b.id, undefined, { numeric: true }));
}

export interface SectionGroup<T> { section: KnowledgeSection; label: string; entries: T[] }

/** Non-empty sections in SECTION_ORDER, each sorted by sortEntries. */
export function groupBySection<T extends Sortable & Pick<KnowledgeEntry, 'section'>>(entries: readonly T[]): SectionGroup<T>[] {
  return SECTION_ORDER
    .map((section) => ({ section, label: SECTION_LABEL[section], entries: sortEntries(entries.filter((entry) => entry.section === section)) }))
    .filter((group) => group.entries.length > 0);
}

/** A workspace's entries and pending proposals. */
export function workspaceKnowledge(
  knowledge: readonly KnowledgeEntry[],
  proposals: readonly KnowledgeProposal[],
  workspaceId: string,
): { active: KnowledgeEntry[]; retired: KnowledgeEntry[]; pending: KnowledgeProposal[] } {
  const own = knowledge.filter((entry) => entry.workspace_id === workspaceId);
  return {
    active: own.filter(isActive),
    retired: own.filter((entry) => !isActive(entry)),
    pending: proposals.filter((proposal) => proposal.workspace_id === workspaceId && isPending(proposal))
      .sort((a, b) => (parseTime(a.proposed_at) ?? 0) - (parseTime(b.proposed_at) ?? 0)),
  };
}

/** Pending proposals per workspace id, for the sidebar badge. */
export function pendingCount(proposals: readonly KnowledgeProposal[], workspaceId: string): number {
  return proposals.filter((proposal) => proposal.workspace_id === workspaceId && isPending(proposal)).length;
}

/** "YYYY-MM-DD" in local time, "" when unknown. */
export function shortDate(value: string | null | undefined): string {
  const at = parseTime(value);
  if (at === undefined) return '';
  const date = new Date(at);
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

/** "worker agent-3", "orchestrator agent-1", "role:coordinator", "user", "auto-accept". */
export function authorLabel(author: KnowledgeAuthor | null | undefined): string {
  if (!author) return 'unknown';
  if (author.role === 'auto') return 'auto-accept';
  if (author.role === 'role' && author.role_id) return author.role_id;
  return author.role === 'user' ? 'user' : `${author.role}${author.agent_id ? ` ${author.agent_id}` : ''}`;
}

/**
 * Approximate size of the knowledge block a worker's brief gets: a header,
 * then per section a heading and one `- [id] title: body (verified date)`
 * line per active entry. Planning is for orchestrators only.
 */
export function renderedSize(entries: readonly KnowledgeEntry[]): number {
  const injected = entries.filter((entry) => isActive(entry) && entry.section !== 'planning');
  if (!injected.length) return 0;
  let size = charCount(`Workspace knowledge (accepted by the user or orchestrators; ${injected.length} entries):\n`);
  for (const group of groupBySection(injected)) {
    size += charCount(`## ${group.section}\n`);
    for (const entry of group.entries) {
      const body = entry.body.replace(/\s*\n\s*/g, ' ').trim();
      size += charCount(`- [${entry.id}] ${entry.stale ? 'STALE: ' : ''}${entry.title}: ${body} (verified ${shortDate(entry.verified_at)})\n`);
    }
  }
  return size;
}

/** "4.1" for 4,100 characters. */
export function kb(chars: number): string {
  const value = chars / 1000;
  return value >= 10 || Number.isInteger(value) ? String(Math.round(value)) : value.toFixed(1);
}

// Secret scan: secret-scan.ts (the daemon's `knowledge::secret_findings`).
export { isPlaceholder, secretFindings, secretWarning } from './secret-scan';

/** Editable fields of an entry or proposal. */
export interface KnowledgeDraft {
  section: KnowledgeSection;
  title: string;
  body: string;
  paths: string[];
  repos: string[];
  /** Risky-paths entries only: the glob and the level it needs. */
  risky?: RiskyPath | null;
  /** Test-commands entries only: what to run per level (the body holds the notes). */
  test_commands?: TestCommands | null;
}

/** The lists of a test-commands entry, in display order. */
export type TestCommandList = 'hotfix' | 'change_only' | 'affected' | 'full' | 'e2e' | 'real_agent';
export const TEST_COMMAND_LISTS: readonly { key: TestCommandList; label: string; hint: string }[] = [
  { key: 'hotfix', label: 'Hotfix', hint: 'Build/type-check the changed packages (plus the one test that reproduces the bug)' },
  { key: 'change_only', label: 'Change only', hint: 'Build, fmt, lint, new tests and the tests of the touched modules' },
  { key: 'affected', label: 'Affected', hint: 'Added on top of change only: the full suites of the changed packages' },
  { key: 'full', label: 'Full', hint: 'Added on top of affected: all suites' },
  { key: 'e2e', label: 'E2E scripts', hint: 'Run at full when relevant, else deferred to the final verification' },
  { key: 'real_agent', label: 'Real-agent checks', hint: 'They cost money: run as the plan\'s real-agent rule says' },
];
/** Most commands per list and longest command (`TEST_COMMANDS_LIST_MAX`, `TEST_COMMAND_MAX` in sambl-wire). */
export const TEST_COMMANDS_LIST_MAX = 12;
export const TEST_COMMAND_MAX = 2000;
/** Longest command shown whole (`TEST_COMMAND_SHOWN` in sambl-wire); what runs is never cut. */
export const TEST_COMMAND_SHOWN = 300;

/** A command as a list shows it: whole up to `TEST_COMMAND_SHOWN` characters, else its start and "…" (mirrors `shown_command`). */
export function shownCommand(command: string): string {
  const chars = [...command];
  if (chars.length <= TEST_COMMAND_SHOWN) return command;
  return `${chars.slice(0, TEST_COMMAND_SHOWN - 1).join('').trimEnd()}…`;
}
/** Default title of a test-commands entry. */
export const TEST_COMMANDS_TITLE = 'Test commands';

/** One command per line → a list, blanks and repeats dropped. */
export function commandLines(text: string): string[] {
  return [...new Set(text.split('\n').map((line) => line.trim()).filter(Boolean))];
}

/** Test commands without empty lists; null when none is left. */
export function compactCommands(commands: TestCommands | null | undefined): TestCommands | null {
  if (!commands) return null;
  const out: TestCommands = {};
  for (const { key } of TEST_COMMAND_LISTS) {
    const list = commandLines((commands[key] ?? []).join('\n'));
    if (list.length) out[key] = list;
  }
  return Object.keys(out).length ? out : null;
}

/** Why test commands would be refused, or null (mirrors `TestCommands::normalized`). */
export function testCommandsProblem(commands: TestCommands | null | undefined): string | null {
  const compact = compactCommands(commands);
  if (!compact) return 'At least one command is required';
  for (const { key, label } of TEST_COMMAND_LISTS) {
    const list = compact[key] ?? [];
    if (list.length > TEST_COMMANDS_LIST_MAX) return `${label} has ${list.length} commands; keep it to ${TEST_COMMANDS_LIST_MAX}`;
    if (list.some((command) => charCount(command) > TEST_COMMAND_MAX)) return `A ${label} command is longer than ${TEST_COMMAND_MAX} characters`;
  }
  return null;
}

/** Whether two sets of test commands are the same once compacted. */
export function sameCommands(a: TestCommands | null | undefined, b: TestCommands | null | undefined): boolean {
  return JSON.stringify(compactCommands(a)) === JSON.stringify(compactCommands(b));
}

/** Levels a risky path can ask for: hotfix, the lowest, would hold nothing back. */
export const RISKY_LEVELS: readonly TestLevel[] = ['change-only', 'affected', 'full'];
/** Longest risky-path glob (`RISKY_GLOB_MAX` in sambl-wire). */
export const RISKY_GLOB_MAX = 200;

/** A glob as the daemon stores it: trimmed, `/`-separated, no leading `./` or trailing `/`. */
export function normalizeGlob(glob: string): string {
  return glob.trim().replaceAll('\\', '/').replace(/^(\.\/)+/, '').replace(/\/+$/, '');
}

/** Why a risky-path glob would be refused, or null (mirrors `normalize_risky_glob`). */
export function globProblem(glob: string): string | null {
  const normalized = normalizeGlob(glob);
  if (!normalized) return 'A glob is required';
  if (charCount(normalized) > RISKY_GLOB_MAX) return `The glob is longer than ${RISKY_GLOB_MAX} characters`;
  if (normalized.startsWith('/') || /^[A-Za-z]:/.test(normalized) || normalized.split('/').includes('..')) return 'The glob is relative to the repo root, without ..';
  return null;
}

/** "`packages/journal` needs Full or higher". */
export function riskySummary(risky: RiskyPath, levelLabel: (level: TestLevel) => string): string {
  return `${risky.glob} needs ${levelLabel(risky.min_level)} or higher`;
}

/** Why a draft can't be saved yet (limits, empty title), or null. */
export function draftProblem(draft: Pick<KnowledgeDraft, 'title' | 'body'> & Partial<Pick<KnowledgeDraft, 'section' | 'risky' | 'test_commands'>>): string | null {
  const commandsEntry = draft.section === 'test-commands';
  if (commandsEntry) {
    const commands = testCommandsProblem(draft.test_commands);
    if (commands) return commands;
  }
  if (draft.section === 'risky-paths') {
    if (!draft.risky) return 'A glob and a minimum level are required';
    const glob = globProblem(draft.risky.glob);
    if (glob) return glob;
    if (draft.risky.min_level === 'hotfix') return 'Hotfix is the lowest level, so it holds nothing back';
  }
  const defaultTitle = (draft.section === 'risky-paths' || commandsEntry) && !draft.title.trim();
  if (!draft.title.trim() && !defaultTitle) return 'A title is required';
  if (draft.title.includes('\n')) return 'The title is one line';
  if (charCount(draft.title.trim()) > KNOWLEDGE_TITLE_MAX) return `The title is longer than ${KNOWLEDGE_TITLE_MAX} characters`;
  if (!draft.body.trim() && !commandsEntry) return 'A body is required';
  if (charCount(draft.body.trim()) > KNOWLEDGE_BODY_MAX) return `The body is longer than ${KNOWLEDGE_BODY_MAX} characters`;
  return null;
}

/** "a, b\nc" → ["a", "b", "c"]. */
export function splitList(text: string): string[] {
  return text.split(/[,\n]/).map((part) => part.trim()).filter(Boolean);
}

// Knowledge in step with the base branch: entries proposed on a plan branch
// wait for that plan to land, and every landing opens a review of them.

/** Proposed on a plan branch whose plan has not landed: only that plan and its subplans see it. */
export function pendingLanding(entry: Pick<KnowledgeEntry, 'origin'>): boolean {
  return !!entry.origin && !entry.origin.landed_at;
}

/** A plan's title, or its id when the plan is not loaded. */
function planTitle(runId: string, runs: readonly { id: string; title: string }[]): string {
  return runs.find((run) => run.id === runId)?.title ?? runId;
}

/** "Pending landing · from Admin API", or null once landed (or without an origin). */
export function pendingLandingLabel(entry: Pick<KnowledgeEntry, 'origin'>, runs: readonly { id: string; title: string }[]): string | null {
  return entry.origin && pendingLanding(entry) ? `Pending landing · from ${planTitle(entry.origin.run_id, runs)}` : null;
}

/** Tooltip of the pending-landing badge: who sees the entry, and what the others see meanwhile. */
export function pendingLandingHint(entry: Pick<KnowledgeEntry, 'origin' | 'landed_version'>, runs: readonly { id: string; title: string }[]): string | null {
  if (!entry.origin || !pendingLanding(entry)) return null;
  const others = entry.landed_version ? `Other plans see v${entry.landed_version.version} meanwhile.` : 'Other plans do not see it yet.';
  return `Proposed on the plan branch of “${planTitle(entry.origin.run_id, runs)}” (commit ${entry.origin.commit.slice(0, 7)}): only that plan and its subplans see it until the plan lands. ${others}`;
}

// Plan-scoped knowledge: only that plan and its subplans see it, and it
// expires when the plan lands (retired, or promoted in its landing review).

/** "Plan · Admin API" for an entry scoped to a plan, else null. */
export function scopeLabel(entry: Pick<KnowledgeEntry, 'scope'>, runs: readonly { id: string; title: string }[]): string | null {
  return entry.scope ? `Plan · ${planTitle(entry.scope.run_id, runs)}` : null;
}

/** Tooltip of the plan badge: who sees the entry and what happens when its plan lands. */
export function scopeHint(entry: Pick<KnowledgeEntry, 'scope'>, runs: readonly { id: string; title: string }[]): string | null {
  if (!entry.scope) return null;
  const end = entry.scope.on_land === 'retire'
    ? 'it is retired'
    : 'its landing review promotes it to the workspace or retires it';
  return `Only “${planTitle(entry.scope.run_id, runs)}” (${entry.scope.run_id}) and its subplans see it. When that plan lands ${end}; archived unlanded, it is retired.`;
}

/** The plan filter: every entry, workspace-wide ones only, or one plan's. */
export type PlanFilter = 'all' | 'workspace' | `run:${string}`;

/** Filter choices with counts: All, Workspace-wide, then each plan entries are scoped to (by title). Only "All" when nothing is scoped. */
export function planFilterOptions(entries: readonly Pick<KnowledgeEntry, 'scope'>[], runs: readonly { id: string; title: string }[]): { value: PlanFilter; label: string; count: number }[] {
  const plans = new Map<string, number>();
  for (const entry of entries) {
    if (entry.scope) plans.set(entry.scope.run_id, (plans.get(entry.scope.run_id) ?? 0) + 1);
  }
  if (!plans.size) return [{ value: 'all', label: 'All entries', count: entries.length }];
  const scoped = [...plans].map(([runId, count]) => ({ value: `run:${runId}` as PlanFilter, label: `Plan · ${planTitle(runId, runs)}`, count }))
    .sort((a, b) => a.label.localeCompare(b.label));
  return [
    { value: 'all', label: 'All entries', count: entries.length },
    { value: 'workspace', label: 'Workspace-wide', count: entries.filter((entry) => !entry.scope).length },
    ...scoped,
  ];
}

/** The entries the plan filter keeps. */
export function byPlanFilter<T extends Pick<KnowledgeEntry, 'scope'>>(entries: readonly T[], filter: PlanFilter): T[] {
  if (filter === 'all') return [...entries];
  if (filter === 'workspace') return entries.filter((entry) => !entry.scope);
  const runId = filter.slice('run:'.length);
  return entries.filter((entry) => entry.scope?.run_id === runId);
}

/** "Needs review since Admin docs", or null. */
export function needsReviewLabel(entry: Pick<KnowledgeEntry, 'needs_review'>): string | null {
  return entry.needs_review ? `Needs review since ${entry.needs_review.plan_title}` : null;
}

export type AnchorKind = 'cli' | 'settings' | 'commands';
export const ANCHOR_LABEL: Record<AnchorKind, string> = { cli: 'CLI', settings: 'Settings', commands: 'Commands' };

/** An entry's declared links besides its paths, non-empty kinds only, in CLI, settings, commands order. */
export function anchorGroups(anchors: KnowledgeAnchors | null | undefined): { kind: AnchorKind; label: string; values: string[] }[] {
  return (['cli', 'settings', 'commands'] as const)
    .map((kind) => ({ kind, label: ANCHOR_LABEL[kind], values: anchors?.[kind] ?? [] }))
    .filter((group) => group.values.length > 0);
}

export interface ReviewCounts {
  reVerify: number;
  read: number;
  /** Scoped to the landed plan: promote or retire. */
  planScoped: number;
  promoted: number;
  unchanged: number;
  reVerified: number;
  updated: number;
  retired: number;
  unreviewed: number;
}

/** Items per group and, once closed, per outcome. */
export function reviewCounts(review: Pick<KnowledgeReview, 'items'>): ReviewCounts {
  const count = (pred: (item: KnowledgeReviewItem) => boolean) => review.items.filter(pred).length;
  return {
    reVerify: count((item) => item.group === 're-verify'),
    read: count((item) => item.group === 'read'),
    planScoped: count((item) => item.group === 'plan-scoped'),
    promoted: count((item) => item.outcome === 'promoted'),
    unchanged: count((item) => item.outcome === 'unchanged'),
    reVerified: count((item) => item.outcome === 're-verified'),
    updated: count((item) => item.outcome === 'updated'),
    retired: count((item) => item.outcome === 'retired'),
    unreviewed: count((item) => item.outcome === 'unreviewed'),
  };
}

export function reviewIsOpen(review: Pick<KnowledgeReview, 'closed_at'>): boolean {
  return !review.closed_at;
}

/** "Knowledge review after landing" or "… after final verification". */
export function reviewHeading(review: Pick<KnowledgeReview, 'trigger'>): string {
  return review.trigger === 'final-verification' ? 'Knowledge review after final verification' : 'Knowledge review after landing';
}

/**
 * One line: "Open · 3 to re-verify · 5 to read" while open, else the outcome
 * counts ("2 unchanged · 1 re-verified · 3 unreviewed"). Zero counts are left out.
 */
export function reviewSummary(review: Pick<KnowledgeReview, 'items' | 'closed_at'>): string {
  const counts = reviewCounts(review);
  const parts = (pairs: [number, string][]) => pairs.filter(([n]) => n > 0).map(([n, label]) => `${n} ${label}`);
  if (reviewIsOpen(review)) {
    const open = parts([[counts.reVerify, 'to re-verify'], [counts.read, 'to read'], [counts.planScoped, 'plan-scoped to promote or retire']]);
    return ['Open', ...(open.length ? open : ['nothing to review'])].join(' · ');
  }
  const closed = parts([
    [counts.unchanged, 'unchanged'], [counts.reVerified, 're-verified'], [counts.updated, 'updated'], [counts.promoted, 'promoted'], [counts.retired, 'retired'], [counts.unreviewed, 'unreviewed'],
  ]);
  return closed.length ? closed.join(' · ') : 'No entries reviewed';
}

/** The command a plan's orchestrator records the review with. */
export function reviewCommand(runId: string): string {
  return `sambl workspace knowledge review --run ${runId}`;
}

/** A plan's latest knowledge review, or undefined. */
export function reviewOf(reviews: readonly KnowledgeReview[], runId: string): KnowledgeReview | undefined {
  return reviews.filter((review) => review.run_id === runId)
    .sort((a, b) => (parseTime(b.opened_at) ?? 0) - (parseTime(a.opened_at) ?? 0))[0];
}
