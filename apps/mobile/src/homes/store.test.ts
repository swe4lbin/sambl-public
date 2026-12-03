import { memoryStore } from '@/test-utils';
import { HomesStore, tokenKey } from './store';

const desk = { name: 'Windows PC', baseUrl: 'https://desk.example.ts.net', deviceId: 'device-1', token: 'sd_one' };
const studio = { name: 'Mac mini', baseUrl: 'https://studio.example.ts.net', deviceId: 'device-2', token: 'sd_two' };

describe('HomesStore', () => {
  it('starts empty and loaded', async () => {
    const { store } = memoryStore();
    expect(store.getState().loaded).toBe(false);
    await store.load();
    expect(store.getState()).toEqual({ homes: [], activeId: null, loaded: true });
  });

  it('keeps each home in the list and its token in secrets, never the token in the list', async () => {
    const { store, kv, secrets } = memoryStore();
    const home = await store.add(desk);
    expect(home).toMatchObject({ id: 'home-1', name: 'Windows PC', baseUrl: desk.baseUrl, deviceId: 'device-1' });
    expect(secrets.data.get(tokenKey('home-1'))).toBe('sd_one');
    expect(await store.token('home-1')).toBe('sd_one');
    const saved = [...kv.data.values()].join('\n');
    expect(saved).toContain('desk.example.ts.net');
    expect(saved).not.toContain('sd_one');
  });

  it('lists several homes and switches between them; the newest pairing is active', async () => {
    const { store } = memoryStore();
    await store.add(desk);
    await store.add(studio);
    expect(store.getState().homes.map((h) => h.name)).toEqual(['Windows PC', 'Mac mini']);
    expect(store.active()?.name).toBe('Mac mini');
    await store.setActive('home-1');
    expect(store.active()?.name).toBe('Windows PC');
  });

  it('survives a restart (reads the saved list)', async () => {
    const { store, kv, secrets } = memoryStore();
    await store.add(desk);
    await store.add(studio);
    await store.setActive('home-1');
    await store.rename('home-2', 'Studio');
    const again = new HomesStore({ kv, secrets });
    await again.load();
    expect(again.getState().homes.map((h) => h.name)).toEqual(['Windows PC', 'Studio']);
    expect(again.getState().activeId).toBe('home-1');
    expect(await again.token('home-2')).toBe('sd_two');
  });

  it('renames, ignoring blank names', async () => {
    const { store } = memoryStore();
    await store.add(desk);
    await store.rename('home-1', '  Desk  ');
    await store.rename('home-1', '   ');
    expect(store.active()?.name).toBe('Desk');
  });

  it('unpairs: forgets the home and its token, and picks another active home', async () => {
    const { store, secrets } = memoryStore();
    await store.add(desk);
    await store.add(studio);
    await store.remove('home-2');
    expect(store.getState().homes.map((h) => h.id)).toEqual(['home-1']);
    expect(store.getState().activeId).toBe('home-1');
    expect(secrets.data.has(tokenKey('home-2'))).toBe(false);
    await store.remove('home-1');
    expect(store.getState().activeId).toBeNull();
  });

  it('marks a refused home, drops its token, and pairing it again keeps its id and name', async () => {
    const { store, secrets } = memoryStore();
    await store.add(desk);
    await store.add(studio);
    await store.markRefused('home-1');
    expect(store.getState().homes[0]?.refused).toBe(true);
    expect(store.getState().homes[1]?.refused).toBeUndefined();
    expect(secrets.data.has(tokenKey('home-1'))).toBe(false);
    const again = await store.add({ ...desk, name: 'ignored', deviceId: 'device-3', token: 'sd_three' });
    expect(again).toMatchObject({ id: 'home-1', name: 'Windows PC', deviceId: 'device-3', refused: false });
    expect(store.getState().homes).toHaveLength(2);
    expect(store.getState().activeId).toBe('home-1');
    expect(await store.token('home-1')).toBe('sd_three');
  });

  it('notifies subscribers', async () => {
    const { store } = memoryStore();
    const listener = jest.fn();
    const off = store.subscribe(listener);
    await store.add(desk);
    off();
    await store.rename('home-1', 'Other');
    expect(listener).toHaveBeenCalledTimes(2); // load, add
  });

  it('treats an unreadable list as empty', async () => {
    const { kv, secrets } = memoryStore();
    kv.data.set('sambl.homes.v1', '{not json');
    const store = new HomesStore({ kv, secrets });
    await store.load();
    expect(store.getState().homes).toEqual([]);
  });
});
