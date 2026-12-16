/*
 * One home's live state (app-design, "Offline and reconnecting"; ADR-010
 * section 7). The engine keeps the home's `/app/` reads, fed by its slim
 * `/stream`:
 *
 * - Every hint names a scope; the reads that scope touches are refetched,
 *   coalesced over a short window and with `If-None-Match`, so a burst of
 *   events costs one read and an unchanged read a 304. A refetched read keeps
 *   the objects that did not change (share.ts), so selectors re-render only
 *   the rows an event touched.
 * - A read knows the journal seq it is at least as new as. A hint at or
 *   below it (a duplicate, an out-of-order frame, a replay after a refetch)
 *   changes nothing. A hint past the stream's cursor + 1 is a gap: every read
 *   older than it is refetched. `event: reset` (the cursor was ahead of the
 *   journal, or too far behind) refetches everything.
 * - The stream resumes from the cursor (`Last-Event-ID`) after a drop, from
 *   the background and on a cold start from the cache, so only what changed
 *   meanwhile is refetched. No frame for two heartbeats and a margin means a
 *   dead link: the stream is reopened.
 * - Reconnects back off 1, 2, 4… 30 s; after 30 s without an answer the
 *   home is "unreachable". No network on the phone is "offline", with no
 *   retries until it comes back. The background pauses the stream. A 401
 *   is "refused" and stops everything (the app sends that home to pairing).
 * - The outbox goes out in order while live; see outbox.ts.
 * - Terminals subscribe their agent's output on the same stream
 *   (`subscribePane`): each subscription follows its byte cursor, and every
 *   (re)connect asks for the output after it, so a drop or the background
 *   resumes where the terminal stopped instead of redrawing it.
 */
import { ApiError, createClient, isOlderDaemon, isStillRunning, freshRequestId, type Fetch, type HomeClient, type StreamPane, type UploadTransport } from '@/api/client';
import type { KeyValue } from '@/storage/kv';
import type { AppChatLine, AppConversations, AppMessagesPage, StreamHello, StreamHint, StreamPing, StreamReset } from '@/wire/app';
import type { BriefAnswer, Command } from '@/wire/command';
import { loadCache, saveCache, clearCache } from './cache';
import { Outbox, pendingUploads, type NewMessage, type OutboxItem } from './outbox';
import { SseParser, type SseFrame } from './sse';
import { share } from './share';
import type { StreamTransport } from './transport';
import { journalAt } from './time';
import { emptyData, emptySlot, pageKey, READ_KEYS, type Departure, type HomeData, type OlderLines, type PageSlot, type ReadKey, type SyncState, type SyncStatus, type ViewSlot } from './types';

/** The reads each hint scope can change (`StreamScope::of_kind`, packages/wire/src/app.rs). */
const AFFECTS: Record<string, readonly ReadKey[]> = {
  inbox: ['inbox', 'conversations', 'plans'],
  chat: ['conversations'],
  agents: ['agents', 'conversations'],
  plans: ['plans', 'conversations', 'agents'],
  other: [],
};

export const HEARTBEAT_SECS = 15;
/** Reconnect backoff: 1, 2, 4… seconds, at most this. */
export const BACKOFF_MAX_MS = 30_000;
/** Failing this long, a home is unreachable rather than reconnecting. */
export const UNREACHABLE_AFTER_MS = 30_000;
/** Hints within this window share one refetch per read. */
export const COALESCE_MS = 40;
/** A home without the app API (an older Sambl) is tried again after this. */
export const OUTDATED_RETRY_MS = 60_000;
/**
 * A resend the daemon answered "still running" (its first try has not finished) asks again after
 * this, under the same request id. The daemon already waited a few seconds before answering.
 */
export const STILL_RUNNING_RETRY_MS = 1_000;
/** A failed read is tried again after this while the stream is up. */
const READ_RETRY_MS = 2_000;
const SAVE_DELAY_MS = 500;
export const PAGE_LIMIT = 50;
/** Older lines kept in memory per conversation (app-design, "Scroll and keyboard"). */
export const OLDER_MAX = 1000;
/** Stream events after which a brief is no longer open. */
const LEAVING = new Set(['brief-answered', 'brief-withdrawn', 'brief-expired', 'brief-dismissed']);
const DEPARTED_MAX = 30;
/** Pane subscriptions made or dropped within this window share one stream reopen. */
export const PANE_REOPEN_MS = 50;
/** A dropped subscription leaves the open stream after this (a terminal opened again soon takes it back). */
export const PANE_PRUNE_MS = 5_000;

/** A pane's output pushed on the stream: the bytes after `after`, up to `cursor`. */
export interface PaneChunk {
  after: number;
  tail: string;
  cursor: number;
  /** Bytes between `after` and the tail were lost (the ring rotated past them, or another ring). */
  truncated: boolean;
}

export interface PaneSubscription {
  close(): void;
}

interface PaneSub {
  agentId: string;
  cursor: number;
  onChunk: (chunk: PaneChunk) => void;
  onDetach?: () => void;
  open: boolean;
}

/** Views kept in the cache besides the ones on screen (newest first): the plans opened last. */
export const VIEWS_KEPT = 12;

/**
 * Whether a hint can change the view at `path`: a plan's detail follows its plan's plans, inbox and
 * agents events (any run's when the hint names none); the check list follows plans events.
 */
export function viewChangedBy(path: string, hint: Pick<StreamHint, 'scope' | 'run_id'>): boolean {
  if (path === 'checks') return hint.scope === 'plans';
  const plan = /^plans\/(.+)$/.exec(path);
  if (plan) return (hint.scope === 'plans' || hint.scope === 'inbox' || hint.scope === 'agents') && (!hint.run_id || hint.run_id === decodeURIComponent(plan[1]!));
  return false;
}

export interface HomeSyncDeps {
  homeId: string;
  baseUrl: string;
  /** The device token now (it changes when the home is paired again). */
  token: () => Promise<string | null>;
  kv: KeyValue;
  transport: StreamTransport;
  fetch?: Fetch;
  /** How attachments upload (tests pass a fake; the app's is XMLHttpRequest). */
  upload?: UploadTransport;
  /** Called on a 401: the app marks the home refused. */
  onRefused?: () => void;
  now?: () => number;
  newId?: () => string;
  heartbeatSecs?: number;
}

