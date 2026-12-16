// The Plans area's data: list grouping and order, status mapping, step waits, checks, agents, actions.
import type { HomeChat } from '@/chat/model';
import { emptyData, type SyncState } from '@/sync/types';
import type { AppAgentCard, AppPlanCard, Brief, UserContact } from '@/wire/app';
import { agent, attempt, brief, card, check, planDetail, RUN, stage, T0 } from './fixtures';
import {
  acceptStep,
  accountLine,
  agentGroups,
  agentRow,
  allowed,
  checkLine,
  checkMark,
  checkSections,
  checkTail,
  checkTitle,
  commandRows,
  contactHint,
  duration,
  failedChecks,
  landBrief,
  needsYouCount,
  nowLine,
  orderedStages,
  planHeader,
  planSections,
  planStatus,
  rejectStep,
  segments,
  setKept,
  setPaused,
  stepRows,
  stepWaits,
} from './model';

const NOW = T0 + 12 * 60_000;

function home(homeId: string, homeName: string, plans: AppPlanCard[] = [], agents: AppAgentCard[] = [], briefs: Brief[] = []): HomeChat {
  const data = emptyData();
  data.reads.plans = { data: { cursor: 1, plans }, cursor: 1, etag: null, at: 1 };
  data.reads.agents = { data: { cursor: 1, agents }, cursor: 1, etag: null, at: 1 };
  data.reads.inbox = { data: { cursor: 1, briefs, attention: [] }, cursor: 1, etag: null, at: 1 };
  return { homeId, homeName, state: { homeId, data } as SyncState };
}

