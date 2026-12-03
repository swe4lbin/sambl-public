// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Terminal } from '@xterm/xterm';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  postCmd: vi.fn(async () => ({ result: { path: 'C:/x', action: 'open' } })),
  fetchSnapshot: vi.fn(() => Promise.reject(new Error('no snapshot'))),
  isDemo: () => false,
  openStream: vi.fn(),
}));
import { postCmd } from './daemon';
import { findLinks, wholeLink } from './links';
import { LinkBase, Markdown } from './markdown';
import { imageSrc } from './BriefCard';
import { linksOnLine } from './term-links';

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  vi.mocked(postCmd).mockClear();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  document.querySelector('meta[name="sambl-remote"]')?.remove();
});

const texts = (text: string) => findLinks(text).map((link) => `${link.kind}:${link.text}`);

describe('findLinks', () => {
  it('finds URLs, file URIs, Windows paths and relative paths with a line', () => {
    expect(texts('See https://example.com/a?b=1, then http://x.test/y.')).toEqual(['url:https://example.com/a?b=1', 'url:http://x.test/y']);
    expect(texts('Shot at file:///C:/Users/me/shot.png here')).toEqual(['local:file:///C:/Users/me/shot.png']);
    expect(texts(String.raw`Saved C:\Users\me\shot.png and C:/repo/docs, done.`)).toEqual([String.raw`local:C:\Users\me\shot.png`, 'local:C:/repo/docs']);
    expect(texts('Open docs/mockups/v3.1-orca/index.html now')).toEqual(['local:docs/mockups/v3.1-orca/index.html']);
    expect(texts('Look at packages/ui/src/Sidebar.tsx:120 and ./a/b.rs:3:7.')).toEqual(['local:packages/ui/src/Sidebar.tsx:120', 'local:./a/b.rs:3:7']);
    expect(texts('(in src/app_main/x_y.ts)')).toEqual(['local:src/app_main/x_y.ts']);
  });

  it('leaves fractions, versions and word pairs alone', () => {
    for (const text of ['1.2/3', 'and/or', 'w/o', 'TCP/IP', 'v1.2.3', '24/7', '2026/10/17', '1/2.5', 'km/h', 'README.md', 'ftp://host', 'a:b/c']) {
      expect(texts(text), text).toEqual([]);
    }
  });

  it('knows whole code spans and markdown targets', () => {
    expect(wholeLink('docs/a.html')).toBe('local');
    expect(wholeLink('https://x.test')).toBe('url');
    expect(wholeLink('npm run build')).toBeNull();
    expect(wholeLink('README.md')).toBeNull();
    expect(wholeLink('README.md', true)).toBe('local');
    expect(wholeLink('mailto:me@x.test', true)).toBeNull();
    expect(wholeLink('#top', true)).toBeNull();
  });
});

