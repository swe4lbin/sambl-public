/*
 * The Claude usage meter and its breakdown on the phone, the rules of the
 * desktop's usage-model.ts (docs/investigations/2026-12-usage-display.md).
 * The plans read's slim `usage` gives each Claude account's 5-hour and
 * weekly readings; the `usage` command gives the token shares per plan and
 * pane in a window.
 *
 * Rules: a window no pane reported is "no reading yet", never 0%; a window
 * whose reset passed says so and waits for the next request; colour only
 * near a limit (5h ≥ 90%, week ≥ 75%, Claude Code's own warning thresholds)
 * or at a hit. Spend is a share of tokens first; the API-price estimate is
 * a second, muted number and never billed.
 */
import type { ClaudeAccountStatus, UsageAccountSnapshot, UsageHit, UsageReading, UsageSnapshot } from '@/wire/app';
import type { UsagePane, UsagePlan, UsageReport, UsageSpend } from '@/wire/usage_report';

export type UsageWindowKey = 'five_hour' | 'seven_day';
export type MeterState = 'unknown' | 'normal' | 'near' | 'hit' | 'reset';

/** Claude Code's warning thresholds, as the daemon's near-limit item. */
export const NEAR_LIMIT: Record<UsageWindowKey, number> = { five_hour: 90, seven_day: 75 };
const SHORT: Record<UsageWindowKey, string> = { five_hour: '5h', seven_day: 'week' };

export interface MeterWindow {
  key: UsageWindowKey;
  /** "5h" or "week". */
  name: string;
  state: MeterState;
  /** 0-100 for the bar; null while unknown. */
  pct: number | null;
  /** The whole line: "5h 42% · resets 4pm". */
  text: string;
}

export interface MeterAccount {
  /** The account's config folder. */
  account: string;
  /** Its short name, only when there is more than one account. */
  name: string | null;
  windows: MeterWindow[];
  /** "as of 10:12": the newest reading's time; null without one. */
  asOf: string | null;
  /** The worst window. */
  state: MeterState;
}

function parseAt(at: string | null | undefined): number | null {
  if (!at) return null;
  const ms = /^\d+$/.test(at.trim()) ? Number(at) : Date.parse(at);
  return Number.isFinite(ms) ? ms : null;
}

/** "4pm", "11:30am": a clock time the way Claude Code writes resets. */
export function clockTime(ms: number): string {
  const d = new Date(ms);
  const h = d.getHours();
  const m = d.getMinutes();
  const hour = h % 12 === 0 ? 12 : h % 12;
  return `${hour}${m ? `:${String(m).padStart(2, '0')}` : ''}${h < 12 ? 'am' : 'pm'}`;
}

const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

/** A reset time: the clock within 24 hours ("4pm"), else the day ("Dec 17"). */
export function resetTime(ms: number, now: number): string {
  if (ms - now < 24 * 3_600_000 && ms - now > -24 * 3_600_000) return clockTime(ms);
  const d = new Date(ms);
  return `${MONTHS[d.getMonth()]} ${d.getDate()}`;
}

/** "10:12", 24-hour, for "as of". */
export function asOfTime(ms: number): string {
  const d = new Date(ms);
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
}

/** The short name of an account's config folder: its last path part. */
export function accountName(account: string): string {
  const parts = account.split(/[\\/]+/).filter(Boolean);
  return parts[parts.length - 1] || account || 'Claude';
}

function hitOn(hit: UsageHit | null | undefined, key: UsageWindowKey, now: number): UsageHit | null {
  if (!hit || hit.kind !== key) return null;
  const resets = parseAt(hit.resets_at);
  return resets === null || resets > now ? hit : null;
}

/** A reading taken after the hit: it, not the hit, is the window's state. */
function readAfter(reading: UsageReading, hit: UsageHit): boolean {
  const seen = parseAt(reading.observed_at);
  const at = parseAt(hit.at);
  return seen !== null && at !== null && seen > at;
}

/**
 * One window's row, in one consistent state: the reading, or the hit with
 * its own reset; never a hit over a later reading that says otherwise, nor
 * the hit's words with the reading's reset.
 */
export function meterWindow(key: UsageWindowKey, reading: UsageReading | null | undefined, hit: UsageHit | null | undefined, now: number): MeterWindow {
  const name = SHORT[key];
  const hitHere = hitOn(hit, key, now);
  const resets = reading ? parseAt(reading.resets_at) : null;
  const passed = !!reading && (!!reading.reset || (resets !== null && resets <= now));
  const pct = reading ? Math.max(0, Math.min(100, reading.used_percentage)) : null;
  const at = resets !== null ? ` · resets ${resetTime(resets, now)}` : '';
  if (reading && !passed && pct !== null && pct >= 100) return { key, name, state: 'hit', pct: 100, text: `${name} ${Math.floor(pct)}% · limit hit${at}` };
  if (hitHere && !(reading && readAfter(reading, hitHere))) {
    const hitResets = parseAt(hitHere.resets_at);
    return { key, name, state: 'hit', pct: 100, text: `${name} · limit hit${hitResets !== null ? ` · resets ${resetTime(hitResets, now)}` : ''}` };
  }
  if (!reading || pct === null) return { key, name, state: 'unknown', pct: null, text: `${name} · no reading yet` };
  if (passed) {
    return { key, name, state: 'reset', pct: null, text: `${name} · reset at ${resets !== null ? resetTime(resets, now) : '?'}, next reading with the next request` };
  }
  return { key, name, state: pct >= NEAR_LIMIT[key] ? 'near' : 'normal', pct, text: `${name} ${Math.floor(pct)}%${at}` };
}

