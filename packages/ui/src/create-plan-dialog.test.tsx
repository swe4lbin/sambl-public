// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { CreatePlanDialog, type CreatePlanTarget } from './CreatePlanDialog';
import { usePool } from './store';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS, type PlanSettings, type RunSummary } from './runs-model';
import { fetchSnapshot, postCmd } from './daemon';
import { PLAN_PRESETS } from './testing-model';
import type { GlobalSettings, PlanSliderDefaults, Run, Snapshot } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));

const ROOT = 'C:/repo';
const WORKSPACE = 'root:c:/repo';
const PARENT_SETTINGS: PlanSettings = {
  ...DEFAULT_PLAN_SETTINGS,
  testing: structuredClone(PLAN_PRESETS[2].testing),
  start_policy: 'manual', auto_accept_stages: false, auto_accept_knowledge: false, claude_skip_permissions: false, claude_permission_mode: 'default',
  granularity: 'focused', max_workers: 1, worktree_policy: 'auto-when-busy', agent_cli: 'claude',
};

const run = (id: string, title: string, settings: PlanSettings, extra: Partial<Run> = {}): Run => ({
  id, title, status: 'running', root: ROOT, archived: false, pipeline: { stages: [] }, settings, ...extra,
});

function snapshot(runs: Run[], defaults?: PlanSliderDefaults): Snapshot {
  return {
    cursor: 1,
    runs,
    workspaces: [],
    workspace_settings: defaults ? [{ workspace_id: WORKSPACE, base_branches: [], plan_slider_defaults: defaults }] : [],
    stages: [], agents: [], panes: [], attention: [], artifacts: [], attempts: [], messages: [],
    settings: { ...DEFAULT_GLOBAL_SETTINGS } as GlobalSettings,
  };
}

let host: HTMLDivElement;
let root: Root;
const onClose = vi.fn();
// The applied snapshots also start the plans' orchestrators (agent-spawn); only the dialog's commands count.
const sent = () => vi.mocked(postCmd).mock.calls.map(([, params]) => params as Record<string, unknown>).filter((params) => params.kind !== 'agent-spawn');
const flush = async () => { for (let i = 0; i < 8; i += 1) await act(async () => { await Promise.resolve(); }); };
const $ = <T extends Element = HTMLElement>(selector: string) => document.querySelector<T>(selector);
const $$ = <T extends Element = HTMLElement>(selector: string) => [...document.querySelectorAll<T>(selector)];
function click(element: Element | null | undefined) {
  if (!element) throw new Error('missing element');
  act(() => element.dispatchEvent(new MouseEvent('click', { bubbles: true })));
}
function setValue(input: HTMLInputElement | HTMLSelectElement | null, value: string) {
  if (!input) throw new Error('missing field');
  const proto = input instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
  act(() => {
    Object.getOwnPropertyDescriptor(proto, 'value')!.set!.call(input, value);
    input.dispatchEvent(new Event(input instanceof HTMLSelectElement ? 'change' : 'input', { bubbles: true }));
  });
}
const range = (slider: string) => $<HTMLInputElement>(`.pd-row[data-slider="${slider}"] input[type="range"]`)!;
const valueText = (slider: string) => range(slider).getAttribute('aria-valuetext');
const line = (slider: string) => $(`.pd-row[data-slider="${slider}"] .pd-line`)!.textContent;
const tick = (slider: string, stop: string) => $(`.pd-row[data-slider="${slider}"] .pd-tick[data-stop="${stop}"]`);
const positions = () => ['testing', 'autonomy', 'size', 'parallel'].map(valueText);
const advanced = (field: string) => $<HTMLSelectElement>(`.pd-adv [id$="-adv-${field}"]`);
const testingField = (field: string) => $<HTMLSelectElement>(`.pd-adv .tset[data-layer="plan"] [data-field="${field}"] select`);
const warnings = () => $$('.pd-warn').map((warning) => warning.querySelector('b')!.textContent);
const button = (text: string) => $$<HTMLButtonElement>('.pd-dialog button').find((candidate) => candidate.textContent === text);
const nameInput = () => $<HTMLInputElement>('.pd-field input')!;

