import { useEffect, useId, useRef, useState } from 'react';
import { loadUsageReport, usePool } from './store';
import { useNow } from './use-now';
import {
  BREAKDOWN_WINDOWS, accountName, meterAccounts, paneLabel, rankedPanes, rankedPlans, reportAccount, sharePct, tokenCount, usd,
  type BreakdownWindow, type MeterAccount, type MeterWindow,
} from './usage-model';
import type { UsageReport } from './wire/usage_report';
import './usage.css';

/*
 * The Claude usage meter in the sidebar (docs/investigations/2026-12-usage-
 * display.md): per account two thin bars, "5h 42% · resets 4pm" and "week
 * 61% · resets Dec 17", with "as of 10:12" muted. Neutral grey; amber only
 * near a limit, red at a hit. The account name shows only with more than
 * one account. A click opens the breakdown: who spent the tokens.
 */
export function UsageMeter() {
  const usage = usePool((s) => s.usage);
  const conn = usePool((s) => s.conn);
  const now = useNow(30_000);
  const [open, setOpen] = useState(false);
  const hostRef = useRef<HTMLDivElement>(null);
  const popId = useId();
  // Older daemons and a daemon before its first reading send no usage: both windows are then unknown.
  const accounts = conn === 'live' || conn === 'demo'
    ? usage?.accounts.length ? meterAccounts(usage, now) : meterAccounts({ accounts: [{ account: '', limits: { five_hour: null, seven_day: null } }] }, now)
    : [];

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => { if (e.key === 'Escape') { e.preventDefault(); setOpen(false); } };
    const onDown = (e: MouseEvent) => { if (!hostRef.current?.contains(e.target as Node)) setOpen(false); };
    window.addEventListener('keydown', onKey);
    window.addEventListener('pointerdown', onDown);
    return () => { window.removeEventListener('keydown', onKey); window.removeEventListener('pointerdown', onDown); };
  }, [open]);

  if (!accounts.length) return null;
  return (
    <div className="usage-host" ref={hostRef}>
      <button type="button" className="usage-meter" aria-haspopup="dialog" aria-expanded={open} aria-controls={open ? popId : undefined}
        title="Claude usage: who spent it" onClick={() => setOpen((was) => !was)}>
        {accounts.map((account) => <MeterBlock key={account.account || 'own'} account={account} />)}
      </button>
      {open && <UsageBreakdown id={popId} accounts={accounts} onClose={() => setOpen(false)} />}
    </div>
  );
}

export function MeterBlock({ account }: { account: MeterAccount }) {
  return (
    <span className="um-acct" data-account={account.account} data-state={account.state}>
      {account.name && <span className="um-name mono" title={account.account}>{account.name}</span>}
      {account.windows.map((w) => <MeterBar key={w.key} window={w} />)}
      {account.asOf && <span className="um-asof faint">as of {account.asOf}</span>}
    </span>
  );
}

function MeterBar({ window: w }: { window: MeterWindow }) {
  return (
    <span className="um-win" data-window={w.key} data-state={w.state}>
      <span className="um-text">{w.text}</span>
      <span className="um-track" aria-hidden="true">
        {w.pct !== null && <span className="um-fill" style={{ width: `${w.pct}%` }} />}
      </span>
    </span>
  );
}

/**
 * Who spent the tokens: a window switch (5h / week / plan lifetime), plans
 * by their share of tokens, each opening to its panes and roles, then
 * "outside Sambl" and "cloud: not measured". The API-price estimate is a
 * muted second column, never the number a row is ranked by.
 */
