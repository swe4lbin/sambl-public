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
import { parseTime } from './plan-status';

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
 * last `limit` lines: what the user sent it and what it sent the user.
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
