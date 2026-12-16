import { useEffect, useId, useMemo, useState, type ReactNode } from 'react';
import { usePool } from './store';
import { Icon } from './icons';
import { useDialogFocus } from './use-dialog-focus';
import { stallMinutesChoices, stallMinutesLabel } from './stall-model';
import { SkipPermissionsWarning } from './LaunchModal';
import { AFTER_RESTART, AGENT_CLIS, afterRestartLabel, isAfterRestart, DEFAULT_GLOBAL_SETTINGS, agentCliLabel, childrenOf, effectiveAgentCli, effectiveClaudeSkipPermissions, effectivelyArchived, idleSleepChoices, idleSleepLabel, isAgentCli, memoryLimitChoices, memoryLimitLabel, siblingsOf, workspaceKey, type PlanSettings, type RunSummary } from './runs-model';
import { permissionModeOptions } from './CreatePlanDialog';
import type { AfterRestart, AgentCli, ClaudePermissionMode, WorktreePolicy } from './wire/snapshot';
import { BASE_BRANCH, orderedCandidates, type BaseCandidate } from './attention-model';
import { BranchPicker, type BranchChoice } from './BranchPicker';
import { candidateBranch, useRepoBranches, workspaceBaseOf, type BranchLoad } from './branch-model';
import { PlanTestingFields } from './TestingSettings';
import { PlanNotesField } from './PlanNotes';
import { BusyLabel, useInflight } from './Busy';
import { runKey } from './inflight';
import { accountLabel, accountsShown, inheritLabel, pickableAccounts, planAccountChain, resolveAccount } from './claude-accounts-model';

type Option<T> = { value: T; label: string; summary: string };

const GRANULARITY: Option<PlanSettings['granularity']>[] = [
  { value: 'broad', label: 'Broad', summary: 'Broad' },
  { value: 'balanced', label: 'Balanced', summary: 'Balanced' },
  { value: 'focused', label: 'Focused', summary: 'Focused' },
];
const WORKERS: Option<PlanSettings['worker_assignment']>[] = [
  { value: 'fresh', label: 'Fresh', summary: 'Fresh workers' },
  { value: 'reuse', label: 'Reuse', summary: 'Reuse workers' },
];
const START: Option<PlanSettings['start_policy']>[] = [
  { value: 'auto', label: 'Auto', summary: 'Auto start' },
  { value: 'manual', label: 'Manual', summary: 'Manual start' },
];
const CHECKOUT: Option<WorktreePolicy>[] = [
  { value: 'main', label: 'Main checkout', summary: 'Main checkout' },
  { value: 'isolated', label: 'Isolated worktree', summary: 'Isolated worktrees' },
  { value: 'auto-when-busy', label: 'Isolate when busy', summary: 'Isolate when busy' },
];
const FINISHED: Option<boolean>[] = [
  { value: false, label: 'Close', summary: 'Close finished' },
  { value: true, label: 'Keep', summary: 'Keep finished' },
];

type Key = 'agent_cli' | 'claude_skip_permissions' | 'claude_permission_mode' | 'auto_accept_stages' | 'auto_accept_knowledge' | 'granularity' | 'worker_assignment' | 'start_policy' | 'worktree_policy' | 'keep_completed_workers' | 'orchestrator_idle_sleep_minutes' | 'archived_idle_sleep_minutes' | 'after_restart' | 'memory_limit_mb' | 'dispatch_memory_reserve_mb' | 'worker_stall_minutes' | 'claude_account' | 'claude_stay_on_account';
type Values = {
  agent_cli: AgentCli | null;
  claude_skip_permissions: boolean | null;
  /** `null` = no pin of the plan's own (left out of the command). */
  claude_permission_mode: ClaudePermissionMode | null;
  auto_accept_stages: boolean | null;
  auto_accept_knowledge: boolean | null;
  granularity: PlanSettings['granularity'];
  worker_assignment: PlanSettings['worker_assignment'];
  start_policy: PlanSettings['start_policy'];
  worktree_policy: WorktreePolicy;
  keep_completed_workers: boolean;
  /** `null` follows Settings. */
  orchestrator_idle_sleep_minutes: number | null;
  archived_idle_sleep_minutes: number | null;
  /** `null` follows Settings. */
  after_restart: AfterRestart | null;
  /** MiB; 0 = no limit, `null` follows Settings. */
  memory_limit_mb: number | null;
  /** MiB kept free when a worker starts; 0 = off, `null` follows Settings. */
  dispatch_memory_reserve_mb: number | null;
  /** 0 = off, `null` follows Settings. */
  worker_stall_minutes: number | null;
  /** A Claude account's id; `null` inherits (parent plan, workspace, Settings). */
  claude_account: string | null;
  claude_stay_on_account: boolean;
};

