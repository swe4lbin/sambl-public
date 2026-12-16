/**
 * plan-status: the one derivation of a plan's status and progress. Sidebar
 * rows, Home cards, the Plan view header and the palette all read it, so
 * they can never disagree. Progress counts steps (stages), never work items,
 * and only approved steps; proposed steps count as "needs approval".
 *
 * The daemon's run status is not an input: it only ever reports "running".
 */
import type { Stage } from './pipeline-model';
import { unreleasedWaits, type RunSummary } from './runs-model';
import { itemsOfRun } from './selectors';
import { briefCreatedAt, briefForAttention, isOpenForUser, type Brief, type BriefUrgency } from './briefs-model';
import { waitingExcerpt } from './attention-model';

const NO_ATTEMPTS: readonly NeedAttempt[] = [];

export type PlanStatus = 'running' | 'needs-approval' | 'blocked' | 'failed' | 'paused' | 'waiting' | 'done' | 'ready';

export interface PlanStatusSummary {
  status: PlanStatus;
  /** Approved steps that are done (skipped counts as done). */
  done: number;
  /** Approved steps. */
  total: number;
  /** done / total, rounded; 0 when there are no approved steps. */
  percent: number;
  running: number;
  /** Proposed steps waiting for the human to approve them. */
  needsApproval: number;
  failed: number;
  blocked: number;
  /** The plan is paused: nothing new starts. Its status reads "paused" unless something needs the human. */
  paused: boolean;
  /** The plan waits for a sibling plan: none of its steps start until the wait is released. */
  waiting: boolean;
}

export const PLAN_STATUS_LABEL: Record<PlanStatus, string> = {
  running: 'Running',
  'needs-approval': 'Needs approval',
  blocked: 'Blocked',
  failed: 'Failed',
  paused: 'Paused',
  waiting: 'Waiting',
  done: 'Done',
  ready: 'Ready',
};

/**
 * Precedence, most urgent first: failed, blocked, needs approval, paused,
 * running, waiting, done, ready. A paused plan still reads failed, blocked or
 * needs approval while those exist, so nothing that needs the human is
 * hidden. A plan with an unreleased wait for a sibling plan reads waiting
 * until it is finished. An empty plan, or one whose approved steps are all
 * queued, is ready.
 */
export function planStatus(stages: readonly Pick<Stage, 'status' | 'accepted'>[], plan: { paused?: boolean; waiting?: boolean } = {}): PlanStatusSummary {
  const approved = stages.filter((stage) => stage.accepted);
  const count = (...statuses: Stage['status'][]) => approved.filter((stage) => statuses.includes(stage.status)).length;
  const done = count('done', 'skipped');
  const total = approved.length;
  const running = count('running');
  const failed = count('failed');
  const blocked = count('blocked');
  const needsApproval = stages.length - total;
  const paused = !!plan.paused;
  const finished = total > 0 && done === total;
  const waiting = !!plan.waiting && !finished;
  const status: PlanStatus = failed ? 'failed'
    : blocked ? 'blocked'
    : needsApproval ? 'needs-approval'
    : paused ? 'paused'
    : running ? 'running'
    : waiting ? 'waiting'
    : finished ? 'done'
    : 'ready';
  return { status, done, total, percent: total ? Math.round((done / total) * 100) : 0, running, needsApproval, failed, blocked, paused, waiting };
}

/** A parent plan's status over its own steps and those of its subplans that are not archived. */
export interface GroupStatusSummary extends PlanStatusSummary {
  /** Subplans counted. */
  children: number;
  /** Subplans by their own status. */
  childStatuses: Partial<Record<PlanStatus, number>>;
}

const finishedMember = (member: PlanStatusSummary) => member.total > 0 && member.done === member.total && member.running === 0;

/**
 * The combined status of a parent and its subplans (the caller leaves
 * archived subplans out). Progress is step-weighted: done and total are
 * sums, so a subplan with 10 steps weighs more than one with 2. Precedence,
 * most urgent first: failed, blocked, needs approval (any member), paused
 * (every unfinished member), running (any member), waiting (an unfinished
 * member waits), done (every member with steps finished), ready. A parent
 * without steps of its own only groups. Mirrors `sambl plan list`.
 */
