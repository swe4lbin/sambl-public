// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { UsageBreakdown, UsageMeter } from './UsageMeter';
import { usePool } from './store';
import { postCmd } from './daemon';
import { clockTime, meterAccounts, meterWindow, rankedPlans, resetTime, sharePct } from './usage-model';
import { DEMO_ACCOUNTS, demoUsage, demoUsageReport } from './demo-usage';
import type { UsageReport } from './wire/usage_report';
import { homeNeeds } from './home-model';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));

// Local times, so the expected words hold in any time zone.
const NOW = new Date(2026, 11, 13, 10, 12).getTime();
const FOUR_PM = new Date(2026, 11, 13, 16, 0).getTime();
const DEC_17 = new Date(2026, 11, 17, 8, 0).getTime();
const iso = (ms: number) => new Date(ms).toISOString();
const reading = (used: number, resets: number, extra: Record<string, unknown> = {}) => ({ used_percentage: used, resets_at: iso(resets), observed_at: iso(NOW), ...extra });

describe('the meter', () => {
  it('reads "5h 42% · resets 4pm" and "week 61% · resets Dec 17" with the time of the reading', () => {
    const [account] = meterAccounts({ accounts: [{ account: DEMO_ACCOUNTS[0], limits: { five_hour: reading(42.4, FOUR_PM), seven_day: reading(61, DEC_17) } }] }, NOW);
    expect(account.name).toBeNull();
    expect(account.windows.map((w) => [w.text, w.state, w.pct])).toEqual([['5h 42% · resets 4pm', 'normal', 42.4], ['week 61% · resets Dec 17', 'normal', 61]]);
    expect(account.asOf).toBe('10:12');
    expect(account.state).toBe('normal');
  });

  it('never shows 0% for a window no pane reported', () => {
    const w = meterWindow('seven_day', null, null, NOW);
    expect(w).toMatchObject({ state: 'unknown', pct: null, text: 'week · no reading yet' });
  });

  it('tints only near a limit (5h ≥ 90%, week ≥ 75%) or at a hit', () => {
    expect(meterWindow('five_hour', reading(89.9, FOUR_PM), null, NOW).state).toBe('normal');
    expect(meterWindow('five_hour', reading(90, FOUR_PM), null, NOW).state).toBe('near');
    expect(meterWindow('seven_day', reading(74, DEC_17), null, NOW).state).toBe('normal');
    expect(meterWindow('seven_day', reading(75, DEC_17), null, NOW).state).toBe('near');
    const hit = { kind: 'five_hour', resets_at: iso(FOUR_PM), at: iso(NOW), pane: 'pane-1' };
    // A hit newer than the reading is the row's state, with the hit's own reset.
    expect(meterWindow('five_hour', reading(97, FOUR_PM), hit, NOW)).toMatchObject({ state: 'hit', text: '5h · limit hit · resets 4pm' });
    // A hit on the other window leaves this one alone; a hit whose reset passed is over.
    expect(meterWindow('seven_day', reading(40, DEC_17), hit, NOW).state).toBe('normal');
    expect(meterWindow('five_hour', reading(97, FOUR_PM), { ...hit, resets_at: iso(NOW - 1) }, NOW).state).toBe('near');
    expect(meterWindow('five_hour', null, hit, NOW)).toMatchObject({ state: 'hit', text: '5h · limit hit · resets 4pm' });
  });

  it('drops a hit a later reading of its window contradicts, and never mixes their resets', () => {
    const DEC_16 = new Date(2026, 11, 16, 11, 0).getTime();
    const hit = { kind: 'seven_day', resets_at: iso(DEC_16), at: iso(NOW - 3 * 3_600_000), pane: 'pane-1' };
    expect(meterWindow('seven_day', reading(11, DEC_17), hit, NOW)).toMatchObject({ state: 'normal', pct: 11, text: 'week 11% · resets Dec 17' });
    // The reading older than the hit: the hit, with its own reset only.
    const older = reading(11, DEC_17, { observed_at: iso(NOW - 4 * 3_600_000) });
    expect(meterWindow('seven_day', older, hit, NOW)).toMatchObject({ state: 'hit', pct: 100, text: 'week · limit hit · resets Dec 16' });
    // A later reading at 100% is a hit by itself, with its own reset.
    expect(meterWindow('seven_day', reading(100, DEC_17), hit, NOW)).toMatchObject({ state: 'hit', text: 'week 100% · limit hit · resets Dec 17' });
  });

  it('says when a reset passed and waits for the next request', () => {
    const passed = new Date(2026, 11, 13, 9, 0).getTime();
    expect(meterWindow('five_hour', reading(88, passed), null, NOW)).toMatchObject({ state: 'reset', pct: null, text: '5h · reset at 9am, next reading with the next request' });
    expect(meterWindow('five_hour', reading(88, FOUR_PM, { reset: true }), null, NOW).state).toBe('reset');
  });

  it('writes resets as Claude Code does: a clock time within a day, else the date', () => {
    expect(clockTime(new Date(2026, 11, 13, 11, 30).getTime())).toBe('11:30am');
    expect(clockTime(new Date(2026, 11, 13, 0, 0).getTime())).toBe('12am');
    expect(resetTime(FOUR_PM, NOW)).toBe('4pm');
    expect(resetTime(DEC_17, NOW)).toBe('Dec 17');
  });

  it('names accounts only when there is more than one', () => {
    const accounts = meterAccounts(demoUsage(NOW, 'two'), NOW);
    expect(accounts.map((a) => a.name)).toEqual(['.claude', '.claude-work']);
    expect(accounts.map((a) => a.state)).toEqual(['normal', 'near']);
    expect(accounts[1].windows[1].state).toBe('unknown');
    expect(meterAccounts(demoUsage(NOW, 'one'), NOW).map((a) => a.name)).toEqual([null]);
  });
});

