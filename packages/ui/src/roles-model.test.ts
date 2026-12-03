import { describe, expect, it } from 'vitest';
import {
  COORDINATOR, cappedBytes, dueLabel, factAgeLabel, findRole, isProduction, isRoleRun, isUserDecision, lastAction, logLine, parseRoleState, releaseView, roleBriefs, roleMessages, roleOfPane, roleOfRun,
  rolePaneId, rolesOfWorkspace, routedNote, rulesBytes, stateSizeLabel, subscriptionLabel, waitingCount, workspaceReleases,
} from './roles-model';
import { DEMO_COORDINATOR_RUN, DEMO_ROLE_WORKSPACE, demoReleases, demoRoleBriefs, demoRoleMessages, demoRoles } from './demo-roles';
import type { OrchestrationMessage, RepoRelease } from './wire/snapshot';

const NOW = new Date(2026, 10, 5, 15, 0).getTime();
const ago = (seconds: number) => new Date(NOW - seconds * 1000).toISOString();

describe('the state file', () => {
  const body = `# Coordinator: state

## Facts
- Fresh fact
  verified: 2026-11-05
  verify: sambl plan status
- Old fact
  verified: 2026-10-20
- Old but allowed
  verified: 2026-10-20
  stale: 30d
- Never verified

## Decisions
- 2026-11-01 14:27 · Release readiness waits for trailers
- 2026-11-02 · Keep the schedule
  It matches when plans run.

## Open items
- Watch the disk
`;

  it('reads facts with their verified age and stale marks', () => {
    const parsed = parseRoleState(body, NOW, 7);
    expect(parsed.title).toBe('Coordinator: state');
    expect(parsed.facts.map((fact) => [fact.text, fact.ageDays, fact.stale])).toEqual([
      ['Fresh fact', 0, false],
      ['Old fact', 16, true],
      ['Old but allowed', 16, false],
      ['Never verified', undefined, true],
    ]);
    expect(parsed.facts[0].verify).toBe('sambl plan status');
    expect(parsed.facts.map(factAgeLabel)).toEqual(['today', '16d', '16d', 'no date']);
  });

  it('reads decisions with date and time, and open items', () => {
    const parsed = parseRoleState(body, NOW);
    expect(parsed.decisions).toEqual([
      { date: '2026-11-01', time: '14:27', text: 'Release readiness waits for trailers' },
      { date: '2026-11-02', time: undefined, text: 'Keep the schedule It matches when plans run.' },
    ]);
    expect(parsed.openItems).toEqual(['Watch the disk']);
  });

  it('measures Facts and Open items against the 32 KiB cap, not Rules and promises or Decisions', () => {
    const facts = `## Facts\n- ${'x'.repeat(3160)}\n  verified: 2026-11-05\n`;
    const big = `## Rules and promises\n${'- rule · r\n  since: 2026-11-01\n'.repeat(1000)}\n${facts}\n## Decisions\n${'- 2026-11-01 · d\n'.repeat(500)}\n## Open items\n`;
    expect(cappedBytes(big)).toBe(cappedBytes(`${facts}\n## Open items\n`));
    expect(stateSizeLabel(big)).toBe('3.1 / 32 KB');
    expect(rulesBytes(big)).toBeGreaterThan(16 * 1024);
    expect(rulesBytes(body)).toBe(0);
  });

  it('reads Rules and promises first, with due dates and no staleness', () => {
    const rules = `# Coordinator: state

## Rules and promises
- rule · Workers never touch production.
  since: 2020-01-01
  source: kn-311943
- promise · Svea live for Korslycke.
  since: 2026-11-01
  due: 2026-11-03
- promise · Invoice export.
  since: 2026-11-01
  due: 2026-11-05
- priority · Booking before admin.
  since: 2026-11-02
  due: 2026-11-08

${body.slice(body.indexOf('## Facts'))}`.replace('## Decisions\n', '## Decisions\n- (61 earlier decisions: sambl role state --decisions)\n');
    const parsed = parseRoleState(rules, NOW, 7);
    expect(parsed.rules.map((rule) => [rule.kind, rule.text, rule.since, rule.dueInDays])).toEqual([
      ['rule', 'Workers never touch production.', '2020-01-01', undefined],
      ['promise', 'Svea live for Korslycke.', '2026-11-01', -2],
      ['promise', 'Invoice export.', '2026-11-01', 0],
      ['priority', 'Booking before admin.', '2026-11-02', 3],
    ]);
    expect(parsed.rules[0].source).toBe('kn-311943');
    expect(parsed.rules.map(dueLabel)).toEqual([undefined, 'overdue 2d', 'due today', 'due in 3d']);
    expect(parsed.facts).toHaveLength(4);
    expect(parsed.archivedDecisions).toBe(61);
    expect(parsed.decisions).toHaveLength(2);
    expect(parseRoleState(body, NOW).rules).toEqual([]);
  });
});

