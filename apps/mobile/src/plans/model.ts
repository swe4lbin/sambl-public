/*
 * The Plans area as data (app-design, "Plans", "Plan", "Step", "Agents
 * list", "Checks"): the plan list across homes and workspaces, a plan's
 * steps with their status, progress, worker and what they wait for, checks
 * with their duration and failing output, agents with their state, and
 * which actions this device may take. Pure: the screens render these, the
 * tests check them.
 */
import type { HomeChat } from '@/chat/model';
import type { Status } from '@/components/StatusMark';
import { journalAt } from '@/sync/time';
import { orderPlans } from './order';
import type { AppAgentCard, AppCheckCard, AppClaudeAccount, AppPlanCard, AppPlanDetail, Brief, Check, CheckState, ClaudeAccountSource, Stage, StageAttempt, UserContact, UserContactKind } from '@/wire/app';
import type { Command } from '@/wire/command';

/** A status mark (StatusMark), with "done" as the grey tick. */
export type Mark = Status | 'done';

export const LAND_BRIEF_KIND = 'land';
/** The brief the daemon raises for steps an agent proposed (`BRIEF_KIND_PROPOSED_STAGES`). */
export const PROPOSED_BRIEF_KIND = 'proposed-stages';

/** What needs the user in a plan: its briefs, plus its proposed steps unless a brief already asks about them. */
export const needsYouCount = (briefs: readonly Brief[], proposed: number) => briefs.length + (briefs.some((b) => b.kind === PROPOSED_BRIEF_KIND) ? 0 : proposed);

// ------------------------------------------------------------ time

/** A short duration: 45s, 12m, 3h 5m, 2d. */
export function duration(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 24) return m % 60 ? `${h}h ${m % 60}m` : `${h}h`;
  return `${Math.floor(h / 24)}d`;
}

/** How long since a journal time (epoch ms as a string), or null without one. */
export const since = (at: string | number | null | undefined, now: number): string | null => {
  const t = journalAt(at === null || at === undefined ? undefined : String(at));
  return t > 0 ? duration(now - t) : null;
};

// ------------------------------------------------------------ last user contact

/** How the user last contacted a plan, in words (as `sambl plan list` and the desktop say it). */
export const CONTACT_KIND_LABEL: Record<UserContactKind, string> = { pane_input: 'pane input', chat: 'chat', brief_answer: 'brief answer' };

/**
 * A plan's last user contact: `text` is the row's small muted hint, `detail` the plan screen's line
 * (and VoiceOver's) with its kind. Recorded contact is "talked 3d ago", one found in older journal
 * entries "backfilled 20d ago". No contact, or a time that does not read, is "no recorded contact":
 * never a made-up time. The detail tells never (recorded since the plan began) from unknown (a plan
 * from before contact was recorded).
 */
export interface ContactHint {
  state: 'talked' | 'backfilled' | 'never' | 'unknown';
  text: string;
  detail: string;
}

export function contactHint(contact: UserContact | null | undefined, recorded: boolean | undefined, now: number): ContactHint {
  const at = contact ? journalAt(contact.at) : 0;
  if (!contact || at <= 0) {
    return recorded
      ? { state: 'never', text: 'no recorded contact', detail: 'No recorded contact since the plan began' }
      : { state: 'unknown', text: 'no recorded contact', detail: 'No recorded contact: unknown, the plan is from before contact was recorded' };
  }
  // The coarse unit only: "3d", "5h", "12m".
  const ago = now - at < 60_000 ? 'just now' : `${duration(now - at).split(' ')[0]} ago`;
  const kind = CONTACT_KIND_LABEL[contact.kind] ?? contact.kind;
  return contact.backfilled
    ? { state: 'backfilled', text: `backfilled ${ago}`, detail: `Last contact ${ago} (${kind}), backfilled: found in older journal entries, not recorded live` }
    : { state: 'talked', text: `talked ${ago}`, detail: `Last contact ${ago} (${kind})` };
}

// ------------------------------------------------------------ the plan list

