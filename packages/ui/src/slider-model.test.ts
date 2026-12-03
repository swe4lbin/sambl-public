import { describe, expect, it } from 'vitest';
import { DEFAULT_PLAN_SETTINGS, type PlanSettings } from './runs-model';
import { PLAN_PRESETS } from './testing-model';
import {
  CUSTOM_LINE, SLIDER, SLIDERS, applyStop, applyStops, consequenceOf, effectiveSliderSettings, noteOf, positionLabel, positionOf, positionsOf,
  positionsText, sliderDefaultsOf, sliderWarnings, startStops, stopIndex, type SliderContext, type SliderId,
} from './slider-model';

const NONE: SliderContext = { above: [], global: {} };
const position = (slider: SliderId, settings: PlanSettings, context = NONE) => positionOf(slider, effectiveSliderSettings(settings, context));
const base = (): PlanSettings => structuredClone(DEFAULT_PLAN_SETTINGS);

describe('slider stops', () => {
  it('lists the stops of each slider by the names the daemon stores', () => {
    expect(SLIDERS.map((slider) => [slider.id, slider.label, slider.stops.map((stop) => stop.name)])).toEqual([
      ['testing', 'Testing', ['hotfix', 'normal', 'careful', 'release']],
      ['autonomy', 'Autonomy', ['ask-first', 'ask-on-changes', 'brief-me', 'full-auto']],
      ['size', 'Step size', ['broad', 'balanced', 'focused']],
      ['parallel', 'Parallel', ['1', '2', '3', '4']],
    ]);
    expect(SLIDER.parallel.stops.map((stop) => stop.label)).toEqual(['One at a time', 'Up to 2', 'Up to 3', 'Up to 4']);
    expect(stopIndex('autonomy', 'Ask on changes')).toBe(1);
    expect(stopIndex('autonomy', 'ask_on_changes')).toBe(1);
    expect(stopIndex('parallel', 'One at a time')).toBe(0);
    expect(stopIndex('size', 'huge')).toBe(-1);
    expect(() => applyStop('size', 'huge', base())).toThrow("unknown size stop 'huge'");
  });

  it('write the values of the plan notes', () => {
    // Testing: the presets; Normal clears the plan's testing layer.
    for (const preset of PLAN_PRESETS) {
      expect(applyStop('testing', preset.value, { ...base(), testing: { test_level: 'full', budgets: { full: 90 } } }).testing).toEqual(preset.testing);
    }
    expect(applyStop('testing', 'normal', { ...base(), testing: { test_level: 'full' } }).testing).toEqual({});
    const autonomy = (stop: string) => {
      const settings = applyStop('autonomy', stop, base());
      return [settings.start_policy, settings.auto_accept_stages, settings.auto_accept_knowledge, settings.claude_skip_permissions, settings.claude_permission_mode];
    };
    expect(autonomy('ask-first')).toEqual(['manual', false, false, false, 'default']);
    expect(autonomy('ask-on-changes')).toEqual(['auto', false, false, false, 'default']);
    expect(autonomy('brief-me')).toEqual(['auto', true, true, false, undefined]);
    expect(autonomy('full-auto')).toEqual(['auto', true, true, true, undefined]);
    // Moving off an asking stop drops the pin from the command.
    const unpinned = applyStop('autonomy', 'brief-me', applyStop('autonomy', 'ask-first', base()));
    expect(JSON.parse(JSON.stringify(unpinned))).not.toHaveProperty('claude_permission_mode');
    expect(SLIDER.size.stops.map((stop) => applyStop('size', stop.name, base()).granularity)).toEqual(['broad', 'balanced', 'focused']);
    expect(SLIDER.parallel.stops.map((stop) => {
      const settings = applyStop('parallel', stop.name, base());
      return [settings.max_workers, settings.worktree_policy];
    })).toEqual([[1, 'auto-when-busy'], [2, 'isolated'], [3, 'isolated'], [4, 'isolated']]);
    // A stop leaves the other settings alone and never changes its input.
    const before = { ...base(), agent_cli: 'claude' as const, memory_limit_mb: 4096 };
    const after = applyStop('parallel', '3', before);
    expect(after).toMatchObject({ agent_cli: 'claude', memory_limit_mb: 4096, granularity: 'balanced' });
    expect(before.max_workers).toBeUndefined();
  });
});

