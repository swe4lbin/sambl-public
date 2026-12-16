// Inbox order, grouping, Updates and the badge.
import { brief } from '@/sync/fake-daemon';
import { age, badge, compareBriefs, GROUP_AT, inboxItems, needsYou, sortBriefs, updateIds } from './order';

const at = (n: number) => String(1_700_000_000_000 + n * 60_000);

describe('inbox order', () => {
  it('puts blocking first, then soon, each newest first, desk briefs last of their urgency', () => {
    const briefs = [
      brief('soon-new', 'soon new', { urgency: 'soon', created_at: at(9) }),
      brief('block-new', 'blocking new', { urgency: 'blocking', created_at: at(8) }),
      brief('attention', 'stalled', { urgency: 'blocking', created_at: at(1), source: 'attention' }),
      brief('block-old', 'blocking old', { urgency: 'blocking', created_at: at(2) }),
      brief('soon-old', 'soon old', { urgency: 'soon', created_at: at(3) }),
      brief('desk', 'at the desk', { urgency: 'blocking', created_at: at(0), needs_desk: true }),
    ];
    expect(sortBriefs(briefs).map((b) => b.id)).toEqual(['block-new', 'block-old', 'attention', 'desk', 'soon-new', 'soon-old']);
  });

  it('reads epoch-millisecond strings and ISO times, and keeps the given order for ties', () => {
    const a = brief('a', 'a', { created_at: '2023-11-14T22:13:20.000Z' });
    const b = brief('b', 'b', { created_at: '1700000000001' });
    expect(compareBriefs(a, b)).toBeGreaterThan(0);
    const same = [brief('x'), brief('y'), brief('z')];
    expect(sortBriefs(same).map((s) => s.id)).toEqual(['x', 'y', 'z']);
  });

  it('keeps fyi, closed and orchestrator briefs out of Needs you', () => {
    expect(needsYou(brief('a', 'a', { urgency: 'fyi' }))).toBe(false);
    expect(needsYou(brief('a', 'a', { status: 'answered' }))).toBe(false);
    expect(needsYou(brief('a', 'a', { to: 'orchestrator' }))).toBe(false);
    expect(needsYou(brief('a', 'a', { urgency: 'blocking' }))).toBe(true);
  });
});

describe('grouping by plan', () => {
  it(`stacks a plan's briefs under one head once ${GROUP_AT} are open, at its most urgent brief's place`, () => {
    const briefs = [
      brief('p1-soon', 'a', { run_id: 'run-1', urgency: 'soon', created_at: at(1) }),
      brief('p2-a', 'b', { run_id: 'run-2', urgency: 'soon', created_at: at(2) }),
      brief('p1-block', 'c', { run_id: 'run-1', urgency: 'blocking', created_at: at(5) }),
      brief('loose', 'd', { urgency: 'blocking', created_at: at(3) }),
      brief('p1-soon2', 'e', { run_id: 'run-1', urgency: 'soon', created_at: at(4) }),
      brief('p2-b', 'f', { run_id: 'run-2', urgency: 'soon', created_at: at(6) }),
    ];
    expect(inboxItems(briefs)).toEqual([
      { type: 'group', runId: 'run-1', ids: ['p1-block', 'p1-soon2', 'p1-soon'], urgency: 'blocking' },
      { type: 'brief', id: 'loose' },
      { type: 'brief', id: 'p2-b' },
      { type: 'brief', id: 'p2-a' },
    ]);
  });

  it('leaves fyi briefs out of the stacks', () => {
    const briefs = [brief('a', 'a', { run_id: 'r' }), brief('b', 'b', { run_id: 'r' }), brief('c', 'c', { run_id: 'r', urgency: 'fyi' })];
    expect(inboxItems(briefs).map((i) => i.type)).toEqual(['brief', 'brief']);
  });
});

describe('Updates and badge', () => {
  it('lists fyi briefs newest first', () => {
    const briefs = [brief('old', 'o', { urgency: 'fyi', created_at: at(1) }), brief('q', 'q'), brief('new', 'n', { urgency: 'fyi', created_at: at(2) })];
    expect(updateIds(briefs)).toEqual(['new', 'old']);
  });

  it('counts what needs the user and says when any blocks', () => {
    expect(badge([brief('a'), brief('b', 'b', { urgency: 'fyi' })])).toEqual({ count: 1, blocking: false });
    expect(badge([brief('a'), brief('b', 'b', { urgency: 'blocking' })])).toEqual({ count: 2, blocking: true });
    expect(badge([])).toEqual({ count: 0, blocking: false });
  });

  it('says ages briefly', () => {
    const now = 1_700_000_000_000;
    expect(age(now - 10_000, now)).toBe('now');
    expect(age(now - 9 * 60_000, now)).toBe('9m');
    expect(age(now - 3 * 3_600_000, now)).toBe('3h');
    expect(age(now - 72 * 3_600_000, now)).toBe('3d');
    expect(age(undefined, now)).toBe('');
  });
});
