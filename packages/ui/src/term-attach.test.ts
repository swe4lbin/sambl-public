// @vitest-environment jsdom
import { afterEach, describe, expect, test, vi } from 'vitest';
import { Terminal } from '@xterm/xterm';
import { bindLive, quotePath, type AttachDeps, type ClipboardContent, type Inserter, type TermSink } from './term-bind';
import { AttachError, dropItems, pathsText, uploadAttachment } from './attachments';

/** A pane terminal with xterm's own paste() (bracketed paste on, as Claude Code and omp ask). */
async function pasteTerm() {
  const xterm = new Terminal({ allowProposedApi: true });
  await new Promise<void>((resolve) => xterm.write('\x1b[?2004h', resolve));
  let onData: ((data: string) => void) | null = null;
  let onKey: ((event: KeyboardEvent) => boolean) | null = null;
  const dataSub = xterm.onData((data) => onData?.(data));
  const term: TermSink = {
    buffer: { active: { baseY: 0, viewportY: 0 } },
    write: (_data, done) => done?.(),
    reset: () => {},
    scrollToLine: () => {},
    scrollToBottom: () => {},
    onData: (callback) => {
      onData = callback;
      return { dispose: () => { onData = null; } };
    },
    paste: (text) => {
      try { xterm.paste(text); } catch (error) { if (!String(error).includes("'value'")) throw error; }
    },
    addKeyHandler: (handler) => {
      onKey = handler;
      return { dispose: () => { onKey = null; } };
    },
  };
  const pressPaste = () => {
    for (const type of ['keydown', 'keyup'] as const) onKey?.(new KeyboardEvent(type, { key: 'v', code: 'KeyV', ctrlKey: true, cancelable: true }));
  };
  return { term, pressPaste, type: (data: string) => onData?.(data), dispose: () => { dataSub.dispose(); xterm.dispose(); } };
}

const idle = async () => ({ tail: '', cursor: 0, truncated: false });
const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
const bracketed = (text: string) => `\x1b[200~${text}\x1b[201~`;

const cleanups: Array<() => void> = [];
afterEach(() => { for (const cleanup of cleanups.splice(0)) cleanup(); });

async function bindPane(opts: {
  clip?: ClipboardContent | (() => Promise<ClipboardContent>);
  claude?: boolean;
  local?: boolean;
  upload?: AttachDeps['upload'];
}) {
  const pane = await pasteTerm();
  const batches: string[] = [];
  const upload = vi.fn(opts.upload ?? (async (_file: Blob, name: string) => `C:\\scratch\\pane-1\\attachments\\${name}`));
  const onError = vi.fn();
  const onUploading = vi.fn();
  let insert: Inserter | null = null;
  const clip = opts.clip;
  const readClipboard = vi.fn(async () => (typeof clip === 'function' ? clip() : clip ?? { text: '', image: false }));
  const stop = await bindLive(pane.term, 'agent-1', {
    tail: idle,
    send: async (_agent, text) => { batches.push(text); },
    pollMs: 60_000,
    readClipboard,
    isClaudeCode: () => opts.claude ?? false,
    attach: { local: () => opts.local ?? true, upload, onError, onUploading, imageName: () => 'pasted-image.png' },
    onInserter: (fn) => { insert = fn; },
  });
  cleanups.push(() => { stop(); pane.dispose(); });
  return { ...pane, upload, onError, onUploading, readClipboard, insert: () => insert!, sent: () => batches.join('') };
}

const png = () => new Blob([new Uint8Array([137, 80, 78, 71])], { type: 'image/png' });

