/**
 * overview-tree: pure derivations for the Overview's Plans tab, which is the
 * sidebar widened: workspaces in sidebar order with their plans (subplans
 * nested, finished ones folded), what each plan is doing, whether anything
 * happened since the user last opened it, and the "Needs you" cards on top.
 */
import { byActivity, effectivelyArchived, groupRunsByWorkspace, planTree, workspaceKey, workspaceLabel, type PlanActivity, type PlanNode, type RunSummary } from './runs-model';
import { countsAsNeed, parseTime, type NeedAttempt, type NeedItem, type NeedKind, type NeedMessage, type PlanStatus } from './plan-status';
import { URGENCY_RANK, type BriefUrgency } from './briefs-model';
import { itemsOfRun } from './selectors';
import type { CurrentStep } from './home-model';
import type { PlanRepoBranch } from './wire/snapshot';

/* ------------------------------------------------------------------ */
/* The tree                                                            */
/* ------------------------------------------------------------------ */

export interface OverviewWorkspace {
  /** The sidebar's workspace id (its expand/collapse key). */
  key: string;
  label: string;
  root?: string;
  /** Top-level plans in sidebar order, subplans nested; finished ones are in `done`. */
  plans: PlanNode[];
  /** Finished plans (nothing left to run or land), folded into one line. */
  done: PlanNode[];
  /** Archived plans, behind the same fold. */
  archived: PlanNode[];
}

/**
 * Workspaces as the sidebar lists them: archived workspaces left out, the
 * rest in snapshot order, each with its active plans as a tree (planTree),
 * most recently active first when `activity` is given (byActivity).
 * A top-level plan `folds` decides goes to `done`, keeping the order.
 */
export function overviewWorkspaces(
  runs: readonly RunSummary[],
  folds: (node: PlanNode) => boolean,
  activity?: (runId: string) => PlanActivity,
): OverviewWorkspace[] {
  const order = (nodes: PlanNode[]) => (activity ? byActivity(nodes, activity) : nodes);
  return groupRunsByWorkspace([...runs])
    .filter((group) => !group.some((run) => run.workspaceArchived))
    .map((group) => {
      const first = group.find((run) => !run.archived) ?? group[0];
      const root = group.find((run) => run.root)?.root;
      const nodes = order(planTree(group.filter((run) => !effectivelyArchived(run, runs))));
      return {
        key: workspaceKey(first.root, first.id),
        label: workspaceLabel(root, first.title, first.workspaceName),
        root,
        plans: nodes.filter((node) => !folds(node)),
        done: nodes.filter(folds),
        archived: order(planTree(group.filter((run) => effectivelyArchived(run, runs)))),
      };
    });
}

/** Whether a workspace shows its plans: the user's choice, else open (in the sidebar too). */
export function workspaceOpen(openGroups: Readonly<Record<string, boolean>>, key: string): boolean {
  return openGroups[key] ?? true;
}

/* ------------------------------------------------------------------ */
/* Landing                                                             */
/* ------------------------------------------------------------------ */

export type LandPhase = 'none' | 'ready' | 'landed';

/**
 * Where a finished plan stands with landing: `ready` when every step is done
 * and a repo it changed has not landed, `landed` when every changed repo
 * landed, `none` while steps remain or it has no plan branch (nothing to land).
 */
export function landPhase(summary: { status: PlanStatus; total: number }, branches: readonly Pick<PlanRepoBranch, 'landed' | 'unchanged'>[] | undefined): LandPhase {
  if (summary.status !== 'done' || !summary.total) return 'none';
  const changed = (branches ?? []).filter((branch) => !branch.unchanged || !!branch.landed);
  if (!changed.length) return 'none';
  return changed.every((branch) => !!branch.landed) ? 'landed' : 'ready';
}

/* ------------------------------------------------------------------ */
/* What a plan is doing                                                */
/* ------------------------------------------------------------------ */

