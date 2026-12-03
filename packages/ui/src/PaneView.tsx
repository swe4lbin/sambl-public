import { memo, useLayoutEffect, useRef, useState } from 'react';
import { Terminal } from '@xterm/xterm';
import { TERMINAL_OPTIONS } from './term-options';
import { FitAddon } from '@xterm/addon-fit';
import { SerializeAddon } from '@xterm/addon-serialize';
import '@xterm/xterm/css/xterm.css';
import { usePool } from './store';
import { bindLive, createPtySizer, preserveViewport, type Inserter, type PtySizeChannel, type PtySizer } from './term-bind';
import { daemonBase, resizeSession, sendSession, subscribePaneOutput, tailSession } from './daemon';
import { readClipboard } from './clipboard';
import { DEFAULT_ATTACHMENT_MAX_MB, dragHasAttachable, dropItems, pastedImageName, uiOnDaemonMachine, uploadAttachment } from './attachments';
import { limiter } from './limit';
import { paneLinkProvider } from './term-links';

const REPLAY_BYTES = 256 * 1024;
/**
 * xterms kept per window. Each holds up to 5000 lines of scrollback, so
 * terminals parked off screen (other plans' panes) beyond this many are
 * disposed, least recently shown first; showing one again replays it from
 * the daemon. Mounted terminals are never disposed for the cap.
 */
export const TERM_CAP = 12;
/**
 * Replays and catch-up polls in flight at once, across every pane. After a
 * reconnect a dozen panes would otherwise each hold a connection of the
 * six a WebView has per host, and keystrokes would wait behind them.
 */
const TAIL_SLOTS = 2;
const tailSlots = limiter(TAIL_SLOTS);
const BIND_RETRY_MS = [300, 1_000, 2_500];
/** A PTY resize waits for the layout to settle: every resize makes ConPTY repaint. */
const RESIZE_SETTLE_MS = 150;

type PoolSnapshot = ReturnType<typeof usePool.getState>;
interface Overlay {
  hasOutput: boolean;
  bindErr: string | null;
  sendErr: string | null;
  /** Files being uploaded for a paste or drop. */
  uploading: number;
  /** The last attachment that failed; nothing was typed for it. */
  attachErr: string | null;
  /** Files are dragged over the pane. */
  dropping: boolean;
}
const NO_OUTPUT: Overlay = { hasOutput: false, bindErr: null, sendErr: null, uploading: 0, attachErr: null, dropping: false };
/** How long an attachment error stays on the pane. */
const ATTACH_ERROR_MS = 10_000;

function inTauri(): boolean {
  return (globalThis as typeof globalThis & { isTauri?: boolean }).isTauri === true;
}

function openSizeChannel(): PtySizeChannel | undefined {
  if (typeof BroadcastChannel !== 'function') return undefined;
  try {
    const channel = new BroadcastChannel('sambl-pty-size');
    // Node's channel (tests) would otherwise keep the process alive.
    (channel as unknown as { unref?: () => void }).unref?.();
    return channel as unknown as PtySizeChannel;
  } catch {
    return undefined;
  }
}

const sizeChannel = openSizeChannel();
const newSizer = () => createPtySizer((agentId, cols, rows) => resizeSession(daemonBase(), agentId, cols, rows), sizeChannel);
let sizer: PtySizer = newSizer();

/** Only the window the user is in may resize a PTY. */
function windowActive(): boolean {
  return typeof document !== 'undefined' && document.visibilityState === 'visible' && document.hasFocus();
}

const terms = new Map<string, PaneTerm>();
let parkSeq = 0;
let parking: HTMLDivElement | undefined;

/** Dispose parked terminals, least recently shown first, until at most TERM_CAP are left. */
function trimParked(): void {
  if (terms.size <= TERM_CAP) return;
  const parked = [...terms.values()].filter((term) => term.parked).sort((a, b) => a.parkedAt - b.parkedAt);
  for (const term of parked) {
    if (terms.size <= TERM_CAP) break;
    term.dispose();
  }
}

