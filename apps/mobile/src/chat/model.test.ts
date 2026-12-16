// Chat as data: list order across homes, unread counts, thread items and delivery states, the pin rules.
import type { OutboxItem } from '@/sync/outbox';
import { emptyData, pageKey, type SyncState } from '@/sync/types';
import type { AppChatLine, AppConversation, Brief } from '@/wire/app';
import { blocks, folded, folds } from './ChatText';
import { newWhileAway, PINNED, pinAfterScroll, PIN_SLOP } from './hooks';
import { chatList, dayLabel, GROUP_MS, isLateCommit, listTime, NEW_DIVIDER_MIN, threadItems, totalUnread, unreadCount, unreadLabel, type ThreadItem } from './model';

const T0 = new Date(2026, 10, 30, 14, 0).getTime();
const MIN = 60_000;

let seq = 0;
const line = (side: 'user' | 'agent', at: number, body = `${side} ${++seq}`, extra: Partial<AppChatLine> = {}, msg: Record<string, unknown> = {}): AppChatLine =>
  ({
    side,
    delivery: side === 'user' ? 'sent' : null,
    ...extra,
    message: { id: `m${++seq}`, run_id: 'run-1', from: side === 'user' ? 'user' : 'agent-1', to: side === 'user' ? 'orchestrator' : 'user', body, subject: '', message_type: 'message', created_at: String(at), ...msg },
  }) as AppChatLine;

const conv = (runId: string, kind: AppConversation['kind'], last: AppChatLine | null, extra: Partial<AppConversation> = {}): AppConversation =>
  ({ run_id: runId, kind, title: runId, workspace_id: 'w', recipient: kind === 'role' ? 'role:coordinator' : 'orchestrator', last, ...extra }) as AppConversation;

function state(homeId: string, conversations: AppConversation[], extra: { pages?: Record<string, AppChatLine[]>; seen?: Record<string, number>; outbox?: OutboxItem[]; briefs?: Brief[]; status?: SyncState['status']; agents?: unknown[] } = {}): SyncState {
  const data = emptyData();
  data.reads.conversations = { data: { conversations, cursor: 1 }, cursor: 1, etag: null, at: 1 };
  data.reads.inbox = { data: { briefs: extra.briefs ?? [], attention: [], cursor: 1 } as never, cursor: 1, etag: null, at: 1 };
  data.reads.agents = { data: { agents: (extra.agents ?? []) as never, cursor: 1 }, cursor: 1, etag: null, at: 1 };
  for (const [key, lines] of Object.entries(extra.pages ?? {})) {
    data.messages[key] = { runId: key.split('|')[0]!, with: key.split('|')[1] || null, data: { run_id: key.split('|')[0]!, lines, more_before: false, cursor: 1 }, cursor: 1, etag: null, at: 1 };
  }
  // Every conversation seen up to T0 unless the test says otherwise.
  data.seen = { ...Object.fromEntries(conversations.map((c) => [pageKey(c.run_id, c.recipient ?? null), T0])), ...extra.seen };
  return { homeId, status: extra.status ?? 'live', since: 0, retryAt: null, error: null, fromCache: false, whoami: null, data, outbox: extra.outbox ?? [], older: {}, departed: [] };
}

const outboxItem = (fields: Partial<OutboxItem>): OutboxItem =>
  ({ clientId: `c${++seq}`, requestId: `r${seq}`, kind: 'message', command: { kind: 'message-send' } as never, runId: 'run-1', to: 'orchestrator', briefId: null, text: 'hello', createdAt: T0, updatedAt: T0, state: 'queued', attempts: 0, ...fields }) as OutboxItem;

