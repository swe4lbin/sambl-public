/*
 * The Inbox's selectors over a home's sync state. Answers are optimistic: a
 * brief this phone answered leaves the Needs-you list as soon as the answer
 * is in the outbox, and comes back (with the daemon's reason) if the daemon
 * refuses it. List selectors return small arrays compared by value.
 */
import type { OutboxItem } from '@/sync/outbox';
import type { Departure, SyncState } from '@/sync/types';
import type { Brief } from '@/wire/app';
import { badge, inboxItems, type InboxItem, updateIds } from './order';

const EMPTY: Brief[] = [];
const briefsOf = (s: SyncState): Brief[] => s.data.reads.inbox.data?.briefs ?? EMPTY;

/** The newest answer of this phone to a brief, whatever its state. */
export const answerFor = (briefId: string) => (s: SyncState): OutboxItem | null =>
  s.outbox.findLast((i) => i.kind === 'answer' && i.briefId === briefId) ?? null;

/** Answers on their way or taken: their briefs are gone from the list already. */
function inFlight(outbox: readonly OutboxItem[]): Set<string> {
  return new Set(outbox.filter((i) => i.kind === 'answer' && i.briefId && i.state !== 'failed').map((i) => i.briefId as string));
}

/** Put off with "Later" until after `now`. */
export const isSnoozed = (s: SyncState, briefId: string, now: number) => (s.data.snoozed?.[briefId] ?? 0) > now;

/** The open briefs this phone shows: not answered from here, not put off with "Later". */
export const shownBriefs = (s: SyncState, now: number = Date.now()) => {
  const gone = inFlight(s.outbox);
  return briefsOf(s).filter((b) => !gone.has(b.id) && !isSnoozed(s, b.id, now));
};

export const needsYouItems = (s: SyncState): InboxItem[] => inboxItems(shownBriefs(s));
export const updatesIds = (s: SyncState): string[] => updateIds(briefsOf(s));
export const inboxBadge = (s: SyncState) => badge(shownBriefs(s));

/** The newest "Later" of this phone, for its toast: the brief and until when. */
export const lastSnooze = (s: SyncState): { briefId: string; until: number } | null => {
  let best: { briefId: string; until: number } | null = null;
  for (const [briefId, until] of Object.entries(s.data.snoozed ?? {})) if (!best || until > best.until) best = { briefId, until };
  return best;
};

/** Answers the daemon refused whose brief is no longer open: a notice row says why. */
export const refusedClosed = (s: SyncState): OutboxItem[] => {
  const open = new Set(briefsOf(s).map((b) => b.id));
  return s.outbox.filter((i) => i.kind === 'answer' && i.state === 'failed' && i.briefId && !open.has(i.briefId));
};

export const departures = (s: SyncState): readonly Departure[] => s.departed;

/** Open attention items for the user (stalled worker, conflict, failed check), not dismissed. */
export const attentionItems = (s: SyncState) =>
  (s.data.reads.inbox.data?.attention ?? []).filter((a) => !a.dismissed && (!a.route || a.route.to === 'user'));

/** Plan titles by run id, from the plans and conversations reads. */
export const planTitle = (runId: string | null | undefined) => (s: SyncState): string | null => {
  if (!runId) return null;
  return s.data.reads.plans.data?.plans.find((p) => p.run_id === runId)?.title ?? s.data.reads.conversations.data?.conversations.find((c) => c.run_id === runId)?.title ?? null;
};

/** Value equality for the small arrays these selectors return. */
export const sameJson = <T>(a: T, b: T) => a === b || JSON.stringify(a) === JSON.stringify(b);