/** Settings with the daemon's defaults filled in, so values compare exactly. */
function valuesOf(settings: PlanSettings): Values {
  return {
    agent_cli: settings.agent_cli ?? null,
    claude_skip_permissions: settings.claude_skip_permissions ?? null,
    claude_permission_mode: settings.claude_permission_mode ?? null,
    auto_accept_stages: settings.auto_accept_stages ?? null,
    auto_accept_knowledge: settings.auto_accept_knowledge ?? null,
    granularity: settings.granularity,
    worker_assignment: settings.worker_assignment,
    start_policy: settings.start_policy,
    worktree_policy: settings.worktree_policy ?? 'main',
    keep_completed_workers: settings.keep_completed_workers ?? false,
    orchestrator_idle_sleep_minutes: settings.orchestrator_idle_sleep_minutes ?? null,
    archived_idle_sleep_minutes: settings.archived_idle_sleep_minutes ?? null,
    after_restart: settings.after_restart ?? null,
    memory_limit_mb: settings.memory_limit_mb ?? null,
    dispatch_memory_reserve_mb: settings.dispatch_memory_reserve_mb ?? null,
    worker_stall_minutes: settings.worker_stall_minutes ?? null,
    claude_account: settings.claude_account ?? null,
    claude_stay_on_account: settings.claude_stay_on_account ?? false,
  };
}

/**
 * The settings `run-set-settings` gets: no pin leaves `claude_permission_mode`
 * out, so a daemon from before the field never sees it.
 */
function settingsToSend(settings: PlanSettings, values: Values, patch: Partial<PlanSettings>): PlanSettings {
  const next: PlanSettings = { ...settings, ...values, ...patch };
  if (next.claude_permission_mode == null) delete next.claude_permission_mode;
  if (next.claude_account == null) delete next.claude_account;
  if (!next.claude_stay_on_account) delete next.claude_stay_on_account;
  return next;
}

const summaryOf = <T,>(options: Option<T>[], value: T) => (options.find((option) => option.value === value) ?? options[0]).summary;

/** Effective settings in reading order, e.g. OMP · Balanced · Fresh workers · … */
/**
 * The plan header's settings line: only what the four sliders do not cover
 * (the agent CLI, worker assignment, finished workers). Granularity, start,
 * checkout, auto-accepts and skip permissions read on the sliders.
 */
export function planSettingsSummary(settings: PlanSettings, globalCli: AgentCli): string[] {
  const values = valuesOf(settings);
  return [
    agentCliLabel(effectiveAgentCli(settings, { default_cli: globalCli })),
    summaryOf(WORKERS, values.worker_assignment),
    summaryOf(FINISHED, values.keep_completed_workers),
  ];
}

function Segmented<T>({ labelId, options, value, disabled, onChange }: { labelId: string; options: Option<T>[]; value: T; disabled: boolean; onChange: (value: T) => void }) {
  return <div className="ps-seg" role="group" aria-labelledby={labelId}>
    {options.map((option) => {
      const on = option.value === value;
      return <button key={String(option.value)} type="button" className={on ? 'on' : undefined} aria-pressed={on} disabled={disabled} onClick={() => onChange(option.value)}>{option.label}</button>;
    })}
  </div>;
}

function Field({ id, label, help, saved, saving, slowHint, error, children }: {
  id: string; label: string; help: string; saved: boolean; saving?: boolean; slowHint?: string; error?: string; children: ReactNode;
}) {
  return <div className="ps-field" data-field={id} aria-busy={saving || undefined}>
    <div className="ps-label">
      <span id={`${id}-label`} className="ps-name">{label}</span>
      <span className="ps-saved" role="status">{saving ? <BusyLabel label={slowHint ?? 'Saving…'} /> : saved ? 'Saved' : ''}</span>
    </div>
    {children}
    <small id={`${id}-help`} className="ps-help">{help}</small>
    {error && <small className="ps-error" role="alert">Not applied: {error}</small>}
  </div>;
}

const onOff = (on: boolean) => (on ? 'On' : 'Off');

/**
 * Claude Code skip-permissions: follow the app default (null), On or Off.
 * Claude Code only: disabled with that reason while the plan runs omp.
 */
function SkipPermissionsField({ id, saved, saving, slowHint, error, value, globalValue, claude, live, onChange }: {
  id: string; saved: boolean; saving?: boolean; slowHint?: string; error?: string; value: boolean | null; globalValue: boolean; claude: boolean; live: boolean; onChange: (value: boolean | null) => void;
}) {
  const effective = value ?? globalValue;
  const help = claude ? 'For new Claude Code sessions; running ones keep theirs.' : 'Claude Code only. This plan uses OMP.';
  return <Field id={id} label="Claude Code: skip permissions" help={help} saved={saved} saving={saving} slowHint={slowHint} error={error}>
    <select id={id} className="ps-select" aria-labelledby={`${id}-label`} aria-describedby={`${id}-help`} value={value === null ? 'global' : String(value)} disabled={!live || !claude}
      onChange={(event) => onChange(event.target.value === 'global' ? null : event.target.value === 'true')}>
      <option value="global">Follow app default ({onOff(globalValue)})</option>
      <option value="true">On</option>
      <option value="false">Off</option>
    </select>
    {claude && effective && <SkipPermissionsWarning />}
  </Field>;
}

/**
 * Claude Code permission mode: Claude's own default (no pin; it may start in
 * auto mode) or Always ask (`--permission-mode default`). Claude Code only,
 * and moot while the plan skips permissions.
 */
