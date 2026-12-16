// The usage meter and its breakdown sheet: the meter on the Plans tab against the fake daemon (none
// without usage), a tap opens the sheet, which asks the home with the `usage` command per window;
// plans rank by share and open to their panes; the estimate stays a muted second column.
import { act, fireEvent, render, screen } from '@testing-library/react-native';

import PlansScreen from '../../app/(tabs)/plans';
import { FakeDaemon } from '@/sync/fake-daemon';
import { HomeSync } from '@/sync/home-sync';
import type { SyncManager } from '@/sync/manager';
import { SyncContext } from '@/sync/react';
import { memoryKv } from '@/test-utils';
import { color } from '@/theme/tokens';
import type { AppPlanCard } from '@/wire/app';
import { hit, OWN, reading, usageReport, usageSnapshot } from './fixtures';
import { ClaudeAccountsList, UsageMeter, UsageSheet, type LoadUsage } from './UsageMeter';

const mockRouter = { push: jest.fn(), back: jest.fn(), canGoBack: jest.fn(() => true), setParams: jest.fn() };
jest.mock('expo-router', () => ({ useRouter: () => mockRouter }));
jest.mock('react-native-safe-area-context', () => ({ useSafeAreaInsets: () => ({ top: 0, bottom: 0, left: 0, right: 0 }) }));
const mockKv = memoryKv();
jest.mock('@/storage/kv', () => ({ get kv() { return mockKv; } }));

jest.useFakeTimers();
// Local time, so the clock texts do not depend on the machine's time zone.
const NOW = new Date(2026, 11, 13, 10, 12).getTime();
beforeEach(() => {
  jest.setSystemTime(NOW);
  mockKv.data.clear();
});
const settle = async () => {
  for (let i = 0; i < 5; i += 1) await act(() => jest.advanceTimersByTimeAsync(0));
};
const ids = (pattern: RegExp) => screen.queryAllByTestId(pattern).map((r) => String(r.props.testID));
const toneOf = (testID: string) => [screen.getByTestId(testID).props.style].flat(3).reduce((c, s) => (s && s.color) || c, null);

const PLANS = [{ run_id: 'run-a', title: 'Billing export', kind: 'plan', status: 'running', stages_done: 0, stages_total: 2, attempts_running: 0, needs_you: 0, workspace_id: 'root:c:/work/acme-web', workspace_name: 'acme-web', news_at: null } as AppPlanCard];

async function mountTab(usage: unknown) {
  const daemon = new FakeDaemon('pc');
  daemon.plans = PLANS as never;
  daemon.usage = usage;
  daemon.usageReport = (window) => usageReport(NOW, window, true);
  let n = 0;
  const sync = new HomeSync({ homeId: 'pc', baseUrl: 'https://pc.example.ts.net', token: async () => 'token-pc', kv: memoryKv(), transport: daemon.transport, fetch: daemon.fetch, newId: () => `r${++n}` });
  await sync.start();
  await settle();
  const manager = { subscribe: () => () => {}, getVersion: () => 1, get: () => sync, all: () => [sync] } as unknown as SyncManager;
  const view = await render(
    <SyncContext.Provider value={manager}>
      <PlansScreen />
    </SyncContext.Provider>,
  );
  await settle();
  return {
    daemon,
    stop: async () => {
      await view.unmount();
      await sync.stop();
    },
  };
}

