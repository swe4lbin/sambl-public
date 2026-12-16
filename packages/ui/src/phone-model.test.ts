import { describe, expect, it } from 'vitest';
import {
  CHAT_SEEN_MAX, LONG_REPLY_CHARS, LONG_REPLY_LINES, MAX_ZOOM, chatCommand, chatFeed, chatUnread, chatWorking, chatTargets, conversationList, isLongReply,
  keyboardInset, latestReply, markChatSeen, pendingLine, previewText, replyStatus, senderLabel, startsAsCommand, stepMark, stepTime, terminalScale, unsettledPending,
  type ChatSeen, type ChatTarget, type PendingLine,
} from './phone-model';
import { AGENT_REPLY, deskMessages } from './plan-status';
import { DEFAULT_PLAN_SETTINGS, type RunSummary } from './runs-model';
import { stepHistory } from './step-view-model';
import type { OrchestrationMessage } from './wire/snapshot';

const message = (id: string, at: number, fields: Partial<OrchestrationMessage>): OrchestrationMessage => ({
  id, run_id: 'run-1', from: 'user', to: 'orchestrator', message_type: 'message', subject: '', body: id, created_at: String(at), ...fields,
});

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

  it('shows agent replies on the agent side of the chat, and keeps them out of desktop message lists', () => {
    const messages = [
      message('ask', 1, { body: 'Can we skip the reset step?' }),
      message('reply', 2, { from: 'agent-orch', to: 'user', message_type: AGENT_REPLY, body: 'Skipped it.', delivered_at: '2' }),
      message('worker-reply', 3, { from: 'agent-w', to: 'user', message_type: AGENT_REPLY, stage_id: 'a', attempt_id: 'att-a1' }),
      message('handoff', 4, { from: 'agent-w', to: 'orchestrator', message_type: 'question', stage_id: 'a', attempt_id: 'att-a1' }),
      message('other-plan', 5, { run_id: 'run-2', from: 'agent-x', to: 'user', message_type: AGENT_REPLY }),
    ];
    const feed = chatFeed(messages, { id: 'run-1', recipient: 'orchestrator' });
    expect(feed.map((line) => [line.message.id, line.side])).toEqual([['ask', 'user'], ['reply', 'agent'], ['worker-reply', 'agent']]);
    const session = chatFeed([message('s-reply', 1, { run_id: 'sess-1', from: 'agent-3', to: 'user', message_type: AGENT_REPLY })], { id: 'sess-1', recipient: 'agent-3' });
    expect(session.map((line) => line.side)).toEqual(['agent']);
    expect(deskMessages(messages).map((m) => m.id)).toEqual(['ask', 'handoff']);
    const attempt = { id: 'att-a1', run_id: 'run-1', stage_id: 'a', number: 1, status: 'running' } as Parameters<typeof stepHistory>[0][number];
    expect(stepHistory([attempt], messages, 'run-1', 'a').attempts[0].messages.map((m) => m.id)).toEqual(['handoff']);
  });
});

