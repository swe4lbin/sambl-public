// @vitest-environment jsdom
// A phone's /snapshot on a connection that died without a reset gives up
// (docs/mobile/phone-diagnosis.md, cause 2), but a big body that keeps
// arriving on a slow link is never cut.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PROBE, SNAPSHOT_DEADLINES, fetchSnapshot, fetchWithDeadlines, probeLink } from './daemon';

const fetchMock = vi.fn();
/** A response whose body the test feeds; aborting the request errors it, as a browser does. */
const streamed = (init?: RequestInit) => {
  let controller!: ReadableStreamDefaultController<Uint8Array>;
  const body = new ReadableStream<Uint8Array>({ start: (c) => { controller = c; } });
  init?.signal?.addEventListener('abort', () => controller.error(new DOMException('aborted', 'AbortError')));
  return { response: new Response(body, { status: 200 }), send: (text: string) => controller.enqueue(new TextEncoder().encode(text)), end: () => controller.close() };
};
/** A request that never answers until aborted. */
const hanging = (_url: string, init?: RequestInit) => new Promise((_, reject) => {
  init?.signal?.addEventListener('abort', () => reject(new DOMException('aborted', 'AbortError')));
});

beforeEach(() => {
  vi.useFakeTimers();
  fetchMock.mockReset();
  vi.stubGlobal('fetch', fetchMock);
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
  document.head.querySelector('meta[name="sambl-remote"]')?.remove();
});

const deadlines = { answerMs: 30_000, stallMs: 15_000 };

describe('fetchWithDeadlines', () => {
  it('gives up when no answer comes, naming the path but never the token', async () => {
    fetchMock.mockImplementation(hanging);
    const result = fetchWithDeadlines('https://phone.example.net/snapshot?full=1&token=xxx', deadlines).catch((e: Error) => e);
    await vi.advanceTimersByTimeAsync(29_999);
    expect(fetchMock.mock.calls[0][1].signal.aborted).toBe(false);
    await vi.advanceTimersByTimeAsync(1);
    const error = await result;
    expect(String(error)).toBe('Error: no answer from Sambl to /snapshot in 30 s');
  });

  it('keeps a slow body that keeps arriving, gives up on one that stalls', async () => {
    let feed!: ReturnType<typeof streamed>;
    fetchMock.mockImplementation(async (_url: string, init?: RequestInit) => { feed = streamed(init); return feed.response; });
    const slow = fetchWithDeadlines('https://phone.example.net/snapshot', deadlines);
    await vi.advanceTimersByTimeAsync(0);
    // A 39 MB body over a phone link: a minute in all, never 15 s without bytes.
    feed.send('{"cursor":');
    for (let i = 0; i < 6; i++) {
      await vi.advanceTimersByTimeAsync(10_000);
      feed.send(' ');
    }
    feed.send('7}');
    feed.end();
    await expect(slow).resolves.toEqual({ cursor: 7 });

    const stalled = fetchWithDeadlines('https://phone.example.net/snapshot', deadlines).catch((e: Error) => e);
    await vi.advanceTimersByTimeAsync(0);
    feed.send('{"cursor":');
    await vi.advanceTimersByTimeAsync(15_000);
    expect(String(await stalled)).toBe('Error: /snapshot stalled: nothing from Sambl for 15 s');
  });

  it('passes other failures through', async () => {
    fetchMock.mockRejectedValue(new TypeError('Failed to fetch'));
    await expect(fetchWithDeadlines('https://phone.example.net/snapshot', deadlines)).rejects.toThrow('Failed to fetch');
  });
});

describe('fetchSnapshot', () => {
  it('on a page the remote listener served, a hung snapshot ends in an error the store reconnects on', async () => {
    const meta = document.createElement('meta');
    meta.name = 'sambl-remote';
    document.head.append(meta);
    // The probe is answered (a live connection), the snapshot request is not.
    fetchMock.mockImplementation((url: string, init?: RequestInit) => (init?.method === 'HEAD' ? Promise.resolve(new Response(null, { status: 200 })) : hanging(url, init)));
    const result = fetchSnapshot(window.location.origin).catch((e: Error) => e);
    await vi.advanceTimersByTimeAsync(SNAPSHOT_DEADLINES.answerMs);
    expect(String(await result)).toMatch(/no answer from Sambl to \/snapshot/);
  });

  it('on a page the remote listener served, a probe uses up dead connections before the snapshot', async () => {
    const meta = document.createElement('meta');
    meta.name = 'sambl-remote';
    document.head.append(meta);
    // Two idle keep-alive connections died with the link: requests on them never answer.
    let dead = 2;
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (dead > 0) { dead -= 1; return hanging(url, init); }
      return Promise.resolve(init?.method === 'HEAD' ? new Response(null, { status: 200 }) : new Response('{"cursor":9}', { status: 200 }));
    });
    const result = fetchSnapshot(window.location.origin);
    await vi.advanceTimersByTimeAsync(2 * PROBE.timeoutMs);
    await expect(result).resolves.toEqual({ cursor: 9 });
    const calls = fetchMock.mock.calls.map(([url, init]) => `${(init as RequestInit | undefined)?.method ?? 'GET'} ${new URL(String(url)).pathname}`);
    expect(calls).toEqual(['HEAD /manifest.webmanifest', 'HEAD /manifest.webmanifest', 'HEAD /manifest.webmanifest', 'GET /snapshot']);
    expect(fetchMock.mock.calls[0][1]).toMatchObject({ cache: 'no-store' });
  });

  it('a probe nobody answers ends in an error after its tries; a network error at once', async () => {
    fetchMock.mockImplementation(hanging);
    const result = probeLink('https://phone.example.net').catch((e: Error) => e);
    await vi.advanceTimersByTimeAsync(PROBE.tries * PROBE.timeoutMs);
    expect(String(await result)).toBe(`Error: no answer from Sambl in ${PROBE.tries} tries of 3 s`);
    expect(fetchMock).toHaveBeenCalledTimes(PROBE.tries);

    fetchMock.mockReset().mockRejectedValue(new TypeError('Failed to fetch'));
    await expect(probeLink('https://phone.example.net')).rejects.toThrow('Failed to fetch');
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it('on the desktop it waits as before', async () => {
    fetchMock.mockImplementation(hanging);
    let settled = false;
    void fetchSnapshot('http://127.0.0.1:4499').finally(() => { settled = true; }).catch(() => {});
    await vi.advanceTimersByTimeAsync(10 * 60_000);
    expect(settled).toBe(false);
  });
});
