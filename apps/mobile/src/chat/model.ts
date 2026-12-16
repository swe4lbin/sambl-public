/*
 * Chat as data (docs/mobile/app-design.md, "Chat"): the conversation list of
 * every home and one conversation's thread, computed from the sync engine's
 * state. Pure functions, so the screens stay thin and the rules are tested
 * here: list order, unread counts, the thread's lines, day dividers, shared
 * time stamps, inline briefs, the working row and each sent line's delivery
 * state.
 */
import { baseName, outboxAttachments, pathAttachments, splitBody, type LineAttachment } from '@/attach/model';
import type { Delivery } from '@/components/ChatBubble';
import { planStatus, workspaceLabel, type Mark } from '@/plans/model';
import { orderPlans } from '@/plans/order';
import { needsConfirm, type OutboxItem } from '@/sync/outbox';
import { journalAt } from '@/sync/time';
import { pageKey, type SyncState, type SyncStatus } from '@/sync/types';
import type { AppChatLine, AppConversation, AppConversationKind, Brief } from '@/wire/app';

/** Lines of one side this close share one time stamp. */
export const GROUP_MS = 2 * 60 * 1000;
/** More unread lines than this (about a screen) open the thread at a "New" divider. */
export const NEW_DIVIDER_MIN = 8;
/** "99+" past this. */
export const UNREAD_MAX = 99;

// ------------------------------------------------------------ the conversation list

export interface HomeChat {
  homeId: string;
  homeName: string;
  state: SyncState;
}

export interface ChatListEntry {
  /** `<home>|<run>`: unique across homes. */
  key: string;
  homeId: string;
  homeName: string;
  runId: string;
  /** Who the user writes to (`message-send` `to`); null: nobody (a session without a live agent). */
  recipient: string | null;
  kind: AppConversationKind;
  title: string;
  /** The newest line's time (epoch ms), 0 without lines. */
  lastAt: number;
  /** One line: the newest line ("You: " for the user's), "working…", or what needs the user (unless a reply is unread). */
  preview: string;
  unread: number;
  /** Open briefs to the user from this run. */
  needsYou: number;
  working: boolean;
}

const firstLine = (text: string) => text.trim().split('\n', 1)[0] ?? '';

/** A line's preview: its first line of text, else the files it carries. */
const linePreview = (body: string) => {
  const { text, paths } = splitBody(body);
  return firstLine(text) || (paths.length ? `📎 ${paths.length === 1 ? baseName(paths[0]!) : `${paths.length} files`}` : '');
};

/** The user's messages in this conversation still in this phone's outbox. */
export function outboxLines(outbox: readonly OutboxItem[], runId: string, recipient: string | null): OutboxItem[] {
  return outbox.filter((i) => i.kind === 'message' && i.runId === runId && (recipient === null || i.to === recipient));
}

/** Lines of a conversation the phone holds: older lines loaded on scroll-up, then the newest page. */
export function heldLines(state: SyncState, runId: string, recipient: string | null): AppChatLine[] {
  const key = pageKey(runId, recipient);
  const page = state.data.messages[key]?.data?.lines ?? [];
  const older = state.older[key]?.lines ?? [];
  if (!older.length) return page;
  const inPage = new Set(page.map((l) => l.message.id));
  return [...older.filter((l) => !inPage.has(l.message.id)), ...page];
}

/**
 * The agent's lines after the newest one the user saw. From the lines the phone holds; without a
 * page, 1 when the conversation's newest line is the agent's and unseen.
 */
export function unreadCount(state: SyncState, conversation: AppConversation): number {
  const recipient = conversation.recipient ?? null;
  const key = pageKey(conversation.run_id, recipient);
  const seen = state.data.seen?.[key];
  // Not baselined yet (the read just arrived): nothing is unread.
  if (seen === undefined) return 0;
  const lastAt = journalAt(conversation.last?.message.created_at);
  const lines = heldLines(state, conversation.run_id, recipient);
  const counted = lines.filter((l) => l.side === 'agent' && journalAt(l.message.created_at) > seen).length;
  if (counted) return counted;
  return conversation.last?.side === 'agent' && lastAt > seen ? 1 : 0;
}

