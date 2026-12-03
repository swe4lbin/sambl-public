/*
 * The Coordinators on top of the Plans tab (app-design, "Plans"): one row per
 * workspace Coordinator of every home, with its workspace, whether it is
 * awake, and its unread replies. From reads the app already has: the
 * Coordinator conversations of `/app/conversations` (kind "role", one per
 * workspace with plans or sessions, in the daemon's workspace order) and the
 * Coordinator panes of `/app/agents` (role "coordinator"). Pure.
 */
import { unreadCount, type HomeChat } from '@/chat/model';
import type { AppAgentCard, AppConversation } from '@/wire/app';
import { workspaceLabel, type Mark } from './model';

export interface CoordinatorRow {
  /** `<home>|<run>`. */
  key: string;
  homeId: string;
  homeName: string;
  /** The Coordinator's run: its chat (same as the Chat tab's Coordinator row). */
  runId: string;
  /** "Coordinator · acme-web", with the home's name when several are paired. */
  title: string;
  workspace: string;
  mark: Mark;
  /** Working, Awake or Asleep. */
  state: string;
  /** Agent replies the user has not seen. */
  unread: number;
  /** Open briefs to the user from the Coordinator. */
  needsYou: number;
  /** Its pane (terminal, Wake and Sleep); null while it has none. */
  paneId: string | null;
  sleeping: boolean;
}

/** The Coordinator pane of a role run: an awake one before a sleeping one. */
function paneOf(agents: readonly AppAgentCard[], runId: string): AppAgentCard | null {
  const mine = agents.filter((a) => a.role === 'coordinator' && a.run_id === runId);
  return mine.find((a) => !a.sleeping) ?? mine[0] ?? null;
}

export function coordinatorRow(home: HomeChat, conversation: AppConversation, several: boolean): CoordinatorRow {
  const { homeId, homeName, state } = home;
  const pane = paneOf(state.data.reads.agents.data?.agents ?? [], conversation.run_id);
  // No pane, or a sleeping one: a chat message (or Wake) starts it.
  const asleep = pane ? !!pane.sleeping : !conversation.agent_id;
  const working = !asleep && (!!conversation.working || pane?.activity === 'working');
  const workspace = conversation.workspace_name || workspaceLabel(conversation.workspace_id);
  const name = conversation.title || 'Coordinator';
  return {
    key: `${homeId}|${conversation.run_id}`,
    homeId,
    homeName,
    runId: conversation.run_id,
    title: [name, workspace, several ? homeName : ''].filter(Boolean).join(' · '),
    workspace,
    mark: asleep ? 'offline' : working ? 'live' : 'waiting',
    state: asleep ? 'Asleep' : working ? 'Working' : 'Awake',
    unread: unreadCount(state, conversation),
    needsYou: conversation.needs_you ?? 0,
    paneId: pane?.pane_id ?? null,
    sleeping: !!pane?.sleeping,
  };
}

/** Every home's Coordinators (homes in their order, workspaces in the daemon's); `filter`: one home's id, or "all". */
export function coordinatorRows(homes: readonly HomeChat[], filter: string): CoordinatorRow[] {
  const several = homes.length > 1;
  return homes
    .filter((home) => filter === 'all' || filter === home.homeId)
    .flatMap((home) => (home.state.data.reads.conversations.data?.conversations ?? []).filter((c) => c.kind === 'role').map((c) => coordinatorRow(home, c, several)));
}

/** Where the header's Coordinator button goes: nowhere without one, its chat with one, the chooser with several. */
export type CoordinatorTarget = { kind: 'none' } | { kind: 'chat'; homeId: string; runId: string } | { kind: 'choose' };

export function coordinatorTarget(rows: readonly Pick<CoordinatorRow, 'homeId' | 'runId'>[]): CoordinatorTarget {
  if (rows.length === 0) return { kind: 'none' };
  if (rows.length > 1) return { kind: 'choose' };
  return { kind: 'chat', homeId: rows[0]!.homeId, runId: rows[0]!.runId };
}

/** The button's badge: unread replies of every Coordinator, and their open briefs to the user. */
export function coordinatorBadge(rows: readonly Pick<CoordinatorRow, 'unread' | 'needsYou'>[]): { unread: number; needsYou: number } {
  return rows.reduce((sum, r) => ({ unread: sum.unread + r.unread, needsYou: sum.needsYou + r.needsYou }), { unread: 0, needsYou: 0 });
}
