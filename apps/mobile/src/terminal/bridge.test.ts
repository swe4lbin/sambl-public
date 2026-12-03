// The bridge's message protocol on both sides (ADR-010 section 6): the app's TermBridge talking to the
// page's core (page-runtime.ts) over JSON strings, with a fake xterm. Coalescing per frame, flow
// control by acks, resets, Follow and the scale.
import { MAX_IN_FLIGHT, TermBridge } from './bridge';
import { copyText, createPageCore, MAX_ZOOM, terminalScale, type InitMessage, type TermLike } from './page-runtime';
import { parseFromPage, parseToPage } from './protocol';
import { TERMINAL_THEME } from './theme';

/** xterm as far as the page uses it: writes parse when the test says so. */
class FakeTerm implements TermLike {
  text = '';
  resets = 0;
  parsing: (() => void)[] = [];
  baseY = 0;
  viewportY = 0;
  private scroll: (() => void)[] = [];
  private parsed: (() => void)[] = [];
  constructor(public cols: number, public rows: number) {}
  get buffer() {
    const baseY = () => this.baseY;
    const viewportY = () => this.viewportY;
    return { active: { get baseY() { return baseY(); }, get viewportY() { return viewportY(); }, length: 0, getLine: () => undefined } };
  }
  write(data: string, callback?: () => void) {
    this.parsing.push(() => {
      // RIS (ESC c) resets the terminal in-band, as xterm parses it.
      if (data.startsWith('\x1bc')) {
        this.text = '';
        this.resets += 1;
        data = data.slice(2);
      }
      this.text += data;
      // New lines push the buffer; a view at the bottom stays there.
      const lines = (data.match(/\n/g) ?? []).length;
      const wasBottom = this.viewportY === this.baseY;
      this.baseY += lines;
      if (wasBottom) this.viewportY = this.baseY;
      for (const l of this.parsed) l();
      callback?.();
    });
  }
  parseAll() {
    while (this.parsing.length) this.parsing.shift()!();
  }
  resize(cols: number, rows: number) {
    this.cols = cols;
    this.rows = rows;
  }
  scrollToBottom() {
    this.viewportY = this.baseY;
    for (const l of this.scroll) l();
  }
  userScroll(to: number) {
    this.viewportY = to;
    for (const l of this.scroll) l();
  }
  onScroll(listener: () => void) {
    this.scroll.push(listener);
    return { dispose: () => {} };
  }
  onWriteParsed(listener: () => void) {
    this.parsed.push(listener);
    return { dispose: () => {} };
  }
}

/** The app's bridge wired to a page core, frames run by hand. */
function wire(maxInFlight?: number) {
  let term: FakeTerm | null = null;
  let init: InitMessage | null = null;
  const frames: (() => void)[] = [];
  const toApp: string[] = [];
  const toPage: string[] = [];
  const fromPage: string[] = [];
  let layouts = 0;
  const core = createPageCore({
    createTerm: (message) => {
      init = message;
      term = new FakeTerm(message.cols, message.rows);
      return term;
    },
    post: (message) => {
      const text = JSON.stringify(message);
      fromPage.push(text);
      bridge.receive(text);
    },
    layout: () => void (layouts += 1),
    now: () => 0,
    raf: () => {},
  });
  const bridge = new TermBridge({ cols: 120, rows: 40, fontSize: 13, theme: TERMINAL_THEME, follow: true }, {
    schedule: (fn) => {
      frames.push(fn);
      return () => {
        const at = frames.indexOf(fn);
        if (at >= 0) frames.splice(at, 1);
      };
    },
    onMessage: (m) => toApp.push(m.type),
    maxInFlight,
  });
  bridge.connect((message) => {
    toPage.push(message);
    core.receive(message);
  });
  const frame = () => {
    const due = frames.splice(0);
    for (const fn of due) fn();
  };
  return { bridge, core, frame, toPage, fromPage, toApp, term: () => term!, init: () => init, layouts: () => layouts };
}

const sent = (toPage: string[]) => toPage.map((m) => JSON.parse(m));

