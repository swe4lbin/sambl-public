import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { Terminal } from '@xterm/xterm';
import '@xterm/xterm/css/xterm.css';
import { TERMINAL_OPTIONS } from './term-options';
import { bindLive } from './term-bind';
import { daemonBase, isDemo, subscribePaneOutput, tailSession } from './daemon';
import { terminalScale } from './phone-model';
import { demoScreen } from './demo-screens';

const REPLAY_BYTES = 256 * 1024;
const FALLBACK_SIZE = { cols: 120, rows: 40 };

export interface ScreenControls {
  scrollToBottom: () => void;
  /** The agent asked for bracketed paste, so pasted text is wrapped for it. */
  bracketedPaste: () => boolean;
}

/**
 * The phone's live view of one agent's terminal. The xterm takes the PTY's
 * own size (from the snapshot) and is scaled down to fit the screen's width,
 * pinch zoom on top; it never resizes the PTY and never sends input itself
 * (the input bar does). Output is the same session-tail replay plus pushed
 * output on the window's stream that panes use (term-bind), resumed from its
 * cursor after a drop.
 */
export function PhoneTermScreen({ agentId, paneId, size, follow, onFollowChange, controls }: {
  agentId: string;
  /** The pane behind the agent; demo mode shows its saved demo screen instead of a live tail. */
  paneId?: string;
  size?: { cols: number; rows: number };
  follow: boolean;
  onFollowChange: (follow: boolean) => void;
  controls: React.MutableRefObject<ScreenControls | null>;
}) {
  const view = useRef<HTMLDivElement>(null);
  const host = useRef<HTMLDivElement>(null);
  const termRef = useRef<Terminal | null>(null);
  const followRef = useRef(follow);
  followRef.current = follow;
  const [zoom, setZoom] = useState(1);
  const zoomRef = useRef(zoom);
  zoomRef.current = zoom;
  const [box, setBox] = useState({ view: 0, width: 0, height: 0 });
  const { cols, rows } = size ?? FALLBACK_SIZE;

  useLayoutEffect(() => {
    const node = host.current;
    if (!node) return;
    const term = new Terminal({ ...TERMINAL_OPTIONS, cols, rows, disableStdin: true, cursorBlink: false });
    termRef.current = term;
    term.open(node);
    const measure = () => {
      const screen = node.querySelector<HTMLElement>('.xterm-screen');
      setBox({ view: view.current?.clientWidth ?? 0, width: screen?.offsetWidth ?? 0, height: screen?.offsetHeight ?? 0 });
    };
    measure();
    const writes = term.onWriteParsed(() => { if (followRef.current) term.scrollToBottom(); });
    const scrolls = term.onScroll(() => {
      const active = term.buffer.active;
      if (active.viewportY < active.baseY && followRef.current) onFollowChange(false);
    });
    controls.current = { scrollToBottom: () => term.scrollToBottom(), bracketedPaste: () => term.modes.bracketedPasteMode };
    const abort = new AbortController();
    const base = daemonBase();
    const demo = isDemo() ? demoScreen(paneId ?? '') : undefined;
    if (demo) term.write(demo.replace(/\n/g, '\r\n'));
    else void bindLive(term, agentId, {
      tail: (id, after) => tailSession(base, id, REPLAY_BYTES, after),
      // Never: the input bar sends, and only when the device may.
      send: () => Promise.resolve(),
      subscribe: subscribePaneOutput,
      element: node,
      signal: abort.signal,
    });
    const observer = typeof ResizeObserver === 'function' ? new ResizeObserver(measure) : null;
    if (view.current) observer?.observe(view.current);
    return () => {
      abort.abort();
      observer?.disconnect();
      writes.dispose();
      scrolls.dispose();
      controls.current = null;
      termRef.current = null;
      term.dispose();
    };
    // The PTY size is applied below without a new bind.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [agentId]);

  // The desktop resized the PTY: follow it locally (the phone never resizes it).
  useEffect(() => {
    const term = termRef.current;
    if (!term || (term.cols === cols && term.rows === rows)) return;
    term.resize(cols, rows);
    const screen = host.current?.querySelector<HTMLElement>('.xterm-screen');
    setBox((current) => ({ ...current, width: screen?.offsetWidth ?? current.width, height: screen?.offsetHeight ?? current.height }));
  }, [cols, rows]);

  // Pinch zoom: two fingers scale from fit-to-width up; one finger scrolls as usual.
  useEffect(() => {
    const node = view.current;
    if (!node) return;
    let start: { distance: number; zoom: number } | null = null;
    const distance = (touches: TouchList) => Math.hypot(touches[0].clientX - touches[1].clientX, touches[0].clientY - touches[1].clientY);
    const onStart = (event: TouchEvent) => {
      if (event.touches.length === 2) start = { distance: distance(event.touches), zoom: zoomRef.current };
    };
    const onMove = (event: TouchEvent) => {
      if (!start || event.touches.length !== 2) return;
      event.preventDefault();
      setZoom(Math.max(1, start.zoom * (distance(event.touches) / start.distance)));
    };
    const onEnd = (event: TouchEvent) => { if (event.touches.length < 2) start = null; };
    node.addEventListener('touchstart', onStart, { passive: true });
    node.addEventListener('touchmove', onMove, { passive: false });
    node.addEventListener('touchend', onEnd);
    node.addEventListener('touchcancel', onEnd);
    return () => {
      node.removeEventListener('touchstart', onStart);
      node.removeEventListener('touchmove', onMove);
      node.removeEventListener('touchend', onEnd);
      node.removeEventListener('touchcancel', onEnd);
    };
  }, []);

  const scale = terminalScale(box.view, box.width, zoom);
  return (
    <div ref={view} className="ph-term-view" data-zoomed={zoom > 1 || undefined} onDoubleClick={() => setZoom(1)}>
      <div className="ph-term-sizer" style={{ width: box.width * scale || undefined, height: box.height * scale || undefined }}>
        <div ref={host} className="ph-term-host" style={{ transform: `scale(${scale})` }} />
      </div>
    </div>
  );
}
