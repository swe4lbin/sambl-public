/**
 * slider-model: the four plan sliders (Testing, Autonomy, Step size,
 * Parallel) as presets over plan settings. A stop writes a fixed set of plan
 * settings (mirrors `sambl_wire::PlanSlider::apply`); a slider's position is
 * derived from the plan's effective settings, so no plan stores one. Values
 * that match no stop read as Custom. Only a workspace stores where a new
 * plan's sliders start (`plan_slider_defaults`).
 */
import { presetTesting, resolveTesting, type EffectiveTesting, type PlanPreset, type TestingLayer, type TestingSettings } from './testing-model';
import type { PlanSettings } from './runs-model';
import type { AutonomyStop, ClaudePermissionMode, PlanSlider, PlanSliderDefaults, PlanningGranularity, StartPolicy, WorktreePolicy } from './wire/snapshot';

export type SliderId = PlanSlider;

export interface SliderStop {
  /** The stop's name as the daemon stores it (`ask-on-changes`, `2`). */
  name: string;
  label: string;
  /** What the stop means for the plan, shown under the slider. */
  line: string;
  /** A second line under `line`, when the stop also changes how the agents behave. */
  note?: string;
}

export interface SliderDef {
  id: SliderId;
  label: string;
  stops: SliderStop[];
}

const askNote = 'Claude Code asks before running commands (default permission mode), even with auto mode on.';
const parallelLine = (workers: number) => `Up to ${workers} workers at once, each in its own worktree. Steps that edit the same files still run in order.`;

export const SLIDERS: SliderDef[] = [
  { id: 'testing', label: 'Testing', stops: [
    { name: 'hotfix', label: 'Hotfix', line: 'Each step builds and runs one test that reproduces the bug. Full suites run after landing.' },
    { name: 'normal', label: 'Normal', line: 'Each step runs build, lint, its new tests and the tests of the modules it touched. Full suites + e2e before landing.' },
    { name: 'careful', label: 'Careful', line: 'Each step runs at least the full suites of the packages it changed. Full suites + e2e before landing.' },
    { name: 'release', label: 'Release', line: 'Every step runs all suites, e2e and real-agent checks. For changes you can’t afford to get wrong.' },
  ] },
  { id: 'autonomy', label: 'Autonomy', stops: [
    { name: 'ask-first', label: 'Ask first', line: 'You start every step yourself, and approve new steps and knowledge.', note: askNote },
    { name: 'ask-on-changes', label: 'Ask on changes', line: 'Approved steps start on their own. New steps and knowledge wait for you.', note: askNote },
    { name: 'brief-me', label: 'Brief me', line: 'New steps and knowledge are accepted on their own. Only real decisions reach you, as briefs.' },
    { name: 'full-auto', label: 'Full auto', line: 'Like Brief me, and Claude Code also skips its permission prompts in this plan.' },
  ] },
  { id: 'size', label: 'Step size', stops: [
    { name: 'broad', label: 'Broad', line: 'Fewer, bigger steps, each a whole deliverable. Less overhead; one slow step holds up more.' },
    { name: 'balanced', label: 'Balanced', line: 'Steps with one clear, checkable outcome each.' },
    { name: 'focused', label: 'Focused', line: 'Many small steps with narrow outcomes. Easy to review; more workers to start.' },
  ] },
  { id: 'parallel', label: 'Parallel', stops: [
    { name: '1', label: 'One at a time', line: 'One worker at a time, in order. No merges between steps.' },
    { name: '2', label: 'Up to 2', line: parallelLine(2) },
    { name: '3', label: 'Up to 3', line: parallelLine(3) },
    { name: '4', label: 'Up to 4', line: parallelLine(4) },
  ] },
];

export const SLIDER: Record<SliderId, SliderDef> = Object.fromEntries(SLIDERS.map((slider) => [slider.id, slider])) as Record<SliderId, SliderDef>;

/** A stop's index on its slider, or Custom. */
export type SliderPosition = number | 'custom';
export type SliderPositions = Record<SliderId, SliderPosition>;

export const CUSTOM_LABEL = 'Custom';
export const CUSTOM_LINE = 'Changed under Advanced. Move the slider to use a preset again.';

/** Where a new plan's sliders start when its workspace sets no defaults. */
export const FALLBACK_STOPS: Record<SliderId, string> = { testing: 'normal', autonomy: 'brief-me', size: 'balanced', parallel: '2' };

