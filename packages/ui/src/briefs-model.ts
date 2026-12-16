/**
 * briefs-model: pure derivations for briefs, the one shape every "needs you"
 * request has (journaled briefs, and the daemon's attention items projected
 * as briefs with typed actions). The store keeps the snapshot's briefs plus
 * the answers in flight; everything the inbox and BriefCard show is derived
 * here: the brief as the user sees it (an answer in flight already counts),
 * open briefs per run, stage or agent, inbox order and
 * grouping, the History, quick replies, and the sandboxed html block's one
 * answer message.
 */
import type { Brief, BriefAnswer, BriefBlock, BriefUrgency } from './wire/snapshot';

/** Daemon timestamps are epoch-millisecond strings; demo data uses ISO (as plan-status parseTime). */
function parseTime(value: string | null | undefined): number | undefined {
  if (!value) return undefined;
  const at = /^\d+$/.test(value.trim()) ? Number(value) : Date.parse(value);
  return Number.isFinite(at) ? at : undefined;
}

export type { Brief, BriefAnswer, BriefBlock, BriefUrgency };

/** An answer (or a dismissal, `dismiss`) sent and not yet confirmed or refused by the daemon. */
export interface PendingAnswer { answer: BriefAnswer; at: number; dismiss?: boolean }

/** Most urgent first. */
export const URGENCY_RANK: Record<BriefUrgency, number> = { blocking: 0, soon: 1, fyi: 2 };
export const URGENCY_LABEL: Record<BriefUrgency, string> = { blocking: 'Blocking', soon: 'Soon', fyi: 'FYI' };

/**
 * The brief as the user sees it: an answer in flight already reads as
 * answered by you (rolled back if the daemon refuses it), and a local "at my
 * desk" mark (daemon items, which are not journaled) reads as needs_desk.
 */
export function effectiveBrief(brief: Brief, pending?: PendingAnswer, deskMarked = false): Brief {
  let shown = brief;
  if (pending && brief.status === 'open') {
    shown = pending.dismiss
      ? { ...shown, status: 'dismissed', dismissed_by: 'user', dismissed_by_id: null }
      : { ...shown, status: 'answered', answer: pending.answer, answered_by: 'user', answered_by_id: null };
  }
  if (deskMarked && !shown.needs_desk) shown = { ...shown, needs_desk: true };
  return shown;
}

/** Open briefs for the user: briefs for the orchestrator stay with it until escalated. */
export function isOpenForUser(brief: Pick<Brief, 'status' | 'to'>): boolean {
  return brief.status === 'open' && brief.to === 'user';
}

export interface BriefScope { runId?: string; stageId?: string; agentId?: string }

/** Open briefs for the user of one run, stage or asking agent (any that are given must match). */
export function openBriefsFor(briefs: readonly Brief[], scope: BriefScope): Brief[] {
  return briefs.filter((brief) => isOpenForUser(brief)
    && (scope.runId === undefined || brief.run_id === scope.runId)
    && (scope.stageId === undefined || brief.stage_id === scope.stageId)
    && (scope.agentId === undefined || brief.from === scope.agentId));
}

export const briefCreatedAt = (brief: Pick<Brief, 'created_at'>) => parseTime(brief.created_at);

/** Brief kind of a Claude Code permission prompt (sambl-wire BRIEF_KIND_PERMISSION) and its choices. */
export const PERMISSION_KIND = 'permission';
export const PERMISSION_CHOICES = { allow: 'allow', always: 'always', deny: 'deny' } as const;

export const isPermissionBrief = (brief: Pick<Brief, 'kind'>) => brief.kind === PERMISSION_KIND;

/**
 * Open briefs for the user asked from one terminal pane: the brief names the
 * pane, or its asking agent runs in it. A daemon item linked with another
 * open brief of the pane (a Claude Code dialog and its permission brief) shows
 * once, as that brief. In brief order (compareBriefs).
 */
