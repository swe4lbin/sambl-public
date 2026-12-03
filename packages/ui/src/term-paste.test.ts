// @vitest-environment jsdom
import { afterEach, describe, expect, test, vi } from 'vitest';
import { Terminal } from '@xterm/xterm';
import { bindLive, CLAUDE_IMAGE_PASTE_KEY, isPasteKey, type ClipboardContent, type TermSink } from './term-bind';
import { agentCliFromBinary } from './store';

/**
 * A pane terminal whose paste() is xterm's own (bracketed paste switched on,
 * as Claude Code does) and whose keys behave like xterm's: a key the custom
 * handler lets through becomes input, so Ctrl+V would send ^V.
 */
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
      // Unopened, xterm emits the paste and then fails to clear its missing textarea.
      try { xterm.paste(text); } catch (error) { if (!String(error).includes("'value'")) throw error; }
    },
    addKeyHandler: (handler) => {
      onKey = handler;
      return { dispose: () => { onKey = null; } };
    },
  };
  /** One key press through the custom handler; returns what the handler said per event. */
  const press = (init: KeyboardEventInit): { events: KeyboardEvent[]; handled: boolean[] } => {
    const events = (['keydown', 'keypress', 'keyup'] as const).map((type) => new KeyboardEvent(type, { bubbles: true, cancelable: true, ...init }));
    const handled = events.map((event) => {
      const passed = onKey ? onKey(event) : true;
      if (passed && event.type === 'keydown') {
        if (init.ctrlKey && init.key?.length === 1) onData?.(String.fromCharCode(init.key.toUpperCase().charCodeAt(0) - 64));
        else if (init.key?.length === 1) onData?.(init.key);
      }
      return passed;
    });
    return { events, handled };
  };
  return {
    term,
    press,
    type: (data: string) => onData?.(data),
    dispose: () => { dataSub.dispose(); xterm.dispose(); },
  };
}

const CTRL_V: KeyboardEventInit = { key: 'v', code: 'KeyV', ctrlKey: true };
const CTRL_SHIFT_V: KeyboardEventInit = { key: 'V', code: 'KeyV', ctrlKey: true, shiftKey: true };
const idle = async () => ({ tail: '', cursor: 0, truncated: false });
const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

const cleanups: Array<() => void> = [];
afterEach(() => { for (const cleanup of cleanups.splice(0)) cleanup(); });

async function bindPane(opts: {
  readClipboard: (image: boolean) => Promise<ClipboardContent>;
  claude?: boolean;
  element?: Element;
}) {
  const pane = await pasteTerm();
  const batches: string[] = [];
  const send = vi.fn(async (_agent: string, text: string) => { batches.push(text); });
  const readClipboard = vi.fn(opts.readClipboard);
  const stop = await bindLive(pane.term, 'agent-1', {
    tail: idle,
    send,
    pollMs: 60_000,
    readClipboard,
    isClaudeCode: () => opts.claude ?? false,
    element: opts.element,
  });
  cleanups.push(() => { stop(); pane.dispose(); });
  return { ...pane, readClipboard, sent: () => batches.join(''), batches };
}