describe('the meter on the Plans tab', () => {
  it('shows nothing while the home sends no usage', async () => {
    const { stop } = await mountTab(null);
    expect(screen.getByTestId('plan-row-run-a')).toBeTruthy();
    expect(screen.queryByTestId('usage-meters')).toBeNull();
    await stop();
  });

  it('shows one meter per account above the plans, and a tap opens the breakdown from the home', async () => {
    const { daemon, stop } = await mountTab(usageSnapshot(NOW, true));
    expect(screen.getByTestId('usage-meter-pc')).toBeTruthy();
    expect(ids(/^usage-account-[^c]/)).toEqual(['usage-account-.claude', 'usage-account-.claude-work']);
    expect(screen.getByTestId('usage-window-.claude-five_hour')).toHaveTextContent('5h 42% · resets 1:12pm');
    expect(screen.getByTestId('usage-window-.claude-work-five_hour')).toHaveTextContent('5h 93% · resets 10:59am');
    expect(screen.getByTestId('usage-window-.claude-work-seven_day')).toHaveTextContent('week · no reading yet');
    expect(toneOf('usage-window-.claude-work-five_hour')).toBe(color.want);
    expect(toneOf('usage-window-.claude-five_hour')).toBe(color.sec);

    await fireEvent.press(screen.getByTestId('usage-meter-pc'));
    await settle();
    expect(daemon.commands.filter((c) => c.kind === 'usage')).toEqual([expect.objectContaining({ kind: 'usage', window: '5h' })]);
    expect(ids(/^usage-plan-row-/)).toEqual(['usage-plan-row-run-214', 'usage-plan-row-run-215', 'usage-plan-row-run-213']);

    await fireEvent.press(screen.getByTestId('usage-window-chip-7d'));
    await settle();
    expect(daemon.commands.filter((c) => c.kind === 'usage').map((c) => c.window)).toEqual(['5h', '7d']);
    expect(ids(/^usage-plan-row-/)).toEqual(['usage-plan-row-run-215', 'usage-plan-row-run-214', 'usage-plan-row-run-213']);
    await stop();
  });
});

describe('the meter', () => {
  it('names no account with one, and says "as of" the newest reading', async () => {
    await render(<UsageMeter usage={usageSnapshot(NOW)} now={NOW} onPress={() => {}} testID="meter" />);
    expect(ids(/^usage-account-/)).toEqual(['usage-account-own']);
    expect(screen.getByTestId('meter')).toHaveTextContent(/5h 42% · resets 1:12pm.*as of 10:08.*week 61% · resets Dec 17/);
    expect(screen.getByTestId('usage-window-own-five_hour-fill').props.style).toEqual(expect.arrayContaining([expect.objectContaining({ width: '42%', backgroundColor: color.run })]));
  });

  it('is red at a hit, and shows no bar for a passed reset or a window without a reading', async () => {
    const at4 = new Date(2026, 11, 13, 16, 0).getTime();
    const hitUsage = { accounts: [{ account: OWN, limits: { five_hour: reading(100, at4, NOW), seven_day: null, hit: hit('five_hour', at4, NOW) } }] };
    const view = await render(<UsageMeter usage={hitUsage} now={NOW} onPress={() => {}} />);
    expect(screen.getByTestId('usage-window-own-five_hour')).toHaveTextContent('5h 100% · limit hit · resets 4pm');
    expect(toneOf('usage-window-own-five_hour')).toBe(color.bad);
    expect(screen.getByTestId('usage-window-own-seven_day')).toHaveTextContent('week · no reading yet');
    expect(screen.queryByTestId('usage-window-own-seven_day-fill')).toBeNull();
    await view.unmount();

    const passed = { accounts: [{ account: OWN, limits: { five_hour: reading(88, NOW - 12 * 60_000, NOW, { reset: true }), seven_day: reading(64, NOW + 4 * 86_400_000, NOW) } }] };
    await render(<UsageMeter usage={passed} now={NOW} onPress={() => {}} />);
    expect(screen.getByTestId('usage-window-own-five_hour')).toHaveTextContent('5h · reset at 10am, next reading with the next request');
    expect(screen.queryByTestId('usage-window-own-five_hour-fill')).toBeNull();
  });
});