export interface PlanRow {
  key: string;
  homeId: string;
  homeName: string;
  runId: string;
  title: string;
  kind: string;
  mark: Mark;
  /** What the mark says to VoiceOver and in the plan header: "Needs you", "Running"… */
  statusWord: string;
  /**
   * The amber count: open briefs to the user, else the proposed steps. The daemon raises a
   * "proposed-stages" brief for proposed steps, so adding both would count them twice.
   */
  needsYou: number;
  /** "3/6": steps done of all. */
  progress: string;
  /** The "Now" line: the step that runs or waits and its agent, or why the plan stopped. */
  now: string;
  /** Paused by the user: a swipe offers Resume instead of Pause. */
  paused?: boolean;
  /** A subplan, indented under its plan as on the desktop. */
  nested?: boolean;
  /** The user's last contact: the muted hint at the end of the second line. */
  contact: ContactHint;
  /** The user's keep pin: a pin mark after the title. */
  kept: boolean;
}

export interface PlanSection {
  key: string;
  /** The workspace's name, with the home's when several are paired. */
  title: string;
  rows: PlanRow[];
}

/** The plan's mark and its word: needs you first, then failed, done, paused, running, blocked, waiting. */
export function planStatus(card: AppPlanCard): { mark: Mark; word: string } {
  if (card.needs_you > 0 || (card.stages_proposed ?? 0) > 0) return { mark: 'blocking', word: 'Needs you' };
  if (card.status === 'failed' || card.check_failed) return { mark: 'failed', word: 'Failed' };
  if (card.status === 'done') return { mark: 'done', word: card.kind === 'session' || landed(card) ? 'Done' : 'Ready to land' };
  if (card.paused) return { mark: 'waiting', word: 'Paused' };
  if (card.attempts_running > 0 || card.now?.status === 'running') return { mark: 'live', word: 'Running' };
  if (card.status === 'blocked' || card.now?.status === 'blocked') return { mark: 'soon', word: 'Blocked' };
  return { mark: 'waiting', word: card.stages_total === 0 ? 'Planning' : 'Waiting' };
}

/** Nothing left to land: a daemon that sends `news_at` also says `unlanded` (left out when false). */
const landed = (card: AppPlanCard) => card.news_at !== undefined && !card.unlanded;

/** The plan list's second line. */
export function nowLine(card: AppPlanCard, now: number): string {
  const step = card.now;
  if (card.kind === 'session') return card.attempts_running ? 'Session · working' : 'Session';
  if (card.check_failed) return `Check failed: ${card.check_failed}`;
  if (card.status === 'done') return landed(card) ? 'Done' : 'Ready to land';
  if ((card.stages_proposed ?? 0) > 0 && !step) return `${card.stages_proposed} proposed step${card.stages_proposed === 1 ? '' : 's'} to accept`;
  if (card.paused) return step ? `Paused · next: ${step.title}` : 'Paused';
  if (!step) return card.stages_total === 0 ? 'No steps yet' : card.status === 'failed' ? 'Failed' : 'Nothing running';
  switch (step.status) {
    case 'running':
      return ['Now: ' + step.title, step.kind, since(step.since, now)].filter(Boolean).join(' · ');
    case 'blocked':
      return `Blocked: ${step.title}`;
    case 'failed':
      return `Failed: ${step.title}`;
    default:
      return `Next: ${step.title}`;
  }
}

export function planRow(homeId: string, homeName: string, card: AppPlanCard, now: number, nested = false): PlanRow {
  const { mark, word } = planStatus(card);
  return {
    key: `${homeId}|${card.run_id}`,
    homeId,
    homeName,
    runId: card.run_id,
    title: card.title,
    kind: card.kind,
    mark,
    statusWord: word,
    needsYou: card.needs_you || (card.stages_proposed ?? 0),
    progress: `${card.stages_done}/${card.stages_total}`,
    now: nowLine(card, now),
    paused: !!card.paused,
    nested,
    contact: contactHint(card.last_user_contact, card.contact_recorded, now),
    kept: !!card.kept,
  };
}

/**
 * Every home's plans by workspace (app-design, "Plans"), in the desktop's order (order.ts): the
 * homes in their order; in each, the workspaces in the daemon's order with their active plans most
 * recently active first (subplans under their plan), the workspace's sessions, then the finished
 * plans; sessions of no plan's workspace last, under "Sessions". The status mark only marks a row,
 * it does not move it. `filter`: one home's id, or "all".
 */
