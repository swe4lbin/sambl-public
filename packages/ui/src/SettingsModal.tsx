import { useEffect, useId, useState, type MouseEvent } from 'react';
import { usePool } from './store';
import { ChoiceMenu, SkipPermissionsWarning } from './LaunchModal';
import { formatMinute, parseMinute } from './notify-model';
import type { AfterRestart, FyiDigest, QuietHours } from './wire/snapshot';
import { AFTER_RESTART, AFTER_RESTART_HELP, AGENT_CLIS, isAfterRestart, DEFAULT_CACHE_TRIM_IDLE_HOURS, DEFAULT_CACHE_TRIM_MB, DEFAULT_GLOBAL_SETTINGS, notificationSettings, WORKSPACE_NAME_MAX, automaticWorkerLimit, cacheTrimChoices, cacheTrimLabel, capLabel, claudeTrustAutoAccepted, escalationChoices, escalationLabel, idleHoursChoices, idleHoursLabel, idleSleepChoices, idleSleepLabel, isAgentCli, memoryBudgetChoices, memoryLimitChoices, memoryLimitLabel, workspaceKey, workspaceLabel, type RunSummary } from './runs-model';
import { useDialogFocus } from './use-dialog-focus';
import { stallMinutesChoices, stallMinutesLabel } from './stall-model';
import { BranchPicker } from './BranchPicker';
import { useRepoBranches, workspaceBaseOf, type BranchInfo, type RepoBranchList } from './branch-model';
import { DEFAULT_SETUP_TIMEOUT_SECS, timeoutMinutesText, timeoutSecsFromMinutes } from './setup-model';
import type { RepoSetup } from './wire/snapshot';
import { RemoteAccessSection } from './RemoteAccess';
import { isRemoteUi } from './remote';
import { GlobalTestingSection, WorkspaceTestingFields } from './TestingSettings';
import { ScratchSection } from './ScratchSection';
import { checkHostPart, cloudSettingsPart } from './private-parts';
import { ClaudeAccountsSettings } from './ClaudeAccountsSettings';
import { accountLabel, accountsShown, inheritLabel, pickableAccounts, resolveAccount } from './claude-accounts-model';

/** Daemon-wide preferences, and the selected plan's workspace. Plans override them in Plan settings. */
export function SettingsModal() {
  const open = usePool((s) => s.settingsOpen);
  return open ? <SettingsDialog onClose={() => usePool.getState().setSettingsOpen(false)} /> : null;
}