/** Counters for tests and diagnostics. */
export interface SyncStats {
  opens: number;
  reads: Record<string, number>;
  notModified: number;
  duplicates: number;
  gaps: number;
  resets: number;
}

const errorText = (e: unknown) => (e instanceof Error ? e.message : String(e));

/**
 * An attachment upload's failure in the outbox's words. A 404 that names no conversation, or an
 * answer that is not JSON, is a computer whose Sambl predates chat attachments.
 */
export function uploadError(e: unknown): unknown {
  if (!(e instanceof ApiError)) return e;
  const old = e.kind === 'outdated' || (e.kind === 'http' && (e.status === 404 || e.status === 405) && !/conversation/i.test(e.message));
  if (old) return new ApiError('http', "The computer's Sambl is too old for attachments: update it, then Retry", e.status);
  return e;
}

export class HomeSync {
  readonly outbox: Outbox;
  readonly stats: SyncStats = { opens: 0, reads: {}, notModified: 0, duplicates: 0, gaps: 0, resets: 0 };
  private state: SyncState;
  private listeners = new Set<() => void>();
  private readonly now: () => number;
  private readonly heartbeat: number;
  private client: HomeClient | null = null;
  /** Bumped by every connect, pause and stop: an older loop's callbacks are ignored. */
  private generation = 0;
  private abort: AbortController | null = null;
  private retryTimer: ReturnType<typeof setTimeout> | undefined;
  private watchdog: ReturnType<typeof setInterval> | undefined;
  private flushTimer: ReturnType<typeof setTimeout> | undefined;
  private holdTimer: ReturnType<typeof setTimeout> | undefined;
  /** Set while the outbox waits to ask again about a request still running on the daemon. */
  private resendTimer: ReturnType<typeof setTimeout> | undefined;
  private saveTimer: ReturnType<typeof setTimeout> | undefined;
  private lastBeat = 0;
  private backoff = 0;
  private failingSince: number | null = null;
  /** Reads to refetch, with the seq each must reach. */
  private dirty = new Map<string, number>();
  private inflight = new Set<string>();
  private watching = new Map<string, number>();
  private draining = false;
  private online = true;
  private foreground = true;
  private started = false;
  private loaded: Promise<void> | null = null;
  /** Pane subscriptions by key, open or lingering on the connection until the next reopen. */
  private panes = new Map<string, PaneSub>();
  private paneSeq = 0;
  /** The keys the open connection asked for. */
  private streamedPanes = new Set<string>();
  private paneTimer: ReturnType<typeof setTimeout> | undefined;

