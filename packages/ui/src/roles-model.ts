import type { Brief, OrchestrationMessage, PushTrigger, ReleaseCheck, RepoRelease, Role } from './wire/snapshot';
import type { RoleLogEntry } from './wire/role_info';
import { isOpenForUser } from './briefs-model';

/*
 * Standing roles (ADR-008 section 8) for the UI: which role a run, pane,
 * message or brief belongs to, the state file read for display (Rules and
 * promises with their due dates, Facts with their verified age and stale
 * mark, Decisions with the count of archived ones, Open items), a role's inbox
 * and outbox (routed messages included), what it last did, and the release
 * train of a workspace's repos. Pure functions of the snapshot.
 */

export const COORDINATOR = 'role:coordinator';
/** The cap on Facts and Open items together (the daemon's `ROLE_STATE_MAX`). */
export const ROLE_STATE_MAX = 32 * 1024;
/** Rules and promises past this get a hint, never a refusal (the daemon's `ROLE_RULES_HINT`). */
export const ROLE_RULES_HINT = 16 * 1024;

const DAY_MS = 86_400_000;

/** A daemon time (epoch-ms string) or an ISO date (demo data) in epoch ms; NaN when neither. */
export function toMs(at: string | null | undefined): number {
  if (!at) return NaN;
  return /^\d+$/.test(at.trim()) ? Number(at) : Date.parse(at);
}

/** The slug of a role ID (`coordinator` of `role:coordinator`). */
export const roleSlug = (id: string) => id.replace(/^role:/, '');

/** Whether a run ID is a role's synthetic one (`role-<slug>-<hash>`), which is in no run list. */
export const isRoleRun = (runId: string | null | undefined) => !!runId && runId.startsWith('role-');

/** The role's pane (`pane-<run id>`); undefined from a daemon that sends no run ID. */
export const rolePaneId = (role: Pick<Role, 'run_id'>) => (role.run_id ? `pane-${role.run_id}` : undefined);

/** Whether the role keeps one live pane awake (`keep_awake`, else on for the Coordinator only, as `Role::keeps_awake`). */
export const keepsAwake = (role: Pick<Role, 'id' | 'keep_awake'>) => role.keep_awake ?? role.id === COORDINATOR;

/** The role's shared Claude Code memory folder setting (`memory_dir`: `auto`, `off` or an absolute path; else auto for the Coordinator only, as `Role::memory_dir_setting`). */
export const memoryDirOf = (role: Pick<Role, 'id' | 'memory_dir'>) => role.memory_dir ?? (role.id === COORDINATOR ? 'auto' : 'off');

/** The role whose run ID this is. */
export function roleOfRun(roles: readonly Role[], runId: string | null | undefined): Role | undefined {
  return runId ? roles.find((role) => role.run_id === runId) : undefined;
}

/** The role whose pane this is. */
export function roleOfPane(roles: readonly Role[], paneId: string): Role | undefined {
  return roles.find((role) => rolePaneId(role) === paneId);
}

/** A workspace's roles: the Coordinator first, then by name. */
export function rolesOfWorkspace(roles: readonly Role[], workspaceId: string): Role[] {
  return roles
    .filter((role) => role.workspace_id === workspaceId)
    .sort((a, b) => Number(b.id === COORDINATOR) - Number(a.id === COORDINATOR) || a.name.localeCompare(b.name));
}

/* ------------------------------------------------------------------ */
/* The state file                                                      */
/* ------------------------------------------------------------------ */

export interface RoleFact {
  text: string;
  /** `YYYY-MM-DD`, when given. */
  verified?: string;
  /** A command that re-verifies it. */
  verify?: string;
  /** The fact's own `stale: <n>d`, else the role's `stale_after_days`. */
  staleAfter: number;
  /** Whole days since it was verified; undefined without a date. */
  ageDays?: number;
  stale: boolean;
}

export interface RoleDecision { date: string; time?: string; text: string }

/** An item under Rules and promises: never stale; a promise may be due. */
export interface RoleRule {
  kind: 'rule' | 'priority' | 'promise' | string;
  text: string;
  since?: string;
  source?: string;
  /** `YYYY-MM-DD`, when given. */
  due?: string;
  /** Whole days until it is due (negative: overdue); undefined without `due`. */
  dueInDays?: number;
}