export function planSections(homes: readonly HomeChat[], filter: string, now: number): PlanSection[] {
  const several = homes.length > 1;
  const sections: PlanSection[] = [];
  for (const { homeId, homeName, state } of homes) {
    if (filter !== 'all' && filter !== homeId) continue;
    for (const workspace of orderPlans(state.data.reads.plans.data?.plans ?? [])) {
      const first = workspace.rows[0]!.card;
      const name = workspace.key ? first.workspace_name || workspaceLabel(workspace.key) : 'Sessions';
      sections.push({
        key: `${homeId}|${workspace.key}`,
        title: several ? `${name} · ${homeName}` : name,
        rows: workspace.rows.map(({ card, nested }) => planRow(homeId, homeName, card, now, nested)),
      });
    }
  }
  return sections;
}

/** A workspace without a display name: the last part of its key (a folder). */
export const workspaceLabel = (id: string) => id.split(/[\\/]/).filter(Boolean).at(-1) ?? id;

function stableSort<T>(items: T[], compare: (a: T, b: T) => number): T[] {
  return items.map((item, i) => ({ item, i })).sort((a, b) => compare(a.item, b.item) || a.i - b.i).map((x) => x.item);
}


// ------------------------------------------------------------ a plan

/** The plan's stages in pipeline order; any the pipeline does not list come after, in their order. */
export function orderedStages(detail: Pick<AppPlanDetail, 'run' | 'stages'>): Stage[] {
  const byId = new Map(detail.stages.map((s) => [s.id, s]));
  const listed = detail.run.pipeline.stages.map((id) => byId.get(id)).filter((s): s is Stage => !!s);
  const seen = new Set(listed.map((s) => s.id));
  return [...listed, ...detail.stages.filter((s) => !seen.has(s.id))];
}

export interface StepRow {
  stageId: string;
  /** 1-based place in the pipeline. */
  number: number;
  title: string;
  kind: string;
  status: Stage['status'];
  proposed: boolean;
  mark: Mark;
  statusWord: string;
  /** "3/8" items, or "40%"; null when the stage reports neither. */
  progress: string | null;
  /** The worker of its newest attempt: the agent's pane title, else its id. */
  worker: string | null;
  agentId: string | null;
  paneId: string | null;
  attempt: StageAttempt | null;
  /** What it waits for, when it is not simply running or done. */
  waits: string | null;
  /** How long its active attempt runs. */
  running: string | null;
}

const STEP_WORD: Record<Stage['status'], string> = { queued: 'Queued', running: 'Running', blocked: 'Blocked', done: 'Done', failed: 'Failed', skipped: 'Skipped' };

const active = (a: StageAttempt) => a.status === 'created' || a.status === 'running';

/** The newest attempt of each stage (an active one wins). */
function attemptsByStage(attempts: readonly StageAttempt[]): Map<string, StageAttempt> {
  const out = new Map<string, StageAttempt>();
  for (const a of attempts) {
    const prev = out.get(a.stage_id);
    if (!prev || (active(a) && !active(prev)) || (active(a) === active(prev) && a.number > prev.number)) out.set(a.stage_id, a);
  }
  return out;
}

export function progressLabel(stage: Stage): string | null {
  if (stage.total_items > 0) return `${stage.done_items}/${stage.total_items}`;
  if (stage.progress > 0 && stage.status !== 'done') return `${Math.round(stage.progress * 100)}%`;
  return null;
}

/** Why a step waits, from its stage, attempt, briefs, checks and the plan. */
export function stepWaits(stage: Stage, ordered: readonly Stage[], detail: Pick<AppPlanDetail, 'run' | 'briefs' | 'checks'>, attempt: StageAttempt | null, now: number): string | null {
  if (!stage.accepted) return 'Proposed: accept or reject it';
  const brief = detail.briefs.find((b) => b.stage_id === stage.id);
  if (stage.status === 'blocked') return brief ? `Waits on you: ${brief.title}` : 'Waits for its orchestrator';
  if (stage.status === 'running') {
    if (attempt?.stalled_since) return `Stalled for ${since(attempt.stalled_since, now) ?? 'a while'}`;
    const check = detail.checks.find((c) => c.stage_id === stage.id && c.status === 'running');
    // Memory, not a slot: checks of light commands only ever wait for that.
    if (check?.waiting_for?.startsWith('waiting: memory')) return 'Its check waits for memory';
    if (check?.waiting_for || check?.host_wait) return 'Its check waits for a check slot';
    if (check) return `Check running: ${currentCommand(check) ?? check.id}`;
    if (brief) return `Asked you: ${brief.title}`;
    return null;
  }
  if (stage.status !== 'queued') return null;
  if (detail.run.paused) return 'Plan paused';
  const waitsFor = (detail.run.waits ?? []).filter((w) => !w.released_at);
  if (waitsFor.length) return `Waits for ${waitsFor.length === 1 ? 'another plan' : `${waitsFor.length} other plans`}`;
  const at = ordered.indexOf(stage);
  for (let i = at - 1; i >= 0; i -= 1) {
    const before = ordered[i]!;
    if (!before.accepted || before.status === 'done' || before.status === 'skipped') continue;
    if (stage.parallel_group && before.parallel_group === stage.parallel_group) continue;
    return `Waits for step ${i + 1}`;
  }
  return null;
}