  constructor(private readonly deps: HomeSyncDeps) {
    this.now = deps.now ?? Date.now;
    this.heartbeat = deps.heartbeatSecs ?? HEARTBEAT_SECS;
    this.outbox = new Outbox(deps.kv, deps.homeId, this.now, deps.newId);
    this.outbox.subscribe(() => this.set({ outbox: this.outbox.items }));
    this.state = { homeId: deps.homeId, status: 'connecting', since: this.now(), retryAt: null, error: null, fromCache: false, whoami: null, data: emptyData(), outbox: [], older: {}, departed: [] };
  }

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  };

  getState = () => this.state;

  /** The client of the current connection, for reads the screens make themselves (brief images). */
  get api(): HomeClient | null {
    return this.client;
  }

  /** Reads the cache and the outbox (once). */
  load(): Promise<void> {
    this.loaded ??= (async () => {
      const [cached] = await Promise.all([loadCache(this.deps.kv, this.deps.homeId), this.outbox.load()]);
      if (cached) this.set({ data: cached, fromCache: true });
    })();
    return this.loaded;
  }

  /** Loads, then connects (unless offline or in the background). */
  async start(): Promise<void> {
    await this.load();
    this.started = true;
    if (this.state.status === 'refused') return;
    if (!this.online) return this.setStatus('offline');
    if (!this.foreground) return this.setStatus('paused');
    void this.connect();
  }

  /** Stops everything; with `clear`, forgets the cache and the outbox (the home was unpaired). */
  async stop(options: { clear?: boolean } = {}): Promise<void> {
    this.started = false;
    this.halt();
    this.detachPanes();
    clearTimeout(this.saveTimer);
    clearTimeout(this.holdTimer);
    clearTimeout(this.resendTimer);
    this.resendTimer = undefined;
    if (options.clear) {
      await Promise.all([clearCache(this.deps.kv, this.deps.homeId), this.outbox.clear()]);
    } else {
      await this.persist();
    }
  }

  /** The app went to the background: close the stream, keep the cursor, save. */
  pause() {
    this.foreground = false;
    if (!this.started || this.terminal()) return;
    this.halt();
    this.setStatus('paused');
    void this.persist();
  }

  /** Back in front: resume from the cursor. */
  resume() {
    this.foreground = true;
    if (!this.started || this.terminal() || !this.online) return;
    if (this.state.status === 'live') return;
    this.backoff = 0;
    void this.connect();
  }

  /** The phone's network changed. */
  setOnline(online: boolean) {
    if (online === this.online) return;
    this.online = online;
    if (!this.started || this.terminal()) return;
    if (!online) {
      this.halt();
      this.setStatus('offline');
      return;
    }
    if (!this.foreground) return;
    this.backoff = 0;
    this.failingSince = null;
    void this.connect();
  }

  /** Retry now (the banner's Retry, pull to refresh). */
  retry() {
    if (!this.started || this.state.status === 'refused') return;
    if (this.state.status === 'live') {
      for (const key of READ_KEYS) this.markDirty(key, this.state.data.cursor ?? 0);
      this.scheduleFlush(0);
      return;
    }
    this.backoff = 0;
    void this.connect();
  }

  /** Keeps a conversation's newest page fresh while something shows it. */
  watch(runId: string, withRecipient: string | null = null): () => void {
    const key = pageKey(runId, withRecipient);
    this.watching.set(key, (this.watching.get(key) ?? 0) + 1);
    if (!this.state.data.messages[key]) {
      this.setData({ messages: { ...this.state.data.messages, [key]: { runId, with: withRecipient, data: null, cursor: 0, etag: null, at: null } } });
    }
    this.markDirty(`page:${key}`, this.state.data.cursor ?? 0);
    if (this.state.status === 'live') this.scheduleFlush();
    return () => {
      const n = (this.watching.get(key) ?? 1) - 1;
      if (n <= 0) this.watching.delete(key);
      else this.watching.set(key, n);
    };
  }

  /**
   * Pushes `agentId`'s output after byte `cursor` on this home's stream, as `output` frames. The
   * stream is reopened (without a reconnecting line) to add it. The subscription's cursor follows
   * every frame, so a reconnect after a drop, the background or a daemon restart asks for exactly
   * the bytes after the last one shown. `onDetach` fires if the home stops or refuses this phone.
   */
  subscribePane(agentId: string, cursor: number, onChunk: (chunk: PaneChunk) => void, onDetach?: () => void): PaneSubscription {
    const key = `t${(this.paneSeq += 1)}`;
    const sub: PaneSub = { agentId, cursor, onChunk, onDetach, open: true };
    this.panes.set(key, sub);
    this.schedulePaneReopen(PANE_REOPEN_MS);
    return {
      close: () => {
        if (!sub.open) return;
        sub.open = false;
        // It lingers on the connection (its frames dropped) until a reopen leaves it out.
        if (!this.streamedPanes.has(key)) this.panes.delete(key);
        else this.schedulePaneReopen(PANE_PRUNE_MS);
      },
    };
  }

  /** Output subscriptions the next connection asks for. */
  private streamPanes(): StreamPane[] {
    for (const [key, sub] of this.panes) if (!sub.open) this.panes.delete(key);
    return [...this.panes].map(([key, sub]) => ({ key, cursor: sub.cursor, agentId: sub.agentId }));
  }

  private schedulePaneReopen(ms: number) {
    if (this.paneTimer !== undefined) {
      if (ms >= PANE_PRUNE_MS) return;
      clearTimeout(this.paneTimer);
    }
    this.paneTimer = setTimeout(() => {
      this.paneTimer = undefined;
      // Only a live stream reopens; any other connect asks for the panes anyway.
      if (!this.started || this.state.status !== 'live') return;
      const wanted = [...this.panes].filter(([, sub]) => sub.open).map(([key]) => key);
      if (wanted.length === this.streamedPanes.size && wanted.every((key) => this.streamedPanes.has(key))) return;
      void this.connect(true);
    }, ms);
  }

  private detachPanes() {
    const subs = [...this.panes.values()];
    this.panes.clear();
    this.streamedPanes = new Set();
    clearTimeout(this.paneTimer);
    this.paneTimer = undefined;
    for (const sub of subs) if (sub.open) sub.onDetach?.();
  }

  sendMessage(message: NewMessage): OutboxItem {
    const item = this.outbox.enqueueMessage(message);
    void this.drain();
    return item;
  }

  /** `holdMs`: the Undo window; the answer stays queued that long and Undo (`undoAnswer`) drops it. */
  answerBrief(briefId: string, answer: BriefAnswer, runId: string | null = null, label?: string, holdMs = 0): OutboxItem {
    const item = this.outbox.enqueueAnswer(briefId, answer, runId, label, holdMs);
    void this.drain();
    return item;
  }

  /** Dismisses a brief (`brief-dismiss`) through the outbox, like an answer. */
  dismissBrief(briefId: string, runId: string | null = null, label?: string, holdMs = 0): OutboxItem {
    const item = this.outbox.enqueueDismiss(briefId, runId, label, holdMs);
    void this.drain();
    return item;
  }

  /** Takes back an answer that has not gone yet; false once it is on its way. */
  undoAnswer(clientId: string): boolean {
    const item = this.outbox.find(clientId);
    if (item?.kind !== 'answer' || item.state !== 'queued') return false;
    this.outbox.cancel(clientId);
    return true;
  }

  /** "Later": hides a brief from this phone's Inbox until `until` (epoch ms); it stays open everywhere else. */
  snoozeBrief(briefId: string, until: number) {
    const now = this.now();
    // Past snoozes go when a new one is added.
    const kept = Object.fromEntries(Object.entries(this.state.data.snoozed ?? {}).filter(([, at]) => at > now));
    this.setData({ snoozed: { ...kept, [briefId]: until } });
  }

  unsnoozeBrief(briefId: string) {
    const snoozed = this.state.data.snoozed;
    if (!snoozed || !(briefId in snoozed)) return;
    const { [briefId]: _gone, ...rest } = snoozed;
    this.setData({ snoozed: rest });
  }

  /** Forgets a refused (or not yet sent) brief answer: the user read why and let it go. */
  dropAnswer(clientId: string) {
    if (this.outbox.find(clientId)?.kind === 'answer') this.outbox.cancel(clientId);
  }

  retrySend(clientId: string) {
    this.outbox.retry(clientId);
    void this.drain();
  }

  /** "Still send?" answered Send: a message older than STALE_MS goes after all. */
  confirmSend(clientId: string) {
    const item = this.outbox.find(clientId);
    if (item?.state !== 'queued') return;
    this.outbox.update(clientId, { confirmed: true });
    void this.drain();
  }

  /** Drops a message that has not gone yet (waiting for the home, or failed). */
  cancelSend(clientId: string) {
    this.outbox.cancel(clientId);
  }

  /**
   * The user has seen a conversation up to the line at `at` (epoch ms): its unread count
   * counts only the agent's lines after it. Never goes back.
   */
  markSeen(runId: string, withRecipient: string | null, at: number) {
    const key = pageKey(runId, withRecipient);
    const seen = this.state.data.seen ?? {};
    if ((seen[key] ?? -1) >= at) return;
    this.setData({ seen: { ...seen, [key]: at } });
  }

  /**
   * Loads the page of lines before the oldest one shown (scroll-up), 50 at a time. Does nothing
   * while one loads, when no older lines exist, or while the home has never answered this run.
   */
  async loadOlder(runId: string, withRecipient: string | null = null): Promise<void> {
    const key = pageKey(runId, withRecipient);
    const older = this.state.older[key];
    const page = this.state.data.messages[key]?.data;
    if (older?.loading) return;
    const first = older?.lines[0] ?? page?.lines[0];
    const more = older ? older.moreBefore : page?.more_before;
    const client = this.client;
    if (!first || !more || !client) return;
    const base: OlderLines = older ?? { lines: [], moreBefore: true, loading: false, error: null };
    this.setOlder(key, { ...base, loading: true, error: null });
    try {
      const query = `limit=${PAGE_LIMIT}&before=${encodeURIComponent(first.message.id)}${withRecipient ? `&with=${encodeURIComponent(withRecipient)}` : ''}`;
      const res = await client.read<AppMessagesPage>(`conversations/${encodeURIComponent(runId)}/messages?${query}`, null);
      const now = this.state.older[key] ?? base;
      if (res.status !== 'ok') {
        this.setOlder(key, { ...now, loading: false });
        return;
      }
      const lines = mergeLines(res.body.lines, now.lines);
      this.setOlder(key, { lines: lines.slice(-OLDER_MAX), moreBefore: res.body.more_before && lines.length < OLDER_MAX, loading: false, error: null });
    } catch (e) {
      const now = this.state.older[key] ?? base;
      this.setOlder(key, { ...now, loading: false, error: errorText(e) });
    }
  }

  /**
   * Keeps the read at `path` (`plans/<run>`, `checks`) fresh while something shows it: read now (or
   * on the next connect), then again on each hint that can change it (`viewChangedBy`).
   */
  watchView(path: string): () => void {
    const key = `view:${path}`;
    this.watching.set(key, (this.watching.get(key) ?? 0) + 1);
    this.markDirty(key, this.state.data.cursor ?? 0);
    if (this.state.status === 'live') this.scheduleFlush(0);
    return () => {
      const n = (this.watching.get(key) ?? 1) - 1;
      if (n <= 0) this.watching.delete(key);
      else this.watching.set(key, n);
    };
  }

  /** Asks again what this device may do: the user may have just allowed terminal input on the computer. */
  async refreshWhoami(): Promise<void> {
    const client = this.client;
    if (!client) return;
    try {
      const whoami = await client.whoami();
      this.set({ whoami });
    } catch {
      // Kept as it was; the next connect asks again.
    }
  }

  /**
   * Sends one command now (a step's Accept, a check's Rerun) under a fresh request id, so a resend
   * is applied once. Only while live: these actions are not queued for later. What it changes
   * comes back on the stream.
   */
  async run<T = unknown>(command: Command): Promise<T> {
    const client = this.client;
    if (this.state.status !== 'live' || !client) throw new ApiError('unreachable', 'Not connected to this computer');
    return client.cmd<T>(command, { requestId: freshRequestId() });
  }

  // ------------------------------------------------------------ connection

  private terminal() {
    return this.state.status === 'refused';
  }

  /** Closes the stream and cancels pending reconnects. */
  private halt() {
    this.generation += 1;
    this.abort?.abort();
    this.abort = null;
    clearTimeout(this.retryTimer);
    clearInterval(this.watchdog);
    this.retryTimer = undefined;
    this.watchdog = undefined;
    if (this.state.status === 'live') this.setData({ liveAt: this.now() });
  }

  /** With `quiet` (a pane subscription changed on a live stream), the status stays live while it reopens. */
  private async connect(quiet = false): Promise<void> {
    this.halt();
    const gen = this.generation;
    const abort = new AbortController();
    this.abort = abort;
    if (!quiet && this.state.status !== 'connecting' && this.state.status !== 'reconnecting' && this.state.status !== 'unreachable') {
      this.setStatus(this.state.fromCache || this.state.data.cursor !== null ? 'reconnecting' : 'connecting');
    }
    try {
      const client = await this.ensureClient();
      if (gen !== this.generation) return;
      if (!client) return;
      if (!this.state.whoami) void client.whoami().then((whoami) => this.set({ whoami }), () => {});
      if (this.state.data.cursor === null) {
        // Nothing to resume from: read everything, then stream from the oldest read's seq.
        await Promise.all(READ_KEYS.map((key) => this.fetchRead(key, gen, true)));
        if (gen !== this.generation) return;
        const cursors = READ_KEYS.map((key) => this.state.data.reads[key].cursor);
        this.setData({ cursor: Math.min(...cursors) });
      }
      const panes = this.streamPanes();
      const { url, headers } = client.streamRequest(this.state.data.cursor, this.heartbeat, panes);
      this.streamedPanes = new Set(panes.map((p) => p.key));
      this.stats.opens += 1;
      const opened = await this.deps.transport(url, headers, abort.signal);
      if (gen !== this.generation) return;
      if (opened.status === 401) throw new ApiError('unauthorized', 'this device is not paired', 401);
      if (opened.status === 409) throw new ApiError('protocol', 'the daemon speaks another protocol', 409);
      if (opened.status !== 200) throw new ApiError('http', `stream answered ${opened.status}`, opened.status);
      this.lastBeat = this.now();
      this.watchdog = setInterval(() => this.checkBeat(gen), 2_000);
      const parser = new SseParser();
      for await (const chunk of opened.chunks) {
        if (gen !== this.generation) return;
        this.lastBeat = this.now();
        for (const frame of parser.push(chunk)) {
          this.onFrame(frame, gen);
          if (gen !== this.generation) return;
        }
      }
      throw new ApiError('unreachable', 'the stream closed');
    } catch (e) {
      if (gen !== this.generation) return;
      this.failed(e);
    }
  }

  private async ensureClient(): Promise<HomeClient | null> {
    const token = await this.deps.token();
    if (!token) {
      this.refused('no token');
      return null;
    }
    this.client = createClient({ baseUrl: this.deps.baseUrl, token, fetch: this.deps.fetch, upload: this.deps.upload, onUnauthorized: () => this.refused('this device is not paired') });
    return this.client;
  }

  private checkBeat(gen: number) {
    if (gen !== this.generation) return;
    if (this.now() - this.lastBeat > (2 * this.heartbeat + 5) * 1000) {
      // A dead link: nothing, not even a ping, for two heartbeats.
      this.abort?.abort();
      this.failed(new ApiError('unreachable', 'no answer from the stream'));
    }
  }

  private failed(e: unknown) {
    const kind = e instanceof ApiError ? e.kind : 'unreachable';
    if (kind === 'unauthorized') return this.refused(errorText(e));
    this.halt();
    if (kind === 'protocol') {
      this.set({ status: 'protocol', since: this.now(), retryAt: null, error: errorText(e) });
      return;
    }
    if (!this.online) return this.setStatus('offline');
    if (!this.foreground) return this.setStatus('paused');
    const now = this.now();
    if (kind === 'outdated') {
      // Not a dead link: no backoff, no "not answering"; look again in a minute (and on Retry,
      // foreground or network back), so an updated computer comes up by itself.
      this.failingSince = null;
      this.backoff = 0;
      this.set({ status: 'outdated', since: this.state.status === 'outdated' ? this.state.since : now, retryAt: now + OUTDATED_RETRY_MS, error: errorText(e) });
      const gen = this.generation;
      this.retryTimer = setTimeout(() => {
        if (gen === this.generation) void this.connect(true);
      }, OUTDATED_RETRY_MS);
      return;
    }
    this.failingSince ??= now;
    const delay = Math.min(BACKOFF_MAX_MS, 1000 * 2 ** this.backoff);
    this.backoff += 1;
    const status: SyncStatus = now - this.failingSince >= UNREACHABLE_AFTER_MS ? 'unreachable' : 'reconnecting';
    this.set({ status, since: this.state.status === status ? this.state.since : now, retryAt: now + delay, error: errorText(e) });
    const gen = this.generation;
    this.retryTimer = setTimeout(() => {
      if (gen === this.generation) void this.connect();
    }, delay);
  }

  private refused(why: string) {
    if (this.state.status === 'refused') return;
    this.halt();
    this.detachPanes();
    this.set({ status: 'refused', since: this.now(), retryAt: null, error: why });
    this.deps.onRefused?.();
  }

  private live() {
    this.backoff = 0;
    this.failingSince = null;
    this.set({ status: 'live', since: this.now(), retryAt: null, error: null, fromCache: false });
    this.setData({ liveAt: this.now() });
  }

  // ------------------------------------------------------------ frames

  private onFrame(frame: SseFrame, gen: number) {
    let body: unknown;
    try {
      body = frame.data ? JSON.parse(frame.data) : null;
    } catch {
      return;
    }
    switch (frame.event) {
      case 'hello': {
        const hello = body as StreamHello;
        this.live();
        if (this.state.data.cursor === null) this.setData({ cursor: hello.cursor });
        // Reads never loaded (or whose last read failed) go now; the rest wait for hints.
        for (const key of READ_KEYS) if (!this.state.data.reads[key].data) this.markDirty(key, hello.cursor);
        for (const [key, page] of Object.entries(this.state.data.messages)) if (!page.data) this.markDirty(`page:${key}`, hello.cursor);
        for (const key of this.watchedViews()) this.markDirty(key, hello.cursor);
        this.scheduleFlush(0);
        void this.drain();
        return;
      }
      case 'reset': {
        const reset = body as StreamReset;
        this.stats.resets += 1;
        if (reset.reason === 'ahead') {
          // Another or a restored journal: the seqs we hold mean nothing there.
          const reads = { ...this.state.data.reads };
          for (const key of READ_KEYS) reads[key] = { ...reads[key], cursor: 0, etag: null } as never;
          const messages = Object.fromEntries(Object.entries(this.state.data.messages).map(([k, p]) => [k, { ...p, cursor: 0, etag: null }]));
          const views = Object.fromEntries(Object.entries(this.state.data.views ?? {}).map(([k, v]) => [k, { ...v, cursor: 0, etag: null }]));
          this.setData({ reads, messages, views });
        }
        this.setData({ cursor: reset.cursor });
        this.markEverything(reset.cursor);
        this.scheduleFlush(0);
        return;
      }
      case 'ping': {
        const ping = body as StreamPing;
        const cursor = this.state.data.cursor ?? 0;
        if (ping.head > cursor) {
          // Events the stream sent were lost on the way.
          this.stats.gaps += 1;
          this.setData({ cursor: ping.head });
          this.markEverything(ping.head);
          this.scheduleFlush();
        }
        return;
      }
      case 'message': {
        const hint = body as StreamHint;
        const seq = typeof hint?.seq === 'number' ? hint.seq : Number(frame.id);
        if (!Number.isFinite(seq)) return;
        this.onHint(hint, seq);
        if (gen === this.generation) this.scheduleFlush();
        return;
      }
      case 'output': {
        const chunk = body as PaneChunk & { key?: string };
        const sub = chunk?.key ? this.panes.get(chunk.key) : undefined;
        if (!sub || typeof chunk.cursor !== 'number') return;
        sub.cursor = chunk.cursor;
        if (sub.open) sub.onChunk({ after: chunk.after, tail: chunk.tail ?? '', cursor: chunk.cursor, truncated: !!chunk.truncated });
        return;
      }
      default:
        // `activity`: not asked for.
        return;
    }
  }

  private onHint(hint: StreamHint, seq: number) {
    const cursor = this.state.data.cursor;
    if (cursor !== null && seq <= cursor) {
      this.stats.duplicates += 1;
      return;
    }
    if (cursor !== null && seq > cursor + 1) {
      this.stats.gaps += 1;
      this.markEverything(seq);
    }
    for (const key of AFFECTS[hint.scope] ?? []) this.markDirty(key, seq);
    if (hint.scope === 'inbox' && hint.id && LEAVING.has(hint.kind)) this.departing(hint.id, hint.kind);
    for (const key of this.watchedViews()) {
      const path = key.slice(5);
      // A read the home lacks is not asked again on every event.
      if (!this.state.data.views?.[path]?.missing && viewChangedBy(path, hint)) this.markDirty(key, seq);
    }
    if (hint.scope === 'chat') {
      for (const [key, page] of Object.entries(this.state.data.messages)) {
        if (!hint.run_id || page.runId === hint.run_id) this.markDirty(`page:${key}`, seq);
      }
      const mine = hint.id ? this.outbox.byMessageId(hint.id) : undefined;
      if (mine) this.onDelivery(mine, hint.kind);
    }
    this.setData({ cursor: seq });
  }

  /** Notes a brief the inbox showed that is leaving it, with why (before the refetch drops it). */
  private departing(briefId: string, kind: string) {
    const brief = this.state.data.reads.inbox.data?.briefs.find((b) => b.id === briefId);
    if (!brief || this.state.departed.some((d) => d.briefId === briefId)) return;
    const mine = this.outbox.items.some((i) => i.kind === 'answer' && i.briefId === briefId && i.state !== 'failed');
    const departure: Departure = { briefId, title: brief.title, kind, mine, at: this.now() };
    this.set({ departed: [departure, ...this.state.departed].slice(0, DEPARTED_MAX) });
  }

  private onDelivery(item: OutboxItem, kind: string) {
    if (kind === 'message-delivered' && item.state === 'sent') this.outbox.update(item.clientId, { state: 'delivered', delivery: 'delivered' });
    else if (kind === 'message-queued' && item.state === 'sent') this.outbox.update(item.clientId, { delivery: 'queued' });
    else if (kind === 'message-discarded' && (item.state === 'sent' || item.state === 'delivered')) {
      this.outbox.update(item.clientId, { state: 'failed', error: 'Not delivered: its recipient finished' });
    }
  }

  // ------------------------------------------------------------ reads

  private slotCursor(key: string): number {
    if (key.startsWith('page:')) return this.state.data.messages[key.slice(5)]?.cursor ?? 0;
    if (key.startsWith('view:')) return this.state.data.views?.[key.slice(5)]?.cursor ?? 0;
    return this.state.data.reads[key as ReadKey].cursor;
  }

  private markDirty(key: string, seq: number) {
    if (this.slotCursor(key) >= seq && this.hasData(key)) return;
    this.dirty.set(key, Math.max(this.dirty.get(key) ?? 0, seq));
  }

  private hasData(key: string) {
    if (key.startsWith('page:')) return !!this.state.data.messages[key.slice(5)]?.data;
    if (key.startsWith('view:')) {
      const view = this.state.data.views?.[key.slice(5)];
      return !!view && (view.data !== null || !!view.missing);
    }
    return !!this.state.data.reads[key as ReadKey].data;
  }

  /** Every read, every page shown and every conversation with a message on its way. */
  private markEverything(seq: number) {
    for (const key of READ_KEYS) this.markDirty(key, seq);
    for (const key of Object.keys(this.state.data.messages)) this.markDirty(`page:${key}`, seq);
    for (const key of this.watchedViews()) this.markDirty(key, seq);
    for (const item of this.outbox.items) {
      if (item.kind === 'message' && item.state === 'sent' && item.runId) this.ensurePage(item.runId, item.to, seq);
    }
  }

  private ensurePage(runId: string, withRecipient: string | null, seq: number) {
    const key = pageKey(runId, withRecipient);
    if (!this.state.data.messages[key]) {
      this.setData({ messages: { ...this.state.data.messages, [key]: { runId, with: withRecipient, data: null, cursor: 0, etag: null, at: null } } });
    }
    this.markDirty(`page:${key}`, seq);
  }

  private scheduleFlush(delay = COALESCE_MS) {
    if (this.flushTimer !== undefined) return;
    this.flushTimer = setTimeout(() => {
      this.flushTimer = undefined;
      this.flush();
    }, delay);
  }

  private flush() {
    if (this.state.status !== 'live') return;
    const gen = this.generation;
    for (const key of this.dirty.keys()) {
      if (this.inflight.has(key)) continue;
      void (key.startsWith('page:') ? this.fetchPage(key.slice(5), gen) : key.startsWith('view:') ? this.fetchView(key.slice(5), gen) : this.fetchRead(key as ReadKey, gen));
    }
  }

  private async fetchRead(key: ReadKey, gen: number, initial = false): Promise<void> {
    const client = this.client;
    if (!client) return;
    this.inflight.add(key);
    const seenAtStart = this.state.data.cursor ?? 0;
    const slot = this.state.data.reads[key];
    this.stats.reads[key] = (this.stats.reads[key] ?? 0) + 1;
    try {
      const res = await client.read<{ cursor: number }>(key, slot.data ? slot.etag : null);
      if (gen !== this.generation) return;
      const now = this.now();
      const current = this.state.data.reads[key];
      let cursor: number;
      if (res.status === 'ok') {
        cursor = Math.max(res.body.cursor, seenAtStart);
        this.setRead(key, { data: share(current.data as never, res.body as never), cursor, etag: res.etag, at: now });
        if (key === 'conversations') this.baselineSeen(res.body as unknown as AppConversations);
      } else {
        this.stats.notModified += 1;
        cursor = Math.max(current.cursor, seenAtStart);
        this.setRead(key, { ...current, cursor, at: now });
      }
      if ((this.dirty.get(key) ?? -1) <= cursor) this.dirty.delete(key);
    } catch (caught) {
      if (gen !== this.generation) return;
      // Every daemon with the app API has the list reads: without one this is an older Sambl.
      const e = isOlderDaemon(caught) ? new ApiError('outdated', errorText(caught)) : caught;
      this.dirty.set(key, Math.max(this.dirty.get(key) ?? 0, seenAtStart));
      if (initial) throw e;
      this.readFailed(e);
    } finally {
      this.inflight.delete(key);
      if (gen === this.generation && this.dirty.has(key) && this.state.status === 'live') this.scheduleFlush();
    }
  }

  private async fetchPage(key: string, gen: number): Promise<void> {
    const client = this.client;
    const page = this.state.data.messages[key];
    if (!client || !page) {
      this.dirty.delete(`page:${key}`);
      return;
    }
    const dirtyKey = `page:${key}`;
    this.inflight.add(dirtyKey);
    const seenAtStart = this.state.data.cursor ?? 0;
    this.stats.reads.messages = (this.stats.reads.messages ?? 0) + 1;
    try {
      const query = `limit=${PAGE_LIMIT}${page.with ? `&with=${encodeURIComponent(page.with)}` : ''}`;
      const res = await client.read<AppMessagesPage>(`conversations/${encodeURIComponent(page.runId)}/messages?${query}`, page.data ? page.etag : null);
      if (gen !== this.generation) return;
      const current = this.state.data.messages[key] ?? page;
      let next: PageSlot;
      if (res.status === 'ok') {
        next = { ...current, data: share(current.data, res.body), cursor: Math.max(res.body.cursor, seenAtStart), etag: res.etag, at: this.now() };
        this.keepDropped(key, current.data, res.body);
        this.reconcile(res.body);
      } else {
        this.stats.notModified += 1;
        next = { ...current, cursor: Math.max(current.cursor, seenAtStart), at: this.now() };
      }
      this.setData({ messages: { ...this.state.data.messages, [key]: next } });
      if ((this.dirty.get(dirtyKey) ?? -1) <= next.cursor) this.dirty.delete(dirtyKey);
    } catch (e) {
      if (gen !== this.generation) return;
      this.readFailed(e);
    } finally {
      this.inflight.delete(dirtyKey);
      if (gen === this.generation && this.dirty.has(dirtyKey) && this.state.status === 'live') this.scheduleFlush();
    }
  }

  private watchedViews(): string[] {
    return [...this.watching.keys()].filter((key) => key.startsWith('view:'));
  }

  private async fetchView(path: string, gen: number): Promise<void> {
    const client = this.client;
    const key = `view:${path}`;
    if (!client || !this.watching.has(key)) {
      this.dirty.delete(key);
      return;
    }
    this.inflight.add(key);
    const seenAtStart = this.state.data.cursor ?? 0;
    const slot = this.state.data.views?.[path];
    this.stats.reads[key] = (this.stats.reads[key] ?? 0) + 1;
    try {
      const res = await client.read<{ cursor: number }>(path, slot?.data ? slot.etag : null);
      if (gen !== this.generation) return;
      const current: ViewSlot = this.state.data.views?.[path] ?? emptySlot();
      let next: ViewSlot;
      if (res.status === 'ok') {
        next = { data: share(current.data as never, res.body as never), cursor: Math.max(res.body.cursor, seenAtStart), etag: res.etag, at: this.now() };
      } else {
        this.stats.notModified += 1;
        next = { ...current, cursor: Math.max(current.cursor, seenAtStart), at: this.now() };
      }
      this.setView(path, next);
      if ((this.dirty.get(key) ?? -1) <= next.cursor) this.dirty.delete(key);
    } catch (e) {
      if (gen !== this.generation) return;
      if (isOlderDaemon(e)) {
        // An older daemon without this read, or a plan that is gone: the screen says so; no retries.
        this.setView(path, { data: null, cursor: seenAtStart, etag: null, at: this.now(), missing: true });
        this.dirty.delete(key);
        return;
      }
      this.readFailed(e);
    } finally {
      this.inflight.delete(key);
      if (gen === this.generation && this.dirty.has(key) && this.state.status === 'live') this.scheduleFlush();
    }
  }

  /** Stores a view; besides the ones on screen the cache keeps the newest `VIEWS_KEPT`. */
  private setView(path: string, slot: ViewSlot) {
    const views = { ...this.state.data.views, [path]: slot };
    const idle = Object.keys(views).filter((p) => !this.watching.has(`view:${p}`)).sort((a, b) => (views[b]!.at ?? 0) - (views[a]!.at ?? 0));
    for (const p of idle.slice(VIEWS_KEPT)) delete views[p];
    this.setData({ views });
  }

  /**
   * New lines push the oldest out of the newest page; while the conversation is open (or its older
   * lines are loaded) they move to the older lines, so the thread never loses a line in between.
   */
  private keepDropped(key: string, before: AppMessagesPage | null, after: AppMessagesPage) {
    if (!before?.lines.length || (!this.watching.has(key) && !this.state.older[key])) return;
    const kept = new Set(after.lines.map((l) => l.message.id));
    const firstAt = after.lines.length ? journalAt(after.lines[0]!.message.created_at) : Infinity;
    const dropped = before.lines.filter((l) => !kept.has(l.message.id) && journalAt(l.message.created_at) <= firstAt);
    if (!dropped.length) return;
    const older = this.state.older[key];
    const lines = mergeLines(older?.lines ?? [], dropped).slice(-OLDER_MAX);
    this.setOlder(key, { lines, moreBefore: older ? older.moreBefore : before.more_before, loading: older?.loading ?? false, error: older?.error ?? null });
  }

  /** A conversation the phone sees for the first time has nothing unread: its history predates the phone. */
  private baselineSeen(read: AppConversations) {
    const seen = this.state.data.seen ?? {};
    let next: Record<string, number> | null = null;
    for (const c of read.conversations) {
      const key = pageKey(c.run_id, c.recipient ?? null);
      if (key in seen) continue;
      next ??= { ...seen };
      next[key] = journalAt(c.last?.message.created_at);
    }
    if (next) this.setData({ seen: next });
  }

  /** The delivery state of the outbox's messages, from a page of the conversation. */
  private reconcile(page: AppMessagesPage) {
    for (const line of page.lines) {
      const item = this.outbox.byMessageId(line.message.id);
      if (!item || item.state === 'failed') continue;
      if (line.message.undeliverable) this.outbox.update(item.clientId, { state: 'failed', error: `Not delivered: ${line.message.undeliverable}` });
      else if (line.delivery === 'delivered' && item.state === 'sent') this.outbox.update(item.clientId, { state: 'delivered', delivery: 'delivered' });
      else if (line.delivery === 'queued' && item.delivery !== 'queued') this.outbox.update(item.clientId, { delivery: 'queued' });
    }
  }

  private readFailed(e: unknown) {
    const kind = e instanceof ApiError ? e.kind : 'unreachable';
    if (kind === 'unauthorized') return this.refused(errorText(e));
    if (kind === 'unreachable' || kind === 'outdated') {
      // The link is gone even if the stream has not noticed yet.
      this.failed(e);
      return;
    }
    if (this.state.status === 'live') {
      clearTimeout(this.flushTimer);
      this.flushTimer = undefined;
      this.scheduleFlush(READ_RETRY_MS);
    }
  }

  // ------------------------------------------------------------ outbox

  private async drain(): Promise<void> {
    if (this.draining || this.state.status !== 'live' || !this.client) return;
    this.draining = true;
    const gen = this.generation;
    try {
      for (;;) {
        const item = this.outbox.nextQueued();
        if (!item || gen !== this.generation || this.state.status !== 'live' || !this.client) break;
        this.outbox.update(item.clientId, { state: 'sending', attempts: item.attempts + 1 });
        try {
          // Attachments first: the message's body carries their paths on the computer.
          const client = this.client;
          for (const file of pendingUploads(item)) {
            if (!item.runId) throw new ApiError('http', 'This message has no conversation to attach files to', 400);
            const up = await client
              .upload(`/app/attachments?run=${encodeURIComponent(item.runId)}`, file, (sent) => this.outbox.progress(item.clientId, file.id, sent))
              .catch((e: unknown) => {
                throw uploadError(e);
              });
            this.outbox.uploaded(item.clientId, file.id, up.path, up.url);
          }
          const command = this.outbox.find(item.clientId)?.command ?? item.command;
          const result = await client.cmd<{ message_id?: string; delivery?: string }>(command, { requestId: item.requestId });
          if (item.kind === 'answer') {
            // The inbox follows from the stream's brief-answered hint.
            this.outbox.update(item.clientId, { state: 'answered' });
          } else {
            const delivered = result?.delivery === 'delivered';
            this.outbox.update(item.clientId, { state: delivered ? 'delivered' : 'sent', messageId: result?.message_id, delivery: result?.delivery });
          }
        } catch (e) {
          if (isStillRunning(e)) {
            // Not refused: the first try may yet be applied. Ask again under the same request id.
            this.outbox.update(item.clientId, { state: 'queued' });
            this.askAgainSoon();
            break;
          }
          const kind = e instanceof ApiError ? e.kind : 'unreachable';
          const transient = kind === 'unreachable' || kind === 'unauthorized' || kind === 'protocol' || (kind === 'http' && (e as ApiError).status !== undefined && (e as ApiError).status! >= 500);
          if (transient) {
            // Not refused by the daemon: it goes again, under the same request id.
            this.outbox.update(item.clientId, { state: 'queued' });
            if (kind === 'unauthorized') this.refused(errorText(e));
            else if (gen === this.generation) this.failed(e);
            break;
          }
          // The daemon (or the address) answered and applied nothing: a retry may take a fresh id.
          this.outbox.update(item.clientId, { state: 'failed', error: errorText(e), refused: true });
        }
      }
    } finally {
      this.draining = false;
    }
    if (this.dirty.size && this.state.status === 'live') this.scheduleFlush();
    // Something queued while the last send was out.
    if (gen === this.generation && this.state.status === 'live' && !this.resendTimer && this.outbox.nextQueued()) void this.drain();
    this.scheduleHeld();
  }

  /** Drains again after STILL_RUNNING_RETRY_MS (one timer at a time). */
  private askAgainSoon() {
    if (this.resendTimer) return;
    this.resendTimer = setTimeout(() => {
      this.resendTimer = undefined;
      void this.drain();
    }, STILL_RUNNING_RETRY_MS);
  }

  /** Wakes the outbox when the next held answer's Undo window ends. */
  private scheduleHeld() {
    clearTimeout(this.holdTimer);
    this.holdTimer = undefined;
    const at = this.outbox.nextHold();
    if (at === null || !this.started) return;
    this.holdTimer = setTimeout(() => {
      this.holdTimer = undefined;
      void this.drain();
    }, Math.max(0, at - this.now()) + 1);
  }

  // ------------------------------------------------------------ state

  private setStatus(status: SyncStatus) {
    if (this.state.status === status) return;
    this.set({ status, since: this.now(), retryAt: null });
  }

  private setRead<K extends ReadKey>(key: K, slot: HomeData['reads'][K]) {
    this.setData({ reads: { ...this.state.data.reads, [key]: slot } });
  }

  private setOlder(key: string, older: OlderLines) {
    this.set({ older: { ...this.state.older, [key]: older } });
  }

  private setData(patch: Partial<HomeData>) {
    this.state = { ...this.state, data: { ...this.state.data, ...patch } };
    this.emit();
    this.scheduleSave();
  }

  private set(patch: Partial<SyncState>) {
    this.state = { ...this.state, ...patch };
    this.emit();
  }

  private emit() {
    for (const listener of this.listeners) listener();
  }

  private scheduleSave() {
    if (this.saveTimer !== undefined) return;
    this.saveTimer = setTimeout(() => {
      this.saveTimer = undefined;
      void this.persist();
    }, SAVE_DELAY_MS);
  }

  /** Writes the cache now. */
  async persist(): Promise<void> {
    clearTimeout(this.saveTimer);
    this.saveTimer = undefined;
    const data = this.state.status === 'live' ? { ...this.state.data, liveAt: this.now() } : this.state.data;
    await saveCache(this.deps.kv, this.deps.homeId, data).catch(() => {});
  }
}

/** `a` then `b`, one line per message id (a later copy wins: its delivery state is newer). */
function mergeLines(a: readonly AppChatLine[], b: readonly AppChatLine[]): AppChatLine[] {
  const byId = new Map<string, AppChatLine>();
  for (const line of [...a, ...b]) {
    byId.delete(line.message.id);
    byId.set(line.message.id, line);
  }
  return [...byId.values()];
}