export interface ParsedRoleState {
  title?: string;
  rules: RoleRule[];
  facts: RoleFact[];
  decisions: RoleDecision[];
  /** Decisions archived out of the file (its `- (N earlier decisions: …)` item). */
  archivedDecisions: number;
  openItems: string[];
}

type Section = 'rules' | 'facts' | 'decisions' | 'open';
const SECTIONS: Record<string, Section> = { 'rules and promises': 'rules', facts: 'facts', decisions: 'decisions', 'open items': 'open' };

/** Days from a `YYYY-MM-DD` to `now`, by calendar day (local time); negative for a later date. */
function signedDaysSince(date: string, now: number): number | undefined {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(date);
  if (!match) return undefined;
  const then = new Date(Number(match[1]), Number(match[2]) - 1, Number(match[3])).getTime();
  const today = new Date(now);
  const start = new Date(today.getFullYear(), today.getMonth(), today.getDate()).getTime();
  return Math.round((start - then) / DAY_MS);
}

/** Days between a `YYYY-MM-DD` and `now`, by calendar day (local time); 0 for a later date. */
function daysSince(date: string, now: number): number | undefined {
  const days = signedDaysSince(date, now);
  return days === undefined ? undefined : Math.max(0, days);
}

/**
 * The state file read for display. Lenient where the daemon is strict (it
 * refused a bad save already): unknown lines are kept as text. A fact with
 * no date is stale.
 */
export function parseRoleState(body: string, now: number, staleAfterDays = 7): ParsedRoleState {
  const out: ParsedRoleState = { rules: [], facts: [], decisions: [], archivedDecisions: 0, openItems: [] };
  let section: Section | null = null;
  type Item = { first: string; more: string[] };
  const items: Record<Section, Item[]> = { rules: [], facts: [], decisions: [], open: [] };
  for (const raw of body.replace(/\r\n/g, '\n').split('\n')) {
    const line = raw.trimEnd();
    const trimmed = line.trim();
    if (!trimmed || (trimmed.startsWith('<!--') && trimmed.endsWith('-->'))) continue;
    const heading = /^##\s+(.*)$/.exec(trimmed);
    if (heading) { section = SECTIONS[heading[1].trim().toLowerCase()] ?? null; continue; }
    if (!section) {
      if (trimmed.startsWith('# ')) out.title = trimmed.slice(2).trim();
      continue;
    }
    const bullet = /^[-*]\s+(.*)$/.exec(line);
    const list = items[section];
    if (bullet) list.push({ first: bullet[1].trim(), more: [] });
    else if (list.length) list[list.length - 1].more.push(trimmed);
    else list.push({ first: trimmed, more: [] });
  }
  for (const item of items.rules) {
    const head = /^([a-z]+)\s*·\s*(.*)$/.exec(item.first);
    const rule: RoleRule = { kind: head?.[1] ?? 'rule', text: '' };
    const text = [head ? head[2] : item.first];
    for (const more of item.more) {
      const kv = /^(since|source|due)\s*:\s*(.*)$/.exec(more);
      if (!kv) { text.push(more); continue; }
      rule[kv[1] as 'since' | 'source' | 'due'] = kv[2].trim();
    }
    rule.text = text.join(' ');
    if (rule.due) {
      const age = signedDaysSince(rule.due, now);
      if (age !== undefined) rule.dueInDays = 0 - age || 0;
    }
    out.rules.push(rule);
  }
  for (const item of items.facts) {
    const text = [item.first];
    let verified: string | undefined;
    let verify: string | undefined;
    let staleAfter = staleAfterDays;
    for (const more of item.more) {
      const kv = /^(verified|verify|stale)\s*:\s*(.*)$/.exec(more);
      if (!kv) { text.push(more); continue; }
      if (kv[1] === 'verified') verified = kv[2].trim();
      else if (kv[1] === 'verify') verify = kv[2].trim();
      else {
        const days = /^(\d+)\s*d$/.exec(kv[2].trim());
        if (days) staleAfter = Number(days[1]);
      }
    }
    const ageDays = verified ? daysSince(verified, now) : undefined;
    out.facts.push({ text: text.join(' '), verified, verify, staleAfter, ageDays, stale: ageDays === undefined || ageDays > staleAfter });
  }
  for (const item of items.decisions) {
    const archived = /^\((\d+) earlier decisions?: sambl role state --decisions\)$/.exec(item.first);
    if (archived && !out.decisions.length) { out.archivedDecisions = Number(archived[1]); continue; }
    const match = /^(\d{4}-\d{2}-\d{2})(?:\s+(\d{1,2}:\d{2}))?\s*(?:·\s*)?(.*)$/.exec(item.first);
    const text = [match ? match[3] : item.first, ...item.more].filter(Boolean).join(' ');
    out.decisions.push({ date: match?.[1] ?? '', time: match?.[2], text });
  }
  out.openItems = items.open.map((item) => [item.first, ...item.more].join(' '));
  return out;
}

