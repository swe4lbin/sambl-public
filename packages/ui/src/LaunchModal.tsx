import { useId, useMemo, useState, type FormEvent, type MouseEvent } from 'react';
import { usePool, type AgentKind, type LaunchKind } from './store';
import { AGENT_CLIS, SKIP_PERMISSIONS_WARNING, isAgentCli, workspaceKey, workspaceLabel } from './runs-model';
import { defaultSessionMode, MAIN_MODE_WARNING, SESSION_MODES, workspaceRoots, type SessionMode } from './sessions-model';
import { useDialogFocus } from './use-dialog-focus';
import { accountsShown, pickableAccounts, resolveAccount } from './claude-accounts-model';

const COUNTS = [1, 2, 3, 4] as const;
const KINDS: { value: LaunchKind; label: string }[] = [
  { value: 'agent', label: 'Coding agent' },
  { value: 'terminal', label: 'Terminal' },
];
/** Choice value that swaps the workspace menu for a folder field. */
const OTHER_FOLDER = '\u0000other';
type Choice = { value: string; label: string };

export function ChoiceMenu({ value, options, disabled, onChange }: { value: string; options: Choice[]; disabled?: boolean; onChange: (value: string) => void }) {
  const [open, setOpen] = useState(false);
  const selected = options.find((option) => option.value === value) ?? options[0];
  return <span className="choice-menu" onBlur={(event) => { if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setOpen(false); }}>
    <button type="button" className="choice-trigger" disabled={disabled} aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen((current) => !current)}>
      {selected?.label} <span aria-hidden="true">⌄</span>
    </button>
    {open && <span className="choice-list" role="menu">
      {options.map((option) => <button key={option.value} type="button" role="menuitem" className={option.value === value ? 'on' : ''} onClick={() => { onChange(option.value); setOpen(false); }}>{option.label}</button>)}
    </span>}
  </span>;
}

/** The short warning shown wherever Claude Code skip-permissions is on. */
export function SkipPermissionsWarning({ id }: { id?: string }) {
  return <small id={id} className="skip-warn">{SKIP_PERMISSIONS_WARNING}</small>;
}

/** The folder a new session starts in: the session or plan on screen, else the first known workspace. */
function defaultRoot(): string {
  const state = usePool.getState();
  const session = state.view === 'session' ? state.sessions.find((candidate) => candidate.id === state.sessionId) : undefined;
  return session?.root || state.runs.find((run) => run.id === state.runId)?.root || workspaceRoots(state.runs, state.sessions)[0] || '';
}

/**
 * New session: a coding agent or terminal, with no plan needed. Agents
 * default to a worktree of their own, terminals to the workspace checkout;
 * either can pick the other. The pane count starts one session with that
 * many panes, or one session per pane when asked for separate sessions.
 */