export function UsageBreakdown({ id, accounts, onClose, load = loadUsageReport }: {
  id?: string;
  accounts: MeterAccount[];
  onClose: () => void;
  load?: (window: string) => Promise<UsageReport>;
}) {
  const [window, setWindow] = useState<BreakdownWindow>('five_hour');
  const [account, setAccount] = useState<string | null>(accounts[0]?.account ?? null);
  const [report, setReport] = useState<UsageReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});

  useEffect(() => {
    let alive = true;
    setError(null);
    const arg = BREAKDOWN_WINDOWS.find((w) => w.key === window)?.arg ?? '5h';
    load(arg).then((found) => { if (alive) setReport(found); }, (e: unknown) => { if (alive) setError(e instanceof Error ? e.message : String(e)); });
    return () => { alive = false; };
  }, [window, load]);

  const shown = reportAccount(report, account);
  const spend = shown?.spend.window === window ? shown.spend : null;
  const plans = rankedPlans(spend);
  const many = (report?.accounts.length ?? accounts.length) > 1;
  const meter = accounts.find((a) => a.account === (shown?.account ?? account)) ?? accounts[0];
  return (
    <div id={id} className="usage-pop pop m-pop-in" role="dialog" aria-label="Claude usage">
      <div className="up-head">
        <b>Claude usage</b>
        <span className="grow" />
        <button type="button" className="ib sm" aria-label="Close" onClick={onClose}>×</button>
      </div>
      {many && (
        <div className="seg up-accounts" role="group" aria-label="Account">
          {(report?.accounts.map((a) => a.account) ?? accounts.map((a) => a.account)).map((name) => (
            <button key={name} type="button" className={name === (shown?.account ?? account) ? 'on' : undefined} aria-pressed={name === (shown?.account ?? account)}
              title={name} onClick={() => setAccount(name)}><span className="sl mono">{accountName(name)}</span></button>
          ))}
        </div>
      )}
      {meter && <div className="up-meter"><MeterBlock account={{ ...meter, name: null }} /></div>}
      <div className="seg up-windows" role="group" aria-label="Window">
        {BREAKDOWN_WINDOWS.map((w) => (
          <button key={w.key} type="button" className={w.key === window ? 'on' : undefined} aria-pressed={w.key === window} data-window={w.key} onClick={() => setWindow(w.key)}>
            <span className="sl">{w.label}</span>
          </button>
        ))}
      </div>
      {error && <p className="up-note" role="alert">{error}</p>}
      {!error && !spend && <p className="up-note faint">Loading…</p>}
      {spend && (
        <>
          <div className="up-cols faint">
            <span>share of tokens</span>
            <span className="up-usd-h" title={spend.estimate}>API-price estimate (not billed)</span>
          </div>
          <ol className="up-plans" aria-label="Plans by share of tokens">
            {plans.map((plan) => {
              const isOpen = !!expanded[plan.run_id];
              return (
                <li key={plan.run_id} className="up-plan" data-plan={plan.run_id}>
                  <button type="button" className="up-row" aria-expanded={isOpen} onClick={() => setExpanded((was) => ({ ...was, [plan.run_id]: !isOpen }))}>
                    <span className="up-caret" aria-hidden="true">{isOpen ? '▾' : '▸'}</span>
                    <span className="up-t" title={plan.title}>{plan.title || plan.run_id}</span>
                    <ShareBar share={plan.share} />
                    <span className="up-pct num">{sharePct(plan.share)}</span>
                    <span className="up-usd num faint">{usd(plan.api_usd_estimate)}</span>
                  </button>
                  {isOpen && (
                    <ul className="up-panes" aria-label={`Panes of ${plan.title || plan.run_id}`}>
                      {rankedPanes(plan).map((pane, i) => (
                        <li key={(pane.pane_id ?? 'none') + i} className="up-row up-pane" data-role={pane.role}>
                          <span className="up-t">{paneLabel(pane)}</span>
                          <ShareBar share={pane.share} />
                          <span className="up-pct num">{sharePct(pane.share)}</span>
                          <span className="up-usd num faint">{usd(pane.api_usd_estimate)}</span>
                        </li>
                      ))}
                    </ul>
                  )}
                </li>
              );
            })}
            {!plans.length && <li className="up-note faint">No plan spent tokens in this window.</li>}
          </ol>
          <div className="up-row up-other" data-row="outside">
            <span className="up-caret" aria-hidden="true" />
            <span className="up-t">outside Sambl</span>
            <ShareBar share={spend.outside_sambl.share} />
            <span className="up-pct num">{sharePct(spend.outside_sambl.share)}</span>
            <span className="up-usd num faint">{usd(spend.outside_sambl.api_usd_estimate)}</span>
          </div>
          <div className="up-row up-other" data-row="cloud">
            <span className="up-caret" aria-hidden="true" />
            <span className="up-t">cloud: not measured</span>
            <span className="up-pct num faint" title="Cloud sessions count only inside the account's percentages">-</span>
          </div>
          <p className="up-foot faint">
            {tokenCount(spend.total_tokens)} tokens{spend.scanned_at ? ` · scanned ${new Date(spend.scanned_at).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}` : ''}
            {spend.backfilling ? ' · still reading the last 7 days' : ''}
          </p>
        </>
      )}
    </div>
  );
}

function ShareBar({ share }: { share: number }) {
  return (
    <span className="up-bar" aria-hidden="true">
      <span style={{ width: `${Math.max(0, Math.min(1, share)) * 100}%` }} />
    </span>
  );
}