/** A fact's age chip: "today", "1d", "11d"; "no date" without one. */
export function factAgeLabel(fact: Pick<RoleFact, 'ageDays'>): string {
  if (fact.ageDays === undefined) return 'no date';
  return fact.ageDays === 0 ? 'today' : `${fact.ageDays}d`;
}

/** A promise's due chip: "due today", "due in 3d", "overdue 2d"; undefined without `due`. */
export function dueLabel(rule: Pick<RoleRule, 'dueInDays'>): string | undefined {
  const days = rule.dueInDays;
  if (days === undefined) return undefined;
  if (days === 0) return 'due today';
  return days > 0 ? `due in ${days}d` : `overdue ${-days}d`;
}

/** Text in bytes (UTF-8). */
export const stateBytes = (body: string) => new TextEncoder().encode(body).length;

/** Bytes of the sections `want` (lines with their newline, headings included), as the daemon counts them. */
function sectionBytes(body: string, want: readonly Section[]): number {
  let on = false;
  let bytes = 0;
  for (const line of body.replace(/\r\n/g, '\n').split('\n')) {
    const heading = /^##\s+(.*)$/.exec(line.trim());
    if (heading) on = want.includes(SECTIONS[heading[1].trim().toLowerCase()]);
    if (on) bytes += stateBytes(line) + 1;
  }
  return bytes;
}

/** Bytes of Facts and Open items: what the daemon's cap counts (Rules and promises and Decisions do not). */
export const cappedBytes = (body: string) => sectionBytes(body, ['facts', 'open']);

/** Bytes of Rules and promises: past `ROLE_RULES_HINT` the page shows a hint. */
export const rulesBytes = (body: string) => sectionBytes(body, ['rules']);

/** "3.1 / 32 KB" of Facts and Open items. */
export const stateSizeLabel = (body: string) => `${(cappedBytes(body) / 1024).toFixed(1)} / ${ROLE_STATE_MAX / 1024} KB`;

/* ------------------------------------------------------------------ */
/* Messages, briefs and what a role did                                */
/* ------------------------------------------------------------------ */

/** Whether a message is addressed to this role. */
export function addressedTo(message: Pick<OrchestrationMessage, 'to'>, role: Pick<Role, 'id'>): boolean {
  const to = message.to.trim().toLowerCase();
  return to === role.id || (role.id === COORDINATOR && to === 'coordinator') || to === `role:${roleSlug(role.id)}`;
}

export interface RoleMessage {
  message: OrchestrationMessage;
  dir: 'in' | 'out';
  at: number;
  /** For a message the daemon routed here: the recipient its sender named. */
  routedFrom?: string;
  /** Queued for the role's next wake. */
  waiting: boolean;
}

/**
 * A role's inbox and outbox, newest first: messages to it from runs of its
 * workspace (or from another role there), and what its pane sent (its own
 * run ID).
 */
