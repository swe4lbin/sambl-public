// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { CreateWorkspace } from './CreateWorkspace';
import { PlanSettingsPanel } from './PlanSettingsPanel';
import { SettingsModal } from './SettingsModal';
import { PlanSliders } from './PlanSliders';
import { usePool } from './store';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS, type PlanSettings } from './runs-model';
import { fetchSnapshot, postCmd } from './daemon';
import { PLAN_PRESETS, presetTesting, resolveTesting, testingSummary, withLayerValue, type PlanPreset } from './testing-model';
import type { GlobalSettings, Snapshot, TestingSettings } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));

const ROOT = 'C:/repo';
const WORKSPACE = 'root:c:/repo';

function snapshot(options: { global?: TestingSettings; workspace?: TestingSettings; plan?: PlanSettings['testing'] } = {}): Snapshot {
  return {
    cursor: 1,
    runs: [{ id: 'run-1', title: 'Plan', status: 'running', root: ROOT, archived: false,
      pipeline: { stages: [] }, settings: { ...DEFAULT_PLAN_SETTINGS, start_policy: 'manual', testing: options.plan } }],
    workspaces: [],
    workspace_settings: options.workspace ? [{ workspace_id: WORKSPACE, base_branches: [], testing: options.workspace }] : [],
    stages: [], agents: [], panes: [], attention: [], artifacts: [], attempts: [], messages: [],
    settings: { ...DEFAULT_GLOBAL_SETTINGS, ...(options.global ? { testing: options.global } : {}) } as GlobalSettings,
  };
}

let host: HTMLDivElement;
let root: Root;
const render = (node: React.ReactNode) => act(() => root.render(node));
const sent = () => vi.mocked(postCmd).mock.calls.map(([, params]) => params as Record<string, unknown>);
const flush = async () => { for (let i = 0; i < 5; i += 1) await act(async () => { await Promise.resolve(); }); };
function click(element: Element | null | undefined) {
  if (!element) throw new Error('missing element');
  act(() => element.dispatchEvent(new MouseEvent('click', { bubbles: true })));
}
function type(input: HTMLInputElement | null, value: string) {
  if (!input) throw new Error('missing input');
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}
/** The testing field `field` of the layer `layer`. */
const row = (layer: string, field: string) => host.querySelector<HTMLElement>(`.tset[data-layer="${layer}"] [data-field="${field}"]`);
const select = (layer: string, field: string) => row(layer, field)?.querySelector('select') ?? null;
const effective = (layer: string, field: string) => row(layer, field)?.querySelector('.tset-effective')?.textContent;
const followText = (layer: string, field: string) => select(layer, field)?.querySelector('option[value="follow"]')?.textContent;
function choose(target: HTMLSelectElement | null, value: string) {
  if (!target) throw new Error('missing select');
  act(() => {
    target.value = value;
    target.dispatchEvent(new Event('change', { bubbles: true }));
  });
}

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  vi.mocked(fetchSnapshot).mockReset().mockResolvedValue(snapshot());
  usePool.setState({ runId: null, conn: 'boot', snapshotCursor: -1, workspaceTesting: {}, planSettingsErrors: {}, settingsOpen: false, workspaceOpen: false, workspaceError: null });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('plan presets', () => {
  it('write explicit plan values; Normal writes none', () => {
    expect(presetTesting('normal')).toBeUndefined();
    expect(presetTesting('hotfix')).toEqual({
      test_level: 'hotfix',
      max_test_level: 'hotfix',
      final_verification: { mode: 'full-suites', when: 'after-landing' },
      real_agent_checks: 'never',
      budgets: { hotfix: 5 },
    });
    expect(presetTesting('careful')).toEqual({
      test_level: 'affected',
      min_test_level: 'affected',
      final_verification: { mode: 'full-suites-e2e', when: 'before-landing' },
    });
    // A copy: editing it later never changes the preset.
    presetTesting('careful')!.test_level = 'full';
    expect(presetTesting('careful')!.test_level).toBe('affected');
    // Hotfix wins over a workspace minimum, like the daemon resolves it.
    const hotfix = resolveTesting([['workspace', { min_test_level: 'affected' }], ['plan', presetTesting('hotfix')]]);
    expect(hotfix.test_level).toEqual({ value: 'hotfix', source: 'plan' });
    expect(hotfix.min_test_level).toEqual({ value: 'hotfix', source: 'plan' });
    expect(testingSummary(hotfix)).toBe('Testing: Hotfix per stage, full suites after landing');
    // Release pins every stage at full, whatever the workspace allows.
    expect(presetTesting('release')).toEqual({
      test_level: 'full',
      min_test_level: 'full',
      max_test_level: 'full',
      final_verification: { mode: 'full-suites-e2e', when: 'before-landing' },
      real_agent_checks: 'every-stage',
    });
    const release = resolveTesting([['workspace', { max_test_level: 'affected' }], ['plan', presetTesting('release')]]);
    expect(release.test_level).toEqual({ value: 'full', source: 'plan' });
    expect(release.max_test_level).toEqual({ value: 'full', source: 'plan' });
    expect(release.real_agent_checks).toEqual({ value: 'every-stage', source: 'plan' });
  });

  it.each([
    ['normal', undefined],
    ['hotfix', PLAN_PRESETS[1].testing],
    ['careful', PLAN_PRESETS[2].testing],
    ['release', PLAN_PRESETS[3].testing],
  ] as [PlanPreset, TestingSettings | undefined][])('the new workspace dialog sends the %s stop of the Testing slider with run-create', async (preset, testing) => {
    usePool.setState({ conn: 'live', workspaceOpen: true, runs: [] });
    render(<CreateWorkspace />);
    const ticks = [...host.querySelectorAll('.pd-row[data-slider="testing"] .pd-tick')];
    expect(ticks.map((tick) => tick.textContent)).toEqual(['Hotfix', 'Normal', 'Careful', 'Release']);
    expect(host.querySelector('.pd-row[data-slider="testing"] input')!.getAttribute('aria-valuetext')).toBe('Normal');
    type(host.querySelector<HTMLInputElement>('.wsform-f input'), 'C:/w/app');
    click(host.querySelector(`.pd-row[data-slider="testing"] .pd-tick[data-stop="${preset}"]`));
    click([...host.querySelectorAll('button')].find((button) => button.textContent === 'Create'));
    await flush();
    const create = sent().find((params) => params.kind === 'run-create');
    expect(create).toEqual({ kind: 'run-create', name: 'app', root: 'C:/w/app', ...(testing ? { testing } : {}) });
  });
});

