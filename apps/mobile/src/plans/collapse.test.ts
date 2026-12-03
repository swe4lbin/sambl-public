// Folding workspace sections on the Plans tab: the stored list of folded keys, the toggle, and the
// summary a folded head keeps so nothing urgent hides.
import { card, T0 } from './fixtures';
import { NONE_COLLAPSED, parseCollapsed, sectionSummary, summaryText, toggleCollapsed } from './collapse';
import { planRow, type PlanRow } from './model';

const NOW = T0 + 60_000;
const row = (extra: Parameters<typeof card>[0]): PlanRow => planRow('pc', 'Windows PC', card(extra), NOW);

describe('the folded sections', () => {
  it('starts with nothing folded, and reads anything unreadable as nothing folded', () => {
    expect([...parseCollapsed(null)]).toEqual([]);
    expect([...parseCollapsed(NONE_COLLAPSED)]).toEqual([]);
    expect([...parseCollapsed('not json')]).toEqual([]);
    expect([...parseCollapsed('{"a":1}')]).toEqual([]);
    expect([...parseCollapsed('["pc|root:c:/work/acme-web", 3, null]')]).toEqual(['pc|root:c:/work/acme-web']);
  });

  it('folds and unfolds one home and workspace at a time, keeping the others', () => {
    const web = 'pc|root:c:/work/acme-web';
    const shop = 'pc|root:c:/work/web-shop';
    const macWeb = 'mac|root:c:/work/acme-web';
    let stored = toggleCollapsed(NONE_COLLAPSED, web);
    stored = toggleCollapsed(stored, macWeb);
    expect([...parseCollapsed(stored)]).toEqual([web, macWeb]);
    stored = toggleCollapsed(stored, shop);
    stored = toggleCollapsed(stored, web);
    expect([...parseCollapsed(stored)]).toEqual([macWeb, shop]);
    // A stored value the toggle cannot read starts over.
    expect(toggleCollapsed('garbage', web)).toBe(JSON.stringify([web]));
  });
});

describe('a folded head\'s summary', () => {
  it('counts the plans and those that need the user, failed or run; zeros left out', () => {
    const rows = [
      row({ run_id: 'a', needs_you: 2 }),
      row({ run_id: 'b', stages_proposed: 1, attempts_running: 0 }),
      row({ run_id: 'c', check_failed: 'ng test' }),
      row({ run_id: 'd' }),
      row({ run_id: 'e', attempts_running: 0, status: 'done', stages_done: 4 }),
      row({ run_id: 'f', kind: 'session' }),
    ];
    const parts = sectionSummary(rows);
    expect(summaryText(parts)).toBe('5 plans · 1 session · 2 need you · 1 failed · 2 running');
    expect(parts.map((p) => p.tone)).toEqual([undefined, undefined, 'want', 'bad', undefined]);
    expect(summaryText(sectionSummary([row({ needs_you: 1 })]))).toBe('1 plan · 1 needs you');
    expect(summaryText(sectionSummary([row({ attempts_running: 0 })]))).toBe('1 plan');
    // Sessions alone (the "Sessions" section) do not say "0 plans".
    expect(summaryText(sectionSummary([row({ kind: 'session', attempts_running: 0 })]))).toBe('1 session');
  });
});