/** How many pane terminals this window holds (tests). */
export function termCount(): number {
  return terms.size;
}
let windowHooked = false;

/** Unowned terminals wait here, laid out like any other hidden pane. */
function parkingLot(): HTMLDivElement {
  if (!parking || !parking.isConnected) {
    parking = document.createElement('div');
    parking.dataset.termParking = '';
    parking.style.display = 'none';
    document.body.append(parking);
  }
  return parking;
}

function hookWindow(): void {
  if (windowHooked || typeof window === 'undefined') return;
  windowHooked = true;
  // A window coming to the front sends the sizes that changed while it was
  // in the background, for the sessions it holds claims on.
  const refitAll = () => { for (const term of terms.values()) term.refit(); };
  window.addEventListener('focus', refitAll);
  document.addEventListener('visibilitychange', () => { if (document.visibilityState === 'visible') refitAll(); });
  window.addEventListener('pagehide', () => sizer.release());
  // A file dropped anywhere but on a pane does nothing (the browser would
  // otherwise open it in place of the app).
  const swallow = (event: DragEvent) => {
    if (!event.defaultPrevented && event.dataTransfer?.types?.includes('Files')) {
      event.preventDefault();
      if (event.type === 'dragover') event.dataTransfer.dropEffect = 'none';
    }
  };
  window.addEventListener('dragover', swallow);
  window.addEventListener('drop', swallow);
  if (inTauri()) void hookTauriDrops();
}

/** The pane terminal under a point of the window, if any. */
function paneTermAt(x: number, y: number): PaneTerm | undefined {
  const stack = typeof document.elementsFromPoint === 'function' ? document.elementsFromPoint(x, y) : [];
  for (const element of stack) {
    const host = element.closest('.term-host');
    if (!host) continue;
    for (const term of terms.values()) if (term.host === host) return term;
  }
  return undefined;
}

let dropTarget: PaneTerm | undefined;
/** Highlight the pane files are dragged over (none: clear). */
function setDropTarget(term: PaneTerm | undefined): void {
  if (dropTarget === term) return;
  dropTarget?.setDropping(false);
  dropTarget = term;
  term?.setDropping(true);
}

/** Tauri window drag-drop event (`@tauri-apps/api/webview` `DragDropEvent`). */
export type ShellDragDrop =
  | { type: 'enter'; paths: string[]; position: { x: number; y: number } }
  | { type: 'over'; position: { x: number; y: number } }
  | { type: 'drop'; paths: string[]; position: { x: number; y: number } }
  | { type: 'leave' };

/**
 * The desktop shell's drops: WebView2 hands files dropped from Explorer to
 * Tauri (with their paths) instead of the page, so the pane under the
 * cursor is found from the event's position (physical pixels).
 */
export function handleShellDragDrop(event: ShellDragDrop, ratio = window.devicePixelRatio || 1): void {
  if (event.type === 'leave') {
    setDropTarget(undefined);
    return;
  }
  const target = paneTermAt(event.position.x / ratio, event.position.y / ratio);
  if (event.type === 'drop') {
    setDropTarget(undefined);
    if (event.paths.length > 0) target?.insert(event.paths.map((path) => ({ path })));
    return;
  }
  setDropTarget(target);
}

async function hookTauriDrops(): Promise<void> {
  try {
    const { getCurrentWebview } = await import('@tauri-apps/api/webview');
    await getCurrentWebview().onDragDropEvent((event) => handleShellDragDrop(event.payload as ShellDragDrop));
  } catch {
    // No drag-drop events: the HTML5 drop below still works for what reaches the page.
  }
}

/*
 * PaneTerm is the one xterm of a pane for the whole app session. PaneView
 * slots (the Plan view's orchestrator panel, a Board tile) only lend it a
 * place in the DOM: an owner change moves the host node, refits it and keeps
 * every line. The daemon replay runs on the first bind, for a new agent, and
 * after the connection really dropped (conn left 'live'). The terminal is
 * disposed once, when its pane closes or leaves the pool.
 */
