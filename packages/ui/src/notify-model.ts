/**
 * notify-model: when an agent that finished its turn (a `waiting` attention
 * item) or a new brief becomes a desktop notification. Pure apart from the
 * injected environment, so tests drive it with a fake clock and a mocked API.
 *
 * - One notification per item or brief id, never for ones already there
 *   when the UI started (they were raised while it was closed).
 * - Only when it helps: a waiting agent while the window is not focused, or
 *   it is focused but the agent's pane is not visible; a brief only while
 *   the window is not focused. Judged when the notification would go out.
 * - None for an item cleared (or a brief answered) within the grace period
 *   (about 3 s), nor for a waiting item while a claude-dialog item for the
 *   same pane is open (that item is the one to look at).
 * - Bursts coalesce: arrivals within a few seconds of each other make one
 *   "3 agents finished" or "3 briefs need you" notification; its click opens
 *   the first question (or the most urgent brief), else the first item.
 * - Briefs: only open ones for the user (not those with the orchestrator)
 *   that are blocking or soon; a waiting agent's projected brief is left to
 *   the waiting notification, and a Claude Code dialog's to the permission
 *   brief it is linked with. A click opens the brief in context.
 * - Settings: questions, replies and briefs can each be turned off, and
 *   quiet hours hold every notification back (they are dropped, not queued).
 * - Title: the agent and Question or Replied, or the brief's urgency and who
 *   asks; body: the waiting item's label (the agent's TL;DR, or the end of
 *   its last message) on one line, its end kept when long, or the brief's
 *   title, capped.
 *   Nothing more of the transcript is ever shown.
 */
import { CLAUDE_DIALOG, WAITING, waitingExcerpt, type AttentionItem } from './attention-model';
import { URGENCY_LABEL, URGENCY_RANK, isOpenForUser, type Brief } from './briefs-model';
import type { QuietHours } from './wire/snapshot';

/** What a notification click opens: the agent's terminal (the same target as Reply), or a brief in context. */
export type NotifyTarget = Pick<AttentionItem, 'runId' | 'agentId' | 'paneId' | 'stageId' | 'attemptId'> & { briefId?: string };

export interface Toast {
  title: string;
  body: string;
  target: NotifyTarget;
  /** The waiting items or briefs it stands for. */
  ids: string[];
}

/** GlobalSettings.notifications as the notifiers read it. */
export interface NotifySettings { questions: boolean; replies: boolean; briefs?: boolean; quiet_hours?: QuietHours | null }

export interface NotifyEnv {
  now(): number;
  /** The Sambl window has focus. */
  focused(): boolean;
  /** The agent's pane is on screen (its session, Plan view or terminal board). */
  paneVisible(item: AttentionItem): boolean;
  settings(): NotifySettings;
  /** "Orchestrator of Checkout", "Fix login", "Worker of Build parser". */
  agentName(item: AttentionItem): string;
  show(toast: Toast): void;
}

export const NOTIFY_GRACE_MS = 3_000;
/** Longest a burst is held back while more keep arriving. */
export const NOTIFY_MAX_HOLD_MS = 8_000;
export const NOTIFY_BODY_MAX = 120;
const MINUTES_PER_DAY = 24 * 60;

/** The first non-blank line of a brief's title or a list of names, capped. */
export function notifyBody(label: string, max = NOTIFY_BODY_MAX): string {
  const line = label.split(/\r?\n/).map((part) => part.trim()).find(Boolean) ?? '';
  return line.length > max ? `${line.slice(0, max - 1).trimEnd()}…` : line;
}

/** A waiting item's label as a body: on one line, and when long its end (the question) from a word boundary, after a "…". */
export function notifyExcerpt(label: string, max = NOTIFY_BODY_MAX): string {
  return waitingExcerpt(label, max);
}

/** Whether `at` (epoch ms) falls in the quiet hours, in local time. Start after end spans midnight; equal is off. */
export function inQuietHours(quiet: Pick<QuietHours, 'start_minute' | 'end_minute'> | null | undefined, at: number): boolean {
  if (!quiet) return false;
  const start = ((quiet.start_minute % MINUTES_PER_DAY) + MINUTES_PER_DAY) % MINUTES_PER_DAY;
  const end = ((quiet.end_minute % MINUTES_PER_DAY) + MINUTES_PER_DAY) % MINUTES_PER_DAY;
  if (start === end) return false;
  const date = new Date(at);
  const minute = date.getHours() * 60 + date.getMinutes();
  return start < end ? minute >= start && minute < end : minute >= start || minute < end;
}