export function groupStatus(own: PlanStatusSummary, children: readonly PlanStatusSummary[]): GroupStatusSummary {
  const members = [own, ...children];
  const sum = (key: 'done' | 'total' | 'running' | 'needsApproval' | 'failed' | 'blocked') => members.reduce((n, member) => n + member[key], 0);
  const done = sum('done');
  const total = sum('total');
  const running = sum('running');
  const needsApproval = sum('needsApproval');
  const failed = sum('failed');
  const blocked = sum('blocked');
  const unfinished = members
    .filter((member) => member !== own || member.total > 0 || member.needsApproval > 0)
    .filter((member) => !finishedMember(member));
  const paused = unfinished.length > 0 && unfinished.every((member) => member.paused);
  const waiting = unfinished.some((member) => member.waiting);
  const status: PlanStatus = failed ? 'failed'
    : blocked ? 'blocked'
    : needsApproval ? 'needs-approval'
    : paused ? 'paused'
    : running ? 'running'
    : waiting ? 'waiting'
    : total > 0 && members.every((member) => member.total === 0 || finishedMember(member)) ? 'done'
    : 'ready';
  const childStatuses: Partial<Record<PlanStatus, number>> = {};
  for (const child of children) childStatuses[child.status] = (childStatuses[child.status] ?? 0) + 1;
  return {
    status, done, total, percent: total ? Math.round((done / total) * 100) : 0, running, needsApproval, failed, blocked, paused, waiting,
    children: children.length, childStatuses,
  };
}

const BREAKDOWN_ORDER: PlanStatus[] = ['failed', 'blocked', 'needs-approval', 'paused', 'running', 'waiting', 'ready', 'done'];

/** "3 subplans · 1 running · 1 waiting · 1 done": a group's subplans by status. */
export function groupBreakdown(group: Pick<GroupStatusSummary, 'children' | 'childStatuses'>): string {
  const parts = BREAKDOWN_ORDER
    .filter((status) => group.childStatuses[status])
    .map((status) => `${group.childStatuses[status]} ${PLAN_STATUS_LABEL[status].toLowerCase()}`);
  return [`${group.children} subplan${group.children === 1 ? '' : 's'}`, ...parts].join(' · ');
}

type WaitRun = Pick<RunSummary, 'waits'>;
type TitledRun = Pick<RunSummary, 'id' | 'title'>;

/** The sibling plans a plan still waits for, in wait order; an unknown plan by its id. */
function waitTargets(run: WaitRun, runs: readonly TitledRun[]): { title: string; until: 'done' | 'landed' }[] {
  return unreleasedWaits(run).map((wait) => ({
    title: runs.find((candidate) => candidate.id === wait.run_id)?.title ?? wait.run_id,
    until: wait.until ?? 'done',
  }));
}

const joinAnd = (parts: string[]) => parts.length <= 1 ? parts.join('') : `${parts.slice(0, -1).join(', ')} and ${parts.at(-1)}`;

/** "Waiting for A", "Waiting for A and B"; null when no wait holds. */
export function waitLabel(run: WaitRun, runs: readonly TitledRun[]): string | null {
  const targets = waitTargets(run, runs);
  return targets.length ? `Waiting for ${joinAnd(targets.map((target) => target.title))}` : null;
}

/** Why a plan waits: `Its steps start when "A" finishes and "B" lands.`; null when no wait holds. */
export function waitReason(run: WaitRun, runs: readonly TitledRun[]): string | null {
  const targets = waitTargets(run, runs);
  if (!targets.length) return null;
  return `Its steps start when ${joinAnd(targets.map((target) => `"${target.title}" ${target.until === 'landed' ? 'lands' : 'finishes'}`))}.`;
}

/** Daemon timestamps are epoch-millisecond strings; demo data uses ISO. Missing or malformed values give undefined. */
export function parseTime(value: string | null | undefined): number | undefined {
  if (!value) return undefined;
  const at = /^\d+$/.test(value.trim()) ? Number(value) : Date.parse(value);
  return Number.isFinite(at) ? at : undefined;
}