describe('the conversation list', () => {
  it('puts every home\'s Coordinator first, then plans and sessions by their newest line', () => {
    const pc = state('pc', [
      conv('coord-pc', 'role', line('agent', T0 + 1 * MIN), { title: 'Coordinator' }),
      conv('plan-old', 'plan', line('agent', T0 - 60 * MIN)),
      conv('plan-new', 'plan', line('user', T0 + 5 * MIN)),
      conv('empty', 'plan', null),
    ]);
    const mac = state('mac', [conv('coord-mac', 'role', line('user', T0 + 3 * MIN), { title: 'Coordinator' }), conv('session-1', 'session', line('agent', T0 + 4 * MIN))]);
    const entries = chatList([{ homeId: 'pc', homeName: 'Windows PC', state: pc }, { homeId: 'mac', homeName: 'Mac mini', state: mac }]);
    expect(entries.map((e) => e.runId)).toEqual(['coord-mac', 'coord-pc', 'plan-new', 'session-1', 'plan-old', 'empty']);
    expect(entries.map((e) => e.homeName)).toEqual(['Mac mini', 'Windows PC', 'Windows PC', 'Mac mini', 'Windows PC', 'Windows PC']);
    expect(entries.find((e) => e.runId === 'plan-new')?.preview).toMatch(/^You: /);
    expect(entries.find((e) => e.runId === 'empty')?.preview).toBe('No messages yet');
  });

  it('moves a conversation up when the user writes in it offline, and previews that line', () => {
    const s = state('pc', [conv('a', 'plan', line('agent', T0 + 2 * MIN)), conv('b', 'plan', line('agent', T0 + 1 * MIN))], {
      outbox: [outboxItem({ runId: 'b', text: 'Start the Mac build tonight.\nThanks', createdAt: T0 + 3 * MIN })],
    });
    const entries = chatList([{ homeId: 'pc', homeName: 'PC', state: s }]);
    expect(entries.map((e) => e.runId)).toEqual(['b', 'a']);
    expect(entries[0]?.preview).toBe('You: Start the Mac build tonight.');
  });

  it('shows "working…" while the agent works on the user\'s line, and what needs the user before that', () => {
    const brief = { id: 'b1', title: 'Keep the v1 retry cap?', run_id: 'p2', urgency: 'blocking', created_at: String(T0) } as Brief;
    const s = state('pc', [conv('p1', 'plan', line('user', T0), { working: true }), conv('p2', 'plan', line('agent', T0), { needs_you: 1 })], { briefs: [brief] });
    const [a, b] = chatList([{ homeId: 'pc', homeName: 'PC', state: s }]);
    expect(a?.preview).toBe('working…');
    expect(b?.preview).toBe('Needs you: Keep the v1 retry cap?');
    expect(b?.needsYou).toBe(1);
    // An unread reply is the preview even when the plan needs the user (the mark still says so).
    const replied = state('pc', [conv('p2', 'plan', line('agent', T0 + MIN, 'The export is done.'), { needs_you: 1 })], { briefs: [brief] });
    const [c] = chatList([{ homeId: 'pc', homeName: 'PC', state: replied }]);
    expect(c).toMatchObject({ preview: 'The export is done.', unread: 1, needsYou: 1 });
  });

  it('counts the agent\'s lines after the seen mark, with the page or from the newest line alone', () => {
    const lines = [line('agent', T0 - MIN), line('user', T0 + MIN), line('agent', T0 + 2 * MIN), line('agent', T0 + 3 * MIN)];
    const c = conv('run-1', 'plan', lines.at(-1)!);
    const withPage = state('pc', [c], { pages: { 'run-1|orchestrator': lines } });
    expect(unreadCount(withPage, c)).toBe(2);
    const noPage = state('pc', [c]);
    expect(unreadCount(noPage, c)).toBe(1);
    // The user's own newest line is never unread; a conversation not baselined yet neither.
    expect(unreadCount(state('pc', [conv('run-1', 'plan', line('user', T0 + 9 * MIN))]), conv('run-1', 'plan', line('user', T0 + 9 * MIN)))).toBe(0);
    const fresh = state('pc', [c]);
    fresh.data.seen = {};
    expect(unreadCount(fresh, c)).toBe(0);
    const entries = chatList([{ homeId: 'pc', homeName: 'PC', state: withPage }, { homeId: 'mac', homeName: 'Mac', state: noPage }]);
    expect(totalUnread(entries)).toBe(3);
    expect(unreadLabel(150)).toBe('99+');
  });

  it('labels times like a messenger', () => {
    expect(listTime(T0 + 2 * MIN, T0 + 3 * MIN)).toBe('14:02');
    expect(listTime(T0 - 24 * 60 * MIN, T0)).toBe('Yesterday');
    expect(dayLabel(new Date(2026, 10, 23, 9).getTime(), T0)).toBe('Mon 23 Nov');
    expect(dayLabel(new Date(2025, 0, 2, 9).getTime(), T0)).toBe('Thu 2 Jan 2025');
  });
});

