// Notifications on the free path (docs/mobile/notifications.md): the web app's "Open in the app"
// link picks the home and links the web app on this phone; presence tells linked homes the app is
// in front; a brief that arrives while the app is open shows the banner and the Inbox badge;
// Settings explains the path and links to each home's web app.
import { act, fireEvent, render, screen } from '@testing-library/react-native';
import { Text } from 'react-native';

import type { Home } from '@/homes/store';
import { useInboxBadge } from '@/inbox/hooks';
import { brief, FakeDaemon } from '@/sync/fake-daemon';
import { HomeSync } from '@/sync/home-sync';
import type { SyncManager } from '@/sync/manager';
import type { Lifecycle } from '@/sync/platform';
import { SyncContext } from '@/sync/react';
import { memoryKv, memoryStore } from '@/test-utils';
import { ArrivalTracker, bannerText } from './arrivals';
import { BANNER_MS, BriefBanner } from './BriefBanner';
import { homeForBriefLink, webDeviceParam } from './links';
import { PRESENCE_EVERY_MS, startPresence } from './presence';
import { SettingsScreen } from './SettingsScreen';

const mockRouter = { push: jest.fn(), navigate: jest.fn(), back: jest.fn() };
let mockPath = '/';
jest.mock('expo-router', () => ({ useRouter: () => mockRouter, usePathname: () => mockPath }));
jest.mock('react-native-safe-area-context', () => ({ useSafeAreaInsets: () => ({ top: 0, bottom: 0, left: 0, right: 0 }) }));

jest.useFakeTimers();
const settle = async (ms = 0) => {
  for (let i = 0; i < 5; i += 1) await act(() => jest.advanceTimersByTimeAsync(i === 0 ? ms : 0));
};

const DESK: Home = { id: 'desk', name: 'Windows PC', baseUrl: 'https://desk.example.ts.net', deviceId: 'device-2', pairedAt: 1 };
const MAC: Home = { id: 'mac', name: 'Mac mini', baseUrl: 'https://mac.example.ts.net', deviceId: 'device-7', pairedAt: 1 };

async function home(h: Home, briefs: ReturnType<typeof brief>[]) {
  const daemon = new FakeDaemon(h.id);
  daemon.briefs = briefs;
  let n = 0;
  const sync = new HomeSync({ homeId: h.id, baseUrl: h.baseUrl, token: async () => `token-${h.id}`, kv: memoryKv(), transport: daemon.transport, fetch: daemon.fetch, newId: () => `${h.id}-r${++n}` });
  await sync.start();
  return { daemon, sync };
}

const managerOf = (syncs: HomeSync[]) => {
  const listeners = new Set<() => void>();
  return {
    subscribe: (l: () => void) => {
      listeners.add(l);
      return () => void listeners.delete(l);
    },
    getVersion: () => 1,
    get: (id: string) => syncs.find((s) => s.getState().homeId === id),
    all: () => syncs,
  } as unknown as SyncManager;
};

beforeEach(() => {
  mockRouter.push.mockClear();
  mockRouter.navigate.mockClear();
  mockPath = '/';
});

describe('the web app\'s Open in the app link', () => {
  const homes = [DESK, MAC];

  it('picks the home by its id, by the web app\'s address, else the active one; an unpaired address is none', () => {
    expect(homeForBriefLink(homes, 'desk', { home: 'mac' })?.id).toBe('mac');
    expect(homeForBriefLink(homes, 'desk', { origin: 'https://mac.example.ts.net' })?.id).toBe('mac');
    expect(homeForBriefLink(homes, 'desk', { origin: 'https://mac.example.ts.net/brief/b1' })?.id).toBe('mac');
    expect(homeForBriefLink(homes, 'mac', {})?.id).toBe('mac');
    expect(homeForBriefLink(homes, 'desk', { origin: 'https://other.example.com' })).toBeNull();
    expect(homeForBriefLink(homes, 'desk', { origin: 'javascript:alert(1)' })).toBeNull();
    expect(homeForBriefLink(homes, 'desk', { home: 'gone' })).toBeNull();
  });

  it('takes only a device id as the daemon makes them', () => {
    expect(webDeviceParam('device-12')).toBe('device-12');
    expect(webDeviceParam(['device-3', 'device-4'])).toBe('device-3');
    expect(webDeviceParam(undefined)).toBeNull();
    expect(webDeviceParam('device 1; drop')).toBeNull();
    expect(webDeviceParam('x'.repeat(81))).toBeNull();
  });

  it('remembers the web app\'s device per home, never the app\'s own, and forgets it on unlink', async () => {
    const { store, kv } = memoryStore();
    const desk = await store.add({ name: 'Windows PC', baseUrl: DESK.baseUrl, deviceId: 'device-2', token: 't' });
    expect(await store.setWebDevice(desk.id, 'device-1')).toBe(true);
    expect(store.getState().homes[0]?.webDeviceId).toBe('device-1');
    expect(kv.data.get('sambl.homes.v1')).toContain('"webDeviceId":"device-1"');
    expect(await store.setWebDevice(desk.id, 'device-1')).toBe(false);
    expect(await store.setWebDevice(desk.id, 'device-2')).toBe(false);
    // Pairing the app again keeps the link.
    await store.add({ name: 'Windows PC', baseUrl: DESK.baseUrl, deviceId: 'device-5', token: 't2' });
    expect(store.getState().homes[0]?.webDeviceId).toBe('device-1');
    expect(await store.setWebDevice(desk.id, null)).toBe(true);
    expect(store.getState().homes[0]).not.toHaveProperty('webDeviceId');
  });
});

