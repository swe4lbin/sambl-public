// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { CheckHostSettings, WorkspaceCheckHostSettings, shortKey, sizeLabel, wholeNumber } from './CheckHostSettings';
import { SettingsModal } from './SettingsModal';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS } from './runs-model';
import { fetchSnapshot, postCmd } from './daemon';
import type { CheckHost } from './wire/snapshot';
import type { CheckHostProbe } from './wire/check_host_probe';
import type { CheckHostKey } from './wire/check_host_key';
import type { CheckHostPower } from './wire/check_host_power';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));
vi.mock('./PaneView', () => ({ PaneView: () => null }));
vi.mock('./branch-model', async (original) => ({
  ...(await original<typeof import('./branch-model')>()),
  useRepoBranches: () => ({ status: 'ready', listing: { root: 'C:/booking', workspace_id: WS, repos: [] } }),
}));

const WS = 'root:c:/booking';
const HOST_KEY = 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl';
const saved: CheckHost = {
  destination: 'sambl@51.15.1.2', base_dir: '/srv/sambl', port: 2222, slots: 2, memory_limit_mb: null,
  host_key: null, enabled: true,
};
/** The machine's check host in the store. */
const setHost = (checkHost: CheckHost | null) => usePool.setState({ globalSettings: { ...DEFAULT_GLOBAL_SETTINGS, check_host: checkHost } });
const noKey: CheckHostKey = { identity_file: 'C:/Users/me/AppData/Local/Sambl/check-hosts/abc/id_ed25519' };
const withKey: CheckHostKey = {
  ...noKey, generated: true, public_key: 'ssh-ed25519 AAAAPUBLIC sambl-checks@pc',
  authorized_keys_line: 'restrict ssh-ed25519 AAAAPUBLIC sambl-checks@pc',
};