function PermissionModeField({ id, saved, error, value, globalValue, claude, skip, live, onChange }: {
  id: string; saved: boolean; error?: string; value: ClaudePermissionMode | null; globalValue: ClaudePermissionMode | null; claude: boolean; skip: boolean; live: boolean; onChange: (value: ClaudePermissionMode | null) => void;
}) {
  const help = !claude ? 'Claude Code only. This plan uses OMP.'
    : skip ? 'Not used while Claude Code skips permissions.'
    : 'Always ask: Claude Code asks before running commands, even with auto mode on. For new and resumed sessions.';
  return <Field id={id} label="Claude Code: permission mode" help={help} saved={saved} error={error}>
    <select id={id} className="ps-select" aria-labelledby={`${id}-label`} aria-describedby={`${id}-help`} value={value ?? 'follow'} disabled={!live || !claude}
      onChange={(event) => onChange(event.target.value === 'default' ? 'default' : null)}>
      {permissionModeOptions(globalValue).map((option) => <option key={option.value} value={option.value}>{option.label}</option>)}
    </select>
  </Field>;
}

/** Inherit (null) the Settings value, or override it with On or Off. */
const INHERIT_ON_OFF: Option<boolean | null>[] = [
  { value: null, label: 'Inherit', summary: 'Inherit' },
  { value: true, label: 'On', summary: 'On' },
  { value: false, label: 'Off', summary: 'Off' },
];

/** An auto-accept override: Inherit shows the global value it follows. */
function AutoAcceptField({ id, saved, saving, slowHint, error, label, value, globalValue, what, disabled, onChange }: {
  id: string; saved: boolean; saving?: boolean; slowHint?: string; error?: string; label: string; value: boolean | null; globalValue: boolean; what: string; disabled: boolean; onChange: (value: boolean | null) => void;
}) {
  const help = value === null
    ? `Inherits Settings: ${onOff(globalValue)}. ${what}`
    : what;
  return <Field id={id} label={label} help={help} saved={saved} saving={saving} slowHint={slowHint} error={error}>
    <Segmented labelId={`${id}-label`} options={INHERIT_ON_OFF} value={value} disabled={disabled} onChange={onChange} />
  </Field>;
}

/** Repos a plan chooses a base for: a multi-repo workspace's repos, else the single repo (""). */
export function planRepos(run: Pick<RunSummary, 'workspaceRepos' | 'branches' | 'baseBranches'>): string[] {
  if (Array.isArray(run.workspaceRepos)) return run.workspaceRepos;
  const known = [...(run.branches ?? []).map((branch) => branch.repo), ...(run.baseBranches ?? []).map((base) => base.repo)];
  return known.length ? [...new Set(known)].sort() : [''];
}

const NO_CANDIDATES: BaseCandidate[] = [];

/**
 * Base branch for one repo. The plan branch forks from it at the first
 * dispatch and lands into it, so it is chosen before then; afterwards it is
 * shown, fixed. The picker lists the repo's branches (`repo-branches`); its
 * first option is the workspace default. Until the list loads, the
 * branches a base-branch attention item offered stand in.
 */
function BaseBranchField({ run, repo, id, live, load }: { run: RunSummary; repo: string; id: string; live: boolean; load: BranchLoad }) {
  const branch = run.branches?.find((candidate) => candidate.repo === repo);
  const chosen = run.baseBranches?.find((base) => base.repo === repo)?.base_branch;
  const candidates = usePool((s) => s.attention.find((item) => item.kind === BASE_BRANCH && item.runId === run.id && (item.repo ?? '') === repo)?.baseCandidates ?? NO_CANDIDATES);
  const workspaceBases = usePool((s) => s.workspaceBases[workspaceKey(run.root, run.id)]);
  const error = usePool((s) => s.baseBranchErrors[`${run.id}
${repo}`]);
  const [pending, setPending] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  const label = repo ? `Base branch · ${repo}` : 'Base branch';

  useEffect(() => {
    if (pending === null) return;
    if (error) setPending(null);
    else if (chosen === pending) {
      setPending(null);
      setSaved(true);
    }
  }, [pending, error, chosen]);
  useEffect(() => {
    if (!saved) return;
    const timer = setTimeout(() => setSaved(false), 2000);
    return () => clearTimeout(timer);
  }, [saved]);
  const fromCandidates = useMemo(() => orderedCandidates(candidates).map(candidateBranch), [candidates]);

  if (branch) {
    return <Field id={id} label={label} help={`Fixed when ${branch.plan_branch} was created; Land merges the plan into it.`} saved={false}>
      <p className="ps-value">{branch.base_branch}</p>
    </Field>;
  }
  const listing = load.status === 'ready' ? load.listing.repos.find((candidate) => candidate.repo === repo) : undefined;
  const listed = listing && !listing.error ? listing.branches : undefined;
  const loadError = load.status === 'error' ? load.error : listing?.error ?? undefined;
  const workspaceBase = workspaceBaseOf(workspaceBases, repo) ?? listing?.workspace_base ?? undefined;
  const defaultBranch = workspaceBase ?? listing?.checked_out ?? undefined;
  const choose = (name: string, createLocal = false) => {
    const next = name.trim();
    if (!live || !next || next === (pending ?? chosen)) return;
    setSaved(false);
    setPending(next);
    void usePool.getState().setBaseBranch(run.id, repo, next, createLocal);
  };
  const onChange = (choice: BranchChoice) => {
    if (choice.kind === 'branch') choose(choice.branch.name, !!choice.branch.remote_only);
    // A plan's own base can be replaced, not removed: choosing the default sets the default's branch.
    else if (chosen && defaultBranch) choose(defaultBranch);
  };
  const help = chosen
    ? `The plan branch forks from ${chosen} and lands into it.`
    : workspaceBase
      ? `Uses the workspace default, ${workspaceBase}. Change it in Settings.`
      : 'Uses the branch checked out in the workspace, when that is safe.';
  return <Field id={id} label={label} saved={saved} error={error} help={help}>
    <BranchPicker id={id} labelledBy={`${id}-label`} branches={listed ?? fromCandidates} value={pending ?? chosen ?? null} disabled={!live}
      defaultOption={{
        label: defaultBranch ? `Workspace default (${defaultBranch})` : 'Workspace default',
        detail: workspaceBase ? 'Follows the base set for the workspace in Settings.' : 'No workspace base is set: the checked-out branch is used when that is safe.',
      }}
      freeform={!listed} onChange={onChange} />
    {load.status === 'loading' && <small className="ps-status" role="status">Loading branches…</small>}
    {loadError && <small className="ps-status" role="status">Branches could not be loaded ({loadError}); type a branch name to use it.</small>}
  </Field>;
}

