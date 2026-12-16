/*
 * The Inbox's order and grouping (app-design, "Inbox"): blocking briefs
 * first, then soon, each newest first (the order of every brief list: the
 * desktop and web phone, packages/ui briefs-model compareEntries, and the
 * daemon's /app/inbox); fyi briefs go to Updates, never mixed in. Briefs of one plan stack
 * under a quiet plan head when more than two of that plan are open. Pure, so
 * the screens and the tests share it.
 */
import type { Brief, BriefUrgency } from '@/wire/app';

/** Most urgent first. */
export const URGENCY_RANK: Record<BriefUrgency, number> = { blocking: 0, soon: 1, fyi: 2 };

/** A plan stacks under a head once this many of its briefs are open. */
export const GROUP_AT = 3;

/** Daemon timestamps are epoch-millisecond strings; older data may be ISO. */
export function parseTime(value: string | null | undefined): number | undefined {
  if (!value) return undefined;
  const at = /^\d+$/.test(value.trim()) ? Number(value) : Date.parse(value);
  return Number.isFinite(at) ? at : undefined;
}

/** A daemon item (stalled worker, landing conflict, failed check) rather than an agent's question. */
export const isAttention = (brief: Pick<Brief, 'source'>) => brief.source === 'attention';

/** Needs you: open, for the user, not fyi. */
export const needsYou = (brief: Pick<Brief, 'status' | 'to' | 'urgency'>) => brief.status === 'open' && brief.to === 'user' && brief.urgency !== 'fyi';

/** Updates: open fyi briefs (reports, digests). */
export const isUpdate = (brief: Pick<Brief, 'status' | 'urgency'>) => brief.status === 'open' && brief.urgency === 'fyi';

/** Newest first; a missing or unreadable time sorts after every real one. */
export function newestFirst(a: number | undefined, b: number | undefined): number {
  if (a === b) return 0;
  if (a === undefined) return 1;
  if (b === undefined) return -1;
  return b - a;
}

/**
 * Inbox order: blocking, then soon; within each, briefs left for the desk
 * after the others; then the newest first. 0 for ties: the sorts keep the
 * given order.
 */
export function compareBriefs(a: Brief, b: Brief): number {
  return (
    URGENCY_RANK[a.urgency] - URGENCY_RANK[b.urgency] ||
    Number(!!a.needs_desk) - Number(!!b.needs_desk) ||
    newestFirst(parseTime(a.created_at), parseTime(b.created_at))
  );
}

export function sortBriefs(briefs: readonly Brief[]): Brief[] {
  return briefs
    .map((brief, index) => ({ brief, index }))
    .sort((a, b) => compareBriefs(a.brief, b.brief) || a.index - b.index)
    .map(({ brief }) => brief);
}

/** One Inbox entry: a brief on its own, or a plan's stack of briefs under a head. */
export type InboxItem = { type: 'brief'; id: string } | { type: 'group'; runId: string; ids: string[]; urgency: BriefUrgency };

/**
 * The Needs-you list: sorted, then each plan with GROUP_AT or more open
 * briefs folded into one group at the place of its most urgent brief.
 */
export function inboxItems(briefs: readonly Brief[]): InboxItem[] {
  return inboxItemsAcross([{ homeId: '', briefs }]).map(({ homeId: _home, ...item }) => item as InboxItem);
}

/** One home's open briefs, for the Inbox across homes. */
export interface HomeBriefs {
  homeId: string;
  briefs: readonly Brief[];
}

/** An Inbox entry of one home: answered through that home. */
export type HomeInboxItem = InboxItem & { homeId: string };

/**
 * One Needs-you list across every paired home (app-design, "Homes": Inbox merges every home's
 * items): all homes' briefs in one order (blocking first, newest first; ties keep the homes'
 * order), a plan's stack per home (plans never merge across homes).
 */
export function inboxItemsAcross(homes: readonly HomeBriefs[]): HomeInboxItem[] {
  const tagged = homes.flatMap(({ homeId, briefs }) => briefs.filter(needsYou).map((brief) => ({ homeId, brief })));
  const sorted = tagged
    .map((t, index) => ({ ...t, index }))
    .sort((a, b) => compareBriefs(a.brief, b.brief) || a.index - b.index);
  const runKey = (homeId: string, run: string) => `${homeId}|${run}`;
  const perRun = new Map<string, number>();
  for (const { homeId, brief } of sorted) if (brief.run_id) perRun.set(runKey(homeId, brief.run_id), (perRun.get(runKey(homeId, brief.run_id)) ?? 0) + 1);
  const items: HomeInboxItem[] = [];
  const groups = new Map<string, Extract<InboxItem, { type: 'group' }> & { homeId: string }>();
  for (const { homeId, brief } of sorted) {
    const run = brief.run_id;
    const key = run ? runKey(homeId, run) : '';
    if (run && (perRun.get(key) ?? 0) >= GROUP_AT) {
      let group = groups.get(key);
      if (!group) {
        group = { type: 'group', runId: run, ids: [], urgency: brief.urgency, homeId };
        groups.set(key, group);
        items.push(group);
      }
      group.ids.push(brief.id);
    } else {
      items.push({ type: 'brief', id: brief.id, homeId });
    }
  }
  return items;
}

/** The Updates list: fyi briefs, newest first. */
export function updateIds(briefs: readonly Brief[]): string[] {
  return briefs
    .filter(isUpdate)
    .map((brief, index) => ({ brief, index }))
    .sort((a, b) => newestFirst(parseTime(a.brief.created_at), parseTime(b.brief.created_at)) || a.index - b.index)
    .map(({ brief }) => brief.id);
}

/** The tab badge: open briefs that need the user, and whether any of them blocks. */
export function badge(briefs: readonly Brief[]): { count: number; blocking: boolean } {
  const open = briefs.filter(needsYou);
  return { count: open.length, blocking: open.some((b) => b.urgency === 'blocking') };
}

/** The tab badge across homes: the sum, amber when any home has a blocking brief. */
export function badgeAcross(badges: readonly { count: number; blocking: boolean }[]): { count: number; blocking: boolean } {
  return { count: badges.reduce((n, b) => n + b.count, 0), blocking: badges.some((b) => b.blocking) };
}

/** "3 from WF Migration" for a plan's stack. */
export function groupTitle(count: number, planTitle: string | null | undefined): string {
  return `${count} from ${planTitle || 'one plan'}`;
}

/** "9m", "2h", "3d" since `at`. */
export function age(at: number | undefined, now: number): string {
  if (at === undefined) return '';
  const secs = Math.max(0, Math.round((now - at) / 1000));
  if (secs < 60) return 'now';
  const mins = Math.round(secs / 60);
  if (mins < 60) return `${mins}m`;
  const hours = Math.round(mins / 60);
  if (hours < 48) return `${hours}h`;
  return `${Math.round(hours / 24)}d`;
}
