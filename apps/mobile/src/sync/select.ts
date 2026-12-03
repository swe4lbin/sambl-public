/*
 * Selectors over a home's sync state. Reads keep unchanged rows' objects
 * (share.ts), so a selector for one row returns the same reference until an
 * event touches that row; list selectors return id arrays, compared
 * shallowly by useSyncSelector.
 */
import type { AppAgentCard, AppChecks, AppConversation, AppPlanCard, AppPlanDetail, Brief } from '@/wire/app';
import type { OutboxItem } from './outbox';
import { pageKey, type SyncState, type SyncStatus } from './types';

const byIdCache = new WeakMap<readonly { id: string }[], Map<string, unknown>>();

function indexById<T extends { id: string }>(rows: readonly T[]): Map<string, T> {
  let map = byIdCache.get(rows) as Map<string, T> | undefined;
  if (!map) {
    map = new Map(rows.map((r) => [r.id, r]));
    byIdCache.set(rows, map);
  }
  return map;
}

/** Briefs the user answered from this phone, while the inbox has not caught up. */
function answeredHere(outbox: readonly OutboxItem[]): Set<string> {
  return new Set(outbox.filter((i) => i.kind === 'answer' && i.state === 'answered' && i.briefId).map((i) => i.briefId as string));
}

/** The open briefs' ids, in the inbox's order (most urgent, then newest). */
export function inboxBriefIds(s: SyncState): string[] {
  const briefs = s.data.reads.inbox.data?.briefs ?? [];
  const answered = answeredHere(s.outbox);
  return briefs.filter((b) => !answered.has(b.id)).map((b) => b.id);
}

export const briefById = (id: string) => (s: SyncState): Brief | null => {
  const briefs = s.data.reads.inbox.data?.briefs;
  return briefs ? (indexById(briefs).get(id) ?? null) : null;
};

/** A brief answer of this phone that is still on its way or failed, for the row's state. */
export const pendingAnswer = (briefId: string) => (s: SyncState): OutboxItem | null =>
  s.outbox.findLast((i) => i.kind === 'answer' && i.briefId === briefId && i.state !== 'answered') ?? null;

export const conversationIds = (s: SyncState): string[] => (s.data.reads.conversations.data?.conversations ?? []).map((c) => c.run_id);

export const conversationByRun = (runId: string) => (s: SyncState): AppConversation | null =>
  s.data.reads.conversations.data?.conversations.find((c) => c.run_id === runId) ?? null;

export const planIds = (s: SyncState): string[] => (s.data.reads.plans.data?.plans ?? []).map((p) => p.run_id);

export const planByRun = (runId: string) => (s: SyncState): AppPlanCard | null =>
  s.data.reads.plans.data?.plans.find((p) => p.run_id === runId) ?? null;

export const agentIds = (s: SyncState): string[] => (s.data.reads.agents.data?.agents ?? []).map((a) => a.agent_id);

export const agentById = (agentId: string) => (s: SyncState): AppAgentCard | null =>
  s.data.reads.agents.data?.agents.find((a) => a.agent_id === agentId) ?? null;

/** A conversation's newest page as last read. */
export const chatPage = (runId: string, withRecipient: string | null = null) => (s: SyncState) => s.data.messages[pageKey(runId, withRecipient)]?.data ?? null;

/** This phone's messages to a conversation that the page does not show yet, or whose state the bubble needs. */
export const outboxFor = (runId: string) => (s: SyncState): OutboxItem[] => s.outbox.filter((i) => i.kind === 'message' && i.runId === runId);

/** Whether anything is on screen for the home: a read loaded now or from the cache. */
export const hasData = (s: SyncState) => Object.values(s.data.reads).some((slot) => slot.data !== null);

/** Shallow equality of arrays (id lists). */
export function sameItems<T>(a: readonly T[], b: readonly T[]): boolean {
  return a === b || (a.length === b.length && a.every((v, i) => Object.is(v, b[i])));
}

