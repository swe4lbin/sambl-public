/**
 * live-stream: the window's one long-lived connection to the daemon.
 *
 * `GET /stream` carries journal events (default `message` frames) and the
 * output of every subscribed pane (`output` frames). Pane output rides the
 * event stream instead of a stream per pane because a WebView allows six
 * connections per host across all of the app's windows, and a parked
 * stream holds one for good: per-pane streams would queue every `/cmd`
 * behind them.
 *
 * Subscribing a pane reopens the stream (debounced) with each
 * subscription's cursor and the last event seq seen, so nothing is replayed
 * twice and nothing is skipped. Frames from a replaced connection are
 * dropped.
 *
 * Unsubscribing does not reopen right away: panes pause their subscription
 * whenever they scroll off screen or their window hides. A closed
 * subscription lingers on the open connection, its frames dropped but its
 * cursor followed, and a pane that subscribes again at that cursor takes it
 * back without a reopen. Lingering subscriptions leave with the next reopen,
 * at the latest `pruneDelayMs` after the last one closed.
 *
 * A connection can die without a reset (a network switch, a NAT timeout,
 * iOS suspending the page): no error ever fires and the page would say live
 * for good. The daemon writes at least a `: keepalive` comment every
 * `STREAM_KEEPALIVE_MS`, and the stream is read with `fetch`
 * (`FetchEventSource`) because `EventSource` hides comments: a watchdog
 * reports a stream that sent nothing for `staleMs` as dropped, and `check()`
 * (on resume, `online`) does so sooner for a stream silent past one
 * keepalive. The owner (the store) then reconnects as after any drop.
 */
import { daemonUrl } from './daemon-auth';

export interface OutputChunk {
  /** The cursor the bytes follow; equals the subscriber's cursor unless the streams diverged. */
  after: number;
  tail: string;
  cursor: number;
  truncated: boolean;
}

export interface OutputSubscription {
  close(): void;
}

/** What a live agent is doing, by the daemon (`event: activity`). */
export interface AgentActivity {
  state: 'working' | 'waiting';
  /** Epoch ms. */
  since: number;
  agentId: string;
}

export interface StreamHandlers {
  onEvent: () => void;
  /** The daemon's map of live agents' activity, by pane: whole, on open and on every change. */
  onActivity?: (panes: Record<string, AgentActivity>) => void;
  onOpen?: () => void;
  /** Fired when the stream drops. */
  onError?: (event?: unknown) => void;
}

export interface EventSourceLike {
  onmessage: ((event: { data: string }) => void) | null;
  onopen: (() => void) | null;
  onerror: (() => void) | null;
  /**
   * Any bytes arrived, keepalive comments included. Only a source that has
   * this property is watched for silence: `EventSource` hides comments, so
   * an idle stream would look dead.
   */
  onbeat?: (() => void) | null;
  addEventListener(type: 'output' | 'activity', listener: (event: { data: string }) => void): void;
  close(): void;
}

/** The daemon writes at least this often on an open stream (`KEEPALIVE`, packages/daemon/src/http.rs). */
export const STREAM_KEEPALIVE_MS = 15_000;
/** A stream that sent nothing for two keepalives and a margin is dead; the watchdog notices within a tick of it. */
export const STREAM_STALE_MS = 2 * STREAM_KEEPALIVE_MS + 2_000;
/** On resume, a stream silent for one keepalive and a margin is dead. */
export const RESUME_STALE_MS = STREAM_KEEPALIVE_MS + 5_000;
/** How long `check()` waits for bytes a frozen page had buffered before it judges. */
export const RESUME_GRACE_MS = 1_500;
/** How often the watchdog looks; a tick much later than this means the page was asleep. */
const WATCHDOG_TICK_MS = 3_000;
const SLEPT_SLACK_MS = 3_000;

interface Sub {
  agentId: string;
  cursor: number;
  onChunk: (chunk: OutputChunk) => void;
  onDetach: () => void;
}

interface Lingering {
  agentId: string;
  cursor: number;
}

interface Channel {
  base: string;
  /** Last event seq delivered; a reopen resumes after it. */
  cursor: number;
  handlers: StreamHandlers;
  source: EventSourceLike | null;
}

