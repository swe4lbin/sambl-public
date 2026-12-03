// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { StepPanel } from './StepPanel';
import { PlanSettingsPanel } from './PlanSettingsPanel';
import { usePool } from './store';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS, type PlanSettings } from './runs-model';
import { fetchSnapshot, postCmd } from './daemon';
import type { Stage } from './pipeline-model';
import { levelChipTitle, planLevels, resolveTesting, withLayerValue, type TestLevel } from './testing-model';
import type { Snapshot, WorkspaceSettings } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));

const ROOT = 'C:/repo';
const WORKSPACE = 'root:c:/repo';

/** A snapshot of one plan with a queued step and a running step. */
function snapshot(options: { plan?: PlanSettings['testing']; workspace?: WorkspaceSettings['testing']; own?: Partial<Snapshot['stages'][number]> } = {}): Snapshot {
  return {
    cursor: 1,
    runs: [{ id: 'run-1', title: 'Plan', status: 'running', root: ROOT, archived: false,
      pipeline: { stages: ['stage-1', 'stage-2'] }, settings: { ...DEFAULT_PLAN_SETTINGS, start_policy: 'manual', testing: options.plan } }],
    workspaces: [],
    workspace_settings: options.workspace ? [{ workspace_id: WORKSPACE, base_branches: [], testing: options.workspace }] : [],
    stages: [
      { id: 'stage-1', kind: 'implementor', title: 'Store change', status: 'queued', accepted: true,
        done_items: 0, total_items: 0, progress: 0, gate: false, proposed_by: 'agent', ...options.own },
      { id: 'stage-2', kind: 'implementor', title: 'Docs', status: 'running', accepted: true,
        done_items: 0, total_items: 0, progress: 0, gate: false, proposed_by: 'human' },
    ],
    agents: [], panes: [], attention: [], artifacts: [], attempts: [], messages: [],
    settings: { ...DEFAULT_GLOBAL_SETTINGS },
  };
}

