/**
 * The phone layout's model (below PHONE_QUERY's width): its tabs, the agent
 * cards across workspaces, chat targets and their feed, and the terminal
 * viewer's keys and zoom. Pure, so the components stay thin.
 */
import type { Agent as WireAgent, OrchestrationMessage, Role, StageAttempt } from './wire/snapshot';
import { visiblePlans } from './overview-model';
import { COORDINATOR, roleSlug } from './roles-model';
import { workspaceKey, workspaceLabel, type RunSummary } from './runs-model';
import { openSessions, type SessionSummary } from './sessions-model';
import { AGENT_REPLY, parseTime } from './plan-status';
import type { MarkKind } from './StatusMark';

/** The phone layout applies at and below this width; the desktop layout is unchanged above it. */
export const PHONE_QUERY = '(max-width: 700px)';

export type PhoneTab = 'briefs' | 'plans' | 'agents' | 'chat';

export const PHONE_TABS: readonly { id: PhoneTab; label: string }[] = [
  { id: 'briefs', label: 'Briefs' },
  { id: 'plans', label: 'Plans' },
  { id: 'agents', label: 'Agents' },
  { id: 'chat', label: 'Chat' },
];

/* ------------------------------------------------------------------ */
/* Agents                                                              */
/* ------------------------------------------------------------------ */

export type AgentRole = 'Orchestrator' | 'Worker' | 'Session';

export interface AgentCard {
  agentId: string;
  paneId: string;
  /** The pane's title ("Implement: login form", "Claude Code"). */
  title: string;
  role: AgentRole;
  /** The plan or session it works for. */
  runId: string;
  runTitle: string;
  workspace: string;
}

interface PaneRef { id: string; title: string; runId: string }

/**
 * Every live agent across workspaces, as a card: plan agents (orchestrator
 * first, then workers) by workspace, then sessions. Agents of archived plans
 * and closed sessions are left out.
 */
export function agentCards(input: {
  agents: readonly WireAgent[];
  panes: readonly PaneRef[];
  runs: readonly RunSummary[];
  sessions: readonly SessionSummary[];
  attempts: readonly Pick<StageAttempt, 'id' | 'agent_id'>[];
}): AgentCard[] {
  const panes = new Map(input.panes.map((pane) => [pane.id, pane] as const));
  const plans = visiblePlans(input.runs);
  const planOrder = new Map(plans.map((run, index) => [run.id, index] as const));
  const sessions = openSessions(input.sessions);
  const sessionOrder = new Map(sessions.map((session, index) => [session.id, index] as const));
  const workers = new Set(input.attempts.flatMap((attempt) => [attempt.agent_id ?? '', `pane-${attempt.id}`]));
  const cards: (AgentCard & { rank: number })[] = [];
  for (const agent of input.agents) {
    const pane = panes.get(agent.pane_id);
    const plan = plans.find((run) => run.id === agent.run_id);
    const session = plan ? undefined : sessions.find((candidate) => candidate.id === agent.run_id);
    if (!plan && !session) continue;
    const title = pane?.title ?? agent.profile;
    const worker = workers.has(agent.id) || workers.has(agent.pane_id);
    const role: AgentRole = session ? 'Session' : worker ? 'Worker' : 'Orchestrator';
    const rank = plan
      ? (planOrder.get(plan.id) ?? 0) * 2 + (role === 'Orchestrator' ? 0 : 1)
      : 1e6 + (sessionOrder.get(session!.id) ?? 0);
    cards.push({
      agentId: agent.id,
      paneId: agent.pane_id,
      title,
      role,
      runId: agent.run_id,
      runTitle: plan?.title ?? session!.title,
      workspace: plan ? workspaceLabel(plan.root, plan.title, plan.workspaceName) : 'Sessions',
      rank,
    });
  }
  return cards.sort((a, b) => a.rank - b.rank).map(({ rank: _rank, ...card }) => card);
}

/* ------------------------------------------------------------------ */
/* Chat                                                                */
/* ------------------------------------------------------------------ */

