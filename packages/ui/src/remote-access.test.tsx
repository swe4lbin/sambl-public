// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { RemoteAccessSection, UNREACHABLE_PAIRING } from './RemoteAccess';
import type { RemoteStatusInfo, TailscaleReport } from './remote';

let host: HTMLDivElement;
let root: Root;
let status: RemoteStatusInfo;
let report: TailscaleReport;
let setupReport: TailscaleReport;
const calls: { kind: string; replace?: boolean }[] = [];

const ready: TailscaleReport['tailscale'] = {
  cli: 'C:/Program Files/Tailscale/tailscale.exe', backend_state: 'Running', logged_in: true, running: true,
  dns_name: 'desk.tail1234.ts.net', magic_dns: true, https_certs: true, serve_matches: true, issues: [],
};

beforeEach(() => {
  calls.length = 0;
  status = {
    settings: { enabled: true, listen: '127.0.0.1:4500', public_url: '' },
    listening: '127.0.0.1:4500',
    devices: [],
    pair_problem: 'Your phone can\'t reach this address. There is no public address for your phone to open. Set up Tailscale first.',
  };
  report = { tailscale: { ...ready, serve_matches: false }, reachable: false, summary: 'Your phone can\'t reach this computer.' };
  setupReport = report;
  vi.stubGlobal('fetch', vi.fn(async (_url: string, init: RequestInit) => {
    const params = JSON.parse(String(init.body)).params as { kind: string; replace?: boolean };
    calls.push(params);
    const result = params.kind === 'remote-status' ? status
      : params.kind === 'remote-tailscale' ? report
        : params.kind === 'remote-setup-tailscale' ? setupReport
          : params.kind === 'remote-pair-start' ? { code: 'ABCD2345', url: 'https://desk.tail1234.ts.net/?pair=ABCD2345', expires_at: String(Date.now() + 60_000) }
            : params.kind === 'remote-check' ? { url: 'https://desk.tail1234.ts.net/remote/whoami', ok: true, status: 401, message: 'reaches Sambl' }
              : {};
    return new Response(JSON.stringify({ jsonrpc: '2.0', id: 1, result }), { status: 200 });
  }));
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
});

const button = (label: string) => [...host.querySelectorAll('button')].find((b) => b.textContent === label);
const flush = () => act(async () => { for (let i = 0; i < 5; i += 1) await Promise.resolve(); await new Promise((r) => setTimeout(r, 0)); });

async function openSection() {
  await act(async () => root.render(<RemoteAccessSection live />));
  await act(async () => button('Set up phone access')!.click());
  await flush();
}

it('shows no pairing QR code for an address the phone cannot reach, but the setup button', async () => {
  await openSection();
  expect(host.textContent).toContain(UNREACHABLE_PAIRING);
  expect(button('Pair a phone')).toBeUndefined();
  expect(host.querySelector('.pairing-qr')).toBeNull();
  expect(host.textContent).toContain('Your phone can\'t reach this computer.');
  expect(button('Check'), 'nothing to check without a public URL').toBeUndefined();
});

it('lists what Tailscale is missing with each fix, and replaces a serve config only when asked', async () => {
  setupReport = {
    tailscale: { ...ready, serve: 'https:443 serves / -> http://127.0.0.1:3000', serve_matches: false },
    reachable: false, summary: 'x', conflict: 'https:443 serves / -> http://127.0.0.1:3000', error: 'port 443 is taken',
  };
  await openSection();
  await act(async () => button('Set up with Tailscale')!.click());
  await flush();
  expect(calls.find((c) => c.kind === 'remote-setup-tailscale')).toMatchObject({ replace: false });
  expect(host.textContent).toContain('already uses port 443: https:443 serves / -> http://127.0.0.1:3000');
  await act(async () => button('Replace it')!.click());
  await flush();
  expect(calls.filter((c) => c.kind === 'remote-setup-tailscale').at(-1)).toMatchObject({ replace: true });

  setupReport = {
    tailscale: { ...ready, issues: [{ code: 'serve-not-enabled', problem: 'Serve is off for your tailnet.', fix: 'Enable it.', link: 'https://login.tailscale.com/f/serve?node=n1' }] },
    reachable: false, summary: 'x', error: 'tailscale serve failed; see its output',
    ran: [
      { command: 'tailscale status --json', code: 0, output: '{}' },
      { command: 'tailscale serve --bg --https=443 http://127.0.0.1:4500', code: 1, output: 'Serve is not enabled on your tailnet.' },
    ],
  };
  await act(async () => button('Set up with Tailscale')!.click());
  await flush();
  expect(host.textContent).toContain('Serve is off for your tailnet.');
  expect(host.querySelector('a[href="https://login.tailscale.com/f/serve?node=n1"]')).not.toBeNull();
  const output = [...host.querySelectorAll('.tailscale-output')].map((pre) => pre.textContent);
  expect(output).toEqual(['$ tailscale serve --bg --https=443 http://127.0.0.1:4500\nServe is not enabled on your tailnet.']);
});

it('pairs and checks once the public address is the ts.net name', async () => {
  status = { ...status, settings: { ...status.settings, public_url: 'https://desk.tail1234.ts.net' }, pair_problem: null };
  report = { tailscale: ready, reachable: true, summary: 'Reachable from your phone on any network via https://desk.tail1234.ts.net' };
  await openSection();
  expect(host.textContent).toContain('Reachable from your phone on any network via https://desk.tail1234.ts.net');
  expect(host.textContent).not.toContain(UNREACHABLE_PAIRING);
  await act(async () => button('Check')!.click());
  await flush();
  expect(host.textContent).toContain('reaches Sambl');
  await act(async () => button('Pair a phone')!.click());
  await flush();
  expect(host.querySelector('.pairing-qr')).not.toBeNull();
});