describe('roles and their runs', () => {
  const roles = demoRoles(ago, NOW);

  it('finds a role by run, pane and ref, the Coordinator first', () => {
    expect(isRoleRun(DEMO_COORDINATOR_RUN)).toBe(true);
    expect(isRoleRun('run-214')).toBe(false);
    expect(roleOfRun(roles, DEMO_COORDINATOR_RUN)?.name).toBe('Coordinator');
    expect(roleOfPane(roles, `pane-${DEMO_COORDINATOR_RUN}`)?.id).toBe(COORDINATOR);
    expect(rolePaneId({ run_id: null })).toBeUndefined();
    expect(findRole(roles, { workspaceId: DEMO_ROLE_WORKSPACE, roleId: 'role:check-host' })?.name).toBe('Check host');
    expect(rolesOfWorkspace(roles, DEMO_ROLE_WORKSPACE).map((role) => role.name)).toEqual(['Coordinator', 'Check host']);
  });
});

describe('a role\'s messages', () => {
  const roles = demoRoles(ago, NOW);
  const coordinator = roles[0];
  const messages = demoRoleMessages(ago);
  const runs = new Set(['run-213', 'run-214', 'run-215']);

  it('splits its inbox and outbox, newest first, and marks routed and waiting ones', () => {
    const list = roleMessages(messages, coordinator, runs);
    expect(list.map((entry) => [entry.message.id, entry.dir])).toEqual([
      ['msg-demo-coord-wait', 'in'],
      ['msg-demo-routed', 'in'],
      ['msg-demo-coord-out', 'out'],
    ]);
    expect(list[1].routedFrom).toBe('plan:run-211');
    expect(list[0].waiting).toBe(true);
    expect(waitingCount(list)).toBe(1);
  });

  it('leaves out messages of other workspaces', () => {
    expect(roleMessages(messages, coordinator, new Set())).toHaveLength(1);
  });

  it('says where a message was routed', () => {
    const routed = messages.find((message) => message.id === 'msg-demo-routed')!;
    expect(routedNote(routed, roles)).toBe('routed to Coordinator');
    expect(routedNote({ to: COORDINATOR, route: null })).toBeNull();
  });

  it('names what it did last', () => {
    const list = roleMessages(messages, coordinator, runs);
    const briefs = demoRoleBriefs(ago);
    expect(roleBriefs(briefs, coordinator).map((brief) => brief.id)).toEqual(['brief-demo-role-bug']);
    // The brief (27 min ago) is newer than the state save (27 min, same) and the wake (28 min); the outbox is days old.
    expect(lastAction(coordinator, list, briefs)?.text).toMatch(/^Asked you: Bug report|^Saved its state/);
    expect(lastAction({ ...coordinator, state: null, last_wake: null }, [], [])).toBeNull();
    const woke = lastAction({ ...coordinator, state: null }, [], []);
    expect(woke?.text).toBe('Refreshed for the day');
    const wake = { at: ago(60), agent_id: 'agent-1', pane_id: 'pane-1', messages: ['m-1'], state_version: 1 };
    expect(lastAction({ ...coordinator, state: null, last_wake: wake }, [], [])?.text).toBe('Woke for 1 message');
    expect(lastAction({ ...coordinator, state: null, last_wake: { ...wake, reason: 'restarted-after-exit' } }, [], [])?.text).toBe('Restarted after its agent exited');
  });

  it('reads log entries in words', () => {
    expect(logLine({ at: '1', by: 'user', what: 'release-pushed', text: 'pushed main of the repo: a..b (1 plan)' })).toBe('Release pushed main of the repo: a..b (1 plan) · approved by you');
    expect(logLine({ at: '1', by: 'agent-7', what: 'state-saved', text: 'state version 3 saved' })).toBe('State version 3 saved · by the role');
  });

  it('takes the decisions of the user from a plan or from no plan into its inbox', () => {
    const decision = (id: string, run_id: string): OrchestrationMessage => ({
      id, run_id, from: 'daemon', to: COORDINATOR, message_type: 'user_decision', subject: 'User rule (no plan): Never deploy on Fridays', body: 'dec-4', created_at: '1',
    });
    const list = roleMessages([decision('m-plan', 'run-x'), decision('m-none', DEMO_COORDINATOR_RUN), decision('m-other', 'run-elsewhere')], coordinator, new Set(['run-x']));
    expect(list.map((entry) => [entry.message.id, entry.dir])).toEqual([['m-plan', 'in'], ['m-none', 'in']]);
    expect(list.every((entry) => isUserDecision(entry.message))).toBe(true);
    expect(isUserDecision({ message_type: 'check_failed' })).toBe(false);
  });

  it('carries the sender\'s run for messages from a plan', () => {
    const message: OrchestrationMessage = { id: 'm', run_id: 'run-x', from: 'a', to: 'coordinator', message_type: 'm', subject: '', body: 'hi', created_at: '1' };
    expect(roleMessages([message], coordinator, new Set(['run-x']))).toHaveLength(1);
  });
});