export interface DoingInput {
  /** The row's status: a parent's group status. */
  status: PlanStatus;
  total: number;
  needsApproval: number;
  /** The first running step, if any. */
  step?: Pick<CurrentStep, 'title' | 'others'>;
  /** The first failed or blocked step's title. */
  stuck?: string;
  /** "Waiting for X" (waitLabel). */
  waiting?: string | null;
  land: LandPhase;
}

/** One short line: the running step, or why nothing runs ("Waiting for X", "Ready to land", ...). */
export function planDoing(input: DoingInput): string {
  const step = input.step ? `${input.step.title}${input.step.others ? ` +${input.step.others} more` : ''}` : '';
  switch (input.status) {
    case 'running': return step ? `Running: ${step}` : 'Running';
    case 'paused': return step ? `Paused, finishing ${step}` : 'Paused';
    case 'waiting': return input.waiting || 'Waiting';
    case 'needs-approval': return `${input.needsApproval} step${input.needsApproval === 1 ? '' : 's'} to approve`;
    case 'failed': return input.stuck ? `Failed: ${input.stuck}` : 'Failed';
    case 'blocked': return input.stuck ? `Blocked: ${input.stuck}` : 'Blocked';
    case 'done': return input.land === 'ready' ? 'Ready to land' : input.land === 'landed' ? 'Landed' : 'All steps done';
    default: return input.total ? 'No step running' : 'No approved steps yet';
  }
}

/** A waiting label on one line (the agent's TL;DR or the end of its message); the row cuts it to fit. */
export function oneLine(text: string | null | undefined): string {
  return (text ?? '').split(/\r?\n/).map((line) => line.trim()).filter(Boolean).join(' ');
}

/* ------------------------------------------------------------------ */
/* Unread                                                              */
/* ------------------------------------------------------------------ */

/** When the user last opened a plan or session, and the waiting items it had then. */
export interface SeenMark { at: number; waiting: string[] }

/** Marks per plan or session id; `baseline` stands in for ones never opened (when marks started). */
export interface SeenMarks { baseline: number; marks: Record<string, SeenMark> }

/** Short, stable hash of a label: a waiting item's new turn (same id, new text) is a new item. */
function hash(text: string): string {
  let h = 5381;
  for (let i = 0; i < text.length; i += 1) h = ((h * 33) ^ text.charCodeAt(i)) >>> 0;
  return h.toString(36);
}

/** A waiting item as remembered in a SeenMark. */
export function waitingKey(item: { id: string; label?: string | null }): string {
  return `${item.id}#${hash(item.label ?? '')}`;
}

/**
 * The newest event in a plan or session the user would call news: a
 * message, a step attempt starting or finishing, a brief. Heartbeats are
 * not news (a running step beats all the time).
 */
export function newsAt(
  runId: string,
  messages: readonly NeedMessage[],
  attempts: readonly NeedAttempt[],
  briefs: readonly { run_id?: string | null; created_at: string }[],
): number | undefined {
  let latest: number | undefined;
  const see = (value: string | null | undefined) => {
    const at = parseTime(value);
    if (at !== undefined && (latest === undefined || at > latest)) latest = at;
  };
  for (const message of itemsOfRun(messages, runId)) see(message.created_at);
  for (const attempt of itemsOfRun(attempts, runId)) {
    see(attempt.started_at);
    see(attempt.finished_at);
  }
  for (const brief of briefs) if (brief.run_id === runId) see(brief.created_at);
  return latest;
}

/** How recently a plan was active (see `PlanActivity`). */
export function planActivity(
  runId: string,
  messages: readonly NeedMessage[],
  attempts: readonly NeedAttempt[],
  briefs: readonly { run_id?: string | null; created_at: string }[],
): PlanActivity {
  return {
    running: itemsOfRun(attempts, runId).some((attempt) => attempt.status === 'running'),
    at: newsAt(runId, messages, attempts, briefs),
  };
}


