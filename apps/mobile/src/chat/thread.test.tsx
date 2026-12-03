// The conversation screen against the fake daemon: send from the composer, a refused send retried from
// its bubble, the "↓ n new" pill while scrolled up, and staying at the bottom while pinned.
import { act, fireEvent, renderRouter, screen } from 'expo-router/testing-library';
import * as Clipboard from 'expo-clipboard';
import { FlatList, Text } from 'react-native';

import { STALE_MS } from '@/sync/outbox';

import { FakeDaemon } from '@/sync/fake-daemon';
import { HomeSync } from '@/sync/home-sync';
import { memoryKv } from '@/test-utils';
import { Thread } from './Thread';

const RUN = 'run-1';

const advance = (ms: number) => act(() => jest.advanceTimersByTimeAsync(ms));

async function setup(extra: { agent?: boolean; working?: boolean } = {}) {
  const daemon = new FakeDaemon('pc');
  daemon.conversations = [{ run_id: RUN, title: 'Billing export', kind: 'plan', workspace_id: 'w', recipient: 'orchestrator', ...(extra.agent ? { agent_id: 'agent-orch' } : {}), ...(extra.working ? { working: true } : {}) }];
  if (extra.agent) daemon.agents = [{ agent_id: 'agent-orch', pane_id: 'pane-7', run_id: RUN, run_title: 'Billing export', role: 'orchestrator', title: 'orchestrator' }];
  daemon.addLines(RUN, Array.from({ length: 30 }, (_, i) => ({ side: i % 2 ? 'agent' : 'user', body: `line ${i + 1}` }) as const));
  let n = 0;
  const kv = memoryKv();
  const sync = new HomeSync({ homeId: 'pc', baseUrl: 'https://pc.example.ts.net', token: async () => 'token-pc', kv, transport: daemon.transport, fetch: daemon.fetch, newId: () => `r${++n}`, now: () => Date.now() });
  await renderRouter({ index: () => <Thread sync={sync} homeName="Windows PC" runId={RUN} />, 'pane/[id]': () => <Text testID="pane-screen">pane</Text> }, { initialUrl: '/' });
  await act(() => sync.start());
  await advance(200);
  return { daemon, sync };
}

const scrollTo = (y: number) =>
  fireEvent.scroll(screen.getByTestId('chat-thread'), { nativeEvent: { contentOffset: { x: 0, y }, contentSize: { width: 393, height: 3000 }, layoutMeasurement: { width: 393, height: 700 } } });

