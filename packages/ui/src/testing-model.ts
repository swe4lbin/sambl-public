/**
 * testing-model: stage testing levels, the plan's level range and the other
 * testing settings. Mirrors `sambl_wire::resolve_testing` (built-in ->
 * settings -> workspace -> plan; the most specific set value wins) so the UI
 * shows the same effective values and sources the daemon uses. The daemon
 * remains the authority: it refuses agents' levels outside the range.
 */
import type { FinalVerificationMode, FinalVerificationScope, FinalVerificationWhen, RealAgentChecks, TestLevel, TestLevelSetter, TestingSettings, TestingSource } from './wire/snapshot';

export type { FinalVerificationMode, FinalVerificationScope, FinalVerificationWhen, RealAgentChecks, TestLevel, TestLevelSetter, TestingSettings, TestingSource };

/** Least to most testing. */
export const TEST_LEVELS: TestLevel[] = ['hotfix', 'change-only', 'affected', 'full'];

export const TEST_LEVEL_LABEL: Record<TestLevel, string> = {
  hotfix: 'Hotfix',
  'change-only': 'Change only',
  affected: 'Affected',
  full: 'Full',
};

/** What each level runs, for hover text and pickers. */
export const TEST_LEVEL_SUMMARY: Record<TestLevel, string> = {
  hotfix: 'Build the changed packages plus one test that reproduces the bug',
  'change-only': 'Build, fmt, lint, new tests and the tests of the touched modules',
  affected: 'Change only plus the full suites of the changed packages',
  full: 'All suites plus the e2e checks of the stage',
};

export const TESTING_SOURCE_LABEL: Record<TestingSource, string> = {
  'built-in': 'built-in default',
  settings: 'from settings',
  workspace: 'from workspace',
  plan: 'from plan',
  stage: 'from stage',
  'risky-paths': 'raised for risky paths',
};

const SOURCE_ORDER: TestingSource[] = ['built-in', 'settings', 'workspace', 'plan', 'stage'];

export type BudgetKey = 'hotfix' | 'change_only' | 'affected' | 'full' | 'final_verification';
export const BUDGET_KEYS: BudgetKey[] = ['hotfix', 'change_only', 'affected', 'full', 'final_verification'];

/** `BUILT_IN_TESTING`: every value set. */
export const BUILT_IN_TESTING = {
  test_level: 'change-only',
  min_test_level: 'hotfix',
  max_test_level: 'full',
  final_verification: { mode: 'full-suites-e2e', when: 'before-landing', scope: 'incremental' },
  real_agent_checks: 'final-only',
  budgets: { hotfix: 5, change_only: 15, affected: 30, full: 60, final_verification: 120 },
  over_budget_multiple: 3,
  no_output_minutes: 20,
  command_limit_minutes: 0,
} as const satisfies TestingSettings;

export interface Sourced<T> { value: T; source: TestingSource }

/** Every testing value resolved through the chain, with its source (`EffectiveTesting`). */
export interface EffectiveTesting {
  test_level: Sourced<TestLevel>;
  min_test_level: Sourced<TestLevel>;
  max_test_level: Sourced<TestLevel>;
  final_verification_mode: Sourced<FinalVerificationMode>;
  final_verification_when: Sourced<FinalVerificationWhen>;
  final_verification_scope: Sourced<FinalVerificationScope>;
  real_agent_checks: Sourced<RealAgentChecks>;
  budgets: Record<BudgetKey, Sourced<number>>;
  over_budget_multiple: Sourced<number>;
  /** Minutes a check command may print nothing; 0 = off. */
  no_output_minutes: Sourced<number>;
  /** Minutes a check command may run; 0 = off (the check's limit alone). */
  command_limit_minutes: Sourced<number>;
}

/** A plan's effective default level and the range agents may choose in. */
export interface PlanLevels {
  level: Sourced<TestLevel>;
  min: Sourced<TestLevel>;
  max: Sourced<TestLevel>;
}