describe('the thread', () => {
  const key = 'run-1|orchestrator';
  const kinds = (items: ThreadItem[]) => items.map((i) => (i.kind === 'line' ? `${i.side}${i.time ? `@${i.time}` : ''}` : i.kind));

  it('groups lines of one side within 2 minutes under one time, with day dividers', () => {
    const lines = [
      line('user', T0 - 24 * 60 * MIN),
      line('user', T0),
      line('user', T0 + MIN),
      line('agent', T0 + MIN + 1),
      line('agent', T0 + MIN + GROUP_MS + 2),
    ];
    const items = threadItems({ state: state('pc', [conv('run-1', 'plan', lines.at(-1)!)], { pages: { [key]: lines } }), runId: 'run-1', recipient: 'orchestrator', conversation: null, seenAtOpen: T0 + 10 * MIN, now: T0 + 10 * MIN });
    expect(kinds(items)).toEqual(['day', 'user@14:00', 'day', 'user', 'user@14:01', 'agent@14:01', 'agent@14:03']);
    expect(items.filter((i) => i.kind === 'day').map((i) => (i.kind === 'day' ? i.label : ''))).toEqual(['Yesterday', 'Today']);
  });

  it('gives each sent line its delivery state from the journal and this phone\'s outbox', () => {
    const queued = line('user', T0, 'q', { delivery: 'queued' });
    const delivered = line('user', T0 + MIN, 'd', { delivery: 'delivered' });
    const gone = line('user', T0 + 2 * MIN, 'u', { delivery: 'undeliverable' }, { undeliverable: 'recipient finished (attempt-7 succeeded)' });
    const sentHere = line('user', T0 + 3 * MIN, 's');
    const outbox = [
      outboxItem({ messageId: sentHere.message.id, state: 'delivered', createdAt: T0 + 3 * MIN }),
      outboxItem({ text: 'waiting', state: 'queued', createdAt: T0 + 4 * MIN }),
      outboxItem({ text: 'refused', state: 'failed', error: 'refused: /compact needs terminal input', createdAt: T0 + 5 * MIN }),
    ];
    const s = state('pc', [conv('run-1', 'plan', sentHere)], { pages: { [key]: [queued, delivered, gone, sentHere] }, outbox, status: 'offline' });
    const lines = threadItems({ state: s, runId: 'run-1', recipient: 'orchestrator', conversation: null, seenAtOpen: null, now: T0 }).filter((i) => i.kind === 'line');
    expect(lines.map((l) => (l.kind === 'line' ? [l.text, l.delivery, l.note] : null))).toEqual([
      ['q', 'queued', null],
      ['d', 'delivered', null],
      ['u', 'undeliverable', 'recipient finished (attempt-7 succeeded)'],
      ['s', 'delivered', null],
      ['waiting', 'waiting', null],
      ['refused', 'failed', 'refused: /compact needs terminal input'],
    ]);
    // Live, a queued line is on its way rather than waiting.
    const liveState = { ...s, status: 'live' as const };
    expect(threadItems({ state: liveState, runId: 'run-1', recipient: 'orchestrator', conversation: null, seenAtOpen: null, now: T0 }).find((i) => i.kind === 'line' && i.text === 'waiting')).toMatchObject({ delivery: 'sending' });
  });

  it('shows briefs of the run where they were raised, the working row last, and a loader for older lines', () => {
    const lines = [line('user', T0), line('agent', T0 + 2 * MIN)];
    const brief = { id: 'b1', title: 'Keep the v1 retry cap?', run_id: 'run-1', urgency: 'blocking', created_at: String(T0 + MIN) } as Brief;
    const other = { id: 'b2', title: 'Elsewhere', run_id: 'run-9', urgency: 'soon', created_at: String(T0 + MIN) } as Brief;
    const s = state('pc', [], { pages: { [key]: lines }, briefs: [brief, other], agents: [{ agent_id: 'agent-1', activity_since: T0 + 3 * MIN }] });
    s.data.messages[key]!.data!.more_before = true;
    const c = conv('run-1', 'plan', lines.at(-1)!, { working: true, agent_id: 'agent-1' });
    const items = threadItems({ state: s, runId: 'run-1', recipient: 'orchestrator', conversation: c, seenAtOpen: null, now: T0 + 5 * MIN });
    expect(kinds(items)).toEqual(['older', 'day', 'user@14:00', 'brief', 'agent@14:02', 'working']);
    expect(items.at(-1)).toMatchObject({ since: T0 + 3 * MIN });
  });

  it('puts a "New" divider before the first unseen reply only past a screen of them', () => {
    const few = [line('agent', T0 - MIN), ...Array.from({ length: 3 }, (_, i) => line('agent', T0 + (i + 1) * 3 * MIN))];
    const many = [line('agent', T0 - MIN), ...Array.from({ length: NEW_DIVIDER_MIN + 1 }, (_, i) => line('agent', T0 + (i + 1) * 3 * MIN))];
    const items = (lines: AppChatLine[]) => threadItems({ state: state('pc', [], { pages: { [key]: lines } }), runId: 'run-1', recipient: 'orchestrator', conversation: null, seenAtOpen: T0, now: T0 + 60 * MIN });
    expect(items(few).some((i) => i.kind === 'new')).toBe(false);
    const withNew = items(many);
    const at = withNew.findIndex((i) => i.kind === 'new');
    expect(at).toBeGreaterThan(0);
    expect(withNew[at + 1]).toMatchObject({ kind: 'line', at: T0 + 3 * MIN });
  });
});

