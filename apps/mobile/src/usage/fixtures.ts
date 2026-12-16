// Claude usage as the plans read and the `usage` command answer it, for the usage tests (the desktop's
// demo-usage.ts cases). Not a test file itself; only tests import it. Account names are config folders.
import type { UsageHit, UsageReading, UsageSnapshot } from '@/wire/app';
import type { UsagePlan, UsageReport, UsageSpend } from '@/wire/usage_report';

export const OWN = 'C:\\demo\\home\\.claude';
export const WORK = 'C:\\demo\\home\\.claude-work';

const iso = (ms: number) => new Date(ms).toISOString();

export const reading = (used: number, resetsAt: number, now: number, extra: Partial<UsageReading> = {}): UsageReading =>
  ({ used_percentage: used, resets_at: iso(resetsAt), observed_at: iso(now - 4 * 60_000), from_pane: 'pane-2', ...extra });

export const hit = (kind: string, resetsAt: number | null, now: number): UsageHit =>
  ({ kind, resets_at: resetsAt === null ? null : iso(resetsAt), at: iso(now - 6 * 60_000), pane: 'pane-6' });

/** One account at 42% / 61%; with `two`, a second near its 5-hour limit and without a weekly reading. */
export function usageSnapshot(now: number, two = false): UsageSnapshot {
  const own = { account: OWN, limits: { five_hour: reading(42, now + 3 * 3_600_000, now), seven_day: reading(61, now + 4 * 86_400_000, now) } };
  if (!two) return { accounts: [own] };
  return { accounts: [own, { account: WORK, limits: { five_hour: reading(93, now + 47 * 60_000, now), seven_day: null } }] };
}

const tokens = (n: number) => ({ input: Math.round(n * 0.02), output: Math.round(n * 0.04), cache_read: Math.round(n * 0.86), cache_write: Math.round(n * 0.08) });

function plan(run_id: string, title: string, share: number, usd: number, panes: [string, string | null, string | null, number][]): UsagePlan {
  return {
    run_id, title, share, tokens: tokens(share * 1e7), api_usd_estimate: usd,
    panes: panes.map(([role, pane_id, attempt_id, part]) => ({ role, pane_id, attempt_id, stage_id: null, share: share * part, tokens: tokens(share * part * 1e7), api_usd_estimate: usd * part })),
  };
}

/** One account's spend in `window` (`five_hour`, `seven_day`, `plan`); out of order, as a test should not rely on the daemon's. */
export function spend(window: string, now: number, account = 0): UsageSpend {
  const base = { window, since: window === 'plan' ? null : iso(now - 3 * 3_600_000), unit: 'token_share', estimate: 'API list prices: an estimate, not billed.', total_tokens: 38_400_000, cloud: { measured: false }, scanned_at: iso(now - 40_000) };
  if (account === 1) {
    return { ...base, total_tokens: 12_800_000, plans: [plan('session-7', 'Fix flaky login test', 0.8, 2.1, [['session', 'pane-session-7', null, 1]])], outside_sambl: { share: 0.2, tokens: tokens(2e6), api_usd_estimate: 0.5 } };
  }
  const later = window !== 'five_hour';
  return {
    ...base,
    plans: [
      plan('run-213', 'Endpoint sweep', 0.12, 1.7, [['worker', 'pane-contract', 'att-contract', 1]]),
      plan('run-214', 'Billing export', later ? 0.31 : 0.46, 6.4, [['unknown', null, null, 0.08], ['worker', 'pane-2', 'att-impl', 0.7], ['orchestrator', 'pane-1', null, 0.22]]),
      plan('run-215', 'Checkout redesign', later ? 0.38 : 0.21, 3.1, [['worker', 'pane-6', 'att-summary', 0.85], ['orchestrator', 'pane-orch', null, 0.15]]),
    ],
    outside_sambl: { share: 0.15, tokens: tokens(5e6), api_usd_estimate: 2.0 },
  };
}

/** The `usage` command's answer for `window` (`5h`, `7d`, `plan`). */
export function usageReport(now: number, window: string, two = false): UsageReport {
  const name = window === '7d' ? 'seven_day' : window === 'plan' ? 'plan' : 'five_hour';
  return { accounts: usageSnapshot(now, two).accounts.map((a, i) => ({ account: a.account, limits: a.limits, spend: spend(name, now, i) })) };
}