type NeedStage = Pick<Stage, 'status' | 'accepted'> & { id?: string; title?: string };
type NeedAttention = { id?: string; label?: string; runId?: string; kind?: string; waiting?: string; stageId?: string; agentId?: string; withOrchestrator?: boolean };

/** Attention kind of an agent waiting for a reply (attention-model WAITING). */
const WAITING_ATTENTION = 'waiting';

/** The daemon keeps a worker's open question as the attention item "question-<attempt id>". */
const QUESTION_ATTENTION = 'question-';

/** The attempt whose open question an attention item is, or undefined for any other item. */
export function questionAttemptId(item: NeedAttention): string | undefined {
  return item.id?.startsWith(QUESTION_ATTENTION) ? item.id.slice(QUESTION_ATTENTION.length) || undefined : undefined;
}

/**
 * `message_type` of an agent's reply to the user, journaled by the daemon at
 * its turn end (docs/daemon-ops.md, "Agent replies as chat lines"). The phone
 * chat shows these; desktop message lists leave them out, since the agent's
 * terminal shows the reply already and they would flood the list.
 */
export const AGENT_REPLY = 'agent_reply';

/** Messages for a desktop list: without agent replies (`AGENT_REPLY`). */
export function deskMessages<T extends { message_type: string }>(messages: readonly T[]): T[] {
  return messages.filter((message) => message.message_type !== AGENT_REPLY);
}

export interface NeedMessage {
  id: string;
  run_id: string;
  from: string;
  to: string;
  message_type: string;
  subject: string;
  body: string;
  created_at: string;
  stage_id?: string | null;
  attempt_id?: string | null;
  /** Set by daemons that track questions: the question is open exactly while this attention item is. */
  attention_id?: string | null;
}

export interface NeedAttempt {
  id: string;
  run_id: string;
  stage_id: string;
  status: string;
  agent_id?: string | null;
  exit_reason?: string | null;
  heartbeat_at?: string | null;
  started_at?: string | null;
  finished_at?: string | null;
}

/** Messages and attempts, when the caller has them: worker questions and step reasons come from these. */
export interface NeedContext {
  messages?: readonly NeedMessage[];
  attempts?: readonly NeedAttempt[];
  /** Briefs: linked to the items they answer, and open journaled briefs of their own. */
  briefs?: readonly Brief[];
}

/** "replied" is an agent that finished its turn without a question: it shows, but never counts toward "needs you". */
export type NeedKind = 'attention' | 'question' | 'approval' | 'blocked' | 'failed' | 'replied';

/**
 * Whether a need counts toward "N need you": everything but an update, which
 * is a plain reply or an FYI (a stage's "is done" report, a daemon notice).
 * Updates still show (the drawer's Updates section) but never count, color
 * or word anything as needing the user. Every counting surface reads this.
 */
export function countsAsNeed(item: Pick<NeedItem, 'kind' | 'urgency'>): boolean {
  return item.kind !== 'replied' && item.urgency !== 'fyi';
}

/** An update: shown quietly, never counted (the inverse of countsAsNeed). */
export function isUpdate(item: Pick<NeedItem, 'kind' | 'urgency'>): boolean {
  return !countsAsNeed(item);
}

/** One thing that needs the human. Items about the same step share a key and count once. */
export interface NeedItem {
  key: string;
  kind: NeedKind;
  runId?: string;
  stageId?: string;
  /** Step title, or the attention label. */
  title: string;
  /** Why: the failure or block reason, or the worker's question. */
  detail?: string;
  /** Sender of a question. */
  from?: string;
  at?: number;
  attentionId?: string;
  messageId?: string;
  /** The brief that answers it in place (BriefCard). */
  briefId?: string;
  /** The brief's urgency, when it has one. */
  urgency?: BriefUrgency;
}

const ACTIVE_ATTEMPT = new Set(['created', 'running']);
const NO_BRIEFS: readonly Brief[] = [];
const DETAIL_MAX = 240;

export function firstLine(text: string | null | undefined, max = DETAIL_MAX): string {
  return (text ?? '').split('\n').map((line) => line.trim()).find(Boolean)?.slice(0, max) ?? '';
}