export class LiveStream {
  private readonly subs = new Map<string, Sub>();
  /** Closed subscriptions the open connection still carries. */
  private readonly lingering = new Map<string, Lingering>();
  /** Subscription keys the open connection was opened with. */
  private connected = new Set<string>();
  private nextKey = 1;
  private channel: Channel | null = null;
  private reopenTimer: ReturnType<typeof setTimeout> | undefined;
  private pruneTimer: ReturnType<typeof setTimeout> | undefined;
  private watchTimer: ReturnType<typeof setTimeout> | undefined;
  private checkTimer: ReturnType<typeof setTimeout> | undefined;
  /** When the open connection last sent anything (epoch ms). */
  private lastBeat = 0;
  /** When the watchdog last scheduled its tick (epoch ms). */
  private lastTick = 0;
  /** Connections opened so far (tests, diagnostics). */
  opens = 0;

  constructor(
    private readonly factory: (url: string) => EventSourceLike = defaultSource,
    private readonly reopenDelayMs = 20,
    private readonly pruneDelayMs = 5_000,
    private readonly staleMs = STREAM_STALE_MS,
  ) {}

  /** Open the stream at event `cursor`, replacing any open one. Returns its close. */
  open(base: string, cursor: number, handlers: StreamHandlers): () => void {
    this.close();
    const channel: Channel = { base, cursor, handlers, source: null };
    this.channel = channel;
    this.connect();
    return () => {
      if (this.channel === channel) this.close();
    };
  }

  /**
   * Push a session's output from byte `cursor`. Null while no stream is open
   * (poll instead). `onDetach` fires once if the stream closes under it.
   */
  subscribe(agentId: string, cursor: number, onChunk: (chunk: OutputChunk) => void, onDetach: () => void): OutputSubscription | null {
    if (!this.channel) return null;
    const sub: Sub = { agentId, cursor, onChunk, onDetach };
    let key: string | undefined;
    // The same pane back at the cursor its paused subscription reached: the open connection already carries it.
    for (const [candidate, lingering] of this.lingering) {
      if (lingering.agentId === agentId && lingering.cursor === cursor) {
        key = candidate;
        this.lingering.delete(candidate);
        break;
      }
    }
    if (key === undefined) {
      key = String(this.nextKey++);
      this.scheduleReopen();
    }
    const own = key;
    this.subs.set(own, sub);
    return {
      close: () => {
        if (this.subs.get(own) !== sub) return;
        this.subs.delete(own);
        if (this.connected.has(own)) {
          this.lingering.set(own, { agentId: sub.agentId, cursor: sub.cursor });
          this.schedulePrune();
        }
      },
    };
  }

  /**
   * The page came back (visible, shown from the back/forward cache,
   * unfrozen, online): give bytes it had buffered `RESUME_GRACE_MS`, then
   * report the stream dropped if it sent nothing for `RESUME_STALE_MS`.
   */
  check(): void {
    if (!this.channel || this.checkTimer !== undefined) return;
    this.checkTimer = setTimeout(() => {
      this.checkTimer = undefined;
      if (this.watched() && Date.now() - this.lastBeat > RESUME_STALE_MS) this.dead();
    }, RESUME_GRACE_MS);
  }

  /** The URL a (re)connect uses; exposed for tests. */
  url(): string | null {
    const channel = this.channel;
    if (!channel) return null;
    const params = [`cursor=${channel.cursor}`, 'activity=1'];
    for (const [key, sub] of this.subs) params.push(`pane=${encodeURIComponent(`${key}.${sub.cursor}.${sub.agentId}`)}`);
    return daemonUrl(channel.base, `/stream?${params.join('&')}`);
  }

  private close(): void {
    if (this.reopenTimer !== undefined) clearTimeout(this.reopenTimer);
    if (this.pruneTimer !== undefined) clearTimeout(this.pruneTimer);
    this.reopenTimer = undefined;
    this.pruneTimer = undefined;
    this.stopWatching();
    const channel = this.channel;
    this.channel = null;
    channel?.source?.close();
    this.lingering.clear();
    this.connected = new Set();
    const detached = [...this.subs.values()];
    this.subs.clear();
    for (const sub of detached) sub.onDetach();
  }

  private scheduleReopen(): void {
    if (!this.channel || this.reopenTimer !== undefined) return;
    this.reopenTimer = setTimeout(() => {
      this.reopenTimer = undefined;
      this.connect();
    }, this.reopenDelayMs);
  }

  /** Drop lingering subscriptions with a reopen once none was taken back for a while. */
  private schedulePrune(): void {
    if (!this.channel) return;
    if (this.pruneTimer !== undefined) clearTimeout(this.pruneTimer);
    this.pruneTimer = setTimeout(() => {
      this.pruneTimer = undefined;
      if (this.lingering.size) this.connect();
    }, this.pruneDelayMs);
  }