function SettingsDialog({ onClose }: { onClose: () => void }) {
  const settings = usePool((s) => s.globalSettings);
  const memory = usePool((s) => s.memoryLimits);
  const error = usePool((s) => s.globalSettingsError);
  const live = usePool((s) => s.conn === 'live');
  const demo = usePool((s) => s.conn === 'demo');
  const run = usePool((s) => s.runs.find((candidate) => candidate.id === s.runId));
  const titleId = useId();
  const dialogRef = useDialogFocus<HTMLDivElement>(true, onClose);

  const dismissBackdrop = (event: MouseEvent<HTMLDivElement>) => {
    if (event.target === event.currentTarget) onClose();
  };

  return (
    <div className="launch-layer" onMouseDown={dismissBackdrop}>
      <div ref={dialogRef} className="launch-dialog settings-dialog" role="dialog" aria-modal="true" aria-labelledby={titleId}>
        <div className="launch-head">
          <div>
            <span className="eyebrow">All workspaces</span>
            <h2 id={titleId}>Settings</h2>
          </div>
          <button className="ib" type="button" aria-label="Close" onClick={onClose}>×</button>
        </div>
        <div className="launch-fields">
          <label>
            <span>Default agent CLI</span>
            <ChoiceMenu
              value={settings.default_cli}
              options={AGENT_CLIS}
              disabled={!live}
              onChange={(value) => { if (isAgentCli(value)) usePool.getState().setGlobalSettings({ ...settings, default_cli: value }); }}
            />
            <small>Used for orchestrators, workers and new coding agents unless a plan overrides it in Plan settings.</small>
          </label>
          <IdleSleepField
            label="Sleep idle orchestrators after"
            help="An active plan's orchestrator sleeps after this long with no output, input or message, while no step of its plan runs or waits. Wake, or a message to it, resumes the conversation."
            value={settings.orchestrator_idle_sleep_minutes ?? DEFAULT_GLOBAL_SETTINGS.orchestrator_idle_sleep_minutes}
            disabled={!live}
            onChange={(minutes) => usePool.getState().setGlobalSettings({ orchestrator_idle_sleep_minutes: minutes })}
          />
          <IdleSleepField
            label="Sleep woken agents of archived plans after"
            help="Archiving a plan puts its agents to sleep at once; one woken later sleeps again after this long idle."
            value={settings.archived_idle_sleep_minutes ?? DEFAULT_GLOBAL_SETTINGS.archived_idle_sleep_minutes}
            disabled={!live}
            onChange={(minutes) => usePool.getState().setGlobalSettings({ archived_idle_sleep_minutes: minutes })}
          />
          <AfterRestartField
            value={settings.after_restart ?? 'workers'}
            disabled={!live}
            onChange={(value) => usePool.getState().setGlobalSettings({ after_restart: value })}
          />
          <div className="settings-field">
            <label className="launch-check">
              <input
                type="checkbox"
                checked={settings.auto_accept_claude_trust ?? DEFAULT_GLOBAL_SETTINGS.auto_accept_claude_trust}
                disabled={!live}
                onChange={(event) => usePool.getState().setGlobalSettings({ auto_accept_claude_trust: event.target.checked })}
              />
              <span>Auto-accept Claude Code folder trust for workspace folders</span>
            </label>
            <small>{CLAUDE_TRUST_HELP}</small>
          </div>
          <MemoryLimitField
            label="Memory limit per pane"
            help={MEMORY_LIMIT_HELP}
            value={settings.memory_limit_mb ?? null}
            automatic={memory?.default_pane_limit}
            disabled={!live}
            onChange={(mb) => usePool.getState().setGlobalSettings({ memory_limit_mb: mb })}
          />
          <MemoryLimitField
            label="Memory limit per worker"
            help={WORKER_MEMORY_LIMIT_HELP}
            value={settings.worker_memory_limit_mb ?? null}
            automatic={memory ? automaticWorkerLimit(memory, settings.memory_limit_mb) : undefined}
            disabled={!live}
            onChange={(mb) => usePool.getState().setGlobalSettings({ worker_memory_limit_mb: mb })}
          />
          <MemoryLimitField
            label="Memory budget for all panes"
            help={MEMORY_BUDGET_HELP}
            value={settings.memory_budget_mb ?? null}
            automatic={memory?.default_budget}
            choices={memoryBudgetChoices}
            disabled={!live}
            onChange={(mb) => usePool.getState().setGlobalSettings({ memory_budget_mb: mb })}
          />
          <MibChoiceField
            label="Memory kept free when starting a worker"
            help={DISPATCH_RESERVE_HELP}
            value={settings.dispatch_memory_reserve_mb ?? null}
            automatic={DEFAULT_DISPATCH_RESERVE_MB}
            choices={DISPATCH_RESERVE_MB}
            zero="Off"
            disabled={!live}
            onChange={(mb) => usePool.getState().setGlobalSettings({ dispatch_memory_reserve_mb: mb })}
          />
          <MibChoiceField
            label="Memory a starting worker needs"
            help={WORKER_ESTIMATE_HELP}
            value={settings.worker_memory_estimate_mb ?? null}
            automaticLabel={`Automatic (${capLabel(Math.min(DEFAULT_WORKER_ESTIMATE_MB * MIB, memory?.worker_limit ?? Infinity))})`}
            choices={WORKER_ESTIMATE_MB}
            disabled={!live}
            onChange={(mb) => usePool.getState().setGlobalSettings({ worker_memory_estimate_mb: mb })}
          />
          <MibChoiceField
            label="Commit kept for the daemon"
            help={COMMIT_FLOOR_HELP}
            value={settings.commit_floor_mb ?? null}
            automaticLabel={memory?.commit_floor != null && settings.commit_floor_mb == null ? `Automatic (${capLabel(memory.commit_floor)})` : `Automatic (${memoryLimitLabel(DEFAULT_COMMIT_FLOOR_MB)})`}
            choices={COMMIT_FLOOR_MB}
            zero="None"
            disabled={!live}
            onChange={(mb) => usePool.getState().setGlobalSettings({ commit_floor_mb: mb })}
          />
          <MibChoiceField
            label="Commit heavy work leaves to agents"
            help={AGENT_COMMIT_RESERVE_HELP}
            value={settings.agent_commit_reserve_mb ?? null}
            automaticLabel={memory?.agent_commit_reserve != null && settings.agent_commit_reserve_mb == null ? `Automatic (${capLabel(memory.agent_commit_reserve)} now)` : 'Automatic (512 MiB + 128 MiB per pane)'}
            choices={AGENT_COMMIT_RESERVE_MB}
            zero="None"
            disabled={!live}
            onChange={(mb) => usePool.getState().setGlobalSettings({ agent_commit_reserve_mb: mb })}
          />
          <MibChoiceField
            label="Memory a check or setup command needs"
            help={CHECK_ESTIMATE_HELP}
            value={settings.check_memory_estimate_mb ?? null}
            automaticLabel="Automatic (from its last runs, else 2 GiB)"
            choices={CHECK_ESTIMATE_MB}
            zero="Never wait"
            disabled={!live}
            onChange={(mb) => usePool.getState().setGlobalSettings({ check_memory_estimate_mb: mb })}
          />
          <MemoryWaitBriefField
            value={settings.memory_wait_brief_minutes ?? null}
            disabled={!live}
            onChange={(minutes) => usePool.getState().setGlobalSettings({ memory_wait_brief_minutes: minutes })}
          />
          <HeavyJobsField
            value={settings.max_heavy_jobs ?? DEFAULT_MAX_HEAVY_JOBS}
            disabled={!live}
            onChange={(jobs) => usePool.getState().setGlobalSettings({ max_heavy_jobs: jobs })}
          />
          {memory && <small>This machine: {capLabel(memory.total_ram)} RAM, {capLabel(memory.commit_limit)} commit limit. Now in effect: {capLabel(memory.pane_limit)} per pane, {capLabel(memory.worker_limit)} per worker, {capLabel(memory.budget)} for all together{memory.commit_floor != null && memory.agent_commit_reserve != null ? `; heavy work stops at ${freeLabel(memory.commit_floor + memory.agent_commit_reserve)} free, agents at ${freeLabel(memory.commit_floor)}` : ''}.{memory.leaked_tokens != null && ` Windows kernel token leak: ${memory.leaked_tokens.toLocaleString('en-US')} tokens, ~${capLabel(memory.leaked_token_bytes ?? 0)} of paged pool (only a restart of Windows frees them${memory.token_leak_warn ? `; a brief warns at ${memory.token_leak_warn.toLocaleString('en-US')}` : ''}).`}</small>}
          <CacheTrimFields
            mb={settings.cache_trim_mb ?? null}
            hours={settings.cache_trim_idle_hours ?? null}
            disabled={!live}
            onChange={(change) => usePool.getState().setGlobalSettings(change)}
          />
          <StallField
            value={settings.worker_stall_minutes ?? DEFAULT_GLOBAL_SETTINGS.worker_stall_minutes}
            disabled={!live}
            onChange={(minutes) => usePool.getState().setGlobalSettings({ worker_stall_minutes: minutes })}
          />
          <EscalationField
            value={settings.brief_escalation_minutes ?? DEFAULT_GLOBAL_SETTINGS.brief_escalation_minutes}
            disabled={!live}
            onChange={(minutes) => usePool.getState().setGlobalSettings({ brief_escalation_minutes: minutes })}
          />
          <SkipPermissionsSwitch
            on={settings.claude_skip_permissions ?? DEFAULT_GLOBAL_SETTINGS.claude_skip_permissions}
            claude={settings.default_cli === 'claude'}
            disabled={!live}
            onChange={(on) => usePool.getState().setGlobalSettings({ ...settings, claude_skip_permissions: on })}
          />
          <SettingSwitch
            label="Auto-accept proposed stages"
            on={settings.auto_accept_stages ?? DEFAULT_GLOBAL_SETTINGS.auto_accept_stages}
            disabled={!live && !demo}
            help="Stages an orchestrator proposes are accepted at once instead of waiting for your approval. The plan's step start still decides when they start. Plans can override it in Plan settings."
            onChange={(on) => usePool.getState().setGlobalSettings({ ...settings, auto_accept_stages: on })}
          />
          <SettingSwitch
            label="Auto-accept knowledge proposals"
            on={settings.auto_accept_knowledge ?? DEFAULT_GLOBAL_SETTINGS.auto_accept_knowledge}
            disabled={!live && !demo}
            help="Knowledge proposals become active at once instead of waiting for review. The secret scan and size limits still apply; refused proposals stay pending. Plans can override it in Plan settings."
            onChange={(on) => usePool.getState().setGlobalSettings({ ...settings, auto_accept_knowledge: on })}
          />
          <NotificationSettingsSection live={live} demo={demo} />
          <GlobalTestingSection disabled={!live && !demo} />
          <ScratchSection live={live} />
          <ClaudeAccountsSettings live={live} demo={demo} />
          {checkHostPart && <checkHostPart.CheckHostSettings live={live} />}
          {cloudSettingsPart && <cloudSettingsPart.CloudWorkersSettings live={live} demo={demo} />}
          {!live && <small>Connect to the daemon to change settings.</small>}
          {error && <small className="settings-error" role="alert">Settings were not applied: {error}</small>}
          {run?.root && <WorkspaceBases key={workspaceKey(run.root, run.id)} run={run} live={live} />}
          {/* Phones manage nothing about remote access. */}
          {!isRemoteUi() && live && <RemoteAccessSection live={live} />}
        </div>
        <div className="launch-actions">
          <button className="btn p" type="button" onClick={onClose}>Done</button>
        </div>
      </div>
    </div>
  );
}