let host: HTMLDivElement;
let root: Root;
const render = async (node: React.ReactNode) => { await act(async () => { root.render(node); }); };
const click = async (el: Element | null) => { await act(async () => { (el as HTMLElement).click(); }); };

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  usePool.setState({ usage: null, conn: 'boot' });
});

describe('UsageMeter in the sidebar', () => {
  it('renders every state with its data-state and one block per account', async () => {
    usePool.setState({ conn: 'demo', usage: demoUsage(Date.now(), 'two') });
    await render(<UsageMeter />);
    const blocks = [...host.querySelectorAll('.um-acct')];
    expect(blocks).toHaveLength(2);
    expect(blocks.map((b) => b.querySelector('.um-name')?.textContent)).toEqual(['.claude', '.claude-work']);
    expect([...host.querySelectorAll('.um-win')].map((w) => w.getAttribute('data-state'))).toEqual(['normal', 'normal', 'near', 'unknown']);
    expect(host.textContent).toContain('week · no reading yet');
    for (const [which, states] of [['hit', ['hit', 'near']], ['reset', ['reset', 'normal']], ['unknown', ['unknown', 'unknown']]] as const) {
      await act(async () => { usePool.setState({ usage: demoUsage(Date.now(), which) }); });
      expect([...host.querySelectorAll('.um-win')].map((w) => w.getAttribute('data-state'))).toEqual(states);
      expect(host.querySelector('.um-name')).toBeNull();
    }
    expect(host.textContent).not.toContain('0%');
  });

  it('paints no "limit hit" on a row whose later 11% reading says otherwise, and shows that reading\'s reset', async () => {
    const now = Date.now();
    const weekReset = now + 7 * 86_400_000;
    const hitReset = now + 2 * 86_400_000;
    const at = (ms: number) => new Date(ms).toISOString();
    usePool.setState({ conn: 'live', usage: { accounts: [{ account: DEMO_ACCOUNTS[0], limits: {
      five_hour: null,
      seven_day: { used_percentage: 11, resets_at: at(weekReset), observed_at: at(now - 60_000) },
      hit: { kind: 'seven_day', resets_at: at(hitReset), at: at(now - 8 * 3_600_000), pane: 'pane-1' },
    } }] } });
    await render(<UsageMeter />);
    const week = host.querySelector('.um-win[data-window="seven_day"]');
    expect(week?.getAttribute('data-state')).toBe('normal');
    expect(week?.textContent).toBe(`week 11% · resets ${resetTime(weekReset, now)}`);
    expect(host.textContent).not.toContain('limit hit');
    expect(host.textContent).not.toContain(resetTime(hitReset, now));
  });

  it('shows "no reading yet" for a live daemon without usage and nothing while offline', async () => {
    usePool.setState({ conn: 'live', usage: null });
    await render(<UsageMeter />);
    expect(host.querySelector('.usage-meter')?.textContent).toBe('5h · no reading yetweek · no reading yet');
    await act(async () => { usePool.setState({ conn: 'offline' }); });
    expect(host.querySelector('.usage-meter')).toBeNull();
  });

  it('opens the breakdown from the daemon\'s usage answer', async () => {
    const report = demoUsageReport(Date.now(), '5h', 'one');
    vi.mocked(postCmd).mockResolvedValue({ result: report });
    usePool.setState({ conn: 'live', usage: demoUsage(Date.now(), 'one') });
    await render(<UsageMeter />);
    await click(host.querySelector('.usage-meter'));
    expect(vi.mocked(postCmd)).toHaveBeenCalledWith('http://daemon.test', { kind: 'usage', window: '5h' });
    expect(host.querySelector('[role="dialog"][aria-label="Claude usage"]')).not.toBeNull();
    expect(host.querySelectorAll('.up-plan')).toHaveLength(report.accounts[0].spend.plans.length);
  });
});

