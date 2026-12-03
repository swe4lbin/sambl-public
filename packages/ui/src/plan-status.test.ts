import { describe, expect, test } from 'vitest';
import { INTERRUPTED_LABEL, PLAN_STATUS_LABEL, groupBreakdown, groupStatus, hasRunningStep, needsYouCount, needsYouItems, needsYouLabel, openQuestions, orchestratorStateLabel, pausedNotice, planStatus, questionAttemptId, stageInterrupted, stagesForRun, stoppableWorkers, waitLabel, waitReason, type NeedAttempt, type NeedMessage } from './plan-status';
import type { Stage } from './pipeline-model';
import type { Brief } from './briefs-model';

const step = (status: Stage['status'], accepted = true, parallelGroup?: string) => ({ status, accepted, parallelGroup });

describe('planStatus', () => {
  test('an empty plan is ready with no steps', () => {
    expect(planStatus([])).toEqual({ status: 'ready', done: 0, total: 0, percent: 0, running: 0, needsApproval: 0, failed: 0, blocked: 0, paused: false, waiting: false });
  });

  test('a proposed-only plan needs approval and has no approved steps', () => {
    expect(planStatus([step('queued', false), step('queued', false)])).toMatchObject({
      status: 'needs-approval', done: 0, total: 0, percent: 0, needsApproval: 2,
    });
  });

  test('approved steps that are all queued are ready', () => {
    expect(planStatus([step('queued'), step('queued')])).toMatchObject({ status: 'ready', done: 0, total: 2 });
  });

  test('a running step makes the plan running', () => {
    expect(planStatus([step('done'), step('running'), step('queued')])).toMatchObject({
      status: 'running', done: 1, total: 3, percent: 33, running: 1,
    });
  });

  test('parallel running steps are all counted', () => {
    const stages = [step('done'), step('running', true, 'g'), step('running', true, 'g'), step('running', true, 'g'), step('queued')];
    expect(planStatus(stages)).toMatchObject({ status: 'running', done: 1, total: 5, percent: 20, running: 3 });
  });

  test('every approved step done (skipped counts) is done', () => {
    expect(planStatus([step('done'), step('skipped')])).toMatchObject({ status: 'done', done: 2, total: 2, percent: 100 });
  });

  test('a blocked step blocks the plan', () => {
    expect(planStatus([step('done'), step('blocked'), step('running')])).toMatchObject({ status: 'blocked', blocked: 1, running: 1 });
  });

  test('a failed step fails the plan, ahead of blocked, approval and running', () => {
    expect(planStatus([step('failed'), step('blocked'), step('running'), step('queued', false)])).toMatchObject({
      status: 'failed', failed: 1, blocked: 1, running: 1, needsApproval: 1, total: 3,
    });
  });

  test('pending approval outranks running and done', () => {
    expect(planStatus([step('running'), step('queued', false)])).toMatchObject({ status: 'needs-approval', running: 1, needsApproval: 1 });
    expect(planStatus([step('done'), step('queued', false)])).toMatchObject({ status: 'needs-approval', done: 1, total: 1 });
  });

  test('progress counts steps, never work items', () => {
    const stages: Stage[] = [
      { id: 'a', kind: 'k', title: 'a', spec: '', status: 'done', done: 5, total: 5, owner: '', accepted: true },
      { id: 'b', kind: 'k', title: 'b', spec: '', status: 'running', done: 2, total: 6, owner: '', accepted: true },
      { id: 'c', kind: 'k', title: 'c', spec: '', status: 'queued', done: 0, total: 4, owner: '', accepted: true },
    ];
    expect(planStatus(stages)).toMatchObject({ done: 1, total: 3 });
  });
});

describe('stagesForRun', () => {
  test('the selected plan reads its live list; others read the snapshot', () => {
    const live = [step('running')];
    const snapshot = [step('queued')];
    const other = [step('done')];
    const state = { runId: 'a', stages: live, runStages: { a: snapshot, b: other } };
    expect(stagesForRun(state, 'a')).toBe(live);
    expect(stagesForRun(state, 'b')).toBe(other);
    expect(stagesForRun(state, 'missing')).toEqual([]);
    expect(stagesForRun(state, 'missing')).toBe(stagesForRun(state, 'also-missing'));
  });
});