describe('testing settings fields', () => {
  it('show each effective value with its source and follow the layer above', async () => {
    usePool.getState().applySnapshot(snapshot({
      global: { test_level: 'affected', budgets: { full: 45 } },
      workspace: { final_verification: { when: 'after-landing' } },
    }));
    usePool.setState({ conn: 'live', runId: 'run-1', settingsOpen: true });
    render(<SettingsModal />);

    // Global layer: its own values, else the built-in defaults.
    expect(select('settings', 'test_level')!.value).toBe('affected');
    expect(effective('settings', 'test_level')).toBe('Affected (from settings)');
    expect(select('settings', 'min_test_level')!.value).toBe('follow');
    expect(followText('settings', 'min_test_level')).toBe('Built-in default (Hotfix)');
    expect(effective('settings', 'min_test_level')).toBe('Hotfix (built-in default)');
    expect(effective('settings', 'budget_full')).toBe('45 min (from settings)');
    expect(effective('settings', 'budget_final_verification')).toBe('2 h (built-in default)');

    // Workspace layer: follows Settings, names what it follows and from where.
    expect(select('workspace', 'test_level')!.value).toBe('follow');
    expect(followText('workspace', 'test_level')).toBe('Follow Settings (Affected)');
    expect(followText('workspace', 'real_agent_checks')).toBe('Follow Settings (Final verification only)');
    expect(effective('workspace', 'test_level')).toBe('Affected (from settings)');
    expect(select('workspace', 'final_verification_when')!.value).toBe('after-landing');
    expect(effective('workspace', 'final_verification_when')).toBe('After landing (from workspace)');

    // Setting a global value sends the whole layer with settings-set.
    choose(select('settings', 'real_agent_checks'), 'never');
    expect(sent().at(-1)).toMatchObject({ kind: 'settings-set', settings: { testing: { test_level: 'affected', budgets: { full: 45 }, real_agent_checks: 'never' } } });

    // Back to follow drops the value (and the emptied group).
    const global = { test_level: 'affected', budgets: { full: 45 }, real_agent_checks: 'never' } as const;
    vi.mocked(fetchSnapshot).mockResolvedValue(snapshot({ global, workspace: {} }));
    choose(select('workspace', 'final_verification_when'), 'follow');
    expect(sent().at(-1)).toEqual({ kind: 'workspace-set-testing', workspace_id: WORKSPACE, testing: {} });
    await flush();
    expect(select('workspace', 'final_verification_when')!.value).toBe('follow');
    expect(effective('workspace', 'final_verification_when')).toBe('Before landing (built-in default)');
    expect(effective('workspace', 'real_agent_checks')).toBe('Never (from settings)');

    // A workspace minimum above the default level raises it, with the minimum's source.
    choose(select('workspace', 'min_test_level'), 'full');
    expect(sent().at(-1)).toEqual({ kind: 'workspace-set-testing', workspace_id: WORKSPACE, testing: { min_test_level: 'full' } });
    expect(effective('workspace', 'test_level')).toBe('Full (from workspace)');
  });

  it('show a refused workspace change beside the fields and the stored values again', async () => {
    usePool.getState().applySnapshot(snapshot({ workspace: { max_test_level: 'affected' } }));
    usePool.setState({ conn: 'live', runId: 'run-1', settingsOpen: true });
    vi.mocked(postCmd).mockImplementation(async (_base, params) => {
      if ((params as { kind: string }).kind === 'workspace-set-testing') throw new Error('workspace testing settings: min test level full is above max test level affected');
      return {};
    });
    render(<SettingsModal />);
    choose(select('workspace', 'min_test_level'), 'full');
    await flush();
    expect(host.querySelector('.testing-section [role="alert"]')?.textContent).toBe('Not applied: workspace testing settings: min test level full is above max test level affected');
    expect(select('workspace', 'min_test_level')!.value).toBe('follow');
  });

  it('edit the plan layer in Plan settings and keep the other plan settings', () => {
    usePool.getState().applySnapshot(snapshot({ workspace: { test_level: 'affected' } }));
    usePool.setState({ conn: 'live', runId: 'run-1' });
    const run = usePool.getState().runs.find((candidate) => candidate.id === 'run-1')!;
    render(<PlanSettingsPanel run={run} onClose={() => {}} />);
    expect(followText('plan', 'test_level')).toBe('Follow workspace (Affected)');
    expect(followText('plan', 'final_verification_mode')).toBe('Follow workspace (Full suites + e2e)');
    expect(effective('plan', 'test_level')).toBe('Affected (from workspace)');
    choose(select('plan', 'budget_hotfix'), '10');
    expect(sent().at(-1)).toEqual({
      kind: 'run-set-settings', run_id: 'run-1',
      settings: expect.objectContaining({ start_policy: 'manual', testing: { budgets: { hotfix: 10 } } }),
    });
    expect(effective('plan', 'budget_hotfix')).toBe('10 min (from plan)');
  });

  it('withLayerValue sets and clears single values', () => {
    const layer = withLayerValue({ budgets: { full: 45 } }, 'budget_full', null);
    expect(layer).toEqual({});
    expect(withLayerValue(layer, 'final_verification_mode', 'none')).toEqual({ final_verification: { mode: 'none' } });
    expect(withLayerValue({ test_level: 'full' }, 'test_level', null)).toEqual({});
  });
});