describe('arrivals', () => {
  it('learns on a home\'s first look, then announces new briefs that need the user, blocking first', () => {
    const tracker = new ArrivalTracker();
    const old = brief('b1');
    expect(tracker.look([{ homeId: 'desk', briefs: null }])).toEqual([]);
    expect(tracker.look([{ homeId: 'desk', briefs: [old] }])).toEqual([]);
    const soon = brief('b2', 'Pick a name');
    const blocking = brief('b3', 'Ship it?', { urgency: 'blocking' });
    const fyi = brief('b4', 'Report', { urgency: 'fyi' });
    const toAgent = brief('b5', 'For the orchestrator', { to: 'orchestrator' } as never);
    const later = brief('b6', 'Snoozed');
    const arrivals = tracker.look([{ homeId: 'desk', briefs: [old, soon, blocking, fyi, toAgent, later], snoozed: (id) => id === 'b6' }]);
    expect(arrivals.map((a) => a.brief.id)).toEqual(['b3', 'b2']);
    expect(tracker.look([{ homeId: 'desk', briefs: [old, soon, blocking] }])).toEqual([]);
    expect(bannerText(arrivals)).toEqual({ text: '2 new briefs need you', detail: '1 blocking' });
    expect(bannerText(arrivals.slice(1))).toEqual({ text: 'Pick a name', detail: 'agent-1 needs you' });
    expect(bannerText([{ homeId: 'desk', brief: brief('b7', 'Disk low', { from: 'daemon' }) }]).detail).toBe('Sambl needs you');
  });
});

describe('presence', () => {
  function lifecycle() {
    let listener: (fg: boolean) => void = () => {};
    const l: Lifecycle = { subscribe: (fn) => ((listener = fn), () => {}) };
    return { l, set: (fg: boolean) => listener(fg) };
  }

  it('tells only linked homes, at once, every minute in front, and when the app goes away', async () => {
    const desk = await home(DESK, []);
    const mac = await home(MAC, []);
    await settle();
    const { store } = memoryStore();
    const d = await store.add({ name: DESK.name, baseUrl: DESK.baseUrl, deviceId: 'device-2', token: 't' });
    await store.add({ name: MAC.name, baseUrl: MAC.baseUrl, deviceId: 'device-7', token: 't' });
    // The store's ids are home-1, home-2; the engines are keyed by them.
    const syncs: Record<string, HomeSync> = { 'home-1': desk.sync, 'home-2': mac.sync };
    const manager = { get: (id: string) => syncs[id], all: () => Object.values(syncs), subscribe: () => () => {} };
    const life = lifecycle();
    const stop = startPresence({ homes: store, manager, lifecycle: life.l, tzOffset: () => -60 });
    await settle();
    const presence = (daemon: FakeDaemon) => daemon.commands.filter((c) => c.kind === 'push-presence');
    expect(presence(desk.daemon)).toEqual([]);

    await act(() => store.setWebDevice(d.id, 'device-1'));
    await settle();
    expect(presence(desk.daemon)).toEqual([{ kind: 'push-presence', foreground: true, tz_offset_minutes: -60, web_device_id: 'device-1' }]);
    await settle(PRESENCE_EVERY_MS);
    expect(presence(desk.daemon)).toHaveLength(2);
    life.set(false);
    await settle();
    expect(presence(desk.daemon).at(-1)).toMatchObject({ foreground: false, web_device_id: 'device-1' });
    // In the background nothing repeats.
    await settle(PRESENCE_EVERY_MS * 2);
    expect(presence(desk.daemon)).toHaveLength(3);
    life.set(true);
    await settle();
    expect(presence(desk.daemon).at(-1)).toMatchObject({ foreground: true });
    expect(presence(mac.daemon)).toEqual([]);
    stop();
    await desk.sync.stop();
    await mac.sync.stop();
  });
});

