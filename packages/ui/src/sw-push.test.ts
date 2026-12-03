// The service worker's push handling (public/sw.js), run against a fake
// worker scope: a push shows the notification, a tap opens /brief/<id>, an
// answer button answers over the device's API and falls back to opening.
// @ts-expect-error Node types are intentionally absent from the browser bundle.
import { readFileSync } from 'node:fs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

type Handler = (event: unknown) => void;

function loadWorker(fetchImpl: (url: string, init?: RequestInit) => Promise<unknown>, caches: unknown = {}) {
  const handlers = new Map<string, Handler>();
  const shown: { title: string; options: Record<string, unknown> }[] = [];
  const closed: string[] = [];
  const client = { url: 'https://desk.example.ts.net/', visibilityState: 'hidden', postMessage: vi.fn(), focus: vi.fn(async () => undefined) };
  const windows: (typeof client)[] = [];
  const self = {
    location: { origin: 'https://desk.example.ts.net' },
    addEventListener: (type: string, handler: Handler) => handlers.set(type, handler),
    skipWaiting: vi.fn(),
    registration: {
      showNotification: vi.fn(async (title: string, options: Record<string, unknown>) => { shown.push({ title, options }); }),
      getNotifications: vi.fn(async ({ tag }: { tag: string }) => [{ close: () => closed.push(tag) }]),
    },
    clients: {
      matchAll: vi.fn(async () => windows),
      openWindow: vi.fn(async () => null),
      claim: vi.fn(),
    },
  };
  const source = readFileSync('public/sw.js', 'utf8') as string;
  new Function('self', 'caches', 'fetch', source)(self, caches, fetchImpl);
  /** Dispatch an event and wait for what it handed to waitUntil. */
  const fire = async (type: string, event: Record<string, unknown>) => {
    let pending: Promise<unknown> = Promise.resolve();
    handlers.get(type)!({ ...event, waitUntil: (promise: Promise<unknown>) => { pending = promise; } });
    await pending;
  };
  return { self, fire, shown, closed, client, windows, handlers };
}

const notification = (data: unknown) => ({ data, close: vi.fn() });

describe('service worker push', () => {
  it('shows a pushed brief and closes its plan notification when told', async () => {
    const worker = loadWorker(vi.fn());
    const payload = {
      kind: 'show', tag: 'plan-run-1', title: 'Ship it?', body: 'Worker of Deploy · Checkout', url: '/brief/brief-9',
      brief_ids: ['brief-9'], renotify: true, actions: [{ action: 'choice:yes', title: 'YES' }, { action: 'choice:no', title: 'NO' }],
    };
    await worker.fire('push', { data: { json: () => payload } });
    expect(worker.shown).toHaveLength(1);
    expect(worker.shown[0].title).toBe('Ship it?');
    expect(worker.shown[0].options).toMatchObject({ tag: 'plan-run-1', renotify: true, data: { url: '/brief/brief-9', briefIds: ['brief-9'] } });
    expect((worker.shown[0].options.actions as unknown[]).length).toBe(2);

    await worker.fire('push', { data: { json: () => ({ kind: 'close', tag: 'plan-run-1', brief_ids: ['brief-9'] }) } });
    expect(worker.closed).toEqual(['plan-run-1']);
  });

  it('a tap opens the brief: in the open app without a reload, else in a new window', async () => {
    const worker = loadWorker(vi.fn());
    await worker.fire('notificationclick', { action: '', notification: notification({ url: '/brief/brief-9', briefIds: ['brief-9'] }) });
    expect(worker.self.clients.openWindow).toHaveBeenCalledWith('/brief/brief-9');

    worker.windows.push(worker.client);
    await worker.fire('notificationclick', { action: '', notification: notification({ url: '/brief/brief-7', briefIds: ['brief-7'] }) });
    expect(worker.client.postMessage).toHaveBeenCalledWith({ type: 'sambl-open', url: '/brief/brief-7' });
    expect(worker.client.focus).toHaveBeenCalled();
  });

  it('an answer button answers through the authenticated API, and opens the brief when that fails', async () => {
    const fetchImpl = vi.fn(async (): Promise<{ ok: boolean; json: () => Promise<unknown> }> => ({ ok: true, json: async () => ({ jsonrpc: '2.0', id: 1, result: { seqs: [4] } }) }));
    const worker = loadWorker(fetchImpl);
    await worker.fire('notificationclick', { action: 'choice:yes', notification: notification({ url: '/brief/brief-9', briefIds: ['brief-9'] }) });
    expect(fetchImpl).toHaveBeenCalledTimes(1);
    const [url, init] = fetchImpl.mock.calls[0] as unknown as [string, RequestInit];
    expect(url).toBe('/cmd');
    expect(init.credentials).toBe('same-origin');
    expect(JSON.parse(init.body as string).params).toEqual({ kind: 'brief-answer', brief_id: 'brief-9', answer: { choice: 'yes' } });
    expect(worker.self.clients.openWindow).not.toHaveBeenCalled();

    fetchImpl.mockImplementationOnce(async () => ({ ok: true, json: async () => ({ jsonrpc: '2.0', id: 2, error: { code: -32000, message: 'already answered' } }) }));
    await worker.fire('notificationclick', { action: 'action:approve', notification: notification({ url: '/brief/brief-5', briefIds: ['brief-5'] }) });
    expect(JSON.parse((fetchImpl.mock.calls[1] as unknown as [string, RequestInit])[1].body as string).params.answer).toEqual({ action: 'approve' });
    expect(worker.self.clients.openWindow).toHaveBeenCalledWith('/brief/brief-5');
  });
});

