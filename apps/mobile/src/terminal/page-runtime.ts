/*
 * The terminal page's own script (ADR-010 section 6). It runs inside the
 * WebView (an iframe on the web build) next to xterm.js, with no network and
 * nothing but what the app posts in. scripts/gen-terminal-page.mjs transpiles
 * this file on its own into the page, so it must not import anything at
 * runtime (types only) and must keep to what a WebView runs.
 *
 * The page draws the pane at the PTY's own size and scales it to the screen
 * width (never resizing the PTY); two fingers pinch-zoom from there,
 * a double tap goes back to fit. Follow keeps the newest output in view and
 * turns off when the user scrolls up. Every parsed write is acked with its
 * size, so the app sends no faster than xterm parses. While output arrives
 * the page measures the time between animation frames (`window.__samblTerm`).
 * Copy answers with the selected text, or the lines in view without one.
 */
import type { FrameStats, FromPage, PageTheme, ToPage } from './protocol';

/** The part of xterm's Terminal the page uses. */
export interface TermLike {
  readonly cols: number;
  readonly rows: number;
  readonly buffer: { readonly active: { readonly baseY: number; readonly viewportY: number; readonly length: number; getLine(y: number): { translateToString(trimRight?: boolean): string } | undefined } };
  write(data: string, callback?: () => void): void;
  resize(cols: number, rows: number): void;
  scrollToBottom(): void;
  onScroll(listener: () => void): { dispose(): void };
  onWriteParsed(listener: () => void): { dispose(): void };
  hasSelection?(): boolean;
  getSelection?(): string;
}

/** The text Copy takes: the selection, else the lines in view (trailing blanks trimmed). */
export function copyText(term: TermLike): { text: string; selection: boolean } {
  if (term.hasSelection?.()) return { text: term.getSelection?.() ?? '', selection: true };
  const buffer = term.buffer.active;
  const lines: string[] = [];
  for (let y = buffer.viewportY; y < Math.min(buffer.length, buffer.viewportY + term.rows); y += 1) lines.push(buffer.getLine(y)?.translateToString(true) ?? '');
  while (lines.length && !lines[lines.length - 1]) lines.pop();
  return { text: lines.join('\n'), selection: false };
}

export type InitMessage = Extract<ToPage, { type: 'init' }>;

export interface CoreDeps {
  createTerm: (init: InitMessage) => TermLike;
  post: (message: FromPage) => void;
  /** Measure and scale again (after init and a size change). */
  layout: () => void;
  now: () => number;
  raf: (callback: (time: number) => void) => void;
}

/** Frames are measured until this long after the last write was parsed. */
const MEASURE_TAIL_MS = 300;
/** Frame gaps kept for the statistics (the newest). */
const FRAMES_KEPT = 20_000;
export const MAX_ZOOM = 3;

const isNumber = (v: unknown): v is number => typeof v === 'number' && isFinite(v);

/** The app's message, or null for anything else. */
export function parseToPage(raw: unknown): ToPage | null {
  let msg: unknown = raw;
  if (typeof raw === 'string') {
    try {
      msg = JSON.parse(raw);
    } catch {
      return null;
    }
  }
  if (!msg || typeof msg !== 'object') return null;
  const m = msg as Record<string, unknown>;
  const size = isNumber(m.cols) && isNumber(m.rows) && m.cols >= 1 && m.rows >= 1;
  switch (m.type) {
    case 'init':
      return size && isNumber(m.fontSize) && !!m.theme && typeof m.theme === 'object'
        ? { type: 'init', cols: m.cols as number, rows: m.rows as number, fontSize: m.fontSize, theme: m.theme as PageTheme, follow: m.follow !== false }
        : null;
    case 'write':
      return typeof m.data === 'string' ? (m.reset === true ? { type: 'write', data: m.data, reset: true } : { type: 'write', data: m.data }) : null;
    case 'size':
      return size ? { type: 'size', cols: m.cols as number, rows: m.rows as number } : null;
    case 'follow':
      return typeof m.on === 'boolean' ? { type: 'follow', on: m.on } : null;
    case 'bottom':
      return { type: 'bottom' };
    case 'copy':
      return isNumber(m.id) ? { type: 'copy', id: m.id } : null;
    default:
      return null;
  }
}

/**
 * The scale that fits the PTY's full width on screen (never above 1), and the pinch zoom on top,
 * from fit-to-width up to MAX_ZOOM (as packages/ui phone-model.ts terminalScale).
 */
