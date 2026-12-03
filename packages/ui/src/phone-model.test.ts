import { describe, expect, it } from 'vitest';
import { MAX_ZOOM, chatCommand, chatFeed, chatTargets, startsAsCommand, terminalScale } from './phone-model';
import { DEFAULT_PLAN_SETTINGS, type RunSummary } from './runs-model';
import type { OrchestrationMessage } from './wire/snapshot';

describe('phone model', () => {
  it('fits the PTY to the screen width and pinch-zooms from there up to the cap', () => {
    // A 1000px-wide terminal on a 400px screen.
    expect(terminalScale(400, 1000)).toBeCloseTo(0.4);
    expect(terminalScale(400, 1000, 2)).toBeCloseTo(0.8);
    // Never below fit-to-width, never above MAX_ZOOM.
    expect(terminalScale(400, 1000, 0.5)).toBeCloseTo(0.4);
    expect(terminalScale(400, 1000, 100)).toBeCloseTo(MAX_ZOOM);
    // A narrow PTY is never blown up to fill the width.
    expect(terminalScale(400, 300)).toBe(1);
  });

  it('spots lines Claude Code would run as a slash or shell command', () => {
    for (const line of ['/model', '  /config', '!rm -rf .', '\n/model opus']) expect(startsAsCommand(line)).toBe(true);
    for (const line of ['use /tmp', 'not !important', 'ship it']) expect(startsAsCommand(line)).toBe(false);
  });

  it('sends chat to a session agent only while one is live', () => {
    expect(chatCommand({ id: 'sess-1', recipient: null }, 'hello')).toBeNull();
    expect(chatCommand({ id: 'sess-1', recipient: 'agent-3' }, '  ')).toBeNull();
    expect(chatCommand({ id: 'sess-1', recipient: 'agent-3' }, 'Run the tests\nthen push')).toMatchObject({
      kind: 'message-send', run_id: 'sess-1', from: 'user', to: 'agent-3', subject: 'Run the tests', body: 'Run the tests\nthen push',
    });
  });

  const run = (id: string, root: string, extra: Partial<RunSummary> = {}): RunSummary => ({
    id, title: `Plan ${id}`, attention: 0, artifacts: 0, root, settings: DEFAULT_PLAN_SETTINGS, ...extra,
  });
  const role = (id: string, workspace_id: string, run_id: string | null) => ({ id, name: id === 'role:coordinator' ? 'Coordinator' : 'Check host', workspace_id, run_id });
  const msg = (id: string, run_id: string, from: string, to: string, body: string, at: number): OrchestrationMessage => ({
    id, run_id, from, to, message_type: 'message', subject: body, body, created_at: String(at),
  });

  it('lists each workspace\'s Coordinator first, keyed by its role run, and only for workspaces on the list', () => {
    const runs = [run('run-1', 'C:/code/battle', { workspaceName: 'Sambl' }), run('run-2', 'C:/code/booking'), run('run-3', 'C:/code/old', { archived: true })];
    const roles = [
      role('role:coordinator', 'root:c:/code/booking', 'role-coordinator-bk'),
      role('role:check-host', 'root:c:/code/battle', 'role-check-host-bt'),
      role('role:coordinator', 'root:c:/code/battle', 'role-coordinator-bt'),
      // Archived workspace, and a daemon that sent no run ID: not listed.
      role('role:coordinator', 'root:c:/code/old', 'role-coordinator-old'),
      role('role:coordinator', 'root:c:/code/nowhere', null),
    ];
    const targets = chatTargets(runs, [], [], roles);
    expect(targets.map((target) => [target.kind, target.id, target.recipient, target.workspace])).toEqual([
      ['role', 'role-coordinator-bt', 'role:coordinator', 'Sambl'],
      ['role', 'role-coordinator-bk', 'role:coordinator', 'booking'],
      ['plan', 'run-1', 'orchestrator', 'Sambl'],
      ['plan', 'run-2', 'orchestrator', 'booking'],
    ]);
    // No roles from an older daemon: plans and sessions as before.
    expect(chatTargets(runs, [], []).map((target) => target.kind)).toEqual(['plan', 'plan']);
  });

  it('feeds the Coordinator chat by its role run and sends to role:coordinator there', () => {
    const target = { id: 'role-coordinator-bt', recipient: 'role:coordinator' };
    const messages = [
      msg('m-1', 'role-coordinator-bt', 'user', 'role:coordinator', 'Release on Friday only', 1),
      msg('m-2', 'role-coordinator-bt', 'role:coordinator', 'user', 'Saved as a rule.', 2),
      msg('m-3', 'role-coordinator-bt', 'user', 'coordinator', 'And no deploys at night', 3),
      // The role's mail with plans, and another workspace's Coordinator: not this chat.
      msg('m-4', 'role-coordinator-bt', 'role:coordinator', 'run-1:orchestrator', 'Plan run-1 first', 4),
      msg('m-5', 'run-1', 'user', 'orchestrator', 'plan chat', 5),
      msg('m-6', 'role-coordinator-bk', 'role:coordinator', 'user', 'booking reply', 6),
    ];
    expect(chatFeed(messages, target).map((line) => [line.message.id, line.side])).toEqual([['m-1', 'user'], ['m-2', 'agent'], ['m-3', 'user']]);
    expect(chatCommand(target, 'What runs next?')).toMatchObject({
      kind: 'message-send', run_id: 'role-coordinator-bt', from: 'user', to: 'role:coordinator', body: 'What runs next?',
    });
  });
});