export function stepRows(detail: AppPlanDetail, now: number): StepRow[] {
  const ordered = orderedStages(detail);
  const attempts = attemptsByStage(detail.attempts);
  const agents = new Map(detail.agents.map((a) => [a.agent_id, a]));
  return ordered.map((stage, i) => {
    const attempt = attempts.get(stage.id) ?? null;
    const agent = attempt?.agent_id ? agents.get(attempt.agent_id) : undefined;
    const brief = detail.briefs.some((b) => b.stage_id === stage.id);
    const proposed = !stage.accepted;
    const mark: Mark = proposed
      ? 'offline'
      : stage.status === 'done'
        ? 'done'
        : stage.status === 'failed'
          ? 'failed'
          : stage.status === 'blocked'
            ? brief
              ? 'blocking'
              : 'soon'
            : stage.status === 'running'
              ? 'live'
              : stage.status === 'skipped'
                ? 'offline'
                : 'waiting';
    const statusWord = proposed ? 'Proposed' : stage.status === 'blocked' && brief ? 'Needs you' : STEP_WORD[stage.status];
    return {
      stageId: stage.id,
      number: i + 1,
      title: stage.title,
      kind: stage.kind,
      status: stage.status,
      proposed,
      mark,
      statusWord,
      progress: progressLabel(stage),
      worker: agent?.title ?? attempt?.agent_id ?? null,
      agentId: attempt?.agent_id ?? null,
      paneId: agent?.pane_id ?? null,
      attempt,
      waits: stepWaits(stage, ordered, detail, attempt, now),
      running: attempt && active(attempt) ? since(attempt.started_at, now) : null,
    };
  });
}

/** One segment per accepted step, for the header bar (the logo's language: done solid, pending dim). */
export function segments(rows: readonly StepRow[]): ('done' | 'running' | 'failed' | 'pending')[] {
  return rows
    .filter((r) => !r.proposed)
    .map((r) => (r.status === 'done' || r.status === 'skipped' ? 'done' : r.status === 'failed' ? 'failed' : r.status === 'running' || r.status === 'blocked' ? 'running' : 'pending'));
}

/** The plan's land brief: Land opens it (its preview and confirm live in the brief). */
export const landBrief = (briefs: readonly Brief[]): Brief | null => briefs.find((b) => b.kind === LAND_BRIEF_KIND) ?? null;

/** The plan header's status line: mark word, steps done, home. */
export function planHeader(detail: AppPlanDetail, card: AppPlanCard | null, homeName: string | null): { mark: Mark; line: string } {
  const rows = detail.stages;
  const done = rows.filter((s) => s.accepted && (s.status === 'done' || s.status === 'skipped')).length;
  const total = rows.filter((s) => s.accepted).length;
  const status = card
    ? planStatus(card)
    : planStatus({
        run_id: detail.run.id,
        title: detail.run.title,
        kind: detail.run.kind ?? 'plan',
        status: detail.run.status,
        paused: detail.run.paused,
        needs_you: detail.briefs.length,
        stages_proposed: rows.filter((s) => !s.accepted).length,
        stages_done: done,
        stages_total: total,
        attempts_running: detail.attempts.filter(active).length,
        workspace_id: '',
      });
  return { mark: status.mark, line: [status.word, `${done}/${total}`, homeName].filter(Boolean).join(' · ') };
}

// ------------------------------------------------------------ checks

const CHECK_WORD: Record<CheckState, string> = { running: 'Running', pass: 'Passed', fail: 'Failed', timeout: 'Timed out', cancelled: 'Cancelled', interrupted: 'Interrupted' };

/** A running check that waits for a slot of this PC or of its check host. */
export const checkQueued = (c: Check) => c.status === 'running' && (!!c.waiting_for || !!c.host_wait);

