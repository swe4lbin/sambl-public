// The terminal screen against the fake daemon: read only without "Allow terminal input"; with it,
// the key row sends raw bytes in order, Ctrl+C asks once per minute, and the input bar sends a line.
import { act, fireEvent, renderRouter, screen } from 'expo-router/testing-library';

import { FakeDaemon } from '@/sync/fake-daemon';
import { HomeSync } from '@/sync/home-sync';
import { memoryKv } from '@/test-utils';
import { TerminalScreen } from './TerminalScreen';

jest.useFakeTimers();

const advance = (ms: number) => act(() => jest.advanceTimersByTimeAsync(ms));

async function setup(allow: boolean) {
  const daemon = new FakeDaemon('pc');
  daemon.allowTerminalInput = allow;
  daemon.agents = [{ agent_id: 'agent-1', pane_id: 'pane-1', run_id: 'run-1', run_title: 'Billing export', role: 'orchestrator', title: 'Orchestrator', cols: 100, rows: 30 }];
  daemon.output('agent-1', 'fake claude: ready\r\n');
  let n = 0;
  const sync = new HomeSync({ homeId: 'pc', baseUrl: 'https://pc.example.ts.net', token: async () => 'token-pc', kv: memoryKv(), transport: daemon.transport, fetch: daemon.fetch, newId: () => `r${++n}` });
  await act(() => sync.start());
  await advance(200);
  await renderRouter({ index: () => <TerminalScreen sync={sync} paneId="pane-1" /> }, { initialUrl: '/' });
  await advance(200);
  return { daemon, sync };
}

describe('the terminal screen', () => {
  it('says a sleeping pane is asleep, how a chat message wakes it, and wakes it with terminal input', async () => {
    const daemon = new FakeDaemon('pc');
    daemon.allowTerminalInput = true;
    daemon.agents = [{ agent_id: 'pane-1', pane_id: 'pane-1', run_id: 'run-1', run_title: 'Billing export', role: 'orchestrator', title: 'orchestrator · claude', sleeping: true }];
    let n = 0;
    const sync = new HomeSync({ homeId: 'pc', baseUrl: 'https://pc.example.ts.net', token: async () => 'token-pc', kv: memoryKv(), transport: daemon.transport, fetch: daemon.fetch, newId: () => `r${++n}` });
    await act(() => sync.start());
    await advance(200);
    await renderRouter({ index: () => <TerminalScreen sync={sync} paneId="pane-1" /> }, { initialUrl: '/' });
    await advance(200);
    expect(screen.getByTestId('terminal-asleep')).toBeTruthy();
    expect(screen.getByText(/a message wakes it too/)).toBeTruthy();
    // No feed for a pane without an agent.
    expect(daemon.applied.some((c) => c.kind === 'session-tail')).toBe(false);
    await fireEvent.press(screen.getByTestId('terminal-wake'));
    await advance(200);
    expect(daemon.applied.map((c) => c.kind)).toEqual(['pane-wake']);
  });

  it('is read only without terminal input for this phone, and still shows the pane at its size', async () => {
    const { daemon } = await setup(false);
    expect(screen.getByTestId('terminal-readonly')).toBeTruthy();
    expect(screen.queryByTestId('terminal-keys')).toBeNull();
    expect(screen.getByTestId('terminal-subtitle').props.children).toBe('orchestrator · Billing export · 100×30');
    // Output still flows: the tail was read and the stream carries the pane.
    expect(daemon.applied.some((c) => c.kind === 'session-tail')).toBe(true);
    expect(daemon.stream?.panes.map((p) => p.agentId)).toEqual(['agent-1']);
  });

  it('sends keys raw and in order, asks before the first Ctrl+C of a minute, and sends lines from the input bar', async () => {
    const { daemon } = await setup(true);
    for (const id of ['up', 'down', 'tab', 'esc', 'y', 'n', 'enter']) await fireEvent.press(screen.getByTestId(`terminal-key-${id}`));
    await advance(100);
    expect(daemon.sent.map((s) => s.raw)).toEqual(daemon.sent.map(() => true));
    expect(daemon.sent.map((s) => s.text).join('')).toBe('\x1b[A\x1b[B\t\x1byn\r');

    daemon.sent = [];
    await fireEvent.press(screen.getByTestId('terminal-key-ctrl-c'));
    expect(screen.getByTestId('terminal-interrupt-confirm')).toBeTruthy();
    await fireEvent.press(screen.getByTestId('terminal-interrupt-no'));
    await advance(100);
    expect(daemon.sent).toEqual([]);
    await fireEvent.press(screen.getByTestId('terminal-key-ctrl-c'));
    await fireEvent.press(screen.getByTestId('terminal-interrupt-yes'));
    await advance(100);
    expect(daemon.sent).toEqual([{ agentId: 'agent-1', text: '\x03', raw: true }]);
    // Within the minute it goes at once.
    await fireEvent.press(screen.getByTestId('terminal-key-ctrl-c'));
    await advance(100);
    expect(screen.queryByTestId('terminal-interrupt-confirm')).toBeNull();
    expect(daemon.sent).toHaveLength(2);

    daemon.sent = [];
    await fireEvent.changeText(screen.getByTestId('terminal-input'), 'cargo test -p handlers');
    await fireEvent(screen.getByTestId('terminal-input'), 'submitEditing');
    await advance(100);
    expect(daemon.sent).toEqual([{ agentId: 'agent-1', text: 'cargo test -p handlers', raw: false }]);
    expect(screen.getByTestId('terminal-input').props.value).toBe('');
    // Send on an empty bar is Enter.
    await fireEvent.press(screen.getByTestId('terminal-send'));
    await advance(100);
    expect(daemon.sent.at(-1)).toEqual({ agentId: 'agent-1', text: '\r', raw: true });
  });

  it('says so when the agent is not live', async () => {
    const { daemon, sync } = await setup(true);
    daemon.agents = [];
    daemon.event('agent-exited', 'agents');
    await advance(200);
    expect(sync.getState().data.reads.agents.data?.agents).toEqual([]);
    expect(screen.getByTestId('terminal-missing')).toBeTruthy();
  });
});