/** A conversation's title; a Coordinator's says its workspace ("Coordinator · acme-web"): there is one per workspace. */
export function conversationTitle(c: Pick<AppConversation, 'kind' | 'title' | 'workspace_id' | 'workspace_name'>): string {
  if (c.kind !== 'role') return c.title;
  const workspace = c.workspace_name || (c.workspace_id ? workspaceLabel(c.workspace_id) : '');
  return [c.title || 'Coordinator', workspace].filter(Boolean).join(' · ');
}

function entry(home: HomeChat, c: AppConversation): ChatListEntry {
  const { state } = home;
  const recipient = c.recipient ?? null;
  let lastAt = journalAt(c.last?.message.created_at);
  let preview = c.last ? `${c.last.side === 'user' ? 'You: ' : ''}${linePreview(c.last.message.body)}` : recipient ? 'No messages yet' : 'Nobody to write to';
  let mineLast = c.last?.side === 'user';
  // A line still in the outbox is newer than anything the home has.
  const pending = outboxLines(state.outbox, c.run_id, recipient).filter((i) => i.createdAt > lastAt && i.state !== 'delivered' && i.state !== 'sent');
  const newest = pending.at(-1);
  if (newest) {
    lastAt = newest.createdAt;
    preview = `You: ${firstLine(newest.text) || (newest.attachments?.length ? `📎 ${newest.attachments.length === 1 ? newest.attachments[0]!.name : `${newest.attachments.length} files`}` : '')}`;
    mineLast = true;
  }
  const working = !!c.working;
  const needsYou = c.needs_you ?? 0;
  const unread = unreadCount(state, c);
  // An unseen reply is what the user wants to read first; the amber mark still says the plan needs them.
  if (needsYou > 0 && unread === 0) {
    const brief = (state.data.reads.inbox.data?.briefs ?? []).find((b) => b.run_id === c.run_id);
    if (brief) preview = `Needs you: ${brief.title}`;
  } else if (working && mineLast) {
    preview = 'working…';
  }
  return {
    key: `${home.homeId}|${c.run_id}`,
    homeId: home.homeId,
    homeName: home.homeName,
    runId: c.run_id,
    recipient,
    kind: c.kind,
    title: conversationTitle(c),
    lastAt,
    preview,
    unread,
    needsYou,
    working,
  };
}

/**
 * Every home's conversations: the Coordinators first (pinned, "the main chat"), then plan
 * orchestrators and sessions, each part by its newest line, newest first. Equal times keep the
 * daemon's order, homes in the order given.
 */
export function chatList(homes: readonly HomeChat[]): ChatListEntry[] {
  const all = homes.flatMap((home) => (home.state.data.reads.conversations.data?.conversations ?? []).map((c) => entry(home, c)));
  const byRecent = (a: ChatListEntry, b: ChatListEntry) => b.lastAt - a.lastAt;
  const pinned = all.filter((e) => e.kind === 'role').sort(byRecent);
  const rest = all.filter((e) => e.kind !== 'role').sort(byRecent);
  return [...pinned, ...rest];
}

// ------------------------------------------------------------ the plan filter

/** The plan filter's "All": every conversation, the Coordinators pinned on top. */
export const ALL_CHATS = 'all';

export interface ChatPlanFilter {
  /** `<home>|<run>`, the stored filter value. */
  key: string;
  homeId: string;
  homeName: string;
  runId: string;
  title: string;
  /** The plan's title, with its home's name when several homes are paired (the filter button). */
  label: string;
  /** Unread replies in its conversations (the plan's and its subplans'). */
  unread: number;
  /** The plan's status mark and its word, as on the Plans tab. */
  mark: Mark;
  statusWord: string;
  /** A subplan: its plan's key, the row indented under it. */
  parent: string | null;
}

/** Each run's direct subplans in one home's plan list. */
function childrenOf(home: HomeChat): Map<string, string[]> {
  const children = new Map<string, string[]>();
  for (const p of home.state.data.reads.plans.data?.plans ?? []) {
    if (!p.parent || p.parent === p.run_id) continue;
    children.set(p.parent, [...(children.get(p.parent) ?? []), p.run_id]);
  }
  return children;
}