export const CLAUDE_TRUST_HELP = 'When Claude Code asks "Is this a project you created or one you trust?" in a pane Sambl started, Sambl chooses "Yes, I trust this folder", but only in a workspace folder or one of Sambl\'s worktree folders. Anywhere else, or when this is off, the prompt waits for you and shows up under Needs you.';

/** Workspace choices for `auto_accept_claude_trust`: follow Settings, on, or off. */
const TRUST_CHOICES = [
  { value: 'follow', label: 'Follow Settings' },
  { value: 'on', label: 'On' },
  { value: 'off', label: 'Off' },
] as const;

/** Whether the selected plan's workspace answers Claude Code's folder trust prompt. */
function WorkspaceClaudeTrust({ id, workspaceId, live }: { id: string; workspaceId: string; live: boolean }) {
  const override = usePool((s) => s.workspaceClaudeTrust[workspaceId]);
  const global = usePool((s) => s.globalSettings.auto_accept_claude_trust ?? DEFAULT_GLOBAL_SETTINGS.auto_accept_claude_trust);
  const [pending, setPending] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const current = override === undefined ? 'follow' : override ? 'on' : 'off';
  const shown = pending ?? current;
  const choose = (value: string) => {
    if (!live || value === shown) return;
    setPending(value);
    setError(null);
    void usePool.getState().setWorkspaceClaudeTrust(workspaceId, value === 'follow' ? null : value === 'on').then((refusal) => {
      setPending(null);
      if (refusal) setError(refusal);
    });
  };
  return (
    <div className="settings-field">
      <label htmlFor={id} className="settings-label">Auto-accept Claude Code folder trust</label>
      <select id={id} className="ps-select" value={shown} disabled={!live || !!pending} onChange={(event) => choose(event.target.value)}>
        {TRUST_CHOICES.map((choice) => (
          <option key={choice.value} value={choice.value}>
            {choice.value === 'follow' ? `${choice.label} (${global ? 'on' : 'off'})` : choice.label}
          </option>
        ))}
      </select>
      <small>{claudeTrustAutoAccepted(override, { auto_accept_claude_trust: global })
        ? 'Claude Code panes of this workspace get "Yes, I trust this folder" for the workspace folder and Sambl\'s worktree folders.'
        : 'Claude Code panes of this workspace wait at the trust prompt for you.'}</small>
      {error && <small className="settings-error" role="alert">Not applied: {error}</small>}
    </div>
  );
}

/**
 * The workspace's Claude account: its plans' fresh Claude sessions start on
 * it unless a plan picks one, and its roles (the Coordinator) always do.
 * Shown while more than one account is enabled or one is picked.
 */
function WorkspaceClaudeAccount({ id, workspaceId, live }: { id: string; workspaceId: string; live: boolean }) {
  const accounts = usePool((s) => s.claudeAccounts);
  const value = usePool((s) => s.workspaceClaudeAccount[workspaceId] ?? null);
  const global = usePool((s) => s.globalSettings.claude_default_account);
  const [pending, setPending] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  if (!accountsShown(accounts) && !value) return null;
  const shown = pending ?? value ?? 'inherit';
  const offered = pickableAccounts(accounts);
  const kept = value && !offered.some((account) => account.id === value) ? value : null;
  const choose = (next: string) => {
    if (!live || next === shown) return;
    setPending(next);
    setError(null);
    void usePool.getState().setWorkspaceClaudeAccount(workspaceId, next === 'inherit' ? null : next).then((refusal) => {
      setPending(null);
      if (refusal) setError(refusal);
    });
  };
  return (
    <div className="settings-field">
      <label htmlFor={id} className="settings-label">Claude account</label>
      <select id={id} className="ps-select" value={shown} disabled={!live || !!pending} onChange={(event) => choose(event.target.value)}>
        <option value="inherit">{inheritLabel(resolveAccount(accounts, [], null, global))}</option>
        {offered.map((account) => <option key={account.id} value={account.id}>{account.label || account.id}</option>)}
        {kept && <option value={kept}>{accountLabel(accounts, kept)} (not available)</option>}
      </select>
      <small>New Claude Code sessions of this workspace's plans start on it unless a plan picks another; its Coordinator and other roles always do.</small>
      {error && <small className="settings-error" role="alert">Not applied: {error}</small>}
    </div>
  );
}

/**
 * Notifications (global): when an agent finishes its turn with a question,
 * or with a plain reply; new blocking or soon briefs; and quiet hours. Phone
 * push reads the same record, so every change keeps the fields it does not
 * show.
 */
