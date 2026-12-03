import { describe, expect, it, vi } from 'vitest';
import { CLAUDE_DIALOG, WAITING, type AttentionItem } from './attention-model';
import { BriefNotifier, NOTIFY_BODY_MAX, WaitingNotifier, inQuietHours, notifyBody, notifyExcerpt, type NotifyEnv, type Toast } from './notify-model';
import type { Brief } from './briefs-model';
import type { QuietHours } from './wire/snapshot';
import { startWaitingNotifications, type NotificationApi } from './notify';
import { usePool } from './store';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(async () => { throw new Error('offline'); }),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));

const waiting = (n: number, tone: 'question' | 'replied' = 'question', label = `Should I go on with part ${n}?\nMore detail.`): AttentionItem => ({
  id: `waiting-agent-${n}`, kind: WAITING, waiting: tone, runId: 'run-1', agentId: `agent-${n}`, paneId: `pane-${n}`, label,
});

function harness(options: Partial<{ focused: boolean; visible: boolean; questions: boolean; replies: boolean }> = {}) {
  let now = 0;
  const shown: Toast[] = [];
  const env: NotifyEnv = {
    now: () => now,
    focused: () => options.focused ?? false,
    paneVisible: () => options.visible ?? false,
    settings: () => ({ questions: options.questions ?? true, replies: options.replies ?? true }),
    agentName: (item) => `Agent ${item.agentId}`,
    show: (toast) => shown.push(toast),
  };
  const notifier = new WaitingNotifier(env);
  notifier.update([]);
  const at = (ms: number) => { now = ms; notifier.tick(); };
  return { notifier, shown, at };
}

describe('waiting notifications', () => {
  it('notify once when the window is unfocused, with the agent, the tone and the excerpt on one line', () => {
    const { notifier, shown, at } = harness();
    notifier.update([waiting(1)]);
    at(1_000);
    expect(shown).toEqual([]);
    at(3_000);
    expect(shown).toEqual([{ title: 'Agent agent-1 · Question', body: 'Should I go on with part 1? More detail.', target: { runId: 'run-1', agentId: 'agent-1', paneId: 'pane-1', stageId: undefined, attemptId: undefined }, ids: ['waiting-agent-1'] }]);
    notifier.update([waiting(1)]);
    at(10_000);
    expect(shown).toHaveLength(1);
    expect(notifyBody('x'.repeat(300))).toHaveLength(NOTIFY_BODY_MAX);
  });

  it('a waiting body is the TL;DR whole, or the end of a long excerpt with its question', () => {
    expect(notifyExcerpt('Added CRLF support. Should I migrate the old tests?')).toBe('Added CRLF support. Should I migrate the old tests?');
    const body = notifyExcerpt('…' + 'The parser now reads CRLF files and the fixtures cover both endings. '.repeat(8) + '\n\nShould I also migrate the old tests?');
    expect(body.length).toBeLessThanOrEqual(NOTIFY_BODY_MAX);
    expect(body).toMatch(/^…\S/);
    expect(body.endsWith('the fixtures cover both endings. Should I also migrate the old tests?')).toBe(true);
    // A "…fragment" first line is not all it shows, and it is never cut at both ends.
    expect(notifyExcerpt('…tail of a paragraph.\n\nWhich branch should I use?')).toBe('…tail of a paragraph. Which branch should I use?');
    expect(body.indexOf('…', 1)).toBe(-1);
    // Brief titles and agent lists keep their start.
    expect(notifyBody(`Pick a cache ${'x'.repeat(200)}`).startsWith('Pick a cache')).toBe(true);
  });

  it('stay quiet when the pane is visible in the focused window, but not when only focused elsewhere', () => {
    const visible = harness({ focused: true, visible: true });
    visible.notifier.update([waiting(1)]);
    visible.at(5_000);
    expect(visible.shown).toEqual([]);
    const elsewhere = harness({ focused: true, visible: false });
    elsewhere.notifier.update([waiting(1)]);
    elsewhere.at(5_000);
    expect(elsewhere.shown).toHaveLength(1);
  });

  it('skip items cleared within the grace period, items there at start and items behind a claude dialog', () => {
    const { notifier, shown, at } = harness();
    notifier.update([waiting(1)]);
    at(2_000);
    notifier.update([]);
    at(6_000);
    expect(shown).toEqual([]);
    notifier.update([waiting(2), { id: 'claude-dialog-pane-2', kind: CLAUDE_DIALOG, label: 'dialog', agentId: 'agent-2' }]);
    at(12_000);
    expect(shown).toEqual([]);
    const late = new WaitingNotifier({ now: () => 0, focused: () => false, paneVisible: () => false, settings: () => ({ questions: true, replies: true }), agentName: () => 'x', show: () => { throw new Error('stale item notified'); } });
    late.update([waiting(3)]);
    late.tick();
  });

  it('coalesce a burst into one notification that opens the first question', () => {
    const { notifier, shown, at } = harness();
    notifier.update([waiting(1, 'replied')]);
    at(1_000);
    notifier.update([waiting(1, 'replied'), waiting(2)]);
    at(2_000);
    notifier.update([waiting(1, 'replied'), waiting(2), waiting(3, 'replied')]);
    at(4_000);
    expect(shown).toEqual([]);
    at(5_000);
    expect(shown).toHaveLength(1);
    expect(shown[0].title).toBe('3 agents finished · 1 question');
    expect(shown[0].body).toBe('Agent agent-1, Agent agent-2, Agent agent-3');
    expect(shown[0].target.agentId).toBe('agent-2');
  });

  it('follow the settings toggles', () => {
    const noReplies = harness({ replies: false });
    noReplies.notifier.update([waiting(1, 'replied'), waiting(2)]);
    noReplies.at(5_000);
    expect(noReplies.shown.map((toast) => toast.title)).toEqual(['Agent agent-2 · Question']);
    const noQuestions = harness({ questions: false });
    noQuestions.notifier.update([waiting(1, 'replied'), waiting(2)]);
    noQuestions.at(5_000);
    expect(noQuestions.shown.map((toast) => toast.title)).toEqual(['Agent agent-1 · Replied']);
  });

  it('a click opens that agent\'s terminal', () => {
    let click: ((target: Parameters<Parameters<NotificationApi['onClick']>[0]>[0]) => void) | undefined;
    const api: NotificationApi = { show: vi.fn(), onClick: (handler) => { click = handler; return () => {}; } };
    const replyToAgent = vi.fn();
    usePool.setState({ replyToAgent });
    const stop = startWaitingNotifications(api, { now: () => 0, focused: () => false });
    click!({ runId: 'session-5', agentId: 'agent-5', paneId: 'pane-session-5' });
    expect(replyToAgent).toHaveBeenCalledWith({ runId: 'session-5', agentId: 'agent-5', paneId: 'pane-session-5' });
    stop();
  });
});

