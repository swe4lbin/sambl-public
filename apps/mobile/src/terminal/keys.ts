/*
 * Typing into a terminal (app-design, "Terminal", Typing): only with "Allow
 * terminal input" for this device. The input bar sends a whole line plus
 * Enter (`session-send`, not raw: the daemon types it like a message line);
 * the key row sends the bytes a terminal expects for each key (`raw: true`,
 * verbatim). Keys go out one request at a time and in order: keys tapped
 * while one is on its way are joined whole into the next request, so escape
 * sequences never split and bytes never reorder at the PTY. Ported from
 * packages/ui phone-model.ts (TERMINAL_KEYS) and term-bind.ts (the queue).
 */
import { freshRequestId } from '@/api/client';
import type { Command } from '@/wire/command';

export interface TerminalKey {
  /** What the key shows. */
  label: string;
  /** Its accessibility name. */
  name: string;
  /** The raw bytes it sends. */
  data: string;
  /** testID suffix. */
  id: string;
}

/** The key row, in app-design's order. */
export const TERMINAL_KEYS: readonly TerminalKey[] = [
  { label: '⏎', name: 'Enter', data: '\r', id: 'enter' },
  { label: 'Esc', name: 'Escape', data: '\x1b', id: 'esc' },
  { label: '^C', name: 'Control C', data: '\x03', id: 'ctrl-c' },
  { label: 'Tab', name: 'Tab', data: '\t', id: 'tab' },
  { label: '↑', name: 'Up', data: '\x1b[A', id: 'up' },
  { label: '↓', name: 'Down', data: '\x1b[B', id: 'down' },
  { label: '←', name: 'Left', data: '\x1b[D', id: 'left' },
  { label: '→', name: 'Right', data: '\x1b[C', id: 'right' },
  { label: 'y', name: 'y', data: 'y', id: 'y' },
  { label: 'n', name: 'n', data: 'n', id: 'n' },
];

export const CTRL_C = '\x03';
/** Ctrl+C asks again after this long without one. */
export const INTERRUPT_CONFIRM_MS = 60_000;

/** The command a key (or several queued keys) sends: raw bytes, no Enter added. */
export const keysCommand = (agentId: string, data: string, traceId = freshRequestId()): Command => ({ kind: 'session-send', agent_id: agentId, text: data, raw: true, trace_id: traceId });

/**
 * The command the input bar sends for `line`: the line plus Enter, typed by the daemon (`raw:
 * false`). An empty line is Enter alone (the keyboard's Send on an empty bar), sent raw. Line
 * breaks inside a line become spaces: a pasted paragraph would otherwise submit at each one.
 */
export function lineCommand(agentId: string, line: string, traceId = freshRequestId()): Command {
  const text = line.replace(/\r\n|\r|\n/g, ' ');
  if (!text.trim()) return keysCommand(agentId, '\r', traceId);
  return { kind: 'session-send', agent_id: agentId, text, raw: false, trace_id: traceId };
}

/** Whether a Ctrl+C now needs the "Interrupt the agent?" confirm (once per minute). */
export function needsInterruptConfirm(lastConfirmedAt: number | null, now: number): boolean {
  return lastConfirmedAt === null || now - lastConfirmedAt >= INTERRUPT_CONFIRM_MS;
}

/** Sends keys in order, one request in flight; keys queued meanwhile go together, whole. */
export class KeySender {
  private queued = '';
  private busy = false;

  constructor(
    private readonly send: (data: string) => Promise<unknown>,
    private readonly onError?: (error: string | null) => void,
  ) {}

  press(data: string) {
    this.queued += data;
    void this.pump();
  }

  /** Waits until everything pressed so far went (tests). */
  get idle(): boolean {
    return !this.busy && !this.queued;
  }

  private async pump() {
    if (this.busy || !this.queued) return;
    this.busy = true;
    try {
      while (this.queued) {
        const data = this.queued;
        this.queued = '';
        try {
          await this.send(data);
          this.onError?.(null);
        } catch (e) {
          // Not typed: the user sees why and taps again; later keys still go.
          this.onError?.(e instanceof Error ? e.message : String(e));
        }
      }
    } finally {
      this.busy = false;
    }
  }
}
