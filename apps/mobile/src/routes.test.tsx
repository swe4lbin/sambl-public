// The app's routes end to end in Jest: pairing leads to the tabs, a 401 leads back to pairing.
import { act, cleanup, fireEvent, renderRouter, screen, waitFor } from 'expo-router/testing-library';

import { syncManager } from '@/sync';
import { fakeFetch, json } from '@/test-utils';

const reads: Record<string, unknown> = {
  inbox: { briefs: [], attention: [], cursor: 1 },
  conversations: { conversations: [], cursor: 1 },
  plans: { plans: [], cursor: 1 },
  agents: { agents: [], cursor: 1 },
};

const HELLO = 'event: hello\ndata: {"cursor":1,"head":1,"heartbeat_secs":15,"app_api_version":1}\n\n';

afterAll(() => syncManager.stop());

it('pairs, shows the empty tabs, and goes back to pairing when the home refuses the token', async () => {
  let refused = false;
  let closeStream = () => {};
  const fetch = fakeFetch({
    'GET /remote/whoami': (call) => (call.headers.authorization && !refused ? json(200, { device_id: 'device-1', allow_terminal_input: false }) : json(401, { error: 'this device is not paired' })),
    'POST /pair': () => json(200, { device_id: 'device-1', token: 'sd_test' }),
    ...Object.fromEntries(Object.entries(reads).map(([name, body]) => [`GET /app/${name}`, () => (refused ? json(401, { error: 'this device is not paired' }) : json(200, body))])),
    // The stream says hello and stays open.
    'GET /stream?slim=1&heartbeat=15': () =>
      refused
        ? json(401, { error: 'this device is not paired' })
        : new Response(new ReadableStream({ start: (c) => { c.enqueue(new TextEncoder().encode(HELLO)); closeStream = () => c.close(); } }), { status: 200 }),
  });
  globalThis.fetch = fetch as unknown as typeof globalThis.fetch;

  await renderRouter('./app', { initialUrl: '/' });
  expect(await screen.findByText('Pair with a computer')).toBeTruthy();

  await fireEvent.changeText(screen.getByTestId('pair-link'), 'https://desk.example.ts.net/?pair=ABCD2345');
  expect(screen.getByTestId('pair-address').props.value).toBe('https://desk.example.ts.net');
  await fireEvent.press(screen.getByTestId('pair-submit'));

  expect(await screen.findByText('Nothing needs you')).toBeTruthy();
  expect(screen.getByTestId('screen-inbox')).toBeTruthy();
  for (const tab of ['Chat', 'Plans', 'Agents']) expect(screen.getAllByText(tab).length).toBeGreaterThan(0);
  expect(fetch.calls.find((c) => c.url.endsWith('/app/inbox'))?.headers.authorization).toBe('Bearer sd_test');
  await waitFor(() => expect(syncManager.all()[0]?.getState().status).toBe('live'));
  expect(fetch.calls.find((c) => c.url.includes('/stream?'))?.headers['last-event-id']).toBe('1');

  // The computer revokes the phone: the next connect gets a 401 and that home goes back to pairing.
  refused = true;
  // A revoked device's open stream ends; the reconnect gets the 401.
  closeStream();
  // The reconnect backs off 1 s (renderRouter runs on Jest's fake timers).
  await act(() => jest.advanceTimersByTimeAsync(1_500));
  await cleanup();
  await renderRouter('./app', { initialUrl: '/' });
  await waitFor(() => expect(screen.getByText('Desk unpaired this phone')).toBeTruthy());
  expect(screen.getByText('Pair Desk again')).toBeTruthy();
});
