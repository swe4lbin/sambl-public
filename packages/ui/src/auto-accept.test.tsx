// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SettingsModal } from './SettingsModal';
import { PlanSettingsPanel, planSettingsSummary } from './PlanSettingsPanel';
import { StepPanel } from './StepPanel';
import { KnowledgePanel } from './KnowledgePanel';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS, effectiveAutoAcceptKnowledge, effectiveAutoAcceptStages, type PlanSettings, type RunSummary } from './runs-model';
import type { KnowledgeEntry, Snapshot } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(() => new Promise(() => {})),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));
import { postCmd } from './daemon';

const { setPlanSettings: realSetPlanSettings } = usePool.getState();
let host: HTMLDivElement;
let root: Root;
const commands = () => vi.mocked(postCmd).mock.calls.map(([, params]) => params);
const render = (node: React.ReactNode) => act(() => root.render(node));
const click = (el: HTMLElement) => act(() => el.dispatchEvent(new MouseEvent('click', { bubbles: true })));

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  usePool.setState({
    core: new PanePoolCore(), runId: 'run-1', view: 'orch', conn: 'live', connReason: null, snapshotCursor: -1,
    runs: [], stages: [], runStages: {}, attention: [], messages: [], attempts: [], agents: [], paneMeta: {},
    knowledge: [], knowledgeProposals: [], knowledgeWorkspace: null, knowledgeErrors: {},
    globalSettings: DEFAULT_GLOBAL_SETTINGS, globalSettingsError: null, planSettingsErrors: {}, settingsOpen: false,
    ensureOrchestrator: vi.fn(), stageEdit: vi.fn(), setPlanSettings: realSetPlanSettings,
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('effective auto-accept', () => {
  it('follows the plan override, then the global setting, and is off for legacy settings', () => {
    const on = { ...DEFAULT_GLOBAL_SETTINGS, auto_accept_stages: true, auto_accept_knowledge: true };
    expect(effectiveAutoAcceptStages(DEFAULT_PLAN_SETTINGS, {})).toBe(false);
    expect(effectiveAutoAcceptKnowledge(undefined, undefined)).toBe(false);
    expect(effectiveAutoAcceptStages(DEFAULT_PLAN_SETTINGS, on)).toBe(true);
    expect(effectiveAutoAcceptStages({ ...DEFAULT_PLAN_SETTINGS, auto_accept_stages: null }, on)).toBe(true);
    expect(effectiveAutoAcceptStages({ ...DEFAULT_PLAN_SETTINGS, auto_accept_stages: false }, on)).toBe(false);
    expect(effectiveAutoAcceptKnowledge({ ...DEFAULT_PLAN_SETTINGS, auto_accept_knowledge: true }, DEFAULT_GLOBAL_SETTINGS)).toBe(true);
  });
});

describe('global auto-accept switches', () => {
  const switchFor = (label: string) => {
    const name = [...host.querySelectorAll('.switch-row > span')].find((el) => el.textContent === label);
    const button = name?.parentElement?.querySelector<HTMLButtonElement>('button[role=switch]');
    if (!button) throw new Error(`Missing switch: ${label}`);
    return button;
  };
  const help = (button: HTMLButtonElement) => document.getElementById(button.getAttribute('aria-describedby')!)?.textContent ?? '';

  it('sends settings-set with the toggled value and keeps the others', () => {
    usePool.setState({ settingsOpen: true, globalSettings: { ...DEFAULT_GLOBAL_SETTINGS, default_cli: 'claude', claude_skip_permissions: true } });
    render(<SettingsModal />);
    const stages = switchFor('Auto-accept proposed stages');
    const knowledge = switchFor('Auto-accept knowledge proposals');
    expect(stages.getAttribute('aria-checked')).toBe('false');
    expect(knowledge.getAttribute('aria-checked')).toBe('false');
    expect(help(stages)).toContain('step start still decides when they start');
    expect(help(knowledge)).toContain('secret scan');

    click(stages);
    expect(commands().at(-1)).toEqual({ kind: 'settings-set', settings: {
      ...DEFAULT_GLOBAL_SETTINGS, default_cli: 'claude', claude_skip_permissions: true, auto_accept_stages: true, auto_accept_knowledge: false,
    } });
    act(() => usePool.setState({ globalSettings: { ...usePool.getState().globalSettings, auto_accept_knowledge: true } }));
    expect(switchFor('Auto-accept knowledge proposals').getAttribute('aria-checked')).toBe('true');
    click(switchFor('Auto-accept knowledge proposals'));
    expect(commands().at(-1)).toEqual({ kind: 'settings-set', settings: {
      ...DEFAULT_GLOBAL_SETTINGS, default_cli: 'claude', claude_skip_permissions: true, auto_accept_stages: false, auto_accept_knowledge: false,
    } });
  });

  it('is disabled offline and applies in place in demo mode', () => {
    usePool.setState({ settingsOpen: true, conn: 'offline' });
    render(<SettingsModal />);
    expect(switchFor('Auto-accept proposed stages').disabled).toBe(true);
    expect(switchFor('Auto-accept knowledge proposals').disabled).toBe(true);

    act(() => usePool.setState({ conn: 'demo' }));
    click(switchFor('Auto-accept proposed stages'));
    expect(commands()).toEqual([]);
    expect(usePool.getState().globalSettings.auto_accept_stages).toBe(true);
    expect(switchFor('Auto-accept proposed stages').getAttribute('aria-checked')).toBe('true');
  });
});

describe('plan auto-accept overrides', () => {
  const plan = (settings: PlanSettings = DEFAULT_PLAN_SETTINGS): RunSummary => ({ id: 'run-1', title: 'Plan', root: 'C:/repo', attention: 0, artifacts: 0, settings });
  const field = (label: string) => {
    const name = [...host.querySelectorAll('.ps-name')].find((item) => item.textContent === label);
    const container = name?.closest<HTMLElement>('.ps-field');
    if (!container) throw new Error(`Missing field: ${label}`);
    return container;
  };
  const option = (label: string, text: string) => {
    const button = [...field(label).querySelectorAll('button')].find((item) => item.textContent === text);
    if (!button) throw new Error(`Missing option: ${label} / ${text}`);
    return button;
  };
  const pressed = (label: string) => [...field(label).querySelectorAll('button')].find((item) => item.getAttribute('aria-pressed') === 'true')?.textContent;
  const helpOf = (label: string) => field(label).querySelector('.ps-help')?.textContent;
  const STAGES = 'Auto-accept proposed stages';
  const KNOWLEDGE = 'Auto-accept knowledge';

  it('inherit shows the global value; On and Off send the override; Inherit clears it', () => {
    const setPlanSettings = vi.fn();
    usePool.setState({ runs: [plan()], setPlanSettings, globalSettings: { ...DEFAULT_GLOBAL_SETTINGS, auto_accept_stages: true } });
    render(<PlanSettingsPanel run={plan()} onClose={() => {}} />);
    expect(pressed(STAGES)).toBe('Inherit');
    expect(pressed(KNOWLEDGE)).toBe('Inherit');
    expect(helpOf(STAGES)).toMatch(/^Inherits Settings: On\./);
    expect(helpOf(KNOWLEDGE)).toMatch(/^Inherits Settings: Off\./);

    click(option(STAGES, 'Off'));
    expect(setPlanSettings).toHaveBeenLastCalledWith('run-1', expect.objectContaining({ auto_accept_stages: false, auto_accept_knowledge: null, start_policy: 'auto' }));
    click(option(KNOWLEDGE, 'On'));
    expect(setPlanSettings).toHaveBeenLastCalledWith('run-1', expect.objectContaining({ auto_accept_stages: false, auto_accept_knowledge: true }));

    // An override shows no inherited value; Inherit clears it.
    const overridden = plan({ ...DEFAULT_PLAN_SETTINGS, auto_accept_stages: true });
    usePool.setState({ runs: [overridden] });
    render(<PlanSettingsPanel key="overridden" run={overridden} onClose={() => {}} />);
    expect(pressed(STAGES)).toBe('On');
    expect(helpOf(STAGES)).not.toContain('Inherits');
    click(option(STAGES, 'Inherit'));
    expect(setPlanSettings).toHaveBeenLastCalledWith('run-1', expect.objectContaining({ auto_accept_stages: null }));
  });

  it('is disabled offline and applies in place in demo mode', () => {
    usePool.setState({ runs: [plan()], conn: 'offline' });
    render(<PlanSettingsPanel run={plan()} onClose={() => {}} />);
    expect(option(STAGES, 'On').disabled).toBe(true);
    expect(option(KNOWLEDGE, 'Off').disabled).toBe(true);

    act(() => usePool.setState({ conn: 'demo' }));
    click(option(KNOWLEDGE, 'On'));
    expect(commands()).toEqual([]);
    expect(usePool.getState().runs[0].settings.auto_accept_knowledge).toBe(true);
  });

  it('leaves plans with nothing set looking unchanged', () => {
    expect(planSettingsSummary(DEFAULT_PLAN_SETTINGS, 'omp')).toEqual(['OMP', 'Fresh workers', 'Close finished']);
    expect(planSettingsSummary({ ...DEFAULT_PLAN_SETTINGS, auto_accept_stages: true, auto_accept_knowledge: false }, 'omp'))
      .toEqual(planSettingsSummary(DEFAULT_PLAN_SETTINGS, 'omp'));
  });
});

describe('auto-accepted markers', () => {
  const wireStage = (id: string, extra: Record<string, unknown> = {}) => ({
    id, run_id: 'run-1', kind: 'implementor', title: `Step ${id}`, status: 'queued', done_items: 0, total_items: 0,
    accepted: true, progress: 0, gate: false, proposed_by: 'agent', ...extra,
  });
  function snapshot(stages: ReturnType<typeof wireStage>[], knowledge: KnowledgeEntry[] = []): Snapshot {
    return {
      cursor: 1,
      runs: [{ id: 'run-1', title: 'Plan', status: 'running', root: 'C:/src/booking', archived: false, pipeline: { stages: stages.map((s) => s.id) }, settings: DEFAULT_PLAN_SETTINGS }],
      stages, knowledge, knowledge_proposals: [], attention: [],
      workspaces: [], workspace_settings: [], agents: [], panes: [], artifacts: [], attempts: [], messages: [],
    } as unknown as Snapshot;
  }

  it('marks stages the daemon accepted automatically, and only those', () => {
    usePool.getState().applySnapshot(snapshot([wireStage('st-auto', { auto_accepted: true }), wireStage('st-user', { proposed_by: 'human' }), wireStage('st-pending', { accepted: false })]));
    const stages = usePool.getState().stages;
    expect(stages.find((s) => s.id === 'st-auto')?.autoAccepted).toBe(true);
    expect(stages.find((s) => s.id === 'st-user')).not.toHaveProperty('autoAccepted');
    // The Step tab shows the marker for the selected step.
    const marker = (id: string) => {
      render(<StepPanel stageId={id} paneId={null} onOpenStep={() => {}} onOpenTerminal={() => {}} onOpenChecks={() => {}} />);
      return host.querySelector(`[data-step="${id}"] .pauto`);
    };
    expect(marker('st-auto')?.textContent).toBe('Auto-accepted');
    expect(host.querySelectorAll('.pauto')).toHaveLength(1);
    expect(marker('st-user')).toBeNull();
    expect(marker('st-pending')).toBeNull();
  });

  it('marks knowledge entries accepted automatically, and only those', () => {
    const DAY = 24 * 60 * 60 * 1000;
    const at = String(Date.now() - DAY);
    const entry = (id: string, accepted_by: KnowledgeEntry['accepted_by']): KnowledgeEntry => ({
      id, workspace_id: 'root:c:/src/booking', section: 'run', title: `Title ${id}`, body: `Body ${id}`, status: 'active', version: 1,
      author: { role: 'worker', agent_id: 'attempt-1' }, accepted_by, source: { run_id: 'run-1' }, created_at: at, updated_at: at, verified_at: at,
    });
    usePool.getState().applySnapshot(snapshot([], [entry('kn-auto', { role: 'auto' }), entry('kn-orch', { role: 'orchestrator', agent_id: 'agent-orch' })]));
    usePool.getState().openKnowledge('root:c:/src/booking');
    render(<KnowledgePanel />);
    const card = (id: string) => host.querySelector<HTMLElement>(`[data-entry="${id}"]`)!;
    expect(card('kn-auto').querySelector('.kn-auto')?.textContent).toBe('auto-accepted');
    expect(card('kn-auto').querySelector('.kn-meta')?.textContent).toContain('accepted by auto-accept');
    expect(card('kn-orch').querySelector('.kn-auto')).toBeNull();
    expect(card('kn-orch').querySelector('.kn-meta')?.textContent).toContain('accepted by orchestrator agent-orch');
  });
});
