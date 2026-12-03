// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { Markdown, SPEC_MARKDOWN, type MarkdownOptions } from './markdown';

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

/** `null` renders the way briefs do, without options. */
function render(text: string, options: MarkdownOptions | null = SPEC_MARKDOWN) {
  act(() => root.render(options ? <Markdown text={text} options={options} /> : <Markdown text={text} />));
  return host.querySelector('.md')!;
}

/** Block children as tag names, e.g. ['H4', 'P', 'OL']. */
const blocks = (md: Element) => [...md.children].map((child) => child.tagName);

describe('spec markdown', () => {
  it('splits paragraphs on blank lines and keeps single line breaks', () => {
    const md = render('First line\nsecond line\n\nNext paragraph.');
    expect(blocks(md)).toEqual(['P', 'P']);
    expect(md.children[0].querySelectorAll('br')).toHaveLength(1);
    expect(md.children[0].textContent).toBe('First linesecond line');
    expect(md.children[1].textContent).toBe('Next paragraph.');
  });

  it('turns leading labels into small section headings', () => {
    const md = render([
      'Problem: step specs are hard to read.',
      'Do (packages/ui only):',
      '1. Render specs.',
      'Acceptance: tests pass.',
      'TESTING POLICY: run only what proves this change.',
    ].join('\n'));
    const headings = [...md.querySelectorAll('h4.md-label')].map((h) => h.textContent);
    expect(headings).toEqual(['Problem', 'Do (packages/ui only)', 'Acceptance', 'TESTING POLICY']);
    expect(md.querySelector('h4 .md-label-note')?.textContent).toBe('(packages/ui only)');
    expect(blocks(md)).toEqual(['H4', 'P', 'H4', 'OL', 'H4', 'P', 'H4', 'P']);
    expect(md.children[1].textContent).toBe('step specs are hard to read.');
  });

  it('leaves ordinary colons and short caps as text', () => {
    const md = render('Fix the bug: it crashes.\nAPI: returns 404 at 10:30.');
    expect(md.querySelector('h4')).toBeNull();
    expect(md.textContent).toBe('Fix the bug: it crashes.API: returns 404 at 10:30.');
  });

  it('renders "1." and "1)" numbered lists, dash lists and a start number', () => {
    const md = render('1) one\n2) two\n\n- a\n- b\n\n3. three\n4. four');
    expect(blocks(md)).toEqual(['OL', 'UL', 'OL']);
    expect([...md.children[0].querySelectorAll('li')].map((li) => li.textContent)).toEqual(['one', 'two']);
    expect(md.children[0].getAttribute('start')).toBeNull();
    expect(md.children[2].getAttribute('start')).toBe('3');
  });

  it('nests indented items and continues an item on indented lines', () => {
    const md = render([
      '1. Render specs',
      '   with the safe renderer.',
      '   - labels',
      '   - nested lists',
      '     1) deeper',
      '2. Second item',
    ].join('\n'));
    expect(blocks(md)).toEqual(['OL']);
    const top = md.querySelectorAll(':scope > ol > li');
    expect(top).toHaveLength(2);
    expect(top[0].firstChild?.textContent).toBe('Render specs with the safe renderer.');
    const inner = top[0].querySelector(':scope > ul')!;
    expect([...inner.querySelectorAll(':scope > li')].map((li) => li.firstChild?.textContent)).toEqual(['labels', 'nested lists']);
    expect(inner.querySelector('li > ol > li')?.textContent).toBe('deeper');
    expect(top[1].textContent).toBe('Second item');
  });

  it('keeps a list going across a blank line between items', () => {
    const md = render('1. one\n\n2. two\n\nAfter.');
    expect(blocks(md)).toEqual(['OL', 'P']);
    expect(md.querySelectorAll('li')).toHaveLength(2);
  });

  it('formats inline code, file paths in code and fenced commands', () => {
    const md = render('Edit `packages/ui/src/markdown.tsx` then run:\n```\npnpm --filter sambl-ui exec vitest run\n```');
    expect(md.querySelector('p code')?.textContent).toBe('packages/ui/src/markdown.tsx');
    expect(md.querySelector('pre code')?.textContent).toBe('pnpm --filter sambl-ui exec vitest run');
  });

  it('reads CRLF text like LF text', () => {
    const md = render('Problem: one\r\n\r\n- a\r\n- b\r\n');
    expect(blocks(md)).toEqual(['H4', 'P', 'UL']);
    expect(md.textContent).not.toContain('\r');
  });

  it('shows unknown input as readable text', () => {
    const text = '  odd *** input ]]( with {braces} ::\n\t\tand tabs';
    const md = render(text);
    expect(md.textContent).toContain('odd *** input ]]( with {braces} ::');
    expect(md.textContent).toContain('and tabs');
  });

  it('shows HTML in a spec as text and never renders it', () => {
    const md = render('Problem: <img src=x onerror="alert(1)">\n- <script>alert(2)</script>\n\n<b>bold?</b>');
    expect(md.querySelector('img, script, b')).toBeNull();
    expect(md.textContent).toContain('<img src=x onerror="alert(1)">');
    expect(md.textContent).toContain('<script>alert(2)</script>');
    expect(md.textContent).toContain('<b>bold?</b>');
  });

  it('leaves brief rendering (no options) as it was', () => {
    const md = render('Problem: plain\nnext line\n- a\n  - b', null);
    expect(md.querySelector('h4, br')).toBeNull();
    expect(blocks(md)).toEqual(['P', 'UL']);
    expect(md.children[0].textContent).toBe('Problem: plain next line');
    // Without nesting, the indented item stays flat in the same list.
    expect(md.querySelectorAll('ul > li')).toHaveLength(2);
    expect(md.querySelector('li ul')).toBeNull();
  });
});