describe('a conversation', () => {
  it('sends from the composer and shows each line\'s delivery state; a refused one is retried from its bubble', async () => {
    const { daemon, sync } = await setup();
    expect(await screen.findByText('line 30')).toBeTruthy();

    daemon.refuse = 'message-send';
    await fireEvent.changeText(screen.getByTestId('composer-input'), '  Leave the admin handlers out for now.  ');
    await fireEvent.press(screen.getByTestId('composer-send'));
    await advance(200);
    const [item] = sync.getState().outbox;
    expect(item?.state).toBe('failed');
    expect(screen.getByTestId('composer-input').props.value).toBe('');
    expect(screen.getByTestId(`chat-line-${item!.clientId}-meta`).props.children).toMatch(/! failed/);
    expect(screen.getByText('refused: message-send')).toBeTruthy();

    daemon.refuse = null;
    await fireEvent.press(screen.getByTestId(`chat-retry-${item!.clientId}`));
    await advance(200);
    const sent = sync.outbox.find(item!.clientId)!;
    expect(sent.state).toBe('sent');
    expect(daemon.messages.get(RUN)?.at(-1)?.message.body).toBe('Leave the admin handlers out for now.');
    expect(screen.queryByTestId(`chat-retry-${item!.clientId}`)).toBeNull();
    expect(screen.getByTestId(`chat-line-${item!.clientId}-meta`).props.children).toMatch(/✓$/);

    daemon.deliver(sent.messageId!);
    await advance(200);
    expect(screen.getByTestId(`chat-line-${item!.clientId}-meta`).props.children).toMatch(/✓✓$/);

    // The agent answers: the reply shows, rendered as markdown.
    daemon.reply(RUN, 'Done: the admin handlers stay as they are.');
    await advance(200);
    expect(screen.getByText('Done: the admin handlers stay as they are.')).toBeTruthy();
  });

  it('stays at the bottom while pinned, and shows "↓ 2 new" instead of jumping while scrolled up', async () => {
    const { daemon, sync } = await setup();
    const toOffset = jest.spyOn(FlatList.prototype, 'scrollToOffset');
    expect(await screen.findByText('line 30')).toBeTruthy();

    // At the bottom: a reply keeps the list there, and the conversation counts as seen.
    toOffset.mockClear();
    const first = daemon.reply(RUN, 'first reply');
    await advance(200);
    expect(screen.getByText('first reply')).toBeTruthy();
    expect(toOffset).toHaveBeenCalledWith({ offset: 0, animated: true });
    expect(sync.getState().data.seen?.[`${RUN}|orchestrator`]).toBe(Number(first.message.created_at));
    expect(screen.queryByTestId('chat-new-pill')).toBeNull();

    // Scrolled up: two replies show as a pill, the list stays where the user reads, nothing is marked seen.
    await scrollTo(600);
    toOffset.mockClear();
    daemon.reply(RUN, 'second reply');
    daemon.reply(RUN, 'third reply');
    await advance(200);
    expect(screen.getByTestId('chat-new-pill')).toBeTruthy();
    expect(screen.getByText('↓ 2 new')).toBeTruthy();
    expect(toOffset).not.toHaveBeenCalled();
    expect(sync.getState().data.seen?.[`${RUN}|orchestrator`]).toBe(Number(first.message.created_at));

    // The pill goes to the newest line and pins again.
    await fireEvent.press(screen.getByTestId('chat-new-pill'));
    await advance(50);
    expect(toOffset).toHaveBeenCalledWith({ offset: 0, animated: true });
    expect(screen.queryByTestId('chat-new-pill')).toBeNull();
    expect(sync.getState().data.seen?.[`${RUN}|orchestrator`]).toBe(Number(daemon.messages.get(RUN)?.at(-1)?.message.created_at));
    toOffset.mockRestore();
    await act(() => sync.stop());
  });

  it('loads older lines when scrolled to the top', async () => {
    const { daemon, sync } = await setup();
    daemon.addLines(RUN, Array.from({ length: 40 }, (_, i) => ({ side: 'agent', body: `more ${i + 1}` }) as const));
    await advance(200);
    // 70 lines: the newest page holds 50.
    expect(sync.getState().data.messages[`${RUN}|orchestrator`]?.data?.more_before).toBe(true);
    // The inverted list's far end is the top of the thread.
    await fireEvent(screen.getByTestId('chat-thread'), 'onEndReached', { distanceFromEnd: 0 });
    await advance(200);
    expect(sync.getState().older[`${RUN}|orchestrator`]?.lines).toHaveLength(20);
    expect(daemon.reads.filter((r) => r === `conversations/${RUN}/messages`).length).toBeGreaterThanOrEqual(2);
    await act(() => sync.stop());
  });

  it('long-press on a line: Copy, Reply quotes it in the composer, Open in terminal goes to the agent’s pane', async () => {
    const { sync } = await setup({ agent: true });
    expect(await screen.findByText('line 30')).toBeTruthy();
    const line = sync.getState().data.messages[`${RUN}|orchestrator`]!.data!.lines.at(-1)!;
    await fireEvent(screen.getByTestId(`chat-line-${line.message.id}`), 'longPress');
    expect(screen.getByTestId('chat-line-menu')).toBeTruthy();
    await fireEvent.press(screen.getByTestId('chat-menu-copy'));
    await advance(10);
    expect(Clipboard.setStringAsync).toHaveBeenLastCalledWith('line 30');
    await advance(500);

    await fireEvent(screen.getByTestId(`chat-line-${line.message.id}`), 'longPress');
    await fireEvent.press(screen.getByTestId('chat-menu-reply'));
    expect(screen.getByTestId('composer-input').props.value).toBe('> line 30\n\n');

    await fireEvent(screen.getByTestId(`chat-line-${line.message.id}`), 'longPress');
    await fireEvent.press(screen.getByTestId('chat-menu-terminal'));
    expect(screen).toHavePathname('/pane/pane-7');
    await act(() => sync.stop());
  });

  it('the working row opens the agent’s terminal', async () => {
    const { daemon, sync } = await setup({ agent: true, working: true });
    expect(await screen.findByText('line 30')).toBeTruthy();
    // The working row shows under the user's last line.
    daemon.addLines(RUN, [{ side: 'user', body: 'how far?' }]);
    await advance(200);
    await fireEvent.press(screen.getByTestId('chat-working'));
    expect(screen).toHavePathname('/pane/pane-7');
    await act(() => sync.stop());
  });

  it('a line written more than 10 minutes ago asks "Still send?" before it goes', async () => {
    const { daemon, sync } = await setup();
    expect(await screen.findByText('line 30')).toBeTruthy();
    sync.setOnline(false);
    const item = sync.sendMessage({ runId: RUN, to: 'orchestrator', text: 'ship it tonight' });
    await advance(STALE_MS + 61_000);
    sync.setOnline(true);
    await advance(2_000);
    expect(daemon.applied.filter((a) => a.kind === 'message-send')).toHaveLength(0);
    expect(screen.getByTestId(`chat-stale-${item.clientId}`)).toHaveTextContent(/Written 11 min ago\. Still send\?/);
    await fireEvent.press(screen.getByTestId(`chat-stale-send-${item.clientId}`));
    await advance(200);
    expect(daemon.applied.filter((a) => a.kind === 'message-send')).toHaveLength(1);
    expect(screen.queryByTestId(`chat-stale-${item.clientId}`)).toBeNull();
    await act(() => sync.stop());
  });
});