describe('Ctrl+V in a pane terminal', () => {
  test.each([
    ['Ctrl+V', CTRL_V],
    ['Ctrl+Shift+V', CTRL_SHIFT_V],
  ])('%s pastes clipboard text once, bracketed, and never sends ^V', async (_name, key) => {
    const pane = await bindPane({ readClipboard: async () => ({ text: 'line one\nline two', image: false }) });
    const { events, handled } = pane.press(key);
    await settle();

    expect(handled).toEqual([false, false, false]);
    // Cancelling the keydown also cancels WebView2's own paste of the same text.
    expect(events[0]!.defaultPrevented).toBe(true);
    expect(pane.readClipboard).toHaveBeenCalledTimes(1);
    expect(pane.sent()).toBe('\x1b[200~line one\rline two\x1b[201~');
    expect(pane.sent()).not.toContain('\x16');
  });

  test('a paste event the key still causes does not reach xterm a second time', async () => {
    const element = document.createElement('div');
    const textarea = document.createElement('textarea');
    element.append(textarea);
    document.body.append(element);
    cleanups.push(() => element.remove());
    const xtermPaste = vi.fn();
    textarea.addEventListener('paste', xtermPaste);
    const pane = await bindPane({ readClipboard: async () => ({ text: 'once', image: false }), element });

    pane.press(CTRL_V);
    textarea.dispatchEvent(new Event('paste', { bubbles: true, cancelable: true }));
    await settle();

    expect(xtermPaste).not.toHaveBeenCalled();
    expect(pane.sent()).toBe('\x1b[200~once\x1b[201~');
  });

  test('keys typed around a paste keep their order, even while the clipboard read is pending', async () => {
    const reads: Array<(clip: ClipboardContent) => void> = [];
    const pane = await bindPane({ readClipboard: () => new Promise((resolve) => reads.push(resolve)) });

    pane.type('a');
    pane.press(CTRL_V);
    pane.type('b');
    pane.press(CTRL_V);
    pane.type('c');
    await settle();
    expect(pane.sent()).toBe('a');

    // The second read finishing first still waits for the first paste.
    reads[1]!({ text: 'Y', image: false });
    await settle();
    expect(pane.sent()).toBe('a');
    reads[0]!({ text: 'X', image: false });
    await settle();

    expect(pane.sent()).toBe('a\x1b[200~X\x1b[201~b\x1b[200~Y\x1b[201~c');
    pane.type('d');
    await settle();
    expect(pane.sent()).toBe('a\x1b[200~X\x1b[201~b\x1b[200~Y\x1b[201~cd');
  });

  test('an image-only clipboard sends Claude Code its image paste key', async () => {
    const pane = await bindPane({ readClipboard: async (image) => ({ text: '', image }), claude: true });
    pane.type('look: ');
    pane.press(CTRL_V);
    pane.type('!');
    await settle();

    expect(pane.readClipboard).toHaveBeenCalledWith(true);
    expect(CLAUDE_IMAGE_PASTE_KEY).toBe('\x1bv');
    expect(pane.sent()).toBe('look: \x1bv!');
  });

  test('an image-only clipboard sends nothing to a plain shell', async () => {
    const pane = await bindPane({ readClipboard: async () => ({ text: '', image: true }), claude: false });
    pane.press(CTRL_V);
    pane.type('ls');
    await settle();

    expect(pane.readClipboard).toHaveBeenCalledWith(false);
    expect(pane.sent()).toBe('ls');
  });

  test('text wins over an image, and a failed read pastes nothing', async () => {
    let fail = false;
    const pane = await bindPane({
      readClipboard: async () => {
        if (fail) throw new Error('clipboard busy');
        return { text: 'caption', image: true };
      },
      claude: true,
    });
    pane.press(CTRL_V);
    await settle();
    expect(pane.sent()).toBe('\x1b[200~caption\x1b[201~');

    fail = true;
    pane.press(CTRL_V);
    pane.type('x');
    await settle();
    expect(pane.sent()).toBe('\x1b[200~caption\x1b[201~x');
  });

  test('Ctrl+C and other keys still reach the PTY as before', async () => {
    const pane = await bindPane({ readClipboard: async () => ({ text: 'never', image: false }) });
    expect(pane.press({ key: 'c', code: 'KeyC', ctrlKey: true }).handled).toEqual([true, true, true]);
    expect(pane.press({ key: 'v', code: 'KeyV' }).handled).toEqual([true, true, true]);
    expect(pane.press({ key: 'v', code: 'KeyV', altKey: true }).handled).toEqual([true, true, true]);
    await settle();

    expect(pane.readClipboard).not.toHaveBeenCalled();
    expect(pane.sent()).toBe('\x03vv');
  });
});

test('isPasteKey takes Ctrl(+Shift)+V, including the V key of a non-Latin layout', () => {
  expect(isPasteKey({ key: 'v', code: 'KeyV', ctrlKey: true, altKey: false, metaKey: false })).toBe(true);
  expect(isPasteKey({ key: 'V', code: 'KeyV', ctrlKey: true, altKey: false, metaKey: false })).toBe(true);
  expect(isPasteKey({ key: 'м', code: 'KeyV', ctrlKey: true, altKey: false, metaKey: false })).toBe(true);
  // Dvorak: the key labelled v is not at KeyV, and KeyV types k.
  expect(isPasteKey({ key: 'k', code: 'KeyV', ctrlKey: true, altKey: false, metaKey: false })).toBe(false);
  expect(isPasteKey({ key: 'v', code: 'KeyV', ctrlKey: true, altKey: true, metaKey: false })).toBe(false);
  expect(isPasteKey({ key: 'c', code: 'KeyC', ctrlKey: true, altKey: false, metaKey: false })).toBe(false);
});

test('agentCliFromBinary matches the daemon: file stem, any case', () => {
  expect(agentCliFromBinary('claude')).toBe('claude');
  expect(agentCliFromBinary('C:\\Users\\me\\AppData\\Roaming\\npm\\Claude.cmd')).toBe('claude');
  expect(agentCliFromBinary('/usr/local/bin/omp')).toBe('omp');
  expect(agentCliFromBinary('')).toBeUndefined();
  expect(agentCliFromBinary('pwsh.exe')).toBeUndefined();
  expect(agentCliFromBinary(undefined)).toBeUndefined();
});