describe('positionOf', () => {
  it.each(SLIDERS.flatMap((slider) => slider.stops.map((stop, index) => [slider.id, stop.name, index] as const)))(
    'reads %s back at %s after the stop is written', (slider, stop, index) => {
      // From every other stop of every slider, so no leftover decides it.
      for (const from of SLIDERS) {
        for (const other of from.stops) {
          const settings = applyStop(slider, stop, applyStop(from.id, other.name, base()));
          expect(position(slider, settings)).toBe(index);
        }
      }
    });

  it('round-trips every stop through layers above the plan', () => {
    const context: SliderContext = {
      above: [['settings', { test_level: 'affected', real_agent_checks: 'never' }], ['workspace', { min_test_level: 'change-only', final_verification: { when: 'after-landing' } }]],
      global: { auto_accept_stages: true, auto_accept_knowledge: true, claude_skip_permissions: true },
    };
    for (const slider of SLIDERS) {
      slider.stops.forEach((stop, index) => expect(position(slider.id, applyStop(slider.id, stop.name, base()), context)).toBe(index));
    }
  });

  it('reads values that match no stop as Custom', () => {
    // Testing: a plan value no preset writes.
    expect(position('testing', { ...base(), testing: { test_level: 'affected' } })).toBe('custom');
    expect(position('testing', applyStop('testing', 'careful', { ...base(), testing: {} }))).toBe(2);
    const careful = applyStop('testing', 'careful', base());
    expect(position('testing', { ...careful, testing: { ...careful.testing, real_agent_checks: 'every-stage' } })).toBe('custom');
    // Budgets are not part of a stop: editing one keeps the position.
    expect(position('testing', { ...careful, testing: { ...careful.testing, budgets: { affected: 45 } } })).toBe(2);
    // Autonomy: manual start with auto-accepts.
    expect(position('autonomy', { ...applyStop('autonomy', 'brief-me', base()), start_policy: 'manual' })).toBe('custom');
    // Parallel: no limit, a limit past the last stop, or a checkout no stop writes.
    expect(position('parallel', base())).toBe('custom');
    expect(position('parallel', { ...base(), max_workers: 6, worktree_policy: 'isolated' })).toBe('custom');
    expect(position('parallel', { ...applyStop('parallel', '2', base()), worktree_policy: 'main' })).toBe('custom');
    expect(positionLabel('parallel', 'custom')).toBe('Custom');
    expect(consequenceOf('parallel', 'custom')).toBe(CUSTOM_LINE);
  });

  it('reads Ask first and Ask on changes only while Claude Code is pinned to default', () => {
    for (const stop of ['ask-first', 'ask-on-changes'] as const) {
      const pinned = applyStop('autonomy', stop, base());
      expect(pinned.claude_permission_mode).toBe('default');
      // A plan from before the pin does not ask, so it does not claim to.
      const { claude_permission_mode: _, ...older } = pinned;
      expect(position('autonomy', older)).toBe('custom');
      expect(position('autonomy', { ...pinned, claude_permission_mode: null })).toBe('custom');
      // Settings' pin counts while the plan sets none.
      expect(position('autonomy', older, { above: [], global: { claude_permission_mode: 'default' } })).toBe(stopIndex('autonomy', stop));
    }
    // Brief me and Full auto need the plan's own pin cleared; Settings' pin does not move them.
    for (const stop of ['brief-me', 'full-auto'] as const) {
      const cleared = applyStop('autonomy', stop, base());
      expect(position('autonomy', cleared, { above: [], global: { claude_permission_mode: 'default' } })).toBe(stopIndex('autonomy', stop));
      expect(position('autonomy', { ...cleared, claude_permission_mode: 'default' })).toBe('custom');
    }
  });

  it('adds what Claude Code does to the asking stops’ line', () => {
    const note = 'Claude Code asks before running commands (default permission mode), even with auto mode on.';
    expect(SLIDER.autonomy.stops.map((stop) => noteOf('autonomy', stopIndex('autonomy', stop.name)))).toEqual([note, note, undefined, undefined]);
    expect(noteOf('autonomy', 'custom')).toBeUndefined();
    expect(noteOf('testing', 1)).toBeUndefined();
  });

  it('snaps back to a stop once the values match it again', () => {
    const custom = { ...applyStop('parallel', '1', base()), worktree_policy: 'isolated' as const };
    expect(position('parallel', custom)).toBe('custom');
    expect(position('parallel', { ...custom, worktree_policy: 'auto-when-busy' })).toBe(0);
    expect(position('parallel', { ...custom, max_workers: 3 })).toBe(2);
  });

  it('reads effective values: unset auto-accepts follow Settings, Normal follows the workspace', () => {
    const settings = { ...base(), start_policy: 'auto' as const, claude_permission_mode: 'default' as const };
    expect(position('autonomy', settings)).toBe(1);
    expect(position('autonomy', { ...settings, claude_permission_mode: null }, { above: [], global: { auto_accept_stages: true, auto_accept_knowledge: true } })).toBe(2);
    // A workspace layer that matches Careful: an empty plan layer still reads Normal...
    const workspace: SliderContext = { above: [['workspace', { test_level: 'affected', min_test_level: 'affected' }]], global: {} };
    expect(position('testing', base(), workspace)).toBe(1);
    // ...and a plan that wrote Careful reads Careful.
    expect(position('testing', applyStop('testing', 'careful', base()), workspace)).toBe(2);
    // Positions read effective values: a plan value equal to what it follows reads as Normal.
    expect(position('testing', { ...base(), testing: { test_level: 'change-only' } })).toBe(1);
  });

  it('names the positions in one line', () => {
    const settings = applyStops(base(), startStops(null));
    expect(positionsText(positionsOf(effectiveSliderSettings(settings, NONE)))).toBe('Testing Normal · Autonomy Brief me · Step size Balanced · Parallel Up to 2');
    expect(positionsText({ testing: 'custom', autonomy: 0, size: 2, parallel: 3 })).toBe('Testing Custom · Autonomy Ask first · Step size Focused · Parallel Up to 4');
    expect(consequenceOf('autonomy', 2)).toBe('New steps and knowledge are accepted on their own. Only real decisions reach you, as briefs.');
  });
});