/** The `run-edit` field that last asked, so its refusal shows beside it. */
type EditField = 'title' | 'parent' | 'waits';

/**
 * The plan's name (`run-edit` with `title`). Enter or leaving the field
 * saves; an empty name is refused and the refusal shows beside it.
 */
function PlanNameField({ run, uid, live, lastField, setLastField }: { run: RunSummary; uid: string; live: boolean; lastField: EditField | null; setLastField: (field: EditField) => void }) {
  const error = usePool((s) => s.planEditErrors[run.id]);
  const pending = usePool((s) => !!s.planEditPending[run.id]);
  const demo = usePool((s) => s.conn === 'demo');
  const [draft, setDraft] = useState(run.title);
  const [saved, setSaved] = useState(false);
  // A rename from elsewhere (the header, another client) replaces the draft.
  useEffect(() => setDraft(run.title), [run.title]);
  useEffect(() => {
    if (!saved) return;
    const timer = setTimeout(() => setSaved(false), 2000);
    return () => clearTimeout(timer);
  }, [saved]);
  const canEdit = (live || demo) && !pending;
  const save = () => {
    if (!canEdit || draft === run.title) return;
    if (draft.trim() === run.title) {
      setDraft(run.title);
      return;
    }
    setLastField('title');
    setSaved(false);
    void usePool.getState().editPlan(run.id, { title: draft }).then((ok) => { if (ok) setSaved(true); });
  };
  const id = `${uid}-title`;
  return <Field id={id} label="Plan name" help="Shown in the sidebar, Home and the plan header; the plan branch keeps its name." saved={saved} error={lastField === 'title' ? error : undefined}>
    <input id={id} className="ps-input ps-title-input" aria-labelledby={`${id}-label`} aria-describedby={`${id}-help`} value={draft} disabled={!canEdit}
      onChange={(event) => setDraft(event.target.value)}
      onBlur={save}
      onKeyDown={(event) => { if (event.key === 'Enter') { event.preventDefault(); save(); } }} />
  </Field>;
}

const UNTIL: Option<'done' | 'landed'>[] = [
  { value: 'done', label: 'Done', summary: 'Done' },
  { value: 'landed', label: 'Landed', summary: 'Landed' },
];

/**
 * Where the plan sits among its workspace's plans (`run-edit`): its parent
 * plan, and the sibling plans it waits for before any of its steps start.
 * Changes apply at once; a refusal (a cycle, the depth limit, a plan that
 * others wait for) shows beside the field that asked.
 */
