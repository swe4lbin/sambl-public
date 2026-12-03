/** The xterm look every terminal in the app shares (pane tiles, the phone's viewer). */
import type { ITerminalOptions } from '@xterm/xterm';

/** The daemon runs beside the UI, so a Windows UI means ConPTY sessions. */
function onWindows(): boolean {
  try { return navigator.platform.startsWith('Win') || navigator.userAgent.includes('Windows'); } catch { return false; }
}

export const TERMINAL_OPTIONS: ITerminalOptions = {
  // A taller ConPTY adds blank rows at the bottom and then repaints its
  // screen from the top. Without this, xterm pulls scrollback lines into the
  // new rows instead, and that repaint overwrites them: a pane moving from a
  // 33-row tile to the 40-row Plan view lost 7 lines. Reflow is unchanged.
  ...(onWindows() ? { windowsPty: { backend: 'conpty' as const } } : {}),
  fontFamily: "ui-monospace,'SF Mono','Cascadia Mono','JetBrains Mono',Consolas,monospace",
  fontSize: 13,
  lineHeight: 1.24,
  letterSpacing: 0.1,
  cursorBlink: true,
  cursorStyle: 'block',
  cursorInactiveStyle: 'outline',
  minimumContrastRatio: 4.5,
  scrollback: 5000,
  // No smooth scrolling: xterm animates scrollToBottom/scrollToLine over
  // animation frames, so term-bind's "was it at the bottom?" checks read a
  // viewport still moving. Panes then opened above the bottom, and streamed
  // output started and cut short an animation per chunk.
  smoothScrollDuration: 0,
  // The v6 neutrals (tokens.css): the pane's background is the app's near
  // black, text the second grey, the cursor a light grey block; selection is
  // white alpha. The ANSI colours are muted so agent output stays calm but
  // readable (minimumContrastRatio lifts what would sink).
  theme: {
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
  },
};