/** The stop's index by name (`'Ask on changes'` and `'ask-on-changes'` both work); -1 when none. */
export function stopIndex(slider: SliderId, name: string): number {
  const wanted = name.trim().toLowerCase().replace(/[_ ]/g, '-');
  return SLIDER[slider].stops.findIndex((stop) => stop.name === wanted || stop.label.toLowerCase().replace(/ /g, '-') === wanted);
}

const stopOf = (slider: SliderId, stop: number | string): SliderStop => {
  const index = typeof stop === 'number' ? stop : stopIndex(slider, stop);
  const found = SLIDER[slider].stops[index];
  if (!found) throw new Error(`unknown ${slider} stop '${stop}'`);
  return found;
};

/**
 * The plan settings with one stop's values written (the plan layer), as
 * `PlanSlider::apply` writes them:
 * - Testing: the preset's testing layer replaces the plan's (Normal clears it).
 * - Autonomy: start policy, both auto-accepts, Claude Code's skip permissions and
 *   its permission mode (Ask first and Ask on changes pin `default`; the others
 *   clear it, so panes start in the user's own Claude default).
 * - Step size: the planning granularity.
 * - Parallel: `max_workers`; 1 isolates a worker only when busy, 2..4 always.
 */
export function applyStop(slider: SliderId, stop: number | string, settings: PlanSettings): PlanSettings {
  const name = stopOf(slider, stop).name;
  switch (slider) {
    case 'testing':
      return { ...settings, testing: presetTesting(name as PlanPreset) ?? {} };
    case 'autonomy': {
      const accepts = name === 'brief-me' || name === 'full-auto';
      return {
        ...settings,
        start_policy: name === 'ask-first' ? 'manual' : 'auto',
        auto_accept_stages: accepts,
        auto_accept_knowledge: accepts,
        claude_skip_permissions: name === 'full-auto',
        // undefined is left out of the command: the daemon reads no pin.
        claude_permission_mode: name === 'ask-first' || name === 'ask-on-changes' ? 'default' : undefined,
      };
    }
    case 'size':
      return { ...settings, granularity: name as PlanningGranularity };
    case 'parallel': {
      const workers = Number(name);
      return { ...settings, max_workers: workers, worktree_policy: workers === 1 ? 'auto-when-busy' : 'isolated' };
    }
  }
}

/** Every slider's stop written, in slider order. */
export function applyStops(settings: PlanSettings, stops: Partial<Record<SliderId, number | string>>): PlanSettings {
  return SLIDERS.reduce((next, slider) => {
    const stop = stops[slider.id];
    return stop === undefined ? next : applyStop(slider.id, stop, next);
  }, settings);
}

/** What the plan's sliders read through: the layers and app settings above the plan. */
export interface SliderContext {
  /** The testing layers above the plan's, least specific first (Settings, workspace). */
  above: TestingLayer[];
  /** App-wide values a plan follows while it sets none of its own. */
  global: {
    auto_accept_stages?: boolean;
    auto_accept_knowledge?: boolean;
    claude_skip_permissions?: boolean;
    /** The Claude Code permission mode Settings pins; unset = none. */
    claude_permission_mode?: ClaudePermissionMode | null;
    /** MiB per pane; null = the daemon's automatic cap, 0 = none. */
    memory_limit_mb?: number | null;
  };
}

/** The testing values the Testing slider reads. Budgets and the over-budget multiple stay out of it. */
export interface SliderTesting {
  test_level: string;
  min_test_level: string;
  max_test_level: string;
  final_verification_mode: string;
  final_verification_when: string;
  real_agent_checks: string;
}

const TESTING_KEYS: (keyof SliderTesting)[] = ['test_level', 'min_test_level', 'max_test_level', 'final_verification_mode', 'final_verification_when', 'real_agent_checks'];

const sliderTesting = (effective: EffectiveTesting): SliderTesting =>
  Object.fromEntries(TESTING_KEYS.map((key) => [key, effective[key].value])) as unknown as SliderTesting;

/** A layer's own values of those fields; unset ones stay undefined. */
const ownTesting = (layer: TestingSettings | null | undefined): Partial<SliderTesting> => ({
  test_level: layer?.test_level ?? undefined,
  min_test_level: layer?.min_test_level ?? undefined,
  max_test_level: layer?.max_test_level ?? undefined,
  final_verification_mode: layer?.final_verification?.mode ?? undefined,
  final_verification_when: layer?.final_verification?.when ?? undefined,
  real_agent_checks: layer?.real_agent_checks ?? undefined,
});