export function LaunchModal({ kind: initialKind, onClose }: { kind: LaunchKind; onClose: () => void }) {
  const [kind, setKind] = useState<LaunchKind>(initialKind);
  const [count, setCount] = useState(1);
  // Defaults to this plan's CLI (plan override, else the global default in Settings).
  const [agent, setAgent] = useState<AgentKind>(() => usePool.getState().agentCliFor(usePool.getState().runId));
  // Follows the kind until the user picks a mode.
  const [chosenMode, setMode] = useState<SessionMode | null>(null);
  const [separate, setSeparate] = useState(false);
  const runs = usePool((s) => s.runs);
  const sessions = usePool((s) => s.sessions);
  const workspaceNames = usePool((s) => s.workspaceNames);
  const roots = useMemo(() => workspaceRoots(runs, sessions), [runs, sessions]);
  const [root, setRoot] = useState(defaultRoot);
  const [otherFolder, setOtherFolder] = useState(() => !defaultRoot());
  // Preset from this plan's setting, else the global one.
  const [skipPermissions, setSkipPermissions] = useState(() => usePool.getState().claudeSkipPermissionsFor(usePool.getState().runId));
  const titleId = useId();
  const warningId = useId();
  const dialogRef = useDialogFocus<HTMLFormElement>(true, onClose);
  const isAgent = kind === 'agent';
  const mode = chosenMode ?? defaultSessionMode(isAgent ? agent : null);
  const folder = root.trim();
  const isClaude = isAgent && agent === 'claude';
  const skipId = useId();
  // Claude account: the workspace's (else the global default) until one is picked.
  const accounts = usePool((s) => s.claudeAccounts);
  const workspaceAccount = usePool((s) => s.workspaceClaudeAccount[workspaceKey(folder, folder)]);
  const globalAccount = usePool((s) => s.globalSettings.claude_default_account);
  const [chosenAccount, setAccount] = useState<string | null>(null);
  const defaultAccount = resolveAccount(accounts, [], workspaceAccount, globalAccount);
  const accountOptions = pickableAccounts(accounts).map((account) => ({ value: account.id, label: account.label || account.id }));
  const account = chosenAccount && accountOptions.some((option) => option.value === chosenAccount) ? chosenAccount : defaultAccount.id;

  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!folder) return;
    usePool.getState().spawnTerminals(kind, count, agent, undefined, {
      root: folder, mode, separate: count > 1 && separate, skipPermissions: isClaude ? skipPermissions : undefined,
      // Only a pick that differs from the workspace's is the session's own.
      claudeAccount: isClaude && account !== defaultAccount.id ? account : undefined,
    });
    onClose();
  };

  const dismissBackdrop = (event: MouseEvent<HTMLDivElement>) => {
    if (event.target === event.currentTarget) onClose();
  };

  const rootOptions = [
    ...roots.map((value) => ({ value, label: workspaceLabel(value, value, workspaceNames[workspaceKey(value, value)]) })),
    { value: OTHER_FOLDER, label: 'Other folder…' },
  ];

  return (
    <div className="launch-layer" onMouseDown={dismissBackdrop}>
      <form ref={dialogRef} className="launch-dialog" role="dialog" aria-modal="true" aria-labelledby={titleId} onSubmit={submit}>
        <div className="launch-head">
          <div>
            <span className="eyebrow">New session · no plan needed</span>
            <h2 id={titleId}>{isAgent ? 'Open coding agent' : 'Open terminal'}</h2>
          </div>
          <button className="ib" type="button" aria-label="Close" onClick={onClose}>×</button>
        </div>
        <div className="launch-fields">
          <div className="launch-kind" role="radiogroup" aria-label="Start">
            {KINDS.map((option) => (
              <button key={option.value} type="button" role="radio" aria-checked={kind === option.value} className={kind === option.value ? 'on' : ''} onClick={() => setKind(option.value)}>
                {option.label}
              </button>
            ))}
          </div>
          {isAgent && (
            <label>
              <span>Agent</span>
              <ChoiceMenu value={agent} options={AGENT_CLIS} onChange={(value) => { if (isAgentCli(value)) setAgent(value); }} />
              <small>Defaults to this plan’s agent CLI, or the default in Settings.</small>
            </label>
          )}
          {isClaude && (
            <div className="skip-field">
              <label className="check-row">
                <input type="checkbox" checked={skipPermissions} aria-describedby={skipPermissions ? `${skipId}-warn` : undefined}
                  onChange={(event) => setSkipPermissions(event.target.checked)} />
                <span>Skip permissions</span>
              </label>
              {skipPermissions
                ? <SkipPermissionsWarning id={`${skipId}-warn`} />
                : <small>Defaults to this plan’s setting, else the one in Settings.</small>}
            </div>
          )}
          {isClaude && accountsShown(accounts) && (
            <label>
              <span>Claude account</span>
              <ChoiceMenu value={account} options={accountOptions.length ? accountOptions : [{ value: defaultAccount.id, label: defaultAccount.label }]} onChange={setAccount} />
              <small>Defaults to this workspace's account ({defaultAccount.label}).</small>
            </label>
          )}
          <label>
            <span>Workspace</span>
            {roots.length > 0 && (
              <ChoiceMenu
                value={otherFolder ? OTHER_FOLDER : folder}
                options={rootOptions}
                onChange={(value) => {
                  setOtherFolder(value === OTHER_FOLDER);
                  setRoot(value === OTHER_FOLDER ? '' : value);
                }}
              />
            )}
            {(otherFolder || !roots.length) && (
              <input className="launch-folder" value={root} onChange={(event) => setRoot(event.target.value)} placeholder="Workspace folder path" aria-label="Workspace folder" />
            )}
            {folder && !otherFolder && <small title={folder}>{folder}</small>}
          </label>
          <label>
            <span>Where it works</span>
            <ChoiceMenu value={mode} options={SESSION_MODES} onChange={(value) => setMode(value === 'main' ? 'main' : 'worktree')} />
            {mode === 'worktree'
              ? <small>A branch and worktree of its own; land or discard it when done.</small>
              : <small id={warningId} className="launch-warning" role="note">{MAIN_MODE_WARNING}</small>}
          </label>
          <label>
            <span>Number of panes</span>
            <ChoiceMenu value={String(count)} options={COUNTS.map((value) => ({ value: String(value), label: String(value) }))} onChange={(value) => setCount(Number(value))} />
            {count > 1 && <small>{separate ? `${count} sessions with one pane each.` : `One session with ${count} panes.`}</small>}
          </label>
          {count > 1 && (
            <label className="launch-check">
              <input type="checkbox" checked={separate} onChange={(event) => setSeparate(event.target.checked)} />
              <span>Separate sessions</span>
            </label>
          )}
        </div>
        <div className="launch-actions">
          <button className="btn" type="button" onClick={onClose}>Cancel</button>
          <button className="btn p" type="submit" disabled={!folder} aria-describedby={mode === 'main' ? warningId : undefined}>{isAgent ? 'Open agent' : 'Open terminal'}</button>
        </div>
      </form>
    </div>
  );
}
