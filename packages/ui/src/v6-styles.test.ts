// The v6 foundation (docs/mockups/v6): tokens, surfaces, type, contrast, shared primitives and motion rules, checked in the style sheets.
// @ts-expect-error Node types are intentionally absent from the browser bundle.
import { readdirSync, readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

const read = (file: string) => readFileSync(`src/${file}`, 'utf8') as string;
const sheets: string[] = (readdirSync('src') as string[]).filter((file) => file.endsWith('.css'));
const tokens = read('tokens.css');
const app = read('app.css');
const allSheets = sheets.map(read).join('\n');
/** Rules as [selector, body], comments removed. */
const rules = (css: string) => [...css.replace(/\/\*[\s\S]*?\*\//g, '').matchAll(/([^{}]+)\{([^{}]*)\}/g)].map((m) => [m[1].trim(), m[2]] as const);
/** A token's own value in tokens.css, aliases followed. */
const token = (name: string): string => {
  const value = tokens.match(new RegExp(`--${name}: ([^;]+);`))?.[1].trim() ?? '';
  const alias = value.match(/^var\(--([\w-]+)\)$/);
  return alias ? token(alias[1]) : value;
};
/** WCAG relative luminance of a #rrggbb colour. */
const luminance = (hex: string) => {
  const [r, g, b] = [1, 3, 5].map((at) => parseInt(hex.slice(at, at + 2), 16) / 255).map((c) => (c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4));
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
const contrast = (a: string, b: string) => {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
};

describe('v6 tokens', () => {
  it('defines the v6 palette, type, density, radii and motion', () => {
    for (const name of ['bg', 'bg-1', 'bg-2', 'bg-3', 'line', 'line-2', 'line-3', 'input', 'text', 'text-2', 'sec', 'dim', 'faint', 'accent', 'want', 'bad', 'run', 'ok', 'sans', 'display', 'mono', 'r-xs', 'r-s', 'r', 'r-l', 'row', 's1', 's6', 'inset', 'focus', 'fast', 'mid', 'slow', 'ease']) {
      expect(tokens, name).toMatch(new RegExp(`--${name}:`));
    }
    expect(tokens).toMatch(/--row: 28px;/);
  });

  it('uses the v6 surfaces, hairlines and status colours', () => {
    expect([token('bg'), token('bg-1'), token('bg-2'), token('bg-3')]).toEqual(['#0a0a0b', '#0f0f10', '#141415', '#19191b']);
    expect(token('line')).toBe('rgba(255, 255, 255, 0.05)');
    expect(token('input')).toBe('rgba(255, 255, 255, 0.08)');
    expect(token('want')).toBe('#d39a5b');
    expect(token('bad')).toBe('#d06b68');
    // Running and done are grey: no hue.
    for (const name of ['run', 'ok']) {
      const [r, g, b] = [1, 3, 5].map((at) => parseInt(token(name).slice(at, at + 2), 16));
      expect(Math.max(r, g, b) - Math.min(r, g, b), name).toBeLessThanOrEqual(12);
    }
  });

  it('keeps text that carries information at WCAG AA (4.5:1) on the canvas, panel and raised surface', () => {
    for (const text of ['text', 'text-2', 'sec', 'dim', 'faint', 'want', 'bad', 'run']) {
      for (const surface of ['bg', 'bg-1', 'bg-2']) expect(contrast(token(text), token(surface)), `${text} on ${surface}`).toBeGreaterThanOrEqual(4.5);
    }
    expect(token('sec')).toBe('#a0a2a9');
  });

  it('uses the accent only for selection and focus, never for a running state', () => {
    for (const [selector, body] of rules(allSheets)) {
      if (/\.(run|running|live|working|starting|conn-live)\b|\[data-status='running'\]|\[data-state='live'\]|\.spinner/.test(selector)) {
        expect(body, selector).not.toMatch(/var\(--accent\)|var\(--accent-soft\)/);
      }
    }
  });

  it('sets Inter first with the system UI font as fallback, 13 px, tabular numbers and no network font', () => {
    expect(token('sans')).toMatch(/^'Inter',.*system-ui/);
    expect(allSheets).not.toMatch(/@font-face|@import url\(|fonts\.googleapis/);
    expect(token('text-md')).toBe('13px');
    expect(app).toMatch(/body \{[^}]*font: 400 var\(--text-md\)/);
    expect(app).toMatch(/font-feature-settings: 'tnum' 1/);
  });

  it('keeps every older token name a sheet still reads resolving, and drops the unused ones', () => {
    for (const name of ['panel', 'tile', 'sunk', 'raise', 'overlay', 'line2', 'line3', 'hi', 'amb', 'float', 'ink', 'accent-soft', 'accent-line', 'ok', 'ok-soft', 'warn', 'warn-soft', 'bad-soft', 'info', 'need', 'need-soft', 'hov', 'hov2', 'sel', 'f', 'm', 'text-xs', 'text-sm', 'text-md', 'text-lg', 'gutter', 'control', 'control-sm', 'control-xs', 'rx', 'rs', 'rl', 'pill', 'normal', 'e']) {
      expect(tokens, name).toMatch(new RegExp(`--${name}:`));
    }
    for (const name of ['surface-0', 'surface-1', 'surface-sunk', 'surface-raise', 'plan-accent', 'plan-accent-soft', 'accent-2', 'bg-4', 'done', 'live', 'work', 'claude']) {
      expect(tokens, name).not.toMatch(new RegExp(`--${name}:`));
    }
  });

  it('every variable a style sheet reads is defined somewhere or has a fallback', () => {
    const defined = new Set([...allSheets.matchAll(/(--[\w-]+)\s*:/g)].map((m) => m[1]));
    // Set inline by components (style={{ '--x': ... }}).
    for (const name of ['--pct', '--i', '--n', '--cols', '--leave-ms', '--tap', '--edge', '--pill-dot']) defined.add(name);
    const missing = [...allSheets.matchAll(/var\((--[\w-]+)\s*\)/g)].map((m) => m[1]).filter((name) => !defined.has(name));
    expect([...new Set(missing)]).toEqual([]);
  });

  it('has 3-4 px control corners, no corner above 6 px and no gradient in the tokens and base styles', () => {
    expect([token('r-xs'), token('r-s'), token('r'), token('r-l')]).toEqual(['3px', '4px', '4px', '6px']);
    for (const [selector, body] of rules(app + tokens)) {
      for (const m of body.matchAll(/border-radius:\s*([^;]+)/g)) {
        for (const px of m[1].matchAll(/(\d+(?:\.\d+)?)px/g)) expect(Number(px[1]), selector).toBeLessThanOrEqual(6);
      }
      expect(body, selector).not.toMatch(/radial-gradient/);
      // The only linear gradients draw the native select's chevron.
      if (/linear-gradient/.test(body)) expect(body, selector).toMatch(/background-image: linear-gradient\(45deg/);
    }
  });
});

describe('v6 surfaces and type', () => {
  it('draws the main area as an inset panel on the darker canvas', () => {
    const main = rules(app).find(([selector]) => selector === '.main')?.[1] ?? '';
    expect(main).toMatch(/margin: var\(--inset\) var\(--inset\) var\(--inset\) 0;/);
    expect(main).toMatch(/border: 1px solid var\(--line\);/);
    expect(main).toMatch(/border-radius: var\(--r-l\);/);
    expect(main).toMatch(/background: var\(--bg-1\);/);
    expect(token('inset')).toBe('6px');
    expect(rules(app).find(([selector]) => selector === '.side')?.[1]).toMatch(/background: var\(--bg\);/);
  });

  it('keeps 600 for page and plan titles and the wordmark only', () => {
    const titles = [':where(h1, h2)', '.titlebar .tbrand', '.wordmark', '.launch-head h2', '.orch-split .plan-head h2', '.sv-title', '.home-empty h2, .home-empty h3'];
    for (const [selector, body] of rules(allSheets)) {
      if (/font(-weight)?:\s*(600|700|bold)\b/.test(body)) expect(titles, selector).toContain(selector);
    }
  });
});

describe('v6 shared primitives', () => {
  it('lists the primitive classes in a comment block and defines each of them', () => {
    const block = app.match(/Shared primitives \(v4\)[\s\S]*?\*\//)?.[0] ?? '';
    expect(block).not.toBe('');
    const listed = ['.btn', '.btn.primary', '.btn.ghost', '.btn.subtle', '.btn.danger-text', '.btn.sm', '.btn.xs', '.btn.icon', '.ib', '.chip', '.kbd', '.smark', '.mark-n', '.sdot', '.need-mark', '.done-mark', '.prog', '.prog-segs', '.prog-n', '.lrow', '.sec-head', '.mono', '.spinner', '.pop', '.menu-list', '.tip', '.toast', '.m-fade-in', '.m-panel-in', '.m-panel-out', '.m-pop-in', '.m-row-move', '.m-check-draw'];
    const selectors = rules(app).map(([selector]) => selector).join('\n');
    for (const name of listed) {
      expect(block, name).toContain(name);
      expect(selectors, name).toContain(name);
    }
  });

  it('keeps a visible focus ring', () => {
    expect(app).toMatch(/:focus-visible \{ outline: 1px solid var\(--focus\)/);
  });
});

describe('v6 motion', () => {
  it('loops nothing but the spinner', () => {
    for (const file of sheets) {
      for (const [selector, body] of rules(read(file))) {
        for (const m of body.matchAll(/animation(?:-iteration-count)?:\s*([^;]+)/g)) {
          const value = m[1];
          const loops = /\binfinite\b/.test(value) || /(?:^|\s)([2-9]|\d{2,})(?:\s|$)/.test(value.replace(/\d*\.?\d+m?s\b/g, '').replace(/cubic-bezier\([^)]*\)/g, ''));
          if (loops) expect(`${file} ${selector}: ${value}`).toMatch(/: spin\b/);
        }
      }
    }
  });

  it('keeps durations of the shared motion within 100-160 ms', () => {
    for (const [name, ms] of [...tokens.split('@media')[0].matchAll(/--(fast|mid|slow): (\d+)ms/g)].map((m) => [m[1], Number(m[2])] as const)) {
      expect(ms, name).toBeGreaterThanOrEqual(100);
      expect(ms, name).toBeLessThanOrEqual(160);
    }
  });

  it('turns transitions and animations off under prefers-reduced-motion', () => {
    expect(tokens).toMatch(/@media \(prefers-reduced-motion: reduce\) \{\s*:root \{\s*--fast: 0ms;\s*--mid: 0ms;\s*--slow: 0ms;/);
    const reduced = app.match(/@media \(prefers-reduced-motion: reduce\) \{[^@]*?\*, \*::before, \*::after \{([^}]*)\}/)?.[1] ?? '';
    expect(reduced).toMatch(/transition-duration: 0s !important/);
    expect(reduced).toMatch(/animation-duration: 0s !important/);
    expect(reduced).toMatch(/animation-iteration-count: 1 !important/);
  });
});
