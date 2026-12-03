// @vitest-environment jsdom
// @ts-expect-error Node types are intentionally absent from the browser bundle.
import { readFileSync } from 'node:fs';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { PROTOCOL_VERSION, checkDaemonResponse, daemonToken, daemonUrl, protocolMismatch } from './daemon-auth';
import { fetchSnapshot, postCmd } from './daemon';
import { LiveStream, type EventSourceLike } from './live-stream';
import { connStatus } from './icons';

const BASE = 'http://127.0.0.1:4661';

function response(status: number, body: unknown, protocol: number | null = PROTOCOL_VERSION): Response {
  const headers = new Headers({ 'Content-Type': 'application/json' });
  if (protocol !== null) headers.set('X-Sambl-Protocol', String(protocol));
  return new Response(typeof body === 'string' ? body : JSON.stringify(body), { status, headers });
}

afterEach(() => {
  delete window.__SAMBL_DAEMON_TOKEN__;
  window.sessionStorage.clear();
  window.history.replaceState(null, '', '/');
  vi.unstubAllGlobals();
});

describe('daemon API token', () => {
  // vitest runs from packages/ui; jsdom's import.meta.url is not a file URL.
  it('matches the protocol version of sambl-wire', () => {
    const wire = readFileSync('../wire/src/lib.rs', 'utf8') as string;
    expect(wire).toContain(`pub const PROTOCOL_VERSION: u32 = ${PROTOCOL_VERSION};`);
  });

  it('comes from the desktop shell first, else a ?token= link kept for the session', () => {
    expect(daemonToken()).toBeNull();
    expect(daemonUrl(BASE, '/cmd')).toBe(`${BASE}/cmd`);
    window.history.replaceState(null, '', '/?token=from-link');
    expect(daemonToken()).toBe('from-link');
    window.history.replaceState(null, '', '/');
    expect(daemonToken()).toBe('from-link');
    window.__SAMBL_DAEMON_TOKEN__ = 'from-shell';
    expect(daemonToken()).toBe('from-shell');
    expect(daemonUrl(BASE, '/cmd')).toBe(`${BASE}/cmd?token=from-shell`);
    expect(daemonUrl(BASE, '/snapshot?full=1')).toBe(`${BASE}/snapshot?full=1&token=from-shell`);
  });

  it('rides every request: snapshot, command and stream', async () => {
    window.__SAMBL_DAEMON_TOKEN__ = 'tok';
    const fetchMock = vi.fn(async (url: string) => (url.includes('/cmd') ? response(200, { result: {} }) : response(200, { cursor: 3 })));
    vi.stubGlobal('fetch', fetchMock);
    await fetchSnapshot(BASE, { full: true });
    await postCmd(BASE, { kind: 'snapshot' });
    expect(fetchMock.mock.calls.map((call) => call[0])).toEqual([`${BASE}/snapshot?full=1&token=tok`, `${BASE}/cmd?token=tok`]);
    const urls: string[] = [];
    const stream = new LiveStream((url) => {
      urls.push(url);
      return { close() {}, addEventListener() {} } as unknown as EventSourceLike;
    });
    stream.open(BASE, 7, { onEvent() {}, onError() {} });
    expect(urls).toEqual([`${BASE}/stream?cursor=7&activity=1&token=tok`]);
  });
});

describe('daemon protocol handshake', () => {
  it('says which side is too old', () => {
    expect(protocolMismatch(PROTOCOL_VERSION)).toBeNull();
    expect(protocolMismatch(1, 2)).toMatch(/^the daemon is too old: .*sambl daemon stop/);
    expect(protocolMismatch(3, 2)).toMatch(/^the daemon is too new/);
  });

  it('turns another protocol version into a handshake mismatch the status shows', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => response(200, { cursor: 1 }, PROTOCOL_VERSION + 1)));
    const error = await fetchSnapshot(BASE).catch((e: Error) => e);
    expect(String(error)).toContain('protocol version: the daemon is too new');
    const status = connStatus('offline', `handshake mismatch: ${(error as Error).message}`);
    expect(status.label).toBe('⚠ version mismatch');
    expect(status.hint).toContain('too new');
  });

  it('serves a daemon from before the handshake as before', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => response(200, { cursor: 5 }, null)));
    await expect(fetchSnapshot(BASE)).resolves.toEqual({ cursor: 5 });
  });

  it('explains refused tokens, version refusals and commands a daemon does not know', async () => {
    const reason = async (res: Response) => (await checkDaemonResponse(res, 'cmd').catch((e: Error) => e))?.message;
    const refused = await reason(response(401, { error: 'missing API token: this daemon wants ...' }));
    expect(refused).toContain("rejected this window's API token (missing API token)");
    expect(refused).toContain('sambl daemon ui-url');
    expect(connStatus('offline', refused ?? null).label).toBe('⚠ no access');
    expect(await reason(response(409, { error: 'the daemon is too old: ...' }))).toBe('protocol version: the daemon is too old: ...');
    // A current daemon's 400 carries its own message, also with a quote in it.
    expect(await reason(response(400, { error: 'this daemon (sambld 0.1.0, protocol 2) does not know this command (unknown variant `x"y`)' })))
      .toBe('cmd 400: this daemon (sambld 0.1.0, protocol 2) does not know this command (unknown variant `x"y`)');
    // One from before the handshake gets the hint.
    expect(await reason(response(400, 'bad rpc: unknown variant `x`', null)))
      .toMatch(/^cmd 400: bad rpc: unknown variant `x`; the daemon predates the protocol handshake.*sambl daemon stop/);
    await expect(checkDaemonResponse(response(200, {}), 'cmd')).resolves.toBeUndefined();
  });

  it('surfaces the daemon message of a failed command', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => response(400, { error: 'this daemon does not know this command' })));
    await expect(postCmd(BASE, { kind: 'from-the-future' })).rejects.toThrow('cmd 400: this daemon does not know this command');
  });
});