export function roleMessages(messages: readonly OrchestrationMessage[], role: Pick<Role, 'id' | 'run_id'>, workspaceRuns: ReadonlySet<string>): RoleMessage[] {
  const out: RoleMessage[] = [];
  for (const message of messages) {
    const own = !!role.run_id && message.run_id === role.run_id;
    if (addressedTo(message, role) && (own || workspaceRuns.has(message.run_id) || message.from.startsWith('role:'))) {
      if (own && message.from === role.id) continue;
      out.push({
        message, dir: 'in', at: toMs(message.created_at),
        routedFrom: message.route?.routed_from ?? undefined,
        waiting: !message.delivered_at && !message.undeliverable,
      });
    } else if (own) {
      out.push({ message, dir: 'out', at: toMs(message.created_at), waiting: false });
    }
  }
  return out.sort((a, b) => (b.at || 0) - (a.at || 0));
}

/** Messages to the role still waiting for its next wake. */
export const waitingCount = (list: readonly RoleMessage[]) => list.filter((entry) => entry.dir === 'in' && entry.waiting).length;

/** The role's open briefs for the user (its pane's, the release train's), newest first. */
export function roleBriefs(briefs: readonly Brief[], role: Pick<Role, 'run_id'>): Brief[] {
  if (!role.run_id) return [];
  return briefs.filter((brief) => brief.run_id === role.run_id && isOpenForUser(brief)).sort((a, b) => toMs(b.created_at) - toMs(a.created_at));
}

/** A rule, priority, promise or decision of the user, sent by Sambl (`DecisionRecorded`). */
export const USER_DECISION = 'user_decision';
export const isUserDecision = (message: Pick<OrchestrationMessage, 'message_type'>) => message.message_type === USER_DECISION;

/** One line for a message: its subject, else its body's first line. */
export function messageLine(message: Pick<OrchestrationMessage, 'subject' | 'body'>): string {
  const subject = message.subject.trim();
  return subject || message.body.trim().split('\n')[0].slice(0, 160);
}

/** "routed to Coordinator" on a message the daemon rerouted; null otherwise. */
export function routedNote(message: Pick<OrchestrationMessage, 'route' | 'to'>, roles: readonly Role[] = []): string | null {
  if (!message.route?.routed_from) return null;
  const name = roles.find((role) => addressedTo(message, role))?.name ?? (message.to === COORDINATOR ? 'Coordinator' : message.to);
  return `routed to ${name}`;
}

export interface LastAction { text: string; at: number }

/** A keep-awake wake's reason (`RoleWake::reason`) in words. */
const WAKE_REASON: Record<string, string> = {
  started: 'Started', 'restarted-after-exit': 'Restarted after its agent exited', 'daily-refresh': 'Refreshed for the day',
  'turn-refresh': 'Refreshed after its turn limit', 'user-wake': 'Woken by you',
};

/** What a role did last: a brief it raised, a message it sent, a state save or a wake, whichever came last. */
export function lastAction(role: Role, list: readonly RoleMessage[], briefs: readonly Brief[]): LastAction | null {
  const candidates: LastAction[] = [];
  const sent = list.find((entry) => entry.dir === 'out');
  if (sent) candidates.push({ text: `Sent: ${messageLine(sent.message)}`, at: sent.at });
  const asked = role.run_id ? briefs.filter((brief) => brief.run_id === role.run_id).sort((a, b) => toMs(b.created_at) - toMs(a.created_at))[0] : undefined;
  if (asked) candidates.push({ text: `Asked you: ${asked.title}`, at: toMs(asked.created_at) });
  if (role.state && role.state.by !== 'user') candidates.push({ text: `Saved its state (v${role.state.version})`, at: toMs(role.state.at) });
  if (role.last_wake) {
    const n = role.last_wake.messages?.length ?? 0;
    const why = role.last_wake.reason ? WAKE_REASON[role.last_wake.reason] : undefined;
    candidates.push({ text: why ?? (n ? `Woke for ${n} message${n === 1 ? '' : 's'}` : 'Woke'), at: toMs(role.last_wake.at) });
  }
  const valid = candidates.filter((candidate) => Number.isFinite(candidate.at));
  return valid.sort((a, b) => b.at - a.at)[0] ?? null;
}

