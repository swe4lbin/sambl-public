// The Chat tab's plan filter: the Coordinators stay pinned in their own section on top under any filter; picking a plan in the filter
// sheet (search on top, plans below) narrows the list to its orchestrator and its subplans'; the clear
// button goes back to All; the choice outlives a restart (kept in the phone's storage).
import { act, fireEvent, render, screen, within } from '@testing-library/react-native';

import ChatScreen from '../../app/(tabs)/chat';
import { FakeDaemon } from '@/sync/fake-daemon';
import { HomeSync } from '@/sync/home-sync';
import type { SyncManager } from '@/sync/manager';
import { SyncContext } from '@/sync/react';
import { emptyData, type SyncState } from '@/sync/types';
import type { AppConversation, AppPlanCard } from '@/wire/app';
import { memoryKv } from '@/test-utils';
import { CHAT_FILTER_KEY } from './hooks';
import { ALL_CHATS, chatFilterButton, chatFilterItems, chatList, chatPlanFilters, chatTabLists, filterChatList, matchesChatFilter, shownChatFilter, type HomeChat } from './model';

const mockRouter = { push: jest.fn(), back: jest.fn(), canGoBack: jest.fn(() => true), setParams: jest.fn() };
jest.mock('expo-router', () => ({ useRouter: () => mockRouter }));
jest.mock('react-native-safe-area-context', () => ({ useSafeAreaInsets: () => ({ top: 0, bottom: 0, left: 0, right: 0 }) }));
const mockKv = memoryKv();
// Read at use time: the module is imported before mockKv exists.
jest.mock('@/storage/kv', () => ({ get kv() { return mockKv; } }));

jest.useFakeTimers();
const settle = async () => {
  for (let i = 0; i < 5; i += 1) await act(() => jest.advanceTimersByTimeAsync(0));
};

const W = 'root:c:/work/acme-web';
const plan = (run_id: string, title: string, extra: Partial<AppPlanCard> = {}) =>
  ({ run_id, title, kind: 'plan', status: 'running', stages_done: 0, stages_total: 1, attempts_running: 0, needs_you: 0, workspace_id: W, news_at: null, ...extra }) as AppPlanCard;
const conv = (run_id: string, title: string, kind: AppConversation['kind']) =>
  ({ run_id, title, kind, workspace_id: W, recipient: kind === 'role' ? 'role:coordinator' : 'orchestrator' }) as AppConversation;

const PLANS = [plan('run-a', 'Billing export', { news_at: '2000' }), plan('run-a1', 'Billing: tests', { parent: 'run-a' }), plan('run-b', 'iOS app', { news_at: '3000' })];
const CONVERSATIONS = [conv('role-coord', 'Coordinator', 'role'), conv('run-a', 'Billing export', 'plan'), conv('run-a1', 'Billing: tests', 'plan'), conv('run-b', 'iOS app', 'plan')];

function homeChat(homeId: string, homeName: string, plans: AppPlanCard[], conversations: AppConversation[]): HomeChat {
  const data = emptyData();
  data.reads.plans = { data: { cursor: 1, plans }, cursor: 1, etag: null, at: 1 };
  data.reads.conversations = { data: { cursor: 1, conversations }, cursor: 1, etag: null, at: 1 };
  return { homeId, homeName, state: { homeId, data, outbox: [], older: {} } as unknown as SyncState };
}

