import { useEffect, useId, useMemo, useRef, useState, type FormEvent, type MouseEvent } from 'react';
import { createPortal } from 'react-dom';
import { usePool } from './store';
import { useDialogFocus } from './use-dialog-focus';
import { Slider } from './Slider';
import { TestingFields } from './TestingSettings';
import { AGENT_CLIS, DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS, agentCliLabel, idleSleepChoices, idleSleepLabel, isAgentCli, memoryLimitChoices, memoryLimitLabel, type PlanSettings, type RunSummary } from './runs-model';
import { stallMinutesChoices, stallMinutesLabel } from './stall-model';
import { planChain, type TestingLayer } from './testing-model';
import {
  SLIDER, SLIDERS, applyStop, applyStops, effectiveSliderSettings, positionLabel, positionsOf, positionsText, sliderDefaultsOf, sliderWarnings,
  startStops, stopIndex, type SliderContext, type SliderId, type SliderPositions,
} from './slider-model';
import type { ClaudePermissionMode, PlanSliderDefaults } from './wire/snapshot';
import './plan-sliders.css';

/** The layers and app settings a new plan of the workspace reads its sliders through. */
export function useSliderContext(workspaceId: string | null): SliderContext {
  const globalTesting = usePool((s) => s.globalSettings.testing);
  const workspaceTesting = usePool((s) => (workspaceId ? s.workspaceTesting[workspaceId] : undefined));
  const autoStages = usePool((s) => s.globalSettings.auto_accept_stages ?? DEFAULT_GLOBAL_SETTINGS.auto_accept_stages);
  const autoKnowledge = usePool((s) => s.globalSettings.auto_accept_knowledge ?? DEFAULT_GLOBAL_SETTINGS.auto_accept_knowledge);
  const skip = usePool((s) => s.globalSettings.claude_skip_permissions ?? DEFAULT_GLOBAL_SETTINGS.claude_skip_permissions);
  const permissionMode = usePool((s) => s.globalSettings.claude_permission_mode ?? null);
  const memory = usePool((s) => s.globalSettings.memory_limit_mb ?? null);
  return useMemo(() => ({
    above: planChain(globalTesting, workspaceTesting).slice(0, 2) as TestingLayer[],
    global: { auto_accept_stages: autoStages, auto_accept_knowledge: autoKnowledge, claude_skip_permissions: skip, claude_permission_mode: permissionMode, memory_limit_mb: memory },
  }), [globalTesting, workspaceTesting, autoStages, autoKnowledge, skip, permissionMode, memory]);
}

/** A new top-level plan's settings: the daemon's defaults with the workspace's starting stops written. */
export function newPlanSettings(defaults?: PlanSliderDefaults | null): PlanSettings {
  return applyStops({ ...DEFAULT_PLAN_SETTINGS }, startStops(defaults));
}

/** The stop each slider's thumb sits on while it reads Custom: the start stop, else the fallback. */
function initialThumbs(positions: SliderPositions): Record<SliderId, number> {
  const fallback = startStops(null);
  return Object.fromEntries(SLIDERS.map((slider) => {
    const position = positions[slider.id];
    return [slider.id, position === 'custom' ? stopIndex(slider.id, fallback[slider.id]) : position];
  })) as Record<SliderId, number>;
}

type Option = { value: string; label: string };

function AdvancedSelect({ id, label, value, options, isNew, disabled, onChange }: {
  id: string; label: string; value: string; options: Option[]; isNew?: boolean; disabled?: boolean; onChange: (value: string) => void;
}) {
  return (
    <div className="tset-row" data-field={id.slice(id.lastIndexOf('-') + 1)}>
      <label className="tset-label" htmlFor={id}>{label}{isNew && <span className="pd-new">new</span>}</label>
      <select id={id} className="ps-select" value={value} disabled={disabled} onChange={(event) => onChange(event.target.value)}>
        {options.map((option) => <option key={option.value} value={option.value}>{option.label}</option>)}
      </select>
    </div>
  );
}

const onOff = (on: boolean) => (on ? 'On' : 'Off');
const followOnOff = (follow: string, global: boolean): Option[] => [
  { value: 'follow', label: `${follow} (${onOff(global)})` },
  { value: 'true', label: 'On' },
  { value: 'false', label: 'Off' },
];
const optional = (value: boolean | null | undefined) => (value == null ? 'follow' : String(value));
const fromOptional = (value: string) => (value === 'follow' ? null : value === 'true');
const MAX_WORKERS = [1, 2, 3, 4, 5, 6, 7, 8];