export function terminalScale(viewWidth: number, termWidth: number, zoom = 1): number {
  const fit = viewWidth > 0 && termWidth > 0 ? Math.min(1, viewWidth / termWidth) : 1;
  return fit * Math.min(Math.max(zoom, 1), MAX_ZOOM / fit);
}

function percentile(sorted: number[], p: number): number {
  if (!sorted.length) return 0;
  const at = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return Math.round(sorted[at]! * 10) / 10;
}

/** The page's logic without the DOM: messages in, xterm calls and messages out. */
export function createPageCore(deps: CoreDeps) {
  let term: TermLike | null = null;
  let follow = true;
  let atBottom = true;
  let pending = 0;
  let lastParsed = 0;
  let measuring = false;
  let lastFrame: number | null = null;
  const gaps: number[] = [];
  const counts = { bytes: 0, writes: 0, resets: 0 };

  const report = () => {
    if (!term) return;
    const active = term.buffer.active;
    const bottom = active.viewportY >= active.baseY;
    let changed = bottom !== atBottom;
    atBottom = bottom;
    if (!bottom && follow) {
      // The user scrolled up: stop following until they ask again.
      follow = false;
      changed = true;
    }
    if (changed) deps.post({ type: 'scroll', atBottom, follow });
  };

  const frame = (time: number) => {
    if (lastFrame !== null) {
      gaps.push(time - lastFrame);
      if (gaps.length > FRAMES_KEPT) gaps.splice(0, gaps.length - FRAMES_KEPT);
    }
    lastFrame = time;
    if (pending > 0 || deps.now() - lastParsed < MEASURE_TAIL_MS) deps.raf(frame);
    else {
      measuring = false;
      lastFrame = null;
    }
  };
  const measure = () => {
    if (measuring) return;
    measuring = true;
    deps.raf(frame);
  };

  const receive = (raw: unknown) => {
    const message = parseToPage(raw);
    if (!message) return;
    if (message.type === 'init') {
      if (term) return;
      follow = message.follow;
      term = deps.createTerm(message);
      term.onScroll(report);
      term.onWriteParsed(() => {
        if (follow && term && term.buffer.active.viewportY < term.buffer.active.baseY) term.scrollToBottom();
      });
      deps.layout();
      return;
    }
    if (!term) return;
    const t = term;
    switch (message.type) {
      case 'write': {
        // The reset goes in-band (RIS, ESC c): Terminal.reset() would clear the screen before the
        // writes still queued in xterm, which would then land on the replay.
        if (message.reset) counts.resets += 1;
        const bytes = message.data.length;
        pending += 1;
        counts.writes += 1;
        measure();
        t.write(message.reset ? `\x1bc${message.data}` : message.data, () => {
          pending -= 1;
          counts.bytes += bytes;
          lastParsed = deps.now();
          deps.post({ type: 'ack', bytes });
        });
        return;
      }
      case 'size':
        if (t.cols !== message.cols || t.rows !== message.rows) {
          t.resize(message.cols, message.rows);
          deps.layout();
        }
        return;
      case 'follow':
        follow = message.on;
        if (follow) t.scrollToBottom();
        report();
        return;
      case 'bottom':
        t.scrollToBottom();
        report();
        return;
      case 'copy':
        deps.post({ type: 'text', id: message.id, ...copyText(t) });
        return;
    }
  };

  const stats = (): FrameStats => {
    const sorted = [...gaps].sort((a, b) => a - b);
    return {
      frames: gaps.length,
      p50: percentile(sorted, 50),
      p95: percentile(sorted, 95),
      max: Math.round((sorted[sorted.length - 1] ?? 0) * 10) / 10,
      long: gaps.filter((g) => g > 50).length,
      ...counts,
    };
  };

  return {
    receive,
    stats,
    /** Forgets the frames measured so far (the e2e measures one burst). */
    clearStats: () => {
      gaps.length = 0;
    },
    term: () => term,
    following: () => follow,
  };
}

/* ------------------------------------------------------------------ the DOM shell */

interface PageWindow {
  document: Document;
  innerWidth: number;
  Terminal?: unknown;
  ReactNativeWebView?: { postMessage(message: string): void };
  parent: { postMessage(message: string, origin: string): void };
  addEventListener(type: string, listener: (event: { data?: unknown }) => void): void;
  requestAnimationFrame(callback: (time: number) => void): number;
  performance: { now(): number };
  __samblTerm?: unknown;
}

