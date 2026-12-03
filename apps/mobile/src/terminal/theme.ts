/*
 * The terminal's look: the v6 terminal colours of packages/ui term-options.ts
 * (the pane on the app's near black, text in the second grey, muted ANSI
 * colours), so the phone shows a pane as the desktop does.
 */
import type { PageTheme } from './protocol';

export const TERMINAL_THEME: PageTheme = {
  background: '#0a0a0b',
  foreground: '#d0d0d3',
  cursor: '#cfd0d3',
  cursorAccent: '#0a0a0b',
  selectionBackground: 'rgba(255, 255, 255, 0.16)',
  selectionInactiveBackground: 'rgba(255, 255, 255, 0.09)',
  black: '#1a1a1c',
  red: '#e5645b',
  green: '#79b48f',
  yellow: '#e0a84f',
  blue: '#7fa3dc',
  magenta: '#b393c9',
  cyan: '#6fb3b8',
  white: '#d0d0d3',
  brightBlack: '#86878d',
  brightRed: '#ef8a82',
  brightGreen: '#97c9aa',
  brightYellow: '#e9be78',
  brightBlue: '#a3bde6',
  brightMagenta: '#c9afdb',
  brightCyan: '#92cbd0',
  brightWhite: '#ececed',
};

/** xterm's font size before scaling (the desktop's); the page scales the whole pane to the screen width. */
export const TERMINAL_FONT_SIZE = 13;
/** A pane whose size the home has not said (an older daemon): the desktop's default. */
export const FALLBACK_SIZE = { cols: 120, rows: 40 } as const;