// docs/mobile/notifications.md: "This phone has the Sambl app" makes a tap try the iOS app as well.
describe('service worker app links', () => {
  /** A worker whose prefs cache is real (a Map), so a saved choice is read back on a tap. */
  const withPrefs = () => {
    const stored = new Map<string, Response>();
    const cache = {
      put: vi.fn(async (url: string, response: Response) => { stored.set(url, response); }),
      match: vi.fn(async (url: string) => stored.get(url)?.clone()),
    };
    const caches = { open: vi.fn(async () => cache), keys: vi.fn(async () => ['sambl-shell-v2', 'sambl-prefs', 'sambl-shell-v1']), delete: vi.fn(async () => true) };
    const worker = loadWorker(vi.fn(), caches);
    return { worker, stored, caches };
  };
  const click = (worker: ReturnType<typeof loadWorker>, url: string, briefIds: string[]) =>
    worker.fire('notificationclick', { action: '', notification: notification({ url, briefIds }) });

  it('keeps the choice with only a device id, and survives a worker update', async () => {
    const { worker, stored, caches } = withPrefs();
    await worker.fire('message', { data: { type: 'sambl-app-links', on: true, origin: 'https://evil.example', webDevice: 'device-1' } });
    expect(await stored.get('/__sambl/app-links')!.clone().json()).toEqual({ on: true, webDevice: 'device-1' });
    await worker.fire('message', { data: { type: 'sambl-app-links', on: true, webDevice: 'device-1&origin=x' } });
    expect(await stored.get('/__sambl/app-links')!.clone().json()).toEqual({ on: true, webDevice: null });
    await worker.fire('activate', {});
    expect(caches.delete).toHaveBeenCalledWith('sambl-shell-v1');
    expect(caches.delete).not.toHaveBeenCalledWith('sambl-prefs');
  });

  it('hands the brief to the open web app, then opens it in the iOS app', async () => {
    const { worker } = withPrefs();
    await worker.fire('message', { data: { type: 'sambl-app-links', on: true, webDevice: 'device-1' } });
    worker.windows.push(worker.client);
    await click(worker, '/brief/brief-9', ['brief-9']);
    expect(worker.client.postMessage).toHaveBeenCalledWith({ type: 'sambl-open', url: '/brief/brief-9' });
    expect(worker.self.clients.openWindow).toHaveBeenCalledTimes(1);
    expect(worker.self.clients.openWindow).toHaveBeenCalledWith('sambl://brief/brief-9?origin=https%3A%2F%2Fdesk.example.ts.net&web_device=device-1');
    expect(worker.client.focus).not.toHaveBeenCalled();
  });

  it('opens the web app as before when the app link is refused, off, or the tap names no single brief', async () => {
    const { worker } = withPrefs();
    await worker.fire('message', { data: { type: 'sambl-app-links', on: true, webDevice: 'device-1' } });
    worker.self.clients.openWindow.mockImplementationOnce(async () => { throw new TypeError('unsupported scheme'); });
    await click(worker, '/brief/brief-9', ['brief-9']);
    expect(worker.self.clients.openWindow.mock.calls.map((call) => (call as unknown[])[0])).toEqual([
      'sambl://brief/brief-9?origin=https%3A%2F%2Fdesk.example.ts.net&web_device=device-1', '/brief/brief-9',
    ]);

    worker.self.clients.openWindow.mockClear();
    await click(worker, '/', ['brief-1', 'brief-2']);
    expect(worker.self.clients.openWindow).toHaveBeenCalledWith('/');
    expect(worker.self.clients.openWindow).toHaveBeenCalledTimes(1);

    worker.self.clients.openWindow.mockClear();
    await worker.fire('message', { data: { type: 'sambl-app-links', on: false } });
    await click(worker, '/brief/brief-9', ['brief-9']);
    expect(worker.self.clients.openWindow.mock.calls).toEqual([['/brief/brief-9']]);
  });
});