describe('the plan list', () => {
  it('maps a card to its mark: needs you, failed, ready to land, paused, running, blocked, waiting', () => {
    expect(planStatus(card({ needs_you: 2 }))).toEqual({ mark: 'blocking', word: 'Needs you' });
    expect(planStatus(card({ stages_proposed: 1 })).mark).toBe('blocking');
    expect(planStatus(card({ status: 'failed' })).mark).toBe('failed');
    expect(planStatus(card({ check_failed: 'ng test' })).mark).toBe('failed');
    expect(planStatus(card({ status: 'done', attempts_running: 0 }))).toEqual({ mark: 'done', word: 'Ready to land' });
    expect(planStatus(card({ paused: true, attempts_running: 0 }))).toEqual({ mark: 'waiting', word: 'Paused' });
    expect(planStatus(card())).toEqual({ mark: 'live', word: 'Running' });
    expect(planStatus(card({ attempts_running: 0, status: 'blocked' }))).toEqual({ mark: 'soon', word: 'Blocked' });
    expect(planStatus(card({ attempts_running: 0, stages_total: 0, stages_done: 0 }))).toEqual({ mark: 'waiting', word: 'Planning' });
  });

  it('says what the plan is on now, or why it stopped', () => {
    const now = { stage_id: 'stage-2', title: 'Replace literals', kind: 'implementor', status: 'running', number: 2, agent_id: 'agent-w', since: String(T0) } as const;
    expect(nowLine(card({ now }), NOW)).toBe('Now: Replace literals · implementor · 12m');
    expect(nowLine(card({ now: { ...now, status: 'blocked' } }), NOW)).toBe('Blocked: Replace literals');
    expect(nowLine(card({ now: { ...now, status: 'failed' } }), NOW)).toBe('Failed: Replace literals');
    expect(nowLine(card({ now: { ...now, status: 'queued', since: null } }), NOW)).toBe('Next: Replace literals');
    expect(nowLine(card({ now, check_failed: 'ng test' }), NOW)).toBe('Check failed: ng test');
    expect(nowLine(card({ now, paused: true }), NOW)).toBe('Paused · next: Replace literals');
    expect(nowLine(card({ status: 'done' }), NOW)).toBe('Ready to land');
    // A daemon that sends news_at says whether anything is left to land.
    expect(nowLine(card({ status: 'done', news_at: null, unlanded: true }), NOW)).toBe('Ready to land');
    expect(nowLine(card({ status: 'done', news_at: null }), NOW)).toBe('Done');
    expect(planStatus(card({ status: 'done', attempts_running: 0, news_at: '1' })).word).toBe('Done');
    expect(nowLine(card({ stages_total: 0 }), NOW)).toBe('No steps yet');
    expect(nowLine(card({ stages_proposed: 2 }), NOW)).toBe('2 proposed steps to accept');
    expect(nowLine(card({ kind: 'session' }), NOW)).toBe('Session · working');
  });

  it('groups by home and workspace and keeps an older daemon order (no news_at): the mark does not move a row', () => {
    const pc = home('pc', 'Windows PC', [
      card({ run_id: 'a', title: 'Shop export', attempts_running: 0 }),
      card({ run_id: 'b', title: 'Nightly import', workspace_id: 'C:/work/web-shop', workspace_name: null }),
      card({ run_id: 'c', title: 'WF Migration', needs_you: 2, stages_proposed: 1 }),
      card({ run_id: 'd', title: 'iOS design', status: 'done', stages_done: 5, stages_total: 5, attempts_running: 0 }),
    ]);
    const mac = home('mac', 'Mac mini', [card({ run_id: 'e', title: 'Docs fixes', check_failed: 'pnpm test' })]);
    const all = planSections([pc, mac], 'all', NOW);
    expect(all.map((s) => s.title)).toEqual(['acme-web · Windows PC', 'web-shop · Windows PC', 'acme-web · Mac mini']);
    expect(all[0]!.rows.map((r) => r.runId)).toEqual(['a', 'c', 'd']);
    expect(all[0]!.rows[1]).toMatchObject({ needsYou: 2, progress: '1/4', mark: 'blocking', homeName: 'Windows PC' });
    // Proposed steps count when no brief does (the daemon's proposed-stages brief is one of the briefs).
    expect(planSections([home('pc', 'PC', [card({ stages_proposed: 2 })])], 'all', NOW)[0]!.rows[0]!.needsYou).toBe(2);
    expect(needsYouCount([brief('b', 'x')], 2)).toBe(3);
    expect(needsYouCount([brief('b', 'x'), brief('p', 'Accept 2 proposed stages?', { kind: 'proposed-stages' })], 2)).toBe(2);
    expect(all[2]!.rows[0]).toMatchObject({ mark: 'failed', now: 'Check failed: pnpm test' });
    // One home: no home in the head; a filter shows one home only.
    expect(planSections([pc], 'all', NOW)[0]!.title).toBe('acme-web');
    expect(planSections([pc, mac], 'mac', NOW).flatMap((s) => s.rows.map((r) => r.runId))).toEqual(['e']);
    expect(planSections([home('pc', 'PC')], 'all', NOW)).toEqual([]);
  });

  it('orders as the desktop does: running first, then latest news, subplans under their plan, sessions, then finished plans', () => {
    const at = (min: number) => String(T0 + min * 60_000);
    const pc = home('pc', 'PC', [
      card({ run_id: 'old', title: 'Old plan', attempts_running: 0, news_at: at(1), needs_you: 3 }),
      card({ run_id: 'landed', title: 'Landed plan', status: 'done', stages_done: 4, attempts_running: 0, news_at: at(9) }),
      card({ run_id: 'unlanded', title: 'Ready to land', status: 'done', stages_done: 4, attempts_running: 0, news_at: at(2), unlanded: true }),
      card({ run_id: 'parent', title: 'Parent', attempts_running: 0, news_at: at(3) }),
      card({ run_id: 'session', title: 'A session', kind: 'session', attempts_running: 0, news_at: at(8) }),
      card({ run_id: 'child-a', title: 'Child A', parent: 'parent', attempts_running: 0, news_at: at(4) }),
      card({ run_id: 'child-b', title: 'Child B', parent: 'parent', attempts_running: 0, news_at: at(6) }),
      card({ run_id: 'busy', title: 'Busy', news_at: null }),
      card({ run_id: 'loose', title: 'Elsewhere', kind: 'session', workspace_id: 'C:/work/scratch', attempts_running: 0, news_at: null }),
    ]);
    const sections = planSections([pc], 'all', NOW);
    expect(sections.map((s) => s.title)).toEqual(['acme-web', 'Sessions']);
    expect(sections[0]!.rows.map((r) => [r.runId, !!r.nested])).toEqual([
      ['busy', false], ['parent', false], ['child-b', true], ['child-a', true], ['unlanded', false], ['old', false], ['session', false], ['landed', false],
    ]);
    // The mark stays on each row.
    expect(sections[0]!.rows.find((r) => r.runId === 'old')!.mark).toBe('blocking');
    expect(sections[1]!.rows.map((r) => r.runId)).toEqual(['loose']);
  });
});