/** A plan and its subplans (any depth) of one home, by the plan list read. */
function planFamily(children: ReadonlyMap<string, readonly string[]>, runId: string): Set<string> {
  const family = new Set([runId]);
  const todo = [runId];
  for (let run = todo.pop(); run !== undefined; run = todo.pop()) {
    for (const child of children.get(run) ?? []) {
      if (family.has(child)) continue;
      family.add(child);
      todo.push(child);
    }
  }
  return family;
}

/**
 * The Chat tab's plan filters: each home's plans (homes in their order) in the Plans tab's order
 * (the desktop's: active ones first), subplans under their plan; a plan covers its subplans'
 * conversations. Sessions have none.
 */
export function chatPlanFilters(homes: readonly HomeChat[], entries: readonly ChatListEntry[]): ChatPlanFilter[] {
  const several = homes.length > 1;
  return homes.flatMap((home) => {
    const children = childrenOf(home);
    const unreadOf = new Map<string, number>();
    for (const e of entries) if (e.homeId === home.homeId && e.kind !== 'role') unreadOf.set(e.runId, (unreadOf.get(e.runId) ?? 0) + e.unread);
    let top: string | null = null;
    return orderPlans(home.state.data.reads.plans.data?.plans ?? [])
      .flatMap((ws) => ws.rows)
      .filter((row) => row.card.kind !== 'session')
      .map(({ card, nested }) => {
        if (!nested) top = card.run_id;
        let unread = 0;
        for (const run of planFamily(children, card.run_id)) unread += unreadOf.get(run) ?? 0;
        const { mark, word } = planStatus(card);
        return {
          key: `${home.homeId}|${card.run_id}`,
          homeId: home.homeId,
          homeName: home.homeName,
          runId: card.run_id,
          title: card.title,
          label: several ? `${card.title} · ${home.homeName}` : card.title,
          unread,
          mark,
          statusWord: word,
          parent: nested && top ? `${home.homeId}|${top}` : null,
        };
      });
  });
}

/**
 * The list under a filter: All keeps every conversation (the Coordinators pinned on top); a plan
 * keeps its orchestrator's conversation and its subplans' (and any other conversation of those
 * runs), in the list's order. A filter whose plan is gone shows All.
 */
export function filterChatList(entries: readonly ChatListEntry[], homes: readonly HomeChat[], filter: string): ChatListEntry[] {
  const home = filter === ALL_CHATS ? undefined : homes.find((h) => filter.startsWith(`${h.homeId}|`));
  if (!home) return [...entries];
  const family = planFamily(childrenOf(home), filter.slice(home.homeId.length + 1));
  return entries.filter((e) => e.homeId === home.homeId && e.kind !== 'role' && family.has(e.runId));
}

/**
 * The Chat tab under a filter: every home's Coordinators pinned in a section of their own on top,
 * whatever the filter (the user's main chat stays one tap away), and below it the conversations
 * the filter keeps, without the Coordinators.
 */
export function chatTabLists(entries: readonly ChatListEntry[], homes: readonly HomeChat[], filter: string): { coordinators: ChatListEntry[]; conversations: ChatListEntry[] } {
  return {
    coordinators: entries.filter((e) => e.kind === 'role'),
    conversations: filterChatList(entries, homes, filter).filter((e) => e.kind !== 'role'),
  };
}

/** The filter in effect: the stored one while its plan is listed, else All. */
export const shownChatFilter = (filters: readonly ChatPlanFilter[], stored: string) => (filters.some((f) => f.key === stored) ? stored : ALL_CHATS);

/** Lower case without accents: "É" finds "e". */
export const foldSearch = (text: string) => text.normalize('NFD').replace(/[\u0300-\u036f]/g, '').toLowerCase();

/** Every word of `query` is in the plan's title or its run id, case and accent insensitive. */
export function matchesChatFilter(filter: Pick<ChatPlanFilter, 'title' | 'runId'>, query: string): boolean {
  const words = foldSearch(query).split(/\s+/).filter(Boolean);
  if (!words.length) return true;
  const text = foldSearch(`${filter.title} ${filter.runId}`);
  return words.every((w) => text.includes(w));
}