/** One line of the role's log (`RoleShow --log`) in words. */
export function logLine(entry: RoleLogEntry): string {
  const who = entry.by === 'user' ? 'you' : entry.by === 'daemon' ? 'Sambl' : entry.by.startsWith('agent-') ? 'the role' : entry.by;
  if (entry.what === 'release-pushed') return `Release ${entry.text} · approved by ${who}`;
  return `${entry.text[0]?.toUpperCase() ?? ''}${entry.text.slice(1)} · by ${who}`;
}

/* ------------------------------------------------------------------ */
/* Subscriptions and permissions                                       */
/* ------------------------------------------------------------------ */

const SUBSCRIPTION_LABEL: Record<string, string> = {
  'plan-landed': 'A plan landed',
  'plan-created': 'A plan was created',
  'plan-archived': 'A plan was archived',
  'check-failed': 'A check failed',
  'check-host-down': 'The check host is down',
  'paths-landed': 'A landing touched its paths',
  'brief-escalated': 'A brief nobody answered',
  daily: 'Every day',
};

/** The events of ADR-008 section 4 a role may subscribe to. */
export const SUBSCRIPTION_EVENTS = Object.keys(SUBSCRIPTION_LABEL);

/** Events nothing emits yet (the "Coordinator duties" stage). */
export const NOT_EMITTED = new Set(['check-host-down', 'paths-landed']);

/** A subscription in words: "A check failed (after landing)", "Every day at 08:00". */
export function subscriptionLabel(subscription: string): string {
  const [event, arg] = subscription.split(/:(.*)/s, 2);
  const base = SUBSCRIPTION_LABEL[event] ?? event;
  if (!arg) return base;
  if (event === 'daily') return `${base} at ${arg}`;
  return `${base} (${arg.replace(/-/g, ' ')})`;
}

/** The subscription's event (`daily` of `daily:08:00`). */
export const subscriptionEvent = (subscription: string) => subscription.split(':')[0];

/** What every role may and may not do (ADR-008 section 5, amended 2026-11-21), enforced by the daemon. */
export const ROLE_PERMISSIONS: { allowed: string[]; refused: string[] } = {
  allowed: [
    'Every Sambl command: plans, steps, workers, sessions, landing, settings, knowledge, checks and releases',
    'Create and start plans (sambl plan start launches the orchestrator to plan the steps)',
    'Each change attributed to the role and told to the plan’s orchestrator',
    'Propose a release (you push)',
  ],
  refused: [
    'A writable checkout: it starts in its own folder, reads the main checkout and changes code through plans',
    'Edit code or commit',
    'Push: only your Push answer to a release brief pushes',
  ],
};

/* ------------------------------------------------------------------ */
/* The release train                                                   */
/* ------------------------------------------------------------------ */

export type ReleaseCheckSummary = 'passed' | 'failed' | 'running' | 'missing';

export interface ReleaseView {
  release: RepoRelease;
  /** "the repo" for a single-repo workspace, else its path. */
  label: string;
  /** Workflows that deploy (production deploys highlighted). */
  deploys: PushTrigger[];
  /** Other workflows a push runs. */
  ci: PushTrigger[];
  /** Plans without a passed after-landing check. */
  unchecked: string[];
  checks: ReleaseCheckSummary;
  /** Something to release: commits not on the remote. */
  pending: boolean;
  /** Why Propose release is off, when it is. */
  blocked: string | null;
}

/** The latest check of each plan, summed up: any failure, else any running, else any plan without one. */
function checksOf(release: RepoRelease): { summary: ReleaseCheckSummary; unchecked: string[] } {
  const checks = release.checks ?? [];
  const byRun = new Map<string, ReleaseCheck>(checks.map((check) => [check.run_id, check] as const));
  const plans = release.plans ?? [];
  const unchecked = plans.filter((plan) => byRun.get(plan.run_id)?.status !== 'pass').map((plan) => plan.run_id);
  const failed = checks.some((check) => ['fail', 'timeout', 'interrupted', 'cancelled'].includes(check.status));
  if (failed) return { summary: 'failed', unchecked };
  if (checks.some((check) => check.status === 'running')) return { summary: 'running', unchecked };
  return { summary: plans.some((plan) => !byRun.has(plan.run_id)) ? 'missing' : 'passed', unchecked };
}

