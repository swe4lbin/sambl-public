// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { OrchView } from './OrchView';
import { APPLIES_LINE } from './PlanSliders';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS, type PlanSettings, type RunSummary } from './runs-model';
import { applyStops, durationText, measuredSteps } from './slider-model';
import { postCmd } from './daemon';
import type { SliderSuggestion, StageAttempt } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(() => new Promise(() => {})),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));
vi.mock('./PaneView', () => ({ PaneView: () => null }));

const MIN = 60_000;
const T0 = 1_790_000_000_000;
/** Normal / Brief me / Balanced / Up to 2, as a new plan starts. */
const STARTED: PlanSettings = applyStops({ ...DEFAULT_PLAN_SETTINGS }, { testing: 'normal', autonomy: 'brief-me', size: 'balanced', parallel: '2' });
const plan = (id: string, settings: PlanSettings = STARTED, sliderSuggestions: SliderSuggestion[] = []): RunSummary => ({
  id, title: `Plan ${id}`, root: 'C:/repo', attention: 0, artifacts: 0, settings, sliderSuggestions,
});
const attempt = (id: string, status: StageAttempt['status'], start: number, end: number | null, runId = 'a'): StageAttempt => ({
  id, number: 1, run_id: runId, stage_id: `st-${id}`, status,
  started_at: String(T0 + start * MIN), finished_at: end === null ? null : String(T0 + end * MIN),
});
const SUGGESTION: SliderSuggestion = {
  slider: 'testing', to: 'careful', by: 'agent-orch', created_at: String(T0),
  reason: 'Step 2 changes `src/billing/invoice-export.ts`, a risky path.',
};

let host: HTMLDivElement;
let root: Root;

function q<T extends HTMLElement = HTMLButtonElement>(selector: string): T {
  const el = host.querySelector<T>(selector);
  if (!el) throw new Error(`Missing element: ${selector}`);
  return el;
}
const chip = (slider: string) => q(`.pd-chip[data-slider="${slider}"]`);
const chipValue = (slider: string) => chip(slider).querySelector('b')?.textContent;
const pop = () => host.querySelector<HTMLElement>('.pd-pop');
const sent = () => vi.mocked(postCmd).mock.calls.map(([, params]) => params as Record<string, unknown>);
function press(key: string) {
  act(() => { document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })); });
}
async function flush() {
  for (let i = 0; i < 5; i += 1) await act(async () => { await Promise.resolve(); });
}
const render = () => act(() => root.render(<OrchView />));

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  usePool.setState({
    core: new PanePoolCore(), runId: 'a', view: 'orch', conn: 'live', connReason: null, snapshotCursor: -1,
    orchestratorPaneId: 'pane-orch', orchestratorSpawnPending: false, paneMeta: {}, messages: [], stages: [], agents: [], attempts: [],
    runs: [plan('a')], runStages: {}, attention: [], workspaceTesting: {},
    globalSettings: DEFAULT_GLOBAL_SETTINGS, planSettingsErrors: {}, planSettingsOpen: false, spawnTerminals: vi.fn(),
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
});

describe('plan header indicators', () => {
  it('shows the four sliders with their stops, and the settings line keeps only the rest', () => {
    render();
    const strip = q<HTMLElement>('.orch-head .pd-strip');
    expect(strip.getAttribute('aria-label')).toBe('Plan sliders');
    expect([...strip.querySelectorAll('.pd-chip[data-slider] span')].map((label) => label.textContent)).toEqual(['Testing', 'Autonomy', 'Step size', 'Parallel']);
    expect([...strip.querySelectorAll('.pd-chip[data-slider] b')].map((value) => value.textContent)).toEqual(['Normal', 'Brief me', 'Balanced', 'Up to 2']);
    expect(strip.querySelector('.pd-chip.custom')).toBeNull();
    expect(chip('autonomy').getAttribute('title')).toBe('Autonomy: Brief me. Click to change');
    expect(chip('testing').getAttribute('title')).toMatch(/^Testing: Normal \(Change only per stage, full \+ e2e before landing\)\. Click to change/);
    // The rest (agent CLI, workers, finished workers) ends the strip as one Agents chip.
    expect(strip.lastElementChild?.classList.contains('orch-settings-summary')).toBe(true);
    expect(q('.orch-settings-summary').getAttribute('aria-label')).toBe('Plan settings: OMP · Fresh workers · Close finished');
    expect(host.querySelector('.orch-testing-line')).toBeNull();
  });

  it('reads Custom in the warning colour when the settings match no stop', () => {
    usePool.setState({ runs: [plan('a', { ...STARTED, max_workers: 6, start_policy: 'manual' })] });
    render();
    expect(chipValue('parallel')).toBe('Custom');
    expect(chip('parallel').classList.contains('custom')).toBe(true);
    expect(chipValue('autonomy')).toBe('Custom');
    expect(chip('parallel').getAttribute('title')).toBe('Parallel: Custom (custom). Click to change');
    expect(chip('size').classList.contains('custom')).toBe(false);
  });
});