describe('subscriptions', () => {
  it('reads events and their arguments in words', () => {
    expect(subscriptionLabel('plan-landed')).toBe('A plan landed');
    expect(subscriptionLabel('daily:08:00')).toBe('Every day at 08:00');
    expect(subscriptionLabel('check-failed:after-landing')).toBe('A check failed (after landing)');
    expect(subscriptionLabel('custom')).toBe('custom');
  });
});

describe('the release train', () => {
  const [release] = demoReleases(ago);

  it('splits deploys from CI and sums up the checks', () => {
    const view = releaseView(release);
    expect(view.label).toBe('the repo');
    expect(view.deploys.map((trigger) => trigger.name)).toEqual(['Deploy production']);
    expect(isProduction(view.deploys[0])).toBe(true);
    expect(view.ci.map((trigger) => trigger.name)).toEqual(['CI']);
    expect(view.checks).toBe('running');
    expect(view.unchecked).toEqual(['run-218']);
    expect(view.pending).toBe(true);
    expect(view.blocked).toBeNull();
  });

  it('says why a release cannot be proposed', () => {
    const base: RepoRelease = { ...release };
    expect(releaseView({ ...base, ahead: 0 }).blocked).toBe('Nothing to push');
    expect(releaseView({ ...base, has_origin: false }).blocked).toBe('No remote named origin');
    expect(releaseView({ ...base, behind: 2 }).blocked).toMatch(/2 behind origin/);
    expect(releaseView({ ...base, error: 'no such repo' }).blocked).toBe('no such repo');
  });

  it('reads a failed check over a running one, a missing one when none ran', () => {
    expect(releaseView({ ...release, checks: [{ check_id: 'c', run_id: 'run-212', status: 'fail' }] }).checks).toBe('failed');
    expect(releaseView({ ...release, checks: [{ check_id: 'c', run_id: 'run-212', status: 'pass' }] }).checks).toBe('missing');
    expect(releaseView({ ...release, checks: release.plans!.map((plan) => ({ check_id: plan.run_id, run_id: plan.run_id, status: 'pass' as const })) }).checks).toBe('passed');
  });

  it('lists a workspace\'s repos, the ones with something to push first', () => {
    const other: RepoRelease = { ...release, repo: 'api', ahead: 0 };
    expect(workspaceReleases([other, release], DEMO_ROLE_WORKSPACE).map((view) => view.label)).toEqual(['the repo', 'api']);
    expect(workspaceReleases([release], 'root:c:/elsewhere')).toEqual([]);
  });
});