// ------------------------------------------------------------ the connection line

export interface ConnectionLine {
  testID: string;
  text: string;
  detail?: string;
  /** The mark: hollow offline, amber waiting, red failed. */
  mark: 'offline' | 'waiting' | 'failed' | 'live';
  retry: boolean;
}

/** A short blip shows nothing: the line waits this long (app-design, "Offline and reconnecting"). */
export const QUIET_MS = 2_000;
/** "Back online" shows this long after a reconnect. */
export const BACK_ONLINE_MS = 1_000;

const clock = (at: number) => {
  const d = new Date(at);
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
};

/** The one line every tab shows for a home that runs an older Sambl (no app API). */
export const OUTDATED_TEXT = 'This computer runs an older Sambl. Most screens appear after it is updated.';

/**
 * The line under the header for one home, or null. Honest (it says what is
 * wrong and how old the data is) but quiet (nothing for a blip of under 2 s,
 * no line while live).
 */
export function connectionLine(s: Pick<SyncState, 'status' | 'since' | 'retryAt' | 'error' | 'data'>, homeName: string, now: number, wasDown = false): ConnectionLine | null {
  const status: SyncStatus = s.status;
  const age = s.data.liveAt ? ` Showing what Sambl had at ${clock(s.data.liveAt)}.` : '';
  switch (status) {
    case 'live':
      return wasDown && now - s.since < BACK_ONLINE_MS ? { testID: 'banner-back-online', text: 'Back online', mark: 'live', retry: false } : null;
    case 'offline':
      return { testID: 'banner-offline', text: `You're offline.${age}`, mark: 'offline', retry: false };
    case 'connecting':
    case 'reconnecting': {
      if (now - s.since < QUIET_MS) return null;
      const secs = s.retryAt ? Math.max(1, Math.ceil((s.retryAt - now) / 1000)) : null;
      const verb = status === 'connecting' ? 'Connecting to' : 'Reconnecting to';
      return { testID: 'banner-reconnecting', text: `${verb} ${homeName}…${secs ? ` (${secs} s)` : ''}`, detail: age.trim() || undefined, mark: 'waiting', retry: false };
    }
    case 'unreachable':
      return {
        testID: 'banner-unreachable',
        text: `${homeName} isn't answering${s.data.liveAt ? ` since ${clock(s.data.liveAt)}` : ''}`,
        detail: 'Tailscale on? Computer awake?',
        mark: 'offline',
        retry: true,
      };
    case 'protocol':
      return { testID: 'banner-protocol', text: `Update Sambl on ${homeName}`, detail: s.error ?? undefined, mark: 'failed', retry: true };
    case 'outdated':
      return { testID: 'banner-outdated', text: OUTDATED_TEXT, detail: `${homeName} stays paired and comes up by itself once its Sambl is updated and restarted.`, mark: 'offline', retry: true };
    default:
      // paused: the app is not on screen; refused: the pairing screen says it.
      return null;
  }
}

// ------------------------------------------------------------ views (plan detail, check list)

/** The path of a plan's detail view (`GET /app/plans/<run>`). */
export const planPath = (runId: string) => `plans/${encodeURIComponent(runId)}`;
export const CHECKS_PATH = 'checks';

export const viewSlot = (path: string) => (s: SyncState) => s.data.views?.[path] ?? null;

export const planDetail = (runId: string) => (s: SyncState): AppPlanDetail | null => (s.data.views?.[planPath(runId)]?.data as AppPlanDetail | null | undefined) ?? null;

export const checkList = (s: SyncState): AppChecks | null => (s.data.views?.[CHECKS_PATH]?.data as AppChecks | null | undefined) ?? null;

/** Whether this device may type into terminals: terminal-level actions (Pause, Sleep, Cancel) show only then. */
export const terminalAllowed = (s: SyncState) => !!s.whoami?.allow_terminal_input;