describe('needsYouCount', () => {
  test('pending approvals count toward "needs you", with the plan\'s own attention items', () => {
    const stages = [step('done'), { ...step('queued'), accepted: false }];
    const attention = [{ runId: 'a' }, { runId: 'b' }, {}];
    expect(needsYouCount(stages, attention, 'a')).toBe(2);
    expect(needsYouCount(stages, [], 'a')).toBe(1);
    expect(needsYouCount([step('running')], attention, 'c')).toBe(0);
  });

  test('labels agree in number', () => {
    expect([0, 1, 2].map(needsYouLabel)).toEqual(['0 need you', '1 needs you', '2 need you']);
  });
});

describe('needs you: blocked steps and de-duplication', () => {
  const T0 = Date.parse('2026-09-26T12:00:00Z');
  const ms = (offset: number) => String(T0 + offset);
  const named = (id: string, status: Stage['status'], accepted = true) => ({ id, title: `Step ${id}`, status, accepted });
  const attempt = (id: string, stageId: string, extra: Partial<NeedAttempt> = {}): NeedAttempt => ({ id, run_id: 'a', stage_id: stageId, status: 'running', agent_id: `agent-${id}`, ...extra });
  const question = (id: string, attemptId: string, extra: Partial<NeedMessage> = {}): NeedMessage => ({
    id, run_id: 'a', from: `agent-${attemptId}`, to: 'orchestrator', message_type: 'question', subject: 'Worker question', body: 'Which schema?', created_at: ms(0), attempt_id: attemptId, ...extra,
  });

  test('blocked and failed steps count toward "needs you" with proposed steps', () => {
    const stages = [named('s1', 'blocked'), named('s2', 'failed'), named('s3', 'queued', false), named('s4', 'running'), named('s5', 'done')];
    expect(needsYouCount(stages, [], 'a')).toBe(3);
    expect(needsYouItems(stages, [], 'a').map((item) => [item.kind, item.stageId])).toEqual([['blocked', 's1'], ['failed', 's2'], ['approval', 's3']]);
  });

  test('a worker question about a blocked step counts once, and the question wins', () => {
    const stages = [named('s1', 'blocked')];
    const context = { attempts: [attempt('t1', 's1')], messages: [question('q1', 't1', { stage_id: 's1' })] };
    expect(needsYouCount(stages, [], 'a', context)).toBe(1);
    expect(needsYouItems(stages, [], 'a', context)[0]).toMatchObject({ kind: 'question', stageId: 's1', title: 'Step s1', detail: 'Which schema?', from: 'agent-t1', messageId: 'q1' });
    // Without a stage id on the message, the attempt names the step.
    expect(needsYouCount(stages, [], 'a', { ...context, messages: [question('q2', 't1')] })).toBe(1);
  });

  test("an attention item naming the step's worker counts once with the blocked step", () => {
    const stages = [named('s1', 'blocked')];
    const attention = [{ id: 'lease-x', label: 'agent-t1 wants src/lib.rs, held by agent-t9', runId: 'a' }, { id: 'merge-y', label: 'merged y into main', runId: 'a' }];
    const items = needsYouItems(stages, attention, 'a', { attempts: [attempt('t1', 's1')] });
    expect(items.map((item) => [item.kind, item.stageId])).toEqual([['attention', 's1'], ['attention', undefined]]);
  });

  // Daemon lease labels read "<requester> wants <path>, held by <holder>" and agent ids are sequential ("agent-1", "agent-12").
  test('an attention item names its worker by the whole agent id, not a prefix of another', () => {
    const stages = [named('s1', 'blocked'), named('s12', 'running')];
    const attention = [{ id: 'lease-a', label: 'agent-12 wants src/a.rs, held by agent-5', runId: 'a' }];
    const context = { attempts: [attempt('1', 's1'), attempt('12', 's12')] };
    expect(needsYouItems(stages, attention, 'a', context).map((item) => [item.kind, item.stageId])).toEqual([['attention', 's12'], ['blocked', 's1']]);
    expect(needsYouCount(stages, attention, 'a', context)).toBe(2);
  });

  test('a lease attention item belongs to the worker that wants the file, not the one holding it', () => {
    const holder = needsYouItems(
      [named('s5', 'blocked'), named('s3', 'running')],
      [{ id: 'lease-b', label: 'agent-3 wants src/lib.rs, held by agent-5', runId: 'a' }],
      'a',
      { attempts: [attempt('5', 's5'), attempt('3', 's3')] },
    );
    expect(holder.map((item) => [item.kind, item.stageId])).toEqual([['attention', 's3'], ['blocked', 's5']]);
  });

  test('an attention item and a worker question about the same step count once, and the attention item wins', () => {
    const stages = [named('s1', 'blocked')];
    const attention = [{ id: 'lease-x', label: 'agent-t1 wants src/lib.rs, held by agent-t9', runId: 'a' }];
    const context = { attempts: [attempt('t1', 's1')], messages: [question('q1', 't1', { stage_id: 's1' })] };
    expect(needsYouCount(stages, attention, 'a', context)).toBe(1);
    expect(needsYouItems(stages, attention, 'a', context)).toEqual([
      { key: 'stage:a:s1', kind: 'attention', runId: 'a', stageId: 's1', title: 'agent-t1 wants src/lib.rs, held by agent-t9', attentionId: 'lease-x' },
    ]);
  });

  test('two open questions about different steps, and a question on a step with no item of its own, each count', () => {
    const stages = [named('s1', 'running'), named('s2', 'running')];
    const context = {
      attempts: [attempt('t1', 's1'), attempt('t2', 's2')],
      messages: [question('q1', 't1', { stage_id: 's1' }), question('q2', 't2', { stage_id: 's2', body: 'Keep the column?' })],
    };
    expect(needsYouItems(stages, [], 'a', context).map((item) => [item.kind, item.stageId, item.detail]))
      .toEqual([['question', 's1', 'Which schema?'], ['question', 's2', 'Keep the column?']]);
  });

  test('blocked and failed steps carry the first line of their attempt\'s reason and its time; proposed steps carry neither', () => {
    const stages = [named('s1', 'blocked'), named('s2', 'failed'), named('s3', 'queued', false)];
    const attempts = [
      attempt('b1', 's1', { status: 'created', exit_reason: 'checkout held by agent-2\nmore', heartbeat_at: ms(90_000) }),
      attempt('f-old', 's2', { status: 'failed', exit_reason: 'old failure', finished_at: ms(1_000) }),
      attempt('f-other', 's2', { run_id: 'b', status: 'failed', exit_reason: 'other plan', finished_at: ms(9_000) }),
      attempt('f-new', 's2', { status: 'failed', exit_reason: 'tests timed out', finished_at: ms(5_000) }),
    ];
    const items = needsYouItems(stages, [], 'a', { attempts });
    expect(items.map((item) => [item.kind, item.title, item.detail, item.at])).toEqual([
      ['blocked', 'Step s1', 'checkout held by agent-2', T0 + 90_000],
      ['failed', 'Step s2', 'tests timed out', T0 + 5_000],
      ['approval', 'Step s3', undefined, undefined],
    ]);
  });

  test('a step without an id or title still counts, keyed and named by its position', () => {
    const items = needsYouItems([{ status: 'done', accepted: true }, { status: 'failed', accepted: true }], [], 'a');
    expect(items).toEqual([{ key: 'stage:a:1', kind: 'failed', runId: 'a', stageId: undefined, title: 'Step 2', detail: undefined, at: undefined }]);
  });

  test("only the plan's own items count", () => {
    const attention = [{ id: 'x', label: 'x', runId: 'b' }, { id: 'g', label: 'global' }];
    expect(needsYouCount([named('s1', 'running')], attention, 'a', { attempts: [attempt('t1', 's1', { run_id: 'b' })], messages: [question('q', 't1', { run_id: 'b' })] })).toBe(0);
  });
});