describe('the terminal bridge', () => {
  it('holds output until the page is ready, then sends init with the PTY size and the output', () => {
    const t = wire();
    t.bridge.write('$ cargo test\r\n', true);
    t.bridge.write('Compiling\r\n');
    t.frame();
    expect(t.toPage).toEqual([]);
    t.bridge.receive(JSON.stringify({ type: 'ready' }));
    expect(t.init()).toMatchObject({ type: 'init', cols: 120, rows: 40, fontSize: 13, follow: true });
    expect(t.layouts()).toBe(1);
    t.frame();
    expect(sent(t.toPage).at(-1)).toEqual({ type: 'write', data: '$ cargo test\r\nCompiling\r\n', reset: true });
    t.term().parseAll();
    expect(t.term().text).toBe('$ cargo test\r\nCompiling\r\n');
    expect(t.core.stats()).toMatchObject({ writes: 1, resets: 1, bytes: 25 });
    expect(t.bridge.unacked).toBe(0);
  });

  it('coalesces everything within a frame into one write', () => {
    const t = wire();
    t.bridge.receive(JSON.stringify({ type: 'ready' }));
    for (let i = 0; i < 500; i += 1) t.bridge.write(`line ${i}\r\n`);
    t.frame();
    const writes = sent(t.toPage).filter((m) => m.type === 'write');
    expect(writes).toHaveLength(1);
    expect(writes[0].data.split('\r\n')).toHaveLength(501);
  });

  it('sends no more than maxInFlight unparsed bytes; the rest waits, joined, for the acks', () => {
    const t = wire(100);
    t.bridge.receive(JSON.stringify({ type: 'ready' }));
    t.bridge.write('a'.repeat(120));
    t.frame();
    t.bridge.write('b'.repeat(50));
    t.bridge.write('c'.repeat(50));
    t.frame();
    expect(sent(t.toPage).filter((m) => m.type === 'write')).toHaveLength(1);
    expect(t.bridge.unacked).toBe(120);
    // xterm parses; its ack lets the waiting output go, as one message.
    t.term().parseAll();
    expect(t.bridge.unacked).toBe(0);
    t.frame();
    const writes = sent(t.toPage).filter((m) => m.type === 'write');
    expect(writes).toHaveLength(2);
    expect(writes[1].data).toBe('b'.repeat(50) + 'c'.repeat(50));
    expect(MAX_IN_FLIGHT).toBeGreaterThanOrEqual(64 * 1024);
  });

  it('a reset drops older output that still waits and replaces the screen', () => {
    const t = wire(10);
    t.bridge.receive(JSON.stringify({ type: 'ready' }));
    t.bridge.write('old output 1');
    t.frame();
    t.bridge.write('old output 2');
    t.bridge.write('the replay', true);
    t.frame();
    t.term().parseAll();
    expect(t.term().text).toBe('the replay');
    expect(t.term().resets).toBe(1);
    expect(t.bridge.stats.resets).toBe(1);
  });

  it('follows the newest output, stops following when the user scrolls up, and jumps back on request', () => {
    const t = wire();
    t.bridge.receive(JSON.stringify({ type: 'ready' }));
    t.bridge.write('1\n2\n3\n');
    t.frame();
    t.term().parseAll();
    expect(t.term().viewportY).toBe(3);
    t.term().userScroll(1);
    expect(sent(t.fromPage).at(-1)).toEqual({ type: 'scroll', atBottom: false, follow: false });
    expect(t.core.following()).toBe(false);
    // New output no longer moves the view.
    t.bridge.write('4\n');
    t.frame();
    t.term().parseAll();
    expect(t.term().viewportY).toBe(1);
    // Follow again: to the bottom, and it stays there.
    t.bridge.setFollow(true);
    expect(t.term().viewportY).toBe(4);
    expect(sent(t.fromPage).at(-1)).toEqual({ type: 'scroll', atBottom: true, follow: true });
    t.bridge.write('5\n');
    t.frame();
    t.term().parseAll();
    expect(t.term().viewportY).toBe(5);
  });

  it('draws a desktop resize at the new size without asking the PTY for one', () => {
    const t = wire();
    t.bridge.receive(JSON.stringify({ type: 'ready' }));
    t.bridge.setSize(120, 40);
    expect(sent(t.toPage).filter((m) => m.type === 'size')).toHaveLength(0);
    t.bridge.setSize(100, 30);
    expect(t.term()).toMatchObject({ cols: 100, rows: 30 });
    expect(t.layouts()).toBe(2);
    // Nothing the page sends asks for a resize of the PTY.
    expect(sent(t.fromPage).every((m) => m.type === 'ack' || m.type === 'scroll')).toBe(true);
  });

  it('a reloaded page gets init again', () => {
    const t = wire();
    t.bridge.receive(JSON.stringify({ type: 'ready' }));
    t.bridge.receive(JSON.stringify({ type: 'ready' }));
    expect(sent(t.toPage).filter((m) => m.type === 'init')).toHaveLength(2);
    expect(t.toApp.filter((m) => m === 'ready')).toHaveLength(2);
  });
});

