import type { RiskyMatch, TestLevel, WorktreeEntry } from './wire/snapshot';

export type { RiskyMatch, WorktreeEntry };

/**
 * attention-model: pure queue logic for the .attn strip. The daemon owns
 * the queue; this mirrors upsert/remove so the UI renders the projection.
 */
export interface AttentionItem {
  id: string;
  label: string;
  cost?: string;
  /** owning run from the daemon; absent = global item */
  runId?: string;
  /** daemon item kind ("question", "landing-conflict", "base-branch", …); absent for older items */
  kind?: string;
  /** repo (relative to the workspace root) a base-branch or landing item is about */
  repo?: string;
  /** branches a base-branch item offers */
  baseCandidates?: BaseCandidate[];
  /** low-disk: free bytes on the worktree volume */
  freeBytes?: number;
  /** low-disk: bytes a new worktree needs, reserve included */
  neededBytes?: number;
  /** low-disk: the largest reclaimable worktrees; stale-worktrees: the ones kept, which Prune removes */
  worktrees?: WorktreeEntry[];
  /** daemon-restarted: the crashed daemon's exit code (Windows codes unsigned) */
  exitCode?: number;
  /** daemon-restarted: the daemon log with the crash's lines */
  logPath?: string;
  /** the attempt the item is about (question, worker-stalled) */
  attemptId?: string;
  /** the agent the item is about (question, worker-stalled, memory-limit) */
  agentId?: string;
  /** worker-stalled, input-held: the last non-blank lines of the pane's screen; claude-dialog: the dialog */
  screenLines?: string[];
  /** input-held: no dialog, prompt or typed text explains the hold, so the screen may be an input box Sambl does not recognise; `input-type-anyway` types the held text */
  typeAnyway?: boolean;
  /** landing-conflict: the resolution stage added for it; waiting: the worker's step; risky-rerun/-ceiling: the held step */
  stageId?: string;
  /** waiting: whether the agent's turn ended with a question (counts toward "needs you") or a plain reply (shows, does not count) */
  waiting?: WaitingTone;
  /** waiting: the agent's pane, which Reply focuses */
  paneId?: string;
  /**
   * With the plan's orchestrator (a waiting worker, a landing conflict): it
   * answers it or escalates it, and the item reaches the user only then or
   * after the escalation time. Not "needs you" until then.
   */
  withOrchestrator?: boolean;
  /** The orchestrator's note when it escalated the item to the user. */
  escalationNote?: string;
  /** risky-rerun / risky-ceiling: the level the risky paths need */
  testLevel?: TestLevel;
  /** risky-rerun / risky-ceiling: the changed files that need it */
  risky?: RiskyMatch[];
  /** after-landing-check: the check that failed */
  checkId?: string;
}

export type WaitingTone = 'question' | 'replied';


export interface BaseCandidate {
  branch: string;
  recommended?: boolean;
  remote_only?: boolean;
  note?: string;
  warning?: string | null;
}

/** Attention kind of checks that failed after a landing: the user picks where the fix stage goes (`check-propose-fix`). */
export const AFTER_LANDING_CHECK = 'after-landing-check';
/** Attention kind of a landing stopped by conflicts with the base branch. */
export const LANDING_CONFLICT = 'landing-conflict';
/** Key of a landing conflict's resolution-stage request: its plan and repo. */
export const resolutionKey = (runId: string, repo?: string | null) => `${runId}\n${repo ?? ''}`;
/** Attention kind of a plan waiting for an explicit base branch. */
export const BASE_BRANCH = 'base-branch';
/** Attention kind of too little free space on the worktree volume. */
export const LOW_DISK = 'low-disk';
/** Attention kind (and id) of the worktrees the sweep keeps; `worktree-prune` removes selected ones. */
export const STALE_WORKTREES = 'stale-worktrees';
/** Attention kind of a daemon its supervisor restarted after a crash; `attention-dismiss` clears it. */
export const DAEMON_RESTARTED = 'daemon-restarted';
/** Attention kind of a pane whose process tree hit its memory limit; `attention-dismiss` clears it. */
export const MEMORY_LIMIT = 'memory-limit';
/** A pane's agent hit a Claude usage limit; the label names the window and its reset time. */
export const USAGE_LIMIT = 'usage-limit';
/** Attention kind of a worker that made no visible progress and did not react to a nudge. */
export const WORKER_STALLED = 'worker-stalled';
/** Attention kind of an attempt running longer than a multiple of its testing level's budget: nothing is stopped; `attention-dismiss` acknowledges it. */
export const OVER_BUDGET = 'over-budget';
/** Attention kind of a Claude Code pane showing one of its own dialogs: nothing is typed into it until it closes. */
export const CLAUDE_DIALOG = 'claude-dialog';
/** Attention kind of an agent pane Sambl holds text for because its screen does not show the idle, empty input box; `screenLines` are its last lines. */
export const INPUT_HELD = 'input-held';
/** Attention kind (`messages-waiting-<pane>`) of messages queued for a sleeping pane that is not woken for them; `pane-wake` delivers them, `attention-dismiss` discards them. */
export const MESSAGES_WAITING = 'messages-waiting';
/** The pane a `messages-waiting` item is about. */
export const messagesWaitingPane = (id: string) => (id.startsWith('messages-waiting-') ? id.slice('messages-waiting-'.length) : null);

/** Attention kind of an agent that finished its turn and waits for the user: `waiting` says Question or Replied. The daemon clears it. */
export const WAITING = 'waiting';

