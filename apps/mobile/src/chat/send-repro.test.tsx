// Repros of the phone chat bugs of run-450575 (docs/investigations/2026-12-phone-chat-cut-and-duplicate.md)
// on the phone app's send path: Composer → Thread.send → HomeSync.sendMessage → Outbox → /cmd. They were
// expected failures (`it.failing`) until the stage named on each was done.
import { act, fireEvent, renderRouter, screen } from 'expo-router/testing-library';
import { Text } from 'react-native';

import { FakeDaemon } from '@/sync/fake-daemon';
import { HomeSync } from '@/sync/home-sync';
import type { Fetch } from '@/api/client';
import { memoryKv } from '@/test-utils';
import { LATE_COMMIT_MS } from './model';
import { Thread } from './Thread';

const RUN = 'role-coordinator-1';
// message-452649/50/51 and 452652: "Cloud plan done?" went out three times as "Cloud plan do", then
// "Done?" from the box. A short message: length is not the trigger.
const CUT = 'Cloud plan do';
const WHOLE = 'Cloud plan done?';

const advance = (ms: number) => act(() => jest.advanceTimersByTimeAsync(ms));

async function setup(fetch?: (daemon: FakeDaemon) => Fetch) {
  const daemon = new FakeDaemon('pc');
  daemon.conversations = [{ run_id: RUN, title: 'Coordinator', kind: 'role', workspace_id: 'w', recipient: 'role:coordinator' }];
  daemon.addLines(RUN, [{ side: 'agent', body: 'Ready.' }]);
  let n = 0;
  const sync = new HomeSync({
    homeId: 'pc', baseUrl: 'https://pc.example.ts.net', token: async () => 'token-pc', kv: memoryKv(), transport: daemon.transport,
    fetch: fetch ? fetch(daemon) : daemon.fetch, newId: () => `r${++n}`, now: () => Date.now(),
  });
  await renderRouter({ index: () => <Thread sync={sync} homeName="Windows PC" runId={RUN} />, 'pane/[id]': () => <Text>pane</Text> }, { initialUrl: '/' });
  await act(() => sync.start());
  await advance(200);
  expect(await screen.findByText('Ready.')).toBeTruthy();
  return { daemon, sync };
}

/**
 * Runs `events` in one batch, as the JS thread does with taps and text events queued while it was
 * busy: React renders only after the last one. fireEvent wraps each in its own act(), which overlap
 * here on purpose; React's warning about that is dropped.
 */
async function inOneBatch(events: () => void) {
  const error = console.error;
  const quiet = jest.spyOn(console, 'error').mockImplementation((...args: unknown[]) => {
    if (!String(args[0]).includes('overlapping act()')) error(...args);
  });
  try {
    await act(async () => events());
  } finally {
    quiet.mockRestore();
  }
}

const sent = (daemon: FakeDaemon) => (daemon.messages.get(RUN) ?? []).filter((line) => line.side === 'user').map((line) => line.message.body);