class PaneTerm {
  readonly host = document.createElement('div');
  overlay: Overlay = NO_OUTPUT;
  private readonly term = new Terminal(TERMINAL_OPTIONS);
  private readonly fit = new FitAddon();
  private readonly serializer = new SerializeAddon();
  private readonly listeners = new Set<() => void>();
  private readonly cleanups: Array<() => void> = [];
  private owner: HTMLElement | null = null;
  /** When the terminal was last parked, for the cap (least recently shown goes first). */
  parkedAt = 0;
  /** Mounted slots in mount order; the newest owns the terminal. */
  private slots: HTMLElement[] = [];
  private opened = false;
  private disposed = false;
  private frame: number | undefined;
  private publishTimer: number | undefined;
  /** The PTY size the daemon last reported for this pane (`paneMeta.size`). */
  private actualSize: { cols: number; rows: number } | undefined;
  /** The agent this terminal replays and polls, or null while not live. */
  private agentId: string | null = null;
  private stopBind = () => {};
  /** The live bind's key handler (Ctrl+V paste); xterm holds only one. */
  private keyHandler: ((event: KeyboardEvent) => boolean) | null = null;
  /** Types dropped files' paths through the live bind's input queue. */
  private inserter: Inserter | null = null;
  private attachErrTimer: number | undefined;

  constructor(readonly id: string) {
    this.host.className = 'term-host';
    this.term.loadAddon(this.fit);
    this.term.loadAddon(this.serializer);
    this.term.attachCustomKeyEventHandler((event) => this.keyHandler?.(event) ?? true);
  }

  get isDisposed(): boolean {
    return this.disposed;
  }

  subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  /** Move the terminal into `slot`. The previous owner loses it without a reset, and gets it back when `slot` lets go. */
  attach(slot: HTMLElement): void {
    if (this.disposed) return;
    this.slots = this.slots.filter((candidate) => candidate !== slot).concat(slot);
    this.owner = slot;
    if (this.host.parentElement !== slot) slot.append(this.host);
    if (!this.opened) {
      this.open();
      trimParked();
    }
    this.refit();
    // Fresh tiles (+ New terminal) must take keyboard focus: otherwise it
    // stays on the clicked button and keystrokes never reach onData.
    if (usePool.getState().core.focusedId === this.id) this.term.focus();
  }

  /**
   * Leave `slot`. When it held the terminal, the slot that held it before
   * (still mounted, e.g. the Board under the Overview's all-terminals view)
   * takes it back; with none left, the terminal parks.
   */
  detach(slot: HTMLElement): void {
    if (this.disposed) return;
    this.slots = this.slots.filter((candidate) => candidate !== slot && candidate.isConnected);
    if (this.owner !== slot) return;
    const previous = this.slots.at(-1);
    if (previous) {
      this.owner = previous;
      previous.append(this.host);
      this.refit();
      return;
    }
    this.owner = null;
    this.parkedAt = ++parkSeq;
    parkingLot().append(this.host);
    trimParked();
  }

  get parked(): boolean {
    return this.opened && !this.disposed && this.owner === null;
  }

  refit(): void {
    if (this.disposed) return;
    if (this.frame !== undefined) cancelAnimationFrame(this.frame);
    this.frame = requestAnimationFrame(this.fitNow);
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.owner = null;
    this.slots = [];
    this.stopBind();
    if (this.frame !== undefined) cancelAnimationFrame(this.frame);
    clearTimeout(this.publishTimer);
    clearTimeout(this.attachErrTimer);
    if (dropTarget === this) dropTarget = undefined;
    for (const cleanup of this.cleanups.splice(0)) cleanup();
    this.term.dispose();
    this.host.remove();
    if (terms.get(this.id) === this) terms.delete(this.id);
    this.listeners.clear();
  }