export interface ChatTarget {
  /** The feed's key: the plan's or session's run ID, or the role's run ID (`role-<slug>-<hash>`). */
  id: string;
  title: string;
  kind: 'role' | 'plan' | 'session';
  /**
   * `to` of a message: "role:coordinator" for a workspace's Coordinator,
   * "orchestrator" for a plan, the session's live agent for a session (null: none live).
   */
  recipient: string | null;
  workspace: string;
}

/**
 * Who the user can message: each workspace's Coordinator first (its live
 * pane takes the message at once), then plans (to their orchestrator) and
 * sessions (to their agent). A Coordinator is listed for a workspace with a
 * plan or session on the list, once the daemon sent its run ID.
 */
export function chatTargets(
  runs: readonly RunSummary[],
  sessions: readonly SessionSummary[],
  agents: readonly Pick<WireAgent, 'id' | 'run_id'>[],
  roles: readonly Pick<Role, 'id' | 'name' | 'workspace_id' | 'run_id'>[] = [],
): ChatTarget[] {
  const plans = visiblePlans(runs);
  const open = openSessions(sessions);
  // Workspace labels in list order: the plans' workspaces, then the sessions'.
  const workspaces = new Map<string, string>();
  for (const run of plans) {
    const key = workspaceKey(run.root, run.id);
    if (!workspaces.has(key)) workspaces.set(key, workspaceLabel(run.root, run.title, run.workspaceName));
  }
  for (const session of open) {
    const key = workspaceKey(session.root, session.id);
    if (workspaces.has(key)) continue;
    const named = runs.find((run) => workspaceKey(run.root, run.id) === key);
    workspaces.set(key, workspaceLabel(session.root, session.title, named?.workspaceName));
  }
  const order = [...workspaces.keys()];
  const coordinators = roles
    .filter((role) => role.id === COORDINATOR && !!role.run_id && workspaces.has(role.workspace_id))
    .sort((a, b) => order.indexOf(a.workspace_id) - order.indexOf(b.workspace_id));
  return [
    ...coordinators.map((role): ChatTarget => ({
      id: role.run_id!, title: role.name || 'Coordinator', kind: 'role', recipient: role.id, workspace: workspaces.get(role.workspace_id)!,
    })),
    ...plans.map((run): ChatTarget => ({
      id: run.id, title: run.title, kind: 'plan', recipient: 'orchestrator', workspace: workspaceLabel(run.root, run.title, run.workspaceName),
    })),
    ...open.map((session): ChatTarget => ({
      id: session.id, title: session.title, kind: 'session', recipient: agents.find((agent) => agent.run_id === session.id)?.id ?? null, workspace: 'Sessions',
    })),
  ];
}

/** Which side of the conversation a message is on. */
export type ChatSide = 'user' | 'agent';

export interface ChatLine { message: OrchestrationMessage; side: ChatSide; at: number | undefined }

/**
 * The conversation between the user and a Coordinator (keyed by its role's
 * run ID), a plan's orchestrator or a session's agent, oldest first, the
 * last `limit` lines: what the user sent it and what it sent the user, its
 * replies at turn ends (`AGENT_REPLY`, journaled by the daemon) included.
 */
export function chatFeed(messages: readonly OrchestrationMessage[], target: Pick<ChatTarget, 'id' | 'recipient'>, limit = 40): ChatLine[] {
  const recipient = target.recipient;
  // A role is addressed as `role:<slug>` or by its bare slug (`--to coordinator`).
  const partner = (who: string) => who === 'orchestrator'
    || (!!recipient && (who === recipient || (recipient.startsWith('role:') && who === roleSlug(recipient))));
  const lines: ChatLine[] = [];
  for (const message of messages) {
    if (message.run_id !== target.id) continue;
    if (message.from === 'user' && partner(message.to)) lines.push({ message, side: 'user', at: parseTime(message.created_at) });
    else if (message.to === 'user') lines.push({ message, side: 'agent', at: parseTime(message.created_at) });
  }
  lines.sort((a, b) => (a.at ?? 0) - (b.at ?? 0));
  return lines.slice(-limit);
}