describe('phone chat as a messenger', () => {
  const plan = (id: string, title: string): ChatTarget => ({ id, title, kind: 'plan', recipient: 'orchestrator', workspace: 'shop' });
  const session = (id: string, recipient: string | null): ChatTarget => ({ id, title: id, kind: 'session', recipient, workspace: 'Sessions' });
  const reply = (id: string, run: string, at: number) => message(id, at, { run_id: run, from: 'orchestrator', to: 'user', message_type: AGENT_REPLY });

  it('lists conversations most recently active first, quiet ones after in their order, sessions without an agent only with lines', () => {
    const targets = [plan('run-1', 'Checkout'), plan('run-2', 'Search'), plan('run-3', 'Billing'), session('sess-1', 'agent-3'), session('sess-2', null), session('sess-3', null)];
    const messages = [
      reply('a', 'run-1', 1_000),
      message('b', 5_000, { run_id: 'run-2' }),
      message('c', 3_000, { run_id: 'sess-1', to: 'agent-3' }),
      message('d', 2_000, { run_id: 'sess-3', from: 'agent-9', to: 'user', message_type: AGENT_REPLY }),
      // Not part of any conversation: a worker writing to the orchestrator.
      message('e', 9_000, { run_id: 'run-3', from: 'agent-w', to: 'orchestrator' }),
    ];
    const list = conversationList(targets, messages, { baseline: 0, marks: {} });
    expect(list.map((row) => row.target.id)).toEqual(['run-2', 'sess-1', 'sess-3', 'run-1', 'run-3']);
    expect(list.find((row) => row.target.id === 'run-2')?.last?.message.id).toBe('b');
    expect(list.find((row) => row.target.id === 'run-3')?.last).toBeUndefined();
    expect(previewText(list[0].last)).toBe('You: b');
    expect(previewText(list[3].last)).toBe('a');
    const workers = new Set(['agent-w']);
    expect(senderLabel(list[3].last!, plan('run-1', 'Checkout'), workers)).toBe('Orchestrator');
    expect(senderLabel(chatFeed([message('w', 1, { from: 'agent-w', to: 'user' })], { id: 'run-1', recipient: 'orchestrator' })[0], plan('run-1', 'Checkout'), workers)).toBe('Worker');
    expect(senderLabel(list[0].last!, plan('run-2', 'Search'), workers)).toBe('You');
    expect(senderLabel(list[2].last!, session('sess-3', null), workers)).toBe('Agent');
  });

  it('keeps each workspace\'s Coordinator first, in its order, however quiet; its lines are signed with its name', () => {
    const coordinator = (id: string, workspace: string): ChatTarget => ({ id, title: 'Coordinator', kind: 'role', recipient: 'role:coordinator', workspace });
    const targets = [coordinator('role-coordinator-bt', 'Sambl'), coordinator('role-coordinator-bk', 'booking'), plan('run-1', 'Checkout')];
    const messages = [
      reply('a', 'run-1', 9_000),
      message('b', 2_000, { run_id: 'role-coordinator-bk', from: 'role:coordinator', to: 'user' }),
    ];
    const list = conversationList(targets, messages, { baseline: 0, marks: {} });
    expect(list.map((row) => row.target.id)).toEqual(['role-coordinator-bt', 'role-coordinator-bk', 'run-1']);
    expect(senderLabel(list[1].last!, targets[1], new Set())).toBe('Coordinator');
    // The pane's agent id writes its replies; only the daemon's own lines keep their sender.
    const [fromPane, fromDaemon] = chatFeed([
      message('c', 3_000, { run_id: 'role-coordinator-bk', from: 'agent-coord', to: 'user' }),
      message('d', 4_000, { run_id: 'role-coordinator-bk', from: 'daemon', to: 'user' }),
    ], targets[1]);
    expect(senderLabel(fromPane, targets[1], new Set())).toBe('Coordinator');
    expect(senderLabel(fromDaemon, targets[1], new Set())).toBe('daemon');
  });

  it('marks a conversation unread when the agent wrote after the user last read it', () => {
    const lines = chatFeed([message('ask', 1_000, {}), reply('r', 'run-1', 2_000)], { id: 'run-1', recipient: 'orchestrator' });
    // Never opened: unread when the reply is newer than the marks' start.
    expect(chatUnread(lines, { baseline: 1_500, marks: {} }, 'run-1')).toBe(true);
    expect(chatUnread(lines, { baseline: 3_000, marks: {} }, 'run-1')).toBe(false);
    let seen: ChatSeen = { baseline: 0, marks: {} };
    expect(chatUnread(lines, seen, 'run-1')).toBe(true);
    seen = markChatSeen(seen, 'run-1', 2_000);
    expect(chatUnread(lines, seen, 'run-1')).toBe(false);
    // The user's own lines never make it unread; marks never move back.
    expect(chatUnread(chatFeed([message('ask2', 9_000, {})], { id: 'run-1', recipient: 'orchestrator' }), seen, 'run-1')).toBe(false);
    expect(markChatSeen(seen, 'run-1', 1_000)).toBe(seen);
    const list = conversationList([plan('run-1', 'Checkout')], [reply('r2', 'run-1', 5_000)], seen);
    expect(list[0].unread).toBe(true);
  });

  it('keeps at most CHAT_SEEN_MAX read marks, dropping the oldest', () => {
    let seen: ChatSeen = { baseline: 0, marks: {} };
    for (let n = 0; n <= CHAT_SEEN_MAX; n += 1) seen = markChatSeen(seen, `run-${n}`, n + 1);
    expect(Object.keys(seen.marks)).toHaveLength(CHAT_SEEN_MAX);
    expect(seen.marks['run-0']).toBeUndefined();
  });

  it('shows a sent line until the daemon has its copy', () => {
    const target = { id: 'run-1', recipient: 'orchestrator' };
    const before = chatFeed([message('old', 1_000, { body: 'Ship it' })], target);
    // Sent twice, plus another line; an older line of the same text is not a copy.
    const pending: PendingLine[] = [pendingLine('p1', 'Ship it', before), pendingLine('p2', 'Ship it', before), pendingLine('p3', 'Later', before)];
    expect(pending[0].known).toEqual(['old']);
    expect(unsettledPending(before, pending).map((line) => line.id)).toEqual(['p1', 'p2', 'p3']);
    const after = chatFeed([message('old', 1_000, { body: 'Ship it' }), message('new', 10_500, { body: 'Ship it' })], target);
    expect(unsettledPending(after, pending).map((line) => line.id)).toEqual(['p2', 'p3']);
  });

  it('shows "working…" while the agent is in a turn', () => {
    // The user's line is the last and the turn has not ended (no waiting item).
    expect(chatWorking({ lastSide: 'user', pending: false, waiting: false, activity: 'Waiting' })).toBe(true);
    expect(chatWorking({ lastSide: 'user', pending: false, waiting: false, activity: 'Sleeping' })).toBe(true);
    // The agent's reply is the newest: done, even while its pane prints (an orchestrator runs its plan).
    expect(chatWorking({ lastSide: 'agent', pending: false, waiting: false, activity: 'Working' })).toBe(false);
    expect(chatWorking({ lastSide: undefined, pending: false, waiting: false, activity: 'Working' })).toBe(false);
    // The daemon's waiting state ends it, unless a line is just going out.
    expect(chatWorking({ lastSide: 'user', pending: false, waiting: true, activity: 'Working' })).toBe(false);
    expect(chatWorking({ lastSide: 'user', pending: true, waiting: true, activity: 'Waiting' })).toBe(true);
    // No agent, or a stopped one: nothing works.
    expect(chatWorking({ lastSide: 'user', pending: true, waiting: false, activity: undefined })).toBe(false);
    expect(chatWorking({ lastSide: 'user', pending: false, waiting: false, activity: 'Stopped' })).toBe(false);
  });

  it('folds long replies and measures the on-screen keyboard', () => {
    expect(isLongReply('short')).toBe(false);
    expect(isLongReply('x'.repeat(LONG_REPLY_CHARS + 1))).toBe(true);
    expect(isLongReply(Array.from({ length: LONG_REPLY_LINES + 1 }, () => 'a').join('\n'))).toBe(true);
    expect(keyboardInset(844, null)).toBe(0);
    expect(keyboardInset(844, { height: 844, offsetTop: 0 })).toBe(0);
    // Safari's bars change the height a little: not a keyboard.
    expect(keyboardInset(844, { height: 790, offsetTop: 0 })).toBe(0);
    expect(keyboardInset(844, { height: 508, offsetTop: 0 })).toBe(336);
    expect(keyboardInset(844, { height: 508, offsetTop: 120 })).toBe(216);
  });
});