function FamilyFields({ run, uid, live, lastField, setLastField }: { run: RunSummary; uid: string; live: boolean; lastField: EditField | null; setLastField: (field: EditField) => void }) {
  const runs = usePool((s) => s.runs);
  const error = usePool((s) => s.planEditErrors[run.id]);
  const pending = usePool((s) => !!s.planEditPending[run.id]);
  const demo = usePool((s) => s.conn === 'demo');
  const [saved, setSaved] = useState<'parent' | 'waits' | null>(null);
  useEffect(() => {
    if (!saved) return;
    const timer = setTimeout(() => setSaved(null), 2000);
    return () => clearTimeout(timer);
  }, [saved]);
  const canEdit = (live || demo) && !pending;
  const hasChildren = childrenOf(runs, run.id).length > 0;
  const key = workspaceKey(run.root, run.id);
  // Top-level plans of the same workspace that are not archived.
  const parents = runs.filter((other) => other.id !== run.id && !other.parent && !other.archived && workspaceKey(other.root, other.id) === key);
  const waits = run.waits ?? [];
  const until = waits[0]?.until ?? 'done';
  // Siblings to wait for; an archived one stays listed only while waited for.
  const siblings = siblingsOf(runs, run.id).filter((other) => !effectivelyArchived(other, runs) || waits.some((wait) => wait.run_id === other.id));
  const parentTitle = run.parent ? runs.find((other) => other.id === run.parent)?.title ?? run.parent : null;

  const edit = (field: 'parent' | 'waits', change: Parameters<ReturnType<typeof usePool.getState>['editPlan']>[1]) => {
    if (!canEdit) return;
    setLastField(field);
    setSaved(null);
    void usePool.getState().editPlan(run.id, change).then((ok) => { if (ok) setSaved(field); });
  };
  const setParent = (parent: string) => {
    if (parent === (run.parent ?? '')) return;
    // Waits only name siblings, so moving the plan clears them in the same edit.
    edit('parent', waits.length ? { parent, waits: [] } : { parent });
  };
  const setWaits = (ids: string[], nextUntil = until) => edit('waits', { waits: ids.map((id) => ({ run_id: id, until: nextUntil })) });
  const waitIds = waits.map((wait) => wait.run_id);
  const toggleWait = (id: string) => setWaits(waitIds.includes(id) ? waitIds.filter((other) => other !== id) : [...waitIds, id]);

  const parentHelp = hasChildren
    ? 'This plan has subplans, so it stays top-level.'
    : run.parent
      ? `A subplan of ${parentTitle}; its progress counts toward the parent.${waits.length ? ' Moving it clears its waits.' : ''}`
      : `A subplan groups under a top-level plan of this workspace.${waits.length ? ' Moving it clears its waits.' : ''}`;
  const waitHelp = !siblings.length
    ? (run.parent ? 'No other subplans of this parent to wait for.' : 'No other top-level plans in this workspace to wait for.')
    : waits.length
      ? `Its steps start once ${until === 'landed' ? 'every checked plan has finished and landed' : 'every checked plan has finished'}; a released wait stays released.`
      : 'Start this plan only after sibling plans finish.';
  return <>
    <Field id={`${uid}-parent`} label="Parent plan" help={parentHelp} saved={saved === 'parent'} error={lastField === 'parent' ? error : undefined}>
      <select id={`${uid}-parent`} className="ps-select" aria-labelledby={`${uid}-parent-label`} aria-describedby={`${uid}-parent-help`} value={run.parent ?? ''} disabled={!canEdit || hasChildren}
        onChange={(event) => setParent(event.target.value)}>
        <option value="">None (top-level plan)</option>
        {parents.map((other) => <option key={other.id} value={other.id}>{other.title}</option>)}
        {run.parent && !parents.some((other) => other.id === run.parent) && <option value={run.parent}>{parentTitle}</option>}
      </select>
    </Field>
    <Field id={`${uid}-waits`} label="Wait for" help={waitHelp} saved={saved === 'waits'} error={lastField === 'waits' ? error : undefined}>
      {siblings.length > 0 && <div className="ps-waits" role="group" aria-labelledby={`${uid}-waits-label`} aria-describedby={`${uid}-waits-help`}>
        {siblings.map((other) => {
          const wait = waits.find((candidate) => candidate.run_id === other.id);
          return <label key={other.id} className="ps-check">
            <input type="checkbox" checked={!!wait} disabled={!canEdit} onChange={() => toggleWait(other.id)} />
            <span className="ps-check-t">{other.title}</span>
            {wait?.released_at && <small className="ps-check-tag">released</small>}
          </label>;
        })}
      </div>}
      {waits.length > 0 && <div className="ps-until">
        <span id={`${uid}-until-label`} className="ps-sub">Until</span>
        <Segmented labelId={`${uid}-until-label`} options={UNTIL} value={until} disabled={!canEdit} onChange={(value) => { if (value !== until) setWaits(waitIds, value); }} />
        <button type="button" className="btn sm ghost" disabled={!canEdit} onClick={() => setWaits([])}>Clear wait</button>
      </div>}
    </Field>
  </>;
}

type FieldProps = { id: string; saved: boolean; error?: string; saving: boolean; slowHint?: string };

/**
 * "Claude account": Inherit (what the parent plan, workspace or Settings
 * pick, named) or one of the enabled, ready accounts; and "Stay on this
 * account". Shown while more than one account is enabled or the plan
 * already picks one; new Claude sessions of the plan start on it.
 */
function ClaudeAccountFields({ run, field, value, stay, claude, disabled, onAccount, onStay }: {
  run: RunSummary; field: (key: Key) => FieldProps; value: string | null; stay: boolean; claude: boolean; disabled: boolean;
  onAccount: (value: string | null) => void; onStay: (value: boolean) => void;
}) {
  const accounts = usePool((s) => s.claudeAccounts);
  const runs = usePool((s) => s.runs);
  const workspace = usePool((s) => s.workspaceClaudeAccount[workspaceKey(run.root, run.id)]);
  const global = usePool((s) => s.globalSettings.claude_default_account);
  if (!accountsShown(accounts) && !value && !stay) return null;
  // What Inherit gives: the chain without the plan's own pick.
  const inherited = resolveAccount(accounts, [null, ...planAccountChain(runs, run.id).slice(1)], workspace, global);
  const offered = pickableAccounts(accounts);
  const kept = value && !offered.some((account) => account.id === value) ? value : null;
  const id = field('claude_account').id;
  const stayField = field('claude_stay_on_account');
  return <>
    <Field {...field('claude_account')} label="Claude account" help={claude
      ? 'New Claude Code sessions of this plan (orchestrator and workers) start on it; running and sleeping ones keep theirs. Subplans inherit it unless they pick their own.'
      : 'Used once this plan runs Claude Code. Subplans inherit it unless they pick their own.'}>
      <select id={id} className="ps-select" aria-labelledby={`${id}-label`} aria-describedby={`${id}-help`} value={value ?? 'inherit'} disabled={disabled}
        onChange={(event) => onAccount(event.target.value === 'inherit' ? null : event.target.value)}>
        <option value="inherit">{inheritLabel(inherited)}</option>
        {offered.map((account) => <option key={account.id} value={account.id}>{account.label || account.id}</option>)}
        {kept && <option value={kept}>{accountLabel(accounts, kept)} (not available)</option>}
      </select>
    </Field>
    <Field {...stayField} label="Stay on this account" help="On: Sambl never moves this plan's work to another Claude account by itself, not even at a limit; it waits for the reset instead.">
      <Segmented labelId={`${stayField.id}-label`} options={STAY} value={stay} disabled={disabled} onChange={onStay} />
    </Field>
  </>;
}