/**
 * Worker questions that are still open, judged from messages: the fallback for
 * questions the daemon does not track (older daemons, and questions asked
 * before it did). A tracked question (it has an attention_id) is left to its
 * attention item. Messages have no answered state, so a question is open while
 * its attempt is created or running and no later message has gone to the
 * worker who asked. An answer typed straight into the worker's terminal is not
 * a message, so such a question stays open until the attempt ends. Only the
 * newest open question per attempt is kept.
 */
export function openQuestions(messages: readonly NeedMessage[], attempts: readonly NeedAttempt[], runId?: string): NeedMessage[] {
  const attemptById = new Map(attempts.map((attempt) => [attempt.id, attempt] as const));
  const inRun = runId === undefined ? messages : itemsOfRun(messages, runId);
  const open = new Map<string, NeedMessage>();
  for (const question of inRun) {
    if (question.message_type !== 'question' || !question.attempt_id || question.attention_id) continue;
    const attempt = attemptById.get(question.attempt_id);
    if (!attempt || !ACTIVE_ATTEMPT.has(attempt.status)) continue;
    const askedAt = parseTime(question.created_at) ?? -Infinity;
    const answered = inRun.some((reply) => reply !== question && reply.run_id === question.run_id && reply.to === question.from
      && (parseTime(reply.created_at) ?? -Infinity) >= askedAt);
    if (answered) continue;
    const previous = open.get(attempt.id);
    if (!previous || (parseTime(previous.created_at) ?? -Infinity) <= askedAt) open.set(attempt.id, question);
  }
  return [...open.values()];
}

const ID_CHAR = /[\w-]/;

/** Index of the first whole-id mention of `id` in `label`, or -1. */
function mentionAt(label: string, id: string): number {
  for (let at = label.indexOf(id); at >= 0; at = label.indexOf(id, at + 1)) {
    const before = label[at - 1];
    const after = label[at + id.length];
    if (!(before && ID_CHAR.test(before)) && !(after && ID_CHAR.test(after))) return at;
  }
  return -1;
}

/**
 * What needs the human in one plan: its daemon attention items, open worker
 * questions, and its proposed, blocked and failed steps. Items about the same
 * step count once (an attention item names its step through the worker's
 * agent id); the more specific item wins: attention, then question, then the
 * step itself. Open questions are the daemon's question attention items, which
 * clear when the worker is answered by message or in its terminal; questions
 * the daemon does not track fall back to openQuestions.
 */
