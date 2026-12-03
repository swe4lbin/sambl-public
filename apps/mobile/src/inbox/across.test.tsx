// The Inbox across two homes (each its own fake daemon): one list in one order, cards labelled with
// their home and answered through it, one badge; swipe Dismiss and Later; Undo while the answer
// waits in the outbox; Later's own Undo.
import { act, fireEvent, render, screen, within } from '@testing-library/react-native';
import { Text } from 'react-native';

import type { Home } from '@/homes/store';
import { brief, FakeDaemon } from '@/sync/fake-daemon';
import { HomeSync } from '@/sync/home-sync';
import type { SyncManager } from '@/sync/manager';
import { SyncContext } from '@/sync/react';
import { memoryKv } from '@/test-utils';
import { canSwipe, dismissLabel, InboxAcross } from './BriefCard';
import * as f from './fixtures';
import { useInboxBadge, useInboxItems, type InboxHome } from './hooks';
import { LaterToast, SentToast } from './InboxParts';
import { shownBriefs } from './select';
import { ANSWER_HOLD, LATER_MS } from './undo';

const mockRouter = { push: jest.fn(), back: jest.fn(), canGoBack: jest.fn(() => true), setParams: jest.fn() };
jest.mock('expo-router', () => ({ useRouter: () => mockRouter }));

jest.useFakeTimers();
const settle = async (ms = 0) => {
  for (let i = 0; i < 5; i += 1) await act(() => jest.advanceTimersByTimeAsync(i === 0 ? ms : 0));
};

const DESK: Home = { id: 'desk', name: 'Windows PC', baseUrl: 'https://desk.example.ts.net', deviceId: 'd1', pairedAt: 1 };
const MAC: Home = { id: 'mac', name: 'Mac mini', baseUrl: 'https://mac.example.ts.net', deviceId: 'd2', pairedAt: 1 };

async function home(h: Home, briefs: ReturnType<typeof brief>[]) {
  const daemon = new FakeDaemon(h.id);
  daemon.briefs = briefs;
  let n = 0;
  const sync = new HomeSync({ homeId: h.id, baseUrl: h.baseUrl, token: async () => `token-${h.id}`, kv: memoryKv(), transport: daemon.transport, fetch: daemon.fetch, newId: () => `${h.id}-r${++n}` });
  await sync.start();
  return { daemon, sync };
}

async function setup(deskBriefs: ReturnType<typeof brief>[], macBriefs: ReturnType<typeof brief>[]) {
  const desk = await home(DESK, deskBriefs);
  const mac = await home(MAC, macBriefs);
  await settle();
  expect(desk.sync.getState().status).toBe('live');
  expect(mac.sync.getState().status).toBe('live');
  const syncs = [desk.sync, mac.sync];
  const manager = { subscribe: () => () => {}, getVersion: () => 1, get: (id: string) => syncs.find((s) => s.getState().homeId === id), all: () => syncs } as unknown as SyncManager;
  const states = (): InboxHome[] => syncs.map((s, i) => ({ homeId: s.getState().homeId, homeName: [DESK, MAC][i]!.name, state: s.getState() }));
  function Inbox() {
    const items = useInboxItems(states(), Date.now());
    const badge = useInboxBadge();
    return (
      <>
        <Text testID="badge">{`${badge.count}:${badge.blocking}`}</Text>
        <SentToast sync={desk.sync} homeName="Windows PC" />
        <SentToast sync={mac.sync} homeName="Mac mini" />
        <LaterToast sync={desk.sync} />
        <InboxAcross homes={[DESK, MAC]} items={items} />
      </>
    );
  }
  const view = await render(
    <SyncContext.Provider value={manager}>
      <Inbox />
    </SyncContext.Provider>,
  );
  const rerender = () =>
    view.rerender(
      <SyncContext.Provider value={manager}>
        <Inbox />
      </SyncContext.Provider>,
    );
  return { desk, mac, rerender };
}

const rowIds = () => screen.queryAllByTestId(/^brief-row-/).map((r) => String(r.props.testID).replace('brief-row-', ''));
const created = (at: number) => String(1_700_000_000_000 + at * 60_000);

beforeEach(() => {
  ANSWER_HOLD.ms = 3_000;
});
afterEach(() => {
  jest.clearAllTimers();
  mockRouter.push.mockClear();
});