const sameValues = <T extends object>(a: T, b: T) => (Object.keys({ ...a, ...b }) as (keyof T)[]).every((key) => a[key] === b[key]);

/** The values every slider reads, after the plan's settings are resolved against the layers above. */
export interface EffectiveSliderSettings {
  testing: SliderTesting;
  /** The plan's own testing values: when two stops resolve alike, the one the plan wrote wins. */
  ownTesting: Partial<SliderTesting>;
  /** What each Testing stop would make effective under the same layers above. */
  testingStops: SliderTesting[];
  start_policy: StartPolicy;
  auto_accept_stages: boolean;
  auto_accept_knowledge: boolean;
  claude_skip_permissions: boolean;
  /** The permission mode the plan's Claude panes pin: the plan's, else Settings'; null = none. */
  claude_permission_mode: ClaudePermissionMode | null;
  /** The plan's own pin: Brief me and Full auto clear it. */
  ownClaudePermissionMode: ClaudePermissionMode | null;
  granularity: PlanningGranularity;
  /** null = no limit. */
  max_workers: number | null;
  worktree_policy: WorktreePolicy;
  /** MiB per pane: the plan's, else Settings'; null = automatic, 0 = none. */
  memory_limit_mb: number | null;
}

export function effectiveSliderSettings(settings: PlanSettings, context: SliderContext): EffectiveSliderSettings {
  const { above, global } = context;
  return {
    testing: sliderTesting(resolveTesting([...above, ['plan', settings.testing]])),
    ownTesting: ownTesting(settings.testing),
    testingStops: SLIDER.testing.stops.map((stop) => sliderTesting(resolveTesting([...above, ['plan', presetTesting(stop.name as PlanPreset)]]))),
    start_policy: settings.start_policy,
    auto_accept_stages: settings.auto_accept_stages ?? global.auto_accept_stages ?? false,
    auto_accept_knowledge: settings.auto_accept_knowledge ?? global.auto_accept_knowledge ?? false,
    claude_skip_permissions: settings.claude_skip_permissions ?? global.claude_skip_permissions ?? false,
    claude_permission_mode: settings.claude_permission_mode ?? global.claude_permission_mode ?? null,
    ownClaudePermissionMode: settings.claude_permission_mode ?? null,
    granularity: settings.granularity,
    max_workers: settings.max_workers ?? null,
    worktree_policy: settings.worktree_policy ?? 'main',
    memory_limit_mb: settings.memory_limit_mb ?? global.memory_limit_mb ?? null,
  };
}

/** The autonomy values each Autonomy stop writes, in stop order. */
const AUTONOMY_VALUES: Record<AutonomyStop, [StartPolicy, boolean, boolean, boolean]> = {
  'ask-first': ['manual', false, false, false],
  'ask-on-changes': ['auto', false, false, false],
  'brief-me': ['auto', true, true, false],
  'full-auto': ['auto', true, true, true],
};

/**
 * The slider's stop whose values the plan's effective settings hold, else
 * Custom. Ask first and Ask on changes also need the panes pinned to
 * `default` (a plan from before the pin does not ask, so it reads Custom);
 * Brief me and Full auto need the plan's own pin cleared.
 */
export function positionOf(slider: SliderId, effective: EffectiveSliderSettings): SliderPosition {
  const stops = SLIDER[slider].stops;
  let index = -1;
  switch (slider) {
    case 'testing': {
      const own = stops.findIndex((stop) => sameValues(ownTesting(presetTesting(stop.name as PlanPreset)), effective.ownTesting));
      index = own >= 0 && sameValues(effective.testingStops[own], effective.testing)
        ? own
        : effective.testingStops.findIndex((values) => sameValues(values, effective.testing));
      break;
    }
    case 'autonomy': {
      const values = [effective.start_policy, effective.auto_accept_stages, effective.auto_accept_knowledge, effective.claude_skip_permissions];
      const pinned = (stop: AutonomyStop) => (stop === 'ask-first' || stop === 'ask-on-changes'
        ? effective.claude_permission_mode === 'default'
        : effective.ownClaudePermissionMode === null);
      index = stops.findIndex((stop) => AUTONOMY_VALUES[stop.name as AutonomyStop].every((value, i) => value === values[i]) && pinned(stop.name as AutonomyStop));
      break;
    }
    case 'size':
      index = stops.findIndex((stop) => stop.name === effective.granularity);
      break;
    case 'parallel':
      index = stops.findIndex((stop) => {
        const workers = Number(stop.name);
        return effective.max_workers === workers && effective.worktree_policy === (workers === 1 ? 'auto-when-busy' : 'isolated');
      });
      break;
  }
  return index >= 0 ? index : 'custom';
}

