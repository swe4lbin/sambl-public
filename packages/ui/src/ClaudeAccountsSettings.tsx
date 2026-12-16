import { useId, useState } from 'react';
import { usePool } from './store';
import { useNow } from './use-now';
import { MeterBlock } from './UsageMeter';
import { accountLabel, accountMeter, CLOUD_READY_HELP, idFromLabel, idProblem, pickableAccounts, rowActions, signedInAs, stateText, SWITCH_AT_DEFAULT, SWITCH_AT_HELP, switchAtChoices } from './claude-accounts-model';
import type { ClaudeAccountStatus } from './wire/snapshot';

/*
 * Settings › Claude accounts: every registered Claude account with its
 * folder, state and 5h/week meter; Add account, rename, turn on or off,
 * mark it cloud ready, and open the setup terminal of one that needs
 * signing in. The login is the
 * user's: Sambl never signs in nor reads one.
 */

export const CLAUDE_ACCOUNTS_HELP = 'Each Claude account is its own Claude config folder with its own login. A new one starts off: open its setup terminal, run claude, finish the first-run setup and sign in as the other claude.ai account; Sambl sees the sign-in by itself (it reads only the onboarding flag and the signed-in account\'s name, never the login) and turns it on. No Claude pane starts on an account that is not set up.';

export function ClaudeAccountsSettings({ live, demo }: { live: boolean; demo: boolean }) {
  const accounts = usePool((s) => s.claudeAccounts);
  const usage = usePool((s) => s.usage);
  const now = useNow(30_000);
  const headingId = useId();
  const editable = live || demo;
  const [error, setError] = useState<string | null>(null);
  return (
    <section className="settings-section claude-accounts" aria-labelledby={headingId}>
      <div className="settings-section-head">
        <span className="eyebrow">This PC</span>
        <h3 id={headingId}>Claude accounts</h3>
      </div>
      <small>{CLAUDE_ACCOUNTS_HELP}</small>
      {accounts.length === 0 && <small>{live ? 'This daemon lists no Claude accounts (an older Sambl).' : 'Connect to the daemon to see the Claude accounts.'}</small>}
      <ul className="ca-list">
        {accounts.map((account) => (
          <AccountRow key={account.id} account={account} meter={accountMeter(account, usage, now)} editable={editable} onError={setError} />
        ))}
      </ul>
      {error && <small className="settings-error" role="alert">{error}</small>}
      {accounts.length > 0 && <AddAccount editable={editable} onError={setError} />}
      {accounts.length > 1 && <DefaultAccountField editable={editable} />}
      {accounts.length > 1 && <SwitchAtFields editable={editable} />}
    </section>
  );
}

/**
 * The global default account: fresh Claude sessions start on it unless
 * their plan or workspace picks one. Only enabled, ready accounts are
 * offered.
 */
