import { useMemo, useState, type FormEvent } from 'react';
import { usePool } from './store';
import { workspaceKey } from './runs-model';
import type { Stage } from './pipeline-model';
import {
  TEST_LEVELS, TEST_LEVEL_LABEL, TEST_LEVEL_SUMMARY, levelChipTitle, levelsInRange, planLevels, sourcedLabel, stageLevel, withinPlan,
  type PlanLevels, type TestLevel,
} from './testing-model';

/** Longest reason the daemon takes (`TEST_LEVEL_REASON_MAX`). */
export const TEST_LEVEL_REASON_MAX = 200;

/** The plan's effective default level and range, recomputed when a layer changes. */
export function usePlanLevels(runId: string | null): PlanLevels {
  const global = usePool((s) => s.globalSettings.testing);
  const run = usePool((s) => (runId ? s.runs.find((candidate) => candidate.id === runId) : undefined));
  const workspace = usePool((s) => (run ? s.workspaceTesting[workspaceKey(run.root, run.id)] : undefined));
  const plan = run?.settings.testing;
  return useMemo(() => planLevels(global, workspace, plan), [global, workspace, plan]);
}

/**
 * A step's testing level: the chip shows it (the reason on hover); while the
 * step has not started, clicking it opens the level editor.
 */
export function TestLevelChip({ stage, plan, editable, onEdit }: {
  stage: Stage;
  plan: PlanLevels;
  editable: boolean;
  onEdit: () => void;
}) {
  const level = stageLevel(stage, plan);
  const className = 'plevel' + (level.source === 'stage' ? ' own' : '') + (withinPlan(level.value, plan) ? '' : ' beyond');
  const title = levelChipTitle(stage, plan);
  const label = TEST_LEVEL_LABEL[level.value];
  if (!editable) {
    return <span className={className} title={title} data-level={level.value}>
      <span className="sr-only">Testing level: </span>{label}
    </span>;
  }
  return <button type="button" className={className} title={title} data-level={level.value}
    aria-label={`Testing level: ${label}. Change testing level`} onClick={onEdit}>{label}</button>;
}

type Choice = TestLevel | 'default' | 'beyond';

/**
 * Picks a step's level within the plan's range, or (after a confirmation)
 * beyond it: only the user may, the orchestrator must ask. A one-line reason
 * goes with it.
 */
export function TestLevelEditor({ stage, plan, onClose }: { stage: Stage; plan: PlanLevels; onClose: () => void }) {
  const setLevel = usePool((s) => s.stageSetTestLevel);
  const inRange = levelsInRange(plan);
  const outside = TEST_LEVELS.filter((level) => !inRange.includes(level));
  const current = stage.testLevel ?? null;
  const [choice, setChoice] = useState<Choice>(current === null ? 'default' : withinPlan(current, plan) ? current : 'beyond');
  const [beyondLevel, setBeyondLevel] = useState<TestLevel | undefined>(current && !withinPlan(current, plan) ? current : outside[0]);
  const [reason, setReason] = useState(stage.testLevelReason ?? '');
  const [confirming, setConfirming] = useState(false);
  const chosen: TestLevel | null = choice === 'default' ? null : choice === 'beyond' ? beyondLevel ?? null : choice;
  const range = `${TEST_LEVEL_LABEL[plan.min.value]} – ${TEST_LEVEL_LABEL[plan.max.value]}`;

  const save = () => {
    setLevel(stage.id, chosen, reason);
    onClose();
  };
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (choice === 'beyond' && !beyondLevel) return;
    // Beyond the range needs a second yes, unless it is the level the step already has.
    if (chosen && !withinPlan(chosen, plan) && chosen !== current && !confirming) {
      setConfirming(true);
      return;
    }
    save();
  };

  return (
    <form className="pform plevel-edit" aria-label={`Testing level for ${stage.title}`} onSubmit={submit}
      onKeyDown={(e) => { if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); onClose(); } }}>
      <select autoFocus aria-label="Testing level" value={choice}
        onChange={(e) => { setChoice(e.target.value as Choice); setConfirming(false); }}>
        <option value="default">Plan default: {sourcedLabel(plan.level)}</option>
        {inRange.map((level) => <option key={level} value={level} title={TEST_LEVEL_SUMMARY[level]}>{TEST_LEVEL_LABEL[level]}</option>)}
        {outside.length > 0 && <option value="beyond">Beyond plan limits…</option>}
      </select>
      {choice === 'beyond' && (
        <select aria-label="Level beyond plan limits" value={beyondLevel}
          onChange={(e) => { setBeyondLevel(e.target.value as TestLevel); setConfirming(false); }}>
          {outside.map((level) => <option key={level} value={level} title={TEST_LEVEL_SUMMARY[level]}>{TEST_LEVEL_LABEL[level]}</option>)}
        </select>
      )}
      <input aria-label="Reason for the testing level" value={reason} maxLength={TEST_LEVEL_REASON_MAX}
        onChange={(e) => setReason(e.target.value)} placeholder="Why this level (one line)" />
      <small className="plevel-help">
        {chosen ? TEST_LEVEL_SUMMARY[chosen] : TEST_LEVEL_SUMMARY[plan.level.value]}. Plan range: {range} (min {sourcedLabel(plan.min)}, max {sourcedLabel(plan.max)}).
      </small>
      {confirming && chosen && (
        <p className="plevel-confirm" role="alert">
          {TEST_LEVEL_LABEL[chosen]} is beyond this plan's limits ({range}); the orchestrator could not choose it. Set it anyway?
        </p>
      )}
      <div className="pform-actions">
        <button className="btn sm" type="submit" disabled={choice === 'beyond' && !beyondLevel}>
          {confirming ? 'Set beyond limits' : 'Save level'}
        </button>
        <button className="btn sm ghost" type="button" onClick={confirming ? () => setConfirming(false) : onClose}>
          {confirming ? 'Back' : 'Cancel'}
        </button>
      </div>
    </form>
  );
}