let host: HTMLDivElement;
let root: Root;
const render = (node: React.ReactNode) => act(() => root.render(node));
const chip = (stage: string) => host.querySelector<HTMLElement>(`.step-panel[data-step="${stage}"] .plevel`)!;
/** The plan panel's Step tab for each step (one panel per step). */
const steps = () => <>{['stage-1', 'stage-2'].map((id) => <StepPanel key={id} stageId={id} paneId={null} onOpenStep={() => {}} onOpenTerminal={() => {}} onOpenChecks={() => {}} />)}</>;
function click(element: Element | null | undefined) {
  if (!element) throw new Error('missing element');
  act(() => element.dispatchEvent(new MouseEvent('click', { bubbles: true })));
}
function button(name: string) {
  return [...host.querySelectorAll('button')].find((item) => item.textContent?.trim() === name);
}
function choose(label: string, value: string) {
  const select = host.querySelector<HTMLSelectElement>(`select[aria-label="${label}"]`);
  if (!select) throw new Error(`missing select ${label}`);
  act(() => {
    select.value = value;
    select.dispatchEvent(new Event('change', { bubbles: true }));
  });
}
function type(label: string, value: string) {
  const input = host.querySelector<HTMLInputElement>(`input[aria-label="${label}"]`)!;
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
  act(() => {
    setter.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}
const options = (label: string) =>
  [...host.querySelectorAll<HTMLOptionElement>(`select[aria-label="${label}"] option`)].map((option) => option.value);

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  vi.mocked(fetchSnapshot).mockReset().mockResolvedValue(snapshot());
  usePool.setState({ runId: null, conn: 'boot', snapshotCursor: -1, stageStatusErrors: {} });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('testing-model', () => {
  it('resolves the plan range like the daemon, with sources', () => {
    const levels = planLevels(undefined, { min_test_level: 'affected' }, { max_test_level: 'hotfix' });
    expect(levels.min).toEqual({ value: 'hotfix', source: 'plan' });
    expect(levels.max).toEqual({ value: 'hotfix', source: 'plan' });
    expect(levels.level).toEqual({ value: 'hotfix', source: 'plan' });
    const careful = planLevels({ test_level: 'hotfix' }, undefined, { min_test_level: 'affected' });
    expect(careful.level).toEqual({ value: 'affected', source: 'plan' });
    expect(planLevels().level).toEqual({ value: 'change-only', source: 'built-in' });
  });

  it('titles the chip with level, setter, reason and range', () => {
    const plan = planLevels(undefined, undefined, { max_test_level: 'affected' });
    const own: Stage = { id: 's', kind: 'implementor', title: 't', spec: '', status: 'queued', done: 0, total: 0, owner: '', accepted: true,
      testLevel: 'full', testLevelReason: 'release', testLevelSetBy: { role: 'user' } };
    const title = levelChipTitle(own, plan);
    expect(title).toContain('Testing: Full (set by you)');
    expect(title).toContain('Why: release');
    expect(title).toContain("Beyond the plan's limits");
    expect(title).toContain('Plan range: Hotfix – Affected');
    expect(levelChipTitle({ ...own, testLevel: undefined, testLevelReason: undefined }, plan)).toContain('Testing: Change only (built-in default)');
  });
});

describe('step testing level chip', () => {
  it('shows the step level with its reason on hover, and the plan default otherwise', () => {
    usePool.getState().applySnapshot(snapshot({
      workspace: { test_level: 'affected' },
      own: { test_level: 'hotfix', test_level_reason: 'copy only', test_level_set_by: { role: 'agent', agent_id: 'agent-orch' } },
    }));
    render(steps());
    const own = chip('stage-1');
    expect(own.textContent).toBe('Hotfix');
    expect(own.title).toContain('Testing: Hotfix (set by agent agent-orch)');
    expect(own.title).toContain('Why: copy only');
    expect(own.tagName).toBe('BUTTON');
    const inherited = chip('stage-2');
    expect(inherited.textContent).toContain('Affected');
    expect(inherited.title).toContain('Testing: Affected (from workspace)');
    // Running: the level is fixed, no editor.
    expect(inherited.tagName).toBe('SPAN');
  });

  it('edits within the plan range and sends the level with its reason as the user', async () => {
    usePool.getState().applySnapshot(snapshot({ plan: { min_test_level: 'change-only', max_test_level: 'affected' } }));
    render(steps());
    click(chip('stage-1'));
    expect(options('Testing level')).toEqual(['default', 'change-only', 'affected', 'beyond']);
    expect(host.querySelector('select[aria-label="Testing level"] option')?.textContent).toBe('Plan default: Change only (built-in default)');
    choose('Testing level', 'affected');
    type('Reason for the testing level', 'touches the journal');
    await act(async () => { click(button('Save level')); await Promise.resolve(); });
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', {
      kind: 'plan-edit-stage', run_id: 'run-1', stage_id: 'stage-1', test_level: 'affected', test_level_reason: 'touches the journal',
    });
    expect(host.querySelector('.plevel-edit')).toBeNull();
  });

  it('asks for confirmation before a level beyond the plan limits', async () => {
    usePool.getState().applySnapshot(snapshot({ plan: { min_test_level: 'change-only', max_test_level: 'affected' } }));
    render(steps());
    click(chip('stage-1'));
    choose('Testing level', 'beyond');
    expect(options('Level beyond plan limits')).toEqual(['hotfix', 'full']);
    choose('Level beyond plan limits', 'full');
    click(button('Save level'));
    expect(postCmd).not.toHaveBeenCalled();
    expect(host.querySelector('.plevel-confirm')?.textContent).toContain("Full is beyond this plan's limits (Change only – Affected)");
    click(button('Back'));
    expect(host.querySelector('.plevel-confirm')).toBeNull();
    click(button('Save level'));
    await act(async () => { click(button('Set beyond limits')); await Promise.resolve(); });
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', expect.objectContaining({
      kind: 'plan-edit-stage', stage_id: 'stage-1', test_level: 'full',
    }));
  });

  it('returns a step to the plan default', async () => {
    usePool.getState().applySnapshot(snapshot({ own: { test_level: 'full' as TestLevel, test_level_set_by: { role: 'user' } } }));
    render(steps());
    expect(chip('stage-1').title).toContain('Testing: Full (set by you)');
    click(chip('stage-1'));
    expect((host.querySelector('select[aria-label="Testing level"]') as HTMLSelectElement).value).toBe('full');
    choose('Testing level', 'default');
    await act(async () => { click(button('Save level')); await Promise.resolve(); });
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', {
      kind: 'plan-edit-stage', run_id: 'run-1', stage_id: 'stage-1', clear_test_level: true, test_level_reason: '',
    });
  });
});

