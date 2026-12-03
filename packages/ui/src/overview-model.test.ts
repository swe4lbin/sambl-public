import { describe, expect, it } from 'vitest';
import {
  SESSIONS_SECTION, agentBreakdown, agentCounts, applyFrozenOrder, cardAgents, columnsFor, freshNeed, planRank, sectionSpan, sessionRank, terminalSections, urgencyOrder,
} from './overview-model';

describe('board urgency order', () => {
  it('ranks needs you > running > waiting or paused > ready > done, and sections by their most urgent card', () => {
    expect([
      planRank({ status: 'running', needs: 1 }), planRank({ status: 'failed', needs: 0 }), planRank({ status: 'needs-approval', needs: 0 }),
      planRank({ status: 'running', needs: 0 }), planRank({ status: 'paused', needs: 0 }), planRank({ status: 'waiting', needs: 0 }),
      planRank({ status: 'ready', needs: 0 }), planRank({ status: 'done', needs: 0 }),
    ]).toEqual([0, 0, 0, 1, 2, 2, 3, 4]);
    expect([sessionRank({ live: true, needs: 1 }), sessionRank({ live: true, needs: 0 }), sessionRank({ live: false, needs: 0 })]).toEqual([0, 1, 3]);

    const order = urgencyOrder([
      { key: SESSIONS_SECTION, items: [{ id: 'idle', rank: 3 }, { id: 'live', rank: 1 }] },
      { key: 'sambl', items: [{ id: 'release', rank: 4 }, { id: 'ui', rank: 1 }, { id: 'briefs', rank: 2 }] },
      { key: 'acme', items: [{ id: 'admin', rank: 1 }, { id: 'hotfix', rank: 0 }] },
      { key: 'docs', items: [{ id: 'landing', rank: 3 }] },
    ], ['hotfix']);
    // Ties keep the given order: Sessions (given first) leads sambl at rank 1.
    expect(order.sections).toEqual([
      { key: 'acme', ids: ['hotfix', 'admin'] },
      { key: SESSIONS_SECTION, ids: ['live', 'idle'] },
      { key: 'sambl', ids: ['ui', 'briefs', 'release'] },
      { key: 'docs', ids: ['landing'] },
    ]);
  });

  it('stays as it was taken while the board is open: a new need is highlighted, not moved; new cards join at the end', () => {
    const opened = urgencyOrder([
      { key: 'ws', items: [{ id: 'a', rank: 1 }, { id: 'b', rank: 3 }] },
      { key: 'other', items: [{ id: 'c', rank: 2 }] },
    ], []);
    // While open, b starts needing the user, c goes away and d appears.
    const now = urgencyOrder([
      { key: 'ws', items: [{ id: 'a', rank: 1 }, { id: 'b', rank: 0 }, { id: 'd', rank: 0 }] },
      { key: 'other', items: [] },
      { key: 'new', items: [{ id: 'e', rank: 3 }] },
    ], ['b', 'd']);
    expect(applyFrozenOrder(opened, now).sections).toEqual([
      { key: 'ws', ids: ['a', 'b', 'd'] },
      { key: 'other', ids: [] },
      { key: 'new', ids: ['e'] },
    ]);
    const needsNow = (id: string) => id === 'b';
    expect(freshNeed(opened, ['b'], needsNow)).toBe(true);
    expect(freshNeed(opened, ['a'], needsNow)).toBe(false);
    // On the next open b moves up.
    expect(now.sections[0].ids).toEqual(['b', 'd', 'a']);
  });

  it('shares rows: 4/3/2/1 columns at 1440/1024/800/600, a section spanning one column per card', () => {
    expect([1440, 1024, 800, 600].map(columnsFor)).toEqual([4, 3, 2, 1]);
    expect([sectionSpan(2, 4), sectionSpan(5, 4), sectionSpan(0, 4), sectionSpan(3, 1)]).toEqual([2, 4, 1, 1]);
  });
});

describe('live agents', () => {
  const agents = [
    { id: 'orch-a', run_id: 'plan-a', pane_id: 'p-orch-a' },
    { id: 'worker-a', run_id: 'plan-a', pane_id: 'p-worker-a' },
    { id: 'worker-child', run_id: 'plan-child', pane_id: 'p-worker-child' },
    { id: 'session-agent', run_id: 'session-1', pane_id: 'p-session' },
    { id: 'shell', run_id: 'session-2', pane_id: 'p-shell' },
    { id: 'exited', run_id: 'plan-b', pane_id: 'p-stopped' },
  ];
  const counts = agentCounts({
    agents,
    paneMeta: {
      'p-orch-a': { kind: 'agent', lifecycle: 'live' },
      'p-worker-a': { kind: 'agent', lifecycle: 'live' },
      'p-worker-child': { kind: 'agent', lifecycle: 'live' },
      'p-session': { kind: 'agent', lifecycle: 'live' },
      'p-shell': { kind: 'terminal', lifecycle: 'live' },
      'p-stopped': { kind: 'agent', lifecycle: 'stopped' },
      'p-orch-b': { kind: 'agent', lifecycle: 'sleeping' },
    },
    sessionIds: new Set(['session-1', 'session-2']),
    isOrchestrator: (agent) => agent.id === 'orch-a',
    isWaiting: (agent) => agent.id === 'orch-a',
    paneIds: ['p-orch-a', 'p-worker-a', 'p-worker-child', 'p-session', 'p-shell', 'p-stopped', 'p-orch-b'],
  });

  it('counts orchestrators, workers and session agents; shells, sleeping and exited panes do not count', () => {
    expect(counts).toMatchObject({ total: 4, orchestrators: 1, workers: 2, sessions: 1, working: 3, waiting: 1, asleep: 1 });
    expect(agentBreakdown(counts)).toBe('1 orchestrator · 2 workers · 1 session agent — 3 working, 1 waiting · 1 asleep');
  });

  it('gives each card the same number: a parent adds its subplans, and the cards add up to the header', () => {
    expect(cardAgents(counts, ['plan-a', 'plan-child'])).toBe(3);
    expect(cardAgents(counts, ['session-1'])).toBe(1);
    expect(cardAgents(counts, ['plan-a', 'plan-child']) + cardAgents(counts, ['session-1']) + cardAgents(counts, ['plan-b'])).toBe(counts.total);
  });
});

describe('all terminals', () => {
  it('groups panes by section, plan then its subplans, orchestrator first, leaving out groups without panes', () => {
    const order = urgencyOrder([
      { key: SESSIONS_SECTION, items: [{ id: 'session-1', rank: 1 }, { id: 'session-2', rank: 3 }] },
      { key: 'ws', items: [{ id: 'parent', rank: 1 }, { id: 'empty', rank: 3 }] },
    ]);
    const sections = terminalSections({
      order,
      panes: [
        { id: 'p-worker', runId: 'child' }, { id: 'p-orch', runId: 'child' }, { id: 'p-parent', runId: 'parent' },
        { id: 'p-session', runId: 'session-1' },
      ],
      childrenOf: (id) => (id === 'parent' ? ['child', 'idle-child'] : []),
      isOrchestratorPane: (paneId) => paneId === 'p-orch',
    });
    expect(sections).toEqual([
      { key: SESSIONS_SECTION, panes: 1, groups: [{ kind: 'session', id: 'session-1', paneIds: ['p-session'] }] },
      { key: 'ws', panes: 3, groups: [
        { kind: 'plan', id: 'parent', paneIds: ['p-parent'] },
        { kind: 'plan', id: 'child', parent: 'parent', paneIds: ['p-orch', 'p-worker'] },
      ] },
    ]);
  });
});