  private open(): void {
    this.opened = true;
    const term = this.term;
    term.open(this.host);
    // The first replay lands at the PTY's size: ConPTY's repaints in it
    // address the PTY's rows, and written into xterm's default 80x24 they
    // scramble a smaller pane's screen. The fit at the next frame then sizes
    // the terminal to its slot (a hidden slot has no size yet).
    const size = usePool.getState().paneMeta[this.id]?.size;
    if (size && size.cols > 0 && size.rows > 0) term.resize(size.cols, size.rows);
    const titleSub = term.onTitleChange((title) => usePool.getState().recordPaneTitle(this.id, title));
    this.cleanups.push(() => titleSub.dispose());
    // URLs and paths on screen: underlined on hover, Ctrl+click opens them (term-links).
    const links = term.registerLinkProvider(paneLinkProvider(
      term,
      () => usePool.getState().paneMeta[this.id]?.cwd,
      (hint) => { if (hint) this.host.title = hint; else this.host.removeAttribute('title'); },
      (message) => this.attachFailed(message),
    ));
    this.cleanups.push(() => links.dispose());
    // Observe the host itself: re-parenting, sidebar, grid, maximize and view
    // changes resize it without a window resize event.
    const observer = new ResizeObserver(() => this.refit());
    observer.observe(this.host);
    this.cleanups.push(() => observer.disconnect());
    // Clicking or typing in a pane claims its PTY size for this window. Focus
    // alone does not: views focus their terminal themselves when they open, and
    // that would take the PTY from the window the user is working in.
    const claim = () => {
      if (this.agentId && windowActive()) sizer.claim(this.agentId);
      this.refit();
    };
    const claimOnKey = () => {
      if (this.agentId && windowActive() && sizer.claim(this.agentId)) this.refit();
    };
    // HTML5 drops (browser, PWA; in the desktop app Explorer drops arrive
    // through Tauri instead, see handleShellDragDrop).
    let depth = 0;
    const onDragEnter = (event: DragEvent) => {
      if (!dragHasAttachable(event.dataTransfer)) return;
      depth += 1;
      setDropTarget(this);
    };
    const onDragOver = (event: DragEvent) => {
      if (!dragHasAttachable(event.dataTransfer)) return;
      event.preventDefault();
      if (event.dataTransfer) event.dataTransfer.dropEffect = 'copy';
      setDropTarget(this);
    };
    const onDragLeave = () => {
      depth = Math.max(0, depth - 1);
      if (depth === 0 && dropTarget === this) setDropTarget(undefined);
    };
    const onDrop = (event: DragEvent) => {
      depth = 0;
      if (dropTarget === this) setDropTarget(undefined);
      const data = event.dataTransfer;
      if (!data || !dragHasAttachable(data)) return;
      event.preventDefault();
      event.stopPropagation();
      // Tauri already has these files' paths.
      if (inTauri() && data.types.includes('Files')) return;
      void dropItems(data).then((found) => {
        if (found) this.insert(found.items, found.text);
      }, (error: unknown) => this.attachFailed(error instanceof Error ? error.message : String(error)));
    };
    this.host.addEventListener('dragenter', onDragEnter);
    this.host.addEventListener('dragover', onDragOver);
    this.host.addEventListener('dragleave', onDragLeave);
    this.host.addEventListener('drop', onDrop);
    this.cleanups.push(() => {
      this.host.removeEventListener('dragenter', onDragEnter);
      this.host.removeEventListener('dragover', onDragOver);
      this.host.removeEventListener('dragleave', onDragLeave);
      this.host.removeEventListener('drop', onDrop);
    });
    this.host.addEventListener('pointerdown', claim);
    // Capture: xterm's textarea handles the key before it would bubble here.
    this.host.addEventListener('keydown', claimOnKey, true);
    this.cleanups.push(() => {
      this.host.removeEventListener('pointerdown', claim);
      this.host.removeEventListener('keydown', claimOnKey, true);
    });
    const release = usePool.getState().attachInstance(this.id, {
      focus: () => { if (!this.disposed) term.focus(); },
      readVisible: () => {
        if (this.disposed) return '';
        const buffer = term.buffer.active;
        return Array.from({ length: term.rows }, (_, row) => buffer.getLine(buffer.baseY + row)?.translateToString(true) ?? '').join('\n').trimEnd();
      },
      serialize: () => (this.disposed ? '' : this.serializer.serialize()),
      refit: () => this.refit(),
      dispose: () => this.dispose(),
    });
    this.cleanups.push(release);
    this.cleanups.push(usePool.subscribe((state) => this.sync(state)));
    this.sync(usePool.getState());
  }