describe('last user contact and the keep pin', () => {
  const DAY = 24 * 3600_000;
  const contact = (ago: number, extra: Partial<UserContact> = {}): UserContact => ({ at: String(NOW - ago), kind: 'chat', ...extra });

  it('says talked or backfilled with a coarse age, and never makes up a time', () => {
    expect(contactHint(contact(3 * DAY + 5 * 3600_000), true, NOW)).toEqual({ state: 'talked', text: 'talked 3d ago', detail: 'Last contact 3d ago (chat)' });
    expect(contactHint(contact(185 * 60_000, { kind: 'pane_input' }), true, NOW)).toMatchObject({ text: 'talked 3h ago', detail: 'Last contact 3h ago (pane input)' });
    expect(contactHint(contact(20_000, { kind: 'brief_answer' }), true, NOW)).toMatchObject({ text: 'talked just now', detail: 'Last contact just now (brief answer)' });
    // Found in older journal entries: marked, on old plans that were not recorded live.
    const backfilled = contactHint(contact(20 * DAY, { backfilled: true }), false, NOW);
    expect(backfilled).toMatchObject({ state: 'backfilled', text: 'backfilled 20d ago' });
    expect(backfilled.detail).toMatch(/backfilled: found in older journal entries/);
    // None: never (recorded since the plan began) or unknown (from before recording), both without a time.
    expect(contactHint(null, true, NOW)).toEqual({ state: 'never', text: 'no recorded contact', detail: 'No recorded contact since the plan began' });
    expect(contactHint(undefined, undefined, NOW)).toMatchObject({ state: 'unknown', text: 'no recorded contact' });
    expect(contactHint(undefined, undefined, NOW).detail).toMatch(/unknown/);
    // A time that does not read is no contact, not "talked 54y ago".
    expect(contactHint({ at: 'garbage', kind: 'chat' }, true, NOW)).toMatchObject({ state: 'never', text: 'no recorded contact' });
    expect(contactHint({ at: '0', kind: 'chat' }, false, NOW)).toMatchObject({ state: 'unknown', text: 'no recorded contact' });
  });

  it('carries the hint and the pin on each plan row', () => {
    const pc = home('pc', 'PC', [
      card({ run_id: 'a', news_at: String(NOW), kept: true, contact_recorded: true, last_user_contact: contact(2 * DAY) }),
      card({ run_id: 'b', news_at: String(NOW - 1), contact_recorded: true }),
      card({ run_id: 'c', news_at: String(NOW - 2) }),
    ]);
    const rows = planSections([pc], 'all', NOW)[0]!.rows;
    expect(rows.map((r) => [r.runId, r.kept, r.contact.text])).toEqual([
      ['a', true, 'talked 2d ago'],
      ['b', false, 'no recorded contact'],
      ['c', false, 'no recorded contact'],
    ]);
  });

  it('builds the keep request, which any paired phone may send while live', () => {
    expect(setKept(RUN, true)).toEqual({ kind: 'run-set-kept', run_id: RUN, kept: true });
    expect(setKept(RUN, false)).toEqual({ kind: 'run-set-kept', run_id: RUN, kept: false });
    expect(allowed(false, true).keep).toBe(true);
    expect(allowed(true, false).keep).toBe(false);
  });
});

