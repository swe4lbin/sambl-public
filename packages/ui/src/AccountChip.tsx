import { useMemo, useState } from 'react';
import { usePool, type PaneTelemetry } from './store';
import { ACCOUNT_SOURCE_WORDS, accountLabel, accountsShown, pickableAccounts, planAccountChain, resolveAccount, type AccountChoice } from './claude-accounts-model';
import { workspaceKey } from './runs-model';

/*
 * Which Claude account a plan's fresh sessions or a pane's session run on,
 * named only while more than one account is enabled: with one, every pane
 * is on it.
 */

/** The account a plan's fresh Claude sessions start on, with where the choice comes from. */
export function usePlanAccount(runId: string | null | undefined): AccountChoice | null {
  const runs = usePool((s) => s.runs);
  const accounts = usePool((s) => s.claudeAccounts);
  const workspaces = usePool((s) => s.workspaceClaudeAccount);
  const global = usePool((s) => s.globalSettings.claude_default_account);
  return useMemo(() => {
    const run = runId ? runs.find((candidate) => candidate.id === runId) : undefined;
    if (!run) return null;
    return resolveAccount(accounts, planAccountChain(runs, run.id), workspaces[workspaceKey(run.root, run.id)], global);
  }, [runId, runs, accounts, workspaces, global]);
}

/** A pane's account: its recorded one, the default for a Claude pane recorded before accounts; none for other panes. */
export function paneAccountId(meta: PaneTelemetry | undefined): string | null {
  if (meta?.claudeAccount) return meta.claudeAccount;
  return meta?.agentCli === 'claude' ? 'main' : null;
}

/** A small chip naming a Claude account by its label, while more than one is enabled. */
export function AccountChip({ accountId, className }: { accountId: string | null | undefined; className?: string }) {
  const accounts = usePool((s) => s.claudeAccounts);
  if (!accountId || !accountsShown(accounts)) return null;
  const label = accountLabel(accounts, accountId);
  return <span className={'account-chip' + (className ? ` ${className}` : '')} title={`Claude account: ${label}`}>{label}</span>;
}

/** The plan header's chip: the account the plan's fresh sessions start on; opens Plan settings. */
export function PlanAccountChip({ runId, onOpen }: { runId: string; onOpen: () => void }) {
  const accounts = usePool((s) => s.claudeAccounts);
  const choice = usePlanAccount(runId);
  const stay = usePool((s) => s.runs.find((run) => run.id === runId)?.settings.claude_stay_on_account ?? false);
  if (!choice || !accountsShown(accounts)) return null;
  const where = choice.source === 'plan' ? 'set on this plan' : ACCOUNT_SOURCE_WORDS[choice.source];
  return (
    <button type="button" className="pd-chip account-chip-plan" title={`New Claude sessions of this plan start on ${choice.label} (${where})${stay ? '; stays on it' : ''}. Click to change plan settings`}
      aria-label={`Claude account: ${choice.label}`} onClick={onOpen}>
      <span>Claude</span><b>{choice.label}</b>
    </button>
  );
}

/**
 * "Move to <account>" on a Claude pane while more than one account is
 * enabled: carries its conversation over to another ready account (a new
 * session there, forked from its transcript). An idle pane moves now, a
 * busy one when its turn ends, a sleeping one when it wakes; meanwhile a
 * chip says where it moves, and its × calls the move off.
 */
export function MoveAccountAction({ paneId, title, meta }: { paneId: string; title: string; meta: PaneTelemetry | undefined }) {
  const accounts = usePool((s) => s.claudeAccounts);
  const conn = usePool((s) => s.conn);
  const pending = usePool((s) => s.panePending[paneId]);
  const error = usePool((s) => s.paneSleepErrors[paneId]);
  const [open, setOpen] = useState(false);
  const current = paneAccountId(meta);
  if (!current || !accountsShown(accounts)) return null;
  const canAct = (conn === 'live' || conn === 'demo') && !pending;
  const move = (accountId: string) => { setOpen(false); usePool.getState().moveAccount(paneId, accountId); };
  if (meta?.accountMove) {
    const label = accountLabel(accounts, meta.accountMove);
    const when = meta.lifecycle === 'sleeping' ? 'when it wakes' : 'when its turn ends';
    const why = meta.accountMoveAuto ? ` (${accountLabel(accounts, current)} is at its usage limit or switch threshold)` : '';
    const waits = meta.accountMoveWaits ? `. Waits: ${meta.accountMoveWaits}` : '';
    return (
      <span className="account-move-chip" data-waits={meta.accountMoveWaits ? 'true' : undefined} title={`Moves to ${label} ${when}${why}: same conversation, new session on ${label}${waits}`} onClick={(event) => event.stopPropagation()}>
        → {label}
        <button type="button" className="account-move-off" aria-label={`Call off the move of ${title} to ${label}`} title={`Stay on ${accountLabel(accounts, current)}`}
          disabled={!canAct} onClick={() => move(current)}>×</button>
      </span>
    );
  }
  const targets = pickableAccounts(accounts).filter((account) => account.id !== current);
  if (targets.length === 0) return null;
  return (
    <span className="account-move" onClick={(event) => event.stopPropagation()}>
      <button type="button" className="act act-text" aria-haspopup="menu" aria-expanded={open} disabled={!canAct}
        title={error ? `Not moved: ${error}` : 'Move this conversation to another Claude account: now when idle, else when its turn ends or it wakes'}
        onClick={() => setOpen(!open)}>{pending === 'move' ? 'Moving…' : 'Move to…'}</button>
      {open && (
        <span className="account-move-menu" role="menu" aria-label={`Move ${title} to`}>
          {targets.map((account) => (
            <button key={account.id} type="button" role="menuitem" className="btn xs" onClick={() => move(account.id)}>Move to {account.label || account.id}</button>
          ))}
        </span>
      )}
    </span>
  );
}
