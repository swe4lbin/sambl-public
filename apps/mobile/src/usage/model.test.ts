// The usage meter's rules: unknown is never 0%, a passed reset waits for the next request, colour only
// near a limit or at a hit, the account name only with several accounts; the breakdown ranks by share.
import { accountName, clockTime, meterAccounts, meterWindow, paneLabel, rankedPanes, rankedPlans, resetTime, sharePct, usageOf, usd } from './model';
import { hit, OWN, reading, spend, usageSnapshot, WORK } from './fixtures';

// Local times, so the clock texts do not depend on the machine's time zone.
const NOW = new Date(2026, 11, 13, 10, 12).getTime();
const AT_4PM = new Date(2026, 11, 13, 16, 0).getTime();
const DEC_17 = new Date(2026, 11, 17, 9, 0).getTime();

describe('meter windows', () => {
  it('says "no reading yet" for a window no pane reported, never 0%', () => {
    expect(meterWindow('five_hour', null, null, NOW)).toEqual({ key: 'five_hour', name: '5h', state: 'unknown', pct: null, text: '5h · no reading yet' });
    expect(meterWindow('seven_day', undefined, null, NOW).text).toBe('week · no reading yet');
  });

  it('shows the percentage and the reset: a clock time within 24 h, else the day', () => {
    expect(meterWindow('five_hour', reading(42, AT_4PM, NOW), null, NOW)).toMatchObject({ state: 'normal', pct: 42, text: '5h 42% · resets 4pm' });
    expect(meterWindow('seven_day', reading(61, DEC_17, NOW), null, NOW)).toMatchObject({ state: 'normal', pct: 61, text: 'week 61% · resets Dec 17' });
    expect(clockTime(new Date(2026, 11, 13, 11, 30).getTime())).toBe('11:30am');
    expect(clockTime(new Date(2026, 11, 13, 0, 5).getTime())).toBe('12:05am');
    expect(resetTime(new Date(2026, 11, 14, 9, 0).getTime(), NOW)).toBe('9am');
  });

  it('is near a limit from 90% of the 5 hours and 75% of the week', () => {
    expect(meterWindow('five_hour', reading(89.9, AT_4PM, NOW), null, NOW).state).toBe('normal');
    expect(meterWindow('five_hour', reading(90, AT_4PM, NOW), null, NOW).state).toBe('near');
    expect(meterWindow('seven_day', reading(74, DEC_17, NOW), null, NOW).state).toBe('normal');
    expect(meterWindow('seven_day', reading(75, DEC_17, NOW), null, NOW)).toMatchObject({ state: 'near', text: 'week 75% · resets Dec 17' });
  });

  it('is hit at 100% or when a pane hit that window and its reset is ahead', () => {
    expect(meterWindow('five_hour', reading(100, AT_4PM, NOW), null, NOW)).toMatchObject({ state: 'hit', pct: 100, text: '5h 100% · limit hit · resets 4pm' });
    // A hit newer than the reading is the row's state, with the hit's own reset only.
    const before = reading(97, DEC_17, NOW, { observed_at: new Date(NOW - 10 * 60_000).toISOString() });
    expect(meterWindow('five_hour', before, hit('five_hour', AT_4PM, NOW), NOW)).toMatchObject({ state: 'hit', pct: 100, text: '5h · limit hit · resets 4pm' });
    // A later reading below 100% drops the hit: the reading, with its own reset.
    expect(meterWindow('seven_day', reading(11, DEC_17, NOW), hit('seven_day', AT_4PM + 86_400_000, NOW), NOW)).toMatchObject({ state: 'normal', pct: 11, text: 'week 11% · resets Dec 17' });
    expect(meterWindow('five_hour', null, hit('five_hour', AT_4PM, NOW), NOW)).toMatchObject({ state: 'hit', pct: 100, text: '5h · limit hit · resets 4pm' });
    // Another window's hit, or a hit whose reset passed, is not this window's.
    expect(meterWindow('seven_day', reading(61, DEC_17, NOW), hit('five_hour', AT_4PM, NOW), NOW).state).toBe('normal');
    expect(meterWindow('five_hour', reading(50, AT_4PM, NOW), hit('five_hour', NOW - 60_000, NOW), NOW).state).toBe('normal');
  });

  it('says a passed reset waits for the next request, from the flag or the time', () => {
    const passed = new Date(2026, 11, 13, 10, 0).getTime();
    expect(meterWindow('five_hour', reading(88, passed, NOW), null, NOW)).toEqual({ key: 'five_hour', name: '5h', state: 'reset', pct: null, text: '5h · reset at 10am, next reading with the next request' });
    expect(meterWindow('five_hour', reading(88, AT_4PM, NOW, { reset: true }), null, NOW).state).toBe('reset');
  });
});

describe('meter accounts', () => {
  it('names no account when there is one, and gives the newest reading time', () => {
    const [one, ...rest] = meterAccounts(usageSnapshot(NOW), NOW);
    expect(rest).toEqual([]);
    expect(one).toMatchObject({ account: OWN, name: null, state: 'normal', asOf: '10:08' });
    expect(one!.windows.map((w) => w.text)).toEqual(['5h 42% · resets 1:12pm', 'week 61% · resets Dec 17']);
  });

  it('names each account by its folder when there are two; the near one is near', () => {
    const accounts = meterAccounts(usageSnapshot(NOW, true), NOW);
    expect(accounts.map((a) => [a.account, a.name, a.state])).toEqual([[OWN, '.claude', 'normal'], [WORK, '.claude-work', 'near']]);
    expect(accounts[1]!.windows.map((w) => w.text)).toEqual(['5h 93% · resets 10:59am', 'week · no reading yet']);
    expect(accountName('/Users/demo/.claude/')).toBe('.claude');
  });

  it('has no meter without usage', () => {
    expect(meterAccounts(null, NOW)).toEqual([]);
    expect(usageOf({})).toBeNull();
    expect(usageOf({ usage: { accounts: [] } })).toBeNull();
    expect(usageOf({ usage: usageSnapshot(NOW) })).not.toBeNull();
  });
});

describe('breakdown', () => {
  it('ranks plans by share of tokens, largest first, and each plan its panes', () => {
    const plans = rankedPlans(spend('five_hour', NOW));
    expect(plans.map((p) => [p.run_id, sharePct(p.share)])).toEqual([['run-214', '46%'], ['run-215', '21%'], ['run-213', '12%']]);
    expect(rankedPanes(plans[0]!).map(paneLabel)).toEqual(['worker · att-impl', 'orchestrator · pane-1', 'sessions Sambl did not start']);
    // The week shifts the order.
    expect(rankedPlans(spend('seven_day', NOW)).map((p) => p.run_id)).toEqual(['run-215', 'run-214', 'run-213']);
  });

  it('writes shares and the estimate plainly', () => {
    expect([sharePct(0), sharePct(0.004), sharePct(0.456)]).toEqual(['0%', '<1%', '46%']);
    expect([usd(null), usd(0.004), usd(6.4)]).toEqual(['-', '<$0.01', '$6.40']);
  });
});