function NotificationSettingsSection({ live, demo }: { live: boolean; demo: boolean }) {
  const settings = usePool((s) => s.globalSettings);
  const notify = notificationSettings(settings);
  const headingId = useId();
  const set = (change: Partial<typeof notify>) => usePool.getState().setGlobalSettings({ ...settings, notifications: { ...settings.notifications, ...notify, ...change } });
  return (
    <section className="settings-section" aria-labelledby={headingId}>
      <div className="settings-section-head">
        <span className="eyebrow">Desktop notifications</span>
        <h3 id={headingId}>Notifications</h3>
      </div>
      <SettingSwitch
        label="Notify on questions"
        on={notify.questions}
        disabled={!live && !demo}
        help="When an agent finishes its turn with a question and its terminal is not in front of you. Clicking the notification opens that terminal."
        onChange={(on) => set({ questions: on })}
      />
      <SettingSwitch
        label="Notify on replies"
        on={notify.replies}
        disabled={!live && !demo}
        help="When an agent finishes its turn without a question. Several agents finishing together make one notification."
        onChange={(on) => set({ replies: on })}
      />
      <SettingSwitch
        label="Notify on briefs"
        on={notify.briefs}
        disabled={!live && !demo}
        help="When a blocking or soon brief needs you and the Sambl window is not in front. Clicking the notification opens the brief in its plan."
        onChange={(on) => set({ briefs: on })}
      />
      <QuietHoursField value={notify.quiet_hours} disabled={!live && !demo} onChange={(quiet_hours) => set({ quiet_hours })} />
      {notify.quiet_hours && (
        <SettingSwitch
          label="Blocking briefs break through on the phone"
          on={notify.quiet_hours_blocking}
          disabled={!live && !demo}
          help="During quiet hours a paired phone still gets a push for a blocking brief. Soon briefs wait until the quiet hours end."
          onChange={(on) => set({ quiet_hours_blocking: on })}
        />
      )}
      <FyiDigestField value={notify.fyi_digest} disabled={!live && !demo} onChange={(fyi_digest) => set({ fyi_digest })} />
    </section>
  );
}

const DEFAULT_QUIET: QuietHours = { start_minute: 22 * 60, end_minute: 7 * 60 };

const FYI_DIGEST_LABEL: Record<FyiDigest, string> = { off: 'Off', hourly: 'Hourly', 'plan-done': 'When the plan is done' };

/** Phone push: when fyi briefs arrive as one summary (they never notify one by one). */
function FyiDigestField({ value, disabled, onChange }: { value: FyiDigest; disabled: boolean; onChange: (digest: FyiDigest) => void }) {
  const id = useId();
  return (
    <label htmlFor={id}>
      <span>Phone digest of fyi briefs</span>
      <select id={id} className="ps-select" value={value} disabled={disabled} onChange={(event) => onChange(event.target.value as FyiDigest)}>
        {(Object.keys(FYI_DIGEST_LABEL) as FyiDigest[]).map((digest) => <option key={digest} value={digest}>{FYI_DIGEST_LABEL[digest]}</option>)}
      </select>
      <small>One push sums up the fyi briefs still open: at most once an hour, or when their plan is done. Phones turn notifications on in their own app.</small>
    </label>
  );
}

/** Quiet hours: off, or a daily window in local time when no notification goes out. */
function QuietHoursField({ value, disabled, onChange }: { value: QuietHours | null; disabled: boolean; onChange: (quiet: QuietHours | null) => void }) {
  const id = useId();
  const on = !!value;
  const setTime = (key: 'start_minute' | 'end_minute', raw: string) => {
    const minute = parseMinute(raw);
    if (minute !== null) onChange({ ...(value ?? DEFAULT_QUIET), [key]: minute });
  };
  return (
    <div className="skip-field quiet-hours">
      <span className="settings-label switch-row">
        <span id={`${id}-label`}>Quiet hours</span>
        <button type="button" role="switch" className="switch" aria-checked={on} aria-labelledby={`${id}-label`} aria-describedby={`${id}-help`}
          disabled={disabled} onClick={() => onChange(on ? null : DEFAULT_QUIET)}>
          <span className="switch-track" aria-hidden="true" />
          <span className="switch-text">{on ? 'On' : 'Off'}</span>
        </button>
      </span>
      {value && (
        <span className="quiet-hours-times">
          <label>From <input type="time" aria-label="Quiet from" value={formatMinute(value.start_minute)} disabled={disabled} onChange={(event) => setTime('start_minute', event.target.value)} /></label>
          <label>to <input type="time" aria-label="Quiet until" value={formatMinute(value.end_minute)} disabled={disabled} onChange={(event) => setTime('end_minute', event.target.value)} /></label>
        </span>
      )}
      <small id={`${id}-help`}>No notifications, on this computer or your phone, between these times (local time). Briefs still wait in Needs you.</small>
    </div>
  );
}

/** An On/Off daemon-wide setting. Turning it on changes nothing already waiting. */
function SettingSwitch({ label, on, disabled, help, onChange }: { label: string; on: boolean; disabled: boolean; help: string; onChange: (on: boolean) => void }) {
  const id = useId();
  return (
    <div className="skip-field">
      <span className="settings-label switch-row">
        <span id={`${id}-label`}>{label}</span>
        <button type="button" role="switch" className="switch" aria-checked={on} aria-labelledby={`${id}-label`} aria-describedby={`${id}-help`}
          disabled={disabled} onClick={() => onChange(!on)}>
          <span className="switch-track" aria-hidden="true" />
          <span className="switch-text">{on ? 'On' : 'Off'}</span>
        </button>
      </span>
      <small id={`${id}-help`}>{help}</small>
    </div>
  );
}

export const MEMORY_LIMIT_HELP = 'Caps the memory committed by each orchestrator, session or terminal pane together with everything it starts (shells, npm, node, browsers). A command that goes past it has its allocation refused instead of starving the machine and the daemon; its agent is told to run a narrower command and the pane shows up under Needs you. Automatic is half the Windows commit limit, at most the installed RAM. Windows only; plans can override it in Plan settings.';

export const WORKER_MEMORY_LIMIT_HELP = "The same cap for each worker pane, and for the checks and setup commands Sambl runs for workers: they run the builds and tests. Automatic is a quarter of the commit limit, at most the RAM, and never more than the pane limit above. A plan's own limit in Plan settings applies to its workers too.";

export const MEMORY_BUDGET_HELP = 'Caps every pane, check and setup command together, so several runaway commands at their own limits still cannot use up the machine. The allocation that would cross it is refused, and the pane whose command made it is told. Automatic is three quarters of the Windows commit limit. Windows only.';