export function checkMark(c: Check): Mark {
  if (c.status === 'running') return checkQueued(c) ? 'waiting' : 'live';
  if (c.status === 'pass') return 'done';
  if (c.status === 'fail' || c.status === 'timeout') return 'failed';
  return 'offline';
}

export const checkWord = (c: Check) => (checkQueued(c) ? 'Waiting' : CHECK_WORD[c.status]);

/** What the check is: "Verify plan", "After landing", "affected check". */
export function checkTitle(c: Check): string {
  if (c.purpose === 'final-verification') return 'Verify plan';
  if (c.purpose === 'after-landing') return 'After landing';
  return c.level ? `${c.level} check` : 'Check';
}

/** How long it ran, or runs so far. */
export function checkDuration(c: Check, now: number): string {
  if (typeof c.duration_ms === 'number') return duration(c.duration_ms);
  return duration(now - journalAt(c.started_at));
}

/** The command a running check is on. */
export function currentCommand(c: Check): string | null {
  const done = c.results?.length ?? 0;
  return c.commands[done]?.command ?? null;
}

/** The row's second line: why it failed, what runs, what it waits for. */
export function checkLine(c: Check): string {
  if (c.status === 'running') {
    if (c.host_wait) return `waits for ${c.host_wait.host}: ${c.host_wait.reason}`;
    if (c.waiting_for) return c.waiting_for;
    const done = c.results?.length ?? 0;
    return `${currentCommand(c) ?? 'starting'} (${Math.min(done + 1, c.commands.length)}/${c.commands.length})`;
  }
  const parts = [c.failing_command, c.memory_limit_hit ? `out of memory: ${c.memory_limit_hit}` : null, c.remote ? `on ${c.remote.host}` : null];
  if (c.status === 'pass') return [`${c.commands.length} command${c.commands.length === 1 ? '' : 's'}`, c.remote ? `on ${c.remote.host}` : null].filter(Boolean).join(' · ');
  return parts.filter(Boolean).join(' · ') || CHECK_WORD[c.status];
}

export interface CommandRow {
  index: number;
  command: string;
  status: CheckState | 'pending';
  duration: string | null;
  detail: string | null;
  host: string | null;
}

export function commandRows(c: Check, now: number): CommandRow[] {
  const results = new Map((c.results ?? []).map((r) => [r.index, r]));
  const runningAt = c.status === 'running' && !checkQueued(c) ? (c.results?.length ?? 0) : -1;
  return c.commands.map((cmd, index) => {
    const r = results.get(index);
    const status: CommandRow['status'] = r ? r.status : index === runningAt ? 'running' : 'pending';
    const ran = r ? duration(r.duration_ms) : index === runningAt ? duration(now - journalAt(c.started_at) - [...results.values()].reduce((n, x) => n + x.duration_ms, 0)) : null;
    return { index, command: cmd.command, status, duration: ran, detail: r?.detail ?? null, host: r?.host ?? null };
  });
}

const FAILING = /\b(error|errors|failed|failure|failures|panicked|fatal|FAIL|assert\w*)\b|✕|✗/i;
/**
 * The daemon's own preamble lines in a check log: the check's header, its base commit and the
 * folder each command runs in (a local path, nothing a phone needs).
 */
const PREAMBLE = /^# (check \S+ \(|SAMBL_BASE=|in [A-Za-z]:[\\/]|in \/)/;
/** At most this many failing lines on top. */
export const FAILING_MAX = 8;

/**
 * The log tail of a check (`last_lines`), and for a failure the lines that say what failed, put on
 * top (app-design, "Checks": "the first failing lines on top").
 */