/** Builds the page in `win` and starts listening; `ready` tells the app to send `init`. */
export function bootTerminalPage(win: PageWindow) {
  const doc = win.document;
  const view = doc.getElementById('view') as HTMLElement;
  const sizer = doc.getElementById('sizer') as HTMLElement;
  const host = doc.getElementById('host') as HTMLElement;
  const send = (message: FromPage) => {
    const text = JSON.stringify(message);
    if (win.ReactNativeWebView) win.ReactNativeWebView.postMessage(text);
    else win.parent.postMessage(text, '*');
  };
  let zoom = 1;
  let maxZoom = MAX_ZOOM;
  const layout = () => {
    const screen = host.querySelector('.xterm-screen') as HTMLElement | null;
    // The host's padding (6 px by 8 px) scales with it.
    const width = screen ? screen.offsetWidth + 16 : 0;
    const height = screen ? screen.offsetHeight + 12 : 0;
    const viewWidth = view.clientWidth || win.innerWidth;
    maxZoom = MAX_ZOOM / terminalScale(viewWidth, width, 1);
    zoom = Math.min(zoom, maxZoom);
    const scale = terminalScale(viewWidth, width, zoom);
    host.style.transform = `scale(${scale})`;
    sizer.style.width = `${Math.ceil(width * scale)}px`;
    sizer.style.height = `${Math.ceil(height * scale)}px`;
  };
  const exported = win.Terminal as { Terminal?: unknown } | undefined;
  const Terminal = ((exported && exported.Terminal) || exported) as new (options: Record<string, unknown>) => TermLike & { open(el: HTMLElement): void };
  const core = createPageCore({
    createTerm: (init) => {
      const term = new Terminal({
        cols: init.cols,
        rows: init.rows,
        fontSize: init.fontSize,
        fontFamily: "ui-monospace, Menlo, 'SF Mono', 'JetBrains Mono', Consolas, monospace",
        lineHeight: 1.24,
        letterSpacing: 0.1,
        theme: init.theme,
        scrollback: 5000,
        smoothScrollDuration: 0,
        minimumContrastRatio: 4.5,
        cursorBlink: false,
        disableStdin: true,
        allowProposedApi: false,
      });
      term.open(host);
      return term;
    },
    post: send,
    layout,
    now: () => win.performance.now(),
    raf: (callback) => void win.requestAnimationFrame(callback),
  });
  const onMessage = (event: { data?: unknown }) => core.receive(event.data);
  win.addEventListener('message', onMessage);
  // Android's WebView posts to the document.
  doc.addEventListener('message', onMessage as unknown as EventListener);
  win.addEventListener('resize', () => layout());

  // Pinch zoom: two fingers scale from fit-to-width; one finger scrolls as usual.
  let pinch: { distance: number; zoom: number } | null = null;
  const distance = (touches: TouchList) => Math.hypot(touches[0]!.clientX - touches[1]!.clientX, touches[0]!.clientY - touches[1]!.clientY);
  view.addEventListener('touchstart', (event) => {
    if (event.touches.length === 2) pinch = { distance: distance(event.touches), zoom };
  }, { passive: true });
  view.addEventListener('touchmove', (event) => {
    if (!pinch || event.touches.length !== 2) return;
    event.preventDefault();
    zoom = Math.max(1, Math.min(maxZoom, pinch.zoom * (distance(event.touches) / pinch.distance)));
    layout();
  }, { passive: false });
  const end = (event: TouchEvent) => {
    if (event.touches.length < 2) pinch = null;
  };
  view.addEventListener('touchend', end);
  view.addEventListener('touchcancel', end);
  view.addEventListener('dblclick', () => {
    zoom = 1;
    layout();
  });

  win.__samblTerm = {
    stats: core.stats,
    clearStats: core.clearStats,
    following: core.following,
    zoom: () => zoom,
    setZoom: (z: number) => {
      zoom = Math.max(1, z);
      layout();
    },
    /** The buffer's last `n` lines as text (e2e checks read what the screen holds). */
    lines: (n = 50) => {
      const term = core.term();
      if (!term) return [];
      const buffer = term.buffer.active;
      const out: string[] = [];
      for (let y = Math.max(0, buffer.length - n); y < buffer.length; y += 1) out.push(buffer.getLine(y)?.translateToString(true) ?? '');
      return out;
    },
    view: () => ({ viewportY: core.term()?.buffer.active.viewportY ?? 0, baseY: core.term()?.buffer.active.baseY ?? 0 }),
  };
  send({ type: 'ready' });
}
