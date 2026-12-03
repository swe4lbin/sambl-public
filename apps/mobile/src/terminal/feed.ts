/*
 * One terminal's output (app-design, "Terminal"): a bounded `session-tail`
 * replay, then the bytes after its cursor pushed on the home's stream
 * (HomeSync.subscribePane). The daemon owns the byte boundary, so the cursor
 * is all a resume needs: after a drop, the background or a daemon restart the
 * stream reconnects with the cursor and the terminal gets exactly the bytes
 * it missed, never a redraw. Only lost bytes (the ring rotated past the
 * cursor, or another ring after a restart) replace the screen, flagged
 * `truncated` by the daemon.
 *
 * A chunk that does not start at the cursor (the subscription and the
 * terminal diverged) ends the subscription; one `session-tail` from the
 * cursor catches up, and a new subscription goes on from there.
 */
import type { PaneChunk, PaneSubscription } from '@/sync/home-sync';

/** The replay a terminal opens with (as the web phone client's). */
export const REPLAY_BYTES = 256 * 1024;
/** A failed first tail is tried again after this, doubling up to RETRY_MAX_MS. */
const RETRY_MS = 1_000;
const RETRY_MAX_MS = 15_000;

/** `session-tail`'s answer. */
export interface TailChunk {
  tail: string;
  cursor: number;
  truncated: boolean;
  /** The agent's process still runs. */
  alive?: boolean;
}

export interface FeedDeps {
  /** `session-tail` for the agent: up to `maxBytes`, after `after` when given. */
  tail: (maxBytes: number, after?: number) => Promise<TailChunk>;
  subscribe: (cursor: number, onChunk: (chunk: PaneChunk) => void, onDetach: () => void) => PaneSubscription;
  /** Output for the screen; `reset` replaces what it shows. */
  write: (data: string, reset: boolean) => void;
  onError?: (error: string | null) => void;
}

export interface FeedStats {
  tails: number;
  chunks: number;
  /** Times the screen was replaced (the first replay counts). */
  resets: number;
  /** Chunks that did not start at the cursor. */
  diverged: number;
  bytes: number;
}

const errorText = (e: unknown) => (e instanceof Error ? e.message : String(e));

export class TerminalFeed {
  readonly stats: FeedStats = { tails: 0, chunks: 0, resets: 0, diverged: 0, bytes: 0 };
  /** The byte the screen shows up to; null before the first replay. */
  cursor: number | null = null;
  private sub: PaneSubscription | null = null;
  private closed = false;
  private catching = false;
  private retryTimer: ReturnType<typeof setTimeout> | undefined;
  private retryMs = RETRY_MS;
  /** Bumped by every restart: answers of an older run are dropped. */
  private run = 0;

  constructor(private readonly deps: FeedDeps) {}

  /** Replays the tail, then follows the stream from its cursor. */
  async start(): Promise<void> {
    const run = this.run;
    try {
      const chunk = await this.deps.tail(REPLAY_BYTES);
      if (this.closed || run !== this.run) return;
      this.stats.tails += 1;
      this.retryMs = RETRY_MS;
      this.deps.onError?.(null);
      this.show(chunk.tail, true);
      this.cursor = chunk.cursor;
      this.follow();
    } catch (e) {
      if (this.closed || run !== this.run) return;
      this.deps.onError?.(errorText(e));
      this.retryTimer = setTimeout(() => void this.start(), this.retryMs);
      this.retryMs = Math.min(RETRY_MAX_MS, this.retryMs * 2);
    }
  }

  /** The page lost what it showed (a reloaded WebView): replay from scratch. */
  restart(): Promise<void> {
    this.run += 1;
    this.sub?.close();
    this.sub = null;
    clearTimeout(this.retryTimer);
    this.cursor = null;
    this.catching = false;
    return this.start();
  }

  close() {
    this.closed = true;
    clearTimeout(this.retryTimer);
    this.sub?.close();
    this.sub = null;
  }

  private follow() {
    if (this.closed || this.cursor === null) return;
    const run = this.run;
    this.sub = this.deps.subscribe(
      this.cursor,
      (chunk) => {
        if (run === this.run) this.onChunk(chunk);
      },
      () => {
        if (run === this.run) this.sub = null;
      },
    );
  }

  private onChunk(chunk: PaneChunk) {
    if (this.closed || this.catching || this.cursor === null) return;
    this.stats.chunks += 1;
    if (chunk.after !== this.cursor) {
      this.stats.diverged += 1;
      void this.catchUp();
      return;
    }
    this.show(chunk.tail, chunk.truncated);
    this.cursor = chunk.cursor;
  }

  /** One tail from the cursor, then a new subscription from where it ends. */
  private async catchUp() {
    const run = this.run;
    this.catching = true;
    this.sub?.close();
    this.sub = null;
    try {
      const chunk = await this.deps.tail(REPLAY_BYTES, this.cursor ?? undefined);
      if (this.closed || run !== this.run) return;
      this.stats.tails += 1;
      this.show(chunk.tail, chunk.truncated);
      this.cursor = chunk.cursor;
    } catch (e) {
      if (this.closed || run !== this.run) return;
      this.deps.onError?.(errorText(e));
    } finally {
      if (run === this.run) this.catching = false;
    }
    // Subscribed again from the cursor either way: the stream catches up whatever the tail did not.
    if (run === this.run) this.follow();
  }

  private show(data: string, reset: boolean) {
    if (reset) this.stats.resets += 1;
    this.stats.bytes += data.length;
    if (data || reset) this.deps.write(data, reset);
  }
}