export function paneBriefs(briefs: readonly Brief[], paneId: string, agents: readonly { id: string; pane_id: string }[]): Brief[] {
  const inPane = briefs.filter((brief) => isOpenForUser(brief)
    && (brief.pane_id === paneId || agents.some((agent) => agent.id === brief.from && agent.pane_id === paneId)));
  const ids = new Set(inPane.map((brief) => brief.id));
  return inPane
    .filter((brief) => !(brief.source === 'attention' && brief.linked && ids.has(brief.linked)))
    .map((brief, index) => ({ brief, index }))
    .sort((a, b) => compareBriefs(a.brief, b.brief) || a.index - b.index)
    .map(({ brief }) => brief);
}

/** The daemon keeps a worker's open question as the attention item "question-<attempt id>". */
const QUESTION_PREFIX = 'question-';

/**
 * The brief behind an attention item: the projected brief of the same id
 * (base branch, low disk, a waiting agent, ...), or for a worker question's
 * compatibility item the journaled question brief of its attempt.
 */
export function briefForAttention(briefs: readonly Brief[], attentionId: string): Brief | undefined {
  const projected = briefs.find((brief) => brief.id === attentionId);
  if (projected) return projected;
  if (!attentionId.startsWith(QUESTION_PREFIX)) return undefined;
  const attemptId = attentionId.slice(QUESTION_PREFIX.length);
  return briefs.findLast((brief) => brief.kind === 'question' && brief.attempt_id === attemptId && brief.status === 'open');
}

/**
 * Whether BriefCard answers this brief in place. Daemon items that are
 * answered through their typed actions, or with a reply typed into a waiting
 * agent, are; acknowledgement-only daemon items keep their own controls.
 */
export function answersInPlace(brief: Brief): boolean {
  if (brief.source !== 'attention') return true;
  return (brief.answer_spec === 'action' && !!brief.actions?.length) || brief.answer_spec === 'text';
}

/* ---------------------------------------------------------------- inbox */

/** One inbox row: a brief, or a need that has none (a proposed or failed step, a held lease). */
export interface InboxEntry<N = unknown> {
  key: string;
  runId?: string;
  urgency: BriefUrgency;
  at?: number;
  /** Marked "Wait until I'm at my desk": after the others of its urgency. */
  desk?: boolean;
  brief?: Brief;
  need?: N;
}

export interface InboxGroup<N = unknown> { runId: string | null; entries: InboxEntry<N>[] }

/** Newest first; a missing time sorts after every real one. */
export function newestFirst(a: number | undefined, b: number | undefined): number {
  if (a === b) return 0;
  if (a === undefined) return 1;
  if (b === undefined) return -1;
  return b - a;
}

/**
 * The one order of every brief list (Inbox, Needs you, a plan's or a pane's
 * briefs; the iPhone app's apps/mobile/src/inbox/order.ts agrees, and the
 * daemon's /app/inbox hands briefs out by urgency, then newest first): most
 * urgent first, briefs left for the desk after the rest of their urgency,
 * then the newest first; entries without a time come after. Ties are 0:
 * callers keep the given order (a stable sort).
 */
export function compareEntries(a: Pick<InboxEntry, 'urgency' | 'at' | 'desk'>, b: Pick<InboxEntry, 'urgency' | 'at' | 'desk'>): number {
  return URGENCY_RANK[a.urgency] - URGENCY_RANK[b.urgency]
    || Number(!!a.desk) - Number(!!b.desk)
    || newestFirst(a.at, b.at);
}

/** compareEntries for briefs, by their created_at. */
export function compareBriefs(a: Pick<Brief, 'urgency' | 'created_at' | 'needs_desk'>, b: Pick<Brief, 'urgency' | 'created_at' | 'needs_desk'>): number {
  return compareEntries({ urgency: a.urgency, at: briefCreatedAt(a), desk: !!a.needs_desk }, { urgency: b.urgency, at: briefCreatedAt(b), desk: !!b.needs_desk });
}

/**
 * Inbox entries grouped by top-level plan (`parentOf` maps a subplan to its
 * parent, as brief-groups groupBriefsByPlan does): the selected plan's group
 * first, then the others by their first entry. Within a group in
 * compareEntries order. The sort is stable, so ties keep the given order.
 */