/**
 * Claude Code's permission mode: what it starts in on its own (follow, left
 * out of the command so an older daemon never sees the field) or Always ask
 * (`default`). Follow names what Settings pins, if anything.
 */
export const permissionModeOptions = (global: ClaudePermissionMode | null | undefined): Option[] => [
  { value: 'follow', label: global === 'default' ? 'Follow Settings (Always ask)' : 'Claude’s own default' },
  { value: 'default', label: 'Always ask' },
];

/**
 * Advanced: every value the sliders write, each editable (a slider whose
 * values match no stop reads Custom, matching one snaps it back), and the
 * plan settings no slider covers.
 */
function AdvancedFields({ settings, context, positions, idPrefix, disabled, onChange }: {
  settings: PlanSettings; context: SliderContext; positions: SliderPositions; idPrefix: string; disabled?: boolean; onChange: (next: PlanSettings) => void;
}) {
  const globalCli = usePool((s) => s.globalSettings.default_cli ?? DEFAULT_GLOBAL_SETTINGS.default_cli);
  const globalStall = usePool((s) => s.globalSettings.worker_stall_minutes ?? DEFAULT_GLOBAL_SETTINGS.worker_stall_minutes);
  const globalOrchestratorSleep = usePool((s) => s.globalSettings.orchestrator_idle_sleep_minutes ?? DEFAULT_GLOBAL_SETTINGS.orchestrator_idle_sleep_minutes);
  const globalArchivedSleep = usePool((s) => s.globalSettings.archived_idle_sleep_minutes ?? DEFAULT_GLOBAL_SETTINGS.archived_idle_sleep_minutes);
  const set = (patch: Partial<PlanSettings>) => onChange({ ...settings, ...patch });
  const id = (key: string) => `${idPrefix}-${key}`;
  const head = (slider: SliderId | null, title: string) => {
    const position = slider ? positions[slider] : null;
    return (
      <span className="eyebrow">
        {title}
        {slider && position !== null && <b className={position === 'custom' ? 'custom' : undefined}>{positionLabel(slider, position)}</b>}
      </span>
    );
  };
  const minutes = (value: string) => (value === 'follow' ? null : Number(value));
  return (
    <div className="pd-adv-body">
      <div className="pd-adv-sec" data-section="testing">
        {head('testing', 'Testing')}
        <TestingFields layer="plan" own={settings.testing} above={context.above} disabled={!!disabled} idPrefix={id('testing')}
          onChange={(testing) => set({ testing })} />
      </div>
      <div className="pd-adv-sec" data-section="autonomy">
        {head('autonomy', 'Autonomy')}
        <div className="tset">
          <AdvancedSelect id={id('start_policy')} label="Step start" value={settings.start_policy} disabled={disabled}
            options={[{ value: 'auto', label: 'Auto' }, { value: 'manual', label: 'Manual' }]}
            onChange={(value) => set({ start_policy: value === 'manual' ? 'manual' : 'auto' })} />
          <AdvancedSelect id={id('auto_accept_stages')} label="Auto-accept proposed steps" value={optional(settings.auto_accept_stages)} disabled={disabled}
            options={followOnOff('Follow Settings', !!context.global.auto_accept_stages)} onChange={(value) => set({ auto_accept_stages: fromOptional(value) })} />
          <AdvancedSelect id={id('auto_accept_knowledge')} label="Auto-accept knowledge" value={optional(settings.auto_accept_knowledge)} disabled={disabled}
            options={followOnOff('Follow Settings', !!context.global.auto_accept_knowledge)} onChange={(value) => set({ auto_accept_knowledge: fromOptional(value) })} />
          <AdvancedSelect id={id('claude_skip_permissions')} label="Claude Code: skip permissions" value={optional(settings.claude_skip_permissions)} disabled={disabled}
            options={followOnOff('Follow app default', !!context.global.claude_skip_permissions)} onChange={(value) => set({ claude_skip_permissions: fromOptional(value) })} />
          <AdvancedSelect id={id('claude_permission_mode')} label="Claude Code: permission mode" isNew value={settings.claude_permission_mode ?? 'follow'} disabled={disabled}
            options={permissionModeOptions(context.global.claude_permission_mode)}
            onChange={(value) => set({ claude_permission_mode: value === 'default' ? 'default' : undefined })} />
        </div>
      </div>
      <div className="pd-adv-sec" data-section="size">
        {head('size', 'Step size')}
        <div className="tset">
          <AdvancedSelect id={id('granularity')} label="Plan detail" value={settings.granularity} disabled={disabled}
            options={SLIDER.size.stops.map((stop) => ({ value: stop.name, label: stop.label }))}
            onChange={(value) => set({ granularity: value as PlanSettings['granularity'] })} />
        </div>
      </div>
      <div className="pd-adv-sec" data-section="parallel">
        {head('parallel', 'Parallel')}
        <div className="tset">
          <AdvancedSelect id={id('max_workers')} label="Workers at once" isNew value={settings.max_workers == null ? 'none' : String(settings.max_workers)} disabled={disabled}
            options={[{ value: 'none', label: 'No limit' }, ...MAX_WORKERS.map((workers) => ({ value: String(workers), label: String(workers) }))]}
            onChange={(value) => set({ max_workers: value === 'none' ? null : Number(value) })} />
          <AdvancedSelect id={id('worktree_policy')} label="Worker checkout" value={settings.worktree_policy ?? 'main'} disabled={disabled}
            options={[{ value: 'main', label: 'Main checkout' }, { value: 'isolated', label: 'Isolated worktree' }, { value: 'auto-when-busy', label: 'Isolate when busy' }]}
            onChange={(value) => set({ worktree_policy: value as PlanSettings['worktree_policy'] })} />
        </div>
      </div>
      <div className="pd-adv-sec" data-section="other">
        {head(null, 'Everything else')}
        <div className="tset">
          <AdvancedSelect id={id('agent_cli')} label="Agent CLI" value={settings.agent_cli ?? 'global'} disabled={disabled}
            options={[{ value: 'global', label: `Global default (${agentCliLabel(globalCli)})` }, ...AGENT_CLIS]}
            onChange={(value) => set({ agent_cli: isAgentCli(value) ? value : null })} />
          <AdvancedSelect id={id('worker_assignment')} label="Workers" value={settings.worker_assignment} disabled={disabled}
            options={[{ value: 'fresh', label: 'Fresh' }, { value: 'reuse', label: 'Reuse' }]}
            onChange={(value) => set({ worker_assignment: value === 'reuse' ? 'reuse' : 'fresh' })} />
          <AdvancedSelect id={id('keep_completed_workers')} label="Finished workers" value={String(!!settings.keep_completed_workers)} disabled={disabled}
            options={[{ value: 'false', label: 'Close' }, { value: 'true', label: 'Keep' }]}
            onChange={(value) => set({ keep_completed_workers: value === 'true' })} />
          <AdvancedSelect id={id('memory_limit_mb')} label="Memory limit per pane" value={settings.memory_limit_mb == null ? 'follow' : String(settings.memory_limit_mb)} disabled={disabled}
            options={[
              { value: 'follow', label: `Settings default (${context.global.memory_limit_mb == null ? 'Automatic' : memoryLimitLabel(context.global.memory_limit_mb)})` },
              ...memoryLimitChoices(settings.memory_limit_mb).map((mb) => ({ value: String(mb), label: memoryLimitLabel(mb) })),
            ]}
            onChange={(value) => set({ memory_limit_mb: minutes(value) })} />
          <AdvancedSelect id={id('worker_stall_minutes')} label="Stalled worker after" value={settings.worker_stall_minutes == null ? 'follow' : String(settings.worker_stall_minutes)} disabled={disabled}
            options={[
              { value: 'follow', label: `Settings default (${stallMinutesLabel(globalStall)})` },
              ...stallMinutesChoices(settings.worker_stall_minutes).map((value) => ({ value: String(value), label: stallMinutesLabel(value) })),
            ]}
            onChange={(value) => set({ worker_stall_minutes: minutes(value) })} />
          {([
            ['orchestrator_idle_sleep_minutes', 'Orchestrator idle sleep', globalOrchestratorSleep],
            ['archived_idle_sleep_minutes', 'Idle sleep once archived', globalArchivedSleep],
          ] as const).map(([key, label, fallback]) => (
            <AdvancedSelect key={key} id={id(key)} label={label} value={settings[key] == null ? 'follow' : String(settings[key])} disabled={disabled}
              options={[
                { value: 'follow', label: `Settings default (${idleSleepLabel(fallback)})` },
                ...idleSleepChoices(settings[key]).map((value) => ({ value: String(value), label: idleSleepLabel(value) })),
              ]}
              onChange={(value) => set({ [key]: minutes(value) })} />
          ))}
        </div>
      </div>
      <p className="pd-adv-note">Plan notes, waits and the base branch stay in Plan settings, as now.</p>
    </div>
  );
}