  private shown(): boolean {
    return !this.disposed && this.owner !== null && this.host.isConnected
      && this.host.clientWidth > 0 && this.host.clientHeight > 0;
  }

  private readonly fitNow = () => {
    this.frame = undefined;
    if (!this.shown()) return;
    try { preserveViewport(this.term, () => this.fit.fit()); } catch { return; }
    clearTimeout(this.publishTimer);
    this.publishTimer = setTimeout(this.publishSize, RESIZE_SETTLE_MS) as unknown as number;
  };

  private readonly publishSize = () => {
    this.publishTimer = undefined;
    if (!this.agentId || !this.shown()) return;
    const actual = usePool.getState().paneMeta[this.id]?.size;
    sizer.publish(this.agentId, this.term.cols, this.term.rows, { shown: true, active: windowActive(), actual });
  };

  /** Files dragged over this pane: highlight it. */
  setDropping(dropping: boolean): void {
    this.setOverlay({ dropping });
  }

  /**
   * Type the paths of dropped files (uploading what is not on the daemon's
   * machine) at the current point of the pane's input queue. Without a live
   * agent the drop does nothing but say so.
   */
  insert(items: Parameters<Inserter>[0], text?: string): void {
    if (this.disposed) return;
    if (!this.inserter) {
      this.attachFailed('No agent is running in this pane to attach files to.');
      return;
    }
    this.inserter(items, text);
  }

  private attachFailed(message: string | null): void {
    clearTimeout(this.attachErrTimer);
    this.setOverlay({ attachErr: message });
    if (message) this.attachErrTimer = setTimeout(() => this.setOverlay({ attachErr: null }), ATTACH_ERROR_MS) as unknown as number;
  }

  private setOverlay(next: Partial<Overlay>): void {
    const overlay = { ...this.overlay, ...next };
    if ((Object.keys(overlay) as Array<keyof Overlay>).every((key) => overlay[key] === this.overlay[key])) return;
    this.overlay = overlay;
    for (const listener of this.listeners) listener();
  }

  /**
   * Follow the pool: leave with the pane, rebind only for a new agent. While
   * the daemon is unreachable the binding stays (suspended, see term-bind):
   * the scrollback and cursor survive a stream blip or a daemon restart, and
   * the pane resumes from its cursor once the next snapshot still lists its
   * agent.
   */
  private sync(state: PoolSnapshot): void {
    if (this.disposed) return;
    if (!state.core.has(this.id)) {
      this.dispose();
      return;
    }
    if (state.conn === 'offline' && this.agentId && this.overlay.hasOutput) return;
    const agentId = state.conn === 'live' ? state.agents.find((a) => a.pane_id === this.id)?.id ?? null : null;
    // The PTY got another size than this terminal's (the phone resized it,
    // or a respawn started it at its default): send ours again.
    const actual = state.paneMeta[this.id]?.size;
    if (actual !== this.actualSize) {
      this.actualSize = actual;
      if (agentId && agentId === this.agentId && actual && (actual.cols !== this.term.cols || actual.rows !== this.term.rows)) {
        clearTimeout(this.publishTimer);
        this.publishTimer = setTimeout(this.publishSize, RESIZE_SETTLE_MS) as unknown as number;
      }
    }
    if (agentId === this.agentId) return;
    this.stopBind();
    this.stopBind = () => {};
    this.agentId = agentId;
    this.setOverlay(NO_OUTPUT);
    if (!agentId) return;
    this.bind(agentId);
    this.refit();
  }