/** How long a plan may go without news before it is suggested for archiving. */
export const STALE_AFTER_MS = 14 * 24 * 60 * 60 * 1000;

/** What deciding whether a plan is stale reads of it. */
export interface StaleFacts {
  status: PlanStatus;
  land: LandPhase;
  needs: number;
  /** Its latest news (newsAt / lastActivityAt); undefined: none known. */
  lastAt?: number;
}

/** A plan worth archiving and why, for the user to confirm. */
export interface StaleCandidate {
  id: string;
  title: string;
  reason: string;
}

/**
 * Plans worth archiving: finished ones, and ones without news for
 * [`STALE_AFTER_MS`]. Never one with a running step, something for the
 * user, or work ready to land, and never a kept plan. Subplans are archived with their plan, so a
 * plan counts only when each of its subplans would too.
 */
export function staleCandidates(nodes: readonly PlanNode[], facts: (runId: string) => StaleFacts | undefined, now: number): StaleCandidate[] {
  const why = (run: RunSummary): string | null => {
    const fact = facts(run.id);
    if (!fact || run.archived || run.kept || fact.needs > 0 || fact.land === 'ready' || fact.status === 'running') return null;
    if (fact.status === 'done') return fact.land === 'landed' ? 'done and landed' : 'done';
    if (fact.lastAt === undefined || now - fact.lastAt < STALE_AFTER_MS) return null;
    const days = Math.floor((now - fact.lastAt) / (24 * 60 * 60 * 1000));
    return `${fact.status === 'paused' ? 'paused, ' : ''}no activity for ${days} days`;
  };
  const out: StaleCandidate[] = [];
  for (const node of nodes) {
    const reason = why(node.run);
    if (reason && node.children.every((child) => child.archived || why(child) !== null)) {
      out.push({ id: node.run.id, title: node.run.title, reason });
    }
  }
  return out;
}

/** Waiting items (keys) the user has not seen: all of them for a plan never opened. */
export function unseenWaiting(mark: SeenMark | undefined, waiting: readonly string[]): string[] {
  return waiting.filter((key) => !mark?.waiting.includes(key));
}

/**
 * The "new" dot: something happened since the user last opened it (or, never
 * opened, since marks started), or an agent waits with something it did not
 * show then.
 */
export function isUnread(seen: SeenMarks, id: string, latestAt: number | undefined, waiting: readonly string[]): boolean {
  const mark = seen.marks[id];
  if (latestAt !== undefined && latestAt > (mark?.at ?? seen.baseline)) return true;
  return !!mark && unseenWaiting(mark, waiting).length > 0;
}

/** Marks kept at most; the oldest go first. */
export const SEEN_MAX = 400;

/** The marks with `id` seen now, the oldest dropped past SEEN_MAX. */
export function markSeen(seen: SeenMarks, id: string, at: number, waiting: readonly string[]): SeenMarks {
  const marks = { ...seen.marks, [id]: { at, waiting: [...waiting] } };
  const ids = Object.keys(marks);
  if (ids.length > SEEN_MAX) {
    for (const old of ids.sort((a, b) => marks[a].at - marks[b].at).slice(0, ids.length - SEEN_MAX)) delete marks[old];
  }
  return { baseline: seen.baseline, marks };
}

/* ------------------------------------------------------------------ */
/* Needs you                                                           */
/* ------------------------------------------------------------------ */

export type StripReason = 'needs' | 'replied' | 'land';

export interface StripCard {
  /** Plan, session or role run id. */
  id: string;
  kind: 'plan' | 'session' | 'role';
  reason: StripReason;
  /** The need the card shows: the most urgent counted one, or the unread reply. */
  need?: NeedItem;
  /** Counted needs (as the badges count). */
  count: number;
  urgency?: BriefUrgency;
}