/** A waiting item that reads as a question: it counts toward "needs you"; a Replied one only shows. */
export function isWaitingQuestion(item: Pick<AttentionItem, 'kind' | 'waiting'>): boolean {
  return item.kind === WAITING && item.waiting !== 'replied';
}

/** "Question" or "Replied" for a waiting item. */
export function waitingToneLabel(item: Pick<AttentionItem, 'waiting'>): string {
  return item.waiting === 'replied' ? 'Replied' : 'Question';
}

/**
 * Longest waiting excerpt a need card shows: above the daemon's label cap
 * (300 characters), so an agent's TL;DR or excerpt normally shows whole.
 */
export const WAITING_EXCERPT_MAX = 400;

/**
 * A waiting item's label on one line, capped. The label is the agent's
 * TL;DR, else the end of its last message (paragraphs kept, a cut start
 * marked "…"), so a longer one keeps its end, where the question is: from a
 * word boundary, with one leading "…".
 */
export function waitingExcerpt(label: string | null | undefined, max = WAITING_EXCERPT_MAX): string {
  const text = (label ?? '').split(/\r?\n/).map((line) => line.trim()).filter(Boolean).join(' ');
  if (text.length <= max) return text;
  const from = text.length - (max - 1);
  let end = text.slice(from);
  if (!/\s/.test(text[from - 1])) {
    // Mid-word: start at the next word unless that drops too much.
    const space = end.search(/\s/);
    if (space >= 0 && space < end.length / 3) end = end.slice(space);
  }
  return `…${end.replace(/^[\uDC00-\uDFFF]/, '').trimStart()}`;
}
/** Attention kind of a merge held for risky paths whose worker exited: Rerun at the level they need. */
export const RISKY_RERUN = 'risky-rerun';
/** Attention kind of a merge held for risky paths above the plan's max level: allow the level or accept the risk. */
export const RISKY_CEILING = 'risky-ceiling';

/** Attention kind of a workspace's pending knowledge proposals; its id is `knowledge:<workspace id>`. */
export const KNOWLEDGE_PROPOSALS = 'knowledge-proposals';

/**
 * Attention kind of a workspace whose active knowledge outgrew worker briefs (over 25 entries or 18,000 characters of
 * bodies); its id is `knowledge-size:<workspace id>`. Cleared once back under; dismissing hides it until then.
 */
export const KNOWLEDGE_SIZE = 'knowledge-size';

const KNOWLEDGE_PREFIXES: readonly (readonly [string, string])[] = [[KNOWLEDGE_PROPOSALS, 'knowledge:'], [KNOWLEDGE_SIZE, 'knowledge-size:']];

/** The workspace whose knowledge (pending proposals, its size) an item is about, or null for other items. */
export function knowledgeWorkspaceOf(item: Pick<AttentionItem, 'id' | 'kind'>): string | null {
  for (const [kind, prefix] of KNOWLEDGE_PREFIXES) {
    if (item.kind === kind && item.id.startsWith(prefix)) return item.id.slice(prefix.length) || null;
  }
  return null;
}

/**
 * The action that opens an item's detail panel under the strip, or null for
 * items that act at once: a base-branch choice among offered candidates, low
 * disk space, kept worktrees.
 */
export function attentionDetailAction(item: Pick<AttentionItem, 'kind' | 'runId' | 'baseCandidates' | 'worktrees' | 'screenLines'>): string | null {
  if (item.kind === WORKER_STALLED && item.screenLines?.length) return 'Last screen';
  if (item.kind === CLAUDE_DIALOG && item.screenLines?.length) return 'Show dialog';
  if (item.kind === INPUT_HELD && item.screenLines?.length) return 'Last screen';
  if (item.kind === BASE_BRANCH && item.runId && item.baseCandidates?.length) return 'Choose base';
  if (item.kind === LOW_DISK) return 'Free space';
  if (item.kind === STALE_WORKTREES && item.worktrees?.length) return 'Review';
  return null;
}

/** Recommended candidates first; otherwise the daemon's order. */
export function orderedCandidates(candidates: readonly BaseCandidate[]): BaseCandidate[] {
  return [...candidates.filter((candidate) => candidate.recommended), ...candidates.filter((candidate) => !candidate.recommended)];
}

/** "12.4 GiB", "640 MiB", "—" when not measured. */
export function formatBytes(bytes: number | null | undefined): string {
  if (bytes == null || !Number.isFinite(bytes)) return '—';
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${unit === 0 || value >= 100 ? Math.round(value) : value.toFixed(1)} ${units[unit]}`;
}

const pathKey = (path: string) => path.trim().replaceAll('\\', '/').replace(/\/+$/, '').toLowerCase();

/**
 * Paths of `entries` that `worktree-prune` accepts: only those the
 * stale-worktrees report lists. A low-disk item also lists plan and recycled
 * worker checkouts, which go with their plan instead.
 */
export function prunablePaths(entries: readonly WorktreeEntry[], attention: readonly AttentionItem[]): Set<string> {
  const stale = attention.find((item) => item.kind === STALE_WORKTREES)?.worktrees ?? [];
  const listed = new Set(stale.map((entry) => pathKey(entry.path)));
  return new Set(entries.filter((entry) => listed.has(pathKey(entry.path))).map((entry) => entry.path));
}

export function upsertAttention(list: AttentionItem[], item: AttentionItem): AttentionItem[] {
  const i = list.findIndex((x) => x.id === item.id);
  if (i < 0) return list.concat(item);
  return list.map((x, j) => (j === i ? item : x));
}

export function dismissAttention(list: AttentionItem[], id: string): AttentionItem[] {
  return list.filter((x) => x.id !== id);
}