const SUBJECT_MAX = 60;

/**
 * Whether a line starts like a Claude Code command: `/` (slash commands;
 * `/model` can change the computer's real Claude Code defaults) or `!`
 * (shell mode). The daemon refuses such lines from a device without
 * "Allow terminal input" (`starts_as_command` in packages/daemon/src/remote.rs).
 */
export const startsAsCommand = (text: string) => /^\s*[/!]/.test(text);

/** What the phone chat says instead of sending such a line. */
export const COMMAND_LINE_NOTE = 'Messages starting with / (Claude Code commands such as /model, which change Claude Code settings on the computer) or ! (shell commands) need "Allow terminal input" for this device. Reword it, or turn that on in Settings, Remote access, on the computer.';

/** The `message-send` a chat line becomes: from the user, to the Coordinator (in its role's run), the orchestrator (plan) or the session's agent. */
export function chatCommand(target: Pick<ChatTarget, 'id' | 'recipient'>, text: string) {
  const body = text.trim();
  if (!body || !target.recipient) return null;
  const first = body.split('\n', 1)[0];
  return {
    kind: 'message-send' as const,
    run_id: target.id,
    from: 'user',
    to: target.recipient,
    message_type: 'message',
    subject: first.length > SUBJECT_MAX ? `${first.slice(0, SUBJECT_MAX - 1)}…` : first,
    body,
  };
}

/* ------------------------------------------------------------------ */
/* Messenger: conversation list, unread, pending lines, working        */
/* ------------------------------------------------------------------ */

/** When the user last read each conversation (epoch ms); `baseline` stands in for ones never opened. */
export interface ChatSeen { baseline: number; marks: Record<string, number> }

/** Read marks kept at most; the oldest go first. */
export const CHAT_SEEN_MAX = 200;

/** The marks with conversation `id` read up to `at` (never moved back). */
export function markChatSeen(seen: ChatSeen, id: string, at: number): ChatSeen {
  if ((seen.marks[id] ?? 0) >= at) return seen;
  const marks = { ...seen.marks, [id]: at };
  const ids = Object.keys(marks);
  if (ids.length > CHAT_SEEN_MAX) for (const old of ids.sort((a, b) => marks[a] - marks[b]).slice(0, ids.length - CHAT_SEEN_MAX)) delete marks[old];
  return { baseline: seen.baseline, marks };
}

/** Whether the agent wrote since the user last read the conversation (never opened: since marks started). */
export function chatUnread(lines: readonly ChatLine[], seen: ChatSeen, id: string): boolean {
  const read = seen.marks[id] ?? seen.baseline;
  return lines.some((line) => line.side === 'agent' && line.at !== undefined && line.at > read);
}

export interface Conversation {
  target: ChatTarget;
  /** The newest line, for the list's preview. */
  last: ChatLine | undefined;
  unread: boolean;
}

/**
 * The Chat tab's list: each workspace's Coordinator first (the main chat,
 * in chatTargets' order), then plan orchestrators and sessions with a live
 * agent (a session without one only while it has lines), the most recently
 * active first; ones without lines keep chatTargets' order after them.
 */
export function conversationList(targets: readonly ChatTarget[], messages: readonly OrchestrationMessage[], seen: ChatSeen): Conversation[] {
  const byRun = new Map<string, OrchestrationMessage[]>();
  for (const message of messages) {
    const list = byRun.get(message.run_id);
    if (list) list.push(message);
    else byRun.set(message.run_id, [message]);
  }
  const rows = targets.flatMap((target, index) => {
    const lines = chatFeed(byRun.get(target.id) ?? [], target, Infinity);
    if (target.kind === 'session' && !target.recipient && !lines.length) return [];
    return [{ target, last: lines[lines.length - 1], unread: chatUnread(lines, seen, target.id), index }];
  });
  const pinned = (row: { target: ChatTarget }) => (row.target.kind === 'role' ? 0 : 1);
  rows.sort((a, b) => pinned(a) - pinned(b) || (pinned(a) ? (b.last?.at ?? -1) - (a.last?.at ?? -1) : 0) || a.index - b.index);
  return rows.map(({ index: _index, ...row }) => row);
}

