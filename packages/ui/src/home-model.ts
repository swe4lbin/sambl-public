/**
 * home-model: pure derivations shared by the Overview cards and the needs-you
 * drawer. What needs the human comes from plan-status (needsYouItems); this
 * module gathers it across plans and sessions, and reads a plan's current
 * step and last sign of life.
 */
import type { Stage } from './pipeline-model';
import { waitingExcerpt } from './attention-model';
import { countsAsNeed, needsYouItems, parseTime, type NeedAttempt, type NeedItem, type NeedKind, type NeedMessage } from './plan-status';
import { itemsOfRun } from './selectors';
import { URGENCY_RANK, briefCreatedAt, briefForAttention, isOpenForUser, type Brief, type BriefUrgency } from './briefs-model';

export { parseTime };


/** Compact "2m ago" age; clock skew into the future reads as just now. */
export function relativeTime(at: number, now: number): string {
  const seconds = Math.max(0, Math.floor((now - at) / 1000));
  if (seconds < 10) return 'just now';
  if (seconds < 60) return `${seconds}s ago`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours}h ago`;
  return `${Math.floor(hours / 24)}d ago`;
}

/** Questions and daemon items first, then blocked, failed and proposed steps. */
const NEED_ORDER: Record<NeedKind, number> = { attention: 0, question: 0, blocked: 1, failed: 2, approval: 3, replied: 4 };

export interface HomeNeedsInput {
  /** Plans Home shows (active workspaces, not archived). */
  plans: readonly { id: string }[];
  stagesFor: (runId: string) => readonly Pick<Stage, 'id' | 'title' | 'status' | 'accepted'>[];
  attention: readonly { id: string; label: string; runId?: string; kind?: string; waiting?: string; stageId?: string; agentId?: string }[];
  messages: readonly NeedMessage[];
  attempts: readonly NeedAttempt[];
  /** Open sessions: their agents' waiting items show too (a question counts, a reply only shows). */
  sessions?: readonly { id: string; title: string }[];
  /** Briefs: linked to the items they answer, open journaled briefs as items of their own. */
  briefs?: readonly Brief[];
  /** Roles (ADR-008), by their synthetic run ID: their open briefs and items show like a plan's, named after the role. */
  roles?: readonly { runId: string; name: string }[];
}

/**
 * Everything that needs the human across plans: each plan's items plus daemon
 * items that belong to no plan. Items of hidden plans stay out. Most urgent
 * kind first, newest first within a kind.
 */
export function homeNeeds(input: HomeNeedsInput): NeedItem[] {
  const ids = new Set(input.plans.map((plan) => plan.id));
  const briefs = input.briefs ?? [];
  const context = { messages: input.messages, attempts: input.attempts, briefs };
  const items: NeedItem[] = input.attention
    .filter((item) => !item.runId)
    .map((item) => {
      const brief = briefForAttention(briefs, item.id);
      return { key: `attention:${item.id}`, kind: 'attention', title: item.label, attentionId: item.id, ...(brief ? { briefId: brief.id, urgency: brief.urgency } : {}) };
    });
  for (const plan of input.plans) items.push(...needsYouItems(input.stagesFor(plan.id), input.attention, plan.id, context));
  for (const session of input.sessions ?? []) {
    ids.add(session.id);
    for (const item of input.attention) {
      if (item.runId !== session.id || item.kind !== 'waiting') continue;
      const brief = briefForAttention(briefs, item.id);
      items.push({
        key: `waiting:${item.id}`, kind: item.waiting === 'replied' ? 'replied' : 'question', runId: session.id,
        title: session.title, detail: waitingExcerpt(item.label) || undefined, from: item.agentId, attentionId: item.id,
        ...(brief ? { briefId: brief.id, urgency: brief.urgency } : {}),
      });
    }
    // A session's own journaled briefs (`sambl brief ask` from its agent).
    for (const brief of briefs) {
      if (brief.run_id !== session.id || brief.source === 'attention' || !isOpenForUser(brief) || items.some((item) => item.briefId === brief.id)) continue;
      items.push({ key: `brief:${brief.id}`, kind: 'question', runId: session.id, title: brief.title, from: brief.from, at: briefCreatedAt(brief), briefId: brief.id, urgency: brief.urgency });
    }
  }
  for (const role of input.roles ?? []) {
    ids.add(role.runId);
    for (const item of input.attention) {
      if (item.runId !== role.runId) continue;
      const brief = briefForAttention(briefs, item.id);
      items.push({ key: `attention:${item.id}`, kind: 'attention', runId: role.runId, title: item.label, attentionId: item.id, ...(brief ? { briefId: brief.id, urgency: brief.urgency } : {}) });
    }
    for (const brief of briefs) {
      if (brief.run_id !== role.runId || brief.source === 'attention' || !isOpenForUser(brief) || items.some((item) => item.briefId === brief.id)) continue;
      items.push({ key: `brief:${brief.id}`, kind: 'question', runId: role.runId, title: brief.title, from: role.name, at: briefCreatedAt(brief), briefId: brief.id, urgency: brief.urgency });
    }
  }
  return items
    .filter((item) => !item.runId || ids.has(item.runId))
    .map((item, index) => ({ item, index }))
    .sort((a, b) => NEED_ORDER[a.item.kind] - NEED_ORDER[b.item.kind]
      || (b.item.at ?? -Infinity) - (a.item.at ?? -Infinity)
      || a.index - b.index)
    .map(({ item }) => item);
}

/** How soon a need without a brief needs the user: a waiting worker blocks, a reply is only news. */
const KIND_URGENCY: Record<NeedKind, BriefUrgency> = { question: 'blocking', blocked: 'blocking', attention: 'soon', approval: 'soon', failed: 'soon', replied: 'fyi' };

/** A need's urgency: its brief's, else by its kind. */
export function needUrgency(item: Pick<NeedItem, 'kind' | 'urgency'>): BriefUrgency {
  return item.urgency ?? KIND_URGENCY[item.kind];
}

/** One plan's (or session's) counted needs: how many, how many per urgency, and the most urgent. */
export interface NeedTally { count: number; urgency: BriefUrgency; byUrgency: Record<BriefUrgency, number> }

/**
 * Counted needs (countsAsNeed) per run, for the badges on Overview cards
 * (mergeTallies sums a plan with its subplans).
 */
export function needsByRun(items: readonly NeedItem[]): Map<string, NeedTally> {
  const tallies = new Map<string, NeedTally>();
  for (const item of items) {
    if (!item.runId || !countsAsNeed(item)) continue;
    const urgency = needUrgency(item);
    const tally = tallies.get(item.runId) ?? { count: 0, urgency, byUrgency: { blocking: 0, soon: 0, fyi: 0 } };
    tally.count += 1;
    tally.byUrgency[urgency] += 1;
    if (URGENCY_RANK[urgency] < URGENCY_RANK[tally.urgency]) tally.urgency = urgency;
    tallies.set(item.runId, tally);
  }
  return tallies;
}

/** Several tallies as one (a plan card with its subplans). */
export function mergeTallies(tallies: readonly (NeedTally | undefined)[]): NeedTally | undefined {
  let merged: NeedTally | undefined;
  for (const tally of tallies) {
    if (!tally) continue;
    if (!merged) { merged = { count: tally.count, urgency: tally.urgency, byUrgency: { ...tally.byUrgency } }; continue; }
    merged.count += tally.count;
    for (const urgency of ['blocking', 'soon', 'fyi'] as const) merged.byUrgency[urgency] += tally.byUrgency[urgency];
    if (URGENCY_RANK[tally.urgency] < URGENCY_RANK[merged.urgency]) merged.urgency = tally.urgency;
  }
  return merged;
}

/** "3 need you: 1 blocking, 2 soon". FYIs never count (countsAsNeed), so never read as needing you. */
export function tallyLabel(tally: NeedTally): string {
  const parts = (['blocking', 'soon'] as const).filter((urgency) => tally.byUrgency[urgency]).map((urgency) => `${tally.byUrgency[urgency]} ${urgency}`);
  return `${tally.count} need${tally.count === 1 ? 's' : ''} you${parts.length ? `: ${parts.join(', ')}` : ''}`;
}

export interface CurrentStep {
  title: string;
  done: number;
  total: number;
  /** Other steps running beside it in a parallel group. */
  others: number;
}

/** The plan's first running step, with its own work-item progress. */
export function currentStep(stages: readonly Pick<Stage, 'title' | 'status' | 'done' | 'total'>[]): CurrentStep | undefined {
  const running = stages.filter((stage) => stage.status === 'running');
  const first = running[0];
  return first && { title: first.title, done: first.done, total: first.total, others: running.length - 1 };
}

/** The newest sign of life in a plan: a message, an attempt start, heartbeat or finish. */
export function lastActivityAt(runId: string, messages: readonly NeedMessage[], attempts: readonly NeedAttempt[]): number | undefined {
  let latest: number | undefined;
  const see = (value: string | null | undefined) => {
    const at = parseTime(value);
    if (at !== undefined && (latest === undefined || at > latest)) latest = at;
  };
  for (const message of itemsOfRun(messages, runId)) see(message.created_at);
  for (const attempt of itemsOfRun(attempts, runId)) {
    see(attempt.started_at);
    see(attempt.heartbeat_at);
    see(attempt.finished_at);
  }
  return latest;
}