/** A row of the plan filter sheet. */
export type ChatFilterItem =
  | { kind: 'all'; key: string; unread: number }
  | { kind: 'home'; key: string; title: string }
  | { kind: 'plan'; key: string; filter: ChatPlanFilter; nested: boolean };

/**
 * The plan filter sheet's list: All first, then the plans in the Plans tab's order with their
 * subplans indented under them; with several homes, a head per home. A search keeps the plans
 * whose title or run id has every word (All and empty homes left out); a subplan whose plan does
 * not match stands alone.
 */
export function chatFilterItems(filters: readonly ChatPlanFilter[], query: string, allUnread: number, homes: number): ChatFilterItem[] {
  const searching = query.trim() !== '';
  const kept = searching ? filters.filter((f) => matchesChatFilter(f, query)) : filters;
  const shown = new Set(kept.map((f) => f.key));
  const items: ChatFilterItem[] = searching ? [] : [{ kind: 'all', key: ALL_CHATS, unread: allUnread }];
  let home: string | null = null;
  for (const f of kept) {
    if (homes > 1 && f.homeId !== home) items.push({ kind: 'home', key: `home|${f.homeId}`, title: f.homeName });
    home = f.homeId;
    items.push({ kind: 'plan', key: f.key, filter: f, nested: f.parent !== null && shown.has(f.parent) });
  }
  return items;
}

/** The filter button: "All chats" or the plan, with the unread replies it covers. */
export function chatFilterButton(filters: readonly ChatPlanFilter[], filter: string, allUnread: number): { label: string; unread: number; all: boolean } {
  const f = filter === ALL_CHATS ? undefined : filters.find((one) => one.key === filter);
  return f ? { label: f.label, unread: f.unread, all: false } : { label: 'All chats', unread: allUnread, all: true };
}

export const totalUnread = (entries: readonly ChatListEntry[]) => entries.reduce((n, e) => n + e.unread, 0);

export const unreadLabel = (n: number) => (n > UNREAD_MAX ? `${UNREAD_MAX}+` : String(n));

// ------------------------------------------------------------ one conversation

export type ThreadItem =
  | { kind: 'older'; key: string; loading: boolean; error: string | null }
  | { kind: 'day'; key: string; label: string }
  | { kind: 'new'; key: string }
  | {
      kind: 'line';
      key: string;
      side: 'user' | 'agent';
      text: string;
      at: number;
      /** Shown on the last line of a group of one side within 2 minutes. */
      time: string | null;
      /** The user's lines. */
      delivery: Delivery | null;
      /** Why a line failed or was not delivered. */
      note: string | null;
      /** The outbox item behind a line of this phone, for Retry, Edit and Cancel. */
      clientId: string | null;
      messageId: string | null;
      /** A forwarded line: who forwarded it. */
      via: string | null;
      /** Written more than 10 minutes ago and not sent: it asks "Still send?". */
      stale?: boolean;
      /** Files the line carries (`text` is without their paths). */
      attachments?: LineAttachment[];
    }
  | { kind: 'brief'; key: string; briefId: string; title: string; at: number; blocking: boolean }
  | { kind: 'working'; key: string; since: number | null };

export interface ThreadInput {
  state: SyncState;
  runId: string;
  recipient: string | null;
  conversation: AppConversation | null;
  /** The seen mark when the thread opened: where the "New" divider goes. */
  seenAtOpen: number | null;
  now: number;
}

const pad = (n: number) => String(n).padStart(2, '0');
export const clock = (at: number) => {
  const d = new Date(at);
  return `${pad(d.getHours())}:${pad(d.getMinutes())}`;
};
const dayStart = (at: number) => {
  const d = new Date(at);
  d.setHours(0, 0, 0, 0);
  return d.getTime();
};
const WEEKDAY = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
const MONTH = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

export function dayLabel(at: number, now: number): string {
  const today = dayStart(now);
  const day = dayStart(at);
  if (day === today) return 'Today';
  if (today - day <= 26 * 60 * 60 * 1000 && today > day) return 'Yesterday';
  const d = new Date(at);
  const label = `${WEEKDAY[d.getDay()]} ${d.getDate()} ${MONTH[d.getMonth()]}`;
  return d.getFullYear() === new Date(now).getFullYear() ? label : `${label} ${d.getFullYear()}`;
}