describe("needs you: worker questions from the daemon's question attention items", () => {
  const T0 = Date.parse('2026-09-26T12:00:00Z');
  const ms = (offset: number) => String(T0 + offset);
  const named = (id: string, status: Stage['status'], accepted = true) => ({ id, title: `Step ${id}`, status, accepted });
  const attempt = (id: string, stageId: string, extra: Partial<NeedAttempt> = {}): NeedAttempt => ({ id, run_id: 'a', stage_id: stageId, status: 'running', agent_id: `agent-${id}`, ...extra });
  // As the store keeps attention items: id, label, run.
  const asked = (attemptId: string, label = 'Which schema?', runId = 'a') => ({ id: `question-${attemptId}`, label, runId });
  // A question the daemon tracks carries the id of its attention item.
  const tracked = (id: string, attemptId: string, extra: Partial<NeedMessage> = {}): NeedMessage => ({
    id, run_id: 'a', from: `agent-${attemptId}`, to: 'orchestrator', message_type: 'question', subject: 'Worker question', body: 'Which schema?',
    created_at: ms(0), attempt_id: attemptId, attention_id: `question-${attemptId}`, ...extra,
  });
  const legacy = (id: string, attemptId: string, extra: Partial<NeedMessage> = {}): NeedMessage => ({ ...tracked(id, attemptId, extra), attention_id: undefined, ...extra });

  test('recognises question attention items by their id', () => {
    expect(questionAttemptId({ id: 'question-attempt-7' })).toBe('attempt-7');
    expect([{ id: 'lease-src/a.rs' }, { id: 'merge-x' }, { id: 'question-' }, {}].map(questionAttemptId)).toEqual([undefined, undefined, undefined, undefined]);
  });

  test('an open question attention item needs you, named by its step, with who asked and when', () => {
    const stages = [named('s1', 'running'), named('s2', 'running')];
    const context = { attempts: [attempt('t1', 's1')], messages: [tracked('q1', 't1', { created_at: ms(5_000) })] };
    const items = needsYouItems(stages, [asked('t1', 'Keep the old endpoint?\nMore detail')], 'a', context);
    expect(items).toEqual([{
      key: 'stage:a:s1', kind: 'question', runId: 'a', stageId: 's1', title: 'Step s1', detail: 'Keep the old endpoint?',
      from: 'agent-t1', at: T0 + 5_000, messageId: 'q1', attentionId: 'question-t1',
    }]);
    expect(needsYouCount(stages, [asked('t1')], 'a', context)).toBe(1);
  });

  test('a question answered in the terminal stops needing you once the daemon clears its item', () => {
    // No reply message was sent, so the message heuristic alone would keep it open.
    const stages = [named('s1', 'running')];
    const context = { attempts: [attempt('t1', 's1')], messages: [tracked('q1', 't1')] };
    expect(needsYouCount(stages, [asked('t1')], 'a', context)).toBe(1);
    expect(needsYouCount(stages, [], 'a', context)).toBe(0);
    expect(openQuestions(context.messages, context.attempts)).toEqual([]);
  });

  test('older daemons send no question items: questions fall back to the message heuristic', () => {
    const stages = [named('s1', 'running'), named('s2', 'running')];
    const attempts = [attempt('t1', 's1'), attempt('t2', 's2')];
    const messages = [legacy('q1', 't1', { stage_id: 's1' }), legacy('q2', 't2', { created_at: ms(1_000) })];
    expect(needsYouItems(stages, [], 'a', { attempts, messages }).map((item) => [item.kind, item.stageId, item.messageId, item.attentionId]))
      .toEqual([['question', 's1', 'q1', undefined], ['question', 's2', 'q2', undefined]]);
    // A reply message still answers a legacy question.
    const reply: NeedMessage = { ...legacy('r', 't2'), from: 'orchestrator', to: 'agent-t2', message_type: 'message', created_at: ms(2_000) };
    expect(needsYouCount(stages, [], 'a', { attempts, messages: [...messages, reply] })).toBe(1);
  });

  test('a tracked question and a legacy one about the same blocked step count once, as the question item', () => {
    const stages = [named('s1', 'blocked')];
    const context = { attempts: [attempt('t0', 's1', { status: 'running' }), attempt('t1', 's1')], messages: [legacy('old', 't0', { stage_id: 's1' }), tracked('q1', 't1')] };
    const items = needsYouItems(stages, [asked('t1', 'Newer question')], 'a', context);
    expect(items.map((item) => [item.kind, item.stageId, item.detail, item.attentionId])).toEqual([['question', 's1', 'Newer question', 'question-t1']]);
  });

  test("a lease item about the step still wins over its question, and a question naming a worker is not that worker's attention item", () => {
    const stages = [named('s1', 'running'), named('s2', 'running')];
    const context = { attempts: [attempt('t1', 's1'), attempt('t2', 's2')] };
    const attention = [{ id: 'lease-x', label: 'agent-t1 wants src/lib.rs, held by agent-t9', runId: 'a' }, asked('t1'), asked('t2', 'Should agent-t1 go first?')];
    expect(needsYouItems(stages, attention, 'a', context).map((item) => [item.kind, item.stageId])).toEqual([['attention', 's1'], ['question', 's2']]);
  });

  test("a question item without its attempt or message still counts; other plans' items do not", () => {
    const items = needsYouItems([], [asked('gone', 'Anyone there?'), asked('t9', 'Elsewhere', 'b')], 'a', {});
    expect(items).toEqual([{ key: 'question:question-gone', kind: 'question', runId: 'a', stageId: undefined, title: 'Worker question', detail: 'Anyone there?', from: undefined, at: undefined, messageId: undefined, attentionId: 'question-gone' }]);
  });
});

