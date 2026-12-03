import { fakeFetch, json, memoryStore } from '@/test-utils';
import { pairWithHome, PairingError, resolvePairTarget } from './pairing';

const home = (deviceId = 'device-1', token = 'sd_one') => ({
  'GET /remote/whoami': () => json(401, { error: 'this device is not paired' }),
  'POST /pair': () => json(200, { device_id: deviceId, token }),
});

describe('resolvePairTarget', () => {
  it('takes the address from the link, or the typed one over it', () => {
    expect(resolvePairTarget({ link: 'https://desk.example.ts.net/?pair=ABCD2345' })).toEqual({ baseUrl: 'https://desk.example.ts.net', code: 'ABCD2345' });
    expect(resolvePairTarget({ link: 'https://desk.example.ts.net/?pair=ABCD2345', address: 'http://127.0.0.1:4722' })).toEqual({ baseUrl: 'http://127.0.0.1:4722', code: 'ABCD2345' });
    expect(resolvePairTarget({ link: 'ABCD2345', address: 'desk.example.ts.net' })).toEqual({ baseUrl: 'https://desk.example.ts.net', code: 'ABCD2345' });
  });

  it('says what is missing', () => {
    expect(() => resolvePairTarget({ link: 'ABCD2345' })).toThrow(expect.objectContaining({ field: 'address' }));
    expect(() => resolvePairTarget({ link: 'nonsense', address: 'desk.example.ts.net' })).toThrow(expect.objectContaining({ field: 'link' }));
    expect(() => resolvePairTarget({ link: 'ABCD2345', address: 'ftp://x' })).toThrow(PairingError);
  });
});

describe('pairWithHome', () => {
  it('probes, pairs with the phone\'s name and stores the home', async () => {
    const { store, secrets } = memoryStore();
    const fetch = fakeFetch(home());
    const result = await pairWithHome({ link: 'https://desk.example.ts.net/?pair=ABCD2345', deviceName: 'iPhone' }, store, fetch);
    expect(result).toMatchObject({ name: 'Desk', baseUrl: 'https://desk.example.ts.net', deviceId: 'device-1' });
    expect(fetch.calls.map((c) => `${c.init.method ?? 'GET'} ${new URL(c.url).pathname}`)).toEqual(['GET /remote/whoami', 'POST /pair']);
    expect(JSON.parse(String(fetch.calls[1]?.init.body))).toEqual({ code: 'ABCD2345', name: 'iPhone' });
    expect([...secrets.data.values()]).toEqual(['sd_one']);
    expect(store.active()?.id).toBe(result.id);
  });

  it('pairs a second home next to the first', async () => {
    const { store } = memoryStore();
    await pairWithHome({ link: 'https://desk.example.ts.net/?pair=ABCD2345', deviceName: 'iPhone' }, store, fakeFetch(home()));
    await pairWithHome({ link: 'https://studio.example.ts.net/?pair=WXYZ2345', deviceName: 'iPhone', homeName: 'Mac mini' }, store, fakeFetch(home('device-2', 'sd_two')));
    expect(store.getState().homes.map((h) => h.name)).toEqual(['Desk', 'Mac mini']);
  });

  it('explains an unreachable home, a non-Sambl address and a refused code', async () => {
    const { store } = memoryStore();
    const link = 'https://desk.example.ts.net/?pair=ABCD2345';
    await expect(pairWithHome({ link, deviceName: 'iPhone' }, store, fakeFetch({}))).rejects.toThrow(/Can't reach desk.example.ts.net. Is Tailscale on/);
    await expect(pairWithHome({ link, deviceName: 'iPhone' }, store, fakeFetch({ 'GET /remote/whoami': () => json(200, {}) }))).rejects.toThrow(/not a Sambl computer/);
    await expect(
      pairWithHome({ link, deviceName: 'iPhone' }, store, fakeFetch({ ...home(), 'POST /pair': () => json(403, { error: 'the pairing code expired' }) })),
    ).rejects.toThrow(/refused the code: the pairing code expired/);
    expect(store.getState().homes).toEqual([]);
  });
});