export function checkTail(c: Check): { failing: string[]; tail: string[] } {
  const tail = (c.last_lines ?? '')
    .replace(/\r/g, '')
    .split('\n')
    .filter((line) => !PREAMBLE.test(line));
  while (tail.length && !tail[0]!.trim()) tail.shift();
  while (tail.length && !tail.at(-1)!.trim()) tail.pop();
  const failed = c.status === 'fail' || c.status === 'timeout';
  // Output lines only: not the echoed command (`$ …`) nor the daemon's notes (`# …`).
  const failing = failed ? tail.filter((line) => !/^[$#] /.test(line) && FAILING.test(line)).slice(0, FAILING_MAX) : [];
  return { failing, tail };
}

export interface CheckRow {
  key: string;
  homeId: string;
  check: Check;
  mark: Mark;
  title: string;
  line: string;
  word: string;
  /** "4m", or "8m ago" for a finished one in the check list. */
  time: string;
}

export interface CheckSection {
  key: 'running' | 'queued' | 'recent';
  title: string;
  rows: CheckRow[];
}

export function checkRow(homeId: string, card: AppCheckCard, now: number, showHome: string | null): CheckRow {
  const c = card.check;
  const what = [checkTitle(c), card.stage_title ?? null, card.run_title, showHome].filter(Boolean).join(' · ');
  const finishedAt = journalAt(c.finished_at ?? undefined);
  return {
    key: `${homeId}|${c.id}`,
    homeId,
    check: c,
    mark: checkMark(c),
    title: what,
    line: checkLine(c),
    word: checkWord(c),
    time: c.status === 'running' ? checkDuration(c, now) : finishedAt ? `${duration(now - finishedAt)} ago` : checkDuration(c, now),
  };
}

/** The Checks segment (app-design, "Checks"): running, queued, then recent results, across homes. */
export function checkSections(homes: readonly { homeId: string; homeName: string; checks: readonly AppCheckCard[] }[], filter: string, now: number): CheckSection[] {
  const several = homes.length > 1;
  const running: CheckRow[] = [];
  const queued: CheckRow[] = [];
  const recent: CheckRow[] = [];
  for (const { homeId, homeName, checks } of homes) {
    if (filter !== 'all' && filter !== homeId) continue;
    for (const card of checks) {
      const row = checkRow(homeId, card, now, several ? homeName : null);
      (card.check.status !== 'running' ? recent : checkQueued(card.check) ? queued : running).push(row);
    }
  }
  recent.sort((a, b) => journalAt(b.check.finished_at ?? b.check.started_at) - journalAt(a.check.finished_at ?? a.check.started_at));
  return [
    { key: 'running' as const, title: 'Running', rows: running },
    { key: 'queued' as const, title: 'Queued', rows: queued },
    { key: 'recent' as const, title: 'Recent', rows: recent },
  ].filter((s) => s.rows.length);
}

/** Failed checks in the list (the segment chip's red count). */
export const failedChecks = (sections: readonly CheckSection[]) => sections.reduce((n, s) => n + s.rows.filter((r) => r.mark === 'failed').length, 0);

// ------------------------------------------------------------ agents

export interface AgentRow {
  key: string;
  homeId: string;
  agentId: string;
  paneId: string;
  runId: string;
  role: AppAgentCard['role'];
  title: string;
  /** "orchestrator", "worker · Replace literals"… */
  roleLabel: string;
  mark: Mark;
  /** Working, Waiting, Waits on you, Sleeping, Idle. */
  activity: string;
  /** The brief it waits on, or since when it works or waits; for a sleeping one, how to wake it. */
  line: string | null;
  sleeping: boolean;
  /** Its plan's (or session's) title, for search. */
  runTitle: string;
  /** Its home's name, for search. */
  homeName: string;
  /** The agent CLI ("claude", "omp"), when the daemon says. */
  cli: string | null;
  /** The label of the Claude account its pane runs under; the daemon names it only while several are enabled. */
  account: string | null;
}

export interface AgentGroup {
  key: string;
  title: string;
  rows: AgentRow[];
}

const ROLE_LABEL: Record<AppAgentCard['role'], string> = { coordinator: 'Coordinator', orchestrator: 'orchestrator', worker: 'worker', session: 'session' };

/** The open brief an agent waits on (asked by it, or typed into its pane). */
export function waitingBrief(agent: Pick<AppAgentCard, 'agent_id' | 'pane_id'>, briefs: readonly Brief[]): Brief | null {
  return briefs.find((b) => b.from === agent.agent_id || (!!b.pane_id && b.pane_id === agent.pane_id)) ?? null;
}

/** A sleeping agent's line: a chat message wakes it as well as Wake does. */
export const SLEEPING_LINE = 'Asleep: Wake it, or send it a chat message';

export function agentRow(homeId: string, agent: AppAgentCard, briefs: readonly Brief[], now: number, homeName = ''): AgentRow {
  const brief = waitingBrief(agent, briefs);
  let mark: Mark = 'waiting';
  let activity = 'Idle';
  let line: string | null = null;
  const ago = agent.activity_since ? duration(now - agent.activity_since) : null;
  if (brief) {
    mark = 'blocking';
    activity = 'Waits on you';
    line = brief.title;
  } else if (agent.sleeping) {
    mark = 'offline';
    activity = 'Sleeping';
    line = SLEEPING_LINE;
  } else if (agent.activity === 'working') {
    mark = 'live';
    activity = 'Working';
    line = ago ? `for ${ago}` : null;
  } else if (agent.activity === 'waiting') {
    activity = 'Waiting';
    line = ago ? `for ${ago}` : null;
  }
  return {
    key: `${homeId}|${agent.agent_id}`,
    homeId,
    agentId: agent.agent_id,
    paneId: agent.pane_id,
    runId: agent.run_id,
    role: agent.role,
    title: agent.title || ROLE_LABEL[agent.role],
    roleLabel: ROLE_LABEL[agent.role],
    mark,
    activity,
    line,
    sleeping: !!agent.sleeping,
    runTitle: agent.run_title,
    homeName,
    cli: typeof agent.cli === 'string' ? agent.cli : null,
    account: typeof agent.claude_account === 'string' && agent.claude_account ? agent.claude_account : null,
  };
}

const ACCOUNT_SOURCE: Record<ClaudeAccountSource, string> = {
  plan: 'set on this plan',
  'parent-plan': 'from parent plan',
  workspace: 'from workspace',
  global: 'from global default',
  default: 'default account',
};

/** The plan screen's account line: "Claude account: Work (from workspace) · stays on it"; null when the daemon names none (one account enabled). */
export function accountLine(account: AppClaudeAccount | null | undefined): string | null {
  if (!account) return null;
  const source = ACCOUNT_SOURCE[account.source] ?? account.source;
  return `Claude account: ${account.label || account.id} (${source})${account.stay ? ' · stays on it' : ''}`;
}

const ROLE_ORDER: Record<AppAgentCard['role'], number> = { orchestrator: 0, worker: 1, coordinator: 2, session: 3 };

/**
 * Every live agent grouped by plan (app-design, "Agents list"): each plan's orchestrator then its
 * workers, then the Coordinators, then sessions; with several homes the group names its home.
 */
export function agentGroups(homes: readonly HomeChat[], filter: string, now: number): AgentGroup[] {
  const several = homes.length > 1;
  const plans: AgentGroup[] = [];
  const coordinators: AgentGroup = { key: 'coordinator', title: 'Coordinator', rows: [] };
  const sessions: AgentGroup = { key: 'sessions', title: 'Sessions', rows: [] };
  for (const { homeId, homeName, state } of homes) {
    if (filter !== 'all' && filter !== homeId) continue;
    const briefs = state.data.reads.inbox.data?.briefs ?? [];
    const byRun = new Map<string, AgentGroup>();
    for (const agent of state.data.reads.agents.data?.agents ?? []) {
      const row = agentRow(homeId, agent, briefs, now, homeName);
      if (agent.role === 'coordinator') coordinators.rows.push(row);
      else if (agent.role === 'session') sessions.rows.push(row);
      else {
        let group = byRun.get(agent.run_id);
        if (!group) {
          group = { key: `${homeId}|${agent.run_id}`, title: several ? `${agent.run_title} · ${homeName}` : agent.run_title, rows: [] };
          byRun.set(agent.run_id, group);
          plans.push(group);
        }
        group.rows.push(row);
      }
    }
  }
  for (const g of plans) g.rows = stableSort(g.rows, (a, b) => ROLE_ORDER[a.role] - ROLE_ORDER[b.role]);
  return [...plans, coordinators, sessions].filter((g) => g.rows.length);
}

/**
 * The Agents search (app-design, "Agents list"): every word of `query` in the agent's plan title,
 * its pane title (a worker's names its step), its role, its CLI or its home; case and accents
 * ignored. Groups keep their order and lose rows that miss; empty groups go.
 */
export function searchAgents(groups: readonly AgentGroup[], query: string): AgentGroup[] {
  const words = fold(query).split(/\s+/).filter(Boolean);
  if (!words.length) return [...groups];
  const hit = (row: AgentRow) => {
    const text = fold([row.runTitle, row.title, row.roleLabel, row.role, row.cli ?? '', row.homeName, row.activity].join(' '));
    return words.every((w) => text.includes(w));
  };
  return groups.map((g) => ({ ...g, rows: g.rows.filter(hit) })).filter((g) => g.rows.length);
}

const fold = (text: string) => text.normalize('NFD').replace(/[\u0300-\u036f]/g, '').toLowerCase();

export const agentCount = (groups: readonly AgentGroup[]) => groups.reduce((n, g) => n + g.rows.length, 0);

// ------------------------------------------------------------ actions

/**
 * What this device may do (docs/remote-access.md, "What a phone may do"): any paired phone accepts
 * or rejects a proposed step, opens a land brief and sets the keep pin; Pause, check Cancel and
 * Rerun, Sleep and Wake are terminal-level and show only with "Allow terminal input" on. Nothing
 * while not live.
 */
export interface Allowed {
  accept: boolean;
  reject: boolean;
  land: boolean;
  pause: boolean;
  checks: boolean;
  panes: boolean;
  keep: boolean;
}

export function allowed(terminal: boolean, live: boolean): Allowed {
  return { accept: live, reject: live, land: true, pause: live && terminal, checks: live && terminal, panes: live && terminal, keep: live };
}

export const acceptStep = (runId: string, stageId: string): Command => ({ kind: 'plan-accept-proposed', run_id: runId, stage_id: stageId });
export const rejectStep = (runId: string, stageId: string): Command => ({ kind: 'plan-remove-stage', run_id: runId, stage_id: stageId });
export const setPaused = (runId: string, paused: boolean): Command => ({ kind: 'run-set-paused', run_id: runId, paused });
/** The keep pin (`run-set-kept`, phone-level: archives and deletes nothing, so any paired phone may set it). */
export const setKept = (runId: string, kept: boolean): Command => ({ kind: 'run-set-kept', run_id: runId, kept });
/** What the keep pin does, for the pin mark and the toggle. */
export const KEPT_HINT = 'Kept: archive suggestions and automatic cleanup skip this plan';
export const cancelCheck = (checkId: string): Command => ({ kind: 'check-cancel', check_id: checkId });
export const rerunCheck = (checkId: string): Command => ({ kind: 'check-rerun', check_id: checkId });
export const sleepPane = (paneId: string): Command => ({ kind: 'pane-sleep', pane_id: paneId });
/** Wakes a sleeping pane: resumes its conversation, or with `fresh` starts a new one in it. */
export const wakePane = (paneId: string, fresh = false): Command => ({ kind: 'pane-wake', pane_id: paneId, ...(fresh ? { fresh: true } : {}) });
/** The daemon refused Wake because the pane has no conversation to resume: a fresh one may start. */
export const cannotResume = (error: string | undefined) => !!error && /no conversation to resume|--fresh/.test(error);
/** A proposed step's new title and spec (`plan-edit-stage`, terminal-level; both sent, so neither reverts). */
export const editStep = (runId: string, stageId: string, title: string, spec: string): Command => ({ kind: 'plan-edit-stage', run_id: runId, stage_id: stageId, title: title.trim(), spec });
/** Stops an agent and closes its pane (`agent-kill`, terminal-level). */
export const killAgent = (agentId: string): Command => ({ kind: 'agent-kill', agent_id: agentId });

// ------------------------------------------------------------ links

/** A plan's screen. */
export const planHref = (homeId: string, runId: string) => ({ pathname: '/plan/[run]' as const, params: { run: runId, home: homeId } });
/** A step's screen (deep link `/plan/<run>/step/<stage>`). */
export const stepHref = (homeId: string, runId: string, stageId: string) => ({ pathname: '/plan/[run]/step/[stage]' as const, params: { run: runId, stage: stageId, home: homeId } });
/** A check's screen; `run` lets it find the check in its plan's detail as well as in the check list. */
export const checkHref = (homeId: string, checkId: string, runId?: string) => ({ pathname: '/check/[id]' as const, params: { id: checkId, home: homeId, ...(runId ? { run: runId } : {}) } });
/** An agent's terminal (deep link `/pane/<pane id>`, the Live terminals stage's screen). */
export const paneHref = (homeId: string, paneId: string) => ({ pathname: '/pane/[id]' as const, params: { id: paneId, home: homeId } });
/** The inbox opening a brief (`/?brief=<id>&home=<home id>`; the Inbox opens it as that brief). */
export const briefHref = (homeId: string, briefId: string) => ({ pathname: '/' as const, params: { brief: briefId, home: homeId } });