export const DISPATCH_RESERVE_HELP = 'A queued stage starts its worker only while the free memory (and the room left in the budget above) covers this, or the commit heavy work leaves to agents when that is more, plus what a worker needs; otherwise it waits ("waiting: memory, X free, Y needed") and starts by itself once one fits. With no worker or check running it starts anyway while at least 1 GiB is free above that. Off starts workers whatever is free. Plans can override it.';

export const WORKER_ESTIMATE_HELP = "What one starting worker is expected to use, for the memory check above. Automatic is 4 GiB, or a worker's memory limit when that is lower. Available RAM only has to stay above half the reserve.";

export const COMMIT_FLOOR_HELP = "Free commit (Windows memory) that panes never take, so the Sambl daemon and the rest of the machine keep running when builds fill memory: past it, the allocation of whichever pane asks is refused instead. Automatic is 1.5 GiB, at most a sixteenth of the commit limit. None lets panes use everything up to the budget above (not recommended). Windows only.";

export const AGENT_COMMIT_RESERVE_HELP = "Free commit on top of the one above that heavy work leaves to agents and their shells: builds, test runners and node in any pane, and every check and setup command, stop growing there, so agents keep working while a build waits. Its agent is told to run the command later through sambl check run. Automatic is 512 MiB plus 128 MiB per live pane, at most 2 GiB. None lets heavy work go down to the daemon's floor.";

export const CHECK_ESTIMATE_HELP = "What a check command or a worker's setup command run on this PC is expected to need: it waits in its queue until that much is free above the commit heavy work leaves to agents, and starts by itself then. Automatic is the most the same command used in its last 5 runs plus a quarter, else 2 GiB (4 GiB for a final verification). Never wait starts them whatever is free. Windows only.";

export const MEMORY_WAIT_BRIEF_HELP = 'When a check, setup command or worker has waited this long for memory without a break, one brief asks you to sleep idle panes or keep waiting. Never: work just waits.';

export const HEAVY_JOBS_HELP = "Checks (sambl check run, Verify plan, final and after-landing checks) of all plans that may run at once. The rest wait their turn, showing who holds the slot; a slot frees when its check ends, its attempt ends or the daemon restarts.";

/** Reserves offered in Settings, in MiB; 0 = off. */
const DISPATCH_RESERVE_MB = [0, 1024, 2048, 4096, 8192];
/** The daemon's reserve when unset (`DEFAULT_DISPATCH_MEMORY_RESERVE_MB`). */
const DEFAULT_DISPATCH_RESERVE_MB = 2048;
/** Daemon floors offered in Settings, in MiB; 0 = none. */
const COMMIT_FLOOR_MB = [0, 1024, 1536, 2048, 3072, 4096];
/** `DEFAULT_COMMIT_FLOOR_MB` (wire). */
const DEFAULT_COMMIT_FLOOR_MB = 1536;
/** Agent reserves offered in Settings, in MiB; 0 = none. */
const AGENT_COMMIT_RESERVE_MB = [0, 512, 1024, 2048, 3072, 4096];
/** Check and setup command estimates offered in Settings, in MiB; 0 = never wait. */
const CHECK_ESTIMATE_MB = [0, 1024, 2048, 4096, 8192];
/** `DEFAULT_MEMORY_WAIT_BRIEF_MINUTES` (wire). */
const DEFAULT_MEMORY_WAIT_BRIEF_MINUTES = 45;
/** Memory-wait brief delays offered in Settings, in minutes; 0 = never. */
const MEMORY_WAIT_BRIEF_MINUTES = [15, 30, 45, 60, 120, 0];
/** `DEFAULT_WORKER_MEMORY_ESTIMATE_MB` (wire): at most a worker's limit. */
const DEFAULT_WORKER_ESTIMATE_MB = 4096;
const MIB = 1 << 20;
/** Worker estimates offered in Settings, in MiB. */
const WORKER_ESTIMATE_MB = [1024, 2048, 4096, 6144, 8192, 12288, 16384];
/** The daemon's heavy-job limit when unset (`DEFAULT_MAX_HEAVY_JOBS`). */
export const DEFAULT_MAX_HEAVY_JOBS = 1;

/** Free commit (bytes) for people: 0 is 0, not "No limit". */
const freeLabel = (bytes: number) => (bytes > 0 ? capLabel(bytes) : '0 MiB');

/** A size in MiB from a list, or Automatic (`null`); `zero` names 0. */
function MibChoiceField({ label, help, value, automatic, automaticLabel, choices, zero, disabled, onChange }: { label: string; help: string; value: number | null; automatic?: number; automaticLabel?: string; choices: number[]; zero?: string; disabled: boolean; onChange: (mb: number | null) => void }) {
  const id = useId();
  const listed = value == null || choices.includes(value) ? choices : [...choices, value].sort((a, b) => a - b);
  const name = (mb: number) => (mb === 0 && zero ? zero : memoryLimitLabel(mb));
  return (
    <label htmlFor={id}>
      <span>{label}</span>
      <select id={id} className="ps-select" value={value ?? 'auto'} disabled={disabled} onChange={(event) => onChange(event.target.value === 'auto' ? null : Number(event.target.value))}>
        <option value="auto">{automaticLabel ?? (automatic == null ? 'Automatic' : `Automatic (${name(automatic)})`)}</option>
        {listed.map((mb) => <option key={mb} value={mb}>{name(mb)}</option>)}
      </select>
      <small>{help}</small>
    </label>
  );
}

/** After how many minutes of waiting for memory the brief comes: Automatic (`null`), minutes, or never (0). */
function MemoryWaitBriefField({ value, disabled, onChange }: { value: number | null; disabled: boolean; onChange: (minutes: number | null) => void }) {
  const id = useId();
  const choices = value == null || MEMORY_WAIT_BRIEF_MINUTES.includes(value) ? MEMORY_WAIT_BRIEF_MINUTES : [value, ...MEMORY_WAIT_BRIEF_MINUTES];
  const name = (minutes: number) => (minutes === 0 ? 'Never' : `${minutes} min`);
  return (
    <label htmlFor={id}>
      <span>Brief after waiting for memory</span>
      <select id={id} className="ps-select" value={value ?? 'auto'} disabled={disabled} onChange={(event) => onChange(event.target.value === 'auto' ? null : Number(event.target.value))}>
        <option value="auto">{`Automatic (${name(DEFAULT_MEMORY_WAIT_BRIEF_MINUTES)})`}</option>
        {choices.map((minutes) => <option key={minutes} value={minutes}>{name(minutes)}</option>)}
      </select>
      <small>{MEMORY_WAIT_BRIEF_HELP}</small>
    </label>
  );
}