describe('openQuestions', () => {
  const T0 = Date.parse('2026-09-26T12:00:00Z');
  const ms = (offset: number) => String(T0 + offset);
  const attempts: NeedAttempt[] = [
    { id: 'live', run_id: 'a', stage_id: 's1', status: 'running' },
    { id: 'new', run_id: 'a', stage_id: 's2', status: 'created' },
    { id: 'over', run_id: 'a', stage_id: 's3', status: 'succeeded' },
  ];
  const msg = (id: string, extra: Partial<NeedMessage>): NeedMessage => ({
    id, run_id: 'a', from: 'orchestrator', to: 'orchestrator', message_type: 'message', subject: '', body: 'text', created_at: ms(0), ...extra,
  });

  test('a question is open while its attempt is created or running and nobody has written to the worker since', () => {
    const messages = [
      msg('q-live', { from: 'w-live', message_type: 'question', attempt_id: 'live', created_at: ms(1_000) }),
      msg('q-new', { from: 'w-new', message_type: 'question', attempt_id: 'new', created_at: ms(1_000) }),
      msg('q-over', { from: 'w-over', message_type: 'question', attempt_id: 'over', created_at: ms(1_000) }),
      msg('q-none', { from: 'w-none', message_type: 'question', created_at: ms(1_000) }),
    ];
    expect(openQuestions(messages, attempts).map((item) => item.id)).toEqual(['q-live', 'q-new']);
  });

  test('a later message to the worker answers it; an earlier one does not', () => {
    const q = msg('q', { from: 'w-live', message_type: 'question', attempt_id: 'live', created_at: ms(5_000) });
    expect(openQuestions([msg('before', { to: 'w-live', created_at: ms(1_000) }), q], attempts).map((item) => item.id)).toEqual(['q']);
    expect(openQuestions([q, msg('reply', { to: 'w-live', created_at: ms(9_000) })], attempts)).toEqual([]);
    expect(openQuestions([q, msg('other', { to: 'someone-else', created_at: ms(9_000) })], attempts).map((item) => item.id)).toEqual(['q']);
  });

  test('keeps only the newest open question per attempt', () => {
    const first = msg('first', { from: 'w', message_type: 'question', attempt_id: 'live', created_at: ms(1_000) });
    const second = msg('second', { from: 'w', message_type: 'question', attempt_id: 'live', created_at: ms(2_000) });
    expect(openQuestions([second, first], attempts).map((item) => item.id)).toEqual(['second']);
  });
});