export function groupInbox<E extends InboxEntry<unknown>>(entries: readonly E[], selectedRunId: string | null, parentOf: (runId: string) => string | null | undefined = () => null): { runId: string | null; entries: E[] }[] {
  const top = (runId: string | null | undefined) => (runId ? parentOf(runId) || runId : null);
  const sorted = entries.map((entry, index) => ({ entry, index }))
    .sort((a, b) => compareEntries(a.entry, b.entry) || a.index - b.index)
    .map(({ entry }) => entry);
  const groups: { runId: string | null; entries: E[] }[] = [];
  const byRun = new Map<string, { runId: string | null; entries: E[] }>();
  for (const entry of sorted) {
    const runId = top(entry.runId);
    const key = runId ?? '';
    let group = byRun.get(key);
    if (!group) {
      group = { runId, entries: [] };
      byRun.set(key, group);
      groups.push(group);
    }
    group.entries.push(entry);
  }
  // Groups are already in order of their first (most urgent, newest) entry.
  const selectedTop = top(selectedRunId);
  const selected = groups.findIndex((group) => group.runId !== null && group.runId === selectedTop);
  if (selected > 0) groups.unshift(...groups.splice(selected, 1));
  return groups;
}

/** Briefs that are no longer open (or answered and waiting for the daemon), newest first. */
export function briefHistory(briefs: readonly Brief[], limit = 50): Brief[] {
  return briefs
    .filter((brief) => brief.status !== 'open')
    .map((brief, index) => ({ brief, index, at: parseTime(brief.updated_at) ?? parseTime(brief.created_at) ?? 0 }))
    .sort((a, b) => b.at - a.at || b.index - a.index)
    .slice(0, limit)
    .map(({ brief }) => brief);
}

/* ------------------------------------------------------------- answering */

export function choiceBlock(brief: Pick<Brief, 'blocks'>): Extract<BriefBlock, { type: 'choice' }> | undefined {
  return brief.blocks?.find((block): block is Extract<BriefBlock, { type: 'choice' }> => block.type === 'choice');
}

/** A choice's options with the recommended one first. */
export function orderedOptions(block: Extract<BriefBlock, { type: 'choice' }>) {
  const options = [...block.options];
  const at = options.findIndex((option) => option.id === block.recommended);
  if (at > 0) options.unshift(...options.splice(at, 1));
  return options;
}

/**
 * The options this client may give, recommended first: a permission
 * prompt's "Always allow" (it extends the pane's allowlist for every resume)
 * only with "Allow terminal input"; the daemon refuses it from other devices.
 */
export function answerableOptions(brief: Pick<Brief, 'kind'>, block: Extract<BriefBlock, { type: 'choice' }>, allowTerminalInput: boolean) {
  const options = orderedOptions(block);
  return alwaysWithheld(brief, block, allowTerminalInput) ? options.filter((option) => option.id !== PERMISSION_CHOICES.always) : options;
}

/** Whether answerableOptions leaves out this permission prompt's "Always allow". */
export function alwaysWithheld(brief: Pick<Brief, 'kind'>, block: Extract<BriefBlock, { type: 'choice' }>, allowTerminalInput: boolean) {
  return !allowTerminalInput && isPermissionBrief(brief) && block.options.some((option) => option.id === PERMISSION_CHOICES.always);
}

/** Typed actions with the recommended ones first. */
export function orderedActions(brief: Pick<Brief, 'actions'>) {
  return [...(brief.actions ?? [])].sort((a, b) => Number(!!b.recommended) - Number(!!a.recommended));
}

/** What "Do the recommended" answers, if the brief recommends something. */
export function recommendedAnswer(brief: Brief): BriefAnswer | null {
  const choice = choiceBlock(brief);
  if (choice?.recommended && choice.options.some((option) => option.id === choice.recommended)) return { choice: choice.recommended };
  const action = brief.actions?.find((candidate) => candidate.recommended && candidate.command);
  if (action) return { action: action.id };
  if (brief.default_answer) return brief.default_answer;
  return null;
}