/** "22:00" for 1320 minutes. */
export function formatMinute(minute: number): string {
  const m = ((Math.round(minute) % MINUTES_PER_DAY) + MINUTES_PER_DAY) % MINUTES_PER_DAY;
  return `${String(Math.floor(m / 60)).padStart(2, '0')}:${String(m % 60).padStart(2, '0')}`;
}

/** Minutes after midnight for "22:00" (a time input's value); null for anything else. */
export function parseMinute(value: string): number | null {
  const match = /^(\d{1,2}):(\d{2})$/.exec(value.trim());
  if (!match) return null;
  const hours = Number(match[1]);
  const minutes = Number(match[2]);
  return hours < 24 && minutes < 60 ? hours * 60 + minutes : null;
}

const toneLabel = (item: AttentionItem) => (item.waiting === 'replied' ? 'Replied' : 'Question');

export const targetOf = (item: AttentionItem): NotifyTarget => ({
  runId: item.runId, agentId: item.agentId, paneId: item.paneId, stageId: item.stageId, attemptId: item.attemptId,
});

/**
 * Arrivals held for the grace period and released in bursts. The first
 * update only records what is already there; an id that goes away is
 * forgotten, so its next arrival (an agent's next turn-end) counts again.
 */
class Arrivals<T extends { id: string }> {
  private readonly seen = new Set<string>();
  private readonly pending = new Map<string, { item: T; at: number }>();
  private started = false;

  constructor(private readonly graceMs: number, private readonly maxHoldMs: number) {}

  update(present: readonly T[], now: number): void {
    const ids = new Set(present.map((item) => item.id));
    // Gone within the grace: answered or went on, nothing to tell.
    for (const id of [...this.pending.keys()]) if (!ids.has(id)) this.pending.delete(id);
    const first = !this.started;
    this.started = true;
    for (const item of present) {
      if (this.seen.has(item.id)) {
        const held = this.pending.get(item.id);
        if (held) this.pending.set(item.id, { item, at: held.at });
        continue;
      }
      this.seen.add(item.id);
      if (!first) this.pending.set(item.id, { item, at: now });
    }
    for (const id of [...this.seen]) if (!ids.has(id)) this.seen.delete(id);
  }

  /** What is due now: once arrivals have been quiet for the grace period, or the oldest was held too long. */
  take(now: number): T[] {
    if (!this.pending.size) return [];
    const arrivals = [...this.pending.values()].map((entry) => entry.at);
    const quiet = now - Math.max(...arrivals) >= this.graceMs;
    const heldTooLong = now - Math.min(...arrivals) >= this.maxHoldMs;
    if (!quiet && !heldTooLong) return [];
    const due = [...this.pending.values()].filter((entry) => now - entry.at >= this.graceMs).map((entry) => entry.item);
    for (const item of due) this.pending.delete(item.id);
    return due;
  }
}

export class WaitingNotifier {
  private readonly arrivals: Arrivals<AttentionItem>;
  private attention: readonly AttentionItem[] = [];

  constructor(private readonly env: NotifyEnv, graceMs = NOTIFY_GRACE_MS, maxHoldMs = NOTIFY_MAX_HOLD_MS) {
    this.arrivals = new Arrivals(graceMs, maxHoldMs);
  }

  /** The attention queue changed (every snapshot). */
  update(attention: readonly AttentionItem[]): void {
    this.attention = attention;
    // A waiting worker is its orchestrator's to answer first.
    this.arrivals.update(attention.filter((item) => item.kind === WAITING && !item.withOrchestrator), this.env.now());
    this.tick();
  }