describe('service worker install', () => {
  it('caches the entry script and styles index.html names, so the shell starts offline', async () => {
    const added: string[] = [];
    const html = '<link rel="manifest" href="/manifest.webmanifest"><script type="module" crossorigin src="/assets/index-A1.js"></script>'
      + '<link rel="stylesheet" crossorigin href="/assets/index-B2.css"><link rel="modulepreload" href="/assets/index-A1.js">';
    const cache = {
      addAll: vi.fn(async (urls: string[]) => { added.push(...urls); }),
      match: vi.fn(async (url: string) => (url === '/' ? { text: async () => html } : undefined)),
    };
    const worker = loadWorker(vi.fn(), { open: vi.fn(async () => cache) });
    await worker.fire('install', {});
    expect(added).toContain('/');
    expect(added.filter((url) => url.startsWith('/assets/'))).toEqual(['/assets/index-A1.js', '/assets/index-B2.css']);
    expect(worker.self.skipWaiting).toHaveBeenCalled();
  });
});

describe('service worker cache-assets message', () => {
  it('caches the build assets the page loaded before the worker controlled it, nothing else', async () => {
    const stored = new Map<string, unknown>([['/assets/index-A1.js', {}]]);
    const cache = {
      match: vi.fn(async (url: string) => stored.get(url)),
      put: vi.fn(async (url: string, response: unknown) => { stored.set(url, response); }),
    };
    const fetched: string[] = [];
    const worker = loadWorker(vi.fn(async (url: string) => { fetched.push(url); return { ok: true }; }), { open: vi.fn(async () => cache) });
    await worker.fire('message', { data: { type: 'cache-assets', urls: ['/assets/index-A1.js', '/assets/mermaid.core-X.js', '/snapshot', '/assets/../cmd', 7] } });
    expect(fetched).toEqual(['/assets/mermaid.core-X.js']);
    expect([...stored.keys()]).toEqual(['/assets/index-A1.js', '/assets/mermaid.core-X.js']);
  });
});

// docs/mobile/phone-diagnosis.md, cause 8: a launch on a link that hangs opens the cached shell.
describe('service worker navigation', () => {
  const shell = { ok: true, from: 'cache', clone: () => shell };
  const page = { ok: true, from: 'network', clone: () => page };
  /** A navigation to `/`: what the page got, and when (fake ms). */
  const navigate = (fetchImpl: () => Promise<unknown>, cached: unknown = shell) => {
    const put = vi.fn(async () => undefined);
    const caches = { match: vi.fn(async (url: string) => (url === '/' ? cached : undefined)), open: vi.fn(async () => ({ put })) };
    const worker = loadWorker(fetchImpl as never, caches);
    const result: { response?: unknown; at?: number; kept: Promise<unknown>[] } = { kept: [] };
    const started = Date.now();
    worker.handlers.get('fetch')!({
      request: { url: 'https://desk.example.ts.net/', method: 'GET', mode: 'navigate' },
      respondWith: (promise: Promise<unknown>) => promise.then((response) => { result.response = response; result.at = Date.now() - started; }),
      waitUntil: (promise: Promise<unknown>) => result.kept.push(promise),
    });
    return { result, put };
  };
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it('serves the network page when it answers in time, and caches it', async () => {
    const { result, put } = navigate(async () => page);
    await vi.advanceTimersByTimeAsync(0);
    expect(result.response).toBe(page);
    await Promise.all(result.kept);
    expect(put).toHaveBeenCalledWith('/', page);
  });

  it('serves the cached shell after 2 s when the network hangs, and still caches a late answer', async () => {
    let answer!: (response: unknown) => void;
    const { result, put } = navigate(() => new Promise((resolve) => { answer = resolve; }));
    await vi.advanceTimersByTimeAsync(1_999);
    expect(result.response).toBeUndefined();
    await vi.advanceTimersByTimeAsync(1);
    expect(result.response).toBe(shell);
    expect(result.at).toBe(2_000);
    answer(page);
    await vi.advanceTimersByTimeAsync(0);
    await Promise.all(result.kept);
    expect(put).toHaveBeenCalledWith('/', page);
  });

  it('serves the cached shell at once when the network fails, an error when nothing is cached', async () => {
    const offline = navigate(async () => { throw new TypeError('Failed to fetch'); });
    await vi.advanceTimersByTimeAsync(0);
    expect(offline.result.response).toBe(shell);
    expect(offline.result.at).toBe(0);

    const nothing = navigate(async () => { throw new TypeError('Failed to fetch'); }, null);
    await vi.advanceTimersByTimeAsync(0);
    expect((nothing.result.response as Response).type).toBe('error');
  });

  it('waits for a slow network when no shell is cached yet', async () => {
    let answer!: (response: unknown) => void;
    const { result } = navigate(() => new Promise((resolve) => { answer = resolve; }), null);
    await vi.advanceTimersByTimeAsync(10_000);
    expect(result.response).toBeUndefined();
    answer(page);
    await vi.advanceTimersByTimeAsync(0);
    expect(result.response).toBe(page);
  });
});