describe('the breakdown sheet', () => {
  it('switches accounts and windows, opens a plan to its panes, and keeps the estimate second', async () => {
    // Answers on the next timer tick, so the sheet shows its loading line first.
    const load = jest.fn<ReturnType<LoadUsage>, Parameters<LoadUsage>>((window) => new Promise((resolve) => setTimeout(() => resolve(usageReport(NOW, window, true)), 0)));
    await render(<UsageSheet usage={usageSnapshot(NOW, true)} now={NOW} load={load} onClose={() => {}} />);
    expect(screen.getByTestId('usage-loading')).toHaveTextContent('Loading…');
    await settle();
    expect(load).toHaveBeenLastCalledWith('5h');
    expect(ids(/^usage-account-chip-/)).toEqual(['usage-account-chip-.claude', 'usage-account-chip-.claude-work']);
    expect(screen.getByTestId('usage-usd-head')).toHaveTextContent('API-price estimate (not billed)');
    expect(screen.getByTestId('usage-plan-row-run-214')).toHaveTextContent(/Billing export.*46%.*\$6\.40/);
    expect(screen.getByTestId('usage-outside')).toHaveTextContent(/outside Sambl.*15%/);
    expect(screen.getByTestId('usage-cloud')).toHaveTextContent(/^cloud: not measured/);
    expect(screen.getByTestId('usage-foot')).toHaveTextContent('38.4M tokens · scanned 10:11');

    // A plan opens to its panes, largest share first.
    expect(screen.queryByTestId('usage-panes-run-214')).toBeNull();
    await fireEvent.press(screen.getByTestId('usage-plan-row-run-214'));
    expect(screen.getByTestId('usage-plan-row-run-214').props.accessibilityState).toMatchObject({ expanded: true });
    expect(ids(/^usage-pane-/)).toEqual(['usage-pane-pane-2', 'usage-pane-pane-1', 'usage-pane-unknown']);
    expect(screen.getByTestId('usage-pane-pane-2')).toHaveTextContent(/worker · att-impl.*32%/);
    expect(screen.getByTestId('usage-pane-unknown')).toHaveTextContent(/sessions Sambl did not start/);

    // Plan lifetime asks again; the second account has its own plans.
    await fireEvent.press(screen.getByTestId('usage-window-chip-plan'));
    await settle();
    expect(load).toHaveBeenLastCalledWith('plan');
    await fireEvent.press(screen.getByTestId('usage-account-chip-.claude-work'));
    expect(ids(/^usage-plan-row-/)).toEqual(['usage-plan-row-session-7']);
    expect(screen.getByTestId('usage-window-own-five_hour')).toHaveTextContent('5h 93% · resets 10:59am');
  });

  it('says why it could not load, and tries again', async () => {
    const load = jest.fn<ReturnType<LoadUsage>, Parameters<LoadUsage>>().mockRejectedValueOnce(new Error('Not connected to this computer')).mockResolvedValue(usageReport(NOW, '5h'));
    await render(<UsageSheet usage={usageSnapshot(NOW)} now={NOW} load={load} onClose={() => {}} />);
    await settle();
    expect(screen.getByTestId('usage-error')).toHaveTextContent('Not connected to this computer');
    expect(screen.queryByTestId('usage-accounts')).toBeNull();
    await fireEvent.press(screen.getByTestId('usage-retry'));
    await settle();
    expect(screen.queryByTestId('usage-error')).toBeNull();
    expect(ids(/^usage-plan-row-/)).toEqual(['usage-plan-row-run-214', 'usage-plan-row-run-215', 'usage-plan-row-run-213']);
  });
});

describe('Claude accounts on the phone', () => {
  it('lists each account read-only, tinting only one that needs setup', async () => {
    await render(
      <ClaudeAccountsList
        accounts={[
          { id: 'main', label: 'Main', folder: 'C:\Users\me\.claude', default: true, enabled: true, state: 'ready', email: 'me@example.test', usage_account: 'C:\Users\me\.claude' },
          { id: 'work', label: 'Work', folder: 'C:\Users\me\.claude-work', enabled: false, state: 'needs-setup', reason: 'not signed in', usage_account: 'C:\Users\me\.claude-work' },
        ]}
      />,
    );
    expect(ids(/^claude-account-(main|work)$/)).toEqual(['claude-account-main', 'claude-account-work']);
    expect(screen.getByTestId('claude-account-state-main').props.children).toBe('ready');
    expect(screen.getByTestId('claude-account-state-work').props.children).toBe('needs setup · not signed in');
    expect(toneOf('claude-account-state-work')).toBe(color.want);
    expect(toneOf('claude-account-state-main')).toBe(color.text2);
    expect(screen.getByText('me@example.test')).toBeTruthy();
    expect(screen.queryByRole('button')).toBeNull();
  });
});
