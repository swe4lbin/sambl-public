// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { NeedsDrawer } from './NeedsDrawer';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';
import { usePool } from './store';
import { CLAUDE_DIALOG, INPUT_HELD, attentionDetailAction, type AttentionItem } from './attention-model';
import { postCmd } from './daemon';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(async () => { throw new Error('offline'); }),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));

let host: HTMLDivElement;
let root: Root;
const button = (label: string) => [...host.querySelectorAll('button')].find((item) => item.textContent?.trim() === label);
const click = (element: Element | null | undefined) => {
  if (!element) throw new Error('missing element');
  act(() => (element as HTMLElement).dispatchEvent(new MouseEvent('click', { bubbles: true })));
};

const dialogItem: AttentionItem = {
  id: 'claude-dialog-pane-3',
  kind: CLAUDE_DIALOG,
  label: 'Claude Code is showing a dialog in session-1',
  runId: 'run-1',
  agentId: 'agent-3',
  screenLines: ['Teach auto mode about your environment?', '❯ 1. Yes', '2. Not now', 'Enter to confirm · Esc to cancel'],
};

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  usePool.setState({ runId: 'run-1', conn: 'live', attention: [dialogItem], attentionDetailId: null, sessions: [], runs: [{ id: 'run-1', title: 'Checkout', root: 'C:/repo', attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS }] });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('Claude Code dialog attention item', () => {
  it('shows the dialog on demand and sends nothing to the daemon', () => {
    act(() => { usePool.setState({ needsOpen: true }); root.render(<NeedsDrawer />); });
    expect(host.textContent).toContain('Claude Code is showing a dialog in session-1');
    expect(button('Resolve')).toBeUndefined();
    click(button('Show dialog'));
    expect(host.querySelector('.attn-screen')?.textContent).toBe(dialogItem.screenLines!.join('\n'));
    click(button('Show dialog'));
    expect(host.querySelector('.attn-screen')).toBeNull();
    expect(vi.mocked(postCmd)).not.toHaveBeenCalled();
  });

  it('has no detail without the dialog lines', () => {
    expect(attentionDetailAction({ kind: CLAUDE_DIALOG })).toBeNull();
    expect(attentionDetailAction(dialogItem)).toBe('Show dialog');
  });
});

describe('Held input attention item', () => {
  const heldItem: AttentionItem = {
    id: 'input-held-pane-4',
    kind: INPUT_HELD,
    label: "Sambl is holding 2 messages for worker: its screen does not show the agent's input box.",
    runId: 'run-1',
    agentId: 'agent-4',
    screenLines: ['Select login method:', '❯ 1. Claude account with subscription'],
  };

  it('shows the pane\'s last screen on demand and sends nothing to the daemon', () => {
    usePool.setState({ attention: [heldItem] });
    act(() => { usePool.setState({ needsOpen: true }); root.render(<NeedsDrawer />); });
    expect(host.textContent).toContain('Sambl is holding 2 messages for worker');
    click(button('Last screen'));
    const screen = host.querySelector('.attn-screen');
    expect(screen?.textContent).toBe(heldItem.screenLines!.join('\n'));
    expect(screen?.getAttribute('aria-label')).toBe("Last lines of the pane's screen");
    expect(vi.mocked(postCmd)).not.toHaveBeenCalled();
    expect(attentionDetailAction({ kind: INPUT_HELD })).toBeNull();
  });
});

describe('Held input the detection may have missed', () => {
  const missItem: AttentionItem = {
    id: 'input-held-pane-5',
    kind: INPUT_HELD,
    label: "Sambl is holding 1 message for worker: its screen shows no dialog, prompt or typed text, but no input box Sambl recognises either. Sambl's screen detection may not recognise this agent's screen: if the pane's input box is empty and idle, Type anyway sends the held text.",
    runId: 'run-1',
    agentId: 'agent-5',
    screenLines: ['▌', '   (an input box Sambl does not know)'],
    typeAnyway: true,
  };

  it('offers the last screen and Type anyway, which asks the daemon to type the held text', () => {
    usePool.setState({ attention: [missItem] });
    act(() => { usePool.setState({ needsOpen: true }); root.render(<NeedsDrawer />); });
    expect(host.textContent).toContain('may not recognise this agent');
    click(button('Last screen'));
    expect(host.querySelector('.attn-screen')?.textContent).toBe(missItem.screenLines!.join('\n'));
    expect(vi.mocked(postCmd)).not.toHaveBeenCalled();
    click(button('Type anyway'));
    expect(vi.mocked(postCmd).mock.calls.map(([, params]) => params)).toContainEqual({ kind: 'input-type-anyway', agent_id: 'agent-5' });
  });

  it('is not offered for a held item explained by the screen', () => {
    usePool.setState({ attention: [{ ...missItem, typeAnyway: undefined }] });
    act(() => { usePool.setState({ needsOpen: true }); root.render(<NeedsDrawer />); });
    expect(button('Type anyway')).toBeUndefined();
    expect(button('Last screen')).toBeDefined();
  });
});
