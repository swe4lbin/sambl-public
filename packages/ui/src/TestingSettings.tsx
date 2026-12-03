import { useEffect, useId, useMemo, useState } from 'react';
import { usePool } from './store';
import { workspaceKey } from './runs-model';
import {
  TESTING_FIELDS, effectiveValue, isNumericField, layerValue, planChain, resolveTesting, sourcedText,
  withLayerValue,
  type EffectiveTesting, type TestingField, type TestingLayer, type TestingSettings,
} from './testing-model';

/** Which layer a set of fields edits; the "follow" option names the layer above. */
export type TestingLayerName = 'settings' | 'workspace' | 'plan';

const FOLLOW_LABEL: Record<TestingLayerName, string> = {
  settings: 'Built-in default',
  workspace: 'Follow Settings',
  plan: 'Follow workspace',
};

const numeric = (field: TestingField) => isNumericField(field.id);

/** "Follow Settings (Change only)": the value it would follow; the line below the field names its source. */
function followLabel(layer: TestingLayerName, field: TestingField, followed: EffectiveTesting): string {
  return `${FOLLOW_LABEL[layer]} (${field.text(effectiveValue(followed, field.id).value)})`;
}

/**
 * Every testing value of one layer of the chain (built-in -> Settings ->
 * workspace -> plan). Each field follows the layer above (its first option
 * names the value it follows) or sets its own; beside it, the effective
 * value and where it comes from, after the level range is made consistent.
 */
export function TestingFields({ layer, own, above, disabled, idPrefix, onChange }: {
  layer: TestingLayerName;
  own: TestingSettings | null | undefined;
  /** The layers above this one, least specific first. */
  above: TestingLayer[];
  disabled: boolean;
  idPrefix: string;
  onChange: (next: TestingSettings) => void;
}) {
  const followed = useMemo(() => resolveTesting(above), [above]);
  const effective = useMemo(() => resolveTesting([...above, [layer, own]]), [above, layer, own]);
  return (
    <div className="tset" data-layer={layer}>
      {TESTING_FIELDS.map((field) => {
        const id = `${idPrefix}-${field.id}`;
        const mine = layerValue(own, field.id);
        const shown = effectiveValue(effective, field.id);
        return (
          <div key={field.id} className="tset-row" data-field={field.id}>
            <label htmlFor={id} className="tset-label">{field.label}</label>
            <select id={id} className="ps-select" value={mine === undefined ? 'follow' : String(mine)} disabled={disabled} aria-describedby={`${id}-effective`}
              onChange={(event) => {
                const raw = event.target.value;
                onChange(withLayerValue(own, field.id, raw === 'follow' ? null : numeric(field) ? Number(raw) : raw));
              }}>
              <option value="follow">{followLabel(layer, field, followed)}</option>
              {field.choices(mine).map((choice) => <option key={choice} value={String(choice)}>{field.text(choice)}</option>)}
            </select>
            <small id={`${id}-effective`} className="tset-effective" data-source={shown.source} title="Effective value and where it comes from">{sourcedText(field, shown)}</small>
          </div>
        );
      })}
    </div>
  );
}

export const TESTING_HELP = 'Stages run at the default level unless the orchestrator picks another one, with a reason, between min and max; only you can go beyond them, and risky paths in the workspace knowledge raise a stage at merge. Final verification runs the full suites (and e2e) once for the plan, before or after landing. Real-agent checks cost money. Going over a budget, times the multiple, only raises an attention item; nothing is stopped. A check command is stopped when it prints nothing for the silent limit or runs past its own limit (Off = never); a test command can set its own with a leading [sambl no-output=<minutes> command-limit=<minutes>].';

/** A layer shown with the change in flight until the snapshot (or a refusal) settles it. */
function usePendingLayer(own: TestingSettings | null | undefined) {
  const [pending, setPending] = useState<TestingSettings | null>(null);
  const key = JSON.stringify(own ?? {});
  useEffect(() => setPending(null), [key]);
  return [pending ?? own ?? undefined, pending !== null, setPending] as const;
}