/** How many checks of all plans run at once; 0 = no limit. */
function HeavyJobsField({ value, disabled, onChange }: { value: number; disabled: boolean; onChange: (jobs: number) => void }) {
  const id = useId();
  const choices = [1, 2, 3, 4, 0].includes(value) ? [1, 2, 3, 4, 0] : [value, 1, 2, 3, 4, 0];
  return (
    <label htmlFor={id}>
      <span>Heavy jobs at once</span>
      <select id={id} className="ps-select" value={value} disabled={disabled} onChange={(event) => onChange(Number(event.target.value))}>
        {choices.map((jobs) => <option key={jobs} value={jobs}>{jobs === 0 ? 'No limit' : jobs === 1 ? '1 (one at a time)' : String(jobs)}</option>)}
      </select>
      <small>{HEAVY_JOBS_HELP}</small>
    </label>
  );
}

export const CACHE_TRIM_HELP = 'Build caches (a Cargo target, .angular, .next and the like) of plan and worker checkouts not in use are deleted once they hold more than this: those of finished, landed or archived plans right away, others once the checkout saw no commit, merge or checkout for the idle time below. Only folders Git ignores and tracks nothing in; links are never followed. Low disk space trims them regardless of idle time.';

/** A memory cap: automatic (`null`), a size in MiB, or none (0). `automatic` (bytes) is what Automatic is on this machine. */
function MemoryLimitField({ label, help, value, automatic, choices = memoryLimitChoices, disabled, onChange }: { label: string; help: string; value: number | null; automatic?: number; choices?: (current?: number | null) => number[]; disabled: boolean; onChange: (mb: number | null) => void }) {
  const id = useId();
  return (
    <label htmlFor={id}>
      <span>{label}</span>
      <select id={id} className="ps-select" value={value ?? 'auto'} disabled={disabled} onChange={(event) => onChange(event.target.value === 'auto' ? null : Number(event.target.value))}>
        <option value="auto">{automatic == null ? 'Automatic' : `Automatic (${capLabel(automatic)})`}</option>
        {choices(value).map((mb) => <option key={mb} value={mb}>{memoryLimitLabel(mb)}</option>)}
      </select>
      <small>{help}</small>
    </label>
  );
}

/** When the build caches of idle checkouts are trimmed: a size (0 = never) and an idle time; `null` = the daemon's default. */
function CacheTrimFields({ mb, hours, disabled, onChange }: { mb: number | null; hours: number | null; disabled: boolean; onChange: (change: { cache_trim_mb?: number | null; cache_trim_idle_hours?: number | null }) => void }) {
  const sizeId = useId();
  const idleId = useId();
  return (
    <>
      <label htmlFor={sizeId}>
        <span>Trim build caches above</span>
        <select id={sizeId} className="ps-select" value={mb ?? 'auto'} disabled={disabled} onChange={(event) => onChange({ cache_trim_mb: event.target.value === 'auto' ? null : Number(event.target.value) })}>
          <option value="auto">{`Automatic (${cacheTrimLabel(DEFAULT_CACHE_TRIM_MB)})`}</option>
          {cacheTrimChoices(mb).map((value) => <option key={value} value={value}>{cacheTrimLabel(value)}</option>)}
        </select>
        <small>{CACHE_TRIM_HELP}</small>
      </label>
      <label htmlFor={idleId}>
        <span>Trim caches of checkouts idle for</span>
        <select id={idleId} className="ps-select" value={hours ?? 'auto'} disabled={disabled || mb === 0} onChange={(event) => onChange({ cache_trim_idle_hours: event.target.value === 'auto' ? null : Number(event.target.value) })}>
          <option value="auto">{`Automatic (${idleHoursLabel(DEFAULT_CACHE_TRIM_IDLE_HOURS)})`}</option>
          {idleHoursChoices(hours).map((value) => <option key={value} value={value}>{idleHoursLabel(value)}</option>)}
        </select>
      </label>
    </>
  );
}

export const STALL_HELP = "A running worker with no new output, typed input, commit, worker report or CPU use for this long is nudged once; after as long again it shows under Needs you with its last screen, and its plan's orchestrator is told. Nothing is stopped. Off never checks. Plans can override it in Plan settings.";

/** Minutes without progress after which a worker is stalled; 0 = off. */
function StallField({ value, disabled, onChange }: { value: number; disabled: boolean; onChange: (minutes: number) => void }) {
  const id = useId();
  return (
    <label htmlFor={id}>
      <span>Stalled worker after</span>
      <select id={id} className="ps-select" value={value} disabled={disabled} onChange={(event) => onChange(Number(event.target.value))}>
        {stallMinutesChoices(value).map((minutes) => <option key={minutes} value={minutes}>{stallMinutesLabel(minutes)}</option>)}
      </select>
      <small>{STALL_HELP}</small>
    </label>
  );
}

/** How long a worker's brief stays with the orchestrator before it reaches the user. */
function EscalationField({ value, disabled, onChange }: { value: number; disabled: boolean; onChange: (minutes: number) => void }) {
  const id = useId();
  return (
    <label htmlFor={id}>
      <span>Orchestrator triage</span>
      <select id={id} className="ps-select" value={value} disabled={disabled} onChange={(event) => onChange(Number(event.target.value))}>
        {escalationChoices(value).map((minutes) => <option key={minutes} value={minutes}>{escalationLabel(minutes)}</option>)}
      </select>
      <small>Workers' briefs go to their plan's orchestrator first. It answers what it can and passes real decisions to you with a note; anything it leaves open reaches you after this long. Approvals, merges, deploys, logins and permission prompts always come straight to you.</small>
    </label>
  );
}

