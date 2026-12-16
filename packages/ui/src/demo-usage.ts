/*
 * Demo Claude usage (`?demo=1`): the meter and its breakdown without a
 * daemon. The default is two accounts, the second near its 5-hour limit with
 * no weekly reading yet; `&usage=` picks another case for screenshots:
 * `one` (one account, normal), `hit` (the 5-hour limit hit), `reset` (the
 * 5-hour reset passed), `unknown` (no reading yet), `none` (no usage).
 * Account names are config folders; no credential is read anywhere.
 */
import type { UsageSnapshot } from './wire/snapshot';
import type { UsageAccount, UsagePlan, UsageReport, UsageSpend } from './wire/usage_report';

export type DemoUsageCase = 'two' | 'one' | 'hit' | 'reset' | 'unknown' | 'none';
export const DEMO_ACCOUNTS = ['C:\\demo\\home\\.claude', 'C:\\demo\\home\\.claude-work'] as const;

export function demoUsageCase(search = typeof window !== 'undefined' ? window.location.search : ''): DemoUsageCase {
  const value = new URLSearchParams(search).get('usage');
  return value === 'one' || value === 'hit' || value === 'reset' || value === 'unknown' || value === 'none' ? value : 'two';
}

const iso = (ms: number) => new Date(ms).toISOString();

/** The top of the hour `hours` from now: a 5-hour reset reads "6pm". */
function inHours(now: number, hours: number): number {
  const d = new Date(now + hours * 3_600_000);
  d.setMinutes(0, 0, 0);
  return d.getTime();
}

function reading(used: number, resetsAt: number, now: number, from: string) {
  return { used_percentage: used, resets_at: iso(resetsAt), observed_at: iso(now - 4 * 60_000), from_pane: from, ...(resetsAt <= now ? { reset: true } : {}) };
}

/** The slim snapshot part of a demo case. */
export function demoUsage(now: number, which: DemoUsageCase = 'two'): UsageSnapshot | null {
  const fiveReset = inHours(now, 3);
  const weekReset = now + 4 * 86_400_000;
  const shares = [{ run_id: 'run-214', share: 0.46 }, { run_id: 'run-215', share: 0.21 }, { run_id: 'run-213', share: 0.12 }];
  const own = (limits: UsageSnapshot['accounts'][number]['limits']) => ({ account: DEMO_ACCOUNTS[0], limits, plans_five_hour: shares });
  switch (which) {
    case 'none': return null;
    case 'one': return { accounts: [own({ five_hour: reading(42, fiveReset, now, 'pane-2'), seven_day: reading(61, weekReset, now, 'pane-2') })] };
    case 'hit': return { accounts: [own({
      five_hour: reading(100, fiveReset, now, 'pane-6'), seven_day: reading(78, weekReset, now, 'pane-6'),
      hit: { kind: 'five_hour', resets_at: iso(fiveReset), at: iso(now - 6 * 60_000), pane: 'pane-6' },
    })] };
    case 'reset': return { accounts: [own({ five_hour: reading(88, now - 20 * 60_000, now, 'pane-2'), seven_day: reading(64, weekReset, now, 'pane-2') })] };
    case 'unknown': return { accounts: [own({ five_hour: null, seven_day: null })] };
    case 'two': return { accounts: [
      own({ five_hour: reading(42, fiveReset, now, 'pane-2'), seven_day: reading(61, weekReset, now, 'pane-2') }),
      { account: DEMO_ACCOUNTS[1], limits: { five_hour: reading(93, now + 47 * 60_000, now, 'pane-session-7'), seven_day: null }, plans_five_hour: [{ run_id: 'session-7', share: 0.8 }] },
    ] };
  }
}

const tokens = (input: number) => ({ input: Math.round(input * 0.02), output: Math.round(input * 0.04), cache_read: Math.round(input * 0.86), cache_write: Math.round(input * 0.08) });

function plan(run_id: string, title: string, share: number, total: number, usd: number, panes: [string, string | null, string | null, number][]): UsagePlan {
  return {
    run_id, title, share, tokens: tokens(share * total), api_usd_estimate: usd,
    panes: panes.map(([role, pane_id, attempt_id, part]) => ({
      role, pane_id, attempt_id, stage_id: null, share: share * part, tokens: tokens(share * part * total), api_usd_estimate: usd * part,
    })),
  };
}

function spend(window: string, now: number, scale: number, account: number): UsageSpend {
  const total = Math.round(38_400_000 * scale);
  const since = window === 'plan' ? null : iso(now - (window === 'five_hour' ? 3 : 72) * 3_600_000);
  const base = { window, since, unit: 'token_share', estimate: 'What these tokens would cost at API list prices: an estimate, not billed (the subscription is).', total_tokens: total, cloud: { measured: false }, scanned_at: iso(now - 40_000) };
  if (account === 1) {
    return { ...base, total_tokens: Math.round(total / 3), plans: [plan('session-7', 'Fix flaky login test', 0.8, total / 3, 2.1 * scale, [['session', 'pane-session-7', null, 1]])],
      outside_sambl: { share: 0.2, tokens: tokens(total / 15), api_usd_estimate: 0.5 * scale } };
  }
  // Week and lifetime shift the order: Checkout redesign worked mostly earlier.
  const later = window !== 'five_hour';
  return {
    ...base,
    plans: [
      plan('run-214', 'WF Migration · retry', later ? 0.31 : 0.46, total, 6.4 * scale, [['worker', 'pane-2', 'att-demo-impl', 0.7], ['orchestrator', 'pane-1', null, 0.22], ['unknown', null, null, 0.08]]),
      plan('run-215', 'Checkout redesign', later ? 0.38 : 0.21, total, 3.1 * scale, [['worker', 'pane-6', 'att-demo-summary', 0.85], ['orchestrator', 'pane-cart-orch', null, 0.15]]),
      plan('run-213', 'Endpoint sweep', 0.12, total, 1.7 * scale, [['worker', 'pane-contract', 'att-demo-contract', 1]]),
      plan('role-coordinator-1a2b3c4d', 'Coordinator', 0.06, total, 0.8 * scale, [['role', 'pane-coord', null, 1]]),
    ],
    outside_sambl: { share: later ? 0.13 : 0.15, tokens: tokens(total * 0.15), api_usd_estimate: 2.0 * scale },
  };
}

/** `usage` for a demo case and window (`5h`, `7d`, `plan`). */
export function demoUsageReport(now: number, window: string, which: DemoUsageCase = 'two'): UsageReport {
  const slim = demoUsage(now, which);
  const name = window === '7d' ? 'seven_day' : window === 'plan' ? 'plan' : 'five_hour';
  const scale = name === 'five_hour' ? 1 : name === 'seven_day' ? 5.5 : 9;
  const accounts: UsageAccount[] = (slim?.accounts ?? [{ account: DEMO_ACCOUNTS[0], limits: { five_hour: null, seven_day: null } }])
    .map((account, i) => ({ account: account.account, limits: account.limits, spend: spend(name, now, scale, i) }));
  return { accounts };
}
