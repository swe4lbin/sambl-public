/*
 * Sambl design tokens for the phone (docs/mobile/app-design.md, "Principles"
 * and "Type and spacing on the phone"): the v6 colours, lines and corners of
 * packages/ui/src/tokens.css with type and touch targets scaled for a phone.
 * Calm: near-black canvas, grey text in four steps, hairlines, one
 * desaturated accent for selection and focus only, colour only as small
 * status marks. Dark only in the first version.
 */
import { Platform, type TextStyle } from 'react-native';

export const color = {
  /** Canvas. */
  bg: '#0a0a0b',
  /** Screens. */
  bg1: '#0f0f10',
  /** Raised rows, other people's chat bubbles. */
  bg2: '#141415',
  /** The user's bubbles, pressed rows, sheets. */
  bg3: '#19191b',
  scrim: 'rgba(5, 5, 6, 0.78)',
  /** Hairlines: divide, outline a control, a stronger edge (chips, current item). */
  line: 'rgba(255, 255, 255, 0.05)',
  line2: 'rgba(255, 255, 255, 0.08)',
  line3: 'rgba(255, 255, 255, 0.11)',
  /** Text in four greys, brightest first; ghost is decoration only. */
  text: '#ededee',
  text2: '#c4c5c9',
  sec: '#a0a2a9',
  faint: '#7e828b',
  ghost: '#2c2c2f',
  /** Text on the light primary button (whose fill is text). */
  onLight: '#0b0b0c',
  /** Selection and focus only. */
  accent: '#9a9ed6',
  accentSoft: 'rgba(140, 146, 210, 0.08)',
  /** Needs you, blocked: a small dot, "!" or a count. */
  want: '#d39a5b',
  /** Failed. */
  bad: '#d06b68',
  /** Running, live, done: grey. */
  run: '#8f9198',
  /** Diff stats. */
  add: '#8fb8a0',
  del: '#d06b68',
  /** Row states. */
  sel: 'rgba(255, 255, 255, 0.05)',
  /** The logo chip. */
  chip: '#f7f8f8',
} as const;

export const space = { xs: 4, s: 8, m: 12, l: 16, xl: 24, xxl: 32 } as const;

export const radius = { row: 6, bubble: 6, sheet: 10, pill: 999 } as const;

/** Minimum touch target and list row height. */
export const size = { target: 44, row: 56, tabBar: 56 } as const;

const sans = Platform.select({ ios: 'System', default: 'Inter, -apple-system, system-ui, sans-serif' });
const mono = Platform.select({ ios: 'Menlo', default: 'JetBrains Mono, ui-monospace, Menlo, Consolas, monospace' });

export const font = { sans, mono } as const;

/** Type scale: 400 and 500, 600 only for screen titles and the wordmark. */
export const type = {
  largeTitle: { fontFamily: sans, fontSize: 28, lineHeight: 34, fontWeight: '600', color: color.text },
  title: { fontFamily: sans, fontSize: 17, lineHeight: 22, fontWeight: '600', color: color.text },
  heading: { fontFamily: sans, fontSize: 17, lineHeight: 22, fontWeight: '500', color: color.text },
  body: { fontFamily: sans, fontSize: 16, lineHeight: 22, fontWeight: '400', color: color.text },
  secondary: { fontFamily: sans, fontSize: 14, lineHeight: 19, fontWeight: '400', color: color.sec },
  meta: { fontFamily: mono, fontSize: 13, lineHeight: 17, fontWeight: '400', color: color.faint },
  section: { fontFamily: mono, fontSize: 12, lineHeight: 16, fontWeight: '500', color: color.faint, letterSpacing: 0.6 },
} as const satisfies Record<string, TextStyle>;

export type TypeVariant = keyof typeof type;