/** An idle-sleep timeout: minutes, or never. Plans can override it in Plan settings. */
/** `after_restart`: which agents wake on their own after a daemon restart; plans may override it. */
function AfterRestartField({ value, disabled, onChange }: { value: AfterRestart; disabled: boolean; onChange: (value: AfterRestart) => void }) {
  const id = useId();
  return (
    <label htmlFor={id}>
      <span>After a restart, wake</span>
      <select id={id} className="ps-select" value={value} disabled={disabled}
        onChange={(event) => { if (isAfterRestart(event.target.value)) onChange(event.target.value); }}>
        {AFTER_RESTART.map((option) => <option key={option.value} value={option.value}>{option.label}</option>)}
      </select>
      <small>{AFTER_RESTART_HELP} Plans may override it in Plan settings.</small>
    </label>
  );
}

function IdleSleepField({ label, help, value, disabled, onChange }: { label: string; help: string; value: number; disabled: boolean; onChange: (minutes: number) => void }) {
  const id = useId();
  return (
    <label htmlFor={id}>
      <span>{label}</span>
      <select id={id} className="ps-select" value={value} disabled={disabled} onChange={(event) => onChange(Number(event.target.value))}>
        {idleSleepChoices(value).map((minutes) => <option key={minutes} value={minutes}>{idleSleepLabel(minutes)}</option>)}
      </select>
      <small>{help}</small>
    </label>
  );
}

/**
 * Claude Code `--dangerously-skip-permissions` for new sessions. Claude Code
 * only: while the default CLI is omp the switch is disabled with that reason.
 */
function SkipPermissionsSwitch({ on, claude, disabled, onChange }: { on: boolean; claude: boolean; disabled: boolean; onChange: (on: boolean) => void }) {
  const id = useId();
  return (
    <div className="skip-field">
      <span className="settings-label switch-row">
        <span id={`${id}-label`}>Claude Code: skip permissions</span>
        <button type="button" role="switch" className="switch" aria-checked={on} aria-labelledby={`${id}-label`} aria-describedby={`${id}-help`}
          disabled={disabled || !claude} onClick={() => onChange(!on)}>
          <span className="switch-track" aria-hidden="true" />
          <span className="switch-text">{on ? 'On' : 'Off'}</span>
        </button>
      </span>
      {claude && on && <SkipPermissionsWarning />}
      <small id={`${id}-help`}>{claude
        ? 'For new Claude Code sessions unless a plan overrides it in Plan settings; running ones keep theirs.'
        : 'Claude Code only. Choose Claude Code as the default agent CLI to change it.'}</small>
    </div>
  );
}

/**
 * The selected plan's workspace: its default base branch per repo
 * (`workspace-set-base-branch`), used by every plan without its own.
 */
function WorkspaceBases({ run, live }: { run: RunSummary; live: boolean }) {
  const workspaceId = workspaceKey(run.root, run.id);
  const label = workspaceLabel(run.root, run.title, run.workspaceName);
  const bases = usePool((s) => s.workspaceBases[workspaceId]);
  const setups = usePool((s) => s.workspaceSetups[workspaceId]);
  const demo = usePool((s) => s.conn === 'demo');
  const [reload, setReload] = useState(0);
  const load = useRepoBranches({ workspace_id: workspaceId }, { reload, enabled: live || demo });
  const headingId = useId();
  return (
    <section className="settings-section" aria-labelledby={headingId}>
      <div className="settings-section-head">
        <span className="eyebrow">This workspace</span>
        <h3 id={headingId}>{label}</h3>
      </div>
      <WorkspaceClaudeTrust id={`${headingId}-trust`} workspaceId={workspaceId} live={live} />
      <WorkspaceClaudeAccount id={`${headingId}-account`} workspaceId={workspaceId} live={live || demo} />
      <WorkspaceNameField id={`${headingId}-name`} workspaceId={workspaceId} current={run.workspaceName ?? null}
        folder={run.root ?? ''} folderName={workspaceLabel(run.root, run.title)} live={live || demo} />
      <WorkspaceTestingFields workspaceId={workspaceId} live={live} />
      {load.status === 'loading' && <small role="status">Loading branches…</small>}
      {load.status === 'error' && <small role="status">Branches could not be loaded: {load.error}</small>}
      {load.status === 'ready' && !load.listing.repos.length && <small>No Git repository was found in this workspace, so its plans have no base branch.</small>}
      {load.status === 'ready' && load.listing.repos.map((repo, index) => (
        <WorkspaceBaseField key={repo.repo} id={`${headingId}-base-${index}`} workspaceId={workspaceId} repo={repo}
          current={workspaceBaseOf(bases, repo.repo) ?? repo.workspace_base ?? null} live={live} onSaved={() => setReload((n) => n + 1)} />
      ))}
      {load.status === 'ready' && load.listing.repos.map((repo, index) => (
        <WorkspaceSetupField key={`setup:${repo.repo}`} id={`${headingId}-setup-${index}`} workspaceId={workspaceId} repo={repo.repo}
          suggestion={repo.setup_suggestion ?? null} current={setups?.find((setup) => setup.repo === repo.repo)} live={live} />
      ))}
      {checkHostPart && <checkHostPart.WorkspaceCheckHostSettings workspaceId={workspaceId} live={live} />}
      {cloudSettingsPart && <cloudSettingsPart.WorkspaceCloudSettings workspaceId={workspaceId} live={live} />}
    </section>
  );
}

export const SETUP_HELP = 'Sambl runs it in every new worker checkout before the worker starts, so workers never link node_modules from another checkout. A failure or timeout stops the attempt with the reason; its output is in the step details.';

/**
 * A repo's worktree setup command (`workspace-set-setup-command`), e.g.
 * `npm ci --prefer-offline`. The lockfile only suggests one: nothing runs
 * until it is saved here.
 */
