// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SettingsModal } from './SettingsModal';
import { StepPanel } from './StepPanel';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS } from './runs-model';
import { fetchSnapshot, postCmd } from './daemon';
import { durationLabel, setupStatusLabel, timeoutSecsFromMinutes } from './setup-model';
import type { AttemptSetup, StageAttempt } from './wire/snapshot';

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
  useRepoBranches: () => ({
    status: 'ready',
    listing: {
      root: 'C:/booking',
      workspace_id: 'root:c:/booking',
      repos: [
        { repo: 'acme-web', path: 'C:/booking/acme-web', detached: false, branches: [], setup_suggestion: 'npm ci --prefer-offline' },
        { repo: 'tools', path: 'C:/booking/tools', detached: false, branches: [] },
      ],
    },
  }),
}));

let host: HTMLDivElement;
let root: Root;
// The settings modal's scratch section lists scratch folders on open (read-only): not a change.
const commands = () => vi.mocked(postCmd).mock.calls.map(([, command]) => command as Record<string, unknown>).filter((command) => command.kind !== 'scratch-list');
const flush = () => act(async () => { await Promise.resolve(); await Promise.resolve(); });

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  vi.mocked(fetchSnapshot).mockReset().mockReturnValue(new Promise(() => {}));
  usePool.setState({
    ...usePool.getInitialState(), core: new PanePoolCore(), conn: 'live', runId: 'run-1', view: 'orch',
    settingsOpen: true,
    runs: [{ id: 'run-1', title: 'Fixes', root: 'C:/booking', attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS }],
    globalSettings: DEFAULT_GLOBAL_SETTINGS,
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

const field = (repo: string) => host.querySelector<HTMLFormElement>(`form[data-setup-repo="${repo}"]`)!;
const input = (repo: string) => field(repo).querySelector<HTMLInputElement>('input:not(.setup-timeout)')!;
const timeout = (repo: string) => field(repo).querySelector<HTMLInputElement>('input.setup-timeout')!;
const button = (scope: Element, name: string) => [...scope.querySelectorAll('button')].find((item) => item.textContent?.trim() === name);
const type = (element: HTMLInputElement, value: string) => act(() => {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(element, value);
  element.dispatchEvent(new Event('input', { bubbles: true }));
});

describe('worktree setup command in workspace settings', () => {
  it('suggests a command from the lockfile but runs nothing until it is saved', async () => {
    act(() => root.render(<SettingsModal />));
    expect(field('acme-web').textContent).toContain('Worktree setup command · acme-web');
    expect(field('acme-web').textContent).toContain('Not set: workers start without installed dependencies');
    expect(input('acme-web').placeholder).toBe('Suggested: npm ci --prefer-offline');
    expect(button(field('tools'), 'Use npm ci --prefer-offline')).toBeUndefined();
    expect(commands()).toEqual([]);

    act(() => button(field('acme-web'), 'Use npm ci --prefer-offline')!.click());
    expect(input('acme-web').value).toBe('npm ci --prefer-offline');
    type(timeout('acme-web'), '10');
    act(() => button(field('acme-web'), 'Save')!.click());
    expect(commands().at(-1)).toEqual({
      kind: 'workspace-set-setup-command', workspace_id: 'root:c:/booking', repo: 'acme-web',
      command: 'npm ci --prefer-offline', timeout_secs: 600,
    });
    await flush();
    expect(field('acme-web').textContent).toContain('Saved');
  });

  it('shows the saved command and removes it', async () => {
    usePool.setState({ workspaceSetups: { 'root:c:/booking': [{ repo: 'acme-web', command: 'npm ci', timeout_secs: 1200 }] } });
    act(() => root.render(<SettingsModal />));
    expect(input('acme-web').value).toBe('npm ci');
    expect(timeout('acme-web').value).toBe('20');
    expect(field('acme-web').textContent).toContain('stopped after 20 min');
    act(() => button(field('acme-web'), 'Remove')!.click());
    expect(commands().at(-1)).toEqual({
      kind: 'workspace-set-setup-command', workspace_id: 'root:c:/booking', repo: 'acme-web', command: '', timeout_secs: null,
    });
  });

  it('refuses a timeout that is not a number of minutes, and shows a refusal', async () => {
    act(() => root.render(<SettingsModal />));
    type(input('tools'), 'make deps');
    type(timeout('tools'), 'soon');
    expect(button(field('tools'), 'Save')!.disabled).toBe(true);
    expect(field('tools').textContent).toContain('The timeout is a number of minutes.');
    type(timeout('tools'), '');
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('the setup command must be a single line'));
    act(() => button(field('tools'), 'Save')!.click());
    await flush();
    expect(field('tools').querySelector('.settings-error')?.textContent).toBe('Not applied: the setup command must be a single line');
  });
});

const stage = {
  id: 'step-1', kind: 'implementor', title: 'Fix booking', spec: 'Fix it.',
  status: 'queued' as const, done: 0, total: 0, owner: '', accepted: true,
};

function attempt(status: StageAttempt['status'], setup: AttemptSetup[], patch: Partial<StageAttempt> = {}): StageAttempt {
  return {
    id: 'attempt-1', run_id: 'run-1', stage_id: 'step-1', number: 1, status,
    agent_id: null, started_at: null, finished_at: null, heartbeat_at: null, exit_reason: null, setup, ...patch,
  };
}

const setup = (patch: Partial<AttemptSetup>): AttemptSetup => ({
  repo: 'acme-web', command: 'npm ci --prefer-offline', path: 'C:/wt/acme-web', status: 'running',
  started_at: String(Date.now() - 80_000), log_path: 'C:/logs/attempt-1-acme-web.log', ...patch,
});

describe('setup status per attempt', () => {
  /** The plan panel's Step tab with the step selected: its setup rows always show. */
  const renderStep = () => act(() => root.render(<StepPanel stageId={stage.id} paneId={null} onOpenStep={() => {}} onOpenTerminal={() => {}} onOpenChecks={() => {}} />));

  it('shows a step whose checkout is being set up, with how long it runs', () => {
    usePool.setState({ stages: [stage], attempts: [attempt('created', [setup({})])], agents: [] });
    renderStep();
    const row = host.querySelector('.psetup-row')!;
    expect(row.getAttribute('data-setup-status')).toBe('running');
    expect(row.textContent).toContain('Setup · acme-web: npm ci --prefer-offline');
    expect(row.textContent).toMatch(/Running for 1 min 2\d s/);
  });

  it('shows done with its duration, and a failure with its output', () => {
    usePool.setState({ stages: [stage], attempts: [attempt('running', [setup({ status: 'done', duration_ms: 42_000 })], { agent_id: 'agent-1' })], agents: [] });
    renderStep();
    expect(host.querySelector('.psetup-row')?.getAttribute('data-setup-status')).toBe('done');
    expect(host.querySelector('.psetup-row')?.textContent).toContain('Done in 42 s');
    act(() => usePool.setState({
      stages: [{ ...stage, status: 'failed' }],
      attempts: [attempt('failed', [setup({ status: 'failed', duration_ms: 3_000, error: 'exited with code 1', output_tail: 'npm ERR! missing lockfile' })], {
        exit_reason: 'setup command `npm ci --prefer-offline` failed in `acme-web`: exited with code 1 after 3 s. The worker was not started',
      })],
    }));
    const row = host.querySelector('.psetup-row')!;
    expect(row.textContent).toContain('Failed after 3 s: exited with code 1');
    expect(row.querySelector('.psetup-tail')?.textContent).toBe('npm ERR! missing lockfile');
    expect(row.textContent).toContain('Log: C:/logs/attempt-1-acme-web.log');
    expect(host.textContent).toContain('The worker was not started');
  });
});

describe('setup-model', () => {
  it('formats durations and statuses', () => {
    expect(durationLabel(42_000)).toBe('42 s');
    expect(durationLabel(185_000)).toBe('3 min 5 s');
    expect(durationLabel(900_000)).toBe('15 min');
    expect(setupStatusLabel(setup({ status: 'skipped' }), 0)).toContain('Skipped');
    expect(timeoutSecsFromMinutes('')).toBeNull();
    expect(timeoutSecsFromMinutes('2.5')).toBe(150);
    expect(timeoutSecsFromMinutes('0')).toBeUndefined();
  });
});