let host: HTMLDivElement;
let root: Root;
let replies: Record<string, unknown>;
const commands = () => vi.mocked(postCmd).mock.calls.map(([, command]) => command as Record<string, unknown>);
const sent = (kind: string) => commands().filter((command) => command.kind === kind);
const flush = () => act(async () => { for (let i = 0; i < 5; i++) await Promise.resolve(); });
const group = () => host.querySelector<HTMLElement>('.check-host')!;
const button = (name: string) => [...group().querySelectorAll('button')].find((item) => item.textContent?.trim() === name);
const input = (name: string) => group().querySelector<HTMLInputElement | HTMLTextAreaElement>(`[name="${name}"]`)!;
const type = (element: HTMLInputElement | HTMLTextAreaElement, value: string) => act(() => {
  const proto = element instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  Object.getOwnPropertyDescriptor(proto, 'value')!.set!.call(element, value);
  element.dispatchEvent(new Event('input', { bubbles: true }));
});
const click = (element: Element | undefined) => {
  if (!element) throw new Error('missing element');
  act(() => { element.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
};

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  replies = { 'check-host-key': { result: noKey } };
  vi.mocked(postCmd).mockReset().mockImplementation(async (_base, params) => replies[(params as { kind: string }).kind] ?? {});
  vi.mocked(fetchSnapshot).mockReset().mockReturnValue(new Promise(() => {}));
  usePool.setState({
    ...usePool.getInitialState(), core: new PanePoolCore(), conn: 'live', runId: 'run-1', view: 'orch',
    runs: [{ id: 'run-1', title: 'Fixes', root: 'C:/booking', attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS }],
    globalSettings: DEFAULT_GLOBAL_SETTINGS,
    workspaceCheckHosts: {},
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('check host helpers', () => {
  it('reads whole numbers, sizes and short keys', () => {
    expect(wholeNumber('', 1)).toBeNull();
    expect(wholeNumber(' 22 ', 1, 65535)).toBe(22);
    expect(wholeNumber('0', 1)).toBeUndefined();
    expect(wholeNumber('70000', 1, 65535)).toBeUndefined();
    expect(wholeNumber('1.5', 0)).toBeUndefined();
    expect(sizeLabel(512)).toBe('512 MiB');
    expect(sizeLabel(16384)).toBe('16 GiB');
    expect(sizeLabel(1536)).toBe('1.5 GiB');
    expect(shortKey(HOST_KEY)).toBe('ssh-ed25519 AAAAC3NzaC1l…h2l9GKJl');
  });
});

describe('CheckHostSettings', () => {
  it('is part of the global Settings, and the workspace section shows on, off or override', () => {
    usePool.setState({ settingsOpen: true });
    act(() => root.render(<SettingsModal />));
    const groups = [...host.querySelectorAll<HTMLElement>('.check-host')];
    expect(groups.map((item) => item.classList.contains('workspace-check-host'))).toEqual([false, true]);
    expect(groups[0].textContent).toContain('Remote check host');
    expect(groups[0].querySelector('[name="destination"]')).not.toBeNull();
    expect(groups[0].querySelector('[name="local_commands"]')).toBeNull();
    // Nothing is saved: no key to read, no probe.
    expect(button('Test connection')).toBeUndefined();
    expect(button('Remove')).toBeUndefined();
    expect(sent('check-host-key')).toEqual([]);
    expect(groups[1].textContent).toContain('This machine has no check host');
    expect(groups[1].querySelector('[role="switch"]')).toBeNull();
  });

  it('sets a new host from the form', async () => {
    act(() => root.render(<CheckHostSettings live />));
    expect(button('Save')!.disabled).toBe(true);
    type(input('destination') as HTMLInputElement, ' sambl@203.0.113.7 ');
    type(input('base_dir') as HTMLInputElement, '/srv/sambl');
    type(input('slots') as HTMLInputElement, '0');
    expect(group().textContent).toContain('Slots is a number, at least 1.');
    expect(button('Save')!.disabled).toBe(true);
    type(input('slots') as HTMLInputElement, '3');
    type(input('memory_limit_mb') as HTMLInputElement, '12288');
    click(button('Save'));
    expect(sent('set-check-host')).toEqual([{
      kind: 'set-check-host',
      host: {
        destination: 'sambl@203.0.113.7', base_dir: '/srv/sambl', port: null, slots: 3, memory_limit_mb: 12288,
        host_key: null, enabled: true,
      },
    }]);
    await flush();
    expect(group().textContent).toContain('Saved');
  });

  it('shows the saved host, saves edits, turns it off and removes it', async () => {
    setHost({ ...saved, host_key: HOST_KEY, boot_wait_secs: 120 });
    act(() => root.render(<CheckHostSettings live />));
    expect(input('destination').value).toBe('sambl@51.15.1.2');
    expect(input('base_dir').value).toBe('/srv/sambl');
    expect(input('port').value).toBe('2222');
    expect(input('slots').value).toBe('2');
    expect(input('memory_limit_mb').value).toBe('');
    expect(group().querySelector('.check-host-pinned')?.textContent).toBe('Host key: pinned · ssh-ed25519 AAAAC3NzaC1l…h2l9GKJl');
    expect(group().querySelector('[role="switch"]')?.getAttribute('aria-checked')).toBe('true');
    expect(button('Save')!.disabled).toBe(true);

    // The same box keeps its pinned key and the fields this form does not show.
    type(input('memory_limit_mb') as HTMLInputElement, '0');
    click(button('Save'));
    expect(sent('set-check-host').at(-1)).toEqual({
      kind: 'set-check-host',
      host: { ...saved, host_key: HOST_KEY, boot_wait_secs: 120, memory_limit_mb: 0 },
    });
    await flush();

    // Another address is another box: its pin goes.
    type(input('destination') as HTMLInputElement, 'sambl@51.15.9.9');
    expect(group().textContent).toContain('A new address or port drops the pinned key.');
    click(button('Save'));
    expect((sent('set-check-host').at(-1)!.host as CheckHost).host_key).toBeNull();
    await flush();

    click(group().querySelector('[role="switch"]')!);
    expect(sent('set-check-host').at(-1)).toEqual({
      kind: 'set-check-host', host: { ...saved, host_key: HOST_KEY, boot_wait_secs: 120, enabled: false },
    });
    await flush();

    click(button('Remove'));
    expect(sent('set-check-host').at(-1)).toEqual({ kind: 'set-check-host', host: null });
  });

  it('sets what checks do while the host is down', async () => {
    setHost(saved);
    act(() => root.render(<CheckHostSettings live />));
    const fallback = group().querySelector<HTMLSelectElement>('select[name="fallback"]')!;
    expect(fallback.value).toBe('local');
    expect(group().querySelector('select[name="local_up_to"]')).toBeNull();
    expect(group().textContent).toContain('While the host cannot be used, its commands run on this PC');
    const choose = (select: HTMLSelectElement, value: string) => act(() => {
      select.value = value;
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });
    choose(fallback, 'wait');
    expect(sent('set-check-host').at(-1)).toEqual({ kind: 'set-check-host', host: { ...saved, fallback: 'wait' } });
    await flush();

    // Saved as wait: the level that still runs here shows, hotfix by default.
    act(() => setHost({ ...saved, fallback: 'wait' }));
    const upTo = group().querySelector<HTMLSelectElement>('select[name="local_up_to"]')!;
    expect(upTo.value).toBe('hotfix');
    expect(group().textContent).toContain('Checks up to Hotfix, --where local ones and Windows-only commands still run on this PC');
    choose(upTo, 'affected');
    expect(sent('set-check-host').at(-1)).toEqual({
      kind: 'set-check-host', host: { ...saved, fallback: 'wait', local_up_to: 'affected' },
    });
  });

  it('uses no workspace', async () => {
    setHost(saved);
    act(() => root.render(<CheckHostSettings live />));
    await flush();
    expect(commands().some((command) => 'workspace_id' in command)).toBe(false);
  });

  it('tests the connection, shows the offered fingerprint and pins it', async () => {
    setHost(saved);
    const fingerprint = 'SHA256:nThbg6kXUpJWGl7E1IGOCspRomTxdCARLviKw6E5SY8';
    const probe: CheckHostProbe = {
      host_id: 'a1b2c3d4e5f6', destination: saved.destination, identity_file: noKey.identity_file,
      reachable: true, ok: false, problem: 'The host key is not pinned yet: compare the fingerprint and pin it.',
      offered_key: HOST_KEY, offered_fingerprint: fingerprint, git: 'git version 2.43.0', systemd: true,
      memory_mb: 16384, disk_free_mb: 81920,
    };
    let answer!: (value: unknown) => void;
    replies['check-host-test'] = new Promise((resolve) => { answer = resolve; });
    act(() => root.render(<CheckHostSettings live />));
    await flush();
    expect(group().querySelector('.check-host-unpinned')?.textContent).toContain('not pinned yet');

    click(button('Test connection'));
    expect(sent('check-host-test')).toEqual([{ kind: 'check-host-test' }]);
    expect(button('Testing…')!.disabled).toBe(true);
    expect(group().textContent).toContain('This can take up to 30 s.');
    await act(async () => { answer({ result: probe }); });
    await flush();

    expect(group().querySelector('.check-host-problem')?.textContent).toBe(probe.problem);
    expect([...group().querySelectorAll('.check-host-facts li')].map((li) => li.textContent)).toEqual([
      'Git: git version 2.43.0', 'Memory caps (systemd): yes', 'Memory: 16 GiB', 'Free disk: 80 GiB',
    ]);
    expect(group().querySelector('.check-host-fingerprint')?.textContent).toBe(fingerprint);
    expect(group().textContent).toContain("Compare it with the fingerprint your provider's console shows");

    replies['check-host-test'] = { result: { ...probe, ok: true, problem: null, pinned: true, offered_key: null, offered_fingerprint: null } };
    click(button('Pin this key'));
    expect(sent('check-host-test').at(-1)).toEqual({ kind: 'check-host-test', pin_fingerprint: fingerprint });
    await flush();
    expect(group().querySelector('.check-host-ok')?.textContent).toBe('Key pinned. Checks can run there now.');
    expect(button('Pin this key')).toBeUndefined();
  });

  it('says a Mac has a soft memory cap, a case-insensitive base folder and what it lacks', async () => {
    setHost(saved);
    replies['check-host-test'] = {
      result: {
        host_id: 'a1b2c3d4e5f6', destination: saved.destination, identity_file: noKey.identity_file,
        reachable: true, ok: false, problem: 'sambl@mac (macOS) lacks git (brew install git, or xcode-select --install)',
        systemd: false, os: 'darwin', case_sensitive: false, missing: ['git (brew install git, or xcode-select --install)'],
        memory_mb: 16384,
      } satisfies CheckHostProbe,
    };
    act(() => root.render(<CheckHostSettings live />));
    await flush();
    click(button('Test connection'));
    await flush();
    expect([...group().querySelectorAll('.check-host-facts li')].map((li) => li.textContent)).toEqual([
      'Git: not found',
      "Host: macOS. Memory caps: soft (the RSS of each command's process group, sampled each second; swap stays on)",
      'Base folder: case-insensitive volume. Checks miss file-name case errors Linux catches; use a case-sensitive APFS volume.',
      'Missing: git (brew install git, or xcode-select --install)',
      'Memory: 16 GiB',
    ]);
  });

  it('shows the login key to copy, and makes one when there is none', async () => {
    setHost(saved);
    act(() => root.render(<CheckHostSettings live />));
    await flush();
    expect(sent('check-host-key')).toEqual([{ kind: 'check-host-key' }]);
    expect(group().textContent).toContain(`No login key yet (${noKey.identity_file}).`);

    replies['check-host-key'] = { result: withKey };
    click(button('Make a key'));
    expect(sent('check-host-key').at(-1)).toEqual({ kind: 'check-host-key', generate: true });
    await flush();
    expect(group().querySelector('.check-host-key-line')?.textContent).toBe('restrict ssh-ed25519 AAAAPUBLIC sambl-checks@pc');
    expect(button('Make a key')).toBeUndefined();

    const writeText = vi.fn(async () => {});
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    click(button('Copy'));
    await flush();
    expect(writeText).toHaveBeenCalledWith('restrict ssh-ed25519 AAAAPUBLIC sambl-checks@pc');
    expect(group().querySelector('.check-host-key .ps-saved')?.textContent).toBe('Copied');
  });

  it('shows a refused save', async () => {
    vi.mocked(postCmd).mockImplementation(async (_base, params) => {
      if ((params as { kind: string }).kind === 'set-check-host') throw new Error('the base folder must be an absolute POSIX path');
      return {};
    });
    act(() => root.render(<CheckHostSettings live />));
    type(input('destination') as HTMLInputElement, 'sambl@203.0.113.7');
    type(input('base_dir') as HTMLInputElement, 'srv');
    click(button('Save'));
    await flush();
    expect(group().querySelector('.settings-error')?.textContent).toBe('Not applied: the base folder must be an absolute POSIX path');
  });
});

describe('CheckHostSettings power', () => {
  const scaleway = { provider: { kind: 'scaleway' as const, zone: 'nl-ams-1', server_id: '00000000-1111-4222-8333-444444444444' }, power_on: 'auto' as const };
  const powerOf = (extra: Partial<CheckHostPower>): CheckHostPower => ({
    host_id: 'a1b2c3d4e5f6', destination: saved.destination,
    provider: 'Scaleway server 00000000-1111-4222-8333-444444444444 in nl-ams-1',
    token_set: true, token_file: 'C:/Users/me/AppData/Roaming/sambl/check-hosts/scaleway-token', ...extra,
  });
  const badge = () => group().querySelector<HTMLElement>('.check-host-power-badge');
  const select = (name: string, value: string) => act(() => {
    const element = group().querySelector<HTMLSelectElement>(`select[name="${name}"]`)!;
    Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')!.set!.call(element, value);
    element.dispatchEvent(new Event('change', { bubbles: true }));
  });

  it('shows the state the daemon reports, with its detail', async () => {
    setHost({ ...saved, power: scaleway });
    const cases: [CheckHostPower['state'], string][] = [
      ['off', 'Off'], ['starting', 'Starting'], ['up', 'Up'], ['stopping', 'Stopping'], ['error', 'Error'], [null, 'Unknown'],
    ];
    for (const [state, label] of cases) {
      replies['check-host-power'] = { result: powerOf({ state }) };
      act(() => root.render(<CheckHostSettings key={String(state)} live />));
      await flush();
      expect(badge()?.textContent).toBe(label);
      expect(badge()?.dataset.state).toBe(state ?? 'unknown');
    }
    expect(sent('check-host-power').every((command) => command.action === 'status')).toBe(true);

    replies['check-host-power'] = { result: powerOf({ state: 'error', detail: 'Scaleway answered 403: permission denied' }) };
    act(() => root.render(<CheckHostSettings key="error-detail" live />));
    await flush();
    expect(group().querySelector('.check-host-power-detail[role="alert"]')?.textContent).toBe('Scaleway answered 403: permission denied');

    replies['check-host-power'] = { result: powerOf({ state: 'up', kept_on_by: 'plan run-3 is running' }) };
    act(() => root.render(<CheckHostSettings key="kept" live />));
    await flush();
    expect(group().textContent).toContain('Kept on: plan run-3 is running');
    expect(group().textContent).toContain('API token: set (C:/Users/me/AppData/Roaming/sambl/check-hosts/scaleway-token).');
  });

  it('powers the box on and off now', async () => {
    setHost({ ...saved, power: scaleway });
    replies['check-host-power'] = { result: powerOf({ state: 'off' }) };
    act(() => root.render(<CheckHostSettings live />));
    await flush();
    expect(badge()?.textContent).toBe('Off');
    replies['check-host-power'] = { result: powerOf({ state: 'starting' }) };
    click(button('Power on'));
    expect(sent('check-host-power').at(-1)).toEqual({ kind: 'check-host-power', action: 'on' });
    await flush();
    expect(badge()?.textContent).toBe('Starting');
    replies['check-host-power'] = { result: powerOf({ state: 'stopping' }) };
    click(button('Power off'));
    expect(sent('check-host-power').at(-1)).toEqual({ kind: 'check-host-power', action: 'off' });
    await flush();
    expect(badge()?.textContent).toBe('Stopping');
  });

  it('says how to set a missing API token, without taking it', async () => {
    setHost({ ...saved, power: scaleway });
    replies['check-host-power'] = { result: powerOf({ state: null, token_set: false, token_file: null }) };
    act(() => root.render(<CheckHostSettings live />));
    await flush();
    const line = group().querySelector('.check-host-token')?.textContent ?? '';
    expect(line).toContain('API token: not set.');
    expect(line).toContain('sambl check-host power --token-file <file>');
    expect(group().querySelector('input[type="password"], input[name*="token"]')).toBeNull();
  });

  it('saves Scaleway power settings, Auto by default, and removes them', async () => {
    setHost(saved);
    act(() => root.render(<CheckHostSettings live />));
    await flush();
    expect(group().textContent).toContain('No power control');
    expect(badge()).toBeNull();
    const savePower = () => button('Save power');
    expect(savePower()!.disabled).toBe(true);
    select('power_provider', 'scaleway');
    expect(savePower()!.disabled).toBe(true);
    expect(group().textContent).toContain('Scaleway needs the zone and the server ID.');
    type(input('power_zone') as HTMLInputElement, ' nl-ams-1 ');
    type(input('power_server_id') as HTMLInputElement, '00000000-1111-4222-8333-444444444444');
    expect(group().querySelector<HTMLSelectElement>('select[name="power_on"]')!.value).toBe('auto');
    expect(group().textContent).toContain('Sambl powers it on when a stage starts or a check needs it.');
    click(savePower());
    expect(sent('set-check-host').at(-1)).toEqual({
      kind: 'set-check-host',
      host: { ...saved, power: { ...scaleway, idle_minutes: null } },
    });
    await flush();

    setHost({ ...saved, power: scaleway });
    await flush();
    select('power_on', 'ask');
    expect(group().textContent).toContain('Each power-on waits for your approval.');
    type(input('power_idle_minutes') as HTMLInputElement, '0');
    click(savePower());
    expect(sent('set-check-host').at(-1)).toEqual({
      kind: 'set-check-host',
      host: { ...saved, power: { ...scaleway, power_on: 'ask', idle_minutes: 0 } },
    });
    await flush();

    select('power_provider', 'none');
    click(savePower());
    expect(sent('set-check-host').at(-1)).toEqual({
      kind: 'set-check-host', host: { ...saved, power: null },
    });
  });
});

describe('WorkspaceCheckHostSettings', () => {
  const own = () => usePool.getState().workspaceCheckHosts[WS];

  it('says on, and turns the host off and on for the workspace', async () => {
    setHost(saved);
    act(() => root.render(<WorkspaceCheckHostSettings workspaceId={WS} live />));
    expect(group().dataset.mode).toBe('on');
    expect(group().querySelector('.check-host-mode')?.textContent).toBe('On: checks run on sambl@51.15.1.2.');
    expect(group().querySelector('[role="switch"]')?.getAttribute('aria-checked')).toBe('true');
    click(group().querySelector('[role="switch"]')!);
    expect(sent('workspace-set-check-host')).toEqual([{
      kind: 'workspace-set-check-host', workspace_id: WS, host: { enabled: false, local_commands: [], setup_commands: [] },
    }]);
    await flush();

    usePool.setState({ workspaceCheckHosts: { [WS]: { enabled: false } } });
    await flush();
    expect(group().dataset.mode).toBe('off');
    expect(group().querySelector('.check-host-mode')?.textContent).toBe('Off: every check of this workspace runs on this PC.');
    expect(group().querySelector('[name="local_commands"]')).toBeNull();
    // On again with nothing of its own: the override goes.
    click(group().querySelector('[role="switch"]')!);
    expect(sent('workspace-set-check-host').at(-1)).toEqual({ kind: 'workspace-set-check-host', workspace_id: WS, host: null });
  });

  it('keeps commands here as an override', async () => {
    setHost(saved);
    act(() => root.render(<WorkspaceCheckHostSettings workspaceId={WS} live />));
    expect(button('Save')!.disabled).toBe(true);
    type(input('local_commands'), 'node scripts/verify-*-e2e.mjs\n\n  cmd /C build.cmd  \n');
    click(button('Save'));
    expect(sent('workspace-set-check-host')).toEqual([{
      kind: 'workspace-set-check-host', workspace_id: WS,
      host: { enabled: true, local_commands: ['node scripts/verify-*-e2e.mjs', 'cmd /C build.cmd'], setup_commands: [] },
    }]);
    await flush();
    expect(group().textContent).toContain('Saved');

    usePool.setState({ workspaceCheckHosts: { [WS]: { enabled: true, local_commands: ['cmd /C build.cmd'], setup_commands: [{ repo: '', command: 'npm ci --legacy-peer-deps' }] } } });
    await flush();
    expect(group().dataset.mode).toBe('override');
    expect(input('local_commands').value).toBe('cmd /C build.cmd');
    expect(group().querySelector('.check-host-setups')?.textContent).toBe('Setup on the box: (root): npm ci --legacy-peer-deps');
    expect(own()?.local_commands).toEqual(['cmd /C build.cmd']);
  });

  it('says when the machine has no host or turned it off', () => {
    act(() => root.render(<WorkspaceCheckHostSettings workspaceId={WS} live />));
    expect(group().querySelector('.check-host-mode')?.textContent).toContain('This machine has no check host');
    expect(group().querySelector('[role="switch"]')).toBeNull();
    setHost({ ...saved, enabled: false });
    act(() => root.render(<WorkspaceCheckHostSettings key="off" workspaceId={WS} live />));
    expect(group().querySelector('.check-host-mode')?.textContent).toBe('The check host sambl@51.15.1.2 is off: every check runs on this PC.');
  });
});