export const levelRank = (level: TestLevel) => TEST_LEVELS.indexOf(level);

/** "Change only (from workspace)". */
export const sourcedLabel = (sourced: Sourced<TestLevel>) =>
  `${TEST_LEVEL_LABEL[sourced.value]} (${TESTING_SOURCE_LABEL[sourced.source]})`;

export type TestingLayer = [TestingSource, TestingSettings | null | undefined];

/**
 * `resolve_testing`: each value from the last layer (least to most specific)
 * that sets it, else built in. Then the range is made consistent: when
 * min > max the bound set by the less specific layer yields, and a default
 * level outside the range becomes the bound it crossed, with its source.
 */
export function resolveTesting(layers: TestingLayer[]): EffectiveTesting {
  const pick = <T,>(get: (layer: TestingSettings) => T | null | undefined): Sourced<T> => {
    for (let i = layers.length - 1; i >= 0; i--) {
      const layer = layers[i][1];
      const value = layer ? get(layer) : undefined;
      if (value !== undefined && value !== null) return { value, source: layers[i][0] };
    }
    return { value: get(BUILT_IN_TESTING) as T, source: 'built-in' };
  };
  let min = pick((layer) => layer.min_test_level);
  let max = pick((layer) => layer.max_test_level);
  if (levelRank(min.value) > levelRank(max.value)) {
    if (SOURCE_ORDER.indexOf(min.source) > SOURCE_ORDER.indexOf(max.source)) max = min;
    else min = max;
  }
  let level = pick((layer) => layer.test_level);
  if (levelRank(level.value) < levelRank(min.value)) level = min;
  else if (levelRank(level.value) > levelRank(max.value)) level = max;
  const budgets = Object.fromEntries(BUDGET_KEYS.map((key) => [key, pick((layer) => layer.budgets?.[key])])) as Record<BudgetKey, Sourced<number>>;
  return {
    test_level: level,
    min_test_level: min,
    max_test_level: max,
    final_verification_mode: pick((layer) => layer.final_verification?.mode),
    final_verification_when: pick((layer) => layer.final_verification?.when),
    final_verification_scope: pick((layer) => layer.final_verification?.scope),
    real_agent_checks: pick((layer) => layer.real_agent_checks),
    budgets,
    over_budget_multiple: pick((layer) => layer.over_budget_multiple),
    no_output_minutes: pick((layer) => layer.no_output_minutes),
    command_limit_minutes: pick((layer) => layer.command_limit_minutes),
  };
}

/** The chain of a plan (`effective_testing`), least specific first. */
export const planChain = (
  global?: TestingSettings | null,
  workspace?: TestingSettings | null,
  plan?: TestingSettings | null,
): TestingLayer[] => [['settings', global], ['workspace', workspace], ['plan', plan]];

/** The plan's levels from its testing layers, as the daemon resolves them. */
export function planLevels(
  global?: TestingSettings | null,
  workspace?: TestingSettings | null,
  plan?: TestingSettings | null,
): PlanLevels {
  const effective = resolveTesting(planChain(global, workspace, plan));
  return { level: effective.test_level, min: effective.min_test_level, max: effective.max_test_level };
}

export const withinPlan = (level: TestLevel, plan: PlanLevels) =>
  levelRank(level) >= levelRank(plan.min.value) && levelRank(level) <= levelRank(plan.max.value);

/** Levels the plan's range allows, least first. */
export const levelsInRange = (plan: PlanLevels) => TEST_LEVELS.filter((level) => withinPlan(level, plan));

/** The stage fields the chip reads. */
export interface StageLevelFields {
  testLevel?: TestLevel | null;
  testLevelReason?: string;
  testLevelSetBy?: TestLevelSetter | null;
}

/** The level a stage runs at: its own, else the plan's default. */
export function stageLevel(stage: StageLevelFields, plan: PlanLevels): Sourced<TestLevel> {
  return stage.testLevel ? { value: stage.testLevel, source: 'stage' } : plan.level;
}