  /** Whether the open connection reports every byte (`onbeat`), so its silence means something. */
  private watched(): boolean {
    const source = this.channel?.source;
    return !!source && 'onbeat' in source;
  }

  private beat(): void {
    this.lastBeat = Date.now();
  }

  private stopWatching(): void {
    if (this.watchTimer !== undefined) clearTimeout(this.watchTimer);
    if (this.checkTimer !== undefined) clearTimeout(this.checkTimer);
    this.watchTimer = undefined;
    this.checkTimer = undefined;
  }

  private watch(): void {
    if (this.watchTimer !== undefined) clearTimeout(this.watchTimer);
    this.lastTick = Date.now();
    this.watchTimer = setTimeout(() => this.tick(), WATCHDOG_TICK_MS);
  }

  private tick(): void {
    this.watchTimer = undefined;
    if (!this.watched()) return;
    const now = Date.now();
    // Far too late: the page was frozen or asleep, and what arrived meanwhile is still queued.
    if (now - this.lastTick > WATCHDOG_TICK_MS + SLEPT_SLACK_MS) this.check();
    else if (now - this.lastBeat > this.staleMs) {
      this.dead();
      return;
    }
    this.watch();
  }

  /** The open connection went silent: drop it and tell the owner, as after a reset. */
  private dead(): void {
    const channel = this.channel;
    if (!channel?.source) return;
    this.stopWatching();
    channel.source.close();
    channel.source = null;
    channel.handlers.onError?.(new Error(`no data from the daemon for ${Math.round((Date.now() - this.lastBeat) / 1000)} s`));
  }

  private connect(): void {
    const channel = this.channel;
    const url = this.url();
    if (!channel || !url) return;
    // Every key the open connection carries is still wanted and nothing new is: keep it.
    if (channel.source && !this.lingering.size && this.subs.size === this.connected.size && [...this.subs.keys()].every((key) => this.connected.has(key))) return;
    channel.source?.close();
    this.lingering.clear();
    if (this.pruneTimer !== undefined) clearTimeout(this.pruneTimer);
    this.pruneTimer = undefined;
    this.connected = new Set(this.subs.keys());
    this.opens += 1;
    const source = this.factory(url);
    channel.source = source;
    const current = () => this.channel === channel && channel.source === source;
    this.beat();
    if ('onbeat' in source) {
      source.onbeat = () => {
        if (current()) this.beat();
      };
      this.watch();
    } else this.stopWatching();
    source.onmessage = (event) => {
      if (!current()) return;
      this.beat();
      const seq = eventSeq(event.data);
      if (seq !== null && seq > channel.cursor) channel.cursor = seq;
      channel.handlers.onEvent();
    };
    source.addEventListener('output', (event) => {
      if (!current()) return;
      this.beat();
      let frame: Partial<OutputChunk> & { key?: string };
      try {
        frame = JSON.parse(event.data) as typeof frame;
      } catch {
        return;
      }
      if (frame.key === undefined || typeof frame.cursor !== 'number' || typeof frame.after !== 'number') return;
      const sub = this.subs.get(frame.key);
      if (!sub) {
        // A paused subscription: follow its cursor so the pane can take it back.
        const lingering = this.lingering.get(frame.key);
        if (lingering) lingering.cursor = frame.cursor;
        return;
      }
      sub.cursor = frame.cursor;
      sub.onChunk({ after: frame.after, tail: frame.tail ?? '', cursor: frame.cursor, truncated: frame.truncated === true });
    });
    source.addEventListener('activity', (event) => {
      if (!current()) return;
      this.beat();
      const panes = parseActivity(event.data);
      if (panes) channel.handlers.onActivity?.(panes);
    });
    source.onopen = () => {
      if (!current()) return;
      this.beat();
      channel.handlers.onOpen?.();
    };
    source.onerror = () => {
      if (!current()) return;
      this.stopWatching();
      channel.handlers.onError?.();
    };
  }
}

/** An `event: activity` frame's map, or null when it is not one. */
export function parseActivity(data: string): Record<string, AgentActivity> | null {
  let frame: { panes?: Record<string, { state?: unknown; since?: unknown; agent_id?: unknown }> };
  try {
    frame = JSON.parse(data) as typeof frame;
  } catch {
    return null;
  }
  if (!frame.panes || typeof frame.panes !== 'object') return null;
  const panes: Record<string, AgentActivity> = {};
  for (const [paneId, entry] of Object.entries(frame.panes)) {
    if ((entry.state !== 'working' && entry.state !== 'waiting') || typeof entry.since !== 'number' || typeof entry.agent_id !== 'string') continue;
    panes[paneId] = { state: entry.state, since: entry.since, agentId: entry.agent_id };
  }
  return panes;
}