describe('one Inbox across homes', () => {
  it('merges both homes in one order (blocking first, then oldest), labels each card with its home, one badge', async () => {
    await setup(
      [brief('desk-soon', 'desk-soon', { urgency: 'soon', created_at: created(1) }), brief('desk-block', 'desk-block', { urgency: 'blocking', created_at: created(5) })],
      [brief('mac-block', 'mac-block', { urgency: 'blocking', created_at: created(2) }), brief('mac-soon', 'mac-soon', { urgency: 'soon', created_at: created(3) })],
    );
    expect(rowIds()).toEqual(['mac-block', 'desk-block', 'desk-soon', 'mac-soon']);
    expect(within(screen.getByTestId('brief-row-mac-block')).getByText(/^Mac mini · /)).toBeTruthy();
    expect(within(screen.getByTestId('brief-row-desk-soon')).getByText(/^Windows PC · /)).toBeTruthy();
    expect(screen.getByTestId('badge')).toHaveTextContent('4:true');
  });

  it('answers through the card’s own home, after the Undo window', async () => {
    const { desk, mac, rerender } = await setup([f.textBrief()], [{ ...f.choiceBrief(), id: 'mac-choice' }]);
    await fireEvent.press(screen.getByTestId('brief-option-mac-choice-keep'));
    await fireEvent.press(screen.getByTestId('brief-send-mac-choice'));
    await rerender();
    // Gone at once, held in the Mac's outbox with Undo on its toast.
    expect(rowIds()).toEqual(['b-text']);
    expect(mac.sync.getState().outbox.at(-1)).toMatchObject({ state: 'queued', briefId: 'mac-choice' });
    expect(screen.getByTestId('answer-toast')).toHaveTextContent(/Sent: Keep the cap at 3 · Mac mini/);
    expect(screen.getByTestId('answer-undo')).toBeTruthy();
    await settle(1_000);
    expect(mac.daemon.applied).toHaveLength(0);
    await settle(2_500);
    expect(mac.daemon.applied.map((a) => a.kind)).toEqual(['brief-answer']);
    expect(desk.daemon.applied).toHaveLength(0);
    await rerender();
    expect(screen.queryByTestId('answer-undo')).toBeNull();
    expect(screen.getByTestId('answer-toast')).toHaveTextContent(/Delivered/);
  });

  it('Undo takes the answer back before it goes: the card returns, nothing reaches the daemon', async () => {
    const { desk, rerender } = await setup([f.textBrief()], []);
    await fireEvent.changeText(screen.getByTestId('brief-text-b-text'), 'Billing first');
    await fireEvent.press(screen.getByTestId('brief-send-b-text'));
    await rerender();
    expect(rowIds()).toEqual([]);
    await fireEvent.press(screen.getByTestId('answer-undo'));
    await settle(5_000);
    await rerender();
    expect(rowIds()).toEqual(['b-text']);
    expect(desk.daemon.applied).toHaveLength(0);
    expect(desk.sync.getState().outbox).toEqual([]);
  });

  it('swipe to Dismiss sends brief-dismiss and says when the default answer is taken', async () => {
    const withDefault = { ...f.choiceBrief(), default_answer: { choice: 'keep' } };
    const { desk, rerender } = await setup([withDefault], []);
    expect(dismissLabel(withDefault)).toBe('Dismissed: takes the default (Keep the cap at 3)');
    await fireEvent(screen.getByTestId('brief-swipe-b-choice'), 'accessibilityAction', { nativeEvent: { actionName: 'dismiss' } });
    await rerender();
    expect(rowIds()).toEqual([]);
    expect(screen.getByTestId('answer-toast')).toHaveTextContent(/^Dismissed: takes the default \(Keep the cap at 3\)/);
    await settle(3_100);
    expect(desk.daemon.applied.map((a) => a.kind)).toEqual(['brief-dismiss']);
    expect(desk.sync.getState().outbox.at(-1)?.command).toEqual({ kind: 'brief-dismiss', brief_id: 'b-choice' });
  });

  it('swipe to Later hides the brief on this phone for an hour; Undo brings it back', async () => {
    const { desk, rerender } = await setup([f.textBrief(), f.choiceBrief()], []);
    await fireEvent(screen.getByTestId('brief-swipe-b-text'), 'accessibilityAction', { nativeEvent: { actionName: 'later' } });
    await rerender();
    expect(rowIds()).toEqual(['b-choice']);
    expect(screen.getByTestId('later-toast')).toHaveTextContent(/Later: .* back in 1 h/);
    expect(desk.daemon.applied).toHaveLength(0);
    // An hour later it is back by itself.
    expect(shownBriefs(desk.sync.getState(), Date.now() + LATER_MS + 1).map((b) => b.id)).toContain('b-text');
    await fireEvent.press(screen.getByTestId('later-undo'));
    await rerender();
    expect(rowIds().sort()).toEqual(['b-choice', 'b-text']);
  });

  it('offers no swipe on a blocking approval or a brief for the desk', () => {
    expect(canSwipe({ ...f.approvalBrief('deploy'), urgency: 'blocking' })).toBe(false);
    expect(canSwipe({ ...f.approvalBrief('deploy'), urgency: 'soon' })).toBe(true);
    expect(canSwipe(f.textBrief())).toBe(true);
  });
});