describe('brief notifications', () => {
  const brief = (id: string, extra: Partial<Brief> = {}): Brief => ({
    id, run_id: 'run-1', from: 'agent-1', to: 'user', urgency: 'blocking', title: `Decide ${id}?`, answer_spec: 'text', status: 'open', source: 'journal',
    created_at: '1000', updated_at: '1000', ...extra,
  });
  function briefHarness(options: { focused?: boolean; briefs?: boolean; quiet?: QuietHours | null; start?: number } = {}) {
    let now = options.start ?? new Date(2026, 9, 1, 12, 0).getTime();
    const shown: Toast[] = [];
    const notifier = new BriefNotifier({
      now: () => now,
      focused: () => options.focused ?? false,
      settings: () => ({ questions: true, replies: true, briefs: options.briefs ?? true, quiet_hours: options.quiet ?? null }),
      askerName: (b) => `Worker ${b.from}`,
      show: (toast) => shown.push(toast),
    });
    notifier.update([], []);
    return { notifier, shown, advance: (ms: number) => { now += ms; notifier.tick(); } };
  }

  it('tells about a new blocking or soon brief while unfocused, and a click target opens the brief', () => {
    const { notifier, shown, advance } = briefHarness();
    notifier.update([brief('b1'), brief('b2', { urgency: 'fyi' }), brief('b3', { to: 'orchestrator' })], []);
    advance(3_000);
    expect(shown).toEqual([{ title: 'Blocking · Worker agent-1', body: 'Decide b1?', target: expect.objectContaining({ briefId: 'b1', runId: 'run-1' }), ids: ['b1'] }]);
  });

  it('coalesces a burst, most urgent first, and drops a brief answered within the grace', () => {
    const { notifier, shown, advance } = briefHarness();
    notifier.update([brief('b1', { urgency: 'soon' }), brief('b2'), brief('b3')], []);
    notifier.update([brief('b1', { urgency: 'soon' }), brief('b2')], []);
    advance(3_000);
    expect(shown).toHaveLength(1);
    expect(shown[0]).toMatchObject({ title: '2 briefs need you · 1 blocking', target: { briefId: 'b2' }, ids: ['b2', 'b1'] });
  });

  it('stays quiet while focused, when turned off, and in quiet hours across midnight', () => {
    for (const options of [{ focused: true }, { briefs: false }, { quiet: { start_minute: 22 * 60, end_minute: 7 * 60 }, start: new Date(2026, 9, 1, 23, 30).getTime() }]) {
      const { notifier, shown, advance } = briefHarness(options);
      notifier.update([brief('b1')], []);
      advance(3_000);
      expect(shown).toEqual([]);
    }
    expect(inQuietHours({ start_minute: 22 * 60, end_minute: 7 * 60 }, new Date(2026, 9, 1, 6, 59).getTime())).toBe(true);
    expect(inQuietHours({ start_minute: 22 * 60, end_minute: 7 * 60 }, new Date(2026, 9, 1, 7, 0).getTime())).toBe(false);
  });

  it("leaves a waiting agent's projected brief to the waiting notification", () => {
    const { notifier, shown, advance } = briefHarness();
    notifier.update([brief('waiting-agent-1', { source: 'attention' })], [waiting(1)]);
    advance(3_000);
    expect(shown).toEqual([]);
  });
});