describe('Markdown links', () => {
  const render = (text: string, base?: string) => {
    act(() => root.render(<Markdown text={text} base={base} />));
    return host.querySelector('.md')!;
  };

  it('links bare URLs to new tabs and local paths to the daemon', () => {
    const md = render('Mockup: docs/mockups/v3.1-orca/index.html and https://example.com/x. Also `C:\\shots\\a.png`.');
    const web = md.querySelector<HTMLAnchorElement>('a[target="_blank"]')!;
    expect(web.getAttribute('href')).toBe('https://example.com/x');
    expect(web.getAttribute('rel')).toContain('noopener');
    const local = [...md.querySelectorAll<HTMLAnchorElement>('a.md-local')];
    expect(local.map((a) => a.dataset.path)).toEqual(['docs/mockups/v3.1-orca/index.html', 'C:\\shots\\a.png']);
    expect(local[0].title).toBe('Opens on this PC (Shift+click: show in folder)');
    // A code span stays code inside its link.
    expect(local[1].querySelector('code')?.textContent).toBe('C:\\shots\\a.png');
    expect(md.textContent).toContain('https://example.com/x. Also');
  });

  it('links markdown links to URLs, file URIs and paths; other schemes stay text', () => {
    const md = render('[site](https://x.test) [shot](file:///C:/a/b.png) [spec](docs/spec.md) [mail](mailto:a@b.c)');
    expect(md.querySelector('a[target="_blank"]')?.textContent).toBe('site');
    expect([...md.querySelectorAll<HTMLAnchorElement>('a.md-local')].map((a) => [a.textContent, a.dataset.path])).toEqual([
      ['shot', 'file:///C:/a/b.png'], ['spec', 'docs/spec.md'],
    ]);
    expect(md.textContent).toContain('[mail](mailto:a@b.c)');
  });

  it('a click opens the path with the base folder; Shift reveals it', async () => {
    render('Edit packages/ui/src/Sidebar.tsx:120 please.', 'C:/repo');
    const link = host.querySelector<HTMLAnchorElement>('a.md-local')!;
    await act(async () => { link.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true })); });
    await act(async () => { link.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, shiftKey: true })); });
    expect(vi.mocked(postCmd).mock.calls.map(([, params]) => params)).toEqual([
      { kind: 'path-open', path: 'packages/ui/src/Sidebar.tsx:120', base: 'C:/repo' },
      { kind: 'path-open', path: 'packages/ui/src/Sidebar.tsx:120', base: 'C:/repo', reveal: true },
    ]);
  });

  it('takes the base from the nearest LinkBase and says why a file was only revealed', async () => {
    vi.mocked(postCmd).mockResolvedValueOnce({ result: { path: 'C:/w/run.bat', action: 'reveal', note: 'a .bat file is not opened from a link' } });
    act(() => root.render(<LinkBase value="C:/w"><Markdown text="Run scripts/run.bat" /></LinkBase>));
    const link = host.querySelector<HTMLAnchorElement>('a.md-local')!;
    await act(async () => { link.click(); });
    expect(vi.mocked(postCmd).mock.calls[0][1]).toEqual({ kind: 'path-open', path: 'scripts/run.bat', base: 'C:/w' });
    expect(host.querySelector('.md-link-note')?.textContent).toContain('not opened');
  });

  it('shows local paths as plain mono text on a phone', () => {
    const meta = document.createElement('meta');
    meta.name = 'sambl-remote';
    document.head.append(meta);
    const md = render('See docs/a/b.html and https://x.test');
    expect(md.querySelector('a.md-local')).toBeNull();
    expect(md.querySelector('.md-path')?.textContent).toBe('docs/a/b.html');
    expect(md.querySelector('a[target="_blank"]')).not.toBeNull();
  });
});

describe('brief images', () => {
  it('web and data images load directly; kept files through the daemon route', () => {
    expect(imageSrc('https://x.test/a.png', 'brief-1', 0)).toBe('https://x.test/a.png');
    expect(imageSrc('data:image/png;base64,AA', 'brief-1', 0)).toBe('data:image/png;base64,AA');
    expect(imageSrc('file:///C:/data/brief-files/brief-1/2.png', 'brief-1', 2)).toBe('http://daemon.test/briefs/brief-1/images/2');
    expect(imageSrc('file:///C:/x.png', 'brief 7', 0)).toBe('http://daemon.test/briefs/brief%207/images/0');
    // Demo mode has no daemon to ask.
    expect(imageSrc('file:///C:/x.png', 'brief-1', 0, true)).toBeNull();
  });
});

describe('terminal links', () => {
  const write = (term: Terminal, text: string) => new Promise<void>((resolve) => term.write(text, resolve));

  it('finds the links of one line with their cells, and opens them on Ctrl+click only', async () => {
    const term = new Terminal({ cols: 80, rows: 5, allowProposedApi: true });
    await write(term, 'see docs/a/b.html:3 or https://x.test/p\r\n日本 src/x/y.ts');
    const opened: string[] = [];
    const actions = { openUrl: (url: string) => opened.push(`url ${url}`), openLocal: (path: string, reveal: boolean) => opened.push(`${reveal ? 'reveal' : 'open'} ${path}`) };
    const links = linksOnLine(term, 1, actions);
    expect(links.map((link) => [link.text, link.range.start.x, link.range.end.x])).toEqual([
      ['docs/a/b.html:3', 5, 19],
      ['https://x.test/p', 24, 39],
    ]);
    links[0].activate(new MouseEvent('click'), links[0].text);
    expect(opened).toEqual([]);
    links[0].activate(new MouseEvent('click', { ctrlKey: true }), links[0].text);
    links[0].activate(new MouseEvent('click', { ctrlKey: true, shiftKey: true }), links[0].text);
    links[1].activate(new MouseEvent('click', { ctrlKey: true }), links[1].text);
    expect(opened).toEqual(['open docs/a/b.html:3', 'reveal docs/a/b.html:3', 'url https://x.test/p']);
    // Wide characters take two cells each.
    const wide = linksOnLine(term, 2, actions);
    expect(wide.map((link) => [link.text, link.range.start.x, link.range.end.x])).toEqual([['src/x/y.ts', 6, 15]]);
    expect(linksOnLine(term, 4, actions)).toEqual([]);
    term.dispose();
  });
});
