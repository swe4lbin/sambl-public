// The Plans tab against the fake daemon: the Coordinators on top (a tap opens the chat, Wake while
// asleep only with terminal input), and workspace sections that fold under their head, say what they
// hide, and stay folded across a restart (kept in the phone's storage).
import { act, fireEvent, render, screen } from '@testing-library/react-native';

import PlansScreen from '../../app/(tabs)/plans';
import type { Fetch } from '@/api/client';
import { FakeDaemon } from '@/sync/fake-daemon';
import { HomeSync } from '@/sync/home-sync';
import type { SyncManager } from '@/sync/manager';
import { SyncContext } from '@/sync/react';
import { memoryKv } from '@/test-utils';
import type { AppConversation, AppPlanCard } from '@/wire/app';
import { PLANS_COLLAPSED_KEY } from './collapse';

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

const WEB = 'root:c:/work/acme-web';
const SHOP = 'root:c:/work/web-shop';
const plan = (run_id: string, title: string, extra: Partial<AppPlanCard> = {}) =>
  ({ run_id, title, kind: 'plan', status: 'running', stages_done: 0, stages_total: 2, attempts_running: 0, needs_you: 0, workspace_id: WEB, workspace_name: 'acme-web', news_at: null, ...extra }) as AppPlanCard;
const coordinator = (run_id: string, workspace_id: string, workspace_name: string, extra: Partial<AppConversation> = {}) =>
  ({ run_id, title: 'Coordinator', kind: 'role', recipient: 'role:coordinator', workspace_id, workspace_name, ...extra }) as AppConversation;

const DAY = 24 * 3600_000;
const PLANS = [
  plan('run-a', 'Billing export', { needs_you: 1, kept: true, contact_recorded: true, last_user_contact: { at: String(Date.now() - 3 * DAY - 3_600_000), kind: 'chat' } }),
  plan('run-b', 'Search filters', { attempts_running: 1, contact_recorded: true }),
  plan('run-c', 'Nightly import', { workspace_id: SHOP, workspace_name: 'web-shop', check_failed: 'ng test', last_user_contact: { at: String(Date.now() - 20 * DAY - 3_600_000), kind: 'brief_answer', backfilled: true } }),
];
const CONVERSATIONS = [
  coordinator('role-web', WEB, 'acme-web', { agent_id: 'agent-cw' }),
  coordinator('role-shop', SHOP, 'web-shop'),
  { run_id: 'run-a', title: 'Billing export', kind: 'plan', recipient: 'orchestrator', workspace_id: WEB },
];
const AGENTS = [
  { agent_id: 'agent-cw', pane_id: 'pane-cw', run_id: 'role-web', run_title: 'Coordinator', role: 'coordinator', title: 'Coordinator' },
  { agent_id: 'pane-cs', pane_id: 'pane-cs', run_id: 'role-shop', run_title: 'Coordinator', role: 'coordinator', title: 'Coordinator', sleeping: true },
];

/** The fake as a daemon that lets this device type into terminals (or not). */
function withTerminal(daemon: FakeDaemon, allow: boolean): Fetch {
  return async (input, init) => {
    if (new URL(input).pathname === '/remote/whoami') {
      return new Response(JSON.stringify({ device_id: 'device-pc', allow_terminal_input: allow }), { status: 200, headers: { 'Content-Type': 'application/json' } });
    }
    return daemon.fetch(input, init);
  };
}

async function mount({ terminal = false } = {}) {
  const daemon = new FakeDaemon('pc');
  daemon.plans = PLANS as never;
  daemon.conversations = CONVERSATIONS as never;
  daemon.agents = AGENTS;
  let n = 0;
  const sync = new HomeSync({ homeId: 'pc', baseUrl: 'https://pc.example.ts.net', token: async () => 'token-pc', kv: memoryKv(), transport: daemon.transport, fetch: withTerminal(daemon, terminal), newId: () => `r${++n}` });
  await sync.start();
  await settle();
  const manager = { subscribe: () => () => {}, getVersion: () => 1, get: () => sync, all: () => [sync] } as unknown as SyncManager;
  const view = await render(
    <SyncContext.Provider value={manager}>
      <PlansScreen />
    </SyncContext.Provider>,
  );
  await settle();
  const stop = async () => {
    await view.unmount();
    await sync.stop();
  };
  return { daemon, stop };
}

const ids = (pattern: RegExp) => screen.queryAllByTestId(pattern).map((r) => String(r.props.testID));
const head = (workspace: string) => `plan-section-head-pc|${workspace}`;

beforeEach(() => {
  mockKv.data.clear();
  mockRouter.push.mockClear();
});