describe('the plan filter (model)', () => {
  const pc = homeChat('pc', 'Windows PC', PLANS, CONVERSATIONS);
  const entries = chatList([pc]);

  it('offers each plan in the Plans tab order, subplans under their plan; a plan keeps its own and its subplans\' conversations', () => {
    const filters = chatPlanFilters([pc], entries);
    expect(filters.map((f) => [f.key, f.label, f.parent])).toEqual([['pc|run-b', 'iOS app', null], ['pc|run-a', 'Billing export', null], ['pc|run-a1', 'Billing: tests', 'pc|run-a']]);
    expect(filters.map((f) => f.statusWord)).toEqual(['Waiting', 'Waiting', 'Waiting']);
    expect(filterChatList(entries, [pc], 'pc|run-a').map((e) => e.runId)).toEqual(['run-a', 'run-a1']);
    expect(filterChatList(entries, [pc], 'pc|run-b').map((e) => e.runId)).toEqual(['run-b']);
  });

  it('keeps the Coordinator pinned on top under All, and shows All when the stored plan is gone', () => {
    expect(filterChatList(entries, [pc], ALL_CHATS)[0]!.runId).toBe('role-coord');
    const filters = chatPlanFilters([pc], entries);
    expect(shownChatFilter(filters, 'pc|run-gone')).toBe(ALL_CHATS);
    expect(shownChatFilter(filters, 'pc|run-b')).toBe('pc|run-b');
  });

  it('pins every home\'s Coordinators whatever the filter, and keeps them out of the filtered list', () => {
    const mac = homeChat('mac', 'Mac mini', [plan('run-m', 'Docs fixes')], [conv('role-mac', 'Coordinator', 'role'), conv('run-m', 'Docs fixes', 'plan')]);
    const both = [pc, mac];
    const all = chatList(both);
    const lists = (filter: string) => {
      const { coordinators, conversations } = chatTabLists(all, both, filter);
      return [coordinators.map((e) => e.key), conversations.map((e) => e.key)];
    };
    const pinned = ['pc|role-coord', 'mac|role-mac'];
    expect(lists(ALL_CHATS)).toEqual([pinned, ['pc|run-a', 'pc|run-a1', 'pc|run-b', 'mac|run-m']]);
    expect(lists('pc|run-a')).toEqual([pinned, ['pc|run-a', 'pc|run-a1']]);
    expect(lists('mac|run-m')).toEqual([pinned, ['mac|run-m']]);
    // A plan without a conversation: none below, the Coordinators still on top.
    expect(lists('pc|run-none')).toEqual([pinned, []]);
    // A Coordinator's row says its workspace (one per workspace).
    expect(chatTabLists(all, both, ALL_CHATS).coordinators[0]!.title).toBe('Coordinator · acme-web');
  });

  it('lists plans per home, labelled with the home, when several are paired', () => {
    const mac = homeChat('mac', 'Mac mini', [plan('run-m', 'Docs fixes')], [conv('run-m', 'Docs fixes', 'plan')]);
    const both = [pc, mac];
    const filters = chatPlanFilters(both, chatList(both));
    expect(filters.map((f) => f.label)).toEqual(['iOS app · Windows PC', 'Billing export · Windows PC', 'Billing: tests · Windows PC', 'Docs fixes · Mac mini']);
    expect(filterChatList(chatList(both), both, 'mac|run-m').map((e) => e.key)).toEqual(['mac|run-m']);
    // The sheet groups them by home, All first.
    expect(chatFilterItems(filters, '', 0, 2).map((i) => (i.kind === 'home' ? `# ${i.title}` : i.key))).toEqual(['all', '# Windows PC', 'pc|run-b', 'pc|run-a', 'pc|run-a1', '# Mac mini', 'mac|run-m']);
  });
});

describe('the plan filter search', () => {
  const pc = homeChat('pc', 'Windows PC', [...PLANS, plan('run-c', 'Café menu')], CONVERSATIONS);
  const filters = chatPlanFilters([pc], chatList([pc]));
  const keys = (query: string) => chatFilterItems(filters, query, 3, 1).map((i) => (i.kind === 'plan' ? `${i.nested ? '  ' : ''}${i.filter.runId}` : i.key));

  it('matches the title case and accent insensitive, every word, and the run id', () => {
    expect(matchesChatFilter({ title: 'Café menu', runId: 'run-c' }, 'CAFE')).toBe(true);
    expect(matchesChatFilter({ title: 'Cafe menu', runId: 'run-c' }, 'café')).toBe(true);
    expect(matchesChatFilter({ title: 'Billing export', runId: 'run-a' }, 'export bill')).toBe(true);
    expect(matchesChatFilter({ title: 'Billing export', runId: 'run-a' }, 'export import')).toBe(false);
    expect(matchesChatFilter({ title: 'Billing export', runId: 'run-350916' }, '3509')).toBe(true);
    expect(matchesChatFilter({ title: 'Billing export', runId: 'run-a' }, '  ')).toBe(true);
  });

  it('lists All first, then plans with subplans indented; a search keeps matches only', () => {
    expect(keys('')).toEqual(['all', 'run-b', 'run-a', '  run-a1', 'run-c']);
    expect(keys('billing')).toEqual(['run-a', '  run-a1']);
    // A subplan whose plan does not match stands alone.
    expect(keys('tests')).toEqual(['run-a1']);
    expect(keys('run-b')).toEqual(['run-b']);
    expect(keys('nothing here')).toEqual([]);
  });

  it('names the filter on the button: All chats with every unread reply, or the plan with its own', () => {
    expect(chatFilterButton(filters, ALL_CHATS, 3)).toEqual({ label: 'All chats', unread: 3, all: true });
    expect(chatFilterButton(filters, 'pc|run-b', 3)).toEqual({ label: 'iOS app', unread: 0, all: false });
    // A plan that left the list: the button says All.
    expect(chatFilterButton(filters, 'pc|run-gone', 3).all).toBe(true);
  });

  it('stays quick with 60 plans', () => {
    const many = Array.from({ length: 60 }, (_, i) => plan(`run-${i}`, `Plan number ${i}`, { news_at: String(1000 + i), ...(i % 3 ? { parent: `run-${i - (i % 3)}` } : {}) }));
    const big = homeChat('pc', 'Windows PC', many, many.map((p) => conv(p.run_id, p.title, 'plan')));
    const started = Date.now();
    const list = chatPlanFilters([big], chatList([big]));
    expect(list).toHaveLength(60);
    expect(list.filter((f) => f.parent)).toHaveLength(40);
    expect(chatFilterItems(list, 'number 4', 0, 1).length).toBeGreaterThan(0);
    expect(Date.now() - started).toBeLessThan(1000);
  });
});