function WorkspaceSetupField({ id, workspaceId, repo, suggestion, current, live }: { id: string; workspaceId: string; repo: string; suggestion: string | null; current: RepoSetup | undefined; live: boolean }) {
  const [draft, setDraft] = useState(current?.command ?? '');
  const [minutes, setMinutes] = useState(timeoutMinutesText(current?.timeout_secs));
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  useEffect(() => setDraft(current?.command ?? ''), [current?.command]);
  useEffect(() => setMinutes(timeoutMinutesText(current?.timeout_secs)), [current?.timeout_secs]);
  useEffect(() => {
    if (!saved) return;
    const timer = setTimeout(() => setSaved(false), 2000);
    return () => clearTimeout(timer);
  }, [saved]);
  const timeoutSecs = timeoutSecsFromMinutes(minutes);
  const dirty = draft.trim() !== (current?.command ?? '') || (!!draft.trim() && timeoutSecs !== (current?.timeout_secs ?? null));
  const save = (command: string) => {
    if (!live || pending || timeoutSecs === undefined) return;
    setPending(true);
    setError(null);
    setSaved(false);
    void usePool.getState().setWorkspaceSetupCommand(workspaceId, repo, command.trim(), command.trim() ? timeoutSecs : null).then((refusal) => {
      setPending(false);
      if (refusal) setError(refusal);
      else setSaved(true);
    });
  };
  const limit = Math.round((current?.timeout_secs ?? DEFAULT_SETUP_TIMEOUT_SECS) / 60);
  return (
    <form className="settings-field setup-field" data-setup-repo={repo} onSubmit={(event) => { event.preventDefault(); if (dirty) save(draft); }}>
      <span className="settings-label">
        <label htmlFor={id}>Worktree setup command{repo ? ` · ${repo}` : ''}</label>
        <span className="ps-saved" role="status">{saved ? 'Saved' : pending ? 'Saving…' : ''}</span>
      </span>
      <div className="plan-create">
        <input id={id} value={draft} placeholder={suggestion ? `Suggested: ${suggestion}` : 'e.g. npm ci --prefer-offline'} disabled={!live || pending}
          spellCheck={false} onChange={(event) => setDraft(event.target.value)} />
        <input className="setup-timeout" aria-label={`Setup timeout in minutes${repo ? ` for ${repo}` : ''}`} inputMode="numeric" value={minutes}
          placeholder={String(DEFAULT_SETUP_TIMEOUT_SECS / 60)} disabled={!live || pending} onChange={(event) => setMinutes(event.target.value)} />
        <span className="setup-unit" aria-hidden="true">min</span>
        <button className="btn sm p" type="submit" disabled={!live || pending || !dirty || timeoutSecs === undefined}>Save</button>
        {current && <button className="btn sm ghost" type="button" disabled={!live || pending} onClick={() => save('')}>Remove</button>}
      </div>
      {!current && suggestion && draft.trim() !== suggestion && (
        <button className="btn sm setup-suggest" type="button" disabled={!live || pending} onClick={() => setDraft(suggestion)}>Use {suggestion}</button>
      )}
      <small>{current
        ? `Runs \`${current.command}\` in each new worker checkout${repo ? ` of ${repo}` : ''} before the worker starts; stopped after ${limit} min. ${SETUP_HELP}`
        : `Not set: workers start without installed dependencies. ${SETUP_HELP}`}</small>
      {timeoutSecs === undefined && <small className="settings-error" role="alert">The timeout is a number of minutes.</small>}
      {error && <small className="settings-error" role="alert">Not applied: {error}</small>}
    </form>
  );
}

/** The workspace's display name (`workspace-rename`); the folder keeps its path. */
function WorkspaceNameField({ id, workspaceId, current, folder, folderName, live }: { id: string; workspaceId: string; current: string | null; folder: string; folderName: string; live: boolean }) {
  const [draft, setDraft] = useState(current ?? '');
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  useEffect(() => setDraft(current ?? ''), [current]);
  useEffect(() => {
    if (!saved) return;
    const timer = setTimeout(() => setSaved(false), 2000);
    return () => clearTimeout(timer);
  }, [saved]);
  const dirty = draft.trim() !== (current ?? '');
  const save = () => {
    if (!live || pending || !dirty) return;
    setPending(true);
    setError(null);
    setSaved(false);
    void usePool.getState().renameWorkspace(workspaceId, draft).then((refusal) => {
      setPending(false);
      if (refusal) setError(refusal);
      else setSaved(true);
    });
  };
  return (
    <form className="settings-field" onSubmit={(event) => { event.preventDefault(); save(); }}>
      <span className="settings-label">
        <label htmlFor={id}>Workspace name</label>
        <span className="ps-saved" role="status">{saved ? 'Saved' : pending ? 'Saving…' : ''}</span>
      </span>
      <div className="plan-create">
        <input id={id} value={draft} maxLength={WORKSPACE_NAME_MAX} placeholder={folderName} disabled={!live || pending}
          onChange={(event) => setDraft(event.target.value)} />
        <button className="btn sm p" type="submit" disabled={!live || pending || !dirty}>Save</button>
      </div>
      <small>Display name only: the folder {folder} and its plans keep their paths. Empty shows the folder name.</small>
      {error && <small className="settings-error" role="alert">Not applied: {error}</small>}
    </form>
  );
}

function WorkspaceBaseField({ id, workspaceId, repo, current, live, onSaved }: { id: string; workspaceId: string; repo: RepoBranchList; current: string | null; live: boolean; onSaved: () => void }) {
  const [pending, setPending] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  useEffect(() => {
    if (!saved) return;
    const timer = setTimeout(() => setSaved(false), 2000);
    return () => clearTimeout(timer);
  }, [saved]);
  const choose = (branch: BranchInfo) => {
    if (!live || branch.name === (pending ?? current)) return;
    setPending(branch.name);
    setError(null);
    setSaved(false);
    void usePool.getState().setWorkspaceBaseBranch(workspaceId, repo.repo, branch.name, !!branch.remote_only).then((refusal) => {
      setPending(null);
      if (refusal) setError(refusal);
      else {
        setSaved(true);
        onSaved();
      }
    });
  };
  const shown = pending ?? current;
  const fallback = repo.checked_out ? `the checked-out branch (${repo.checked_out}) when that is safe` : 'the checked-out branch when that is safe';
  return (
    <div className="settings-field" data-repo={repo.repo}>
      <span className="settings-label">
        <span id={`${id}-label`}>Default base branch{repo.repo ? ` · ${repo.repo}` : ''}</span>
        <span className="ps-saved" role="status">{saved ? 'Saved' : pending ? 'Saving…' : ''}</span>
      </span>
      {repo.error
        ? <small>Branches could not be read: {repo.error}</small>
        : <BranchPicker id={id} labelledBy={`${id}-label`} branches={repo.branches} value={shown} disabled={!live || !!pending}
            placeholder="Not set" onChange={(choice) => { if (choice.kind === 'branch') choose(choice.branch); }} />}
      <small>{shown ? `Plans without their own base fork from ${shown} and land into it.` : `Not set: plans use ${fallback}.`}</small>
      {error && <small className="settings-error" role="alert">Not applied: {error}</small>}
    </div>
  );
}