  private bind(agentId: string): void {
    const term = this.term;
    const base = daemonBase();
    const controller = new AbortController();
    let stop = () => {};
    let retryTimer: number | undefined;
    this.stopBind = () => {
      controller.abort();
      clearTimeout(retryTimer);
      stop();
      this.inserter = null;
      this.setOverlay({ uploading: 0 });
    };
    const live = () => !this.disposed && !controller.signal.aborted;
    const attempt = (n: number) => {
      if (!live()) return;
      bindLive(
        {
          get buffer() { return term.buffer; },
          reset: () => { if (live()) { term.reset(); this.setOverlay({ hasOutput: false }); } },
          write: (d, done) => {
            if (!live()) return;
            this.setOverlay({ hasOutput: true });
            usePool.getState().recordPaneOutput(this.id);
            term.write(d, () => { if (live()) done?.(); });
          },
          scrollToLine: (line) => term.scrollToLine(line),
          scrollToBottom: () => term.scrollToBottom(),
          onData: (cb) => term.onData(cb),
          onScroll: (cb) => term.onScroll(cb),
          onRender: (cb) => term.onRender(cb),
          paste: (text) => { if (live()) term.paste(text); },
          addKeyHandler: (handler) => {
            this.keyHandler = handler;
            return { dispose: () => { if (this.keyHandler === handler) this.keyHandler = null; } };
          },
        },
        agentId,
        {
          tail: (aid, after) => tailSlots.run(() => tailSession(base, aid, REPLAY_BYTES, after)),
          send: (aid, text) => sendSession(base, aid, text),
          suspended: () => usePool.getState().conn !== 'live',
          onSendError: (error) => {
            if (live()) this.setOverlay({ sendErr: error ? `Keystrokes not delivered: ${error instanceof Error ? error.message : String(error)}` : null });
          },
          // Output rides the window's event stream; the pane polls only
          // while that stream is not open.
          subscribe: subscribePaneOutput,
          element: this.host,
          readClipboard,
          isClaudeCode: () => usePool.getState().paneMeta[this.id]?.agentCli === 'claude',
          attach: {
            local: uiOnDaemonMachine,
            upload: (file, name) => uploadAttachment(base, this.id, file, name, usePool.getState().globalSettings.attachment_max_mb ?? DEFAULT_ATTACHMENT_MAX_MB),
            onUploading: (uploading) => { if (live()) this.setOverlay({ uploading }); },
            onError: (message) => { if (live()) this.attachFailed(message); },
            imageName: () => pastedImageName(),
          },
          onInserter: (insert) => { if (live()) this.inserter = insert; },
          signal: controller.signal,
        },
      )
        .then((s) => {
          if (live()) {
            stop = s;
            this.setOverlay({ bindErr: null });
          } else s();
        })
        .catch((e) => {
          if (!live()) return;
          if (n < BIND_RETRY_MS.length) {
            this.setOverlay({ bindErr: `bind failed, retrying in ${BIND_RETRY_MS[n]}ms` });
            retryTimer = setTimeout(() => attempt(n + 1), BIND_RETRY_MS[n]) as unknown as number;
          } else {
            this.setOverlay({ bindErr: e instanceof Error ? e.message : String(e) });
          }
        });
    };
    attempt(0);
  }
}

/** The pane's terminal, created on first use and kept until the pane closes. */
function paneTerm(id: string): PaneTerm {
  let term = terms.get(id);
  if (!term || term.isDisposed) {
    hookWindow();
    term = new PaneTerm(id);
    terms.set(id, term);
  }
  return term;
}

/** Dispose every pane terminal and forget known PTY sizes (tests, full teardown). */
export function disposeTermSessions(): void {
  for (const term of terms.values()) term.dispose();
  terms.clear();
  sizer = newSizer();
}

