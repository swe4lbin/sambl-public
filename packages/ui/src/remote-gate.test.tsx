// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { RemoteGate, REVOKED_NOTICE } from './RemoteGate';
import { useDevice, WHOAMI_TIMEOUT_MS } from './remote';
import { UNPAIRED_EVENT } from './daemon';

let host: HTMLDivElement;
let root: Root;
const fetchMock = vi.fn();

beforeEach(() => {
  const meta = document.createElement('meta');
  meta.name = 'sambl-remote';
  document.head.append(meta);
  fetchMock.mockReset();
  fetchMock.mockImplementation(async (url: string) => (String(url).endsWith('/remote/whoami')
    ? new Response(JSON.stringify({ device_id: 'dev-1', allow_terminal_input: true }), { status: 200 })
    : new Response('{}', { status: 200 })));
  vi.stubGlobal('fetch', fetchMock);
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  document.head.querySelector('meta[name="sambl-remote"]')?.remove();
  vi.unstubAllGlobals();
});

it('pairs from the QR link, and pairs again once the token is refused', async () => {
  window.history.replaceState(null, '', '/?pair=abcd2345');
  await act(async () => root.render(<RemoteGate><div className="app-probe" /></RemoteGate>));
  expect(fetchMock.mock.calls[0][0]).toBe(`${window.location.origin}/pair`);
  expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toMatchObject({ code: 'ABCD2345' });
  // The code never stays in the address bar.
  expect(window.location.search).toBe('');
  expect(host.querySelector('.app-probe')).not.toBeNull();
  expect(useDevice.getState()).toMatchObject({ deviceId: 'dev-1', allowTerminalInput: true });

  // Revoked on the computer: the next 401 brings pairing back.
  await act(async () => { window.dispatchEvent(new Event(UNPAIRED_EVENT)); });
  expect(host.querySelector('.app-probe')).toBeNull();
  expect(host.textContent).toContain(REVOKED_NOTICE);

  const input = host.querySelector<HTMLInputElement>('input[aria-label="Pairing code"]')!;
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, 'wxyz6789');
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await act(async () => { host.querySelector('form')!.requestSubmit(); });
  expect(fetchMock).toHaveBeenCalledWith(`${window.location.origin}/pair`, expect.objectContaining({ body: expect.stringContaining('WXYZ6789') }));
  expect(host.querySelector('.app-probe')).not.toBeNull();
  expect(useDevice.getState().unpaired).toBe(false);
});

// docs/mobile/phone-diagnosis.md, cause 7: only a 401 means unpaired.
const whoami = (answer: () => Promise<Response>) => fetchMock.mockImplementation(async (url: string) => (String(url).endsWith('/remote/whoami')
  ? answer()
  : new Response('{}', { status: 200 })));
const pairingShown = () => host.querySelector('input[aria-label="Pairing code"]') !== null;
const unreachableShown = () => host.querySelector('[data-gate="unreachable"]') !== null;

it('a network failure at launch says the daemon is unreachable and retries, never asks to pair', async () => {
  vi.useFakeTimers();
  try {
    window.history.replaceState(null, '', '/');
    whoami(async () => { throw new TypeError('Load failed'); });
    await act(async () => root.render(<RemoteGate><div className="app-probe" /></RemoteGate>));
    expect(unreachableShown()).toBe(true);
    expect(pairingShown()).toBe(false);
    expect(host.textContent).toContain("Can't reach Sambl");
    expect(host.textContent).toContain('still paired');
    expect(host.textContent).toContain('Load failed');
    expect(host.textContent).toContain('Trying again in 2 s');

    // A 5xx (a daemon restarting behind tailscale serve) is no answer either; the wait doubles.
    whoami(async () => new Response('bad gateway', { status: 502 }));
    await act(async () => { await vi.advanceTimersByTimeAsync(2_000); });
    expect(unreachableShown()).toBe(true);
    expect(host.textContent).toContain('whoami 502');
    expect(host.textContent).toContain('Trying again in 4 s');

    // The daemon answers: the app, without pairing.
    whoami(async () => new Response(JSON.stringify({ device_id: 'dev-1' }), { status: 200 }));
    await act(async () => { await vi.advanceTimersByTimeAsync(4_000); });
    expect(host.querySelector('.app-probe')).not.toBeNull();
  } finally {
    vi.useRealTimers();
  }
});

it('retries at once when the phone comes back online or the page comes back', async () => {
  vi.useFakeTimers();
  try {
    window.history.replaceState(null, '', '/');
    whoami(async () => { throw new TypeError('Failed to fetch'); });
    await act(async () => root.render(<RemoteGate><div className="app-probe" /></RemoteGate>));
    await act(async () => { await vi.advanceTimersByTimeAsync(2_000 + 4_000 + 8_000); });
    expect(host.textContent).toContain('Trying again in 16 s');
    const calls = fetchMock.mock.calls.length;
    await act(async () => { window.dispatchEvent(new Event('online')); });
    expect(fetchMock.mock.calls.length).toBe(calls + 1);
    // The backoff starts over after a wake.
    expect(host.textContent).toContain('Trying again in 2 s');

    whoami(async () => new Response(JSON.stringify({ device_id: 'dev-1' }), { status: 200 }));
    await act(async () => { window.dispatchEvent(new Event('pageshow')); });
    expect(host.querySelector('.app-probe')).not.toBeNull();
  } finally {
    vi.useRealTimers();
  }
});

it('a whoami that never answers times out into the retry screen', async () => {
  vi.useFakeTimers();
  try {
    window.history.replaceState(null, '', '/');
    fetchMock.mockImplementation((_url: string, init?: RequestInit) => new Promise((_, reject) => {
      init?.signal?.addEventListener('abort', () => reject(new DOMException('aborted', 'AbortError')));
    }));
    await act(async () => root.render(<RemoteGate><div className="app-probe" /></RemoteGate>));
    expect(host.textContent).toContain('Connecting to Sambl');
    await act(async () => { await vi.advanceTimersByTimeAsync(WHOAMI_TIMEOUT_MS); });
    expect(unreachableShown()).toBe(true);
    expect(host.textContent).toContain(`no answer from Sambl in ${WHOAMI_TIMEOUT_MS / 1000} s`);
  } finally {
    vi.useRealTimers();
  }
});

it('a 401 at launch asks to pair', async () => {
  window.history.replaceState(null, '', '/');
  whoami(async () => new Response('{"error":"unauthorized"}', { status: 401 }));
  await act(async () => root.render(<RemoteGate><div className="app-probe" /></RemoteGate>));
  expect(pairingShown()).toBe(true);
  expect(unreachableShown()).toBe(false);
});