describe('a plan', () => {
  it('lists steps in pipeline order with status, progress, worker and what each waits for', () => {
    const detail = planDetail();
    const rows = stepRows(detail, NOW);
    expect(rows.map((r) => [r.number, r.title, r.statusWord, r.mark, r.progress])).toEqual([
      [1, 'Survey retry literals', 'Done', 'done', '4/4'],
      [2, 'Replace literals in case notes', 'Running', 'live', '3/8'],
      [3, 'Review handler diffs', 'Queued', 'waiting', null],
      [4, 'Browser smoke', 'Proposed', 'offline', null],
    ]);
    expect(rows[1]).toMatchObject({ worker: 'implementor · omp', agentId: 'agent-w', paneId: 'pane-agent-w', running: '12m', waits: 'Asked you: Keep the v1 retry cap?' });
    expect(rows[2]!.waits).toBe('Waits for step 2');
    expect(rows[3]).toMatchObject({ proposed: true, waits: 'Proposed: accept or reject it' });
    expect(segments(rows)).toEqual(['done', 'running', 'pending']);
  });

  it('orders by the pipeline, then stages it does not list', () => {
    const detail = planDetail();
    detail.run.pipeline.stages = ['stage-3', 'stage-1'];
    expect(orderedStages(detail).map((s) => s.id)).toEqual(['stage-3', 'stage-1', 'stage-2', 'stage-4']);
  });

  it('says why a step waits: a brief, its orchestrator, a stall, a check slot, a pause, another plan, a parallel group', () => {
    const base = planDetail({ briefs: [], checks: [] });
    const ordered = orderedStages(base);
    const blocked = stage('stage-2', 'x', 'blocked');
    expect(stepWaits(blocked, ordered, { ...base, briefs: [brief('b', 'Keep it?', { stage_id: 'stage-2' })] }, null, NOW)).toBe('Waits on you: Keep it?');
    expect(stepWaits(blocked, ordered, base, null, NOW)).toBe('Waits for its orchestrator');
    const running = stage('stage-2', 'x', 'running');
    expect(stepWaits(running, ordered, base, attempt('a', 'stage-2', { stalled_since: String(T0) }), NOW)).toBe('Stalled for 12m');
    expect(stepWaits(running, ordered, { ...base, checks: [check('c', { stage_id: 'stage-2', status: 'running', waiting_for: 'all 2 slots in use' })] }, null, NOW)).toBe('Its check waits for a check slot');
    expect(stepWaits(running, ordered, { ...base, checks: [check('c', { stage_id: 'stage-2', status: 'running', waiting_for: 'waiting: memory, 2.0 GiB free, 2.5 GiB needed (1.5 GiB commit floor + 1.0 GiB for a light check); it starts by itself once that is free' })] }, null, NOW)).toBe('Its check waits for memory');
    expect(stepWaits(running, ordered, { ...base, checks: [check('c', { stage_id: 'stage-2', status: 'running' })] }, null, NOW)).toBe('Check running: cargo test -p handlers');
    expect(stepWaits(running, ordered, base, null, NOW)).toBeNull();
    const queued = ordered[2]!;
    expect(stepWaits(queued, ordered, { ...base, run: { ...base.run, paused: true } }, null, NOW)).toBe('Plan paused');
    expect(stepWaits(queued, ordered, { ...base, run: { ...base.run, waits: [{ run_id: 'run-1' }] } }, null, NOW)).toBe('Waits for another plan');
    const grouped = ordered.map((s) => (s.id === 'stage-2' || s.id === 'stage-3' ? { ...s, parallel_group: 'g' } : s));
    expect(stepWaits(grouped[2]!, grouped, base, null, NOW)).toBeNull();
  });

  it('marks a blocked step with a brief as needing the user, and finds the land brief', () => {
    const detail = planDetail({ stages: [stage('stage-2', 'x', 'blocked')], run: { ...planDetail().run, pipeline: { stages: ['stage-2'] } } });
    expect(stepRows(detail, NOW)[0]).toMatchObject({ mark: 'blocking', statusWord: 'Needs you' });
    expect(landBrief(detail.briefs)).toBeNull();
    expect(landBrief([brief('b', 'x'), brief('land-1', 'Land WF Migration?', { kind: 'land' })])?.id).toBe('land-1');
  });

  it('heads the screen with the plan status, steps done and the home', () => {
    expect(planHeader(planDetail(), card({ needs_you: 1, stages_proposed: 1 }), 'Windows PC')).toEqual({ mark: 'blocking', line: 'Needs you · 1/3 · Windows PC' });
    // Without the list's card: worked out from the detail.
    expect(planHeader(planDetail({ briefs: [] }), null, null).line).toBe('Needs you · 1/3');
    expect(planHeader(planDetail({ briefs: [], stages: planDetail().stages.slice(0, 3) }), null, null)).toEqual({ mark: 'live', line: 'Running · 1/3' });
  });
});