describe('the bridge messages', () => {
  it('drops what is not a bridge message', () => {
    expect(parseFromPage('not json')).toBeNull();
    expect(parseFromPage({ type: 'ack', bytes: -1 })).toBeNull();
    expect(parseFromPage(JSON.stringify({ type: 'resize', cols: 80, rows: 24 }))).toBeNull();
    expect(parseFromPage('{"type":"scroll","atBottom":true,"follow":false}')).toEqual({ type: 'scroll', atBottom: true, follow: false });
    expect(parseToPage('{"type":"write"}')).toBeNull();
    expect(parseToPage('{"type":"size","cols":0,"rows":24}')).toBeNull();
    expect(parseToPage({ type: 'write', data: 'x', reset: 'yes' })).toEqual({ type: 'write', data: 'x' });
    expect(parseToPage('{"type":"init","cols":120,"rows":40,"fontSize":13,"theme":{}}')).toMatchObject({ type: 'init', follow: true });
  });
});

describe('terminalScale', () => {
  it('fits the PTY width to the screen, never above 1, with pinch zoom up to MAX_ZOOM', () => {
    // 120 columns at 13 px are about 960 px wide; a 393 px phone shows them at about 0.41.
    expect(terminalScale(393, 960)).toBeCloseTo(0.409, 3);
    expect(terminalScale(1200, 960)).toBe(1);
    expect(terminalScale(393, 960, 2)).toBeCloseTo(0.819, 3);
    expect(terminalScale(393, 960, 100)).toBe(MAX_ZOOM);
    expect(terminalScale(393, 960, 0.5)).toBeCloseTo(0.409, 3);
    expect(terminalScale(0, 960)).toBe(1);
  });
});

describe('copying terminal text', () => {
  /** A buffer of `lines` with the view from `top`, and maybe a selection. */
  const termWith = (lines: string[], top: number, rows: number, selection?: string): TermLike => ({
    cols: 80,
    rows,
    buffer: { active: { baseY: Math.max(0, lines.length - rows), viewportY: top, length: lines.length, getLine: (y: number) => ({ translateToString: () => lines[y] ?? '' }) } },
    write: () => {},
    resize: () => {},
    scrollToBottom: () => {},
    onScroll: () => ({ dispose: () => {} }),
    onWriteParsed: () => ({ dispose: () => {} }),
    hasSelection: () => !!selection,
    getSelection: () => selection ?? '',
  });

  it('takes the selection, else the lines in view without trailing blank lines', () => {
    expect(copyText(termWith(['a', 'b', 'c', 'd', ''], 1, 4))).toEqual({ text: 'b\nc\nd', selection: false });
    expect(copyText(termWith(['a', 'b'], 0, 4, 'b'))).toEqual({ text: 'b', selection: true });
  });

  it('asks the page over the bridge and gets the text back', async () => {
    const t = wire();
    t.bridge.receive(JSON.stringify({ type: 'ready' }));
    const got = t.bridge.requestText();
    expect(sent(t.toPage).at(-1)).toEqual({ type: 'copy', id: 1 });
    await expect(got).resolves.toEqual({ text: '', selection: false });
    expect(parseToPage({ type: 'copy', id: 'x' })).toBeNull();
    expect(parseFromPage({ type: 'text', id: 2, text: 'hi', selection: true })).toEqual({ type: 'text', id: 2, text: 'hi', selection: true });
  });

  it('answers null before the page is ready', async () => {
    const t = wire();
    await expect(t.bridge.requestText()).resolves.toBeNull();
  });
});