function DefaultAccountField({ editable }: { editable: boolean }) {
  const accounts = usePool((s) => s.claudeAccounts);
  const settings = usePool((s) => s.globalSettings);
  const id = useId();
  const value = settings.claude_default_account ?? '';
  const offered = pickableAccounts(accounts).filter((account) => !account.default);
  const kept = value && !offered.some((account) => account.id === value) ? value : null;
  const main = accounts.find((account) => account.default);
  return (
    <div className="settings-field ca-default-field">
      <label htmlFor={id} className="settings-label">Default account</label>
      <select id={id} className="ps-select" value={value} disabled={!editable}
        onChange={(event) => usePool.getState().setGlobalSettings({ ...settings, claude_default_account: event.target.value || null })}>
        <option value="">{main?.label || 'Main'} (the default one)</option>
        {offered.map((account) => <option key={account.id} value={account.id}>{account.label || account.id}</option>)}
        {kept && <option value={kept}>{accountLabel(accounts, kept)} (not available)</option>}
      </select>
      <small>New Claude Code sessions start on it unless their plan or workspace picks another account (Plan settings, the workspace's settings below). Running and sleeping sessions keep theirs.</small>
    </div>
  );
}

/**
 * The switch thresholds: at this percent of an account's 5-hour or weekly
 * window, work goes to another account with room (97 % unless set).
 */
function SwitchAtFields({ editable }: { editable: boolean }) {
  const settings = usePool((s) => s.globalSettings);
  const fiveHourId = useId();
  const weeklyId = useId();
  const fields = [
    { id: fiveHourId, label: '5-hour window', key: 'claude_switch_at_five_hour_pct' as const },
    { id: weeklyId, label: 'Weekly window', key: 'claude_switch_at_seven_day_pct' as const },
  ];
  return (
    <div className="settings-field ca-switch-field">
      <span className="settings-label">Switch accounts at</span>
      {fields.map((field) => {
        const value = settings[field.key] ?? SWITCH_AT_DEFAULT;
        return (
          <label key={field.key} htmlFor={field.id} className="ca-switch-at">
            <span>{field.label}</span>
            <select id={field.id} className="ps-select" value={value} disabled={!editable}
              onChange={(event) => {
                const pct = Number(event.target.value);
                usePool.getState().setGlobalSettings({ ...settings, [field.key]: pct === SWITCH_AT_DEFAULT ? null : pct });
              }}>
              {switchAtChoices(value).map((pct) => <option key={pct} value={pct}>{pct === SWITCH_AT_DEFAULT ? `${pct}% (default)` : `${pct}%`}</option>)}
            </select>
          </label>
        );
      })}
      <small>{SWITCH_AT_HELP}</small>
    </div>
  );
}

function AccountRow({ account, meter, editable, onError }: { account: ClaudeAccountStatus; meter: ReturnType<typeof accountMeter>; editable: boolean; onError: (error: string | null) => void }) {
  const [renaming, setRenaming] = useState(false);
  const [label, setLabel] = useState(account.label);
  const [pending, setPending] = useState(false);
  const actions = rowActions(account);
  const who = signedInAs(account);
  const run = async (action: () => Promise<string | null>) => {
    setPending(true);
    onError(null);
    const refused = await action();
    setPending(false);
    onError(refused);
    return refused;
  };
  const rename = async () => {
    const text = label.trim();
    if (!text || text === account.label) { setRenaming(false); return; }
    if (!(await run(() => usePool.getState().editClaudeAccount(account.id, { label: text })))) setRenaming(false);
  };
  return (
    <li className="ca-row" data-account={account.id} data-state={account.state}>
      <div className="ca-head">
        {renaming ? (
          <span className="ca-rename">
            <input aria-label={`Name of ${account.id}`} name="ca-label" value={label} maxLength={80} autoFocus
              onChange={(event) => setLabel(event.target.value)}
              onKeyDown={(event) => { if (event.key === 'Enter') void rename(); if (event.key === 'Escape') { setRenaming(false); setLabel(account.label); } }} />
            <button type="button" className="btn" disabled={pending} onClick={() => void rename()}>Save</button>
          </span>
        ) : (
          <strong className="ca-label">{account.label}</strong>
        )}
        {account.default && <span className="ca-default faint">default</span>}
        <span className="ca-state" data-state={account.state}>{stateText(account)}</span>
      </div>
      <div className="ca-folder mono faint" title={account.folder}>{account.folder}{account.default ? ' (no CLAUDE_CONFIG_DIR)' : ''}</div>
      {who && <div className="ca-who">{who}</div>}
      {meter && <div className="ca-meter"><MeterBlock account={meter} /></div>}
      <div className="ca-actions">
        {!renaming && <button type="button" className="btn" disabled={!editable || pending} onClick={() => { setLabel(account.label); setRenaming(true); }}>Rename</button>}
        {actions.setup && (
          <button type="button" className="btn p" disabled={!editable || pending} onClick={() => void run(() => usePool.getState().openClaudeAccountSetup(account.id))}>Open setup terminal</button>
        )}
        {actions.toggle && (
          <button type="button" className="btn" disabled={!editable || pending}
            onClick={() => void run(() => usePool.getState().editClaudeAccount(account.id, { enabled: actions.toggle === 'enable' }))}>
            {actions.toggle === 'enable' ? 'Enable' : 'Disable'}
          </button>
        )}
        <label className="launch-check ca-cloud" title={CLOUD_READY_HELP}>
          <input type="checkbox" name="ca-cloud-ready" checked={!!account.cloud_ready} disabled={!editable || pending}
            onChange={(event) => { const on = event.target.checked; void run(() => usePool.getState().editClaudeAccount(account.id, { cloudReady: on })); }} />
          <span>Cloud ready</span>
        </label>
      </div>
    </li>
  );
}

function AddAccount({ editable, onError }: { editable: boolean; onError: (error: string | null) => void }) {
  const [open, setOpen] = useState(false);
  const [label, setLabel] = useState('');
  const [id, setId] = useState('');
  const [copy, setCopy] = useState(true);
  const [pending, setPending] = useState(false);
  const problem = idProblem(id.trim());
  const folderId = id.trim() || idFromLabel(label) || 'account-2';
  if (!open) {
    return <div className="ca-add"><button type="button" className="btn" disabled={!editable} onClick={() => setOpen(true)}>Add account</button></div>;
  }
  const add = async () => {
    setPending(true);
    onError(null);
    const refused = await usePool.getState().addClaudeAccount({ id: id.trim(), label: label.trim(), copySettings: copy });
    setPending(false);
    onError(refused);
    if (!refused) { setOpen(false); setLabel(''); setId(''); setCopy(true); }
  };
  return (
    <div className="ca-add ca-form">
      <label>
        <span>Name</span>
        <input name="ca-new-label" value={label} maxLength={80} placeholder="Work" onChange={(event) => setLabel(event.target.value)} />
      </label>
      <label>
        <span>Id (optional)</span>
        <input name="ca-new-id" value={id} maxLength={24} placeholder={idFromLabel(label) || 'account-2'} onChange={(event) => setId(event.target.value)} />
        <small>Its folder: %USERPROFILE%\.claude-{folderId}</small>
        {problem && <small className="settings-error" role="alert">{problem}</small>}
      </label>
      <label className="launch-check">
        <input type="checkbox" name="ca-new-copy" checked={copy} onChange={(event) => setCopy(event.target.checked)} />
        <span>Copy my settings from Main</span>
      </label>
      <small>settings.json without env and auth helpers, CLAUDE.md, skills, agents and commands. Never a login; plugins and your own MCP servers are added in the new account.</small>
      <div className="ca-actions">
        <button type="button" className="btn p" disabled={!editable || pending || !!problem} onClick={() => void add()}>Add</button>
        <button type="button" className="btn" disabled={pending} onClick={() => setOpen(false)}>Cancel</button>
      </div>
    </div>
  );
}