describe('the plan filter (Chat tab)', () => {
  async function mount() {
    const daemon = new FakeDaemon('pc');
    daemon.plans = PLANS as never;
    daemon.conversations = CONVERSATIONS as never;
    let n = 0;
    const sync = new HomeSync({ homeId: 'pc', baseUrl: 'https://pc.example.ts.net', token: async () => 'token-pc', kv: memoryKv(), transport: daemon.transport, fetch: daemon.fetch, newId: () => `r${++n}` });
    await sync.start();
    await settle();
    const manager = { subscribe: () => () => {}, getVersion: () => 1, get: () => sync, all: () => [sync] } as unknown as SyncManager;
    const view = await render(
      <SyncContext.Provider value={manager}>
        <ChatScreen />
      </SyncContext.Provider>,
    );
    await settle();
    return { view, sync };
  }
  const ids = (testID: string) => {
    const list = screen.queryByTestId(testID);
    return list ? within(list).queryAllByTestId(/^conversation-row-/).map((r) => String(r.props.testID).replace('conversation-row-', '')) : [];
  };
  // The filtered list, and the Coordinators pinned above the filter.
  const rows = () => ids('conversation-list');
  const pinned = () => ids('chat-coordinators');

  it('picks a plan in the sheet, keeps the choice across a restart, and the clear button brings All back', async () => {
    mockKv.data.clear();
    const first = await mount();
    expect(pinned()).toEqual(['role-coord']);
    expect(rows()).toEqual(['run-a', 'run-a1', 'run-b']);
    expect(screen.getByTestId('chat-filter-label')).toHaveTextContent('All chats');
    expect(screen.queryByTestId('chat-filter-clear')).toBeNull();

    // The sheet: All first, then the plans in the Plans tab's order, the subplan under its plan.
    await fireEvent.press(screen.getByTestId('chat-filter'));
    expect(screen.getByTestId('chat-filter-search')).toBeTruthy();
    const listed = () => screen.queryAllByTestId(/^chat-filter-(all|run-.*)$/).map((r) => String(r.props.testID).replace('chat-filter-', ''));
    expect(listed()).toEqual(['all', 'run-b', 'run-a', 'run-a1']);
    // Typing narrows it (case and accent insensitive); All goes while searching.
    await fireEvent.changeText(screen.getByTestId('chat-filter-search'), 'BÍLLING');
    expect(listed()).toEqual(['run-a', 'run-a1']);
    await fireEvent.press(screen.getByTestId('chat-filter-run-a'));
    expect(screen.queryByTestId('chat-filter-search')).toBeNull();
    expect(rows()).toEqual(['run-a', 'run-a1']);
    expect(pinned()).toEqual(['role-coord']);
    expect(screen.getByTestId('chat-filter-label')).toHaveTextContent('Billing export');
    await settle();
    expect(mockKv.data.get(CHAT_FILTER_KEY)).toBe('pc|run-a');
    await first.view.unmount();
    await first.sync.stop();

    // The app starts again: the stored filter is applied once it loads.
    const second = await mount();
    expect(rows()).toEqual(['run-a', 'run-a1']);
    expect(pinned()).toEqual(['role-coord']);
    expect(screen.getByTestId('chat-filter-label')).toHaveTextContent('Billing export');
    // The sheet opens with a fresh search and the choice ticked.
    await fireEvent.press(screen.getByTestId('chat-filter'));
    expect(screen.getByTestId('chat-filter-search').props.value).toBe('');
    expect(screen.getByTestId('chat-filter-run-a').props.accessibilityState).toMatchObject({ selected: true });
    await fireEvent.press(screen.getByTestId('chat-filter-run-b'));
    expect(rows()).toEqual(['run-b']);
    expect(pinned()).toEqual(['role-coord']);
    // Clear: back to All, the Coordinator still on top.
    await fireEvent.press(screen.getByTestId('chat-filter-clear'));
    expect(pinned()).toEqual(['role-coord']);
    expect(rows()).toEqual(['run-a', 'run-a1', 'run-b']);
    expect(screen.getByTestId('chat-filter-label')).toHaveTextContent('All chats');
    await settle();
    expect(mockKv.data.get(CHAT_FILTER_KEY)).toBe(ALL_CHATS);
    await second.view.unmount();
    await second.sync.stop();
  });

  it('shows All when the stored plan is gone', async () => {
    mockKv.data.clear();
    mockKv.data.set(CHAT_FILTER_KEY, 'pc|run-gone');
    const view = await mount();
    expect(pinned()).toEqual(['role-coord']);
    expect(rows()).toEqual(['run-a', 'run-a1', 'run-b']);
    expect(screen.getByTestId('chat-filter-label')).toHaveTextContent('All chats');
    expect(screen.queryByTestId('chat-filter-clear')).toBeNull();
    await view.view.unmount();
    await view.sync.stop();
  });
});