describe('workspace defaults', () => {
  it('start at the stored stops, else Normal / Brief me / Balanced / Up to 2', () => {
    expect(startStops(null)).toEqual({ testing: 'normal', autonomy: 'brief-me', size: 'balanced', parallel: '2' });
    expect(startStops({ testing: 'release', parallel: 1 })).toEqual({ testing: 'release', autonomy: 'brief-me', size: 'balanced', parallel: '1' });
    // A stop this UI does not know falls back.
    expect(startStops({ parallel: 9 }).parallel).toBe('2');
  });

  it('store the positions, keeping the stored stop of a Custom slider', () => {
    expect(sliderDefaultsOf({ testing: 2, autonomy: 0, size: 0, parallel: 3 })).toEqual({ testing: 'careful', autonomy: 'ask-first', size: 'broad', parallel: 4 });
    expect(sliderDefaultsOf({ testing: 'custom', autonomy: 3, size: 'custom', parallel: 0 }, { testing: 'hotfix' }))
      .toEqual({ testing: 'hotfix', autonomy: 'full-auto', parallel: 1 });
  });
});

describe('sliderWarnings', () => {
  const ids = (settings: PlanSettings, context = NONE, machine = {}) => sliderWarnings(effectiveSliderSettings(settings, context), machine).map((warning) => warning.id);
  const start = () => applyStops(base(), startStops(null));

  it('stay quiet at the fallback stops', () => {
    expect(ids(start())).toEqual([]);
  });

  it('warn when steps are auto-accepted at the hotfix level', () => {
    const settings = applyStop('testing', 'hotfix', start());
    const [warning] = sliderWarnings(effectiveSliderSettings(settings, NONE));
    expect(warning).toEqual({
      id: 'nobody-checks',
      title: 'Nobody checks this plan',
      body: 'New steps are accepted on their own, and each step only runs one test that reproduces the bug. Raise Testing, or lower Autonomy to Ask on changes.',
    });
    expect(ids(applyStop('autonomy', 'ask-on-changes', settings))).toEqual([]);
    // Auto-accept followed from Settings counts too.
    expect(ids({ ...settings, auto_accept_stages: null }, { above: [], global: { auto_accept_stages: true } })).toEqual(['nobody-checks']);
  });

  it('warn when max workers times the pane memory limit is past the commit limit', () => {
    const settings = { ...applyStop('parallel', '4', start()), memory_limit_mb: 14234 };
    const machine = { commitLimitMb: 41677 };
    const [warning] = sliderWarnings(effectiveSliderSettings(settings, NONE), machine);
    expect(warning).toEqual({
      id: 'memory',
      title: '4 workers can run this PC out of memory',
      body: 'Each worker may use up to 13.9 GB, and 4 × 13.9 GB is more than the 40.7 GB this PC can commit. Lower the memory limit per pane under Advanced, or run fewer at once.',
    });
    expect(ids(applyStop('parallel', '2', settings), NONE, machine)).toEqual([]);
    // The Settings limit counts when the plan sets none.
    expect(ids({ ...settings, memory_limit_mb: null }, { above: [], global: { memory_limit_mb: 16384 } }, machine)).toEqual(['memory']);
    // No known commit limit, the automatic cap, or no cap: nothing to compare.
    expect(ids(settings)).toEqual([]);
    expect(ids({ ...settings, memory_limit_mb: null }, NONE, machine)).toEqual([]);
    expect(ids({ ...settings, memory_limit_mb: 0 }, NONE, machine)).toEqual([]);
  });

  it('warn about broad steps with 3 or more workers', () => {
    const broad = applyStop('size', 'broad', start());
    expect(ids(broad)).toEqual([]);
    expect(ids(applyStop('parallel', '3', broad))).toEqual(['broad-parallel']);
    expect(ids(applyStop('parallel', '4', broad))).toEqual(['broad-parallel']);
    expect(ids(applyStop('size', 'balanced', applyStop('parallel', '4', broad)))).toEqual([]);
  });
});