/**
 * The four sliders over a plan's settings, the warnings for risky
 * combinations, and Advanced. Positions are derived from `settings`; moving a
 * slider writes its stop's values, editing a value under Advanced turns its
 * slider Custom unless the values match a stop again.
 */
export function PlanSliderFields({ settings, context, idPrefix, disabled, collapsed, onChange }: {
  settings: PlanSettings; context: SliderContext; idPrefix: string; disabled?: boolean;
  /** Sliders hidden (a subplan still the same as its parent); warnings and Advanced stay. */
  collapsed?: boolean;
  onChange: (next: PlanSettings) => void;
}) {
  const effective = useMemo(() => effectiveSliderSettings(settings, context), [settings, context]);
  const positions = useMemo(() => positionsOf(effective), [effective]);
  const [thumbs, setThumbs] = useState(() => initialThumbs(positions));
  // A slider that reads a stop moves its thumb there; a Custom one keeps the last.
  useEffect(() => {
    setThumbs((current) => {
      const next = { ...current };
      for (const slider of SLIDERS) {
        const position = positions[slider.id];
        if (position !== 'custom') next[slider.id] = position;
      }
      return next;
    });
  }, [positions]);
  // The commit limit is not in what the UI reads, so the memory warning stays off here.
  const warnings = sliderWarnings(effective);
  return <>
    {!collapsed && <div className="pd-sliders">
      {SLIDERS.map((slider) => (
        <Slider key={slider.id} def={slider} position={positions[slider.id]} thumb={thumbs[slider.id]} id={`${idPrefix}-${slider.id}`} disabled={disabled}
          onChange={(stop) => {
            setThumbs((current) => ({ ...current, [slider.id]: stop }));
            onChange(applyStop(slider.id, stop, settings));
          }} />
      ))}
    </div>}
    {warnings.length > 0 && <div className="pd-warns">
      {warnings.map((warning) => <p key={warning.id} className="pd-warn" role="status" data-warning={warning.id}><b>{warning.title}</b>{warning.body}</p>)}
    </div>}
    <details className="pd-adv">
      <summary>Advanced <small>what the sliders set, and the rest</small></summary>
      <AdvancedFields settings={settings} context={context} positions={positions} idPrefix={`${idPrefix}-adv`} disabled={disabled} onChange={onChange} />
    </details>
  </>;
}