describe('phone app chat send (repro, run-450575)', () => {
  // stage-450587 "One Send is one message". Journal: message-450553/4/5 carry three request ids minted
  // 23 ms and 9 ms apart (12:15:23.294/.317/.326), message-450568/9 two minted 23 ms apart and
  // message-452649/50/51 three minted 23 ms and 10 ms apart (14:00:39.418/.441/.451): Send's
  // onPress ran two or three times in one JS batch (taps queued while the JS thread was busy).
  // Thread.send reads `draft` from its render closure and clearDraft only takes effect on the next
  // render, so every press in the batch enqueues the same text again, each under a fresh request id
  // (Outbox.add), and the daemon's replay layer applies each one.
  it('two presses of Send in one JS batch send one message', async () => {
    const { daemon } = await setup();
    await fireEvent.changeText(screen.getByTestId('composer-input'), CUT);
    await inOneBatch(() => {
      void fireEvent.press(screen.getByTestId('composer-send'));
      void fireEvent.press(screen.getByTestId('composer-send'));
    });
    await advance(200);
    expect(sent(daemon)).toEqual([CUT]);
  });

  // stage-450587. The first try was applied but its answer was lost (dropped link): the outbox
  // resends under the same request id, as it should. The daemon still runs the first try, so
  // replay.rs answers the resend with STILL_RUNNING_CODE ("ask again with the same request id");
  // HomeSync.drain counts that JSON-RPC error as a refusal and marks the line failed, and Retry
  // (Outbox.retry) mints a fresh request id: the daemon applies the message a second time.
  it('Retry after "still running" does not send the message twice', async () => {
    let sends = 0;
    const { daemon, sync } = await setup((fake) => async (input, init = {}) => {
      const rpc = typeof init.body === 'string' && String(input).endsWith('/cmd') ? (JSON.parse(init.body) as { id: number; params: { kind: string }; request_id?: string }) : null;
      if (rpc?.params.kind === 'message-send') {
        sends += 1;
        if (sends === 1) {
          await fake.fetch(input, init);
          throw new TypeError('Network request failed');
        }
        if (sends === 2) {
          const error = { code: -32001, message: `request ${rpc.request_id} is still running; ask again with the same request id` };
          return new Response(JSON.stringify({ jsonrpc: '2.0', id: rpc.id, error }), { status: 200, headers: { 'Content-Type': 'application/json' } });
        }
      }
      return fake.fetch(input, init);
    });
    await fireEvent.changeText(screen.getByTestId('composer-input'), 'Release the switch');
    await fireEvent.press(screen.getByTestId('composer-send'));
    await advance(200);
    // Back online: the resend under the same request id.
    await advance(5_000);
    const [item] = sync.getState().outbox;
    expect(sends).toBeGreaterThanOrEqual(2);
    if (item?.state === 'failed') await fireEvent.press(screen.getByTestId(`chat-retry-${item.clientId}`));
    await advance(5_000);
    expect(sent(daemon)).toEqual(['Release the switch']);
  });

  // stage-450586 "Send sends what is on screen". Journal: message-452649 is "Cloud plan do" and the
  // next line from the box was "Done?" (message-452652, 12 s later); message-450553 ends "where it’s
  // determ", the next line was "Determine" (message-450557) and message-450568 starts
  // "DeterministiscThere’s": the word iOS was still composing (predictive text, autocorrect,
  // dictation) is committed into the native field after the tap. Thread.send reads `draft`, which
  // has only what onChangeText reported before the press; the commit's onChangeText then lands in
  // the box that clearDraft just emptied.
  it('a composition committed right after Send is pressed goes with the message and leaves the box empty', async () => {
    const { daemon } = await setup();
    const input = screen.getByTestId('composer-input');
    await fireEvent.changeText(input, CUT);
    await inOneBatch(() => {
      void fireEvent.press(screen.getByTestId('composer-send'));
      // The keyboard commits the word it was composing: the native field reports its whole text.
      void fireEvent.changeText(input, WHOLE);
    });
    await advance(200);
    expect(sent(daemon)).toEqual([WHOLE]);
    expect(screen.getByTestId('composer-input').props.value).toBe('');
  });

  // stage-450586. Dictation's final result can come in a few change events after the press: Send
  // reads the text once they stop, and sends it once.
  it('change events that keep coming right after Send are waited for', async () => {
    const { daemon } = await setup();
    const input = screen.getByTestId('composer-input');
    await fireEvent.changeText(input, 'Cloud');
    await fireEvent.press(screen.getByTestId('composer-send'));
    await advance(30);
    await fireEvent.changeText(input, 'Cloud plan');
    await advance(30);
    await fireEvent.changeText(input, WHOLE);
    await advance(300);
    expect(sent(daemon)).toEqual([WHOLE]);
    expect(screen.getByTestId('composer-input').props.value).toBe('');
  });

  // stage-450586. A commit later still, after the box was emptied: message-452652 "Done?" and
  // message-450557 "Determine" were the composed word back in the empty box (capitalized as a new
  // sentence), and message-450568 began with "Deterministisc". The tail must not stay in the box.
  it('a late commit of the sent word does not come back into the emptied box', async () => {
    const { daemon } = await setup();
    const input = screen.getByTestId('composer-input');
    await fireEvent.changeText(input, CUT);
    await fireEvent.press(screen.getByTestId('composer-send'));
    await advance(200);
    expect(sent(daemon)).toEqual([CUT]);
    await fireEvent.changeText(screen.getByTestId('composer-input'), 'Done');
    expect(screen.getByTestId('composer-input').props.value).toBe('');
    // The field still held the old text and reports it with the commit.
    await fireEvent.changeText(screen.getByTestId('composer-input'), 'Cloud plan done ');
    expect(screen.getByTestId('composer-input').props.value).toBe('');
    // The next message, typed letter by letter, is the user's.
    await fireEvent.changeText(screen.getByTestId('composer-input'), 'D');
    await fireEvent.changeText(screen.getByTestId('composer-input'), 'Do');
    expect(screen.getByTestId('composer-input').props.value).toBe('Do');
    await fireEvent.press(screen.getByTestId('composer-send'));
    await advance(200);
    expect(sent(daemon)).toEqual([CUT, 'Do']);
  });

  it('after a while the same word is the user typing again, not a late commit', async () => {
    const { daemon } = await setup();
    await fireEvent.changeText(screen.getByTestId('composer-input'), CUT);
    await fireEvent.press(screen.getByTestId('composer-send'));
    await advance(200 + LATE_COMMIT_MS);
    await fireEvent.changeText(screen.getByTestId('composer-input'), 'Done');
    expect(screen.getByTestId('composer-input').props.value).toBe('Done');
    expect(sent(daemon)).toEqual([CUT]);
  });
});
