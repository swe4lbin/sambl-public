import type { WhoAmI } from '@/api/client';
import type { AppAgents, AppChatLine, AppConversations, AppInbox, AppMessagesPage, AppPlans } from '@/wire/app';
import type { OutboxItem } from './outbox';

/** The `/app/` list reads the engine keeps. */
export interface Reads {
  inbox: AppInbox;
  conversations: AppConversations;
  plans: AppPlans;
  agents: AppAgents;
}
export type ReadKey = keyof Reads;
export const READ_KEYS: readonly ReadKey[] = ['inbox', 'conversations', 'plans', 'agents'];

/** One read as the app holds it. */
export interface Slot<T> {
  data: T | null;
  /** The journal seq the data is at least as new as. */
  cursor: number;
  etag: string | null;
  /** When it last came from the home (epoch ms). */
  at: number | null;
}

/** A conversation's newest page of chat lines. */
export interface PageSlot extends Slot<AppMessagesPage> {
  runId: string;
  with: string | null;
}

export interface HomeData {
  /** The last stream event seq taken: the stream resumes after it. Null before the first read. */
  cursor: number | null;
  reads: { [K in ReadKey]: Slot<Reads[K]> };
  /** By `pageKey(run, with)`. */
  messages: Record<string, PageSlot>;
  /** When the home was last known live (epoch ms): "Showing what Sambl had at …". */
  liveAt: number | null;
  /**
   * By `pageKey(run, with)`: the time (epoch ms) of the newest line the user has seen in each
   * conversation. A conversation first gets the time of its newest line when it first shows up,
   * so history from before pairing is not unread. Absent from caches of older builds.
   */
  seen?: Record<string, number>;
  /**
   * By path (`plans/<run>`, `checks`): reads the app loads only while a screen shows them (`watchView`).
   * Absent from caches of older builds.
   */
  views?: Record<string, ViewSlot>;
  /**
   * By brief id: until when (epoch ms) the user put it off with "Later". Only this phone's Inbox
   * hides it; the brief stays open everywhere else. Absent from caches of older builds.
   */
  snoozed?: Record<string, number>;
}

/** A read loaded while a screen shows it. */
export interface ViewSlot extends Slot<unknown> {
  /** The home does not have this read (an older daemon answered 404). */
  missing?: boolean;
}

/** Lines older than a conversation's newest page, loaded on scroll-up (in memory, not cached). */
export interface OlderLines {
  /** Oldest first, all before the newest page's first line. */
  lines: AppChatLine[];
  /** Still older lines exist on the home. */
  moreBefore: boolean;
  loading: boolean;
  error: string | null;
}

export type SyncStatus =
  /** The first connect of this run of the app. */
  | 'connecting'
  | 'live'
  /** The stream dropped; retrying with backoff. */
  | 'reconnecting'
  /** Retrying for over 30 s: Tailscale off, computer asleep, daemon down. */
  | 'unreachable'
  /** The phone has no network. */
  | 'offline'
  /** The app is in the background: no stream. */
  | 'paused'
  /** 401: the home revoked this phone. */
  | 'refused'
  /** 409: the daemon speaks another protocol. */
  | 'protocol'
  /**
   * The home runs an older Sambl without the app API (`/app/` reads answer 404 or the web UI's
   * HTML). The pairing stays; the engine tries again every minute, so the home comes up by itself
   * once that computer's Sambl is updated and restarted.
   */
  | 'outdated';

/** A brief that left the inbox while this app watched (app-design: withdrawn or expired leave with a note in Updates). */
export interface Departure {
  briefId: string;
  title: string;
  /** The stream event: brief-answered, brief-withdrawn, brief-expired, brief-dismissed. */
  kind: string;
  /** This phone's answer took it (its outbox has the answer). */
  mine: boolean;
  at: number;
}

export interface SyncState {
  homeId: string;
  status: SyncStatus;
  /** When the status began (epoch ms). */
  since: number;
  /** When the next reconnect is due, while reconnecting. */
  retryAt: number | null;
  error: string | null;
  /** The data came from this phone's cache and the home has not answered since. */
  fromCache: boolean;
  whoami: WhoAmI | null;
  data: HomeData;
  outbox: readonly OutboxItem[];
  /** By `pageKey(run, with)`. */
  older: Record<string, OlderLines>;
  /** Briefs that left the inbox since the app started, newest first (not cached). */
  departed: readonly Departure[];
}

export const emptySlot = <T>(): Slot<T> => ({ data: null, cursor: 0, etag: null, at: null });

export const emptyData = (): HomeData => ({
  cursor: null,
  reads: { inbox: emptySlot(), conversations: emptySlot(), plans: emptySlot(), agents: emptySlot() },
  messages: {},
  liveAt: null,
  seen: {},
});

export const pageKey = (runId: string, withRecipient: string | null) => `${runId}|${withRecipient ?? ''}`;