describe('latestReply', () => {
  const reply = (id: string, at: number, from: string, body: string) => message(id, at, { from, to: 'user', message_type: AGENT_REPLY, subject: body.slice(0, 20), body });

  it('is the newest turn-end reply of the agent, whole, with its time; other agents and other messages do not count', () => {
    const messages = [
      reply('r-1', 1_000, 'agent-o', 'The survey is done.'),
      reply('r-2', 3_000, 'agent-o', '**Step 2** is half done.\n\n- tests next'),
      reply('r-3', 4_000, 'agent-w', 'A worker reply'),
      message('m-1', 5_000, { from: 'agent-o', to: 'orchestrator', body: 'not to the user' }),
      message('m-2', 6_000, { from: 'agent-o', to: 'user', message_type: 'message', body: 'a plain message' }),
    ];
    expect(latestReply({ agentId: 'agent-o', paneId: 'pane-o', messages, attention: [] })).toEqual({ text: '**Step 2** is half done.\n\n- tests next', at: 3_000, waiting: undefined });
  });

  it('carries the open waiting item of its pane: a question, or a plain reply', () => {
    const messages = [reply('r-1', 1_000, 'agent-o', 'Shall I go on?')];
    const waiting = (tone?: 'question' | 'replied') => [{ kind: 'waiting', label: 'Shall I go on?', paneId: 'pane-o', waiting: tone }];
    expect(latestReply({ agentId: 'agent-o', paneId: 'pane-o', messages, attention: waiting('question') })?.waiting).toBe('question');
    expect(latestReply({ agentId: 'agent-o', paneId: 'pane-o', messages, attention: waiting('replied') })?.waiting).toBe('replied');
    // Another pane's waiting item is not this agent's.
    expect(latestReply({ agentId: 'agent-o', paneId: 'pane-x', messages, attention: waiting('question') })?.waiting).toBeUndefined();
  });

  it('falls back to the waiting text without a journaled reply, and is null before the agent said anything', () => {
    const attention = [{ kind: 'waiting', label: 'TL;DR: fixed the flaky test', agentId: 'agent-s', waiting: 'replied' as const }];
    expect(latestReply({ agentId: 'agent-s', paneId: 'pane-s', messages: [], attention })).toEqual({ text: 'TL;DR: fixed the flaky test', waiting: 'replied' });
    expect(latestReply({ agentId: 'agent-s', paneId: 'pane-s', messages: [], attention: [{ kind: 'question', label: 'not waiting', agentId: 'agent-s' }] })).toBeNull();
  });

  it('says what the turn asked first, else what the agent does now', () => {
    expect(replyStatus({ waiting: 'question' }, 'Working')).toBe('Waits on you');
    expect(replyStatus({ waiting: 'replied' }, 'Waiting')).toBe('Replied');
    expect(replyStatus({}, 'Working')).toBe('Working');
    expect(replyStatus({}, 'Sleeping')).toBe('Sleeping');
    expect(replyStatus({}, undefined)).toBe('Idle');
  });
});