describe('Ctrl+V with files and images', () => {
  test('files copied in Explorer paste their quoted paths, bracketed, without Enter', async () => {
    const pane = await bindPane({ clip: { text: '', image: false, files: ['C:\\Users\\me\\shot.png', 'C:\\Users\\me\\My Docs\\report.pdf'] } });
    pane.type('see ');
    pane.pressPaste();
    pane.type('!');
    await settle();

    expect(pane.readClipboard).toHaveBeenCalledWith(true);
    expect(pane.sent()).toBe(`see ${bracketed('C:\\Users\\me\\shot.png "C:\\Users\\me\\My Docs\\report.pdf"')}!`);
    expect(pane.sent()).not.toMatch(/[\r\n]/);
    expect(pane.upload).not.toHaveBeenCalled();
  });

  test('an image-only clipboard in a non-Claude pane is uploaded and its path pasted', async () => {
    const readImage = vi.fn(async () => png());
    const pane = await bindPane({ clip: { text: '', image: true, readImage }, claude: false });
    pane.pressPaste();
    await settle();
    await settle();

    expect(pane.upload).toHaveBeenCalledTimes(1);
    expect(pane.upload.mock.calls[0]![1]).toBe('pasted-image.png');
    expect(pane.sent()).toBe(bracketed('C:\\scratch\\pane-1\\attachments\\pasted-image.png'));
    expect(pane.onUploading.mock.calls.map(([n]) => n)).toEqual([1, 0]);
  });

  test('Claude Code on the daemon machine keeps Alt+V; a remote window uploads instead', async () => {
    const readImage = vi.fn(async () => png());
    const local = await bindPane({ clip: { text: '', image: true, readImage }, claude: true, local: true });
    local.pressPaste();
    await settle();
    expect(local.sent()).toBe('\x1bv');
    expect(local.upload).not.toHaveBeenCalled();

    const remote = await bindPane({ clip: { text: '', image: true, readImage }, claude: true, local: false });
    remote.pressPaste();
    await settle();
    await settle();
    expect(remote.sent()).toBe(bracketed('C:\\scratch\\pane-1\\attachments\\pasted-image.png'));
    expect(remote.sent()).not.toContain('\x1bv');
  });

  test('a remote window does not paste local Explorer paths it cannot share', async () => {
    const pane = await bindPane({ clip: { text: '', image: false, files: ['C:\\here\\a.txt'] }, local: false });
    pane.pressPaste();
    pane.type('x');
    await settle();
    expect(pane.sent()).toBe('x');
  });

  test('text still wins over files and images', async () => {
    const pane = await bindPane({ clip: { text: 'caption', image: true, files: ['C:\\a.png'] } });
    pane.pressPaste();
    await settle();
    expect(pane.sent()).toBe(bracketed('caption'));
  });

  test('a failed upload types nothing, reports the error, and the keys behind it still go', async () => {
    const pane = await bindPane({
      clip: { text: '', image: true, readImage: async () => png() },
      upload: async () => { throw new AttachError('pasted-image.png is too big to attach: 30 MB, the limit is 25 MB.'); },
    });
    pane.type('a');
    pane.pressPaste();
    pane.type('b');
    await settle();
    await settle();

    expect(pane.sent()).toBe('ab');
    expect(pane.onError).toHaveBeenCalledWith('pasted-image.png is too big to attach: 30 MB, the limit is 25 MB.');
  });
});

describe('the inserter (drops)', () => {
  test('inserts quoted paths at its place among keystrokes, waiting for uploads', async () => {
    const uploads: Array<(path: string) => void> = [];
    const pane = await bindPane({ upload: () => new Promise((resolve) => uploads.push(resolve)) });
    pane.type('compare ');
    pane.insert()([{ file: png(), name: 'one.png' }, { path: 'C:\\local\\two words.png' }]);
    pane.type(' and ');
    pane.insert()([{ path: 'C:\\local\\three.pdf' }]);
    pane.type('?');
    await settle();
    expect(pane.sent()).toBe('compare ');

    uploads[0]!('C:\\scratch\\attachments\\one.png');
    await settle();
    await settle();
    expect(pane.sent()).toBe(`compare ${bracketed('C:\\scratch\\attachments\\one.png "C:\\local\\two words.png"')} and ${bracketed('C:\\local\\three.pdf')}?`);
    expect(pane.onError).toHaveBeenLastCalledWith(null);
  });

  test('a drop whose uploads all fail types nothing', async () => {
    const pane = await bindPane({ upload: async () => { throw new Error('Upload of big.pdf failed: upload 413'); } });
    pane.insert()([{ file: png(), name: 'big.pdf' }]);
    pane.type('z');
    await settle();
    await settle();
    expect(pane.sent()).toBe('z');
    expect(pane.onError).toHaveBeenCalledWith('Upload of big.pdf failed: upload 413');
  });

  test('a URL that could not be fetched is typed as text', async () => {
    const pane = await bindPane({});
    pane.insert()([], 'https://example.com/cat.png');
    await settle();
    expect(pane.sent()).toBe(bracketed('https://example.com/cat.png'));
  });
});