describe('the in-app banner', () => {
  function Badge() {
    const badge = useInboxBadge();
    return <Text testID="badge">{`${badge.count}:${badge.blocking}`}</Text>;
  }

  it('shows a brief that arrives while the app is open, with the Inbox badge; a tap opens it', async () => {
    const desk = await home(DESK, [brief('b1', 'Old question')]);
    await settle();
    const manager = managerOf([desk.sync]);
    await render(
      <SyncContext.Provider value={manager}>
        <Badge />
        <BriefBanner />
      </SyncContext.Provider>,
    );
    await settle();
    // What was open at the first look is the Inbox's, not the banner's.
    expect(screen.queryByTestId('brief-banner')).toBeNull();
    expect(screen.getByTestId('badge').props.children).toBe('1:false');

    await act(async () => void desk.daemon.addBrief(brief('b2', 'Keep the retry cap?', { urgency: 'blocking' })));
    await settle(100);
    expect(screen.getByTestId('brief-banner')).toBeTruthy();
    expect(screen.getByText('Keep the retry cap?')).toBeTruthy();
    expect(screen.getByTestId('badge').props.children).toBe('2:true');
    await fireEvent.press(screen.getByTestId('brief-banner'));
    expect(mockRouter.push).toHaveBeenCalledWith({ pathname: '/brief/[id]', params: { id: 'b2', home: 'desk' } });
    expect(screen.queryByTestId('brief-banner')).toBeNull();

    // Several at once: a count, and the tap goes to the Inbox. It leaves by itself.
    await act(async () => {
      desk.daemon.addBrief(brief('b3', 'One'));
      desk.daemon.addBrief(brief('b4', 'Two'));
    });
    await settle(100);
    expect(screen.getByText('2 new briefs need you')).toBeTruthy();
    await settle(BANNER_MS);
    expect(screen.queryByTestId('brief-banner')).toBeNull();
    await act(async () => void desk.daemon.addBrief(brief('b5', 'Three')));
    await settle(100);
    await fireEvent.press(screen.getByTestId('brief-banner-close'));
    expect(screen.queryByTestId('brief-banner')).toBeNull();
    expect(mockRouter.push).toHaveBeenCalledTimes(1);
    await desk.sync.stop();
  });

  it('shows what came while the app was in the background once it is back, but not the brief on screen', async () => {
    const desk = await home(DESK, []);
    await settle();
    const manager = managerOf([desk.sync]);
    const tree = () => (
      <SyncContext.Provider value={manager}>
        <BriefBanner />
      </SyncContext.Provider>
    );
    const view = await render(tree());
    await settle();
    desk.sync.pause();
    desk.daemon.briefs = [brief('b8', 'Came while away')];
    desk.daemon.event('brief-created', 'inbox', { id: 'b8' });
    await settle(100);
    expect(screen.queryByTestId('brief-banner')).toBeNull();
    desk.sync.resume();
    await settle(100);
    expect(screen.getByText('Came while away')).toBeTruthy();

    await fireEvent.press(screen.getByTestId('brief-banner-close'));
    mockPath = '/brief/b9';
    await view.rerender(tree());
    await act(async () => void desk.daemon.addBrief(brief('b9', 'Already open')));
    await settle(100);
    expect(screen.queryByText('Already open')).toBeNull();
    await desk.sync.stop();
  });
});

describe('Settings', () => {
  it('explains the free path and links to each home\'s web app; a linked home can be unlinked', async () => {
    const { store } = memoryStore();
    const desk = await store.add({ name: 'Windows PC', baseUrl: DESK.baseUrl, deviceId: 'device-2', token: 't' });
    await store.add({ name: 'Mac mini', baseUrl: MAC.baseUrl, deviceId: 'device-7', token: 't' });
    await store.setWebDevice(desk.id, 'device-1');
    const openUrl = jest.fn(async () => true);
    await render(<SettingsScreen store={store} openUrl={openUrl} />);
    expect(screen.getByText('NOTIFICATIONS ON THIS PHONE')).toBeTruthy();
    expect(screen.getByText(/free Apple ID, so iOS gives it no push notifications/)).toBeTruthy();
    expect(screen.getByText(/Web Push from the Sambl web app on your Home Screen/)).toBeTruthy();
    expect(screen.getByText(/banner at the top and on the Inbox badge/)).toBeTruthy();
    expect(screen.getByText(/APNs\) needs the paid Apple Developer Program/)).toBeTruthy();
    expect(screen.getByText('Linked')).toBeTruthy();
    expect(screen.getByText('Not linked yet')).toBeTruthy();

    await fireEvent.press(screen.getByTestId('notify-open-Mac mini'));
    expect(openUrl).toHaveBeenCalledWith('https://mac.example.ts.net');
    await fireEvent.press(screen.getByTestId('notify-unlink-Windows PC'));
    await settle();
    expect(store.getState().homes[0]?.webDeviceId).toBeUndefined();
    expect(screen.queryByTestId('notify-unlink-Windows PC')).toBeNull();
  });
});
