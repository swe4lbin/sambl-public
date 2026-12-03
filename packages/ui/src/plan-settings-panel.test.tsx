// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { OrchView } from './OrchView';
import { Sidebar } from './Sidebar';
import { planSettingsSummary } from './PlanSettingsPanel';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS, type PlanSettings, type RunSummary } from './runs-model';
import { postCmd } from './daemon';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(() => new Promise(() => {})),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));
vi.mock('./PaneView', () => ({ PaneView: () => null }));

const CUSTOM: PlanSettings = {
  agent_cli: 'omp', granularity: 'focused', worker_assignment: 'reuse', start_policy: 'manual',
  worktree_policy: 'isolated', keep_completed_workers: true,
};
const plan = (id: string, settings: PlanSettings = DEFAULT_PLAN_SETTINGS): RunSummary => ({
  id, title: `Plan ${id}`, root: 'C:/repo', attention: 0, artifacts: 0, settings,
});

let host: HTMLDivElement;
let root: Root;
const setPlanSettings = vi.fn();

function q<T extends HTMLElement = HTMLButtonElement>(selector: string): T {
  const el = host.querySelector<T>(selector);
  if (!el) throw new Error(`Missing element: ${selector}`);
  return el;
}
const panel = () => host.querySelector<HTMLElement>('.plan-settings');
function field(label: string): HTMLElement {
  const name = [...host.querySelectorAll('.ps-name')].find((item) => item.textContent === label);
  const container = name?.closest<HTMLElement>('.ps-field');
  if (!container) throw new Error(`Missing field: ${label}`);
  return container;
}
function segment(label: string, option: string): HTMLButtonElement {
  const button = [...field(label).querySelectorAll('button')].find((item) => item.textContent === option);
  if (!button) throw new Error(`Missing option: ${label} / ${option}`);
  return button;
}
function press(key: string) {
  act(() => { document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })); });
}
async function flush() {
  await act(async () => { await Promise.resolve(); });
}

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  setPlanSettings.mockReset();
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  usePool.setState({
    core: new PanePoolCore(), runId: 'a', view: 'orch', conn: 'live', connReason: null, snapshotCursor: -1,
    orchestratorPaneId: 'pane-orch', orchestratorSpawnPending: false, paneMeta: {}, messages: [], stages: [], agents: [], attempts: [],
    runs: [plan('a'), plan('b', CUSTOM)], runStages: {}, attention: [],
    globalSettings: DEFAULT_GLOBAL_SETTINGS, planSettingsErrors: {}, planSettingsOpen: false,
    setPlanSettings, spawnTerminals: vi.fn(),
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('plan settings summary', () => {
  it('names only what the sliders do not cover, following the global CLI default', () => {
    expect(planSettingsSummary(DEFAULT_PLAN_SETTINGS, 'omp')).toEqual(['OMP', 'Fresh workers', 'Close finished']);
    expect(planSettingsSummary(DEFAULT_PLAN_SETTINGS, 'claude')[0]).toBe('Claude Code');
    expect(planSettingsSummary({ ...CUSTOM, agent_cli: null }, 'claude')).toEqual(['Claude Code', 'Reuse workers', 'Keep finished']);
  });

  it('shows the selected plan’s settings as an Agents chip at the end of the sliders, the rest in its title', () => {
    act(() => root.render(<OrchView />));
    const summary = () => q('.orch-head .pd-strip .orch-settings-summary');
    expect(summary().textContent).toBe('AgentsOMP');
    expect(summary().getAttribute('aria-label')).toBe('Plan settings: OMP · Fresh workers · Close finished');
    expect(summary().title).toBe('OMP · Fresh workers · Close finished. Click to change plan settings');
    // No line of its own under the header any more.
    expect(host.querySelector('.orch-settings-line')).toBeNull();

    act(() => usePool.setState({ globalSettings: { default_cli: 'claude', claude_skip_permissions: false, auto_accept_stages: false, auto_accept_knowledge: false } }));
    expect(summary().getAttribute('aria-label')).toBe('Plan settings: Claude Code · Fresh workers · Close finished');

    act(() => usePool.setState({ runId: 'b' }));
    expect(summary().getAttribute('aria-label')).toBe('Plan settings: OMP · Reuse workers · Keep finished');
  });
});

describe('plan settings panel', () => {
  it('opens from the header summary and the gear, keeps the terminal mounted, and Esc returns focus', async () => {
    act(() => root.render(<OrchView />));
    expect(panel()).toBeNull();

    const summary = q('.orch-settings-summary');
    summary.focus();
    act(() => summary.click());
    await flush();
    expect(panel()?.getAttribute('role')).toBe('dialog');
    expect(panel()?.contains(document.activeElement)).toBe(true);
    expect(host.querySelector('#orch-panel-terminal')).not.toBeNull();
    expect(host.querySelector('.orch')?.classList.contains('has-panel')).toBe(true);

    press('Escape');
    expect(panel()).toBeNull();
    expect(document.activeElement).toBe(summary);

    const gear = q('button[aria-label="Plan settings"]');
    gear.focus();
    act(() => gear.click());
    await flush();
    expect(gear.getAttribute('aria-expanded')).toBe('true');
    expect(panel()?.contains(document.activeElement)).toBe(true);
    act(() => q('button[aria-label="Close plan settings"]').click());
    expect(panel()).toBeNull();
    expect(document.activeElement).toBe(gear);
  });

  it('traps Tab inside the panel', async () => {
    act(() => root.render(<OrchView />));
    act(() => q('button[aria-label="Plan settings"]').click());
    await flush();
    const focusable = [...panel()!.querySelectorAll<HTMLElement>('button, select')];
    focusable.at(-1)!.focus();
    press('Tab');
    expect(document.activeElement).toBe(focusable[0]);
    act(() => { document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', shiftKey: true, bubbles: true, cancelable: true })); });
    expect(document.activeElement).toBe(focusable.at(-1));
  });

  it('opens from the sidebar plan row for that plan', async () => {
    act(() => root.render(<><Sidebar /><OrchView /></>));
    const opener = q('button[aria-label="Plan settings for Plan b"]');
    expect(opener.title).toBe('Plan settings…');
    opener.focus();
    act(() => opener.click());
    await flush();
    expect(usePool.getState().runId).toBe('b');
    expect(usePool.getState().planSettingsOpen).toBe(true);
    expect(panel()?.contains(document.activeElement)).toBe(true);
    expect(segment('Workers', 'Reuse').getAttribute('aria-pressed')).toBe('true');

    press('Escape');
    expect(panel()).toBeNull();
    expect(document.activeElement).toBe(opener);
  });

  it('applies segmented choices immediately through setPlanSettings', () => {
    usePool.setState({ planSettingsOpen: true });
    act(() => root.render(<OrchView />));

    act(() => segment('Workers', 'Reuse').click());
    expect(setPlanSettings).toHaveBeenLastCalledWith('a', expect.objectContaining({ worker_assignment: 'reuse', granularity: 'balanced' }));
    expect(segment('Workers', 'Reuse').getAttribute('aria-pressed')).toBe('true');

    // A second change keeps the first one instead of reverting it.
    act(() => segment('Step start', 'Manual').click());
    expect(setPlanSettings).toHaveBeenLastCalledWith('a', expect.objectContaining({ worker_assignment: 'reuse', start_policy: 'manual' }));

    act(() => segment('Plan detail', 'Focused').click());
    expect(setPlanSettings).toHaveBeenLastCalledWith('a', expect.objectContaining({ granularity: 'focused' }));
    act(() => segment('Finished workers', 'Keep').click());
    expect(setPlanSettings).toHaveBeenLastCalledWith('a', expect.objectContaining({ keep_completed_workers: true }));

    // Choosing the current value sends nothing.
    setPlanSettings.mockClear();
    act(() => segment('Plan detail', 'Focused').click());
    expect(setPlanSettings).not.toHaveBeenCalled();

    // The confirming snapshot shows a quiet "Saved" beside the field.
    act(() => usePool.setState({ runs: [plan('a', { ...DEFAULT_PLAN_SETTINGS, worker_assignment: 'reuse', start_policy: 'manual', granularity: 'focused', keep_completed_workers: true }), plan('b', CUSTOM)] }));
    expect([...host.querySelectorAll('.ps-saved')].filter((item) => item.textContent === 'Saved')).toHaveLength(1);
  });

  it('shows a rejected change beside its field and reverts the control', async () => {
    usePool.setState({ planSettingsOpen: true, setPlanSettings: usePool.getInitialState().setPlanSettings });
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('start policy locked'));
    act(() => root.render(<OrchView />));
    act(() => segment('Step start', 'Manual').click());
    await flush();
    expect(field('Step start').querySelector('[role="alert"]')?.textContent).toBe('Not applied: start policy locked');
    expect(field('Workers').querySelector('[role="alert"]')).toBeNull();
    expect(segment('Step start', 'Auto').getAttribute('aria-pressed')).toBe('true');
  });

  it('is disabled with an explanation when not connected', () => {
    usePool.setState({ conn: 'offline', planSettingsOpen: true });
    act(() => root.render(<OrchView />));
    expect(panel()?.textContent).toContain('Connect to the Sambl daemon to change plan settings.');
    const controls = [...panel()!.querySelectorAll<HTMLButtonElement | HTMLSelectElement>('.ps-body button, .ps-body select')];
    expect(controls.length).toBeGreaterThan(8);
    expect(controls.every((control) => control.disabled)).toBe(true);
    act(() => segment('Workers', 'Reuse').click());
    expect(setPlanSettings).not.toHaveBeenCalled();
  });
});

describe('plan settings: subplans', () => {
  const family = (): RunSummary[] => [
    { ...plan('p'), title: 'Admin' },
    { ...plan('a'), title: 'API', parent: 'p' },
    { ...plan('b'), title: 'UI', parent: 'p', waits: [{ run_id: 'a', until: 'done' }] },
    { ...plan('c'), title: 'Docs', parent: 'p' },
    { ...plan('flat'), title: 'Flat' },
  ];
  const open = async (runId: string) => {
    usePool.setState({ runId, runs: family(), planEditErrors: {}, planEditPending: {} });
    act(() => root.render(<OrchView />));
    act(() => q('.orch-settings-summary').click());
    await flush();
  };
  const checkbox = (title: string) => {
    const label = [...field('Wait for').querySelectorAll('label')].find((item) => item.textContent?.includes(title));
    if (!label) throw new Error(`Missing wait option ${title}`);
    return label.querySelector('input')!;
  };

  it('shows the parent and the waited sibling, and sets or clears waits with run-edit', async () => {
    await open('b');
    expect(q<HTMLSelectElement>(`[data-field$="-parent"] select`).value).toBe('p');
    expect(checkbox('API').checked).toBe(true);
    expect(checkbox('Docs').checked).toBe(false);
    expect(field('Wait for').textContent).not.toContain('Flat');

    act(() => checkbox('Docs').click());
    await flush();
    expect(postCmd).toHaveBeenLastCalledWith('http://daemon.test', { kind: 'run-edit', run_id: 'b', waits: [{ run_id: 'a', until: 'done' }, { run_id: 'c', until: 'done' }] });

    act(() => segment('Wait for', 'Landed').click());
    await flush();
    expect(postCmd).toHaveBeenLastCalledWith('http://daemon.test', { kind: 'run-edit', run_id: 'b', waits: [{ run_id: 'a', until: 'landed' }] });

    act(() => [...field('Wait for').querySelectorAll('button')].find((button) => button.textContent === 'Clear wait')!.click());
    await flush();
    expect(postCmd).toHaveBeenLastCalledWith('http://daemon.test', { kind: 'run-edit', run_id: 'b', waits: [] });
    expect(field('Wait for').querySelector('.ps-saved')?.textContent).toBe('Saved');
  });

  it('moves a plan under a parent, clearing its waits in the same edit, and makes it top-level again', async () => {
    await open('b');
    const select = q<HTMLSelectElement>(`[data-field$="-parent"] select`);
    expect([...select.options].map((option) => option.textContent)).toEqual(['None (top-level plan)', 'Admin', 'Flat']);
    act(() => {
      select.value = '';
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });
    await flush();
    expect(postCmd).toHaveBeenLastCalledWith('http://daemon.test', { kind: 'run-edit', run_id: 'b', parent: '', waits: [] });
  });

  it('shows a refused edit beside the field and keeps a parent with subplans top-level', async () => {
    vi.mocked(postCmd).mockImplementation(async (_base, command) => {
      if ((command as { kind: string }).kind === 'run-edit') throw new Error('waits would form a cycle: "API" (a) waits for "UI" (b) waits for "API" (a)');
      return {};
    });
    await open('a');
    act(() => checkbox('UI').click());
    await flush();
    expect(field('Wait for').querySelector('[role="alert"]')?.textContent).toBe('Not applied: waits would form a cycle: "API" (a) waits for "UI" (b) waits for "API" (a)');
    expect(field('Parent plan').querySelector('[role="alert"]')).toBeNull();

    act(() => root.unmount());
    root = createRoot(host);
    await open('p');
    expect(q<HTMLSelectElement>(`[data-field$="-parent"] select`).disabled).toBe(true);
    expect(field('Parent plan').textContent).toContain('This plan has subplans, so it stays top-level.');
  });

  it('names the parent and the wait in the plan header', async () => {
    await open('b');
    const line = q<HTMLElement>('.orch-family');
    expect(line.textContent).toBe('Subplan of AdminWaiting for API. Its steps start when "API" finishes.');
    act(() => root.unmount());
    root = createRoot(host);
    await open('flat');
    expect(host.querySelector('.orch-family')).toBeNull();
  });
});

describe('plan rename', () => {
  const runEdits = () => vi.mocked(postCmd).mock.calls.map(([, command]) => command as { kind: string }).filter((command) => command.kind === 'run-edit');
  const typeInto = (input: HTMLInputElement, value: string) => act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  const submit = async (input: HTMLInputElement) => {
    act(() => input.form!.requestSubmit());
    await flush();
    await flush();
  };
  beforeEach(() => usePool.setState({ planEditErrors: {}, planEditPending: {} }));

  it('renames the plan from the header with run-edit', async () => {
    act(() => root.render(<OrchView />));
    expect(q('.orch-head h2').textContent).toBe('Plan a');
    act(() => q('[aria-label="Rename plan Plan a"]').click());
    const input = q<HTMLInputElement>('input[aria-label="Plan name"]');
    expect(input.value).toBe('Plan a');
    expect(document.activeElement).toBe(input);
    typeInto(input, '  Checkout v2 ');
    await submit(input);
    expect(runEdits()).toEqual([{ kind: 'run-edit', run_id: 'a', title: '  Checkout v2 ' }]);
    // Accepted: the editor closes; the snapshot brings the new title.
    expect(host.querySelector('input[aria-label="Plan name"]')).toBeNull();
    act(() => usePool.setState({ runs: usePool.getState().runs.map((run) => run.id === 'a' ? { ...run, title: 'Checkout v2' } : run) }));
    expect(q('.orch-head h2').textContent).toBe('Checkout v2');
  });

  it('refuses an empty title in the header, shows why, and Escape cancels', async () => {
    act(() => root.render(<OrchView />));
    act(() => q('[aria-label="Rename plan Plan a"]').click());
    const input = q<HTMLInputElement>('input[aria-label="Plan name"]');
    typeInto(input, '   ');
    await submit(input);
    expect(runEdits()).toEqual([]);
    expect(q<HTMLElement>('.orch-rename-form [role="alert"]').textContent).toBe('Not renamed: Plan title must not be empty');
    expect(input.getAttribute('aria-invalid')).toBe('true');
    expect(usePool.getState().runs.find((run) => run.id === 'a')?.title).toBe('Plan a');

    const escape = new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true });
    act(() => { input.dispatchEvent(escape); });
    expect(host.querySelector('input[aria-label="Plan name"]')).toBeNull();
    expect(q('.orch-head h2').textContent).toBe('Plan a');
    // Reopening starts clean.
    act(() => q('[aria-label="Rename plan Plan a"]').click());
    expect(host.querySelector('.orch-rename-form [role="alert"]')).toBeNull();
  });

  it('shows a daemon refusal in the header and keeps the editor open', async () => {
    vi.mocked(postCmd).mockImplementation(async (_base, command) => {
      if ((command as { kind: string }).kind === 'run-edit') throw new Error('unknown run a');
      return {};
    });
    act(() => root.render(<OrchView />));
    act(() => q('[aria-label="Rename plan Plan a"]').click());
    const input = q<HTMLInputElement>('input[aria-label="Plan name"]');
    typeInto(input, 'Other');
    await submit(input);
    expect(q<HTMLElement>('.orch-rename-form [role="alert"]').textContent).toBe('Not renamed: unknown run a');
    expect(host.querySelector('input[aria-label="Plan name"]')).not.toBeNull();
  });

  it('renames the plan from Plan settings, and refuses an empty name beside the field', async () => {
    act(() => root.render(<OrchView />));
    act(() => q('.orch-settings-summary').click());
    await flush();
    const input = field('Plan name').querySelector('input')!;
    expect(input.value).toBe('Plan a');

    input.focus();
    typeInto(input, '');
    press('Enter');
    await flush();
    expect(runEdits()).toEqual([]);
    expect(field('Plan name').querySelector('[role="alert"]')?.textContent).toBe('Not applied: Plan title must not be empty');
    expect(field('Parent plan').querySelector('[role="alert"]')).toBeNull();

    typeInto(input, 'Checkout v2');
    press('Enter');
    await flush();
    await flush();
    expect(runEdits()).toEqual([{ kind: 'run-edit', run_id: 'a', title: 'Checkout v2' }]);
    expect(field('Plan name').querySelector('[role="alert"]')).toBeNull();
    expect(field('Plan name').querySelector('.ps-saved')?.textContent).toBe('Saved');
    // The snapshot's title reaches the header and the field.
    act(() => usePool.setState({ runs: usePool.getState().runs.map((run) => run.id === 'a' ? { ...run, title: 'Checkout v2' } : run) }));
    expect(q('.orch-head h2').textContent).toBe('Checkout v2');
    expect(field('Plan name').querySelector('input')!.value).toBe('Checkout v2');
  });

  it('cannot rename offline', () => {
    usePool.setState({ conn: 'offline' });
    act(() => root.render(<OrchView />));
    expect(q('[aria-label="Rename plan Plan a"]').disabled).toBe(true);
  });
});