export function needsYouItems(stages: readonly NeedStage[], attention: readonly NeedAttention[], runId: string, context: NeedContext = {}): NeedItem[] {
  const attempts = itemsOfRun(context.attempts ?? NO_ATTEMPTS, runId);
  const stageKey = (stageId: string) => `stage:${runId}:${stageId}`;
  const items = new Map<string, NeedItem>();
  const add = (item: NeedItem) => { if (!items.has(item.key)) items.set(item.key, item); };
  const addQuestion = (fallbackKey: string, stageId: string | null | undefined, subject: string | undefined, rest: Pick<NeedItem, 'detail' | 'from' | 'at' | 'messageId' | 'attentionId'>) => add({
    key: stageId ? stageKey(stageId) : fallbackKey,
    kind: 'question', runId, stageId: stageId || undefined,
    title: stages.find((stage) => stage.id === stageId)?.title ?? (firstLine(subject) || 'Worker question'),
    ...rest,
  });

  const briefs = context.briefs ?? NO_BRIEFS;
  const linked = new Set<string>();
  const briefOf = (attentionId: string | undefined): Pick<NeedItem, 'briefId' | 'urgency'> => {
    const brief = attentionId ? briefForAttention(briefs, attentionId) : undefined;
    if (!brief) return {};
    linked.add(brief.id);
    return { briefId: brief.id, urgency: brief.urgency };
  };

  const questions: NeedAttention[] = [];
  const waiting: NeedAttention[] = [];
  attention.forEach((item, index) => {
    // With the orchestrator until it escalates it (or the escalation time passes).
    if (item.runId !== runId || item.withOrchestrator) return;
    if (questionAttemptId(item)) {
      questions.push(item);
      return;
    }
    if (item.kind === WAITING_ATTENTION) {
      waiting.push(item);
      return;
    }
    const label = item.label ?? '';
    // The worker named first ("agent-3 wants x, held by agent-5"), matched as a whole id so "agent-1" is not "agent-12".
    const owner = attempts
      .filter((attempt) => ACTIVE_ATTEMPT.has(attempt.status) && !!attempt.agent_id)
      .map((attempt) => ({ attempt, at: mentionAt(label, attempt.agent_id!) }))
      .filter(({ at }) => at >= 0)
      .sort((a, b) => a.at - b.at)[0]?.attempt;
    const brief = briefOf(item.id);
    // An FYI does not take its step's key: it must not hide the step's own need (failed, blocked).
    add({
      key: owner && brief.urgency !== 'fyi' ? stageKey(owner.stage_id) : `attention:${item.id ?? index}`,
      kind: 'attention', runId, stageId: owner?.stage_id, title: label || 'Needs attention', attentionId: item.id, ...brief,
    });
  });
  for (const item of questions) {
    const attempt = attempts.find((candidate) => candidate.id === questionAttemptId(item));
    // The message that asked it, for who asked and when.
    const asked = context.messages?.findLast((message) => message.attention_id === item.id);
    addQuestion(`question:${item.id}`, asked?.stage_id || attempt?.stage_id, asked?.subject, {
      detail: firstLine(item.label) || firstLine(asked?.body) || firstLine(asked?.subject),
      from: asked?.from || attempt?.agent_id || undefined, at: parseTime(asked?.created_at), messageId: asked?.id, attentionId: item.id, ...briefOf(item.id),
    });
  }
  // An agent that finished its turn: a question counts like a worker's, keyed by its step for workers; a reply only shows.
  for (const item of waiting) {
    const replied = item.waiting === 'replied';
    const stageId = item.stageId || undefined;
    add({
      key: stageId && !replied ? stageKey(stageId) : `waiting:${item.id}`,
      kind: replied ? 'replied' : 'question', runId, stageId,
      title: stageId ? `Worker of ${stages.find((stage) => stage.id === stageId)?.title ?? 'a step'}` : 'Orchestrator',
      detail: waitingExcerpt(item.label) || undefined, from: item.agentId, attentionId: item.id, ...briefOf(item.id),
    });
  }
  // Journaled briefs no attention item stands for (`sambl brief ask`): answered in place, keyed by their
  // step so the step's own need (blocked, failed) counts once; a second brief of the step counts on its own.
  // An FYI (a done report) keeps its own key, so the step's need still shows and counts beside it.
  for (const brief of briefs) {
    if (brief.run_id !== runId || brief.source === 'attention' || linked.has(brief.id) || !isOpenForUser(brief)) continue;
    const stageId = brief.stage_id || undefined;
    add({
      key: stageId && brief.urgency !== 'fyi' && !items.has(stageKey(stageId)) ? stageKey(stageId) : `brief:${brief.id}`, kind: 'question', runId, stageId,
      title: brief.title, from: brief.from, at: briefCreatedAt(brief), briefId: brief.id, urgency: brief.urgency,
    });
  }
  for (const question of openQuestions(context.messages ?? [], attempts, runId)) {
    const stageId = question.stage_id || attempts.find((attempt) => attempt.id === question.attempt_id)?.stage_id;
    addQuestion(`question:${question.id}`, stageId, question.subject, {
      detail: firstLine(question.body) || firstLine(question.subject),
      from: question.from || undefined, at: parseTime(question.created_at), messageId: question.id,
    });
  }
  stages.forEach((stage, index) => {
    const kind: NeedKind | null = !stage.accepted && stage.status === 'queued' ? 'approval'
      : stage.status === 'blocked' ? 'blocked'
      : stage.status === 'failed' ? 'failed'
      : null;
    if (!kind) return;
    // A cancelled attempt was stopped by a pause, not a failure: its reason is not the step's.
    const attempt = kind === 'approval' ? undefined : attempts.findLast((candidate) => candidate.stage_id === stage.id && candidate.status !== 'cancelled');
    add({
      key: stageKey(stage.id ?? String(index)), kind, runId, stageId: stage.id, title: stage.title ?? `Step ${index + 1}`,
      detail: firstLine(attempt?.exit_reason) || undefined,
      at: attempt ? parseTime(attempt.finished_at) ?? parseTime(attempt.heartbeat_at) ?? parseTime(attempt.started_at) : undefined,
    });
  });
  return [...items.values()];
}