/**
 * PaneView is one owner slot for a pane's terminal. Mounting it moves the
 * pane's long-lived xterm in, unmounting parks it; neither resets, replays
 * nor rebinds. Offline, unbound, waiting and error states overlay the slot.
 */
export const PaneView = memo(function PaneView({ id, title }: { id: string; title?: string }) {
  const ref = useRef<HTMLDivElement>(null);
  const [overlay, setOverlay] = useState<Overlay>(NO_OUTPUT);
  const conn = usePool((s) => s.conn);
  const reconnecting = usePool((s) => s.reconnecting);
  const spawnErr = usePool((s) => s.paneErrors[id] ?? null);
  const agentId = usePool((s) => s.agents.find((a) => a.pane_id === id)?.id);
  const { hasOutput, bindErr, sendErr, uploading, attachErr, dropping } = overlay;
  const liveBound = conn === 'live' && !!agentId;
  // A terminal that already shows output keeps it through an outage: a strip says so instead of a cover.
  const outage = conn === 'offline' && !!agentId && hasOutput && !bindErr && !spawnErr;
  const hold = spawnErr ?? bindErr
    ?? (conn === 'offline' && reconnecting
      ? 'reconnecting to the daemon…'
      : conn === 'offline' || conn === 'boot'
      ? 'daemon offline'
      : conn === 'demo'
        ? 'demo board — not a live agent'
        : 'no agent bound to this pane');
  const holdState = spawnErr || bindErr
    ? 'error'
    : conn === 'offline' || conn === 'boot'
      ? 'offline'
      : conn === 'demo'
        ? 'demo'
        : 'unbound';

  useLayoutEffect(() => {
    const slot = ref.current;
    if (!slot) return;
    const term = paneTerm(id);
    term.attach(slot);
    setOverlay(term.overlay);
    const unsubscribe = term.subscribe(() => setOverlay(term.overlay));
    return () => {
      unsubscribe();
      term.detach(slot);
    };
  }, [id]);

  return (
    <>
      <div ref={ref} className="term" aria-label={`${title ?? id} terminal`} />
      {outage ? (
        <div className="tpbanner" data-state="offline" role="status" aria-live="polite">
          {reconnecting ? 'reconnecting to the daemon…' : 'daemon offline'}
        </div>
      ) : !liveBound || bindErr || spawnErr ? (
        <div className="tphold" data-state={holdState} role={holdState === 'error' ? 'alert' : 'status'} aria-live="polite">
        <svg viewBox="0 0 24 24" aria-hidden="true">
          <rect x="3.5" y="4.5" width="17" height="15" rx="2.5" fill="none" stroke="currentColor" strokeWidth="1.5" />
          <path d="m7.5 9 2.5 2-2.5 2M12 14h4" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
        <b>{title ?? id}</b>
        <span>{hold}</span>
        </div>
      ) : !hasOutput ? (
        <div className="tphold" data-state="waiting" role="status" aria-live="polite">
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <circle cx="12" cy="12" r="8" fill="none" stroke="currentColor" strokeWidth="1.5" strokeDasharray="32 18" strokeLinecap="round" />
          </svg>
          <b>{title ?? id}</b>
          <span>waiting for agent output</span>
        </div>
      ) : null}
      {sendErr && liveBound && <div className="tpbanner" data-state="error" role="alert">{sendErr}</div>}
      {dropping && <div className="tpdrop" data-drop-target="" role="status">Drop to attach to {title ?? id}</div>}
      {uploading > 0 && !sendErr && <div className="tpbanner" data-state="uploading" role="status" aria-live="polite">Uploading {uploading === 1 ? 'file' : `${uploading} files`}…</div>}
      {attachErr && !sendErr && uploading === 0 && <div className="tpbanner" data-state="error" data-attach-error="" role="alert">{attachErr}</div>}
    </>
  );
});