const STAY: Option<boolean>[] = [
  { value: false, label: 'Off', summary: 'May move' },
  { value: true, label: 'On', summary: 'Stays' },
];

/**
 * Plan settings panel. OrchView renders it inside the plan panel, so it opens
 * over the plan and never over the orchestrator terminal. Changes apply
 * immediately: the control shows the
 * new value while the daemon confirms, then "Saved" beside the field, or the
 * rejection beside the field and the confirmed value again.
 */
export function PlanSettingsPanel({ run, onClose }: { run: RunSummary; onClose: () => void }) {
  const live = usePool((s) => s.conn === 'live');
  const error = usePool((s) => s.planSettingsErrors[run.id]);
  const globalCli = usePool((s) => s.globalSettings.default_cli);
  const globalAfterRestart = usePool((s) => s.globalSettings.after_restart ?? 'workers');
  const globalOrchestratorSleep = usePool((s) => s.globalSettings.orchestrator_idle_sleep_minutes ?? DEFAULT_GLOBAL_SETTINGS.orchestrator_idle_sleep_minutes);
  const globalArchivedSleep = usePool((s) => s.globalSettings.archived_idle_sleep_minutes ?? DEFAULT_GLOBAL_SETTINGS.archived_idle_sleep_minutes);
  const globalMemoryLimit = usePool((s) => s.globalSettings.memory_limit_mb ?? null);
  const globalReserve = usePool((s) => s.globalSettings.dispatch_memory_reserve_mb ?? 2048);
  const globalStall = usePool((s) => s.globalSettings.worker_stall_minutes ?? DEFAULT_GLOBAL_SETTINGS.worker_stall_minutes);
  const globalSkip = usePool((s) => s.globalSettings.claude_skip_permissions ?? DEFAULT_GLOBAL_SETTINGS.claude_skip_permissions);
  const globalPermissionMode = usePool((s) => s.globalSettings.claude_permission_mode ?? null);
  const globalAutoStages = usePool((s) => s.globalSettings.auto_accept_stages ?? DEFAULT_GLOBAL_SETTINGS.auto_accept_stages);
  const globalAutoKnowledge = usePool((s) => s.globalSettings.auto_accept_knowledge ?? DEFAULT_GLOBAL_SETTINGS.auto_accept_knowledge);
  const ref = useDialogFocus<HTMLElement>(true, onClose);
  const uid = useId();
  const titleId = `${uid}-title`;
  const [pending, setPending] = useState<Partial<Values>>({});
  // 'testing': the testing fields asked last, so a refusal shows beside them.
  const [lastKey, setLastKey] = useState<Key | 'testing' | null>(null);
  const [lastEdit, setLastEdit] = useState<EditField | null>(null);
  const [saved, setSaved] = useState<{ key: Key } | null>(null);
  const inflight = useInflight(runKey(run.id, 'settings'));
  const confirmed = valuesOf(run.settings);
  const demo = usePool((s) => s.conn === 'demo');
  // Branches are listed only while some repo's base can still be chosen.
  const basesOpen = planRepos(run).some((repo) => !run.branches?.some((branch) => branch.repo === repo));
  const branchLoad = useRepoBranches(basesOpen ? { run_id: run.id } : null, { enabled: live || demo });
  const shown: Values = { ...confirmed, ...pending };

  // Settle pending values: a rejection reverts them; a matching snapshot saves them.
  useEffect(() => {
    const keys = Object.keys(pending) as Key[];
    if (!keys.length) return;
    if (error) {
      setPending({});
      return;
    }
    const settled = keys.filter((key) => confirmed[key] === pending[key]);
    if (!settled.length) return;
    setPending((current) => {
      const next = { ...current };
      for (const key of settled) delete next[key];
      return next;
    });
    setSaved({ key: settled[settled.length - 1] });
  }, [pending, error, run.settings]);

  useEffect(() => {
    if (!saved) return;
    const timer = setTimeout(() => setSaved(null), 2000);
    return () => clearTimeout(timer);
  }, [saved]);

  const change = <K extends Key>(key: K, value: Values[K]) => {
    // Demo applies in place; offline changes nothing.
    if ((!live && !demo) || shown[key] === value) return;
    setLastKey(key);
    setSaved(null);
    setPending((current) => ({ ...current, [key]: value }));
    usePool.getState().setPlanSettings(run.id, settingsToSend(run.settings, shown, { [key]: value }));
  };
  const id = (key: Key) => `${uid}-${key}`;
  const field = (key: Key) => ({
    id: id(key), saved: saved?.key === key, error: lastKey === key ? error : undefined,
    saving: key in pending, slowHint: key in pending && inflight?.slow ? inflight.hint : undefined,
  });

  return (
    <aside ref={ref} className="plan-settings" role="dialog" aria-labelledby={titleId}>
      <header className="ps-head">
        <div>
          <h3 id={titleId}>Plan settings</h3>
          <p>Applies to this plan only.</p>
        </div>
        <button className="ib" type="button" aria-label="Close plan settings" title="Close (Esc)" onClick={onClose}><Icon name="close" /></button>
      </header>
      <div className="ps-body">
        {!live && <p className="ps-note">Connect to the Sambl daemon to change plan settings.</p>}
        {error && !lastKey && <p className="ps-error" role="alert">Plan settings were not applied: {error}</p>}
        <PlanNameField run={run} uid={uid} live={live} lastField={lastEdit} setLastField={setLastEdit} />
        <PlanNotesField run={run} id={`${uid}-notes`} live={live} />
        <Field {...field('agent_cli')} label="Agent CLI" help="For new orchestrator and worker sessions; running ones keep theirs.">
          <select id={id('agent_cli')} className="ps-select" aria-labelledby={`${id('agent_cli')}-label`} aria-describedby={`${id('agent_cli')}-help`} value={shown.agent_cli ?? 'global'} disabled={!live}
            onChange={(event) => change('agent_cli', isAgentCli(event.target.value) ? event.target.value : null)}>
            <option value="global">Global default ({agentCliLabel(globalCli)})</option>
            {AGENT_CLIS.map((option) => <option key={option.value} value={option.value}>{option.label}</option>)}
          </select>
        </Field>
        <SkipPermissionsField {...field('claude_skip_permissions')} value={shown.claude_skip_permissions} globalValue={globalSkip}
          claude={(shown.agent_cli ?? globalCli) === 'claude'} live={live} onChange={(value) => change('claude_skip_permissions', value)} />
        <PermissionModeField {...field('claude_permission_mode')} value={shown.claude_permission_mode} globalValue={globalPermissionMode}
          claude={(shown.agent_cli ?? globalCli) === 'claude'} skip={shown.claude_skip_permissions ?? globalSkip} live={live}
          onChange={(value) => change('claude_permission_mode', value)} />
        <ClaudeAccountFields run={run} field={field} value={shown.claude_account} stay={shown.claude_stay_on_account}
          claude={(shown.agent_cli ?? globalCli) === 'claude'} disabled={!live && !demo}
          onAccount={(value) => change('claude_account', value)} onStay={(value) => change('claude_stay_on_account', value)} />
        <AutoAcceptField {...field('auto_accept_stages')} label="Auto-accept proposed stages" value={shown.auto_accept_stages} globalValue={globalAutoStages}
          what="Proposed steps are accepted at once; Step start still decides when they start." disabled={!live && !demo} onChange={(value) => change('auto_accept_stages', value)} />
        <AutoAcceptField {...field('auto_accept_knowledge')} label="Auto-accept knowledge" value={shown.auto_accept_knowledge} globalValue={globalAutoKnowledge}
          what="Knowledge proposals from this plan become active at once; the secret scan still applies." disabled={!live && !demo} onChange={(value) => change('auto_accept_knowledge', value)} />
        <Field {...field('granularity')} label="Plan detail" help="Broad groups work; focused breaks it into smaller steps.">
          <Segmented labelId={`${id('granularity')}-label`} options={GRANULARITY} value={shown.granularity} disabled={!live} onChange={(value) => change('granularity', value)} />
        </Field>
        <Field {...field('worker_assignment')} label="Workers" help="Reuse continues a worker only on sequential steps.">
          <Segmented labelId={`${id('worker_assignment')}-label`} options={WORKERS} value={shown.worker_assignment} disabled={!live} onChange={(value) => change('worker_assignment', value)} />
        </Field>
        <Field {...field('start_policy')} label="Step start" help="Start approved steps automatically, or wait for you.">
          <Segmented labelId={`${id('start_policy')}-label`} options={START} value={shown.start_policy} disabled={!live} onChange={(value) => change('start_policy', value)} />
        </Field>
        <Field {...field('worktree_policy')} label="Worker checkout" help="Isolated worktrees start from committed Git state.">
          <select id={id('worktree_policy')} className="ps-select" aria-labelledby={`${id('worktree_policy')}-label`} aria-describedby={`${id('worktree_policy')}-help`} value={shown.worktree_policy} disabled={!live}
            onChange={(event) => { const next = CHECKOUT.find((option) => option.value === event.target.value); if (next) change('worktree_policy', next.value); }}>
            {CHECKOUT.map((option) => <option key={option.value} value={option.value}>{option.label}</option>)}
          </select>
        </Field>
        <FamilyFields run={run} uid={uid} live={live} lastField={lastEdit} setLastField={setLastEdit} />
        {planRepos(run).map((repo, index) => <BaseBranchField key={repo} run={run} repo={repo} id={`${uid}-base-${index}`} live={live} load={branchLoad} />)}
        {Array.isArray(run.workspaceRepos) && !run.workspaceRepos.length && <p className="ps-note">No Git repository was found in this workspace, so the plan has no base branch.</p>}
        <Field {...field('keep_completed_workers')} label="Finished workers" help="Close or keep their panes; reports stay in plan history.">
          <Segmented labelId={`${id('keep_completed_workers')}-label`} options={FINISHED} value={shown.keep_completed_workers} disabled={!live} onChange={(value) => change('keep_completed_workers', value)} />
        </Field>
        {([
          ['orchestrator_idle_sleep_minutes', 'Orchestrator idle sleep', 'Sleeps after this long idle while no step runs or waits; Wake or a message resumes it.', globalOrchestratorSleep],
          ['archived_idle_sleep_minutes', 'Idle sleep once archived', 'Archiving sleeps its agents at once; one woken later sleeps again after this long idle.', globalArchivedSleep],
        ] as const).map(([key, label, help, fallback]) => (
          <Field key={key} {...field(key)} label={label} help={help}>
            <select id={id(key)} className="ps-select" aria-labelledby={`${id(key)}-label`} aria-describedby={`${id(key)}-help`} value={shown[key] ?? 'global'} disabled={!live}
              onChange={(event) => change(key, event.target.value === 'global' ? null : Number(event.target.value))}>
              <option value="global">Settings default ({idleSleepLabel(fallback)})</option>
              {idleSleepChoices(shown[key]).map((minutes) => <option key={minutes} value={minutes}>{idleSleepLabel(minutes)}</option>)}
            </select>
          </Field>
        ))}
        <Field {...field('after_restart')} label="After a restart, wake" help="Which of this plan's agents wake on their own after Sambl restarts or crashes. Nothing keeps even running workers asleep until woken or the plan is resumed; a paused plan wakes only its running workers.">
          <select id={id('after_restart')} className="ps-select" aria-labelledby={`${id('after_restart')}-label`} aria-describedby={`${id('after_restart')}-help`} value={shown.after_restart ?? 'global'} disabled={!live}
            onChange={(event) => { const value = event.target.value; if (value === 'global') change('after_restart', null); else if (isAfterRestart(value)) change('after_restart', value); }}>
            <option value="global">Settings default ({afterRestartLabel(globalAfterRestart)})</option>
            {AFTER_RESTART.map((option) => <option key={option.value} value={option.value}>{option.label}</option>)}
          </select>
        </Field>
        <Field {...field('memory_limit_mb')} label="Memory limit per pane" help="Caps what each agent pane and everything it starts may commit; a command past it fails and its worker is told. Windows only.">
          <select id={id('memory_limit_mb')} className="ps-select" aria-labelledby={`${id('memory_limit_mb')}-label`} aria-describedby={`${id('memory_limit_mb')}-help`} value={shown.memory_limit_mb ?? 'global'} disabled={!live}
            onChange={(event) => change('memory_limit_mb', event.target.value === 'global' ? null : Number(event.target.value))}>
            <option value="global">Settings default ({globalMemoryLimit == null ? 'Automatic' : memoryLimitLabel(globalMemoryLimit)})</option>
            {memoryLimitChoices(shown.memory_limit_mb).map((mb) => <option key={mb} value={mb}>{memoryLimitLabel(mb)}</option>)}
          </select>
        </Field>
        <Field {...field('dispatch_memory_reserve_mb')} label="Memory kept free when starting a worker" help="A queued stage starts its worker only while the free memory covers this plus what a worker needs; otherwise it waits and starts by itself once one fits. Off starts workers whatever is free.">
          <select id={id('dispatch_memory_reserve_mb')} className="ps-select" aria-labelledby={`${id('dispatch_memory_reserve_mb')}-label`} aria-describedby={`${id('dispatch_memory_reserve_mb')}-help`} value={shown.dispatch_memory_reserve_mb ?? 'global'} disabled={!live}
            onChange={(event) => change('dispatch_memory_reserve_mb', event.target.value === 'global' ? null : Number(event.target.value))}>
            <option value="global">Settings default ({globalReserve === 0 ? 'Off' : memoryLimitLabel(globalReserve)})</option>
            {[0, 1024, 2048, 4096, 8192].concat(shown.dispatch_memory_reserve_mb != null && ![0, 1024, 2048, 4096, 8192].includes(shown.dispatch_memory_reserve_mb) ? [shown.dispatch_memory_reserve_mb] : []).map((mb) => <option key={mb} value={mb}>{mb === 0 ? 'Off' : memoryLimitLabel(mb)}</option>)}
          </select>
        </Field>
        <Field {...field('worker_stall_minutes')} label="Stalled worker after" help="A running worker with no new output, typed input, commit, worker report or CPU use for this long is nudged once; after as long again it shows under Needs you with its last screen, and its plan's orchestrator is told. Nothing is stopped. Off never checks.">
          <select id={id('worker_stall_minutes')} className="ps-select" aria-labelledby={`${id('worker_stall_minutes')}-label`} aria-describedby={`${id('worker_stall_minutes')}-help`} value={shown.worker_stall_minutes ?? 'global'} disabled={!live}
            onChange={(event) => change('worker_stall_minutes', event.target.value === 'global' ? null : Number(event.target.value))}>
            <option value="global">Settings default ({stallMinutesLabel(globalStall)})</option>
            {stallMinutesChoices(shown.worker_stall_minutes).map((minutes) => <option key={minutes} value={minutes}>{stallMinutesLabel(minutes)}</option>)}
          </select>
        </Field>
        <PlanTestingFields runId={run.id} id={`${uid}-testing`} live={live} error={lastKey === 'testing' ? error : undefined}
          onChange={(testing) => {
            if (!live && !demo) return;
            setLastKey('testing');
            setSaved(null);
            usePool.getState().setPlanSettings(run.id, settingsToSend(run.settings, shown, { testing }));
          }} />
      </div>
    </aside>
  );
}