  /** Send what is due: called on a timer and after every update. */
  tick(): void {
    const now = this.env.now();
    const due = this.arrivals.take(now);
    if (!due.length) return;
    const settings = this.env.settings();
    if (inQuietHours(settings.quiet_hours, now)) return;
    const focused = this.env.focused();
    const tell = due.filter((item) => (item.waiting === 'replied' ? settings.replies : settings.questions)
      && !this.dialogOpen(item)
      && !(focused && this.env.paneVisible(item)));
    if (!tell.length) return;
    if (tell.length === 1) {
      const [item] = tell;
      this.env.show({ title: `${this.env.agentName(item)} · ${toneLabel(item)}`, body: notifyExcerpt(item.label), target: targetOf(item), ids: [item.id] });
      return;
    }
    const lead = tell.find((item) => item.waiting !== 'replied') ?? tell[0];
    const questions = tell.filter((item) => item.waiting !== 'replied').length;
    const names = tell.map((item) => this.env.agentName(item));
    this.env.show({
      title: `${tell.length} agents finished${questions ? ` · ${questions} ${questions === 1 ? 'question' : 'questions'}` : ''}`,
      body: notifyBody(listNames(names)),
      target: targetOf(lead),
      ids: tell.map((item) => item.id),
    });
  }

  /** A claude-dialog item is open for the item's pane or agent. */
  private dialogOpen(item: AttentionItem): boolean {
    return this.attention.some((other) => other.kind === CLAUDE_DIALOG
      && ((!!item.paneId && other.id === `claude-dialog-${item.paneId}`) || (!!item.agentId && other.agentId === item.agentId)));
  }
}

const listNames = (names: string[]) => (names.length > 3 ? `${names.slice(0, 3).join(', ')} and ${names.length - 3} more` : names.join(', '));

/**
 * Briefs that may notify: open for the user, blocking or soon. Left out: a
 * waiting agent's projected brief (WaitingNotifier tells about it) and a
 * projected item linked with another open brief (a Claude Code dialog and
 * its permission brief are the same prompt; the permission brief tells).
 */
export function notifiableBriefs(briefs: readonly Brief[], attention: readonly Pick<AttentionItem, 'id' | 'kind'>[]): Brief[] {
  const open = new Set(briefs.filter(isOpenForUser).map((brief) => brief.id));
  return briefs.filter((brief) => isOpenForUser(brief) && brief.urgency !== 'fyi'
    && !(brief.source === 'attention' && attention.some((item) => item.id === brief.id && item.kind === WAITING))
    && !(brief.source === 'attention' && !!brief.linked && open.has(brief.linked)));
}

export const briefTarget = (brief: Brief): NotifyTarget => ({
  runId: brief.run_id ?? undefined, briefId: brief.id, stageId: brief.stage_id ?? undefined, attemptId: brief.attempt_id ?? undefined, paneId: brief.pane_id ?? undefined,
});

export interface BriefNotifyEnv {
  now(): number;
  focused(): boolean;
  settings(): NotifySettings;
  /** Who asks: "Worker of Build parser", "Sambl", a session's title. */
  askerName(brief: Brief): string;
  show(toast: Toast): void;
}

/** Desktop notifications for new blocking and soon briefs while the window is not focused (see the module comment). */
export class BriefNotifier {
  private readonly arrivals: Arrivals<Brief>;

  constructor(private readonly env: BriefNotifyEnv, graceMs = NOTIFY_GRACE_MS, maxHoldMs = NOTIFY_MAX_HOLD_MS) {
    this.arrivals = new Arrivals(graceMs, maxHoldMs);
  }

  /** The briefs or the attention queue changed (every snapshot). */
  update(briefs: readonly Brief[], attention: readonly Pick<AttentionItem, 'id' | 'kind'>[]): void {
    this.arrivals.update(notifiableBriefs(briefs, attention), this.env.now());
    this.tick();
  }

  tick(): void {
    const now = this.env.now();
    const due = this.arrivals.take(now);
    if (!due.length) return;
    const settings = this.env.settings();
    if (settings.briefs === false || inQuietHours(settings.quiet_hours, now) || this.env.focused()) return;
    const tell = [...due].sort((a, b) => URGENCY_RANK[a.urgency] - URGENCY_RANK[b.urgency]);
    const [lead] = tell;
    if (tell.length === 1) {
      this.env.show({ title: `${URGENCY_LABEL[lead.urgency]} · ${this.env.askerName(lead)}`, body: notifyBody(lead.title), target: briefTarget(lead), ids: [lead.id] });
      return;
    }
    const blocking = tell.filter((brief) => brief.urgency === 'blocking').length;
    this.env.show({
      title: `${tell.length} briefs need you${blocking ? ` · ${blocking} blocking` : ''}`,
      body: notifyBody(listNames(tell.map((brief) => brief.title))),
      target: briefTarget(lead),
      ids: tell.map((brief) => brief.id),
    });
  }
}