describe('plan header slider popover', () => {
  it('opens in place on click, focuses the slider, and Esc closes it back to the indicator', () => {
    render();
    expect(pop()).toBeNull();
    act(() => chip('size').click());
    expect(chip('size').getAttribute('aria-expanded')).toBe('true');
    expect(pop()?.getAttribute('aria-label')).toBe('Step size');
    expect(pop()?.querySelector('.pd-range')).toBe(document.activeElement);
    expect(pop()?.querySelector('.pd-range')?.getAttribute('aria-valuetext')).toBe('Balanced');
    expect(pop()?.querySelector('.pd-pop-foot')?.textContent).toBe(APPLIES_LINE);
    expect(APPLIES_LINE).toBe('Applies to steps that haven’t started. The orchestrator is told.');

    // Another indicator swaps the slider; clicking the open one closes it.
    act(() => chip('parallel').click());
    expect(pop()?.getAttribute('aria-label')).toBe('Parallel');
    expect(chip('size').getAttribute('aria-expanded')).toBe('false');
    press('Escape');
    expect(pop()).toBeNull();
    expect(document.activeElement).toBe(chip('parallel'));
    act(() => chip('parallel').click());
    act(() => chip('parallel').click());
    expect(pop()).toBeNull();
  });

  it('Esc in the narrow drawer closes the slider, not the drawer', () => {
    vi.stubGlobal('matchMedia', (query: string) => ({ matches: query.includes('900px'), media: query, addEventListener: () => {}, removeEventListener: () => {} }));
    render();
    act(() => q('.orch-plan-toggle').click());
    expect(host.querySelector('.plan-panel.is-drawer')).not.toBeNull();
    expect(host.querySelector('.orch-head .pd-strip')).not.toBeNull();
    act(() => chip('testing').click());
    press('Escape');
    expect(pop()).toBeNull();
    expect(host.querySelector('.plan-panel.is-drawer')).not.toBeNull();
  });

  it('moving it writes the plan settings like Plan settings does', async () => {
    render();
    act(() => chip('parallel').click());
    act(() => q(`.pd-pop .pd-tick[data-stop="4"]`).click());
    await flush();
    expect(sent()).toEqual([{ kind: 'run-set-settings', run_id: 'a', settings: { ...STARTED, max_workers: 4, worktree_policy: 'isolated' } }]);
    // Shown at once, before the snapshot confirms it.
    expect(chipValue('parallel')).toBe('Up to 4');

    act(() => chip('autonomy').click());
    press('ArrowLeft');
    await flush();
    expect(sent()[1]).toEqual({ kind: 'run-set-settings', run_id: 'a', settings: {
      ...STARTED, max_workers: 4, worktree_policy: 'isolated',
      start_policy: 'auto', auto_accept_stages: false, auto_accept_knowledge: false, claude_skip_permissions: false,
      claude_permission_mode: 'default',
    } });
    expect(chipValue('autonomy')).toBe('Ask on changes');
  });

  it('a refusal snaps the indicator back', async () => {
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('plan is archived'));
    render();
    act(() => chip('size').click());
    act(() => q(`.pd-pop .pd-tick[data-stop="focused"]`).click());
    await flush();
    expect(chipValue('size')).toBe('Balanced');
    expect(q('.settings-error').textContent).toContain('plan is archived');
  });

  it('is read-only while disconnected', () => {
    usePool.setState({ conn: 'offline' });
    render();
    act(() => chip('size').click());
    expect(pop()?.querySelector<HTMLInputElement>('.pd-range')?.disabled).toBe(true);
  });
});