export function setterLabel(setBy?: TestLevelSetter | null): string | null {
  if (!setBy) return null;
  return setBy.role === 'user' ? 'you' : `agent ${setBy.agent_id}`;
}

/** Hover text of a stage's level chip: level, who set it, why, and the plan's range. */
export function levelChipTitle(stage: StageLevelFields, plan: PlanLevels): string {
  const level = stageLevel(stage, plan);
  const who = setterLabel(stage.testLevelSetBy);
  const head = level.source === 'stage'
    ? `Testing: ${TEST_LEVEL_LABEL[level.value]}${who ? ` (set by ${who})` : ''}`
    : `Testing: ${sourcedLabel(level)}`;
  const lines = [head];
  if (stage.testLevelReason) lines.push(`Why: ${stage.testLevelReason}`);
  lines.push(TEST_LEVEL_SUMMARY[level.value]);
  if (!withinPlan(level.value, plan)) lines.push('Beyond the plan\'s limits');
  lines.push(`Plan range: ${TEST_LEVEL_LABEL[plan.min.value]} – ${TEST_LEVEL_LABEL[plan.max.value]}`);
  return lines.join('\n');
}

export const FINAL_VERIFICATION_LABEL: Record<FinalVerificationMode, string> = {
  none: 'None',
  'full-suites': 'Full suites',
  'full-suites-e2e': 'Full suites + e2e',
};

export const FINAL_VERIFICATION_WHEN_LABEL: Record<FinalVerificationWhen, string> = {
  'before-landing': 'Before landing',
  'after-landing': 'After landing',
};

/** A Verify plan run after a pass: skip repos whose tree that pass tested, or run everything. */
export const FINAL_VERIFICATION_SCOPE_LABEL: Record<FinalVerificationScope, string> = {
  incremental: 'Only changed repos',
  full: 'Everything',
};

export const REAL_AGENT_CHECKS_LABEL: Record<RealAgentChecks, string> = {
  never: 'Never',
  'final-only': 'Final verification only',
  'every-stage': 'Every stage',
};

export const BUDGET_LABEL: Record<BudgetKey, string> = {
  hotfix: 'Hotfix',
  change_only: 'Change only',
  affected: 'Affected',
  full: 'Full',
  final_verification: 'Final verification',
};

export type PlanPreset = 'normal' | 'hotfix' | 'careful' | 'release';

/**
 * `PlanPreset`: the testing values a preset writes into a new plan's
 * settings. They stay editable in Plan settings; the plan does not remember
 * the preset. Normal writes nothing, so the plan follows Settings and its
 * workspace (the built-in defaults until changed there).
 */
export const PLAN_PRESETS: { value: PlanPreset; label: string; description: string; testing: TestingSettings }[] = [
  {
    value: 'normal',
    label: 'Normal',
    description: 'Settings and workspace defaults (built-in: change only per stage, full + e2e before landing)',
    testing: {},
  },
  {
    value: 'hotfix',
    label: 'Hotfix',
    description: 'Hotfix level only, full suites after landing, no real-agent checks, 5 min budget',
    testing: {
      test_level: 'hotfix',
      max_test_level: 'hotfix',
      final_verification: { mode: 'full-suites', when: 'after-landing' },
      real_agent_checks: 'never',
      budgets: { hotfix: 5 },
    },
  },
  {
    value: 'careful',
    label: 'Careful',
    description: 'At least affected per stage, full + e2e before landing',
    testing: {
      test_level: 'affected',
      min_test_level: 'affected',
      final_verification: { mode: 'full-suites-e2e', when: 'before-landing' },
    },
  },
  {
    value: 'release',
    label: 'Release',
    description: 'Full per stage, full + e2e before landing, real-agent checks every stage',
    testing: {
      test_level: 'full',
      min_test_level: 'full',
      max_test_level: 'full',
      final_verification: { mode: 'full-suites-e2e', when: 'before-landing' },
      real_agent_checks: 'every-stage',
    },
  },
];

