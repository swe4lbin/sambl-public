// The client's app API parts: /app/ reads with ETags, request ids on /cmd, the slim stream request.
import { fakeFetch, json } from '@/test-utils';
import { ApiError, createClient, isOlderDaemon } from './client';

const BASE = 'https://desk.example.ts.net/';
const TOKEN = 'sd_test-token';

it('reads /app/ views with If-None-Match and answers not-modified on a 304', async () => {
  const fetch = fakeFetch({
    'GET /app/inbox': (call) => (call.headers['if-none-match'] === '"v1"' ? new Response(null, { status: 304 }) : json(200, { briefs: [], attention: [], cursor: 3 })),
  });
  const client = createClient({ baseUrl: BASE, token: TOKEN, fetch });
  expect(await client.read('inbox')).toMatchObject({ status: 'ok', body: { cursor: 3 } });
  expect(await client.read('inbox', '"v1"')).toEqual({ status: 'not-modified' });
  expect(fetch.calls[0]?.headers['if-none-match']).toBeUndefined();
  expect(fetch.calls[1]?.headers.authorization).toBe(`Bearer ${TOKEN}`);
});

it('takes an /app/ answer that is HTML or not JSON (an older daemon serving its web UI) as outdated', async () => {
  const fetch = fakeFetch({
    'GET /app/inbox': () => new Response('<!doctype html><html></html>', { status: 200, headers: { 'Content-Type': 'text/html; charset=utf-8' } }),
    'GET /app/plans': () => new Response('<!doctype html>', { status: 200 }),
    'GET /app/agents': () => new Response('not found', { status: 404 }),
  });
  const client = createClient({ baseUrl: BASE, token: TOKEN, fetch });
  const html = await client.read('inbox').catch((e: unknown) => e);
  expect(html).toBeInstanceOf(ApiError);
  expect(html).toMatchObject({ kind: 'outdated', message: 'desk.example.ts.net has no app API (it answered text/html)' });
  expect(await client.read('plans').catch((e: unknown) => e)).toMatchObject({ kind: 'outdated' });
  const missing = await client.read('agents').catch((e: unknown) => e);
  expect(missing).toMatchObject({ kind: 'http', status: 404 });
  expect([html, missing].every(isOlderDaemon)).toBe(true);
  expect(isOlderDaemon(new ApiError('http', 'boom', 500))).toBe(false);
  expect(isOlderDaemon(new ApiError('unreachable', 'gone'))).toBe(false);
});

it('sends a request id with /cmd when given, and builds the slim stream request', async () => {
  const fetch = fakeFetch({ 'POST /cmd': () => json(200, { jsonrpc: '2.0', id: 1, result: {} }) });
  const client = createClient({ baseUrl: BASE, token: TOKEN, fetch });
  await client.cmd({ kind: 'snapshot' }, { requestId: 'req-1' });
  await client.cmd({ kind: 'snapshot' });
  expect(JSON.parse(String(fetch.calls[0]?.init.body)).request_id).toBe('req-1');
  expect(JSON.parse(String(fetch.calls[1]?.init.body))).not.toHaveProperty('request_id');
  const stream = client.streamRequest(42, 15);
  expect(stream.url).toBe('https://desk.example.ts.net/stream?slim=1&heartbeat=15');
  expect(stream.headers).toMatchObject({ Authorization: `Bearer ${TOKEN}`, 'Last-Event-ID': '42', 'X-Sambl-Protocol': '2' });
  expect(client.streamRequest(null, 15).headers['Last-Event-ID']).toBeUndefined();
});
