import { useEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from 'react';
import { usePool } from './store';
import { Slider } from './Slider';
import { useSliderContext } from './CreatePlanDialog';
import { workspaceKey, type PlanSettings, type RunSummary } from './runs-model';
import { resolveTesting, testingSummary, testingSummaryTitle } from './testing-model';
import {
  SLIDER, SLIDERS, applyStop, durationText, effectiveSliderSettings, measuredSteps, positionLabel, positionsOf, stopIndex, thumbOf,
  type MeasuredSteps, type SliderId,
} from './slider-model';
import type { SliderSuggestion } from './wire/snapshot';
import './plan-sliders.css';

export const APPLIES_LINE = 'Applies to steps that haven’t started. The orchestrator is told.';

/** The measured line under the Step size and Parallel sliders; nothing for the others. */
function MeasuredLine({ slider, measured }: { slider: SliderId; measured: MeasuredSteps | null }) {
  if (!measured) return null;
  if (slider === 'size' && measured.typicalMs !== null && measured.longestMs !== null) {
    return <p className="pd-measured" data-measured="size">This plan so far: typical step <b>{durationText(measured.typicalMs)}</b> · longest <b>{durationText(measured.longestMs)}</b></p>;
  }
  if (slider === 'parallel' && measured.peakWorkers > 0) {
    const peak = measured.peakWorkers;
    return <p className="pd-measured" data-measured="parallel">This plan so far: at most <b>{peak}</b> worker{peak === 1 ? '' : 's'} at once</p>;
  }
  return null;
}

/** Inline `code` in a suggestion's reason; the rest stays text. */
function reasonText(reason: string): ReactNode[] {
  return reason.split(/(`[^`]+`)/).map((part, index) => (part.length > 2 && part.startsWith('`') && part.endsWith('`')
    ? <code key={index}>{part.slice(1, -1)}</code>
    : part));
}

/** One open orchestrator suggestion: "Orchestrator suggests Testing → Careful." with Use / Keep. */
function SuggestionBanner({ runId, suggestion, current }: { runId: string; suggestion: SliderSuggestion; current: string }) {
  const canAct = usePool((s) => s.conn === 'live' || s.conn === 'demo');
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const def = SLIDER[suggestion.slider];
  const to = def.stops[stopIndex(suggestion.slider, suggestion.to)].label;
  const resolve = async (apply: boolean) => {
    setPending(true);
    setError(null);
    const refused = await usePool.getState().resolveSliderSuggestion(runId, suggestion.slider, apply);
    setPending(false);
    if (refused) setError(refused);
  };
  return (
    <div className="pd-suggest" role="status" data-slider={suggestion.slider}>
      <p><b>Orchestrator suggests {def.label} → {to}.</b> {reasonText(suggestion.reason)}</p>
      <div className="pd-suggest-actions">
        <button type="button" className="btn sm p" disabled={pending || !canAct} onClick={() => void resolve(true)}>Use {to}</button>
        <button type="button" className="btn sm ghost" disabled={pending || !canAct} onClick={() => void resolve(false)}>Keep {current}</button>
      </div>
      {error && <p className="pd-error" role="alert">Not applied: {error}</p>}
    </div>
  );
}

/**
 * The plan header's four sliders as indicators (Testing / Autonomy / Step
 * size / Parallel, Custom in the warning colour). Clicking one opens its
 * slider in place, Esc closes it; moving it writes the plan settings as Plan
 * settings does (`run-set-settings`, so the plan-settings notice reaches the
 * orchestrator). Step size and Parallel show what the plan measured so far.
 * Under them, the orchestrator's open suggestions with Use / Keep. `extra`
 * (the header's plan settings chip) ends the strip.
 */
export function PlanSliders({ run, extra }: { run: RunSummary; extra?: ReactNode }) {
  const canEdit = usePool((s) => s.conn === 'live' || s.conn === 'demo');
  const error = usePool((s) => s.planSettingsErrors[run.id]);
  const attempts = usePool((s) => s.attempts);
  const context = useSliderContext(workspaceKey(run.root, run.id));
  const [open, setOpen] = useState<SliderId | null>(null);
  // What the user just picked, shown until the snapshot confirms it or the daemon refuses.
  const [pending, setPending] = useState<PlanSettings | null>(null);
  const stripRef = useRef<HTMLDivElement>(null);
  const popRef = useRef<HTMLDivElement>(null);
  useEffect(() => { setPending(null); }, [run.settings, error]);
  // Opening a slider moves focus to it, so the arrows move it at once.
  useEffect(() => {
    if (open) popRef.current?.querySelector<HTMLInputElement>('.pd-range')?.focus();
  }, [open]);

  const settings = pending ?? run.settings;
  const effective = useMemo(() => effectiveSliderSettings(settings, context), [settings, context]);
  const positions = useMemo(() => positionsOf(effective), [effective]);
  const measured = useMemo(() => measuredSteps(attempts, run.id), [attempts, run.id]);
  // The Testing indicator's hover keeps what the old testing line said, and every value's source.
  const testingTitle = useMemo(() => {
    const testing = resolveTesting([...context.above, ['plan', settings.testing]]);
    return { line: testingSummary(testing).replace(/^Testing: /, ''), values: testingSummaryTitle(testing) };
  }, [context, settings.testing]);
  const suggestions = (run.sliderSuggestions ?? []).filter((suggestion) => SLIDER[suggestion.slider] && stopIndex(suggestion.slider, suggestion.to) >= 0);

  const close = (focusChip: boolean) => {
    const was = open;
    setOpen(null);
    if (focusChip && was) stripRef.current?.querySelector<HTMLButtonElement>(`.pd-chip[data-slider="${was}"]`)?.focus();
  };
  const onPopKey = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== 'Escape') return;
    event.preventDefault();
    close(true);
  };
  const choose = (slider: SliderId, stop: number) => {
    if (!canEdit || positions[slider] === stop) return;
    const next = applyStop(slider, stop, settings);
    setPending(next);
    usePool.getState().setPlanSettings(run.id, next);
  };

  const def = open ? SLIDER[open] : null;
  return (
    <div className="pd-header">
      <div ref={stripRef} className="pd-strip" role="group" aria-label="Plan sliders"
        onKeyDown={(event) => { if (event.key === 'Escape' && open) { event.preventDefault(); close(true); } }}>
        {SLIDERS.map((slider) => {
          const position = positions[slider.id];
          const label = positionLabel(slider.id, position);
          const custom = position === 'custom';
          const suggested = suggestions.some((suggestion) => suggestion.slider === slider.id);
          const title = slider.id === 'testing'
            ? `${slider.label}: ${label} (${testingTitle.line}). Click to change

${testingTitle.values}`
            : `${slider.label}: ${label}${custom ? ' (custom)' : ''}. Click to change`;
          return (
            <button key={slider.id} type="button" data-slider={slider.id}
              className={'pd-chip' + (custom ? ' custom' : '') + (suggested ? ' suggested' : '')}
              aria-expanded={open === slider.id} aria-controls={open === slider.id ? `pd-pop-${run.id}` : undefined}
              title={title}
              onClick={() => (open === slider.id ? close(false) : setOpen(slider.id))}>
              <span>{slider.label}</span><b>{label}</b>
            </button>
          );
        })}
        {extra}
      </div>
      {def && (
        <div ref={popRef} id={`pd-pop-${run.id}`} className="pd-pop" role="group" aria-label={def.label} onKeyDown={onPopKey}>
          <Slider def={def} position={positions[def.id]} thumb={thumbOf(def.id, positions[def.id], effective)} id={`pd-pop-${run.id}-${def.id}`}
            disabled={!canEdit} onChange={(stop) => choose(def.id, stop)} />
          <MeasuredLine slider={def.id} measured={measured} />
          <p className="pd-pop-foot">{APPLIES_LINE}</p>
        </div>
      )}
      {suggestions.map((suggestion) => (
        <SuggestionBanner key={`${suggestion.slider}-${suggestion.created_at}`} runId={run.id} suggestion={suggestion}
          current={positionLabel(suggestion.slider, positions[suggestion.slider])} />
      ))}
    </div>
  );
}
