// The Segmented S mark: one component for the brand, and the favicon and icon script kept in step with it.
// @ts-expect-error Node types are intentionally absent from the browser bundle.
import { readFileSync } from 'node:fs';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { Brand, LOGO_DONE_PATH, LOGO_PENDING_PATH, LOGO_SMALL_DONE_PATH, LOGO_SMALL_PENDING_PATH, LogoMark } from './Logo';

const read = (file: string) => readFileSync(file, 'utf8') as string;

describe('Logo', () => {
  it('draws three done segments and a dimmed pending one in currentColor', () => {
    const html = renderToStaticMarkup(<LogoMark />);
    expect(html).toContain('fill="currentColor"');
    expect(html).toContain(`d="${LOGO_DONE_PATH}"`);
    expect(html).toContain(`d="${LOGO_PENDING_PATH}" opacity=".35"`);
    expect(LOGO_DONE_PATH.match(/M/g)).toHaveLength(3);
  });

  it('Brand is the mark in a chip next to the wordmark, the chip hidden from screen readers', () => {
    const html = renderToStaticMarkup(<Brand />);
    expect(html).toMatch(/^<span class="logo-chip" aria-hidden="true"><svg[^>]*>.*<\/svg><\/span><b class="wordmark">sambl<\/b>$/);
  });

  it('the favicon carries the pixel-hinted mark, and the old green F is gone', () => {
    const index = read('index.html');
    const favicon = index.match(/<link rel="icon"[^>]*>/)?.[0] ?? '';
    expect(favicon).toContain('image/svg+xml');
    expect(favicon).toContain("viewBox='0 0 16 16'");
    expect(favicon).toContain(LOGO_SMALL_DONE_PATH);
    expect(favicon).toContain(LOGO_SMALL_PENDING_PATH);
    for (const file of ['index.html', 'scripts/make-icons.mjs', 'public/manifest.webmanifest']) {
      expect(read(file).toLowerCase(), file).not.toContain('63d6a7');
    }
  });

  it('make-icons.mjs rasterizes the same outlines', () => {
    const script = read('scripts/make-icons.mjs');
    // Every rectangle of the paths appears in the script's shapes, and the bends' radii match.
    for (const rect of ['9.4, 3, 20, 6.4', '8.6, 10.3, 11.233, 13.7', '12.733, 10.3, 15.4, 13.7', '4, 17.6, 14.434, 21', '8, 3, 13, 5', '7, 7, 8, 9', '9, 7, 10, 9', '4, 11, 9, 13']) {
      expect(script).toContain(`rect: [${rect}]`);
    }
    expect(LOGO_DONE_PATH).toContain('A5.35 5.35');
    expect(LOGO_DONE_PATH).toContain('a1.95 1.95');
    expect(script).toContain('r: [1.95, 5.35]');
    expect(LOGO_SMALL_DONE_PATH).toContain('A3 3');
    expect(LOGO_SMALL_DONE_PATH).toContain('a1 1');
    expect(script).toContain('r: [1, 3]');
  });
});
