import { useLayoutEffect, useRef, useState } from 'react';
import { Terminal } from '@xterm/xterm';
import '@xterm/xterm/css/xterm.css';
import { TERMINAL_OPTIONS } from './term-options';
import { bindLive } from './term-bind';
import { daemonBase, subscribePaneOutput, tailSession } from './daemon';

/** Replay enough to fill the small screen; the stream carries the rest. */
const REPLAY_BYTES = 32 * 1024;

function reducedMotion(): boolean {
  return typeof matchMedia === 'function' && matchMedia('(prefers-reduced-motion: reduce)').matches;
}

/** Rows below the last row with text (a short screen leaves most of the PTY blank). */
export function trailingBlankRows(term: Pick<Terminal, 'buffer' | 'rows'>): number {
  const buffer = term.buffer.active;
  let blank = 0;
  for (let row = term.rows - 1; row >= 0; row -= 1) {
    const line = buffer.getLine(buffer.viewportY + row);
    if (line && line.translateToString(true).trim() !== '') break;
    blank += 1;
  }
  return Math.min(blank, Math.max(0, term.rows - 1));
}

/**
 * The terminal peek's live screen (TerminalPeek): one xterm at the PTY's own size, scaled down to the peek's
 * width and anchored at the bottom so its last rows show; bound like a pane
 * (replay, then the window's stream) and disposed with the peek. The PTY's
 * blank rows under the last text (a fresh agent, a shell prompt) are pushed
 * below the frame, so the last written rows show instead of empty ones.
 */
export function PeekTerm({ agentId, size }: { agentId: string; size: { cols: number; rows: number } }) {
  const host = useRef<HTMLDivElement>(null);
  const frame = useRef<HTMLDivElement>(null);
  const [scale, setScale] = useState(1);
  const [lift, setLift] = useState(0);
  useLayoutEffect(() => {
    const node = host.current;
    if (!node) return;
    const term = new Terminal({ ...TERMINAL_OPTIONS, cols: size.cols, rows: size.rows, disableStdin: true, cursorBlink: !reducedMotion(), scrollback: 0, smoothScrollDuration: 0 });
    term.open(node);
    const measure = () => {
      const screen = node.querySelector<HTMLElement>('.xterm-screen');
      const width = frame.current?.clientWidth ?? 0;
      if (!screen || screen.offsetWidth <= 0 || width <= 0) return;
      const next = Math.min(1, width / screen.offsetWidth);
      setScale(next);
      setLift(Math.round(trailingBlankRows(term) * (screen.offsetHeight / term.rows) * next));
    };
    measure();
    const rendered = term.onRender(measure);
    const abort = new AbortController();
    const base = daemonBase();
    void bindLive(term, agentId, {
      tail: (id, after) => tailSession(base, id, REPLAY_BYTES, after),
      send: () => Promise.resolve(), // read-only: the peek never types
      subscribe: subscribePaneOutput,
      element: node,
      signal: abort.signal,
    }).then(() => measure());
    const observer = typeof ResizeObserver === 'function' ? new ResizeObserver(measure) : null;
    if (frame.current) observer?.observe(frame.current);
    return () => {
      rendered.dispose();
      abort.abort();
      observer?.disconnect();
      term.dispose();
    };
  }, [agentId, size.cols, size.rows]);
  return (
    <div ref={frame} className="pk-live" data-agent={agentId}>
      <div ref={host} className="pk-xterm" data-lift={lift} style={{ transform: `scale(${scale})`, bottom: lift ? `-${lift}px` : undefined }} />
    </div>
  );
}