describe('checks', () => {
  const failed = planDetail().checks[0]!;

  it('maps check states to marks and words, with the failing command and what a running one does', () => {
    expect(checkMark(failed)).toBe('failed');
    expect(checkMark(check('c', { status: 'running' }))).toBe('live');
    expect(checkMark(check('c', { status: 'running', waiting_for: 'slot' }))).toBe('waiting');
    expect(checkMark(check('c', { status: 'cancelled' }))).toBe('offline');
    expect(checkTitle(check('c', { purpose: 'final-verification' }))).toBe('Verify plan');
    expect(checkTitle(check('c', { level: 'affected' }))).toBe('affected check');
    expect(checkLine(failed)).toBe('cargo test -p handlers');
    expect(checkLine(check('c', { status: 'fail', failing_command: 'ng test', memory_limit_hit: 'node.exe at 6.6 GiB', remote: { host: 'mac' } }))).toBe('ng test · out of memory: node.exe at 6.6 GiB · on mac');
    const two = [{ command: 'cargo build', dir: '.' }, { command: 'cargo test', dir: '.' }];
    expect(checkLine(check('c', { status: 'running', commands: two, results: [{ index: 0, status: 'pass', duration_ms: 1000 }] }))).toBe('cargo test (2/2)');
    expect(checkLine(check('c', { status: 'running', waiting_for: 'all 3 slots are in use' }))).toBe('all 3 slots are in use');
  });

  it('gives each command its status and duration', () => {
    const two = [{ command: 'cargo build', dir: '.' }, { command: 'cargo test', dir: '.' }, { command: 'cargo clippy', dir: '.' }];
    const running = check('c', { status: 'running', commands: two, results: [{ index: 0, status: 'pass', duration_ms: 30_000 }] });
    expect(commandRows(running, T0 + 90_000).map((r) => [r.command, r.status, r.duration])).toEqual([
      ['cargo build', 'pass', '30s'],
      ['cargo test', 'running', '1m'],
      ['cargo clippy', 'pending', null],
    ]);
    expect(commandRows(failed, NOW)[0]).toMatchObject({ status: 'fail', duration: '8m', detail: 'exited with code 101' });
  });

  it('puts the failing lines of the output tail on top', () => {
    const { failing, tail } = checkTail(failed);
    expect(failing).toEqual(['test retry::cap_holds ... FAILED', 'failures:', 'error: test failed, to rerun pass `-p handlers --lib`']);
    expect(tail.at(-1)).toBe('error: test failed, to rerun pass `-p handlers --lib`');
    expect(checkTail(check('c', { last_lines: 'error: none\n' })).failing).toEqual([]);
    // The daemon's preamble (header, base commit, a local folder) and echoed commands stay out.
    const log = '# check check-24 (attempt) of run-3, started by agent-23\n# SAMBL_BASE=3b22 (merge-base)\n\n$ cargo test -p handlers\n# in C:\\work\\acme-web\ntest x ... FAILED\n# exited with code 101\n# check check-24: fail after 9 s\n';
    const out = checkTail(check('c', { status: 'fail', last_lines: log }));
    expect(out.tail).toEqual(['$ cargo test -p handlers', 'test x ... FAILED', '# exited with code 101', '# check check-24: fail after 9 s']);
    expect(out.failing).toEqual(['test x ... FAILED']);
  });

  it('lists running, queued, then recent checks across homes, with a red count of the failed', () => {
    const cards = [
      { check: check('check-9', { status: 'running', stage_id: 'stage-2' }), run_title: 'WF Migration', stage_title: 'Replace literals' },
      { check: check('check-8', { status: 'running', waiting_for: 'all 2 slots in use' }), run_title: 'Shop export' },
      { check: failed, run_title: 'WF Migration', stage_title: 'Replace literals' },
      { check: check('check-1', { status: 'pass', finished_at: String(T0 - 3_600_000) }), run_title: 'Docs fixes' },
    ];
    const sections = checkSections([{ homeId: 'pc', homeName: 'Windows PC', checks: cards }], 'all', NOW);
    expect(sections.map((s) => [s.title, s.rows.map((r) => r.check.id)])).toEqual([
      ['Running', ['check-9']],
      ['Queued', ['check-8']],
      ['Recent', ['check-2', 'check-1']],
    ]);
    expect(sections[0]!.rows[0]!.title).toBe('Check · Replace literals · WF Migration');
    expect(sections[2]!.rows[0]).toMatchObject({ word: 'Failed', time: `${duration(NOW - T0 - 492_000)} ago` });
    expect(failedChecks(sections)).toBe(1);
    expect(checkSections([{ homeId: 'pc', homeName: 'PC', checks: cards }], 'mac', NOW)).toEqual([]);
  });
});