/** Settings: the global layer, under every workspace. */
export function GlobalTestingSection({ disabled }: { disabled: boolean }) {
  const own = usePool((s) => s.globalSettings.testing);
  const headingId = useId();
  return (
    <section className="settings-section testing-section" aria-labelledby={headingId}>
      <div className="settings-section-head">
        <span className="eyebrow">All workspaces</span>
        <h3 id={headingId}>Testing</h3>
      </div>
      <small>{TESTING_HELP} Workspaces and plans can override each value.</small>
      <TestingFields layer="settings" own={own} above={[]} disabled={disabled} idPrefix={`${headingId}-t`}
        onChange={(testing) => usePool.getState().setGlobalSettings({ testing })} />
    </section>
  );
}

/** The workspace layer (`workspace-set-testing`), inside the workspace's settings. */
export function WorkspaceTestingFields({ workspaceId, live }: { workspaceId: string; live: boolean }) {
  const global = usePool((s) => s.globalSettings.testing);
  const stored = usePool((s) => s.workspaceTesting[workspaceId]);
  const demo = usePool((s) => s.conn === 'demo');
  const [own, pending, setPending] = usePendingLayer(stored);
  const [error, setError] = useState<string | null>(null);
  const headingId = useId();
  const above = useMemo((): TestingLayer[] => [['settings', global]], [global]);
  const change = (testing: TestingSettings) => {
    setPending(testing);
    setError(null);
    void usePool.getState().setWorkspaceTesting(workspaceId, testing).then((refusal) => {
      if (refusal) {
        setPending(null);
        setError(refusal);
      }
    });
  };
  return (
    <div className="settings-field testing-section" role="group" aria-labelledby={headingId}>
      <span className="settings-label">
        <span id={headingId}>Testing</span>
        <span className="ps-saved" role="status">{pending ? 'Saving…' : ''}</span>
      </span>
      <small>Plans of this workspace follow these unless they set their own.</small>
      <TestingFields layer="workspace" own={own} above={above} disabled={(!live && !demo) || pending} idPrefix={`${headingId}-t`} onChange={change} />
      {error && <small className="settings-error" role="alert">Not applied: {error}</small>}
    </div>
  );
}

/** The layers above a plan's own, and the plan's layer. */
function usePlanLayers(runId: string | null) {
  const global = usePool((s) => s.globalSettings.testing);
  const run = usePool((s) => (runId ? s.runs.find((candidate) => candidate.id === runId) : undefined));
  const workspace = usePool((s) => (run ? s.workspaceTesting[workspaceKey(run.root, run.id)] : undefined));
  const plan = run?.settings.testing;
  const above = useMemo((): TestingLayer[] => planChain(global, workspace).slice(0, 2), [global, workspace]);
  return { above, plan };
}

/**
 * Plan settings: the plan layer. `onChange` sends it with the plan's other
 * settings (`run-set-settings`); `error` is that command's refusal.
 */
export function PlanTestingFields({ runId, id, live, error, onChange }: { runId: string; id: string; live: boolean; error?: string; onChange: (testing: TestingSettings) => void }) {
  const { above, plan } = usePlanLayers(runId);
  const demo = usePool((s) => s.conn === 'demo');
  const [own, pending, setPending] = usePendingLayer(plan);
  useEffect(() => { if (error) setPending(null); }, [error, setPending]);
  return (
    <div className="ps-field testing-section" data-field={id} role="group" aria-labelledby={`${id}-label`}>
      <div className="ps-label">
        <span id={`${id}-label`} className="ps-name">Testing</span>
        <span className="ps-saved" role="status">{pending ? 'Saving…' : ''}</span>
      </div>
      <TestingFields layer="plan" own={own} above={above} disabled={(!live && !demo) || pending} idPrefix={id}
        onChange={(testing) => { setPending(testing); onChange(testing); }} />
      <small id={`${id}-help`} className="ps-help">{TESTING_HELP}</small>
      {error && <small className="ps-error" role="alert">Not applied: {error}</small>}
    </div>
  );
}