function open(target: Partial<CreatePlanTarget> = {}) {
  act(() => root.render(<CreatePlanDialog target={{ workspaceId: WORKSPACE, workspaceName: 'Repo', root: ROOT, ...target }} onClose={onClose} />));
}

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  onClose.mockReset();
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  vi.mocked(fetchSnapshot).mockReset().mockResolvedValue(snapshot([run('run-parent', 'Parent', PARENT_SETTINGS)]));
  usePool.setState({ runId: null, conn: 'boot', snapshotCursor: -1, workspaceTesting: {}, workspaceSliderDefaults: {}, planSettingsErrors: {}, workspaceError: null });
  usePool.getState().applySnapshot(snapshot([run('run-parent', 'Parent', PARENT_SETTINGS)]));
  usePool.setState({ conn: 'live' });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('create plan dialog', () => {
  it('starts at Normal / Brief me / Balanced / Up to 2 without workspace defaults', () => {
    open();
    expect($('.pd-dialog .eyebrow')!.textContent).toBe('New plan');
    expect($('.pd-dialog h2')!.textContent).toBe('In Repo');
    expect($('.pd-from')!.textContent).toBe('Defaults of Repo');
    expect(positions()).toEqual(['Normal', 'Brief me', 'Balanced', 'Up to 2']);
    expect(range('testing').value).toBe('1');
    expect(line('parallel')).toBe('Up to 2 workers at once, each in its own worktree. Steps that edit the same files still run in order.');
    expect(tick('autonomy', 'brief-me')!.className).toBe('pd-tick on');
    expect(warnings()).toEqual([]);
    expect(button('Create plan')!.disabled).toBe(true);
    expect($('.pd-save-default')!.textContent).toBe('Make these the defaults for Repo');
  });

  it('starts at the workspace slider defaults', () => {
    usePool.getState().applySnapshot(snapshot([], { testing: 'release', autonomy: 'ask-first', size: 'broad', parallel: 1 }));
    usePool.setState({ conn: 'live' });
    open();
    expect(positions()).toEqual(['Release', 'Ask first', 'Broad', 'One at a time']);
    expect($('.pd-from button')).toBeNull();
  });

  it('moves a slider by dragging or by its stop names, and Reset returns to the defaults', () => {
    open();
    setValue(range('testing'), '2');
    expect(valueText('testing')).toBe('Careful');
    expect(line('testing')).toBe('Each step runs at least the full suites of the packages it changed. Full suites + e2e before landing.');
    click(tick('size', 'focused'));
    expect(valueText('size')).toBe('Focused');
    // Keyboard: arrows step one stop, Home and End go to the ends.
    const key = (slider: string, name: string) => act(() => { range(slider).dispatchEvent(new KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true })); });
    key('autonomy', 'ArrowRight');
    expect(valueText('autonomy')).toBe('Full auto');
    key('autonomy', 'ArrowRight');
    expect(valueText('autonomy')).toBe('Full auto');
    key('autonomy', 'ArrowDown');
    expect(valueText('autonomy')).toBe('Brief me');
    key('parallel', 'Home');
    expect(valueText('parallel')).toBe('One at a time');
    key('parallel', 'End');
    expect(valueText('parallel')).toBe('Up to 4');
    key('autonomy', 'ArrowLeft');
    // Advanced shows what the sliders wrote.
    expect(testingField('test_level')!.value).toBe('affected');
    expect(advanced('granularity')!.value).toBe('focused');
    expect(valueText('autonomy')).toBe('Ask on changes');
    click($('.pd-from button'));
    expect(positions()).toEqual(['Normal', 'Brief me', 'Balanced', 'Up to 2']);
    expect($('.pd-from button')).toBeNull();
  });

  it('turns a slider Custom when a value under Advanced matches no stop, and snaps back when it matches one', () => {
    open();
    setValue(advanced('worktree_policy'), 'main');
    expect(valueText('parallel')).toBe('Custom');
    expect($('.pd-row[data-slider="parallel"]')!.className).toBe('pd-row custom');
    expect(line('parallel')).toBe('CustomChanged under Advanced. Move the slider to use a preset again.');
    expect($('.pd-adv-sec[data-section="parallel"] .eyebrow b')!.textContent).toBe('Custom');
    // The thumb stays where it was.
    expect(range('parallel').value).toBe('1');
    setValue(advanced('worktree_policy'), 'isolated');
    expect(valueText('parallel')).toBe('Up to 2');
    setValue(advanced('max_workers'), '4');
    expect(valueText('parallel')).toBe('Up to 4');
    // Testing: a level no preset writes, then clicking the stop snaps it back.
    setValue(testingField('real_agent_checks'), 'every-stage');
    expect(valueText('testing')).toBe('Custom');
    click(tick('testing', 'normal'));
    expect(valueText('testing')).toBe('Normal');
    expect(testingField('real_agent_checks')!.value).toBe('follow');
    // Autonomy: auto-accepts that follow Settings (off) read Ask on changes once Claude Code always asks.
    expect(advanced('claude_permission_mode')!.value).toBe('follow');
    expect([...advanced('claude_permission_mode')!.options].map((option) => option.text)).toEqual(['Claude’s own default', 'Always ask']);
    setValue(advanced('auto_accept_stages'), 'follow');
    expect(valueText('autonomy')).toBe('Custom');
    setValue(advanced('auto_accept_knowledge'), 'follow');
    expect(valueText('autonomy')).toBe('Custom');
    setValue(advanced('claude_permission_mode'), 'default');
    expect(valueText('autonomy')).toBe('Ask on changes');
    expect(line('autonomy')).toBe('Approved steps start on their own. New steps and knowledge wait for you.'
      + 'Claude Code asks before running commands (default permission mode), even with auto mode on.');
    // Brief me with the pin is not Brief me; the stop clears it again.
    click(tick('autonomy', 'brief-me'));
    expect(advanced('claude_permission_mode')!.value).toBe('follow');
    expect($('.pd-row[data-slider="autonomy"] .pd-note')).toBeNull();
    setValue(advanced('claude_permission_mode'), 'default');
    expect(valueText('autonomy')).toBe('Custom');
    click(tick('autonomy', 'ask-first'));
    expect(advanced('claude_permission_mode')!.value).toBe('default');
    setValue(advanced('claude_permission_mode'), 'follow');
    expect(valueText('autonomy')).toBe('Custom');
  });

  it('names the pin Settings sets in the permission mode control', () => {
    usePool.setState((state) => ({ globalSettings: { ...state.globalSettings, claude_permission_mode: 'default' } }));
    open();
    expect([...advanced('claude_permission_mode')!.options].map((option) => option.text)).toEqual(['Follow Settings (Always ask)', 'Always ask']);
    // The plan follows Settings' pin, so its Ask on changes reads as such.
    setValue(advanced('auto_accept_stages'), 'false');
    setValue(advanced('auto_accept_knowledge'), 'false');
    expect(valueText('autonomy')).toBe('Ask on changes');
    usePool.setState((state) => ({ globalSettings: { ...state.globalSettings, claude_permission_mode: null } }));
  });

  it('sends the pin with Ask first before selecting the plan starts its orchestrator', async () => {
    const created = run('run-new', 'Careful', DEFAULT_PLAN_SETTINGS);
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot([run('run-parent', 'Parent', PARENT_SETTINGS), created]));
    let release = () => {};
    vi.mocked(postCmd).mockImplementation(async (_, params) => {
      if ((params as { kind: string }).kind === 'run-set-settings') await new Promise<void>((resolve) => { release = resolve; });
      return {};
    });
    open();
    click(tick('autonomy', 'ask-first'));
    setValue(nameInput(), 'Careful');
    await act(async () => button('Create plan')!.click());
    await flush();
    expect(sent()[1]).toMatchObject({ kind: 'run-set-settings', run_id: 'run-new', settings: { start_policy: 'manual', claude_permission_mode: 'default' } });
    // The orchestrator starts only once the daemon has the plan's settings, so it starts pinned.
    const spawnsAfterCreate = () => {
      const kinds = vi.mocked(postCmd).mock.calls.map(([, params]) => (params as { kind: string }).kind);
      return kinds.slice(kinds.indexOf('run-create')).filter((kind) => kind === 'agent-spawn').length;
    };
    expect(usePool.getState().runId).not.toBe('run-new');
    expect(spawnsAfterCreate()).toBe(0);
    await act(async () => release());
    await flush();
    expect(usePool.getState().runId).toBe('run-new');
    expect(spawnsAfterCreate()).toBe(1);
  });

  it('shows the warnings of the mockup', () => {
    open();
    click(tick('testing', 'hotfix'));
    expect(warnings()).toEqual(['Nobody checks this plan']);
    click(tick('autonomy', 'ask-on-changes'));
    expect(warnings()).toEqual([]);
    click(tick('size', 'broad'));
    click(tick('parallel', '3'));
    expect(warnings()).toEqual(['Broad steps in parallel tend to collide']);
    expect($('.pd-warn')!.textContent).toContain('Balanced steps run side by side more cleanly.');
  });

  it('creates the plan with its testing layer, then writes the other settings to it', async () => {
    const created = run('run-new', 'Ship it', { ...DEFAULT_PLAN_SETTINGS, testing: PLAN_PRESETS[2].testing });
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot([run('run-parent', 'Parent', PARENT_SETTINGS), created]));
    open();
    click(tick('testing', 'careful'));
    click(tick('autonomy', 'full-auto'));
    click(tick('parallel', '1'));
    setValue(advanced('memory_limit_mb'), '4096');
    setValue(nameInput(), ' Ship it ');
    expect(button('Create plan')!.disabled).toBe(false);
    await act(async () => button('Create plan')!.click());
    await flush();
    expect(sent()[0]).toEqual({ kind: 'run-create', name: 'Ship it', root: ROOT, testing: PLAN_PRESETS[2].testing });
    expect(sent()[1]).toEqual({
      kind: 'run-set-settings', run_id: 'run-new',
      settings: {
        ...DEFAULT_PLAN_SETTINGS, testing: PLAN_PRESETS[2].testing,
        start_policy: 'auto', auto_accept_stages: true, auto_accept_knowledge: true, claude_skip_permissions: true,
        granularity: 'balanced', max_workers: 1, worktree_policy: 'auto-when-busy', memory_limit_mb: 4096,
      },
    });
    // Full auto pins no permission mode: the field stays out of the command (older daemons never see it).
    expect(JSON.stringify(sent()[1])).not.toContain('claude_permission_mode');
    expect(sent().some((params) => params.kind === 'workspace-set-plan-slider-defaults')).toBe(false);
    expect(onClose).toHaveBeenCalled();
  });

  it('makes the positions the workspace defaults first when asked', async () => {
    usePool.getState().applySnapshot(snapshot([], { autonomy: 'ask-first' }));
    usePool.setState({ conn: 'live' });
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot([]));
    open();
    click(tick('testing', 'release'));
    setValue(advanced('start_policy'), 'auto');
    expect(valueText('autonomy')).toBe('Ask on changes');
    setValue(advanced('auto_accept_stages'), 'true');
    expect(valueText('autonomy')).toBe('Custom');
    click($('.pd-save-default input'));
    setValue(nameInput(), 'Release 1.0');
    await act(async () => button('Create plan')!.click());
    await flush();
    // Custom keeps the stored Autonomy stop.
    expect(sent()[0]).toEqual({
      kind: 'workspace-set-plan-slider-defaults', workspace_id: WORKSPACE,
      defaults: { testing: 'release', autonomy: 'ask-first', size: 'balanced', parallel: 2 },
    });
    expect(sent()[1]).toMatchObject({ kind: 'run-create', name: 'Release 1.0', testing: PLAN_PRESETS[3].testing });
  });

  it('keeps the dialog open with the refusal', async () => {
    vi.mocked(postCmd).mockRejectedValue(new Error('root is not a directory: C:/repo'));
    open();
    setValue(nameInput(), 'Nope');
    await act(async () => button('Create plan')!.click());
    await flush();
    expect($('.pd-error[role="alert"]')!.textContent).toBe('root is not a directory: C:/repo');
    expect(onClose).not.toHaveBeenCalled();
    expect(button('Create plan')!.disabled).toBe(false);
  });

  it('needs a live daemon to create', () => {
    usePool.setState({ conn: 'offline' });
    open();
    setValue(nameInput(), 'Later');
    expect(button('Create plan')!.disabled).toBe(true);
    expect($('.pd-error[role="status"]')!.textContent).toBe('Connect to the daemon to create plans.');
  });

  it('starts a subplan as its parent, one line until Change, and creates it with the parent\'s settings', async () => {
    const parent = usePool.getState().runs.find((candidate) => candidate.id === 'run-parent') as RunSummary;
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot([run('run-parent', 'Parent', PARENT_SETTINGS), run('run-sub', 'Split', DEFAULT_PLAN_SETTINGS, { parent: 'run-parent' })]));
    open({ parent });
    expect($('.pd-dialog .eyebrow')!.textContent).toBe('New subplan');
    expect($('.pd-dialog h2')!.textContent).toBe('Under Parent');
    expect($('.pd-inherit b')!.textContent).toBe('Same as Parent');
    expect($('.pd-inherit span')!.textContent).toBe('Testing Careful · Autonomy Ask first · Step size Focused · Parallel One at a time');
    expect($('.pd-sliders')).toBeNull();
    expect($('.pd-save-default')).toBeNull();
    click(button('Change'));
    expect($('.pd-inherit')).toBeNull();
    expect($('.pd-from')!.textContent).toBe('Starts as Parent');
    expect(positions()).toEqual(['Careful', 'Ask first', 'Focused', 'One at a time']);
    click(tick('size', 'balanced'));
    setValue(nameInput(), 'Split');
    await act(async () => button('Create plan')!.click());
    await flush();
    expect(sent()[0]).toEqual({ kind: 'run-create', name: 'Split', root: ROOT, parent: 'run-parent', testing: PLAN_PRESETS[2].testing });
    expect(sent()[1]).toEqual({ kind: 'run-set-settings', run_id: 'run-sub', settings: { ...PARENT_SETTINGS, granularity: 'balanced' } });
  });

  it('closes on Cancel and Escape without creating', () => {
    open();
    click(button('Cancel'));
    expect(onClose).toHaveBeenCalledTimes(1);
    act(() => { document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); });
    expect(onClose).toHaveBeenCalledTimes(2);
    expect(sent()).toEqual([]);
  });
});