export function positionsOf(effective: EffectiveSliderSettings): SliderPositions {
  return Object.fromEntries(SLIDERS.map((slider) => [slider.id, positionOf(slider.id, effective)])) as SliderPositions;
}

/** "Brief me", or "Custom". */
export const positionLabel = (slider: SliderId, position: SliderPosition) =>
  position === 'custom' ? CUSTOM_LABEL : SLIDER[slider].stops[position].label;

/** The line under a slider: its stop's consequence, or how to leave Custom. */
export const consequenceOf = (slider: SliderId, position: SliderPosition) =>
  position === 'custom' ? CUSTOM_LINE : SLIDER[slider].stops[position].line;

/** The stop's second line (how Claude Code behaves at the asking Autonomy stops); none for Custom. */
export const noteOf = (slider: SliderId, position: SliderPosition) =>
  position === 'custom' ? undefined : SLIDER[slider].stops[position].note;

/** "Testing Normal · Autonomy Brief me · Step size Balanced · Parallel Up to 2". */
export const positionsText = (positions: SliderPositions) =>
  SLIDERS.map((slider) => `${slider.label} ${positionLabel(slider.id, positions[slider.id])}`).join(' · ');

/** Where a new plan's sliders start: the workspace's defaults, else Normal / Brief me / Balanced / Up to 2. */
export function startStops(defaults?: PlanSliderDefaults | null): Record<SliderId, string> {
  const pick = (slider: SliderId, stored: string | number | null | undefined) =>
    stored != null && stopIndex(slider, String(stored)) >= 0 ? String(stored) : FALLBACK_STOPS[slider];
  return {
    testing: pick('testing', defaults?.testing),
    autonomy: pick('autonomy', defaults?.autonomy),
    size: pick('size', defaults?.size),
    parallel: pick('parallel', defaults?.parallel),
  };
}

/**
 * The workspace defaults that make these positions a new plan's start
 * (`workspace-set-plan-slider-defaults` replaces them whole). A Custom slider
 * keeps the workspace's current default for it.
 */
export function sliderDefaultsOf(positions: SliderPositions, current?: PlanSliderDefaults | null): PlanSliderDefaults {
  const name = (slider: SliderId) => {
    const position = positions[slider];
    return position === 'custom' ? undefined : SLIDER[slider].stops[position].name;
  };
  const next: PlanSliderDefaults = { ...current };
  const testing = name('testing');
  const autonomy = name('autonomy');
  const size = name('size');
  const parallel = name('parallel');
  if (testing) next.testing = testing as PlanPreset;
  if (autonomy) next.autonomy = autonomy as AutonomyStop;
  if (size) next.size = size as PlanningGranularity;
  if (parallel) next.parallel = Number(parallel);
  return next;
}

export interface SliderWarning {
  id: 'nobody-checks' | 'memory' | 'broad-parallel';
  title: string;
  body: string;
}

/** "13.9" for 14234 MiB: GB with at most one decimal. */
const gbText = (mb: number) => String(Math.round((mb / 1024) * 10) / 10);

/**
 * Risky combinations of the effective settings:
 * - steps auto-accepted while each runs at the hotfix level;
 * - max workers × the memory limit per pane above what the machine can
 *   commit (only with an explicit limit and a known commit limit);
 * - broad steps with 3 or more workers at once.
 */