describe('attachments helpers', () => {
  test('paths are quoted only when needed', () => {
    expect(quotePath('C:\\a\\b.png')).toBe('C:\\a\\b.png');
    expect(quotePath('C:\\My Files\\b.png')).toBe('"C:\\My Files\\b.png"');
    expect(quotePath('C:\\a&b\\(1).png')).toBe('"C:\\a&b\\(1).png"');
    expect(pathsText(['/tmp/a.png', '/tmp/b c.png'])).toBe('/tmp/a.png "/tmp/b c.png"');
  });

  test('uploadAttachment posts the file with its name and returns the saved path', async () => {
    const fetchImpl = vi.fn(async () => new Response(JSON.stringify({ path: 'C:\\s\\attachments\\räkning 1.pdf', name: 'räkning 1.pdf', bytes: 3 }), { status: 200 }));
    const path = await uploadAttachment('http://127.0.0.1:4499', 'pane 1', new Blob(['pdf'], { type: 'application/pdf' }), 'räkning 1.pdf', 25, fetchImpl as never);
    expect(path).toBe('C:\\s\\attachments\\räkning 1.pdf');
    const [url, init] = fetchImpl.mock.calls[0] as unknown as [string, RequestInit];
    expect(url).toMatch(/^http:\/\/127\.0\.0\.1:4499\/panes\/pane%201\/attachments/);
    expect(init.method).toBe('POST');
    expect((init.headers as Record<string, string>)['X-Sambl-File-Name']).toBe(encodeURIComponent('räkning 1.pdf'));
    expect((init.headers as Record<string, string>)['Content-Type']).toBe('application/pdf');
  });

  test('uploadAttachment refuses files over the cap without sending them, and reports daemon refusals', async () => {
    const fetchImpl = vi.fn();
    const big = { size: 26 * (1 << 20), type: 'application/pdf' } as Blob;
    await expect(uploadAttachment('http://x', 'p', big, 'big.pdf', 25, fetchImpl as never)).rejects.toThrow('big.pdf is too big to attach: 26 MB, the limit is 25 MB.');
    expect(fetchImpl).not.toHaveBeenCalled();

    const refusing = vi.fn(async () => new Response(JSON.stringify({ error: 'no open pane p: it was closed, or never existed' }), { status: 404 }));
    await expect(uploadAttachment('http://x', 'p', new Blob(['x']), 'a.txt', 25, refusing as never)).rejects.toThrow(/Upload of a\.txt failed: .*no open pane p/);
  });

  test('dropItems takes files, data URLs, and falls back to the URL text', async () => {
    const file = new File(['x'], 'photo.jpg', { type: 'image/jpeg' });
    const withFiles = { files: [file], types: ['Files'], getData: () => '' } as unknown as DataTransfer;
    expect(await dropItems(withFiles)).toEqual({ items: [{ file, name: 'photo.jpg' }] });

    const dataUrl = { files: [], types: ['text/uri-list'], getData: (t: string) => (t === 'text/uri-list' ? 'data:image/png;base64,iVBORw0KGgo=' : '') } as unknown as DataTransfer;
    const fromData = await dropItems(dataUrl, (async () => new Response(png())) as never);
    expect(fromData?.items).toHaveLength(1);
    expect((fromData!.items[0] as { name: string }).name).toBe('dropped-image.png');

    const web = { files: [], types: ['text/uri-list'], getData: (t: string) => (t === 'text/uri-list' ? 'https://example.com/cat.png' : '') } as unknown as DataTransfer;
    expect(await dropItems(web, (async () => { throw new TypeError('Failed to fetch'); }) as never)).toEqual({ items: [], text: 'https://example.com/cat.png' });
  });
});