/** The text a "Your call" reply sends. */
export const YOUR_CALL_TEXT = "Your call: decide as you think best and carry on.";

export type QuickReply = 'your-call' | 'recommended' | 'desk';

/**
 * The quick replies a brief offers. "Your call" goes back to the asking
 * agent, so daemon items (answered by their actions) have none; "Do the
 * recommended" needs something recommended; "Wait until I'm at my desk"
 * keeps the brief open and is offered until it is marked.
 */
export function quickReplies(brief: Brief): QuickReply[] {
  const replies: QuickReply[] = [];
  if (brief.source !== 'attention' && brief.answer_spec !== 'action') replies.push('your-call');
  if (recommendedAnswer(brief)) replies.push('recommended');
  if (!brief.needs_desk) replies.push('desk');
  return replies;
}

/** Whether the daemon refused an answer because the brief was answered (or closed) elsewhere first. */
export function answeredElsewhere(message: string): boolean {
  return /\balready (answered|withdrawn|expired|dismissed)\b|\bwas resolved\b/i.test(message);
}

/** One line for an answer: the choice's or action's label, checked items, then the text. */
export function answerSummary(brief: Brief, answer: BriefAnswer | null | undefined): string {
  if (!answer) return '';
  const parts: string[] = [];
  if (answer.choice) parts.push(choiceBlock(brief)?.options.find((option) => option.id === answer.choice)?.label ?? answer.choice);
  if (answer.action) parts.push(brief.actions?.find((action) => action.id === answer.action)?.label ?? answer.action);
  if (answer.checked?.length) parts.push(`checked ${answer.checked.join(', ')}`);
  if (answer.text?.trim()) parts.push(answer.text.trim());
  return parts.join(': ');
}

const RESPONDER: Record<string, string> = {
  user: 'you', device: 'a paired device', orchestrator: 'the orchestrator', agent: 'an agent', timeout: 'its timeout (default answer)',
  'dismissed-default': 'its default answer (you dismissed it)',
};

/** "Answered by the orchestrator: B", "Withdrawn: found it", "Expired: the attempt ended". */
export function historyLine(brief: Brief): string {
  switch (brief.status) {
    case 'answered': {
      const by = RESPONDER[brief.answered_by ?? 'user'] ?? brief.answered_by;
      const summary = answerSummary(brief, brief.answer);
      return `Answered by ${by}${brief.answered_by_id && brief.answered_by !== 'user' ? ` (${brief.answered_by_id})` : ''}${summary ? `: ${summary}` : ''}`;
    }
    case 'dismissed': {
      const by = brief.dismissed_by === 'device' ? ` on a paired device${brief.dismissed_by_id ? ` (${brief.dismissed_by_id})` : ''}` : '';
      return `Dismissed without an answer${by}`;
    }
    case 'withdrawn': return `Withdrawn${brief.reason ? `: ${brief.reason}` : ''}`;
    case 'expired': return `Expired${brief.reason ? `: ${brief.reason}` : ''}`;
    default: return 'Open';
  }
}

/* ------------------------------------------------------------ leaving */

/** How this window's answer ended (the store's briefOutcome): sent, dismissed here, or refused because someone else was first. */
export type BriefOutcome = 'sent' | 'dismissed' | 'elsewhere';

/** Where a brief that left the screen went, as its card says it for a moment before it goes. */
export interface DepartureNote { here: boolean; text: string }

/**
 * The one line a card shows once its brief is no longer open, before it
 * leaves: "Answered ✓ · B" (or "Dismissed ✓") when this window did it,
 * else who did it and where ("Answered on your phone · B", "Answered by the
 * orchestrator", "Withdrawn by the agent"). `latest` is the brief as the
 * snapshot has it now (undefined once a daemon item cleared); `phone`: this
 * window is a paired device. A refusal because someone was first
 * (`elsewhere`) reads as answered elsewhere.
 */
