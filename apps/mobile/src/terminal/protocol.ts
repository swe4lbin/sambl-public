/*
 * The terminal page's bridge (ADR-010 section 6): the app and the xterm page
 * in the WebView (an iframe on the web build) talk in JSON strings, one
 * message per postMessage. The app owns the stream and passes bytes in; the
 * page never touches the network and never learns the daemon URL or the token.
 */

/** xterm's theme: the v6 terminal colours (theme.ts). */
export type PageTheme = Record<string, string>;

/** The app to the page. */
export type ToPage =
  /** First message after `ready`: the PTY's own size (the page never resizes the PTY, it scales). */
  | { type: 'init'; cols: number; rows: number; fontSize: number; theme: PageTheme; follow: boolean }
  /** Output, coalesced to one message per frame. `reset` clears the screen first (a replay of the whole tail). */
  | { type: 'write'; data: string; reset?: boolean }
  /** The desktop resized the PTY: draw at the new size. */
  | { type: 'size'; cols: number; rows: number }
  /** Follow on keeps the newest output in view (and jumps there); off leaves the view where it is. */
  | { type: 'follow'; on: boolean }
  /** "↓ end": to the newest output. */
  | { type: 'bottom' }
  /** Copy: the page answers `text` with the selection, or the lines in view when nothing is selected. */
  | { type: 'copy'; id: number };

/** Frame times the page measured while output arrived (ms between animation frames). */
export interface FrameStats {
  frames: number;
  p50: number;
  p95: number;
  max: number;
  /** Frames over 50 ms (visible stutter). */
  long: number;
  /** Bytes and writes the page parsed. */
  bytes: number;
  writes: number;
  /** Clears of the screen (each `write` with `reset`). */
  resets: number;
}

/** The page to the app. */
export type FromPage =
  /** The page loaded and waits for `init`. */
  | { type: 'ready' }
  /** xterm parsed `bytes` more bytes: the app may send that much more (flow control). */
  | { type: 'ack'; bytes: number }
  /** The user scrolled: whether the newest line is in view; `follow` is false once they scrolled up while following. */
  | { type: 'scroll'; atBottom: boolean; follow: boolean }
  /** The answer to `copy`: the selected text (`selection`), else the lines in view. */
  | { type: 'text'; id: number; text: string; selection: boolean }
  | { type: 'error'; message: string };

const isNumber = (v: unknown): v is number => typeof v === 'number' && Number.isFinite(v);

/** The page's message, or null for anything else (another frame's message, a malformed one). */
export function parseFromPage(raw: unknown): FromPage | null {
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
  switch (m.type) {
    case 'ready':
      return { type: 'ready' };
    case 'ack':
      return isNumber(m.bytes) && m.bytes >= 0 ? { type: 'ack', bytes: m.bytes } : null;
    case 'scroll':
      return typeof m.atBottom === 'boolean' && typeof m.follow === 'boolean' ? { type: 'scroll', atBottom: m.atBottom, follow: m.follow } : null;
    case 'text':
      return isNumber(m.id) && typeof m.text === 'string' ? { type: 'text', id: m.id, text: m.text, selection: m.selection === true } : null;
    case 'error':
      return typeof m.message === 'string' ? { type: 'error', message: m.message } : null;
    default:
      return null;
  }
}

/** The page parses the app's messages itself (it runs alone in the WebView). */
export { parseToPage } from './page-runtime';