describe('plan settings testing levels', () => {
  it('shows the default, min and max levels with their sources', () => {
    usePool.getState().applySnapshot(snapshot({ workspace: { min_test_level: 'change-only' }, plan: { test_level: 'affected' } }));
    const run = usePool.getState().runs.find((candidate) => candidate.id === 'run-1')!;
    render(<PlanSettingsPanel run={run} onClose={() => {}} />);
    const effective = (field: string) => host.querySelector(`.tset[data-layer="plan"] [data-field="${field}"] .tset-effective`)?.textContent;
    expect(effective('test_level')).toBe('Affected (from plan)');
    expect(effective('min_test_level')).toBe('Change only (from workspace)');
    expect(effective('max_test_level')).toBe('Full (built-in default)');
  });

  it('shows and sets the check command limits, 0 = off', () => {
    usePool.getState().applySnapshot(snapshot({ workspace: { no_output_minutes: 45 }, plan: { command_limit_minutes: 0 } }));
    const run = usePool.getState().runs.find((candidate) => candidate.id === 'run-1')!;
    render(<PlanSettingsPanel run={run} onClose={() => {}} />);
    const row = (field: string) => host.querySelector(`.tset[data-layer="plan"] [data-field="${field}"]`)!;
    const effective = (field: string) => row(field).querySelector('.tset-effective')?.textContent;
    expect(row('no_output_minutes').querySelector('label')?.textContent).toBe('Stop a check command silent for');
    expect(effective('no_output_minutes')).toBe('45 min (from workspace)');
    expect(effective('command_limit_minutes')).toBe('Off (from plan)');
    const select = row('no_output_minutes').querySelector('select')!;
    expect([...select.options].map((option) => option.textContent)).toContain('Follow workspace (45 min)');
    expect([...select.options].map((option) => option.value)).toContain('0');
    expect(select.querySelector('option[value="0"]')?.textContent).toBe('Off');
    act(() => {
      select.value = '90';
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });
    expect(effective('no_output_minutes')).toBe('90 min (from plan)');
    const settings = vi.mocked(postCmd).mock.calls.map(([, command]) => command as { kind: string; settings?: { testing?: unknown } })
      .filter((command) => command.kind === 'run-set-settings');
    expect(settings.at(-1)?.settings?.testing).toEqual({ command_limit_minutes: 0, no_output_minutes: 90 });
    // The default, built in.
    expect(resolveTesting([]).no_output_minutes).toEqual({ value: 20, source: 'built-in' });
    expect(resolveTesting([]).command_limit_minutes).toEqual({ value: 0, source: 'built-in' });
    expect(withLayerValue({ command_limit_minutes: 30 }, 'no_output_minutes', 0)).toEqual({ command_limit_minutes: 30, no_output_minutes: 0 });
    expect(withLayerValue({ no_output_minutes: 0 }, 'no_output_minutes', null)).toEqual({});
  });
});