/** The time a list row shows: the clock today, else the day. */
export function listTime(at: number, now: number): string {
  if (!at) return '';
  return dayStart(at) === dayStart(now) ? clock(at) : dayLabel(at, now).replace(/ \d{4}$/, '');
}

/** A journaled line of the user's: its state from the line, sharpened by what this phone knows. */
export function lineDelivery(line: AppChatLine, item: OutboxItem | undefined): Delivery {
  if (line.message.undeliverable) return 'undeliverable';
  if (line.delivery === 'undeliverable') return 'undeliverable';
  if (line.delivery === 'delivered' || line.message.delivered_at || item?.state === 'delivered') return 'delivered';
  if (line.delivery === 'queued' || line.message.queued_for || item?.delivery === 'queued') return 'queued';
  return 'sent';
}

/** A line of this phone the home has not shown yet: its state from the outbox. */
export function pendingDelivery(item: OutboxItem, status: SyncStatus): Delivery {
  switch (item.state) {
    case 'queued':
      return status === 'live' ? 'sending' : 'waiting';
    case 'sending':
      return 'sending';
    case 'sent':
      return item.delivery === 'queued' ? 'queued' : 'sent';
    case 'delivered':
    case 'answered':
      return 'delivered';
    case 'failed':
      return item.error?.startsWith('Not delivered') ? 'undeliverable' : 'failed';
  }
}

type Timed = { at: number; order: number; item: ThreadItem };

/**
 * The thread oldest first: a loader for older lines when there are any, day dividers, the "New"
 * divider before the first unseen agent line (only past a screen of them), the lines with their
 * delivery states, briefs the run raised for the user where they were raised, and the working row.
 */