const RANK: Record<MeterState, number> = { unknown: 0, reset: 0, normal: 0, near: 1, hit: 2 };

export function meterAccount(account: UsageAccountSnapshot, now: number, many: boolean): MeterAccount {
  const { five_hour, seven_day, hit } = account.limits;
  const windows = [meterWindow('five_hour', five_hour, hit, now), meterWindow('seven_day', seven_day, hit, now)];
  const seen = [five_hour, seven_day].map((r) => parseAt(r?.observed_at)).filter((ms): ms is number => ms !== null);
  return {
    account: account.account,
    name: many ? accountName(account.account) : null,
    windows,
    asOf: seen.length ? asOfTime(Math.max(...seen)) : null,
    state: windows.reduce<MeterState>((worst, w) => (RANK[w.state] > RANK[worst] ? w.state : worst), 'normal'),
  };
}

/** One meter per account; the account name only with more than one. None without `usage`. */
export function meterAccounts(usage: UsageSnapshot | null | undefined, now: number): MeterAccount[] {
  const accounts = usage?.accounts ?? [];
  return accounts.map((account) => meterAccount(account, now, accounts.length > 1));
}

export type BreakdownWindow = 'five_hour' | 'seven_day' | 'plan';
/** The window switch: its label and the `usage` command's `window`. */
export const BREAKDOWN_WINDOWS: { key: BreakdownWindow; label: string; arg: '5h' | '7d' | 'plan' }[] = [
  { key: 'five_hour', label: '5h', arg: '5h' },
  { key: 'seven_day', label: 'week', arg: '7d' },
  { key: 'plan', label: 'plan lifetime', arg: 'plan' },
];

/** A share as a percent: "42%", "<1%" for a sliver, "0%" for none. */
export function sharePct(share: number): string {
  if (!(share > 0)) return '0%';
  const pct = share * 100;
  return pct < 1 ? '<1%' : `${Math.round(pct)}%`;
}

/** The API-price estimate: "$4.20"; "-" without a price. */
export function usd(value: number | null | undefined): string {
  if (value === null || value === undefined || !Number.isFinite(value)) return '-';
  return value < 0.01 && value > 0 ? '<$0.01' : `$${value.toFixed(2)}`;
}

/** "1.2M", "38k": a token count. */
export function tokenCount(n: number): string {
  if (n >= 1e9) return `${(n / 1e9).toFixed(1)}B`;
  if (n >= 1e6) return `${(n / 1e6).toFixed(1)}M`;
  if (n >= 1e3) return `${Math.round(n / 1e3)}k`;
  return String(n);
}

/** Plans by share of tokens, largest first (title, then id, on a tie). */
export function rankedPlans(spend: UsageSpend | null | undefined): UsagePlan[] {
  return [...(spend?.plans ?? [])].sort((a, b) => b.share - a.share || a.title.localeCompare(b.title) || a.run_id.localeCompare(b.run_id));
}

/** A plan's panes by share, largest first. */
export function rankedPanes(plan: UsagePlan): UsagePane[] {
  return [...plan.panes].sort((a, b) => b.share - a.share);
}

/** What a pane row says: its role and, for a worker, its attempt. */
export function paneLabel(pane: UsagePane): string {
  if (pane.role === 'unknown') return 'sessions Sambl did not start';
  const where = pane.attempt_id ?? pane.pane_id;
  return where ? `${pane.role} · ${where}` : pane.role;
}

/** The account of a report the breakdown shows: the chosen one, else the first. */
export function reportAccount(report: UsageReport | null, account: string | null) {
  if (!report?.accounts.length) return null;
  return report.accounts.find((a) => a.account === account) ?? report.accounts[0]!;
}

/** The plans read's `usage` with at least one account, else null (no meter). */
export function usageOf(plans: { usage?: UsageSnapshot | null } | null | undefined): UsageSnapshot | null {
  return plans?.usage?.accounts?.length ? plans.usage : null;
}

/** The home's Claude accounts (the plans read's `claude_accounts`, read-only here); empty from older homes. */
export function accountsOf(plans: { claude_accounts?: ClaudeAccountStatus[] | null } | null | undefined): ClaudeAccountStatus[] {
  return plans?.claude_accounts ?? [];
}

/** An account's state for the list: "ready", "needs setup · not signed in", "duplicate of main", "disabled". */
export function accountStateText(account: ClaudeAccountStatus): string {
  switch (account.state) {
    case 'ready': return 'ready';
    case 'disabled': return 'disabled';
    case 'duplicate': return `duplicate of ${account.duplicate_of ?? 'another account'}`;
    case 'needs-setup': return account.reason ? `needs setup · ${account.reason}` : 'needs setup';
  }
}