export function departureNote(latest: Brief | undefined, outcome: BriefOutcome | undefined, phone = false): DepartureNote {
  const summary = latest?.status === 'answered' ? answerSummary(latest, latest.answer) : '';
  const tail = summary ? ` · ${summary}` : '';
  if (outcome === 'sent' && latest?.status !== 'dismissed') return { here: true, text: `Answered ✓${tail}` };
  if (outcome === 'dismissed' && latest?.status !== 'answered') return { here: true, text: 'Dismissed ✓' };
  const where = (by: string | null | undefined) => (by === 'device' ? (phone ? 'on another device' : 'on your phone')
    : by === 'user' ? (phone ? 'on the computer' : 'in another window') : '');
  switch (latest?.status) {
    case 'answered': {
      const by = latest.answered_by;
      const text = by === 'user' || by === 'device' ? `Answered ${where(by)}`
        : by === 'orchestrator' ? 'Answered by the orchestrator'
        : by === 'agent' ? `Answered by ${latest.answered_by_id ?? 'an agent'}`
        : by === 'timeout' ? 'Timed out: default answer taken'
        : by === 'dismissed-default' ? 'Dismissed: default answer taken'
        : 'Answered';
      return { here: false, text: text + tail };
    }
    case 'dismissed': return { here: false, text: `Dismissed ${where(latest.dismissed_by ?? 'user')}` };
    case 'withdrawn': return { here: false, text: `Withdrawn by ${latest.from === 'daemon' ? 'Sambl' : 'the agent'}${latest.reason ? `: ${latest.reason}` : ''}` };
    case 'expired': return { here: false, text: `Expired${latest.reason ? `: ${latest.reason}` : ''}` };
    default: return { here: false, text: outcome === 'elsewhere' ? 'Answered elsewhere' : 'Resolved elsewhere' };
  }
}

/**
 * A waiting agent's excerpt as markdown. Its leading "…" (the daemon cut the
 * start of the message) goes on a line of its own when a list, quote,
 * heading or code fence follows, so that block still reads as one; and a
 * code block whose opening fence was cut off opens again, so its closing
 * fence does not turn the question after it into code.
 */
