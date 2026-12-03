// The key row's bytes, the input bar's command, the in-order key queue and the Ctrl+C confirm.
import { CTRL_C, INTERRUPT_CONFIRM_MS, KeySender, TERMINAL_KEYS, keysCommand, lineCommand, needsInterruptConfirm } from './keys';

const bytes = (id: string) => TERMINAL_KEYS.find((k) => k.id === id)?.data;

describe('the key row', () => {
  it('sends the bytes a terminal expects for each key, in app-design order', () => {
    expect(TERMINAL_KEYS.map((k) => k.id)).toEqual(['enter', 'esc', 'ctrl-c', 'tab', 'up', 'down', 'left', 'right', 'y', 'n']);
    expect(bytes('enter')).toBe('\r');
    expect(bytes('esc')).toBe('\x1b');
    expect(bytes('ctrl-c')).toBe('\x03');
    expect(bytes('ctrl-c')).toBe(CTRL_C);
    expect(bytes('tab')).toBe('\t');
    expect(bytes('up')).toBe('\x1b[A');
    expect(bytes('down')).toBe('\x1b[B');
    expect(bytes('right')).toBe('\x1b[C');
    expect(bytes('left')).toBe('\x1b[D');
    expect(bytes('y')).toBe('y');
    expect(bytes('n')).toBe('n');
    // Every key has a name for VoiceOver and a short label.
    for (const key of TERMINAL_KEYS) {
      expect(key.name.length).toBeGreaterThan(0);
      expect(key.label.length).toBeLessThanOrEqual(3);
    }
  });

  it('sends keys raw, verbatim', () => {
    expect(keysCommand('agent-1', '\x1b[A', 't1')).toEqual({ kind: 'session-send', agent_id: 'agent-1', text: '\x1b[A', raw: true, trace_id: 't1' });
    // Each send gets its own trace id (the daemon requires one).
    expect(keysCommand('agent-1', 'y')).toMatchObject({ trace_id: expect.stringMatching(/^m/) });
  });
});

describe('the input bar', () => {
  it('sends a line for the daemon to type with Enter, and Enter alone for an empty bar', () => {
    expect(lineCommand('agent-1', 'cargo test -p handlers', 't1')).toEqual({ kind: 'session-send', agent_id: 'agent-1', text: 'cargo test -p handlers', raw: false, trace_id: 't1' });
    expect(lineCommand('agent-1', '', 't2')).toEqual({ kind: 'session-send', agent_id: 'agent-1', text: '\r', raw: true, trace_id: 't2' });
    expect(lineCommand('agent-1', '   ', 't3')).toEqual({ kind: 'session-send', agent_id: 'agent-1', text: '\r', raw: true, trace_id: 't3' });
  });

  it('turns pasted line breaks into spaces so a paragraph submits once', () => {
    expect(lineCommand('agent-1', 'first\nsecond\r\nthird')).toMatchObject({ text: 'first second third', raw: false });
  });
});

describe('Ctrl+C', () => {
  it('asks once per minute', () => {
    expect(needsInterruptConfirm(null, 1_000)).toBe(true);
    expect(needsInterruptConfirm(1_000, 1_000 + INTERRUPT_CONFIRM_MS - 1)).toBe(false);
    expect(needsInterruptConfirm(1_000, 1_000 + INTERRUPT_CONFIRM_MS)).toBe(true);
  });
});

describe('KeySender', () => {
  it('sends one request at a time; keys pressed meanwhile go whole and in order in the next one', async () => {
    const sent: string[] = [];
    const answers: (() => void)[] = [];
    const sender = new KeySender((data) => {
      sent.push(data);
      return new Promise<void>((resolve) => answers.push(resolve));
    });
    sender.press('\x1b[A');
    sender.press('\x1b[B');
    sender.press('y');
    expect(sent).toEqual(['\x1b[A']);
    answers.shift()!();
    await Promise.resolve();
    await Promise.resolve();
    expect(sent).toEqual(['\x1b[A', '\x1b[By']);
    answers.shift()!();
    await Promise.resolve();
    await Promise.resolve();
    expect(sender.idle).toBe(true);
  });

  it('reports a refused key and goes on with the next', async () => {
    const errors: (string | null)[] = [];
    let fail = true;
    const sender = new KeySender(async () => {
      if (fail) throw new Error('not allowed from this device: turn on "Allow terminal input" for this device');
    }, (e) => errors.push(e));
    sender.press('\r');
    await new Promise((r) => setImmediate(r));
    expect(errors).toEqual(['not allowed from this device: turn on "Allow terminal input" for this device']);
    fail = false;
    sender.press('\r');
    await new Promise((r) => setImmediate(r));
    expect(errors.at(-1)).toBeNull();
  });
});