/**
 * How many things need the human in a plan (see needsYouItems). Every
 * "N need you" count reads this, so a plan that "Needs approval" or is
 * "Blocked" never reads "0 need you". Updates (an agent's plain reply, an
 * FYI) show among the items but do not count (countsAsNeed).
 */
export function needsYouCount(stages: readonly NeedStage[], attention: readonly NeedAttention[], runId: string, context?: NeedContext): number {
  return needsYouItems(stages, attention, runId, context).filter(countsAsNeed).length;
}

/**
 * A plan counts as running while any step runs, even if another step failed or
 * is blocked. A paused plan never counts, even while a step finishes.
 */
export function hasRunningStep(summary: Pick<PlanStatusSummary, 'running'> & { paused?: boolean }): boolean {
  return !summary.paused && summary.running > 0;
}

/** Tooltip on Start/Retry while the plan is paused. */
export const PAUSED_START_HINT = 'The plan is paused. Resume it to start steps.';

/** Step row label for a queued step whose worker a pause stopped. */
export const INTERRUPTED_LABEL = 'Interrupted, will resume';

/**
 * A queued step whose latest attempt was cancelled (its worker was stopped by
 * a pause). It starts again, from the kept checkout, once the plan resumes.
 */
export function stageInterrupted(stage: Pick<Stage, 'id' | 'status'>, attempts: readonly Pick<NeedAttempt, 'stage_id' | 'status'>[]): boolean {
  if (stage.status !== 'queued') return false;
  return attempts.findLast((attempt) => attempt.stage_id === stage.id)?.status === 'cancelled';
}

/** Workers "Pause now" would stop: launched attempts that are still active, as the daemon counts them. */
export function stoppableWorkers(attempts: readonly NeedAttempt[], runId: string): number {
  return attempts.filter((attempt) => attempt.run_id === runId && !!attempt.agent_id && ACTIVE_ATTEMPT.has(attempt.status)).length;
}

/**
 * The paused plan's one-line notice. Workers count as stopped when the pause
 * cancelled at least one attempt (at or after the pause); otherwise running
 * steps are left to finish.
 */
export function pausedNotice(plan: { pausedAt?: string | null }, attempts: readonly NeedAttempt[], runId: string): string {
  const since = parseTime(plan.pausedAt) ?? -Infinity;
  const stopped = attempts.some((attempt) => attempt.run_id === runId && attempt.status === 'cancelled'
    && (parseTime(attempt.finished_at) ?? Infinity) >= since);
  return stopped ? 'Paused, workers stopped.' : 'Paused. Running steps finish, nothing new starts.';
}

/** Orchestrator state for the Plan view. Demo mode reads "Not live": the footer is the one demo indicator. */
export function orchestratorStateLabel(state: { spawnError: boolean; live: boolean; demo: boolean; pending: boolean; sleeping?: boolean }): string {
  if (state.sleeping) return 'Sleeping';
  if (state.spawnError) return 'Failed';
  if (state.live) return 'Active';
  if (state.demo) return 'Not live';
  return state.pending ? 'Starting' : 'Unavailable';
}

/** "1 needs you", "3 need you". */
export function needsYouLabel(count: number): string {
  return `${count} need${count === 1 ? 's' : ''} you`;
}

/**
 * A plan's steps. The selected plan's live list is `stages` (demo edits land
 * there first); every other plan reads its snapshot list.
 */
export function stagesForRun<S>(state: { runId: string | null; stages: S[]; runStages: Readonly<Record<string, S[] | undefined>> }, runId: string): S[] {
  return runId === state.runId ? state.stages : state.runStages[runId] ?? NO_STAGES as S[];
}

const NO_STAGES: never[] = [];