export function sliderWarnings(effective: EffectiveSliderSettings, machine: { commitLimitMb?: number | null } = {}): SliderWarning[] {
  const warnings: SliderWarning[] = [];
  if (effective.auto_accept_stages && effective.testing.test_level === 'hotfix') {
    warnings.push({
      id: 'nobody-checks',
      title: 'Nobody checks this plan',
      body: 'New steps are accepted on their own, and each step only runs one test that reproduces the bug. Raise Testing, or lower Autonomy to Ask on changes.',
    });
  }
  const workers = effective.max_workers;
  const pane = effective.memory_limit_mb;
  const commit = machine.commitLimitMb;
  if (workers && pane && commit && workers * pane > commit) {
    warnings.push({
      id: 'memory',
      title: `${workers} workers can run this PC out of memory`,
      body: `Each worker may use up to ${gbText(pane)} GB, and ${workers} × ${gbText(pane)} GB is more than the ${gbText(commit)} GB this PC can commit. Lower the memory limit per pane under Advanced, or run fewer at once.`,
    });
  }
  if (workers !== null && workers >= 3 && effective.granularity === 'broad') {
    warnings.push({
      id: 'broad-parallel',
      title: 'Broad steps in parallel tend to collide',
      body: 'Bigger steps touch more files, so parallel workers more often need merge steps. Balanced steps run side by side more cleanly.',
    });
  }
  return warnings;
}

/**
 * The stop a Custom slider's thumb sits on: the nearest stop for Parallel
 * (its worker count, 1..4), else where a new plan starts.
 */
export function thumbOf(slider: SliderId, position: SliderPosition, effective?: EffectiveSliderSettings): number {
  if (position !== 'custom') return position;
  const workers = effective?.max_workers;
  if (slider === 'parallel' && workers) return Math.min(SLIDER.parallel.stops.length, Math.max(1, workers)) - 1;
  return stopIndex(slider, FALLBACK_STOPS[slider]);
}

/** What a plan's finished attempts measured, for the Step size and Parallel popovers. */
export interface MeasuredSteps {
  /** Median and longest duration of the succeeded attempts (ms); null when none succeeded. */
  typicalMs: number | null;
  longestMs: number | null;
  /** The most of the plan's attempts that ran at once. */
  peakWorkers: number;
}

/** The time fields `measuredSteps` reads: daemon epoch-ms strings, or ISO in demo data. */
export interface TimedAttempt {
  run_id: string;
  status: string;
  started_at?: string | null;
  finished_at?: string | null;
}

const timeOf = (value: string | null | undefined): number | undefined => {
  if (!value) return undefined;
  const ms = /^\d+$/.test(value) ? Number(value) : Date.parse(value);
  return Number.isFinite(ms) ? ms : undefined;
};

/**
 * The plan's measured step times and peak parallelism from its attempts
 * (the plan's own; subplans measure theirs). Null while no attempt of the
 * plan has finished. An attempt still running counts as running until `now`.
 */
export function measuredSteps(attempts: readonly TimedAttempt[], runId: string, now = Date.now()): MeasuredSteps | null {
  const own = attempts.filter((attempt) => attempt.run_id === runId);
  if (!own.some((attempt) => timeOf(attempt.finished_at) !== undefined)) return null;
  const durations = own
    .filter((attempt) => attempt.status === 'succeeded')
    .flatMap((attempt) => {
      const start = timeOf(attempt.started_at);
      const end = timeOf(attempt.finished_at);
      return start !== undefined && end !== undefined && end >= start ? [end - start] : [];
    })
    .sort((a, b) => a - b);
  const middle = durations.length >> 1;
  const typicalMs = !durations.length ? null
    : durations.length % 2 ? durations[middle] : Math.round((durations[middle - 1] + durations[middle]) / 2);
  // Sweep the start and end times; an end at the same instant as a start frees its slot first.
  const edges = own.flatMap((attempt) => {
    const start = timeOf(attempt.started_at);
    if (start === undefined) return [];
    const end = timeOf(attempt.finished_at) ?? (attempt.status === 'running' || attempt.status === 'created' ? now : undefined);
    return end !== undefined && end > start ? [[start, 1], [end, -1]] as [number, number][] : [];
  }).sort((a, b) => a[0] - b[0] || a[1] - b[1]);
  let running = 0;
  let peakWorkers = 0;
  for (const [, delta] of edges) {
    running += delta;
    peakWorkers = Math.max(peakWorkers, running);
  }
  return { typicalMs, longestMs: durations.length ? durations[durations.length - 1] : null, peakWorkers };
}

/** "34 min", "under 1 min", "2 h 5 min". */
export function durationText(ms: number): string {
  const minutes = Math.round(ms / 60_000);
  if (minutes < 1) return 'under 1 min';
  if (minutes < 120) return `${minutes} min`;
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  return rest ? `${hours} h ${rest} min` : `${hours} h`;
}