/** The plan layer a preset writes; `undefined` when it writes nothing. */
export function presetTesting(preset: PlanPreset): TestingSettings | undefined {
  const testing = PLAN_PRESETS.find((candidate) => candidate.value === preset)?.testing;
  return testing && Object.keys(testing).length ? structuredClone(testing) : undefined;
}

/** One field of a testing layer, as Settings, workspace settings and Plan settings edit it. */
export type TestingFieldId =
  | 'test_level' | 'min_test_level' | 'max_test_level'
  | 'final_verification_mode' | 'final_verification_when' | 'final_verification_scope' | 'real_agent_checks'
  | `budget_${BudgetKey}` | 'over_budget_multiple'
  | 'no_output_minutes' | 'command_limit_minutes';

export interface TestingField {
  id: TestingFieldId;
  label: string;
  /** Values offered, least first; `current` joins the list when it is not one of them. */
  choices: (current?: string | number) => (string | number)[];
  text: (value: string | number) => string;
}

const withCurrent = (values: number[], current?: string | number) =>
  typeof current === 'number' && !values.includes(current) ? [...values, current].sort((a, b) => a - b) : values;

/** Within the daemon's limits: budgets 1..600 min, multiple 1..20. */
const BUDGET_CHOICES = [5, 10, 15, 20, 30, 45, 60, 90, 120, 180, 240, 360, 480, 600];
const MULTIPLE_CHOICES = [1, 2, 3, 4, 5, 10, 20];
/** Check command limits, 0 (off) .. 1440 min. */
const STEP_LIMIT_CHOICES = [0, 5, 10, 15, 20, 30, 45, 60, 90, 120, 180, 240];

export const minutesText = (minutes: number) => (minutes >= 60 && minutes % 60 === 0 ? `${minutes / 60} h` : `${minutes} min`);

const levelText = (value: string | number) => TEST_LEVEL_LABEL[value as TestLevel];

export const TESTING_FIELDS: TestingField[] = [
  { id: 'test_level', label: 'Default stage level', choices: () => TEST_LEVELS, text: levelText },
  { id: 'min_test_level', label: 'Min level', choices: () => TEST_LEVELS, text: levelText },
  { id: 'max_test_level', label: 'Max level', choices: () => TEST_LEVELS, text: levelText },
  { id: 'final_verification_mode', label: 'Final verification', choices: () => ['none', 'full-suites', 'full-suites-e2e'], text: (value) => FINAL_VERIFICATION_LABEL[value as FinalVerificationMode] },
  { id: 'final_verification_when', label: 'Verify', choices: () => ['before-landing', 'after-landing'], text: (value) => FINAL_VERIFICATION_WHEN_LABEL[value as FinalVerificationWhen] },
  { id: 'final_verification_scope', label: 'Verify again', choices: () => ['incremental', 'full'], text: (value) => FINAL_VERIFICATION_SCOPE_LABEL[value as FinalVerificationScope] },
  { id: 'real_agent_checks', label: 'Real-agent checks', choices: () => ['never', 'final-only', 'every-stage'], text: (value) => REAL_AGENT_CHECKS_LABEL[value as RealAgentChecks] },
  ...BUDGET_KEYS.map((key): TestingField => ({
    id: `budget_${key}`,
    label: `Budget · ${BUDGET_LABEL[key]}`,
    choices: (current) => withCurrent(BUDGET_CHOICES, current),
    text: (value) => minutesText(Number(value)),
  })),
  { id: 'over_budget_multiple', label: 'Over budget after', choices: (current) => withCurrent(MULTIPLE_CHOICES, current), text: (value) => `${value}× the budget` },
  { id: 'no_output_minutes', label: 'Stop a check command silent for', choices: (current) => withCurrent(STEP_LIMIT_CHOICES, current), text: (value) => (Number(value) === 0 ? 'Off' : minutesText(Number(value))) },
  { id: 'command_limit_minutes', label: 'Stop a check command after', choices: (current) => withCurrent(STEP_LIMIT_CHOICES, current), text: (value) => (Number(value) === 0 ? 'Off' : minutesText(Number(value))) },
];