/**
 * A line the user sent from this phone, shown at once until the daemon's
 * copy arrives. `known`: the feed's lines of the same text when it was sent
 * (pendingLine), which are not its copy.
 */
export interface PendingLine {
  id: string;
  body: string;
  known: string[];
  failed?: string;
  /** The send's idempotency key (`request_id`): Retry resends under it unless the daemon refused. */
  requestId?: string;
  /** The daemon refused it (a JSON-RPC error): it applied nothing, so Retry takes a fresh key. */
  refused?: boolean;
}

/** A fresh idempotency key for one Send (`request_id` on `/cmd`; the phone app's has an `m`). */
export const freshRequestId = () => `w${Date.now().toString(36)}${Math.random().toString(36).slice(2, 10)}`;

/** replay.rs's answer to a resend whose first try still runs (packages/wire `STILL_RUNNING_CODE`). */
export const STILL_RUNNING_CODE = -32001;

/**
 * Whether a failed `postCmd` was refused by the daemon (a JSON-RPC error other than "still
 * running"): it applied nothing. A timeout or a dropped link may have been applied.
 */
export function refusedByDaemon(e: unknown): boolean {
  const code = e instanceof Error ? (e as Error & { rpcCode?: unknown }).rpcCode : undefined;
  return typeof code === 'number' && code !== STILL_RUNNING_CODE;
}

/** A Send during a composition waits this long at most for its compositionend, then sends what the field holds. */
export const COMPOSITION_WAIT_MS = 1_000;
/** How long after a Send the keyboard may still commit the word it was composing into the emptied box. */
export const LATE_COMMIT_MS = 2_000;

const lastWord = (text: string) => (text.trim().split(/\s+/).at(-1) ?? '').replace(/^[^\p{L}\p{N}]+|[^\p{L}\p{N}]+$/gu, '');

/**
 * The keyboard's late commit of the word it was composing when Send was tapped (run-450575): the
 * first change into the box Send emptied, either the sent text again (the field still held it) or
 * one word that completes the sent text's last word ("do" sent, "Done" committed). Typing a new
 * message starts with one letter, so it is never taken for one. The phone app has the same rule
 * (apps/mobile chat/model.ts).
 */
export function isLateCommit(sent: string, next: string): boolean {
  const was = sent.trim().toLocaleLowerCase();
  const now = next.trim().toLocaleLowerCase();
  if (!was || !now) return false;
  if (now.startsWith(was)) return true;
  if (/\s/.test(now)) return false;
  const tail = lastWord(was);
  const word = lastWord(now);
  return !!tail && word.length >= 2 && word.startsWith(tail);
}

/** The pending line for `body`, sent now with `feed` on screen. */
export function pendingLine(id: string, body: string, feed: readonly ChatLine[]): PendingLine {
  return { id, body, known: feed.filter((line) => line.side === 'user' && line.message.body.trim() === body).map((line) => line.message.id) };
}

/** Pending lines the feed does not hold yet: each new user line of the same text settles one. */
export function unsettledPending(feed: readonly ChatLine[], pending: readonly PendingLine[]): PendingLine[] {
  const used = new Set<string>();
  return pending.filter((line) => {
    const match = feed.find((candidate) => candidate.side === 'user' && !used.has(candidate.message.id) && !line.known.includes(candidate.message.id)
      && candidate.message.body.trim() === line.body);
    if (!match) return true;
    used.add(match.message.id);
    return false;
  });
}

/**
 * Whether the conversation shows "working…": the agent's turn on the user's
 * line runs. A line still going out counts; else the user's line is the
 * newest and the daemon's `waiting` item for the agent's pane (its turn
 * ended) is not up. Pane output alone does not count: an orchestrator
 * prints while it runs its plan, not only when it answers. No agent, or a
 * stopped one, does not work.
 */
