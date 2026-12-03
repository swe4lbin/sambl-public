/*
 * The app's side of the terminal bridge (protocol.ts). Output is coalesced:
 * whatever arrives within one frame goes to the page as one `write`. Flow
 * control keeps a fast agent from flooding the page: at most `maxInFlight`
 * bytes are sent and not yet parsed (acked) by xterm; the rest waits here,
 * concatenated, and goes in one message once the page catches up. A reset
 * (a replay of the whole tail) drops whatever still waits: it is older than
 * the replay.
 */
import { parseFromPage, type FromPage, type PageTheme, type ToPage } from './protocol';

export const MAX_IN_FLIGHT = 256 * 1024;

export interface BridgeOptions {
  /** Runs `fn` on the next frame (requestAnimationFrame); returns a cancel. */
  schedule?: (fn: () => void) => () => void;
  /** The page's other messages (scroll, error). */
  onMessage?: (message: FromPage) => void;
  maxInFlight?: number;
}

export interface BridgeView {
  cols: number;
  rows: number;
  fontSize: number;
  theme: PageTheme;
  follow: boolean;
}

const nextFrame = (fn: () => void) => {
  const raf = globalThis.requestAnimationFrame;
  if (typeof raf === 'function') {
    const id = raf(fn);
    return () => globalThis.cancelAnimationFrame?.(id);
  }
  const id = setTimeout(fn, 16);
  return () => clearTimeout(id);
};

export class TermBridge {
  /** Counters for tests and the e2e. */
  readonly stats = { posts: 0, writes: 0, bytes: 0, resets: 0 };
  private ready = false;
  private view: BridgeView;
  private pending = '';
  private pendingReset = false;
  private inFlight = 0;
  private cancel: (() => void) | null = null;
  private readonly schedule: (fn: () => void) => () => void;
  private readonly maxInFlight: number;
  /** Sends one message to the page; set by the view that hosts it (`connect`). */
  private target: ((message: string) => void) | null = null;
  private listeners = new Set<(message: FromPage) => void>();

  constructor(view: BridgeView, private readonly options: BridgeOptions = {}) {
    this.view = { ...view };
    this.schedule = options.schedule ?? nextFrame;
    this.maxInFlight = options.maxInFlight ?? MAX_IN_FLIGHT;
  }

  /** Output for the page; with `reset`, it replaces the screen. */
  write(data: string, reset = false) {
    if (reset) {
      this.pending = data;
      this.pendingReset = true;
    } else {
      if (!data) return;
      this.pending += data;
    }
    this.kick();
  }

  setSize(cols: number, rows: number) {
    if (cols === this.view.cols && rows === this.view.rows) return;
    this.view = { ...this.view, cols, rows };
    this.send({ type: 'size', cols, rows });
  }

  setFollow(on: boolean) {
    this.view = { ...this.view, follow: on };
    this.send({ type: 'follow', on });
  }

  toBottom() {
    this.send({ type: 'bottom' });
  }

  private copies = 0;

  /** The page's selected text, or the lines in view; null when the page does not answer within `ms`. */
  requestText(ms = 2_000): Promise<{ text: string; selection: boolean } | null> {
    if (!this.ready) return Promise.resolve(null);
    const id = ++this.copies;
    return new Promise((resolve) => {
      const timer = setTimeout(() => {
        off();
        resolve(null);
      }, ms);
      const off = this.connectMessages((message) => {
        if (message.type !== 'text' || message.id !== id) return;
        clearTimeout(timer);
        off();
        resolve({ text: message.text, selection: message.selection });
      });
      this.send({ type: 'copy', id });
    });
  }

  /** A message from the page (a WebView `onMessage`, a window `message`). */
  receive(raw: unknown) {
    const message = parseFromPage(raw);
    if (!message) return;
    if (message.type === 'ready') {
      // A (re)loaded page knows nothing: init, then everything from the start again is the caller's (it replays on `onMessage`).
      this.ready = true;
      this.inFlight = 0;
      this.post({ type: 'init', ...this.view });
      this.kick();
    } else if (message.type === 'ack') {
      this.inFlight = Math.max(0, this.inFlight - message.bytes);
      this.kick();
    } else if (message.type === 'scroll') {
      this.view = { ...this.view, follow: message.follow };
    }
    this.options.onMessage?.(message);
    for (const listener of this.listeners) listener(message);
  }

  /**
   * The view hosting the page hands in how to post to it; the returned function detaches it. The
   * page counts as ready until it says `ready` again (a reattached view keeps its page; a new page
   * announces itself).
   */
  connect(post: (message: string) => void): () => void {
    this.target = post;
    this.kick();
    return () => {
      if (this.target !== post) return;
      this.target = null;
      this.cancel?.();
      this.cancel = null;
    };
  }

  /** Every page message, besides `options.onMessage`; returns the unsubscribe. */
  connectMessages(listener: (message: FromPage) => void): () => void {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  }

  /** Bytes sent and not yet parsed by the page. */
  get unacked() {
    return this.inFlight;
  }

  private send(message: ToPage) {
    if (this.ready) this.post(message);
  }

  private post(message: ToPage) {
    if (!this.target) return;
    this.stats.posts += 1;
    this.target(JSON.stringify(message));
  }

  private kick() {
    if (!this.ready || !this.target || this.cancel || (!this.pending && !this.pendingReset)) return;
    this.cancel = this.schedule(() => {
      this.cancel = null;
      this.flush();
    });
  }

  private flush() {
    if (!this.ready || !this.target) return;
    // A reset goes regardless: it replaces whatever the page still parses.
    if (!this.pendingReset && this.inFlight >= this.maxInFlight) return;
    const data = this.pending;
    const reset = this.pendingReset;
    this.pending = '';
    this.pendingReset = false;
    if (!data && !reset) return;
    this.inFlight += data.length;
    this.stats.writes += 1;
    this.stats.bytes += data.length;
    if (reset) this.stats.resets += 1;
    this.post(reset ? { type: 'write', data, reset: true } : { type: 'write', data });
  }
}