describe('hasRunningStep', () => {
  test('"N running" counts a plan with any running step, even when another step failed', () => {
    const plans = [
      planStatus([step('failed'), step('running')]),
      planStatus([step('blocked'), step('running')]),
      planStatus([step('running'), step('queued', false)]),
      planStatus([step('failed'), step('queued')]),
      planStatus([step('done')]),
    ];
    expect(plans.map((plan) => plan.status)).toEqual(['failed', 'blocked', 'needs-approval', 'failed', 'done']);
    expect(plans.filter(hasRunningStep)).toHaveLength(3);
  });
});

describe('orchestratorStateLabel', () => {
  test('demo reads "Not live" instead of repeating the demo badge', () => {
    const base = { spawnError: false, live: false, demo: false, pending: false };
    expect(orchestratorStateLabel({ ...base, demo: true })).toBe('Not live');
    expect(orchestratorStateLabel({ ...base, live: true })).toBe('Active');
    expect(orchestratorStateLabel({ ...base, spawnError: true, live: true })).toBe('Failed');
    expect(orchestratorStateLabel({ ...base, pending: true })).toBe('Starting');
    expect(orchestratorStateLabel(base)).toBe('Unavailable');
  });
});

describe('paused plans', () => {
  const T0 = Date.parse('2026-09-26T12:00:00Z');
  const ms = (offset: number) => String(T0 + offset);
  const named = (id: string, status: Stage['status'], accepted = true) => ({ id, title: `Step ${id}`, status, accepted });
  const attempt = (id: string, stageId: string, extra: Partial<NeedAttempt> = {}): NeedAttempt => ({ id, run_id: 'a', stage_id: stageId, status: 'running', agent_id: `agent-${id}`, ...extra });

  test('paused wins over running, ready and done', () => {
    expect(planStatus([step('running'), step('queued')], { paused: true })).toMatchObject({ status: 'paused', paused: true, running: 1 });
    expect(planStatus([step('queued')], { paused: true }).status).toBe('paused');
    expect(planStatus([step('done')], { paused: true }).status).toBe('paused');
    expect(planStatus([], { paused: true }).status).toBe('paused');
    expect(planStatus([step('running')], { paused: false }).status).toBe('running');
    expect(PLAN_STATUS_LABEL.paused).toBe('Paused');
  });

  test('failed, blocked and needs approval still show on a paused plan', () => {
    expect(planStatus([step('failed'), step('running')], { paused: true })).toMatchObject({ status: 'failed', paused: true });
    expect(planStatus([step('blocked')], { paused: true }).status).toBe('blocked');
    expect(planStatus([step('queued', false)], { paused: true }).status).toBe('needs-approval');
    const stages = [named('s1', 'failed'), named('s2', 'queued', false)];
    expect(needsYouItems(stages, [], 'a').map((item) => item.kind)).toEqual(['failed', 'approval']);
  });

  test('paused plans do not count in "N running"', () => {
    const plans = [
      planStatus([step('running')]),
      planStatus([step('running')], { paused: true }),
      planStatus([step('failed'), step('running')], { paused: true }),
    ];
    expect(plans.filter(hasRunningStep)).toHaveLength(1);
  });

  test('cancelled attempts never count as failed or needs you', () => {
    // A pause stopped s1's worker: the step went back to queued.
    const stages = [named('s1', 'queued'), named('s2', 'done')];
    const attempts = [attempt('t1', 's1', { status: 'cancelled', exit_reason: 'plan paused', finished_at: ms(5) })];
    expect(planStatus(stages).failed).toBe(0);
    expect(needsYouCount(stages, [], 'a', { attempts })).toBe(0);
    // A question from the cancelled attempt is no longer open.
    const messages: NeedMessage[] = [{ id: 'q1', run_id: 'a', from: 'agent-t1', to: 'orchestrator', message_type: 'question', subject: 'Q', body: 'Which?', created_at: ms(1), attempt_id: 't1' }];
    expect(needsYouCount(stages, [], 'a', { attempts, messages })).toBe(0);
    // A later failure reads its own reason, never the cancelled attempt's.
    const failedStages = [named('s1', 'failed')];
    const withFailure = [attempt('t0', 's1', { status: 'failed', exit_reason: 'tests failed', finished_at: ms(1) }), ...attempts];
    expect(needsYouItems(failedStages, [], 'a', { attempts: withFailure })[0]).toMatchObject({ kind: 'failed', detail: 'tests failed' });
  });

  test('a queued step whose last attempt was cancelled reads "Interrupted, will resume"', () => {
    const cancelled = [attempt('t0', 's1', { status: 'failed' }), attempt('t1', 's1', { status: 'cancelled' })];
    expect(stageInterrupted({ id: 's1', status: 'queued' }, cancelled)).toBe(true);
    expect(INTERRUPTED_LABEL).toBe('Interrupted, will resume');
    // Running again, or last attempt not cancelled: not interrupted.
    expect(stageInterrupted({ id: 's1', status: 'running' }, cancelled)).toBe(false);
    expect(stageInterrupted({ id: 's1', status: 'queued' }, [...cancelled, attempt('t2', 's1', { status: 'failed' })])).toBe(false);
    expect(stageInterrupted({ id: 's1', status: 'queued' }, [])).toBe(false);
  });

  test('stoppable workers and the paused notice', () => {
    const attempts = [
      attempt('t1', 's1'),
      attempt('t2', 's2', { status: 'created' }),
      attempt('t3', 's3', { status: 'created', agent_id: null }),
      attempt('t4', 's4', { status: 'succeeded' }),
      attempt('t5', 's5', { run_id: 'b' }),
    ];
    expect(stoppableWorkers(attempts, 'a')).toBe(2);
    expect(pausedNotice({ pausedAt: ms(10) }, attempts, 'a')).toBe('Paused. Running steps finish, nothing new starts.');
    const stopped = [...attempts, attempt('t6', 's6', { status: 'cancelled', finished_at: ms(11) })];
    expect(pausedNotice({ pausedAt: ms(10) }, stopped, 'a')).toBe('Paused, workers stopped.');
    // A cancellation from an earlier pause does not count for this one.
    expect(pausedNotice({ pausedAt: ms(20) }, stopped, 'a')).toBe('Paused. Running steps finish, nothing new starts.');
  });
});