export function threadItems({ state, runId, recipient, conversation, seenAtOpen, now }: ThreadInput): ThreadItem[] {
  const key = pageKey(runId, recipient);
  const page = state.data.messages[key]?.data ?? null;
  const older = state.older[key];
  const lines = heldLines(state, runId, recipient);
  const mine = outboxLines(state.outbox, runId, recipient);
  const byMessage = new Map(mine.filter((i) => i.messageId).map((i) => [i.messageId as string, i]));
  const shownIds = new Set(lines.map((l) => l.message.id));
  const timed: Timed[] = [];
  let order = 0;
  for (const line of lines) {
    const item = byMessage.get(line.message.id);
    const delivery = line.side === 'user' ? lineDelivery(line, item) : null;
    const hops = line.message.route?.hops ?? 0;
    const split = splitBody(line.message.body);
    timed.push({
      at: journalAt(line.message.created_at),
      order: order++,
      item: {
        kind: 'line',
        key: line.message.id,
        side: line.side,
        text: split.text,
        ...(split.paths.length ? { attachments: pathAttachments(split.paths, item?.attachments) } : {}),
        at: journalAt(line.message.created_at),
        time: null,
        delivery,
        note: delivery === 'undeliverable' ? (line.message.undeliverable ?? item?.error ?? 'not delivered') : null,
        clientId: item?.clientId ?? null,
        messageId: line.message.id,
        via: line.side === 'agent' && hops > 0 ? line.message.from : null,
      },
    });
  }
  // This phone's lines the home has not shown yet go last, in the order they were written.
  const lastShownAt = timed.length ? Math.max(...timed.map((t) => t.at)) : 0;
  for (const item of mine) {
    if (item.messageId && shownIds.has(item.messageId)) continue;
    // Delivered or sent long ago and gone from the page (older than what is held): not shown twice.
    if (item.messageId && (item.state === 'sent' || item.state === 'delivered') && page?.more_before && item.createdAt < (journalAt(lines[0]?.message.created_at) || 0)) continue;
    const delivery = pendingDelivery(item, state.status);
    timed.push({
      at: Math.max(item.createdAt, lastShownAt),
      order: order++ + 1_000_000,
      item: {
        kind: 'line',
        key: item.clientId,
        side: 'user',
        text: item.text,
        ...(item.attachments?.length ? { attachments: outboxAttachments(item.attachments) } : {}),
        at: item.createdAt,
        time: null,
        delivery,
        note: delivery === 'failed' || delivery === 'undeliverable' ? (item.error ?? null) : null,
        clientId: item.clientId,
        messageId: item.messageId ?? null,
        via: null,
        stale: needsConfirm(item, now),
      },
    });
  }
  const oldestAt = lines.length ? journalAt(lines[0]!.message.created_at) : -Infinity;
  for (const brief of (state.data.reads.inbox.data?.briefs ?? []) as Brief[]) {
    if (brief.run_id !== runId) continue;
    const at = journalAt(brief.created_at);
    // A brief from before the oldest line held shows once its time is scrolled to.
    if (at < oldestAt && (older?.moreBefore ?? page?.more_before)) continue;
    timed.push({ at, order: order++, item: { kind: 'brief', key: `brief-${brief.id}`, briefId: brief.id, title: brief.title, at, blocking: brief.urgency === 'blocking' } });
  }
  timed.sort((a, b) => a.at - b.at || a.order - b.order);

  // Time stamps: the last line of each run of one side within GROUP_MS.
  const flat = timed.map((t) => t.item);
  for (let i = 0; i < flat.length; i += 1) {
    const cur = flat[i]!;
    if (cur.kind !== 'line') continue;
    const next = flat[i + 1];
    const grouped = next?.kind === 'line' && next.side === cur.side && next.at - cur.at <= GROUP_MS && dayStart(next.at) === dayStart(cur.at);
    if (!grouped) flat[i] = { ...cur, time: clock(cur.at) };
  }

  // The "New" divider: before the first unseen agent line, when more than a screen is unseen.
  let newBefore = -1;
  if (seenAtOpen !== null) {
    const unseen = flat.filter((it) => it.kind === 'line' && it.side === 'agent' && it.at > seenAtOpen);
    if (unseen.length > NEW_DIVIDER_MIN) newBefore = flat.indexOf(unseen[0]!);
  }

  const out: ThreadItem[] = [];
  const moreBefore = older ? older.moreBefore : !!page?.more_before;
  if (moreBefore || older?.loading) out.push({ kind: 'older', key: 'older', loading: !!older?.loading, error: older?.error ?? null });
  let lastDay: number | null = null;
  flat.forEach((it, i) => {
    const at = it.kind === 'line' || it.kind === 'brief' ? it.at : now;
    const day = dayStart(at);
    if (day !== lastDay) {
      out.push({ kind: 'day', key: `day-${day}`, label: dayLabel(at, now) });
      lastDay = day;
    }
    if (i === newBefore) out.push({ kind: 'new', key: 'new' });
    out.push(it);
  });
  if (conversation?.working) {
    const agent = state.data.reads.agents.data?.agents.find((a) => a.agent_id === conversation.agent_id);
    out.push({ kind: 'working', key: 'working', since: agent?.activity_since ?? null });
  }
  return out;
}

/** The newest agent line's time in the thread: what "seen" moves to while the user is at the bottom. */
export function newestAgentAt(items: readonly ThreadItem[]): number {
  let at = 0;
  for (const it of items) if (it.kind === 'line' && it.side === 'agent' && it.at > at) at = it.at;
  return at;
}

/** Lines that need the user's attention in the composer (app-design, "Composer"). */
export const needsTerminalInput = (text: string) => /^\s*[/!]/.test(text);

/** The composer's placeholder by who the user writes to. */
export function placeholderFor(kind: AppConversationKind | undefined): string {
  if (kind === 'role') return 'Message the Coordinator';
  if (kind === 'plan') return 'Message the orchestrator';
  return 'Message the agent';
}

/** How long after a Send the keyboard may still commit the word it was composing (dictation's final result). */
export const LATE_COMMIT_MS = 2_000;

const lastWord = (text: string) => (text.trim().split(/\s+/).at(-1) ?? '').replace(/^[^\p{L}\p{N}]+|[^\p{L}\p{N}]+$/gu, '');

/**
 * The keyboard's late commit of the word it was composing when Send was tapped (run-450575): the
 * first change into the box Send emptied, either the sent text again (the field still held it) or
 * one word that completes the sent text's last word ("do" sent, "Done" committed). Typing a new
 * message starts with one letter, so it is never taken for one.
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