describe('pinned to the bottom', () => {
  const reply = (at: number): ThreadItem => ({ kind: 'line', key: `k${at}`, side: 'agent', text: '', at, time: null, delivery: null, note: null, clientId: null, messageId: null, via: null });

  it('stays pinned near the bottom, remembers the newest line when the user scrolls up, and counts what came since', () => {
    expect(pinAfterScroll(PINNED, PIN_SLOP, 5)).toBe(PINNED);
    const away = pinAfterScroll(PINNED, 400, 5);
    expect(away).toEqual({ pinned: false, leftAt: 5 });
    // Scrolling further keeps the mark; new lines count against it.
    expect(pinAfterScroll(away, 800, 9)).toBe(away);
    expect(newWhileAway(away, [reply(3), reply(5), reply(7), reply(9)])).toBe(2);
    expect(newWhileAway(PINNED, [reply(7)])).toBe(0);
    // Back at the bottom: pinned again, nothing new.
    expect(pinAfterScroll(away, 0, 9)).toBe(PINNED);
  });
});

describe('reply text', () => {
  it('splits code fences and headings, and folds long replies', () => {
    expect(blocks('# Survey\nDone: `docs/x.md`\n```\ncargo test\n```\n- a\n- b')).toEqual([
      { kind: 'heading', text: 'Survey' },
      { kind: 'text', text: 'Done: `docs/x.md`' },
      { kind: 'code', text: 'cargo test' },
      { kind: 'text', text: '- a\n- b' },
    ]);
    expect(folds('short')).toBe(false);
    const long = Array.from({ length: 20 }, (_, i) => `line ${i}`).join('\n');
    expect(folds(long)).toBe(true);
    expect(folded(long).split('\n')).toHaveLength(14);
    expect(folded('word '.repeat(300)).length).toBeLessThanOrEqual(701);
  });
});

describe('a late keyboard commit after Send (run-450575)', () => {
  it('is the composed word completing the sent text, or the sent text again', () => {
    expect(isLateCommit('Cloud plan do', 'Done')).toBe(true);
    expect(isLateCommit('a dedicated place where it’s determ', 'Determine')).toBe(true);
    expect(isLateCommit('a dedicated place where it’s determ', 'Determine ')).toBe(true);
    expect(isLateCommit('Cloud plan do', 'Cloud plan done')).toBe(true);
    expect(isLateCommit('Cloud plan do', 'cloud plan do')).toBe(true);
  });

  it('is not the user typing a new message', () => {
    expect(isLateCommit('Cloud plan do', 'D')).toBe(false);
    expect(isLateCommit('Cloud plan do', 'Next one')).toBe(false);
    expect(isLateCommit('Cloud plan do', 'Yes')).toBe(false);
    expect(isLateCommit('Cloud plan done?', 'Deploy')).toBe(false);
    expect(isLateCommit('', 'Done')).toBe(false);
  });
});
