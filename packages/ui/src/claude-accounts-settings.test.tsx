// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ClaudeAccountsSettings } from './ClaudeAccountsSettings';
import { accountMeter, demoClaudeAccounts, idFromLabel, idProblem, rowActions, stateText, switchAtChoices } from './claude-accounts-model';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_GLOBAL_SETTINGS } from './runs-model';
import { fetchSnapshot, postCmd } from './daemon';
import type { ClaudeAccountStatus, UsageSnapshot } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));
vi.mock('./PaneView', () => ({ PaneView: () => null }));

const MAIN = 'C:\\Users\\me\\.claude';
const WORK = 'C:\\Users\\me\\.claude-work';
const main: ClaudeAccountStatus = { id: 'main', label: 'Main', folder: MAIN, default: true, enabled: true, state: 'ready', email: 'me@example.test', usage_account: MAIN };
const work: ClaudeAccountStatus = { id: 'work', label: 'Work', folder: WORK, enabled: false, state: 'needs-setup', reason: 'not signed in', enable_when_ready: true, usage_account: WORK };
const usage: UsageSnapshot = {
  accounts: [{ account: MAIN, limits: { five_hour: { used_percentage: 42, resets_at: new Date(Date.now() + 3_600_000).toISOString(), observed_at: new Date().toISOString() }, seven_day: null } }],
};