describe('the Coordinators on the Plans tab', () => {
  it('lists each workspace Coordinator above the workspaces, awake or asleep, and a tap opens its chat', async () => {
    const { stop } = await mount();
    const order = ids(/^(coordinator-row-role-[a-z]+|plan-section-pc\|.*)$/);
    expect(order).toEqual(['coordinator-row-role-web', 'coordinator-row-role-shop', `plan-section-pc|${WEB}`, `plan-section-pc|${SHOP}`]);
    expect(screen.getByTestId('coordinator-row-role-web-line')).toHaveTextContent('Awake');
    expect(screen.getByTestId('coordinator-row-role-shop-line')).toHaveTextContent('Asleep · a message wakes it');
    expect(screen.getByTestId('coordinator-row-role-web')).toHaveTextContent(/Coordinator · acme-web/);
    // Without terminal input: the terminal opens to read, but nothing wakes or sleeps it.
    expect(screen.getByTestId('coordinator-terminal-role-shop')).toBeTruthy();
    expect(screen.queryByTestId('coordinator-wake-role-shop')).toBeNull();
    await fireEvent.press(screen.getByTestId('coordinator-row-role-web'));
    expect(mockRouter.push).toHaveBeenLastCalledWith({ pathname: '/chat/[run]', params: { run: 'role-web', home: 'pc' } });
    await fireEvent.press(screen.getByTestId('coordinator-terminal-role-shop'));
    expect(mockRouter.push).toHaveBeenLastCalledWith({ pathname: '/pane/[id]', params: { id: 'pane-cs', home: 'pc' } });
    await stop();
  });

  it('offers Wake for a sleeping Coordinator where the device may type into terminals', async () => {
    const { daemon, stop } = await mount({ terminal: true });
    expect(screen.queryByTestId('coordinator-wake-role-web')).toBeNull();
    await fireEvent.press(screen.getByTestId('coordinator-wake-role-shop'));
    await settle();
    expect(daemon.commands.filter((c) => c.kind === 'pane-wake')).toEqual([expect.objectContaining({ kind: 'pane-wake', pane_id: 'pane-cs' })]);
    await stop();
  });
});

describe('plan rows', () => {
  it('show the last contact as a muted hint, never a made-up time, and a pin on kept plans', async () => {
    const { stop } = await mount();
    expect(screen.getByTestId('plan-contact-run-a')).toHaveTextContent('talked 3d ago');
    expect(screen.getByTestId('plan-contact-run-b')).toHaveTextContent('no recorded contact');
    expect(screen.getByTestId('plan-contact-run-c')).toHaveTextContent('backfilled 20d ago');
    expect(ids(/^plan-kept-/)).toEqual(['plan-kept-run-a']);
    expect(screen.getByTestId('plan-row-run-a').props.accessibilityLabel).toMatch(/ Kept\. .*Last contact 3d ago \(chat\)\.$/);
    expect(screen.getByTestId('plan-row-run-b').props.accessibilityLabel).toMatch(/No recorded contact since the plan began\.$/);
    await stop();
  });
});

describe('folding workspace sections', () => {
  it('starts unfolded; a tap on the head folds it with a summary, and the fold outlives a restart', async () => {
    const first = await mount();
    expect(ids(/^plan-row-run-[a-z]$/)).toEqual(['plan-row-run-b', 'plan-row-run-a', 'plan-row-run-c']);
    expect(screen.getByTestId(`${head(WEB)}-chevron`)).toHaveTextContent('▾');
    expect(screen.queryByTestId(`${head(WEB)}-summary`)).toBeNull();
    expect(screen.getByTestId(head(WEB)).props.accessibilityState).toMatchObject({ expanded: true });

    await fireEvent.press(screen.getByTestId(head(WEB)));
    expect(ids(/^plan-row-run-[a-z]$/)).toEqual(['plan-row-run-c']);
    expect(screen.getByTestId(`${head(WEB)}-chevron`)).toHaveTextContent('▸');
    expect(screen.getByTestId(`${head(WEB)}-summary`)).toHaveTextContent('2 plans · 1 needs you · 1 running');
    expect(screen.getByTestId(head(WEB)).props.accessibilityState).toMatchObject({ expanded: false });
    await settle();
    expect(JSON.parse(mockKv.data.get(PLANS_COLLAPSED_KEY)!)).toEqual([`pc|${WEB}`]);
    await first.stop();

    // The app starts again: acme-web is still folded, web-shop open.
    const second = await mount();
    expect(ids(/^plan-row-run-[a-z]$/)).toEqual(['plan-row-run-c']);
    await fireEvent.press(screen.getByTestId(head(SHOP)));
    expect(ids(/^plan-row-run-[a-z]$/)).toEqual([]);
    expect(screen.getByTestId(`${head(SHOP)}-summary`)).toHaveTextContent('1 plan · 1 failed');
    // Unfold acme-web again: its rows come back in the PC order.
    await fireEvent.press(screen.getByTestId(head(WEB)));
    expect(ids(/^plan-row-run-[a-z]$/)).toEqual(['plan-row-run-b', 'plan-row-run-a']);
    await settle();
    expect(JSON.parse(mockKv.data.get(PLANS_COLLAPSED_KEY)!)).toEqual([`pc|${SHOP}`]);
    await second.stop();
  });
});