function eventSeq(data: string): number | null {
  try {
    const seq = (JSON.parse(data) as { seq?: unknown }).seq;
    return typeof seq === 'number' ? seq : null;
  } catch {
    return null;
  }
}

/**
 * A server-sent event stream read with `fetch`, so every byte is seen
 * (`onbeat`), keepalive comments included. Unlike `EventSource` it never
 * retries by itself: an HTTP error, a reset or the end of the body fires
 * `onerror` once, and the owner reconnects.
 */
export class FetchEventSource implements EventSourceLike {
  onmessage: ((event: { data: string }) => void) | null = null;
  onopen: (() => void) | null = null;
  onerror: (() => void) | null = null;
  onbeat: (() => void) | null = null;
  private readonly listeners = new Map<string, Array<(event: { data: string }) => void>>();
  private readonly abort = new AbortController();
  private closed = false;

  constructor(url: string, fetchImpl: typeof fetch = (input, init) => fetch(input, init)) {
    void this.run(url, fetchImpl);
  }

  addEventListener(type: string, listener: (event: { data: string }) => void): void {
    this.listeners.set(type, [...(this.listeners.get(type) ?? []), listener]);
  }

  close(): void {
    this.closed = true;
    this.abort.abort();
  }

  private async run(url: string, fetchImpl: typeof fetch): Promise<void> {
    try {
      const res = await fetchImpl(url, { headers: { Accept: 'text/event-stream' }, cache: 'no-store', signal: this.abort.signal });
      if (!res.ok || !res.body) throw new Error(`stream ${res.status}`);
      if (this.closed) return;
      this.onopen?.();
      const reader = res.body.getReader();
      const decoder = new TextDecoder();
      const parser = new SseParser((type, data) => {
        if (this.closed) return;
        if (type === 'message') this.onmessage?.({ data });
        else for (const listener of this.listeners.get(type) ?? []) listener({ data });
      });
      for (;;) {
        const { done, value } = await reader.read();
        if (this.closed) return;
        if (done) break;
        this.onbeat?.();
        parser.push(decoder.decode(value, { stream: true }));
      }
      throw new Error('stream ended');
    } catch {
      if (this.closed) return;
      this.close();
      this.onerror?.();
    }
  }
}

/** The `text/event-stream` format (HTML, "Server-sent events"): fields, comments, dispatch on a blank line. */
export class SseParser {
  private buffer = '';
  private type = '';
  private data: string[] = [];

  constructor(private readonly dispatch: (type: string, data: string) => void) {}

  push(text: string): void {
    this.buffer += text;
    let start = 0;
    for (;;) {
      const lf = this.buffer.indexOf('\n', start);
      const cr = this.buffer.indexOf('\r', start);
      const end = cr >= 0 && (lf < 0 || cr < lf) ? cr : lf;
      // A \r last in the buffer may be the first half of \r\n.
      if (end < 0 || (end === cr && end === this.buffer.length - 1)) break;
      this.line(this.buffer.slice(start, end));
      start = end + (end === cr && this.buffer[end + 1] === '\n' ? 2 : 1);
    }
    this.buffer = this.buffer.slice(start);
  }

  private line(line: string): void {
    if (line === '') {
      if (this.data.length) this.dispatch(this.type || 'message', this.data.join('\n'));
      this.type = '';
      this.data = [];
      return;
    }
    if (line.startsWith(':')) return;
    const colon = line.indexOf(':');
    const field = colon < 0 ? line : line.slice(0, colon);
    let value = colon < 0 ? '' : line.slice(colon + 1);
    if (value.startsWith(' ')) value = value.slice(1);
    if (field === 'event') this.type = value;
    else if (field === 'data') this.data.push(value);
  }
}

/** `fetch` streaming where the browser has it (every current one), else `EventSource`, unwatched. */
function defaultSource(url: string): EventSourceLike {
  if (typeof ReadableStream !== 'undefined' && typeof TextDecoder !== 'undefined' && typeof AbortController !== 'undefined') return new FetchEventSource(url);
  return new EventSource(url) as unknown as EventSourceLike;
}

/** The app's stream: one per window. */
export const liveStream = new LiveStream();