export function releaseView(release: RepoRelease): ReleaseView {
  const triggers = release.push_triggers ?? [];
  const { summary, unchecked } = checksOf(release);
  const ahead = release.ahead ?? 0;
  // Its tip has the tree of its last release: nothing to release.
  const unchanged = !!release.unchanged_since_release;
  const pending = ahead > 0 && !unchanged;
  const blocked = release.error ? release.error
    : !release.has_origin ? 'No remote named origin'
      : unchanged ? 'Unchanged since its last release: nothing to release'
        : !pending ? 'Nothing to push'
          : (release.behind ?? 0) > 0 ? `${release.base_branch} is ${release.behind} behind origin: bring those in first`
            : null;
  return {
    release,
    label: release.repo || 'the repo',
    deploys: triggers.filter((trigger) => trigger.class === 'deploy'),
    ci: triggers.filter((trigger) => trigger.class !== 'deploy'),
    unchecked,
    checks: summary,
    pending,
    blocked,
  };
}

/** A workspace's releases, the ones with something to push first. */
export function workspaceReleases(releases: readonly RepoRelease[], workspaceId: string): ReleaseView[] {
  return releases
    .filter((release) => release.workspace_id === workspaceId)
    .map(releaseView)
    .sort((a, b) => Number(b.pending) - Number(a.pending) || a.label.localeCompare(b.label));
}

/** Whether a workflow's evidence reads like a production deploy. */
export const isProduction = (trigger: Pick<PushTrigger, 'name' | 'evidence' | 'file'>) => /\bprod(uction)?\b/i.test(`${trigger.name} ${trigger.evidence} ${trigger.file}`);

/** "a1b2c3d". */
export const shortSha = (sha: string | null | undefined) => (sha ? sha.slice(0, 7) : '');

/** A role of a workspace (the Role page's address). */
export interface RoleRef { workspaceId: string; roleId: string }

/** The role a ref names. */
export function findRole(roles: readonly Role[], ref: RoleRef | null | undefined): Role | undefined {
  return ref ? roles.find((role) => role.workspace_id === ref.workspaceId && role.id === ref.roleId) : undefined;
}

/** roleErrors/rolePending key of a role. */
export const roleKey = (ref: RoleRef) => `${ref.workspaceId}|${ref.roleId}`;
/** roleErrors/rolePending key of a repo's release. */
export const releaseKey = (workspaceId: string, repo: string) => `release:${workspaceId}|${repo}`;

export interface RoleRow {
  role: Role;
  /** Its pane runs now. */
  awake: boolean;
  /** Messages waiting for its next wake. */
  waiting: number;
  /** Its open briefs for the user. */
  needs: number;
  last: LastAction | null;
}

/** What the Roles group shows of a role: awake or asleep, waiting messages, open briefs, the last thing it did. */
export function roleRow(role: Role, input: { messages: readonly OrchestrationMessage[]; briefs: readonly Brief[]; lifecycle?: string; workspaceRuns: ReadonlySet<string> }): RoleRow {
  const list = roleMessages(input.messages, role, input.workspaceRuns);
  return {
    role,
    awake: input.lifecycle === 'live',
    waiting: waitingCount(list),
    needs: roleBriefs(input.briefs, role).length,
    last: lastAction(role, list, input.briefs),
  };
}

/** The ids of a workspace's plans and sessions: the runs whose messages may reach its roles. */
export function workspaceRunIds(runs: readonly { id: string; root?: string }[], workspaceId: string, key: (root: string | undefined, id: string) => string): Set<string> {
  return new Set(runs.filter((run) => key(run.root, run.id) === workspaceId).map((run) => run.id));
}

/** The plan's owner when it is not the Coordinator: the claiming role's ID (a subplan's owner is its parent, shown by nesting). */
export function nonDefaultOwner(run: { parent?: string | null; ownership?: { owner?: string | null } }): string | null {
  const owner = run.ownership?.owner;
  return !run.parent && owner && owner !== COORDINATOR ? owner : null;
}