describe('measured step times', () => {
  it('shows the typical and longest successful step under Step size, and the peak under Parallel', () => {
    usePool.setState({ attempts: [
      attempt('1', 'succeeded', 0, 30),
      attempt('2', 'succeeded', 10, 44),
      attempt('3', 'failed', 20, 90),
      attempt('4', 'succeeded', 50, 108),
      attempt('5', 'succeeded', 0, 500, 'other-plan'),
    ] });
    render();
    act(() => chip('size').click());
    expect(q('.pd-measured').textContent).toBe('This plan so far: typical step 34 min · longest 58 min');
    act(() => chip('parallel').click());
    expect(q('.pd-measured').textContent).toBe('This plan so far: at most 3 workers at once');
    act(() => chip('testing').click());
    expect(host.querySelector('.pd-measured')).toBeNull();
  });

  it('is hidden while the plan has no finished attempts', () => {
    usePool.setState({ attempts: [{ ...attempt('1', 'running', 0, null), finished_at: undefined }] });
    render();
    act(() => chip('size').click());
    expect(host.querySelector('.pd-measured')).toBeNull();
    act(() => chip('parallel').click());
    expect(host.querySelector('.pd-measured')).toBeNull();
  });

  it('measures medians, peaks and running attempts', () => {
    const now = T0 + 100 * MIN;
    expect(measuredSteps([], 'a', now)).toBeNull();
    expect(measuredSteps([attempt('1', 'running', 0, null)], 'a', now)).toBeNull();
    // Only a failure finished: no step times, but the peak still counts.
    expect(measuredSteps([attempt('1', 'failed', 0, 5), attempt('2', 'running', 2, null)], 'a', now))
      .toEqual({ typicalMs: null, longestMs: null, peakWorkers: 2 });
    // Odd count: the middle one; back to back is one at a time.
    expect(measuredSteps([attempt('1', 'succeeded', 0, 10), attempt('2', 'succeeded', 10, 30), attempt('3', 'succeeded', 30, 70)], 'a', now))
      .toEqual({ typicalMs: 20 * MIN, longestMs: 40 * MIN, peakWorkers: 1 });
    // ISO times (demo data) work too; an attempt that never started is skipped.
    expect(measuredSteps([
      { run_id: 'a', status: 'succeeded', started_at: new Date(T0).toISOString(), finished_at: new Date(T0 + 12 * MIN).toISOString() },
      { run_id: 'a', status: 'cancelled', started_at: null, finished_at: String(T0) },
    ], 'a', now)).toEqual({ typicalMs: 12 * MIN, longestMs: 12 * MIN, peakWorkers: 1 });
    expect([durationText(20_000), durationText(34 * MIN), durationText(119 * MIN), durationText(125 * MIN), durationText(180 * MIN)])
      .toEqual(['under 1 min', '34 min', '119 min', '2 h 5 min', '3 h']);
  });
});

describe('orchestrator suggestion banner', () => {
  it('names the move and the reason, and marks the matching indicator', () => {
    usePool.setState({ runs: [plan('a', STARTED, [SUGGESTION])] });
    render();
    const banner = q<HTMLElement>('.pd-suggest');
    expect(banner.querySelector('p b')?.textContent).toBe('Orchestrator suggests Testing → Careful.');
    expect(banner.querySelector('p')?.textContent).toBe('Orchestrator suggests Testing → Careful. Step 2 changes src/billing/invoice-export.ts, a risky path.');
    expect(banner.querySelector('code')?.textContent).toBe('src/billing/invoice-export.ts');
    expect([...banner.querySelectorAll('button')].map((button) => button.textContent)).toEqual(['Use Careful', 'Keep Normal']);
    expect(chip('testing').classList.contains('suggested')).toBe(true);
    expect(chip('autonomy').classList.contains('suggested')).toBe(false);
  });

  it('Use applies and Keep dismisses through the daemon', async () => {
    usePool.setState({ runs: [plan('a', STARTED, [SUGGESTION, { ...SUGGESTION, slider: 'parallel', to: '1', reason: 'Steps edit the same files.' }])] });
    render();
    const banners = () => [...host.querySelectorAll<HTMLElement>('.pd-suggest')];
    expect(banners().map((banner) => banner.dataset.slider)).toEqual(['testing', 'parallel']);
    expect(banners()[1].querySelectorAll('button')[0].textContent).toBe('Use One at a time');
    act(() => banners()[0].querySelector('button')!.click());
    await flush();
    act(() => banners()[1].querySelectorAll('button')[1].click());
    await flush();
    expect(sent()).toEqual([
      { kind: 'run-resolve-slider-suggestion', run_id: 'a', slider: 'testing', apply: true },
      { kind: 'run-resolve-slider-suggestion', run_id: 'a', slider: 'parallel', apply: false },
    ]);
  });

  it('shows a refusal beside the banner', async () => {
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('no open testing suggestion'));
    usePool.setState({ runs: [plan('a', STARTED, [SUGGESTION])] });
    render();
    act(() => q('.pd-suggest button').click());
    await flush();
    expect(q('.pd-suggest [role="alert"]').textContent).toBe('Not applied: no open testing suggestion');
  });

  it('applies and dismisses locally in demo mode', async () => {
    usePool.setState({ conn: 'demo', runs: [plan('a', STARTED, [SUGGESTION])] });
    render();
    act(() => q('.pd-suggest button').click());
    await flush();
    expect(sent()).toEqual([]);
    expect(host.querySelector('.pd-suggest')).toBeNull();
    expect(chipValue('testing')).toBe('Careful');
    expect(chip('testing').classList.contains('suggested')).toBe(false);
  });

  it('ignores a suggestion for a stop this UI does not know', () => {
    usePool.setState({ runs: [plan('a', STARTED, [{ ...SUGGESTION, to: 'paranoid' }])] });
    render();
    expect(host.querySelector('.pd-suggest')).toBeNull();
  });
});