const NEED_KIND_URGENCY: Record<NeedKind, BriefUrgency> = { question: 'blocking', blocked: 'blocking', attention: 'soon', approval: 'soon', failed: 'soon', replied: 'fyi' };
const urgencyOf = (item: NeedItem): BriefUrgency => item.urgency ?? NEED_KIND_URGENCY[item.kind];

/**
 * The "Needs you" cards: one per plan or session with counted needs (most
 * urgent first, then as `items` order them), then ones whose agent replied
 * since the user last looked, then plans ready to land (in sidebar order).
 * Items of no plan or session (daemon-wide) stay in the drawer.
 */
export function needsStrip(input: {
  /** Every need, most urgent first (needItemsFor). */
  items: readonly NeedItem[];
  sessionIds: ReadonlySet<string>;
  /** Roles' run IDs (ADR-008): their cards share the list with plan cards, ordered by urgency like them. */
  roleIds?: ReadonlySet<string>;
  /** Whether a plan's or session's reply is news to the user. */
  replyUnread: (item: NeedItem) => boolean;
  /** Plans ready to land, in sidebar order. */
  readyToLand: readonly string[];
}): StripCard[] {
  const counted = new Map<string, { top: NeedItem; count: number; urgency: BriefUrgency; first: number }>();
  const replies = new Map<string, NeedItem>();
  input.items.forEach((item, index) => {
    if (!item.runId) return;
    if (countsAsNeed(item)) {
      const urgency = urgencyOf(item);
      const entry = counted.get(item.runId);
      if (!entry) counted.set(item.runId, { top: item, count: 1, urgency, first: index });
      else {
        entry.count += 1;
        if (URGENCY_RANK[urgency] < URGENCY_RANK[entry.urgency]) Object.assign(entry, { top: item, urgency });
      }
    } else if (item.kind === 'replied' && !replies.has(item.runId) && input.replyUnread(item)) {
      replies.set(item.runId, item);
    }
  });
  const kindOf = (id: string): StripCard['kind'] => (input.sessionIds.has(id) ? 'session' : input.roleIds?.has(id) ? 'role' : 'plan');
  const cards: StripCard[] = [...counted]
    .sort(([, a], [, b]) => URGENCY_RANK[a.urgency] - URGENCY_RANK[b.urgency] || a.first - b.first)
    .map(([id, entry]) => ({ id, kind: kindOf(id), reason: 'needs', need: entry.top, count: entry.count, urgency: entry.urgency }));
  for (const [id, item] of replies) if (!counted.has(id)) cards.push({ id, kind: kindOf(id), reason: 'replied', need: item, count: 0, urgency: 'fyi' });
  for (const id of input.readyToLand) if (!cards.some((card) => card.id === id)) cards.push({ id, kind: 'plan', reason: 'land', count: 0 });
  return cards;
}

/** The order shown while the Overview stays open: the one taken when it opened, newcomers at the end, leavers dropped. */
export function keepOrder(frozen: readonly string[] | null, current: readonly string[]): string[] {
  if (!frozen) return [...current];
  const live = new Set(current);
  const kept = frozen.filter((id) => live.has(id));
  const had = new Set(kept);
  return [...kept, ...current.filter((id) => !had.has(id))];
}

const NEED_LABEL: Record<NeedKind, string> = { attention: 'Needs you', question: 'Question', approval: 'Approve', blocked: 'Blocked', failed: 'Failed', replied: 'Replied' };

/**
 * What a card says about its need: a kind label and one line. A journaled
 * brief reads its own title; a waiting agent its words (TL;DR or excerpt); a
 * failed or blocked step its title and why.
 */
export function needHeadline(item: NeedItem, brief?: { title: string; source?: string | null }): { label: string; text: string } {
  const label = NEED_LABEL[item.kind];
  if (brief && brief.source !== 'attention' && brief.title) return { label, text: brief.title };
  if ((item.kind === 'failed' || item.kind === 'blocked') && item.detail) return { label, text: `${item.title}: ${oneLine(item.detail)}` };
  return { label, text: oneLine(item.detail) || item.title };
}