describe('agents', () => {
  it('groups by plan (orchestrator first), then the Coordinator, then sessions, with each state', () => {
    const agents = [
      agent('agent-w', 'worker', { title: 'implementor · omp', activity: 'working', activity_since: T0 }),
      agent('agent-o', 'orchestrator', { title: 'orchestrator · claude', activity: 'waiting', activity_since: T0 }),
      agent('agent-r', 'worker', { title: 'reviewer · claude', sleeping: true }),
      agent('agent-c', 'coordinator', { title: 'Coordinator', run_id: 'role-1', run_title: 'Coordinator' }),
      agent('agent-s', 'session', { title: 'fix login redirect', run_id: 'session-1', run_title: 'fix login redirect' }),
      agent('agent-x', 'worker', { title: 'implementor · omp', run_id: 'run-2', run_title: 'Shop export' }),
    ];
    const briefs = [brief('brief-1', 'Keep the v1 retry cap?', { from: 'agent-x' })];
    const groups = agentGroups([home('pc', 'PC', [], agents, briefs)], 'all', NOW);
    expect(groups.map((g) => [g.title, g.rows.map((r) => r.agentId)])).toEqual([
      ['WF Migration', ['agent-o', 'agent-w', 'agent-r']],
      ['Shop export', ['agent-x']],
      ['Coordinator', ['agent-c']],
      ['Sessions', ['agent-s']],
    ]);
    const [o, w, r] = groups[0]!.rows;
    expect([o!.activity, o!.mark, o!.line]).toEqual(['Waiting', 'waiting', 'for 12m']);
    expect([w!.activity, w!.mark]).toEqual(['Working', 'live']);
    expect([r!.activity, r!.mark, r!.sleeping]).toEqual(['Sleeping', 'offline', true]);
    expect(groups[1]!.rows[0]).toMatchObject({ activity: 'Waits on you', mark: 'blocking', line: 'Keep the v1 retry cap?', paneId: 'pane-agent-x' });
  });

  it('names the Claude account of a card when the daemon sends one', () => {
    expect(agentRow('pc', agent('agent-w', 'worker', { claude_account: 'Work' }), [], NOW).account).toBe('Work');
    // One account enabled: the daemon sends none.
    expect(agentRow('pc', agent('agent-w', 'worker'), [], NOW).account).toBeNull();
  });
});

describe('the plan account line', () => {
  it('names the account and where it comes from, and Stay on this account', () => {
    expect(accountLine({ id: 'work', label: 'Work', source: 'workspace' })).toBe('Claude account: Work (from workspace)');
    expect(accountLine({ id: 'main', label: 'Main', source: 'plan', stay: true })).toBe('Claude account: Main (set on this plan) · stays on it');
    expect(accountLine({ id: 'home', label: '', source: 'parent-plan' })).toBe('Claude account: home (from parent plan)');
    expect(accountLine({ id: 'home', label: 'Home', source: 'global' })).toBe('Claude account: Home (from global default)');
    expect(accountLine({ id: 'main', label: 'Main', source: 'default' })).toBe('Claude account: Main (default account)');
    expect(accountLine(null)).toBeNull();
    expect(accountLine(undefined)).toBeNull();
  });
});

describe('actions', () => {
  it('lets any paired phone accept, reject, land and keep, and only a terminal-input device pause, cancel, rerun, sleep and wake', () => {
    expect(allowed(false, true)).toEqual({ accept: true, reject: true, land: true, pause: false, checks: false, panes: false, keep: true });
    expect(allowed(true, true)).toEqual({ accept: true, reject: true, land: true, pause: true, checks: true, panes: true, keep: true });
    // Nothing is sent while the home is not live; Land only opens the brief.
    expect(allowed(true, false)).toEqual({ accept: false, reject: false, land: true, pause: false, checks: false, panes: false, keep: false });
  });

  it('builds the commands the daemon expects', () => {
    expect(acceptStep(RUN, 'stage-4')).toEqual({ kind: 'plan-accept-proposed', run_id: RUN, stage_id: 'stage-4' });
    expect(rejectStep(RUN, 'stage-4')).toEqual({ kind: 'plan-remove-stage', run_id: RUN, stage_id: 'stage-4' });
    expect(setPaused(RUN, true)).toEqual({ kind: 'run-set-paused', run_id: RUN, paused: true });
  });

  it('formats durations short', () => {
    expect([duration(45_000), duration(12 * 60_000), duration(185 * 60_000), duration(3 * 3600_000), duration(50 * 3600_000)]).toEqual(['45s', '12m', '3h 5m', '3h', '2d']);
  });
});