describe('subplans', () => {
  const plan = (id: string, title: string, extra: Record<string, unknown> = {}) => ({ id, title, ...extra });
  const runs = [plan('run-11', 'A'), plan('run-12', 'B'), plan('run-13', 'C')];

  test('an unreleased wait reads waiting until the plan is finished', () => {
    expect(planStatus([step('queued'), step('queued')], { waiting: true }).status).toBe('waiting');
    expect(planStatus([], { waiting: true }).status).toBe('waiting');
    expect(planStatus([step('done')], { waiting: true }).status).toBe('done');
    // More urgent states still win.
    expect(planStatus([step('queued', false)], { waiting: true }).status).toBe('needs-approval');
    expect(planStatus([step('queued')], { waiting: true, paused: true }).status).toBe('paused');
    expect(PLAN_STATUS_LABEL.waiting).toBe('Waiting');
  });

  test('group progress is step-weighted over the parent and its subplans', () => {
    const own = planStatus([]);
    const a = planStatus([step('done'), step('done'), step('running')]);
    const b = planStatus([step('queued'), step('queued'), step('queued'), step('queued')], { waiting: true });
    const c = planStatus([step('queued'), step('queued'), step('queued'), step('queued')]);
    const group = groupStatus(own, [a, b, c]);
    expect(group).toMatchObject({ status: 'running', done: 2, total: 11, percent: 18, children: 3, waiting: true });
    expect(group.childStatuses).toEqual({ running: 1, waiting: 1, ready: 1 });
    expect(groupBreakdown(group)).toBe('3 subplans · 1 running · 1 waiting · 1 ready');
  });

  test('group status precedence: failed, then paused only when every unfinished member is paused, then waiting, then done', () => {
    const done = planStatus([step('done')]);
    const failed = planStatus([step('failed')]);
    const waiting = planStatus([step('queued')], { waiting: true });
    const paused = planStatus([step('queued')], { paused: true });
    expect(groupStatus(planStatus([]), [waiting, failed]).status).toBe('failed');
    expect(groupStatus(planStatus([]), [paused, done]).status).toBe('paused');
    expect(groupStatus(planStatus([]), [paused, planStatus([step('queued')])]).status).toBe('ready');
    expect(groupStatus(planStatus([]), [waiting, done]).status).toBe('waiting');
    expect(groupStatus(planStatus([]), [done, done]).status).toBe('done');
    expect(groupStatus(planStatus([]), [done, planStatus([])]).status).toBe('done');
    expect(groupStatus(planStatus([]), [planStatus([]), planStatus([])]).status).toBe('ready');
  });

  test('wait labels name the siblings still waited for', () => {
    expect(waitLabel({ waits: [{ run_id: 'run-11' }] }, runs)).toBe('Waiting for A');
    expect(waitLabel({ waits: [{ run_id: 'run-11' }, { run_id: 'run-13', until: 'landed' }] }, runs)).toBe('Waiting for A and C');
    expect(waitReason({ waits: [{ run_id: 'run-11' }, { run_id: 'run-13', until: 'landed' }] }, runs)).toBe('Its steps start when "A" finishes and "C" lands.');
    expect(waitLabel({ waits: [{ run_id: 'run-11', released_at: '1' }] }, runs)).toBeNull();
    expect(waitLabel({ waits: [{ run_id: 'run-99' }] }, runs)).toBe('Waiting for run-99');
    expect(waitLabel({}, runs)).toBeNull();
  });
});