export function chatWorking(input: { lastSide: ChatSide | undefined; pending: boolean; waiting: boolean; activity: 'Working' | 'Waiting' | 'Stopped' | 'Sleeping' | undefined }): boolean {
  if (!input.activity || input.activity === 'Stopped') return false;
  if (input.pending) return true;
  return input.lastSide === 'user' && !input.waiting;
}

/** Who wrote a line, as the bubble says it: You, the Coordinator (any line of its run but the daemon's), the orchestrator, a worker of the plan (`workers`: their agent ids), a session's agent. */
export function senderLabel(line: ChatLine, target: Pick<ChatTarget, 'kind' | 'title'>, workers: ReadonlySet<string>): string {
  if (line.side === 'user') return 'You';
  if (target.kind === 'role') return line.message.from === 'daemon' ? 'daemon' : target.title;
  if (target.kind === 'session') return 'Agent';
  return workers.has(line.message.from) ? 'Worker' : 'Orchestrator';
}

/** A reply this long (characters or lines) folds to its start, with "Show more". */
export const LONG_REPLY_CHARS = 700;
export const LONG_REPLY_LINES = 14;

export const isLongReply = (text: string) => text.length > LONG_REPLY_CHARS || text.split('\n').length > LONG_REPLY_LINES;

/** A line of the list's preview: the body on one line, the user's prefixed "You:". */
export function previewText(line: ChatLine | undefined): string {
  if (!line) return '';
  const text = (line.message.body || line.message.subject || '').replace(/[`*_#>]/g, '').replace(/\s+/g, ' ').trim();
  return line.side === 'user' ? `You: ${text}` : text;
}

/**
 * The on-screen keyboard's height (iOS): what the visual viewport lost at
 * the bottom of the layout viewport. Small differences (browser bars) are 0.
 */
export function keyboardInset(innerHeight: number, viewport: { height: number; offsetTop: number } | null | undefined): number {
  if (!viewport) return 0;
  const inset = Math.round(innerHeight - viewport.height - viewport.offsetTop);
  return inset > 80 ? inset : 0;
}

/* ------------------------------------------------------------------ */
/* Terminal viewer                                                     */
/* ------------------------------------------------------------------ */

/** The input bar's keys, as the raw bytes a terminal expects. */
export const TERMINAL_KEYS: readonly { label: string; title: string; data: string }[] = [
  { label: 'Enter', title: 'Enter', data: '\r' },
  { label: 'Esc', title: 'Escape', data: '\x1b' },
  { label: '^C', title: 'Ctrl+C', data: '\x03' },
  { label: '↑', title: 'Up', data: '\x1b[A' },
  { label: '↓', title: 'Down', data: '\x1b[B' },
  { label: '←', title: 'Left', data: '\x1b[D' },
  { label: '→', title: 'Right', data: '\x1b[C' },
  { label: 'Tab', title: 'Tab', data: '\t' },
  { label: 'y', title: 'y', data: 'y' },
  { label: 'n', title: 'n', data: 'n' },
];

export const MAX_ZOOM = 3;

/**
 * The scale that fits the PTY's full width on screen (never above 1), and
 * the user's pinch zoom on top of it, from fit-to-width up to MAX_ZOOM.
 */
export function terminalScale(viewWidth: number, termWidth: number, zoom = 1): number {
  const fit = viewWidth > 0 && termWidth > 0 ? Math.min(1, viewWidth / termWidth) : 1;
  return fit * Math.min(Math.max(zoom, 1), MAX_ZOOM / fit);
}

/* ------------------------------------------------------------------ */
/* Latest reply                                                        */
/* ------------------------------------------------------------------ */

/** What the agent screen shows above the terminal: the agent's last words to the user, readable. */
export interface LatestReply {
  /** Markdown: the whole reply (`AGENT_REPLY`), else the waiting item's label. */
  text: string;
  /** When it was journaled; a waiting item alone has no time. */
  at?: number;
  /** An open waiting item: its turn ended with a question, or a plain reply. Undefined once the agent went on. */
  waiting?: 'question' | 'replied';
}

/**
 * The agent's latest reply: its newest `AGENT_REPLY` message (the whole
 * text) and the open waiting item of its pane (whether that turn asked
 * something). A waiting item without a journaled reply (an older daemon,
 * an agent whose reply was not read) shows its label. Null before the
 * agent said anything.
 */
export function latestReply(input: {
  agentId: string;
  paneId: string;
  messages: readonly Pick<OrchestrationMessage, 'from' | 'to' | 'message_type' | 'body' | 'subject' | 'created_at'>[];
  attention: readonly { kind?: string; label: string; paneId?: string; agentId?: string; waiting?: 'question' | 'replied' }[];
}): LatestReply | null {
  let reply: { text: string; at: number | undefined } | null = null;
  for (const message of input.messages) {
    if (message.message_type !== AGENT_REPLY || message.from !== input.agentId || message.to !== 'user') continue;
    const at = parseTime(message.created_at);
    if (!reply || (at ?? 0) >= (reply.at ?? 0)) reply = { text: message.body || message.subject, at };
  }
  const item = input.attention.findLast((candidate) => candidate.kind === 'waiting' && (candidate.paneId === input.paneId || candidate.agentId === input.agentId));
  const waiting = item ? (item.waiting === 'replied' ? 'replied' : 'question') : undefined;
  if (reply?.text.trim()) return { text: reply.text, at: reply.at, waiting };
  if (item?.label.trim()) return { text: item.label, waiting };
  return null;
}

/**
 * The status words beside the latest reply: an open waiting item says how
 * the turn ended (the daemon clears it once the agent goes on, while
 * output alone can be a redraw), else what the agent does now.
 */
export function replyStatus(reply: Pick<LatestReply, 'waiting'>, activity: 'Working' | 'Waiting' | 'Stopped' | 'Sleeping' | undefined): string {
  if (reply.waiting === 'question') return 'Waits on you';
  if (reply.waiting === 'replied') return 'Replied';
  return activity ?? 'Idle';
}

/* ------------------------------------------------------------------ */
/* Plan screen                                                         */
/* ------------------------------------------------------------------ */

/** A step's v6 mark: proposed and asking steps need the user, blocked and failed say so, the rest are quiet. */
export function stepMark(stage: { status: string; accepted: boolean }, needs: boolean): MarkKind {
  if (!stage.accepted) return 'need';
  switch (stage.status) {
    case 'failed': return 'failed';
    case 'blocked': return 'blocked';
    case 'done': return 'done';
    case 'skipped': return 'skipped';
    case 'running': return needs ? 'need' : 'running';
    default: return needs ? 'need' : 'queued';
  }
}

/**
 * A step's time from its newest attempt: how long it has run ("12m"), or
 * how long ago it ended ("3h ago"). Empty for a step that never started.
 */
export function stepTime(attempts: readonly Pick<StageAttempt, 'stage_id' | 'started_at' | 'finished_at'>[], stageId: string, now: number): string {
  let newest: { started?: number; finished?: number } | null = null;
  for (const attempt of attempts) {
    if (attempt.stage_id !== stageId) continue;
    const started = parseTime(attempt.started_at);
    if (!newest || (started ?? 0) >= (newest.started ?? 0)) newest = { started, finished: parseTime(attempt.finished_at) };
  }
  if (!newest) return '';
  if (newest.finished !== undefined) return `${age(newest.finished, now)} ago`;
  return newest.started !== undefined ? age(newest.started, now) : '';
}

function age(at: number, now: number): string {
  const minutes = Math.max(0, Math.floor((now - at) / 60_000));
  if (minutes < 1) return '<1m';
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  return hours < 24 ? `${hours}h` : `${Math.floor(hours / 24)}d`;
}