describe('plan header Testing indicator', () => {
  it.each([
    [undefined, undefined, 'Testing: Change only per stage, full + e2e before landing'],
    [undefined, presetTesting('hotfix'), 'Testing: Hotfix per stage, full suites after landing'],
    [undefined, presetTesting('careful'), 'Testing: Affected per stage, full + e2e before landing'],
    [{ final_verification: { mode: 'none' } }, undefined, 'Testing: Change only per stage, no final verification'],
  ] as [TestingSettings | undefined, TestingSettings | undefined, string][])('summarises the effective values', (workspace, plan, text) => {
    usePool.getState().applySnapshot(snapshot({ workspace, plan }));
    render(<PlanSliders run={usePool.getState().runs[0]} />);
    const chip = host.querySelector<HTMLButtonElement>('.pd-chip[data-slider="testing"]')!;
    expect(chip.getAttribute('title')).toContain(`(${text.replace(/^Testing: /, '')}). Click to change`);
  });

  it('titles the summary with every value and its source', () => {
    usePool.getState().applySnapshot(snapshot({ plan: presetTesting('hotfix') }));
    render(<PlanSliders run={usePool.getState().runs[0]} />);
    const title = host.querySelector('.pd-chip[data-slider="testing"]')!.getAttribute('title')!;
    expect(title).toMatch(/^Testing: Hotfix \(Hotfix per stage, full suites after landing\)\. Click to change/);
    expect(title).toContain('Default stage level: Hotfix (from plan)');
    expect(title).toContain('Real-agent checks: Never (from plan)');
    expect(title).toContain('Budget · Hotfix: 5 min (from plan)');
    expect(title).toContain('Budget · Full: 1 h (built-in default)');
  });
});