describe('the breakdown', () => {
  const accounts = meterAccounts(demoUsage(NOW, 'two'), NOW);

  it('ranks plans by share of tokens, then outside Sambl and cloud; $ only as the labelled estimate', async () => {
    const report = demoUsageReport(NOW, '5h', 'two');
    // Out of order on the wire: the view still ranks by share.
    report.accounts[0].spend.plans.reverse();
    const load = vi.fn(async () => report);
    await render(<UsageBreakdown accounts={accounts} onClose={() => {}} load={load} />);
    expect(load).toHaveBeenCalledWith('5h');
    const rows = [...host.querySelectorAll('.up-plan')];
    const shares = rows.map((r) => r.querySelector('.up-pct')?.textContent);
    expect(shares).toEqual(['46%', '21%', '12%', '6%']);
    expect(rows[0].querySelector('.up-t')?.textContent).toBe('WF Migration · retry');
    const others = [...host.querySelectorAll('.up-other')].map((r) => r.getAttribute('data-row'));
    expect(others).toEqual(['outside', 'cloud']);
    expect(host.querySelector('[data-row="cloud"]')?.textContent).toContain('cloud: not measured');
    expect(host.querySelector('.up-usd-h')?.textContent).toBe('API-price estimate (not billed)');
    // The percent is each row's main number; the $ sits in the faint column after it.
    for (const row of rows) {
      const cells = [...row.querySelector('.up-row')!.children].map((c) => c.className);
      expect(cells.indexOf('up-pct num')).toBeLessThan(cells.indexOf('up-usd num faint'));
    }
  });

  it('opens a plan to its panes, largest first, and switches window and account', async () => {
    const load = vi.fn(async (window: string) => demoUsageReport(NOW, window, 'two'));
    await render(<UsageBreakdown accounts={accounts} onClose={() => {}} load={load} />);
    const first = host.querySelector('.up-plan .up-row') as HTMLButtonElement;
    expect(first.getAttribute('aria-expanded')).toBe('false');
    await click(first);
    expect(first.getAttribute('aria-expanded')).toBe('true');
    const panes = [...host.querySelectorAll('.up-plan:first-child .up-pane')];
    expect(panes.map((p) => p.querySelector('.up-t')?.textContent)).toEqual(['worker · att-demo-impl', 'orchestrator · pane-1', 'sessions Sambl did not start']);
    await click(host.querySelector('.up-windows [data-window="seven_day"]'));
    expect(load).toHaveBeenLastCalledWith('7d');
    expect(host.querySelector('.up-plan .up-t')?.textContent).toBe('Checkout redesign');
    await click(host.querySelector('.up-windows [data-window="plan"]'));
    expect(load).toHaveBeenLastCalledWith('plan');
    const switcher = [...host.querySelectorAll('.up-accounts button')];
    expect(switcher.map((b) => b.textContent)).toEqual(['.claude', '.claude-work']);
    await click(switcher[1]);
    expect([...host.querySelectorAll('.up-plan .up-t')].map((t) => t.textContent)).toEqual(['Fix flaky login test']);
    expect(host.querySelector('.up-meter .um-win[data-window="five_hour"]')?.getAttribute('data-state')).toBe('near');
  });

  it('has no account switch with one account and says when the answer failed', async () => {
    const one = meterAccounts(demoUsage(NOW, 'one'), NOW);
    await render(<UsageBreakdown accounts={one} onClose={() => {}} load={async () => { throw new Error('daemon unreachable'); }} />);
    expect(host.querySelector('.up-accounts')).toBeNull();
    expect(host.querySelector('[role="alert"]')?.textContent).toBe('daemon unreachable');
  });

  it('orders ties by title and formats small shares', () => {
    const spend = { plans: [{ run_id: 'b', title: 'B', share: 0.2, panes: [] }, { run_id: 'a', title: 'A', share: 0.2, panes: [] }, { run_id: 'c', title: 'C', share: 0.5, panes: [] }] } as unknown as UsageReport['accounts'][number]['spend'];
    expect(rankedPlans(spend).map((p) => p.run_id)).toEqual(['c', 'a', 'b']);
    expect([sharePct(0), sharePct(0.004), sharePct(0.426)]).toEqual(['0%', '<1%', '43%']);
  });
});

describe('usage items in the needs list', () => {
  it("lists a session pane's limit hit with its reset time, and the account-wide near-limit item", () => {
    const needs = homeNeeds({
      plans: [], stagesFor: () => [], messages: [], attempts: [], sessions: [{ id: 'session-7', title: 'Fix flaky login test' }],
      attention: [
        { id: 'usage-limit-pane-session-7', kind: 'usage-limit', runId: 'session-7', label: 'Claude usage limit hit (session limit) · resets 4pm' },
        { id: 'usage-near-limit', kind: 'usage-near-limit', label: 'Claude usage near its limit: session 93% · resets 4pm' },
      ],
    });
    expect(needs.map((n) => [n.kind, n.title, n.runId ?? null])).toEqual(expect.arrayContaining([
      ['attention', 'Claude usage limit hit (session limit) · resets 4pm', 'session-7'],
      ['attention', 'Claude usage near its limit: session 93% · resets 4pm', null],
    ]));
  });
});