let host: HTMLDivElement;
let root: Root;
const commands = () => vi.mocked(postCmd).mock.calls.map(([, command]) => command as Record<string, unknown>);
const flush = () => act(async () => { for (let i = 0; i < 5; i++) await Promise.resolve(); });
const row = (id: string) => host.querySelector<HTMLElement>(`.ca-row[data-account="${id}"]`)!;
const button = (scope: Element, name: string) => [...scope.querySelectorAll('button')].find((item) => item.textContent?.trim() === name);
const click = (element: Element | undefined) => {
  if (!element) throw new Error('missing element');
  act(() => { element.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
};
const type = (element: HTMLInputElement, value: string) => act(() => {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(element, value);
  element.dispatchEvent(new Event('input', { bubbles: true }));
});
const render = (live = true) => act(() => root.render(<ClaudeAccountsSettings live={live} demo={false} />));

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockImplementation(async () => ({}));
  vi.mocked(fetchSnapshot).mockReset().mockReturnValue(new Promise(() => {}));
  usePool.setState({
    ...usePool.getInitialState(), core: new PanePoolCore(), conn: 'live', runId: 'run-1',
    globalSettings: DEFAULT_GLOBAL_SETTINGS, claudeAccounts: [main, work], usage,
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('claude accounts model', () => {
  it('words each state', () => {
    expect(stateText(main)).toBe('ready');
    expect(stateText(work)).toBe('needs setup · not signed in · turns on once set up');
    expect(stateText({ ...work, state: 'duplicate', duplicate_of: 'main' })).toBe('duplicate of main');
    expect(stateText({ ...work, state: 'disabled' })).toBe('disabled');
  });

  it('offers setup to accounts that need it and never turns the default off', () => {
    expect(rowActions(main)).toEqual({ toggle: null, setup: false });
    expect(rowActions(work)).toEqual({ toggle: null, setup: true });
    expect(rowActions({ ...work, state: 'disabled', enable_when_ready: false })).toEqual({ toggle: 'enable', setup: false });
    expect(rowActions({ ...work, state: 'ready', enabled: true, enable_when_ready: false })).toEqual({ toggle: 'disable', setup: false });
    expect(rowActions({ ...work, state: 'duplicate', enable_when_ready: false })).toEqual({ toggle: null, setup: true });
  });

  it('matches the usage store by folder', () => {
    expect(accountMeter(main, usage, Date.now())?.windows[0].text).toMatch(/^5h 42%/);
    expect(accountMeter(work, usage, Date.now())).toBeNull();
  });

  it('makes ids as the daemon does', () => {
    expect(idFromLabel('Work (Acme)')).toBe('work-acme');
    expect(idProblem('')).toBeNull();
    expect(idProblem('main')).toMatch(/default/);
    expect(idProblem('Work')).toMatch(/lowercase/);
    expect(idProblem('work-2')).toBeNull();
  });

  it('has a demo of two ready accounts', () => {
    expect(demoClaudeAccounts().map((a) => [a.id, a.state])).toEqual([['main', 'ready'], ['work', 'ready']]);
  });
});

describe('Settings › Claude accounts', () => {
  it('lists label, folder, state, signed-in email and the meter', () => {
    render();
    expect(row('main').querySelector('.ca-label')?.textContent).toBe('Main');
    expect(row('main').querySelector('.ca-folder')?.textContent).toContain(MAIN);
    expect(row('main').textContent).toContain('default');
    expect(row('main').textContent).toContain('me@example.test');
    expect(row('main').querySelector('.um-win[data-window="five_hour"]')?.textContent).toMatch(/5h 42%/);
    expect(row('work').dataset.state).toBe('needs-setup');
    expect(row('work').querySelector('.ca-state')?.textContent).toContain('not signed in');
    expect(row('work').querySelector('.ca-meter')).toBeNull();
    // The default account is never turned off here.
    expect(button(row('main'), 'Disable')).toBeUndefined();
  });

  it('opens the setup terminal of an account that needs setup, in the selected plan', async () => {
    render();
    click(button(row('work'), 'Open setup terminal'));
    await flush();
    expect(commands()).toContainEqual({ kind: 'claude-account-setup', account_id: 'work', run_id: 'run-1' });
  });

  it('renames an account', async () => {
    render();
    click(button(row('work'), 'Rename'));
    type(row('work').querySelector<HTMLInputElement>('input[name="ca-label"]')!, 'Work (Acme)');
    click(button(row('work'), 'Save'));
    await flush();
    expect(commands()).toContainEqual({ kind: 'claude-account-edit', account_id: 'work', label: 'Work (Acme)', enabled: null });
  });

  it('turns a ready account off and on', async () => {
    usePool.setState({ claudeAccounts: [main, { ...work, state: 'ready', enabled: true, enable_when_ready: false }] });
    render();
    click(button(row('work'), 'Disable'));
    await flush();
    expect(commands()).toContainEqual({ kind: 'claude-account-edit', account_id: 'work', label: null, enabled: false });
    usePool.setState({ claudeAccounts: [main, { ...work, state: 'disabled', enabled: false, enable_when_ready: false }] });
    await flush();
    click(button(row('work'), 'Enable'));
    await flush();
    expect(commands()).toContainEqual({ kind: 'claude-account-edit', account_id: 'work', label: null, enabled: true });
  });

  it('marks an account cloud ready and back', async () => {
    usePool.setState({ claudeAccounts: [{ ...main, cloud_ready: true }, { ...work, state: 'ready', enabled: true, enable_when_ready: false }] });
    render();
    const box = (id: string) => row(id).querySelector<HTMLInputElement>('input[name="ca-cloud-ready"]')!;
    expect(box('main').checked).toBe(true);
    expect(box('work').checked).toBe(false);
    click(box('work'));
    await flush();
    expect(commands()).toContainEqual({ kind: 'claude-account-edit', account_id: 'work', label: null, enabled: null, cloud_ready: true });
    click(box('main'));
    await flush();
    expect(commands()).toContainEqual({ kind: 'claude-account-edit', account_id: 'main', label: null, enabled: null, cloud_ready: false });
  });

  it('adds an account, copying Main\'s settings unless unticked', async () => {
    render();
    const section = host.querySelector('.claude-accounts')!;
    click(button(section, 'Add account'));
    type(host.querySelector<HTMLInputElement>('input[name="ca-new-label"]')!, 'Side Project');
    expect(section.textContent).toContain('.claude-side-project');
    const copy = host.querySelector<HTMLInputElement>('input[name="ca-new-copy"]')!;
    expect(copy.checked).toBe(true);
    click(button(section, 'Add'));
    await flush();
    expect(commands()).toContainEqual({ kind: 'claude-account-add', id: null, label: 'Side Project', copy_settings: true });

    click(button(section, 'Add account'));
    type(host.querySelector<HTMLInputElement>('input[name="ca-new-id"]')!, 'main');
    expect(button(section, 'Add')?.hasAttribute('disabled')).toBe(true);
    type(host.querySelector<HTMLInputElement>('input[name="ca-new-id"]')!, 'side');
    click(host.querySelector<HTMLInputElement>('input[name="ca-new-copy"]')!);
    click(button(section, 'Add'));
    await flush();
    expect(commands()).toContainEqual({ kind: 'claude-account-add', id: 'side', label: null, copy_settings: false });
  });

  it('shows the daemon\'s refusal', async () => {
    vi.mocked(postCmd).mockImplementation(async () => { throw new Error('a Claude account \'work\' is registered already'); });
    render();
    const section = host.querySelector('.claude-accounts')!;
    click(button(section, 'Add account'));
    type(host.querySelector<HTMLInputElement>('input[name="ca-new-id"]')!, 'work');
    click(button(section, 'Add'));
    await flush();
    expect(section.querySelector('[role="alert"]')?.textContent).toContain('registered already');
  });

  it('sets where work switches accounts, 97 % unless set', async () => {
    expect(switchAtChoices(97)).toContain(97);
    expect(switchAtChoices(93)).toEqual([75, 80, 85, 90, 93, 95, 97, 98, 99, 100]);
    render();
    const field = host.querySelector<HTMLElement>('.ca-switch-field')!;
    const [fiveHour, weekly] = [...field.querySelectorAll<HTMLSelectElement>('select')];
    expect(fiveHour.value).toBe('97');
    expect(weekly.value).toBe('97');
    expect(fiveHour.selectedOptions[0].textContent).toBe('97% (default)');
    act(() => {
      fiveHour.value = '90';
      fiveHour.dispatchEvent(new Event('change', { bubbles: true }));
    });
    await flush();
    expect(commands().at(-1)).toEqual({ kind: 'settings-set', settings: { ...DEFAULT_GLOBAL_SETTINGS, claude_switch_at_five_hour_pct: 90 } });
    act(() => usePool.setState({ globalSettings: { ...DEFAULT_GLOBAL_SETTINGS, claude_switch_at_seven_day_pct: 99 } }));
    act(() => {
      weekly.value = '97';
      weekly.dispatchEvent(new Event('change', { bubbles: true }));
    });
    await flush();
    expect(commands().at(-1)).toEqual({ kind: 'settings-set', settings: { ...DEFAULT_GLOBAL_SETTINGS, claude_switch_at_seven_day_pct: null } });
  });

  it('changes nothing while disconnected', () => {
    usePool.setState({ conn: 'offline' as never });
    render(false);
    expect(button(row('work'), 'Open setup terminal')?.hasAttribute('disabled')).toBe(true);
    expect(button(host.querySelector('.claude-accounts')!, 'Add account')?.hasAttribute('disabled')).toBe(true);
  });
});