describe('needs you: waiting agents', () => {
  test('the detail is the TL;DR whole, or the end of a long excerpt with its question', () => {
    const waiting = (label: string) => needsYouItems([], [{ id: 'waiting-agent-1', kind: 'waiting', waiting: 'question', runId: 'run-1', agentId: 'agent-1', label }], 'run-1')[0].detail;
    expect(waiting('TL;DR summary: parser done.\nShould I start the tests step?')).toBe('TL;DR summary: parser done. Should I start the tests step?');
    const long = '…' + 'The parser now reads CRLF files and the fixtures cover both endings. '.repeat(8) + '\n\nShould I also migrate the old tests?';
    const detail = waiting(long)!;
    expect(detail.startsWith('…')).toBe(true);
    expect(detail.endsWith('Should I also migrate the old tests?')).toBe(true);
    expect(detail.indexOf('…', 1)).toBe(-1);
  });
});

describe('needs you: briefs', () => {
  const brief = (id: string, extra: Partial<Brief> = {}): Brief => ({
    id, run_id: 'run-1', from: 'agent-1', to: 'user', urgency: 'soon', title: id, answer_spec: 'text', status: 'open', source: 'journal',
    created_at: '1000', updated_at: '1000', ...extra,
  });

  test('every open brief for the user counts once, briefs with the orchestrator not at all', () => {
    const items = needsYouItems([{ id: 's1', title: 'Build', status: 'blocked', accepted: true }], [
      { id: 'brief-x', label: 'Projected', runId: 'run-1', withOrchestrator: true },
    ], 'run-1', {
      briefs: [
        brief('b1', { stage_id: 's1', urgency: 'blocking' }),
        brief('b2', { stage_id: 's1' }),
        brief('b3', { to: 'orchestrator' }),
        brief('b4', { status: 'answered' }),
        brief('brief-x', { source: 'attention', to: 'orchestrator' }),
      ],
    });
    // The blocked step is b1's (one item); b2 of the same step counts on its own.
    expect(items.map((item) => [item.briefId, item.urgency])).toEqual([['b1', 'blocking'], ['b2', 'soon']]);
  });
});