export function excerptMarkdown(text: string): string {
  if (!text.startsWith('…')) return text;
  const rest = text.slice(1);
  const fences = rest.split('\n').filter((line) => /^\s*```/.test(line)).length;
  if (fences % 2) return `…\n\n\`\`\`\n${rest}`;
  return /^\s*(```|>|#{1,4}\s|[-*+]\s|\d+[.)]\s)/.test(rest) ? `…\n\n${rest}` : text;
}

/** What makes a shown brief "updated" in place: a waiting agent's new excerpt (same id, its next turn). */
export function briefRevision(brief: Brief | undefined): string {
  if (!brief || brief.kind !== 'waiting') return '';
  const first = brief.blocks?.find((block) => block.type === 'markdown');
  return first?.type === 'markdown' ? first.text : '';
}

/** Whether History offers Restore: a dismissed brief that is not a permission prompt (the daemon still refuses once its asker is gone). */
export function canRestore(brief: Pick<Brief, 'status' | 'kind'>): boolean {
  return brief.status === 'dismissed' && !isPermissionBrief(brief);
}

/* --------------------------------------------------------- html sandbox */

/** The only message a sandboxed html block may post: `{ type: 'sambl-brief-answer', answer }`. */
export const HTML_ANSWER_TYPE = 'sambl-brief-answer';
/**
 * The desktop app's html frame (the daemon's `/brief-frame`, see
 * BRIEF_FRAME_HTML in packages/daemon/src/http.rs): it posts READY once,
 * then gets the block's html in one CONTENT message.
 */
export const HTML_FRAME_PATH = '/brief-frame';
export const HTML_FRAME_READY_TYPE = 'sambl-brief-frame-ready';
export const HTML_FRAME_CONTENT_TYPE = 'sambl-brief-html';
const ANSWER_KEYS = new Set(['choice', 'text', 'checked', 'action']);
const TEXT_MAX = 20_000;

/**
 * Validate a message from a brief's sandboxed html block. It must be a plain
 * `{ type: 'sambl-brief-answer', answer }` with only string fields (checked:
 * a short list of strings), and a choice or checked items must be the
 * brief's own. Anything else is rejected (null).
 */
export function parseHtmlAnswer(data: unknown, brief: Pick<Brief, 'blocks' | 'actions'>): BriefAnswer | null {
  if (!data || typeof data !== 'object' || Array.isArray(data)) return null;
  const message = data as Record<string, unknown>;
  if (message.type !== HTML_ANSWER_TYPE || Object.keys(message).some((key) => key !== 'type' && key !== 'answer')) return null;
  const raw = message.answer;
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const fields = raw as Record<string, unknown>;
  if (!Object.keys(fields).length || Object.keys(fields).some((key) => !ANSWER_KEYS.has(key))) return null;
  const answer: BriefAnswer = {};
  for (const key of ['choice', 'text', 'action'] as const) {
    const value = fields[key];
    if (value === undefined) continue;
    if (typeof value !== 'string' || value.length > TEXT_MAX) return null;
    answer[key] = value;
  }
  if (fields.checked !== undefined) {
    const checked = fields.checked;
    if (!Array.isArray(checked) || checked.length > 200 || checked.some((id) => typeof id !== 'string')) return null;
    answer.checked = checked as string[];
  }
  if (answer.choice !== undefined) {
    const options = brief.blocks?.flatMap((block) => (block.type === 'choice' ? block.options : [])) ?? [];
    if (options.length && !options.some((option) => option.id === answer.choice)) return null;
  }
  if (answer.checked?.length) {
    const items = new Set(brief.blocks?.flatMap((block) => (block.type === 'checklist' ? block.items.map((item) => item.id) : [])) ?? []);
    if (answer.checked.some((id) => !items.has(id))) return null;
  }
  if (answer.action !== undefined && !brief.actions?.some((action) => action.id === answer.action)) return null;
  return answer;
}

/**
 * The document a sandboxed html block runs: the brief's html under a strict
 * CSP (no network, no frames, inline script and style only) and a tiny
 * `sambl.answer(answer)` helper that posts the one allowed message.
 */
export function sandboxDocument(html: string): string {
  const csp = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; font-src data:; form-action 'none'; base-uri 'none'";
  return `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${csp}"><meta name="viewport" content="width=device-width,initial-scale=1"><style>body{font:14px/1.45 system-ui,sans-serif;margin:8px;color:#222;background:#fff}</style><script>window.sambl={answer:function(a){parent.postMessage({type:${JSON.stringify(HTML_ANSWER_TYPE)},answer:a},'*')}};</script></head><body>${html}</body></html>`;
}

/* ---------------------------------------------------------------- diff */

export type DiffLineKind = 'add' | 'del' | 'hunk' | 'meta' | 'ctx';

/** A unified diff's lines by kind, for coloring. */
export function diffLines(text: string): { kind: DiffLineKind; text: string }[] {
  return text.replace(/\r\n/g, '\n').split('\n').map((line) => ({
    text: line,
    kind: line.startsWith('@@') ? 'hunk'
      : line.startsWith('+++') || line.startsWith('---') || line.startsWith('diff ') || line.startsWith('index ') ? 'meta'
      : line.startsWith('+') ? 'add'
      : line.startsWith('-') ? 'del'
      : 'ctx',
  }));
}

/** "+12 −3" for a diff's summary line. */
export function diffStat(text: string): { added: number; removed: number } {
  let added = 0;
  let removed = 0;
  for (const line of diffLines(text)) {
    if (line.kind === 'add') added += 1;
    else if (line.kind === 'del') removed += 1;
  }
  return { added, removed };
}

/* ------------------------------------------------------------- card frame */

/** The kind word a card's header shows in mono ("question", "stalled worker", "permission"), from Brief.kind. */
const KIND_WORD: Record<string, string> = {
  question: 'question', approval: 'approval', merge: 'merge', deploy: 'deploy', migration: 'migration', credentials: 'credentials', login: 'login',
  permission: 'permission', 'proposed-stages': 'proposed steps', 'knowledge-proposals': 'knowledge', 'knowledge-size': 'knowledge', land: 'land',
  'done-report': 'done report', 'check-host-power-on': 'check host', 'memory-wait': 'memory', 'worker-stalled': 'stalled worker', 'memory-limit': 'memory limit',
  'messages-waiting': 'messages waiting', 'daemon-restarted': 'daemon restarted', 'input-held': 'held message', 'claude-dialog': 'dialog',
  waiting: 'waiting', 'over-budget': 'over budget', 'landing-conflict': 'landing conflict', 'base-branch': 'base branch', 'low-disk': 'low disk',
  'stale-worktrees': 'worktrees', 'risky-rerun': 'risky paths', 'risky-ceiling': 'risky paths', 'after-landing-check': 'after landing',
  'slider-suggestion': 'suggestion', 'fyi-digest': 'fyi digest', 'role-claim': 'plan owner', 'role-escalation': 'role', 'role-charter': 'charter',
};

/** Kinds a person must decide: approvals the orchestrator never answers (BRIEF_KIND_* in packages/wire/src/brief.rs). */
export const APPROVAL_KINDS: ReadonlySet<string> = new Set(['approval', 'merge', 'deploy', 'migration', 'credentials', 'login']);

export function kindWord(brief: Pick<Brief, 'kind' | 'source' | 'from' | 'urgency'>): string {
  if (brief.kind && KIND_WORD[brief.kind]) return KIND_WORD[brief.kind];
  if (brief.kind) return brief.kind.replace(/-/g, ' ');
  if (brief.source === 'attention' || brief.from === 'daemon') return 'sambl';
  return brief.urgency === 'fyi' ? 'fyi' : 'question';
}

/** One hop of a brief's way to the user ("Worker 4", "Orchestrator", "You"), with when it got there. */
export interface TrailHop { who: string; at?: number; note?: string }

/**
 * The escalation trail of a brief that reached the user by way of its
 * plan's orchestrator: who asked, who handed it on (the orchestrator, or
 * the daemon when the escalation time passed) with its note, and You. A
 * brief asked of the user directly has no trail.
 */
export function escalationTrail(brief: Pick<Brief, 'from' | 'escalated_at' | 'escalated_by' | 'escalation_note' | 'created_at'>, asker: string): TrailHop[] | null {
  if (!brief.escalated_at) return null;
  const note = typeof brief.escalation_note === 'string' && brief.escalation_note.trim() ? brief.escalation_note.trim() : undefined;
  const by = brief.escalated_by === 'daemon' ? 'Sambl (escalation time passed)' : 'Orchestrator';
  return [
    { who: asker, at: parseTime(brief.created_at) },
    { who: by, at: parseTime(brief.escalated_at), note },
    { who: 'You' },
  ];
}

/** How a card's footer hints its keys: what 1-9 do and what Enter sends. */
export function keyHints(brief: Pick<Brief, 'answer_spec' | 'blocks' | 'actions'>): { keys: string; verb: string; enter: string } | null {
  const choice = choiceBlock(brief);
  const checklist = brief.blocks?.find((block) => block.type === 'checklist');
  if (brief.answer_spec === 'ack') return { keys: '', verb: '', enter: 'seen' };
  if (brief.answer_spec === 'text') return { keys: '', verb: 'type', enter: 'send' };
  if (brief.answer_spec === 'checklist' && checklist && checklist.type === 'checklist') return { keys: `1–${Math.min(9, checklist.items.length)}`, verb: 'toggle', enter: 'send' };
  if (brief.answer_spec === 'action' && brief.actions?.length) return { keys: `1–${Math.min(9, brief.actions.filter((action) => action.id !== 'open-terminal').length)}`, verb: 'choose', enter: 'do it' };
  if (choice) return { keys: `1–${Math.min(9, choice.options.length)}`, verb: 'choose', enter: 'send' };
  return null;
}