/** Fields whose values are numbers. */
export const isNumericField = (id: TestingFieldId) =>
  id.startsWith('budget_') || id === 'over_budget_multiple' || id === 'no_output_minutes' || id === 'command_limit_minutes';

type PlainKey = 'test_level' | 'min_test_level' | 'max_test_level' | 'real_agent_checks' | 'over_budget_multiple'
  | 'no_output_minutes' | 'command_limit_minutes';

/** A layer's own value of a field; `undefined` = follows the layer above. */
export function layerValue(layer: TestingSettings | null | undefined, id: TestingFieldId): string | number | undefined {
  if (!layer) return undefined;
  if (id.startsWith('budget_')) return layer.budgets?.[id.slice('budget_'.length) as BudgetKey] ?? undefined;
  if (id === 'final_verification_mode') return layer.final_verification?.mode ?? undefined;
  if (id === 'final_verification_when') return layer.final_verification?.when ?? undefined;
  if (id === 'final_verification_scope') return layer.final_verification?.scope ?? undefined;
  return layer[id as PlainKey] ?? undefined;
}

/** The layer with one field set, or unset (`null`) to follow the layer above. Emptied groups are dropped. */
export function withLayerValue(layer: TestingSettings | null | undefined, id: TestingFieldId, value: string | number | null): TestingSettings {
  const next: TestingSettings = structuredClone(layer ?? {});
  const assign = (target: Record<string, unknown>, key: string) => {
    if (value === null) delete target[key];
    else target[key] = value;
  };
  if (id.startsWith('budget_')) {
    const budgets: Record<string, unknown> = { ...next.budgets };
    assign(budgets, id.slice('budget_'.length));
    if (Object.values(budgets).some((minutes) => minutes != null)) next.budgets = budgets;
    else delete next.budgets;
  } else if (id === 'final_verification_mode' || id === 'final_verification_when' || id === 'final_verification_scope') {
    const verification: Record<string, unknown> = { ...next.final_verification };
    assign(verification, { final_verification_mode: 'mode', final_verification_when: 'when', final_verification_scope: 'scope' }[id]);
    if (verification.mode != null || verification.when != null || verification.scope != null) next.final_verification = verification;
    else delete next.final_verification;
  } else {
    assign(next as Record<string, unknown>, id);
  }
  return next;
}

/** A field's effective value and source. */
export function effectiveValue(effective: EffectiveTesting, id: TestingFieldId): Sourced<string | number> {
  if (id.startsWith('budget_')) return effective.budgets[id.slice('budget_'.length) as BudgetKey];
  return effective[id as PlainKey | 'final_verification_mode' | 'final_verification_when' | 'final_verification_scope'];
}

/** "Change only (from workspace)" for any field. */
export function sourcedText(field: TestingField, sourced: Sourced<string | number>): string {
  return `${field.text(sourced.value)} (${TESTING_SOURCE_LABEL[sourced.source]})`;
}

/** "Testing: Change only per stage, full + e2e before landing". */
export function testingSummary(effective: EffectiveTesting): string {
  const level = TEST_LEVEL_LABEL[effective.test_level.value];
  const when = FINAL_VERIFICATION_WHEN_LABEL[effective.final_verification_when.value].toLowerCase();
  const verification = {
    none: 'no final verification',
    'full-suites': `full suites ${when}`,
    'full-suites-e2e': `full + e2e ${when}`,
  }[effective.final_verification_mode.value];
  return `Testing: ${level} per stage, ${verification}`;
}

/** Hover text of the summary: every value with its source. */
export function testingSummaryTitle(effective: EffectiveTesting): string {
  return TESTING_FIELDS.map((field) => `${field.label}: ${sourcedText(field, effectiveValue(effective, field.id))}`).join('\n');
}