/** What the create dialog makes: a plan in a workspace, or a subplan under `parent`. */
export interface CreatePlanTarget {
  workspaceId: string;
  /** The workspace's display name. */
  workspaceName: string;
  root: string;
  parent?: RunSummary;
}

/**
 * New plan / New subplan: the plan name and the four sliders. A plan starts
 * at its workspace's slider defaults (else Normal / Brief me / Balanced /
 * Up to 2), a subplan as a copy of its parent's settings, collapsed to one
 * line until Change. Create sends `run-create` with the testing layer, then
 * the other settings (`run-set-settings`) once the plan exists; "Make these
 * the defaults" also stores the positions for the workspace.
 */
export function CreatePlanDialog({ target, onClose }: { target: CreatePlanTarget; onClose: () => void }) {
  const { workspaceId, workspaceName, root, parent } = target;
  const live = usePool((s) => s.conn === 'live');
  const demo = usePool((s) => s.conn === 'demo');
  const storedDefaults = usePool((s) => s.workspaceSliderDefaults[workspaceId]);
  const context = useSliderContext(workspaceId);
  const [start] = useState<PlanSettings>(() => (parent
    ? structuredClone({ ...DEFAULT_PLAN_SETTINGS, ...parent.settings })
    : newPlanSettings(usePool.getState().workspaceSliderDefaults[workspaceId])));
  const [settings, setSettings] = useState<PlanSettings>(start);
  const [name, setName] = useState('');
  const [inherit, setInherit] = useState(!!parent);
  const [saveDefault, setSaveDefault] = useState(false);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // Remounted by Reset, so the sliders' thumbs start over too.
  const [generation, setGeneration] = useState(0);
  const uid = useId();
  const titleId = `${uid}-title`;
  const nameRef = useRef<HTMLInputElement>(null);
  const dialogRef = useDialogFocus<HTMLFormElement>(true, onClose);
  // After the dialog focuses its first control (the close button): the name.
  useEffect(() => { queueMicrotask(() => nameRef.current?.focus()); }, []);

  const positions = useMemo(() => positionsOf(effectiveSliderSettings(settings, context)), [settings, context]);
  const changed = JSON.stringify(settings) !== JSON.stringify(start);
  const title = name.trim();
  const canCreate = live && !!title && !pending;

  const submit = async (event?: FormEvent) => {
    event?.preventDefault();
    if (!canCreate) return;
    setPending(true);
    setError(null);
    const state = usePool.getState();
    if (saveDefault && !parent) {
      const refused = await state.setWorkspaceSliderDefaults(workspaceId, sliderDefaultsOf(positions, storedDefaults));
      if (refused) {
        setPending(false);
        setError(`Defaults not saved: ${refused}`);
        return;
      }
    }
    const refused = await state.createRun(title, root, undefined, parent?.id, undefined, settings.testing, settings);
    if (refused) {
      setPending(false);
      setError(refused);
      return;
    }
    onClose();
  };

  const dismissBackdrop = (event: MouseEvent<HTMLDivElement>) => {
    if (event.target === event.currentTarget) onClose();
  };

  // On the body: the sidebar that opens it is a transformed drawer on narrow screens.
  return createPortal(
    <div className="launch-layer pd-layer" onMouseDown={dismissBackdrop}>
      <form ref={dialogRef} className="launch-dialog pd-dialog" role="dialog" aria-modal="true" aria-labelledby={titleId} onSubmit={(event) => void submit(event)}>
        <div className="launch-head">
          <div>
            <span className="eyebrow">{parent ? 'New subplan' : 'New plan'}</span>
            <h2 id={titleId}>{parent ? `Under ${parent.title}` : `In ${workspaceName}`}</h2>
          </div>
          <button className="ib" type="button" aria-label="Close" title="Close (Esc)" onClick={onClose}>×</button>
        </div>
        <div className="pd-body">
          <label className="pd-field">
            <span className="pd-field-label">Plan name</span>
            <input ref={nameRef} className="ps-input ps-title-input" value={name} placeholder="e.g. Make Netlify builds faster" autoComplete="off"
              onChange={(event) => setName(event.target.value)} />
          </label>
          {parent && inherit ? (
            <div className="pd-inherit">
              <div className="pd-inherit-copy">
                <b>Same as {parent.title}</b>
                <span title={positionsText(positions)}>{positionsText(positions)}</span>
              </div>
              <button type="button" className="btn sm" onClick={() => setInherit(false)}>Change</button>
            </div>
          ) : <>
            <p className="pd-from">
              {parent ? <>Starts as <b>{parent.title}</b></> : <>Defaults of <b>{workspaceName}</b></>}
              {changed && <button type="button" onClick={() => { setSettings(start); setGeneration((n) => n + 1); }}>Reset</button>}
            </p>
          </>}
          <PlanSliderFields key={generation} settings={settings} context={context} idPrefix={`${uid}-s`} collapsed={!!parent && inherit}
            onChange={setSettings} />
          {error && <p className="pd-error" role="alert">{error}</p>}
          {!live && !demo && <p className="pd-error" role="status">Connect to the daemon to create plans.</p>}
        </div>
        <div className="launch-actions pd-actions">
          {!parent && <label className="pd-save-default">
            <input type="checkbox" checked={saveDefault} onChange={(event) => setSaveDefault(event.target.checked)} />
            Make these the defaults for {workspaceName}
          </label>}
          <button className="btn" type="button" onClick={onClose}>Cancel</button>
          <button className="btn p" type="submit" disabled={!canCreate} title={!live ? 'Connect to the daemon to create plans' : title ? undefined : 'Name the plan first'}>Create plan</button>
        </div>
      </form>
    </div>,
    document.body,
  );
}