describe('plan screen steps', () => {
  it('gives each step a v6 mark: proposed and asking steps need you, the rest by status', () => {
    expect(stepMark({ status: 'queued', accepted: false }, false)).toBe('need');
    expect(stepMark({ status: 'running', accepted: true }, true)).toBe('need');
    expect(stepMark({ status: 'running', accepted: true }, false)).toBe('running');
    expect(stepMark({ status: 'failed', accepted: true }, true)).toBe('failed');
    expect(stepMark({ status: 'blocked', accepted: true }, false)).toBe('blocked');
    expect(stepMark({ status: 'done', accepted: true }, false)).toBe('done');
    expect(stepMark({ status: 'skipped', accepted: true }, false)).toBe('skipped');
    expect(stepMark({ status: 'queued', accepted: true }, false)).toBe('queued');
  });

  it('times a step from its newest attempt: running for, or ended ago', () => {
    const now = 100 * 3_600_000;
    const attempts = [
      { stage_id: 's-1', started_at: String(now - 120 * 60_000), finished_at: String(now - 90 * 60_000) },
      { stage_id: 's-1', started_at: String(now - 30 * 60_000), finished_at: String(now - 3 * 60_000) },
      { stage_id: 's-2', started_at: String(now - 17 * 60_000), finished_at: null },
      { stage_id: 's-3', started_at: String(now - 26 * 3_600_000), finished_at: null },
    ];
    expect(stepTime(attempts, 's-1', now)).toBe('3m ago');
    expect(stepTime(attempts, 's-2', now)).toBe('17m');
    expect(stepTime(attempts, 's-3', now)).toBe('1d');
    expect(stepTime(attempts, 's-4', now)).toBe('');
  });
});
