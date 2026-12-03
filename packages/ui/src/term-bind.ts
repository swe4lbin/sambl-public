/**
 * term-bind: live data for one xterm pane over the HTTP sidecar.
 *
 * Output: one bounded `session-tail` replay followed by cursor-based delta
 * polls. The daemon owns the byte boundary, so ring rotation and reconnects
 * never depend on string overlap guesses.
 *
 * Input: raw passthrough, strictly ordered. xterm onData chunks are queued
 * and sent as `session-send` with `raw: true` (verbatim bytes, no CRLF
 * appended), one request in flight at a time; chunks typed while a send is
 * in flight are concatenated whole (never split) into the next send, so
 * escape sequences stay intact and bytes never reorder at the PTY.
 * The PTY echo is the only echo, carried back by the next tail poll.
 *
 * Paste: Ctrl+V and Ctrl+Shift+V read the clipboard (`readClipboard`)
 * instead of sending ^V. Text goes through xterm's paste(), so it is
 * bracketed when the app asked for bracketed paste, and its bytes enter the
 * same queue as keystrokes. Keys typed while the clipboard read is pending
 * wait behind it, so a paste lands exactly where it was pressed. An
 * image-only clipboard in a Claude Code pane sends Claude Code's own image
 * paste key (Alt+V on Windows), and Claude Code reads the image itself.
 *
 * Attachments (`attach`, see attachments.ts): files copied in Explorer
 * paste their quoted paths; an image-only clipboard anywhere else (another
 * agent, or Claude Code from a window on another machine) is uploaded to
 * the daemon and its saved path pasted. Dropped files arrive through the
 * inserter handed to `onInserter`. Either way the paths take their place in
 * the same queue, as one bracketed paste and never with Enter; a failed
 * upload types nothing and is reported through `attach.onError`.
 *
 * Push: with `subscribe` (the window's `/stream`, see live-stream.ts) a
 * visible pane gets its output pushed from its cursor and does not poll;
 * the echo of typed input arrives the same way. A chunk whose `after` is
 * not the pane's cursor ends the subscription and the pane catches up with
 * one poll. Whenever no subscription is live (no stream open, the stream
 * dropped, or the pane was hidden and is catching up) the pane polls as
 * below and subscribes again after its next poll.
 *
 * Polling load: a pane polls every `pollMs` (100ms) only while it is
 * active, i.e. it produced output, received input, or took focus within
 * `activeMs`. After that the interval doubles per quiet poll, up to
 * `idlePollMs` (1s). Output or input snaps it back to `pollMs`; typing also
 * pulls immediately, so echo latency is unchanged. Panes whose `element` is
 * off screen (IntersectionObserver) or whose document is hidden stop polling
 * entirely and catch up with one pull when they become visible again.
 * `isVisible() === false` still selects `hiddenPollMs`.
 */

export interface ViewportSink {
  readonly buffer: {
    readonly active: { readonly baseY: number; readonly viewportY: number };
  };
  scrollToLine(line: number): void;
  scrollToBottom(): void;
}

export interface TermSink extends ViewportSink {
  write(data: string, callback?: () => void): void;
  reset(): void;
  onData(cb: (data: string) => void): { dispose(): void };
  /** xterm's paste(): converts newlines, brackets the text if the app enabled bracketed paste, and emits it through onData synchronously. */
  paste?(text: string): void;
  /**
   * Install a custom key handler (xterm's attachCustomKeyEventHandler): returning false keeps
   * xterm from handling the key. Not xterm's own `onKey` event, so a bare Terminal has none.
   */
  addKeyHandler?(handler: (event: KeyboardEvent) => boolean): { dispose(): void };
  /** xterm's onScroll and onRender; with both, the pane keeps to the bottom (`followBottom`). */
  onScroll?(listener: () => void): { dispose(): void };
  onRender?(listener: () => void): { dispose(): void };
}

