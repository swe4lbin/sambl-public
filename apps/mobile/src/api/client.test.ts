import { fakeFetch, json } from '@/test-utils';
import { ApiError, createClient, pairDevice, probeHome, PROTOCOL_VERSION } from './client';

const BASE = 'https://desk.example.ts.net/';
const TOKEN = 'sd_test-token';

describe('createClient', () => {
  it('sends the device token as a Bearer header, names the protocol and omits cookies', async () => {
    const fetch = fakeFetch({ 'GET /remote/whoami': () => json(200, { device_id: 'device-1', allow_terminal_input: false }) });
    const who = await createClient({ baseUrl: BASE, token: TOKEN, fetch }).whoami();
    expect(who).toEqual({ device_id: 'device-1', allow_terminal_input: false });
    const [call] = fetch.calls;
    expect(call?.url).toBe('https://desk.example.ts.net/remote/whoami');
    expect(call?.headers.authorization).toBe(`Bearer ${TOKEN}`);
    expect(call?.headers['x-sambl-protocol']).toBe(String(PROTOCOL_VERSION));
    expect(call?.init.credentials).toBe('omit');
  });

  it('reads the recent snapshot, or the full one', async () => {
    const snap = { agents: [], artifacts: [], attempts: [], attention: [], cursor: 7, messages: [], panes: [], runs: [], stages: [], workspaces: [] };
    const fetch = fakeFetch({ 'GET /snapshot': () => json(200, snap), 'GET /snapshot?full=1': () => json(200, { ...snap, cursor: 8 }) });
    const client = createClient({ baseUrl: BASE, token: TOKEN, fetch });
    expect((await client.snapshot()).cursor).toBe(7);
    expect((await client.snapshot({ full: true })).cursor).toBe(8);
  });

  it('posts a JSON-RPC envelope to /cmd and returns its result', async () => {
    const fetch = fakeFetch({ 'POST /cmd': () => json(200, { jsonrpc: '2.0', id: 1, result: { ok: true } }) });
    const client = createClient({ baseUrl: BASE, token: TOKEN, fetch });
    await expect(client.cmd({ kind: 'snapshot' })).resolves.toEqual({ ok: true });
    const call = fetch.calls[0]!;
    expect(JSON.parse(String(call.init.body))).toEqual({ jsonrpc: '2.0', id: 1, method: 'cmd', params: { kind: 'snapshot' } });
    expect(call.headers['content-type']).toBe('application/json');
    expect(call.headers.authorization).toBe(`Bearer ${TOKEN}`);
  });

  it('turns a JSON-RPC error into an rpc ApiError', async () => {
    const fetch = fakeFetch({ 'POST /cmd': () => json(200, { jsonrpc: '2.0', id: 1, error: { code: -32000, message: 'needs terminal input' } }) });
    const err = await createClient({ baseUrl: BASE, token: TOKEN, fetch }).cmd({ kind: 'snapshot' }).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(ApiError);
    expect(err).toMatchObject({ kind: 'rpc', message: 'needs terminal input' });
  });

  it('calls onUnauthorized and throws unauthorized on 401', async () => {
    const fetch = fakeFetch({ 'GET /snapshot': () => json(401, { error: 'this device is not paired' }) });
    const onUnauthorized = jest.fn();
    const err = await createClient({ baseUrl: BASE, token: TOKEN, fetch, onUnauthorized }).snapshot().catch((e: unknown) => e);
    expect(onUnauthorized).toHaveBeenCalledTimes(1);
    expect(err).toMatchObject({ kind: 'unauthorized', status: 401, message: 'this device is not paired' });
  });

  it('names a protocol mismatch, an unreachable host and other statuses', async () => {
    const client = createClient({
      baseUrl: BASE,
      token: TOKEN,
      fetch: fakeFetch({ 'GET /remote/whoami': () => json(409, { error: 'the daemon is older' }), 'GET /snapshot': () => new Response('boom', { status: 500 }) }),
    });
    await expect(client.whoami()).rejects.toMatchObject({ kind: 'protocol', status: 409 });
    await expect(client.snapshot()).rejects.toMatchObject({ kind: 'http', status: 500, message: 'boom' });
    await expect(client.cmd({ kind: 'snapshot' })).rejects.toMatchObject({ kind: 'unreachable' });
  });

  it('gives brief images with the token, as a source and as a fetch', async () => {
    const fetch = fakeFetch({ 'GET /briefs/brief-1/images/2': () => new Response('png', { status: 200, headers: { 'Content-Type': 'image/png' } }) });
    const client = createClient({ baseUrl: BASE, token: TOKEN, fetch });
    expect(client.briefImageSource('brief-1', 2)).toEqual({
      uri: 'https://desk.example.ts.net/briefs/brief-1/images/2',
      headers: { Authorization: `Bearer ${TOKEN}`, 'X-Sambl-Protocol': String(PROTOCOL_VERSION) },
    });
    const blob = await client.briefImage('brief-1', 2);
    expect(await blob.text()).toBe('png');
    expect(fetch.calls[0]?.headers.authorization).toBe(`Bearer ${TOKEN}`);
  });
});

describe('probeHome', () => {
  it('accepts a remote listener (401 without a token) and sends no token', async () => {
    const fetch = fakeFetch({ 'GET /remote/whoami': () => json(401, { error: 'this device is not paired' }) });
    await expect(probeHome(BASE, fetch)).resolves.toBeUndefined();
    expect(fetch.calls[0]?.headers.authorization).toBeUndefined();
  });

  it('refuses anything else', async () => {
    await expect(probeHome(BASE, fakeFetch({ 'GET /remote/whoami': () => new Response('<html>', { status: 200 }) }))).rejects.toMatchObject({ kind: 'not-sambl' });
    await expect(probeHome(BASE, fakeFetch({}))).rejects.toMatchObject({ kind: 'unreachable' });
  });
});

describe('pairDevice', () => {
  it('posts {code, name} and reads the token from the body', async () => {
    const fetch = fakeFetch({ 'POST /pair': () => json(200, { device_id: 'device-9', token: 'sd_new' }) });
    await expect(pairDevice(BASE, ' ABCD2345 ', 'iPhone', fetch)).resolves.toEqual({ device_id: 'device-9', token: 'sd_new' });
    expect(JSON.parse(String(fetch.calls[0]?.init.body))).toEqual({ code: 'ABCD2345', name: 'iPhone' });
    expect(fetch.calls[0]?.init.credentials).toBe('omit');
  });

  it('passes the daemon\'s refusal on', async () => {
    const fetch = fakeFetch({ 'POST /pair': () => json(403, { error: 'wrong pairing code' }) });
    await expect(pairDevice(BASE, 'ABCD2345', 'iPhone', fetch)).rejects.toMatchObject({ kind: 'http', status: 403, message: 'wrong pairing code' });
  });
});