/** What Ctrl+V found on the clipboard. `image` and `files` are only looked up when asked for. */
export interface ClipboardContent {
  text: string;
  image: boolean;
  /** Paths of files copied in Explorer, on the machine this window runs on. */
  files?: string[];
  /** Read the clipboard image as a PNG (null if it is gone). */
  readImage?: () => Promise<Blob | null>;
}

/** Attaching files to the pane (attachments.ts). */
export interface AttachDeps {
  /** This window runs on the daemon's machine: its local paths are the agent's. */
  local: () => boolean;
  /** Upload a file for the pane; resolves to its saved absolute path. */
  upload: (file: Blob, name: string) => Promise<string>;
  /** Uploads in flight for the pane. */
  onUploading?: (count: number) => void;
  /** An attachment failed (null: the next one worked). Nothing was typed for it. */
  onError?: (message: string | null) => void;
  /** File name for an uploaded clipboard image. */
  imageName?: () => string;
}

/** A path on the daemon's machine, or a file to upload first. */
export type InsertItem = { path: string } | { file: Blob; name: string };

/** Types the paths of `items` (or `text`, when there are none) at this point of the input queue. */
export type Inserter = (items: InsertItem[], text?: string) => void;

/** A path as typed into a terminal: double-quoted when it holds spaces or shell punctuation. */
export function quotePath(path: string): string {
  return /[\s"'&()[\]{}^=;!,`$%@#|<>]/.test(path) ? `"${path.replace(/"/g, '')}"` : path;
}

/**
 * Claude Code's image paste key on Windows (`chat:imagePaste` is alt+v on
 * Windows and WSL, ctrl+v elsewhere). Alt+V reaches the PTY as ESC v.
 */
export const CLAUDE_IMAGE_PASTE_KEY = '\x1bv';

/** Ctrl+V or Ctrl+Shift+V. The physical V key counts on layouts without a Latin v. */
export function isPasteKey(event: Pick<KeyboardEvent, 'key' | 'code' | 'ctrlKey' | 'altKey' | 'metaKey'>): boolean {
  if (!event.ctrlKey || event.altKey || event.metaKey) return false;
  if (event.key === 'v' || event.key === 'V') return true;
  return event.code === 'KeyV' && !/^[a-z]$/i.test(event.key);
}


/** Run a synchronous layout change without changing what the user is viewing. */
export function preserveViewport(term: ViewportSink, action: () => void): void {
  const { baseY, viewportY } = term.buffer.active;
  const wasAtBottom = viewportY === baseY;
  action();
  // Each scroll call repaints every row, so only move when it changed.
  const now = term.buffer.active;
  if (wasAtBottom) {
    if (now.viewportY !== now.baseY) term.scrollToBottom();
  } else if (now.viewportY !== viewportY) term.scrollToLine(viewportY);
}

/** How long after a wheel, scroll key, touch or pointer release a viewport move counts as the user's. */
const USER_SCROLL_MS = 600;

/** xterm's own scroll keys (Shift+PageUp and the like). */
function isScrollKey(event: KeyboardEvent): boolean {
  return event.shiftKey && ['PageUp', 'PageDown', 'Home', 'End', 'ArrowUp', 'ArrowDown'].includes(event.key);
}

interface BottomFollower {
  /** The pane shows its newest output: only the user scrolled it away from there. */
  following(): boolean;
  dispose(): void;
}

/**
 * Keep a terminal at the bottom unless the user scrolls it up. xterm 6 can
 * move the viewport up by itself: it sizes its scroll area from the
 * renderer's dimensions, which lag behind a resize while the terminal is
 * hidden or the machine is busy, so the scroll position it sets is clamped
 * and comes back to it as a scroll of the user's. From then on it no longer
 * follows output, and the pane shows old lines while the newest arrive below
 * the view (a replay that lands while the pane is parked, then a resize).
 * So only a gesture on `element` (wheel, scroll keys, touch, pointer) may
 * leave the bottom; any other move up is undone at the next render.
 */
function followBottom(term: TermSink, element?: Element): BottomFollower | null {
  if (!term.onScroll || !term.onRender) return null;
  let following = true;
  let snap = false;
  let userUntil = 0;
  let pointerDown = false;
  const user = () => pointerDown || Date.now() < userUntil;
  const mark = () => { userUntil = Date.now() + USER_SCROLL_MS; };
  const atBottom = () => term.buffer.active.viewportY >= term.buffer.active.baseY;
  const scrolls = term.onScroll(() => {
    if (atBottom()) {
      following = true;
      snap = false;
    } else if (user()) {
      following = false;
      snap = false;
    } else if (following) snap = true;
  });
  const renders = term.onRender(() => {
    if (!snap) return;
    snap = false;
    if (following && !atBottom() && !user()) term.scrollToBottom();
  });
  const onKey = (event: Event) => { if (isScrollKey(event as KeyboardEvent)) mark(); };
  const onPointerDown = () => { pointerDown = true; mark(); };
  const onPointerUp = () => { if (pointerDown) { pointerDown = false; mark(); } };
  const win = typeof window === 'undefined' ? null : window;
  element?.addEventListener('wheel', mark, { capture: true, passive: true });
  element?.addEventListener('touchmove', mark, { capture: true, passive: true });
  element?.addEventListener('keydown', onKey, true);
  element?.addEventListener('pointerdown', onPointerDown, true);
  win?.addEventListener('pointerup', onPointerUp, true);
  win?.addEventListener('pointercancel', onPointerUp, true);
  return {
    following: () => following,
    dispose: () => {
      scrolls.dispose();
      renders.dispose();
      element?.removeEventListener('wheel', mark, true);
      element?.removeEventListener('touchmove', mark, true);
      element?.removeEventListener('keydown', onKey, true);
      element?.removeEventListener('pointerdown', onPointerDown, true);
      win?.removeEventListener('pointerup', onPointerUp, true);
      win?.removeEventListener('pointercancel', onPointerUp, true);
    },
  };
}

function writePreservingViewport(term: TermSink, data: string, follower: BottomFollower | null): Promise<void> {
  const { baseY, viewportY } = term.buffer.active;
  const wasAtBottom = follower ? follower.following() : viewportY === baseY;
  return new Promise<void>((resolve) => {
    term.write(data, () => {
      const active = term.buffer.active;
      // Following the output: stay at the bottom, also when xterm moved the
      // view up by itself during the write.
      if (follower?.following()) {
        if (active.viewportY !== active.baseY) term.scrollToBottom();
        resolve();
        return;
      }
      // A queued xterm write may finish after the user has scrolled. Never
      // override that newer intent. Restore only when the write itself left the
      // viewport at the bottom. A pane that was at the bottom is already
      // there (scrolling it again would only repaint every row).
      if (active.viewportY === active.baseY && !wasAtBottom) {
        term.scrollToLine(Math.min(viewportY, active.baseY));
      }
      resolve();
    });
  });
}

export interface TailChunk {
  tail: string;
  cursor: number;
  truncated: boolean;
}

/** Output pushed over the stream: the bytes after `after`. */
export interface StreamChunk extends TailChunk {
  after: number;
}

export interface OutputSubscription {
  close(): void;
}

export interface BindDeps {
  tail: (agentId: string, after?: number) => Promise<TailChunk>;
  send: (agentId: string, text: string) => Promise<unknown>;
  /**
   * Push output from `cursor` instead of polling for it. Returns null while
   * nothing can push (no stream open); `onDetach` fires if the push stops.
   * The pane polls whenever it has no subscription.
   */
  subscribe?: (
    agentId: string,
    cursor: number,
    onChunk: (chunk: StreamChunk) => void,
    onDetach: () => void,
  ) => OutputSubscription | null;
  /** Poll interval while the pane is active. Default 100ms. */
  pollMs?: number;
  /** Upper bound of the idle backoff. Default 1000ms. */
  idlePollMs?: number;
  /** How long output, input or focus keeps a pane active. Default 2000ms. */
  activeMs?: number;
  /** Poll interval while `isVisible` reports false. Default 1000ms. */
  hiddenPollMs?: number;
  isVisible?: () => boolean;
  /**
   * True while the daemon is unreachable (the window is offline): the pane
   * stays bound with its scrollback and cursor but does not poll, and
   * resumes from its cursor once this turns false.
   */
  suspended?: () => boolean;
  /** A keystroke batch the daemon refused or never got (error), or the next one that arrived (null). */
  onSendError?: (error: unknown) => void;
  /** The pane's element. Polling pauses while it is not on screen. */
  element?: Element;
  /**
   * Read the clipboard for Ctrl+V; `image` asks whether it holds an image.
   * Without it (or without `term.paste`/`term.addKeyHandler`) Ctrl+V reaches the PTY as ^V.
   */
  readClipboard?: (image: boolean) => Promise<ClipboardContent>;
  /** The pane runs Claude Code, so an image-only clipboard pastes with its image key. */
  isClaudeCode?: () => boolean;
  /** Uploads for pasted images and files; without it they paste nothing (or Alt+V in Claude Code). */
  attach?: AttachDeps;
  /** Receives the pane's inserter once bound (drops); needs `term.paste`. */
  onInserter?: (insert: Inserter) => void;
  signal?: AbortSignal;
}

export async function bindLive(
  term: TermSink,
  agentId: string,
  deps: BindDeps,
): Promise<() => void> {
  const pollMs = deps.pollMs ?? 100;
  const idlePollMs = Math.max(pollMs, deps.idlePollMs ?? 1000);
  const activeMs = deps.activeMs ?? 2000;
  const hiddenPollMs = deps.hiddenPollMs ?? 1000;
  let cursor: number | undefined;
  let stopped = deps.signal?.aborted ?? false;
  let pulling = false;
  let pullAgain = false;
  let timer: number | undefined;
  let sub: { dispose(): void } | undefined;
  let sendPending = '';
  let sendInFlight = false;
  let sendFailed = false;
  // Pushed output. `listenGen` changes whenever a subscription ends, so
  // chunks still queued from it are dropped; `writes` orders chunk writes,
  // and pulls and new subscriptions wait for it.
  let listening: OutputSubscription | undefined;
  let listenGen = 0;
  let listenQueued = false;
  let writes: Promise<void> = Promise.resolve();
  let queued = 0;
  const enqueue = (task: () => Promise<void> | void): void => {
    queued += 1;
    writes = writes.then(task).catch(() => {}).finally(() => {
      queued -= 1;
    });
  };
  let docHidden = typeof document !== 'undefined' && document.visibilityState === 'hidden';
  let onScreen = true;
  const isPaused = (): boolean => docHidden || !onScreen;

  const flushSend = (): void => {
    if (sendInFlight || stopped || sendPending.length === 0) return;
    const batch = sendPending;
    sendPending = '';
    sendInFlight = true;
    deps.send(agentId, batch)
      .then(() => {
        if (sendFailed) {
          sendFailed = false;
          deps.onSendError?.(null);
        }
      }, (error: unknown) => {
        // Input is keystrokes: replaying a failed batch later could fire
        // stale commands. Drop it, but say so; the next keystroke sends normally.
        sendFailed = true;
        if (!stopped) deps.onSendError?.(error);
      })
      .finally(() => {
        sendInFlight = false;
        flushSend();
      });
  };

  const unlisten = (): void => {
    listenGen += 1;
    const current = listening;
    listening = undefined;
    current?.close();
  };

  const cleanups: Array<() => void> = [];
  const stop = (): void => {
    stopped = true;
    if (timer !== undefined) {
      clearInterval(timer);
      timer = undefined;
    }
    unlisten();
    for (const cleanup of cleanups.splice(0)) cleanup();
    sub?.dispose();
    sub = undefined;
    sendPending = '';
    deps.signal?.removeEventListener('abort', stop);
  };
  deps.signal?.addEventListener('abort', stop, { once: true });
  if (stopped) return stop;

  // A bind is a complete reconstruction from the daemon's bounded replay.
  // Never append a new agent/reconnect replay to stale xterm contents.
  term.reset();
  const follower = followBottom(term, deps.element);
  if (follower) cleanups.push(() => follower.dispose());

  // Activity bookkeeping for the backoff. `idleGap` is the current gap
  // between polls once the pane has been quiet for `activeMs`.
  let lastActive = Date.now();
  let lastPullAt = 0;
  let idleGap = pollMs;
  const markActive = (): void => {
    lastActive = Date.now();
    idleGap = pollMs;
  };

  const pull = async (): Promise<void> => {
    // A pushed chunk still being written must land before the cursor is read.
    if (queued > 0) await writes;
    const after = cursor;
    lastPullAt = Date.now();
    const chunk = await deps.tail(agentId, after);
    if (stopped) return;
    if (chunk.tail) markActive();
    else if (Date.now() - lastActive >= activeMs) idleGap = Math.min(idlePollMs, idleGap * 2);
    // If the daemon rotated past our cursor, appending the available suffix
    // to stale screen state would duplicate/corrupt the display. Rebuild it.
    if (after !== undefined && chunk.truncated) term.reset();
    if (chunk.tail) await writePreservingViewport(term, chunk.tail, follower);
    if (!stopped) cursor = chunk.cursor;
  };

  try {
    await pull();
  } catch (error) {
    stop();
    throw error;
  }
  if (stopped) return stop;

  // Tail requests and their xterm writes form one serialized stream. Slow
  // polls coalesce instead of racing a cursor backwards or reordering writes.
  const requestPull = (): void => {
    if (stopped) return;
    if (pulling) {
      pullAgain = true;
      return;
    }
    pulling = true;
    pull().catch(() => {}).finally(() => {
      pulling = false;
      if (pullAgain) {
        pullAgain = false;
        requestPull();
      } else listen();
    });
  };

  const applyChunk = async (gen: number, chunk: StreamChunk): Promise<void> => {
    if (stopped || gen !== listenGen) return;
    if (chunk.after !== cursor) {
      // The push diverged from what this pane shows: catch up by polling.
      unlisten();
      requestPull();
      return;
    }
    markActive();
    if (chunk.truncated) term.reset();
    if (chunk.tail) await writePreservingViewport(term, chunk.tail, follower);
    if (!stopped) cursor = chunk.cursor;
  };

  const canListen = (): boolean =>
    !!deps.subscribe && !stopped && !listening && !listenQueued && !pulling && !isPaused() && cursor !== undefined;
  // Subscribe from the cursor every earlier write has reached.
  const listen = (): void => {
    if (!canListen()) return;
    listenQueued = true;
    enqueue(() => {
      listenQueued = false;
      if (!canListen() || cursor === undefined || !deps.subscribe) return;
      const gen = ++listenGen;
      const subscription = deps.subscribe(
        agentId,
        cursor,
        (chunk) => enqueue(() => applyChunk(gen, chunk)),
        () => {
          if (gen !== listenGen) return;
          // The stream went away: the poll timer takes over until it is back.
          listening = undefined;
          listenGen += 1;
          markActive();
        },
      );
      if (subscription) listening = subscription;
    });
  };

  // The timer ticks at `pollMs`; each tick polls only once the current gap
  // has elapsed. Half a tick of slack absorbs timer jitter. A pane whose
  // output is pushed does not poll.
  const tick = (): void => {
    if (listening || deps.suspended?.()) return;
    let gap: number;
    if (deps.isVisible && !deps.isVisible()) gap = hiddenPollMs;
    else if (Date.now() - lastActive < activeMs) gap = pollMs;
    else gap = idleGap;
    if (Date.now() - lastPullAt >= gap - pollMs / 2) requestPull();
  };

  // Off-screen panes neither poll nor subscribe. Visibility comes from the
  // DOM, not from view state, so every caller gets it by passing `element`.
  const setPaused = (): void => {
    if (stopped) return;
    const paused = isPaused();
    if (paused && timer !== undefined) {
      clearInterval(timer);
      timer = undefined;
      unlisten();
    } else if (!paused && timer === undefined) {
      markActive();
      requestPull();
      timer = setInterval(tick, pollMs);
    }
  };
  if (typeof document !== 'undefined') {
    const onVisibility = (): void => {
      docHidden = document.visibilityState === 'hidden';
      setPaused();
    };
    document.addEventListener('visibilitychange', onVisibility);
    cleanups.push(() => document.removeEventListener('visibilitychange', onVisibility));
  }
  const el = deps.element;
  if (el && typeof IntersectionObserver === 'function') {
    const observer = new IntersectionObserver((entries) => {
      const last = entries[entries.length - 1];
      if (!last) return;
      onScreen = last.isIntersecting;
      setPaused();
    });
    observer.observe(el);
    cleanups.push(() => observer.disconnect());
  }
  if (el) {
    // Taking focus signals imminent typing: poll fast right away.
    el.addEventListener('focusin', markActive);
    cleanups.push(() => el.removeEventListener('focusin', markActive));
  }
  if (!docHidden) {
    timer = setInterval(tick, pollMs);
    listen();
  }
  const sendInput = (data: string): void => {
    sendPending += data;
    markActive();
    flushSend();
    // A pushed pane gets the echo from the stream.
    if (!listening && !deps.suspended?.()) requestPull();
  };

  // Input behind a paste whose clipboard read has not finished, in typing
  // order. `direct` is set while a settled paste runs: term.paste() emits
  // through onData synchronously, and those bytes belong at the paste's place.
  interface PendingPaste { settled: boolean; run: () => void }
  const held: Array<string | PendingPaste> = [];
  let direct = false;
  const releaseHeld = (): void => {
    while (held.length > 0 && !stopped) {
      const head = held[0]!;
      if (typeof head === 'string') {
        held.shift();
        sendInput(head);
        continue;
      }
      if (!head.settled) return;
      held.shift();
      direct = true;
      try {
        head.run();
      } catch {
        // A paste that fails is lost; the input behind it still goes.
      } finally {
        direct = false;
      }
    }
  };
  cleanups.push(() => { held.length = 0; });

  sub = term.onData((data) => {
    if (data.length === 0 || stopped) return;
    if (held.length > 0 && !direct) held.push(data);
    else sendInput(data);
  });

  const readClipboard = deps.readClipboard;
  const paste = term.paste?.bind(term);
  const attach = deps.attach;

  // One slot in the queue whose content `work` decides; input behind it waits.
  const queueSlot = (work: () => Promise<(() => void) | undefined>): void => {
    markActive();
    const pending: PendingPaste = { settled: false, run: () => {} };
    held.push(pending);
    work()
      .then((run) => { if (run) pending.run = run; }, () => {
        // No clipboard access, or nothing to attach: the slot types nothing.
      })
      .finally(() => {
        pending.settled = true;
        releaseHeld();
      });
  };

  // Paths for `items`, uploading the files. Files that fail are reported
  // and left out; the others still go.
  let uploading = 0;
  const resolvePaths = async (items: InsertItem[]): Promise<string[]> => {
    const results = await Promise.all(items.map(async (item) => {
      if ('path' in item) return item.path;
      if (!attach) return null;
      uploading += 1;
      attach.onUploading?.(uploading);
      try {
        return await attach.upload(item.file, item.name);
      } catch (error) {
        if (!stopped) attach.onError?.(error instanceof Error ? error.message : String(error));
        return null;
      } finally {
        uploading -= 1;
        if (!stopped) attach.onUploading?.(uploading);
      }
    }));
    const paths = results.filter((path): path is string => !!path);
    if (!stopped && paths.length === items.length && items.some((item) => 'file' in item)) attach?.onError?.(null);
    return paths;
  };
  const pasteRun = (text: string): (() => void) | undefined => (text && paste ? () => paste(text) : undefined);
  const pathsRun = (paths: string[]): (() => void) | undefined => pasteRun(paths.map(quotePath).join(' '));

  if (paste) {
    deps.onInserter?.((items, text) => {
      if (stopped || (items.length === 0 && !text)) return;
      queueSlot(async () => (items.length ? pathsRun(await resolvePaths(items)) : pasteRun(text ?? '')));
    });
  }

  if (readClipboard && paste && term.addKeyHandler) {
    const local = (): boolean => attach?.local() ?? true;
    const fromClipboard = async (): Promise<(() => void) | undefined> => {
      const claude = deps.isClaudeCode?.() ?? false;
      const clip = await readClipboard(claude || !!attach);
      if (clip.text) return pasteRun(clip.text);
      if (clip.files?.length && attach && local()) return pathsRun(clip.files);
      if (!clip.image) return undefined;
      // Claude Code on this machine reads the clipboard image itself.
      if (claude && local()) return () => sendInput(CLAUDE_IMAGE_PASTE_KEY);
      if (!attach || !clip.readImage) return undefined;
      const png = await clip.readImage();
      if (!png) return undefined;
      return pathsRun(await resolvePaths([{ file: png, name: attach.imageName?.() ?? 'pasted-image.png' }]));
    };
    const queuePaste = (): void => queueSlot(fromClipboard);
    // Cancelling the keydown also cancels the browser's own paste. Should a
    // paste event still arrive for that key, it must not reach xterm, which
    // would paste the same text again.
    let swallowPasteUntil = 0;
    const keys = term.addKeyHandler((event) => {
      if (!isPasteKey(event)) return true;
      event.preventDefault();
      if (event.type === 'keydown' && !stopped) {
        swallowPasteUntil = Date.now() + 500;
        queuePaste();
      }
      // keypress and keyup of the paste key are not input either.
      return false;
    });
    cleanups.push(() => keys.dispose());
    if (el) {
      const onPaste = (event: Event): void => {
        if (Date.now() >= swallowPasteUntil) return;
        event.preventDefault();
        event.stopImmediatePropagation();
      };
      el.addEventListener('paste', onPaste, true);
      cleanups.push(() => el.removeEventListener('paste', onPaste, true));
    }
  }
  return stop;
}

/*
 * PTY size arbitration. Every window of the app can show the same session,
 * so each one would otherwise push its own size to the shared PTY, and
 * ConPTY repaints on every resize. A window sends `session-resize` for a
 * session only while it holds the session's claim, shows the pane (a real
 * box) and is visible and focused. It takes the claim when the user clicks
 * or types in the pane there, or when no window holds it yet. So hidden panes
 * and background windows never touch the PTY, and merely focusing another
 * window, or a view focusing its terminal, does not start a resize fight. Claims and the last size sent are
 * shared through a BroadcastChannel (a new window asks for them), so an
 * unchanged size, such as after an owner change, sends nothing.
 */
export interface PtySizeGate {
  /** The pane has an owner on screen with a non-zero box. */
  shown: boolean;
  /** The pane's window is visible and focused. */
  active: boolean;
  /**
   * The PTY's real size as the daemon last recorded it. When it differs,
   * the size goes out even if this app thinks it already sent it: another
   * device (the phone) or a respawn changed it, and output drawn for another
   * width garbles the pane.
   */
  actual?: { cols: number; rows: number };
}

export interface PtySizeChannel {
  postMessage(message: unknown): void;
  onmessage: ((event: { data: unknown }) => void) | null;
}

export interface PtySizer {
  /** Send cols×rows for a session if this window may and the PTY is at another size. */
  publish(agentId: string, cols: number, rows: number, gate: PtySizeGate): boolean;
  /** The user interacted with the session's pane here: this window sizes it from now on. True if it just took the claim. */
  claim(agentId: string): boolean;
  /** Whether this window holds (or may take) the session's claim. */
  owns(agentId: string): boolean;
  /** The size this app last saw sent to a session's PTY, from any window. */
  known(agentId: string): { cols: number; rows: number } | undefined;
  /** Hand every claim back, e.g. when the window closes. */
  release(): void;
}

type SizeMessage =
  | { type: 'size'; agentId: string; cols: number; rows: number }
  | { type: 'claim'; agentId: string; window: string }
  | { type: 'release'; window: string }
  | { type: 'hello'; window: string }
  | { type: 'state'; to: string; claims: [string, string][]; sizes: [string, { cols: number; rows: number }][] };

export function createPtySizer(
  send: (agentId: string, cols: number, rows: number) => Promise<unknown>,
  channel?: PtySizeChannel,
  self: string = Math.random().toString(36).slice(2),
): PtySizer {
  const sizes = new Map<string, { cols: number; rows: number }>();
  const owners = new Map<string, string>();
  const post = (message: SizeMessage) => {
    try { channel?.postMessage(message); } catch { /* closed channel */ }
  };
  const claim = (agentId: string) => {
    if (owners.get(agentId) === self) return false;
    owners.set(agentId, self);
    post({ type: 'claim', agentId, window: self });
    return true;
  };
  if (channel) {
    channel.onmessage = (event) => {
      const m = event.data as SizeMessage | null;
      if (!m || typeof m !== 'object') return;
      if (m.type === 'size') sizes.set(m.agentId, { cols: m.cols, rows: m.rows });
      else if (m.type === 'claim') owners.set(m.agentId, m.window);
      else if (m.type === 'release') {
        for (const [agentId, owner] of owners) if (owner === m.window) owners.delete(agentId);
      } else if (m.type === 'hello') {
        post({
          type: 'state',
          to: m.window,
          claims: [...owners].filter(([, owner]) => owner === self),
          sizes: [...sizes],
        });
      } else if (m.type === 'state' && m.to === self) {
        for (const [agentId, owner] of m.claims) if (!owners.has(agentId)) owners.set(agentId, owner);
        for (const [agentId, size] of m.sizes) if (!sizes.has(agentId)) sizes.set(agentId, size);
      }
    };
    post({ type: 'hello', window: self });
  }
  const owns = (agentId: string) => (owners.get(agentId) ?? self) === self;
  return {
    publish(agentId, cols, rows, gate) {
      if (!gate.shown || !gate.active || !owns(agentId) || cols <= 0 || rows <= 0) return false;
      claim(agentId);
      const last = sizes.get(agentId);
      const actualDiffers = !!gate.actual && (gate.actual.cols !== cols || gate.actual.rows !== rows);
      if (last?.cols === cols && last.rows === rows && !actualDiffers) return false;
      const size = { cols, rows };
      sizes.set(agentId, size);
      post({ type: 'size', agentId, cols, rows });
      send(agentId, cols, rows).catch(() => {
        // The PTY kept its old size, so let the next fit try again.
        if (sizes.get(agentId) === size) sizes.delete(agentId);
      });
      return true;
    },
    claim,
    owns,
    known: (agentId) => sizes.get(agentId),
    release() {
      for (const [agentId, owner] of owners) if (owner === self) owners.delete(agentId);
      post({ type: 'release', window: self });
    },
  };
}
