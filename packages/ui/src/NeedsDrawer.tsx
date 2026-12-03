import { useEffect, useId, useMemo, useRef, useState, type FormEvent, type KeyboardEvent as ReactKeyboardEvent } from 'react';
import { useShallow } from 'zustand/react/shallow';
import { runLabelOf, workspaceLabelOf } from './run-label';
import { roleOfRun } from './roles-model';
import { WAKE_PREVIOUS_KEY, findOrchestrator, paneActivityState, usePool, type PoolState } from './store';
import {
  AFTER_LANDING_CHECK, BASE_BRANCH, CLAUDE_DIALOG, DAEMON_RESTARTED, INPUT_HELD, KNOWLEDGE_PROPOSALS, KNOWLEDGE_SIZE, LANDING_CONFLICT, LOW_DISK, MEMORY_LIMIT, MESSAGES_WAITING, OVER_BUDGET, RISKY_CEILING, RISKY_RERUN, STALE_WORKTREES, WAITING, WORKER_STALLED, attentionDetailAction, formatBytes, knowledgeWorkspaceOf, messagesWaitingPane, orderedCandidates, prunablePaths, resolutionKey,
  type AttentionItem, type WorktreeEntry,
} from './attention-model';
import { PAUSED_START_HINT, countsAsNeed, isUpdate, needsYouLabel, stagesForRun, type NeedItem, type NeedKind } from './plan-status';
import { BranchPicker } from './BranchPicker';
import { candidateBranch, suggestedBranch, useRepoBranches } from './branch-model';
import { SESSION_DIRTY_CHECKOUT, openSessions, sessionForAttention } from './sessions-model';
import { homeNeeds, needUrgency, relativeTime } from './home-model';
import { agentBreakdown, agentCounts, visiblePlans, type AgentCounts } from './overview-model';
import { workspaceLabel } from './runs-model';
import { memoLast } from './selectors';
import { useNow } from './use-now';
import { BriefCard, CARD_KEYS, DoneMark, UrgencyMark, type BriefCardVariant } from './BriefCard';
import { StatusMark } from './StatusMark';
import { useBriefSheet } from './brief-sheet-context';
import {
  URGENCY_RANK, answersInPlace, briefCreatedAt, briefHistory, briefRevision, canRestore, effectiveBrief, groupInbox, historyLine, kindWord,
  type Brief, type BriefUrgency, type InboxEntry, type PendingAnswer,
} from './briefs-model';
import { useLeaving, type LeavePhase, type LeavingOptions } from './use-leaving';
import { LeaveRow } from './LeaveRow';
import { briefGroupTitle } from './brief-groups';
import { AfterLandingActions } from './ChecksView';
import { BusyLabel, StageCommandButton, useInflight } from './Busy';
import { TEST_LEVEL_LABEL } from './testing-model';
import { agentGlyph } from './terminals-model';

/*
 * The needs-you surfaces that replaced the attention strip: the header pill
 * ("● 3 need you", hidden at 0), the drawer it opens (a right-hand panel, a
 * full-screen sheet below 700px) with every item across workspaces grouped
 * by plan, current plan first, each with its actions and detail panel, and
 * the Plan view's inline items (a step's own items in its row, plan-level
 * ones in one callout at the top of the plan panel).
 *
 * Every count reads the same model as the sidebar (needsYouItems per plan,
 * plus sessions' waiting questions and daemon items of no plan).
 *
 * Actions per item, as the strip had them: Approve and Retry for steps;
 * Reply opens the asking agent's terminal (or the plan's orchestrator); a
 * landing conflict offers Land again and its resolution stage; a daemon
 * restart or memory-limit hit is dismissed; a merge held by a session's
 * dirty checkout opens the session; a stalled worker offers its last screen,
 * Open pane, Nudge again and Restart attempt; a base-branch choice, low disk
 * space, kept worktrees and a Claude Code dialog open a detail panel in the
 * drawer; knowledge proposals open the workspace's knowledge panel, and so
 * does a workspace whose knowledge outgrew worker briefs (also dismissed until
 * it is back under the limit); other daemon items release their lease
 * (Resolve).
 */

const needItemsOf = memoLast((
  runs: PoolState['runs'], runId: string | null, stages: PoolState['stages'], runStages: PoolState['runStages'],
  attention: PoolState['attention'], messages: PoolState['messages'], attempts: PoolState['attempts'], sessions: PoolState['sessions'],
  briefs: PoolState['briefs'] | undefined, roles: PoolState['roles'] | undefined,
) => homeNeeds({
  plans: visiblePlans(runs),
  stagesFor: (id) => stagesForRun({ runId, stages, runStages }, id),
  attention, messages, attempts, sessions: openSessions(sessions), briefs,
  roles: (roles ?? []).flatMap((role) => (role.run_id ? [{ runId: role.run_id, name: role.name }] : [])),
}));

/** Everything that needs the user across plans and sessions, most urgent first. */
export function needItemsFor(s: Pick<PoolState, 'runs' | 'runId' | 'stages' | 'runStages' | 'attention' | 'messages' | 'attempts' | 'sessions'> & Partial<Pick<PoolState, 'briefs' | 'roles'>>): NeedItem[] {
  return needItemsOf(s.runs, s.runId, s.stages, s.runStages, s.attention, s.messages, s.attempts, s.sessions, s.briefs, s.roles);
}

/** The pill's number: every item but updates (plain replies, FYIs), as the sidebar counts (countsAsNeed). */
export function needCountFor(s: Parameters<typeof needItemsFor>[0]): number {
  return needItemsFor(s).filter(countsAsNeed).length;
}

/** Counted needs of no plan or session (daemon-wide items), which every plan's own count leaves out. */
export function globalNeedCountFor(s: Parameters<typeof needItemsFor>[0]): number {
  return needItemsFor(s).filter((item) => !item.runId && countsAsNeed(item)).length;
}

/** Updates (plain replies, FYIs): the drawer's quiet Updates section, and the neutral count beside Briefs. */
export function updateCountFor(s: Parameters<typeof needItemsFor>[0]): number {
  return needItemsFor(s).filter(isUpdate).length;
}

/** "3 updates": neutral words for updates, never "need you". */
export const updatesLabel = (n: number) => `${n} update${n === 1 ? '' : 's'}`;

/** The briefs "Clear all" dismisses: each update row's open brief, once, none already on its way. */
export function clearableUpdates(rows: readonly Pick<InboxRow, 'brief' | 'need'>[], pending: Readonly<Record<string, PendingAnswer>>): string[] {
  const ids = new Set<string>();
  for (const row of rows) {
    if (!row.need || !isUpdate(row.need)) continue;
    const id = row.brief ? (row.brief.status === 'open' ? row.brief.id : undefined) : row.need.briefId;
    if (id && !pending[id]) ids.add(id);
  }
  return [...ids];
}

/** Live agents as the header counter and the cards count them (see agentCounts). */
export function countAgents(s: Pick<PoolState, 'core' | 'agents' | 'paneMeta' | 'paneOutputAt' | 'sessions' | 'attempts' | 'attention' | 'orchestratorPaneId'>, now: number): AgentCounts {
  const panes = s.core.ordered();
  return agentCounts({
    agents: s.agents,
    paneMeta: s.paneMeta,
    sessionIds: new Set(s.sessions.map((session) => session.id)),
    isOrchestrator: (agent) => agent.pane_id === s.orchestratorPaneId || findOrchestrator(agent.run_id, s.agents, s.attempts, panes)?.id === agent.id,
    isWaiting: (agent) => s.attention.some((item) => item.kind === WAITING && item.agentId === agent.id)
      || paneActivityState(s.paneMeta[agent.pane_id], s.paneOutputAt[agent.pane_id], now) === 'Waiting',
    paneIds: panes.map((pane) => pane.id),
  });
}

export function useAgentCounts(): AgentCounts {
  const now = useNow(5_000);
  const agents = usePool((s) => s.agents);
  const paneMeta = usePool((s) => s.paneMeta);
  const sessions = usePool((s) => s.sessions);
  const attempts = usePool((s) => s.attempts);
  const attention = usePool((s) => s.attention);
  const orchestratorPaneId = usePool((s) => s.orchestratorPaneId);
  // Output times tick often: read as of each `now` tick, not subscribed.
  return useMemo(
    () => countAgents({ ...usePool.getState(), agents, paneMeta, sessions, attempts, attention, orchestratorPaneId }, now),
    [agents, paneMeta, sessions, attempts, attention, orchestratorPaneId, now],
  );
}

const plural = (n: number, one: string, many = one + 's') => `${n} ${n === 1 ? one : many}`;

/** Glyphs the agents counter draws before it says "+N". */
const AGENT_GLYPHS = 6;

export { agentGlyph };

/** The glyph of every live agent (the agents agentCounts counts), oldest first. */
function useAgentGlyphs(): string[] {
  const agents = usePool((s) => s.agents);
  const paneMeta = usePool((s) => s.paneMeta);
  return useMemo(() => agents.flatMap((agent) => {
    const meta = paneMeta[agent.pane_id];
    if (meta?.kind === 'terminal' || meta?.lifecycle === 'sleeping' || meta?.lifecycle === 'stopped') return [];
    return [agentGlyph(meta?.agentCli, agent.profile.split('·').pop() ?? agent.profile)];
  }), [agents, paneMeta]);
}

/**
 * The live agents (v6): a small grey letter glyph per agent process (C Claude
 * Code, O omp), "+N" past six. Its tooltip breaks the number down; clicking
 * opens the Overview on all terminals.
 */
export function AgentsCounter() {
  const counts = useAgentCounts();
  const glyphs = useAgentGlyphs();
  const tipId = useId();
  const breakdown = agentBreakdown(counts);
  const [roles, states] = breakdown.split(' — ');
  const label = `${plural(counts.total, 'agent')} running: ${breakdown}. Click for all terminals.`;
  const shown = glyphs.slice(0, AGENT_GLYPHS);
  return (
    <span className="hc-agents">
      <button type="button" className="hc-agents-pill" aria-label={label} aria-describedby={tipId} data-m="hdr:agents|pill" data-agents={counts.total}
        onClick={() => usePool.getState().goHome('terminals')}>
        {shown.length
          ? <>{shown.map((glyph, index) => <span key={index} className="ag" aria-hidden="true">{glyph}</span>)}
            {glyphs.length > shown.length && <span className="ag-more" aria-hidden="true">+{glyphs.length - shown.length}</span>}</>
          : <span className="ag-none">No agents</span>}
      </button>
      <span role="tooltip" id={tipId} className="hc-tip"><b>{plural(counts.total, 'agent')} running</b>{roles}<br />{states}<small>Click for all terminals</small></span>
    </span>
  );
}

/** The most urgent of everything counted, for the pill's color ("blocking", "soon", "fyi"); undefined at 0. */
function needUrgencyFor(s: Parameters<typeof needItemsFor>[0]): BriefUrgency | undefined {
  let most: BriefUrgency | undefined;
  for (const item of needItemsFor(s)) {
    if (!countsAsNeed(item)) continue;
    const urgency = needUrgency(item);
    if (!most || URGENCY_RANK[urgency] < URGENCY_RANK[most]) most = urgency;
  }
  return most;
}

/** "● 3 need you": opens the drawer; hidden at 0. Colored by the most urgent open brief or need. */
export function NeedsPill() {
  const count = usePool(needCountFor);
  const urgency = usePool(needUrgencyFor);
  const open = usePool((s) => s.needsOpen);
  return (
    <button type="button" className="pill need-pill hc-need-pill" hidden={!count} aria-haspopup="dialog" aria-expanded={open} title="What needs you"
      data-urgency={urgency} data-m="hdr:pill|pill" onClick={() => usePool.getState().setNeedsOpen(!open)}>
      {needsYouLabel(count)}
    </button>
  );
}

/** One polite live region for the count, wherever the pill shows. */
export function NeedsAnnouncer() {
  const count = usePool(needCountFor);
  return <span className="sr-only" aria-live="polite" aria-atomic="true">{count ? needsYouLabel(count) : ''}</span>;
}

const FOCUSABLE = 'a[href],button:not([disabled]),input:not([disabled]),select:not([disabled]),textarea:not([disabled]),[tabindex]:not([tabindex="-1"])';

/** The pill on screen (the Overview's or the top bar's), for focus after the drawer closes. */
function visiblePill(): HTMLElement | null {
  const pills = [...document.querySelectorAll<HTMLElement>('.need-pill')].filter((pill) => !pill.hidden && !pill.closest('[inert]'));
  return pills.find((pill) => pill.getClientRects().length > 0) ?? pills[0] ?? null;
}

const NEED_LABEL: Record<NeedKind, string> = {
  attention: 'Needs you', question: 'Question', approval: 'Needs approval', blocked: 'Blocked', failed: 'Failed', replied: 'Replied',
};
/** What a knowledge-size item asks of the user. */
export const KNOWLEDGE_SIZE_DETAIL = 'Workers get only part of it in full. `sambl workspace knowledge lint` lists likely duplicates, dated and long entries to merge, shorten or retire.';
/** A need's label; an FYI reads as an update, never "Needs you". */
const needLabel = (item: Pick<NeedItem, 'kind' | 'urgency'>) => (item.kind !== 'replied' && isUpdate(item) ? 'Update' : NEED_LABEL[item.kind]);
const NEED_FALLBACK: Partial<Record<NeedKind, string>> = {
  approval: 'Proposed step waiting for your approval.',
  blocked: 'The worker is waiting on a decision.',
  failed: 'The last attempt failed.',
};

export type InboxRow = InboxEntry<NeedItem>;

/**
 * The inbox: each need answered in place by its brief when it has one that
 * BriefCard answers, the other needs as they are. A brief with an answer in
 * flight keeps its card (sending, then answered or the error to retry); once
 * answered or dismissed it leaves the rows, and the inbox lets its card say
 * so for a moment before it goes (useInboxPresence).
 */
export function inboxRows(items: readonly NeedItem[], briefs: readonly Brief[], pending: Readonly<Record<string, PendingAnswer>>, desk: Readonly<Record<string, true>>): InboxRow[] {
  const byId = new Map(briefs.map((brief) => [brief.id, brief] as const));
  const rows: InboxRow[] = [];
  for (const item of items) {
    const brief = item.briefId ? byId.get(item.briefId) : undefined;
    if (brief && answersInPlace(brief)) {
      const shown = effectiveBrief(brief, pending[brief.id], !!desk[brief.id]);
      // One card per brief, keyed by it: a stage's need passes to its next brief when one is answered.
      if ((shown.status !== 'open' && !pending[brief.id]) || rows.some((row) => row.brief?.id === brief.id)) continue;
      rows.push({ key: `brief:${brief.id}`, runId: item.runId, urgency: shown.urgency, at: item.at ?? briefCreatedAt(brief), brief, need: item, desk: !!shown.needs_desk });
    } else {
      rows.push({ key: item.key, runId: item.runId, urgency: needUrgency(item), at: item.at, need: item });
    }
  }
  return rows;
}

/** A shown row with its phase: live, or leaving after its brief was answered or dismissed. */
export type InboxPresence = InboxRow & { phase: LeavePhase; updated: boolean };

/**
 * The rows as shown: live ones, and briefs that just left (answered or
 * dismissed, here or elsewhere) at their places while their cards say so,
 * then collapse. Other needs (a proposed step approved) just go.
 */
export function useInboxPresence(rows: readonly InboxRow[], options: Pick<LeavingOptions<InboxRow>, 'container' | 'fallbackFocus'> = {}): InboxPresence[] {
  const presence = useLeaving(rows, (row) => row.key, { ...options, revisionOf: (row) => briefRevision(row.brief) });
  return presence.filter((entry) => entry.phase === 'live' || !!entry.item.brief)
    .map((entry) => ({ ...entry.item, phase: entry.phase, updated: entry.updated }));
}

/**
 * The needs-you drawer, which is the briefs inbox: everything open across
 * workspaces, grouped by plan (the selected plan first, then by urgency and
 * age), briefs answered in place, and a collapsible History of answered,
 * withdrawn and expired briefs. Escape and Close return focus to the pill
 * (or, with none showing, to whatever opened it); Tab stays inside while it
 * is open.
 */
/** Whether the brief a deep link asked to focus is in the snapshot now. */
export function useBriefFocusReady(): boolean {
  return usePool((s) => !!s.briefFocusId && s.briefs.some((brief) => brief.id === s.briefFocusId));
}

export function NeedsDrawer() {
  const open = usePool((s) => s.needsOpen);
  const ref = useRef<HTMLElement>(null);
  const opener = useRef<HTMLElement | null>(null);
  const focusReady = useBriefFocusReady();
  useEffect(() => { if (open && focusReady) focusBriefCard(ref.current); }, [open, focusReady]);

  useEffect(() => {
    if (!open) return;
    opener.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const node = ref.current;
    queueMicrotask(() => {
      if (!focusBriefCard(node)) (node?.querySelector<HTMLElement>('.ib-detail .brief-card, .ib-detail .need-card') ?? node?.querySelector<HTMLElement>('.drawer-head .ib'))?.focus();
    });
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        // The image lightbox closes itself on Escape; the drawer stays.
        if (document.querySelector('.brief-zoom')) return;
        event.preventDefault();
        event.stopPropagation();
        closeNeeds();
        return;
      }
      if (event.key !== 'Tab' || !node) return;
      const focusable = [...node.querySelectorAll<HTMLElement>(FOCUSABLE)];
      if (!focusable.length) return;
      const first = focusable[0];
      const last = focusable[focusable.length - 1];
      if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last.focus(); }
      else if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first.focus(); }
    };
    document.addEventListener('keydown', onKeyDown, true);
    return () => {
      document.removeEventListener('keydown', onKeyDown, true);
      const target = visiblePill() ?? (opener.current?.isConnected ? opener.current : null);
      target?.focus();
      opener.current = null;
    };
  }, [open]);

  if (!open) return null;
  return (
    <>
      <div className="scrim on needs-scrim" onClick={closeNeeds} />
      <aside ref={ref} className="drawer needs-drawer" role="dialog" aria-modal="true" aria-labelledby="needs-title">
        <NeedsInbox onClose={closeNeeds} />
      </aside>
    </>
  );
}

/**
 * Focus the brief a deep link or notification asked for (`briefFocusId`), once; false when there was
 * none. A brief not in the snapshot yet (a push tapped while the app was stale) keeps the request
 * until its card shows (`useBriefFocusReady`).
 */
export function focusBriefCard(node: HTMLElement | null): boolean {
  const focusId = usePool.getState().briefFocusId;
  if (!focusId) return false;
  const card = [...(node?.querySelectorAll<HTMLElement>('.brief-card[data-brief]') ?? [])].find((candidate) => candidate.dataset.brief === focusId);
  if (!card) return false;
  usePool.setState({ briefFocusId: null });
  card.focus();
  card.scrollIntoView?.({ block: 'nearest' });
  return true;
}

/**
 * The inbox itself, as the drawer shows it and as the phone's Briefs tab
 * does (the Needs-you sheet): head with the count and the plan filter, the
 * groups, and History. Briefs shown here that someone else answers stay
 * while it is mounted.
 */
export function NeedsInbox({ onClose, inline = false }: { onClose?: () => void; inline?: boolean }) {
  const items = usePool(needItemsFor);
  // Inline (the phone's Briefs tab, v4 mockup 06): no list/detail split; the cards themselves, under a Needs you / Updates segment.
  const [seg, setSeg] = useState<'needs' | 'updates'>('needs');
  const briefs = usePool((s) => s.briefs);
  const pending = usePool((s) => s.briefPending);
  const desk = usePool((s) => s.briefDesk);
  const outcome = usePool((s) => s.briefOutcome);
  const runId = usePool((s) => s.runId);
  const runs = usePool((s) => s.runs);
  const filter = usePool((s) => s.needsRunFilter);
  const focusId = usePool((s) => s.briefFocusId);
  const restoreErrors = usePool((s) => s.briefRestoreErrors);
  const canAct = usePool((s) => s.conn === 'live' || s.conn === 'demo');
  const root = useRef<HTMLDivElement>(null);
  const narrow = useNarrowInbox();
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  // Narrow (a phone, the drawer below 700 px): the list, then the selected card with Back.
  const [pane, setPane] = useState<'list' | 'card'>('list');
  // Subplans group (and filter) under their parent plan.
  const parentOf = useMemo(() => {
    const parents = new Map(runs.map((run) => [run.id, run.parent] as const));
    return (id: string) => parents.get(id) ?? null;
  }, [runs]);
  const inFilter = (id: string | null | undefined) => !filter || (!!id && (id === filter || parentOf(id) === filter));
  const filterTitle = usePool((s) => (filter ? runLabelOf(s, filter)?.name ?? filter : null));
  const count = items.filter((item) => countsAsNeed(item) && inFilter(item.runId)).length;
  const live = useMemo(() => inboxRows(items, briefs, pending, desk), [items, briefs, pending, desk]);
  // Answered or dismissed briefs say so for a moment, then leave (to History); focus moves on.
  const rows = useInboxPresence(live, { container: root, fallbackFocus: () => document.getElementById('needs-title') });
  // Real needs first; updates (replies, FYIs) after them in their own quiet section.
  const [groups, updateGroups] = useMemo(() => {
    const shown = rows.filter((row) => inFilter(row.runId));
    const update = (row: InboxRow) => !!row.need && isUpdate(row.need);
    return [groupInbox(shown.filter((row) => !update(row)), runId, parentOf), groupInbox(shown.filter(update), runId, parentOf)];
    // eslint-disable-next-line react-hooks/exhaustive-deps -- inFilter reads filter and parentOf
  }, [rows, runId, parentOf, filter]);
  const updateRows = updateGroups.flatMap((group) => group.entries).filter((row) => row.phase === 'live');
  const clearable = clearableUpdates(updateRows, pending);
  const history = useMemo(
    () => briefHistory(briefs.map((brief) => effectiveBrief(brief, pending[brief.id]))).filter((brief) => !rows.some((row) => row.brief?.id === brief.id)),
    [briefs, pending, rows],
  );
  const ordered = useMemo(() => [...groups, ...updateGroups].flatMap((group) => group.entries), [groups, updateGroups]);
  // The selected row: the one chosen, else the first live one. A row that left stays selected while its card says so.
  const selected = ordered.find((row) => row.key === selectedKey) ?? ordered.find((row) => row.phase === 'live') ?? ordered[0];
  const select = (row: Pick<InboxRow, 'key'>, toCard = true) => { setSelectedKey(row.key); if (toCard) setPane('card'); };
  // The default selection sticks: a card that was selected by default stays while it says it was answered, like one that was clicked.
  const defaultKey = selected && selected.key !== selectedKey ? selected.key : null;
  useEffect(() => { if (defaultKey) setSelectedKey(defaultKey); }, [defaultKey]);
  // A deep link or notification asked for one brief: select it, then focus its card (focusBriefCard).
  const focusRowKey = focusId ? ordered.find((row) => row.brief?.id === focusId)?.key : undefined;
  useEffect(() => { if (focusRowKey) { setSelectedKey(focusRowKey); setPane('card'); } }, [focusRowKey]);
  const selectedBriefId = selected?.brief?.id;
  useEffect(() => { if (focusId && selectedBriefId === focusId) focusBriefCard(root.current); }, [focusId, selectedBriefId]);

  const move = (delta: number) => {
    const liveRows = ordered.filter((row) => row.phase === 'live');
    if (!liveRows.length) return;
    const at = liveRows.findIndex((row) => row.key === selected?.key);
    const from = at < 0 ? (delta > 0 ? -1 : liveRows.length) : at;
    const next = liveRows[Math.max(0, Math.min(liveRows.length - 1, from + delta))];
    if (!next) return;
    select(next, false);
    const rowNode = [...(root.current?.querySelectorAll<HTMLElement>('.ib-row') ?? [])].find((node) => node.dataset.row === next.key);
    rowNode?.scrollIntoView?.({ block: 'nearest' });
  };
  // J/K move the selection; the card's keys (1-9, Enter, S, E, X) go to the selected card wherever focus is in the inbox.
  const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    const target = event.target as HTMLElement;
    if (target.isContentEditable || /^(TEXTAREA|INPUT|SELECT)$/.test(target.tagName)) return;
    if (event.altKey || event.metaKey) return;
    const key = event.key;
    if (!event.ctrlKey && (key === 'j' || key === 'k' || key === 'ArrowDown' || key === 'ArrowUp') && !target.closest('.brief-card, .need-card')) {
      event.preventDefault();
      move(key === 'j' || key === 'ArrowDown' ? 1 : -1);
      return;
    }
    const card = root.current?.querySelector<HTMLElement>('.ib-detail .brief-card');
    if (!card || card.contains(target)) return;
    if ((event.ctrlKey && key === 'Enter') || (!event.ctrlKey && CARD_KEYS.test(key))) {
      event.preventDefault();
      card.focus({ preventScroll: true });
      card.dispatchEvent(new KeyboardEvent('keydown', { key, ctrlKey: event.ctrlKey, bubbles: true, cancelable: true }));
    }
  };

  const listEmpty = !groups.length && !updateGroups.length;
  const historyBlock = history.length > 0 && (
    <details className="brief-history">
      <summary>History <span className="num">{history.length}</span></summary>
      <ul>
        {history.map((brief) => (
          <li key={brief.id} className="brief-history-row" data-history={brief.id} data-status={brief.status} data-elsewhere={outcome[brief.id] === 'elsewhere' || undefined}>
            <b>{brief.title}</b>
            <span>{outcome[brief.id] === 'elsewhere' ? `Already answered elsewhere; your answer was not sent. ${historyLine(brief)}` : historyLine(brief)}</span>
            {canRestore(brief) && (
              <button type="button" className="btn ghost xs brief-restore" disabled={!canAct} title="Put it back in the inbox, open again"
                onClick={() => void usePool.getState().restoreBrief(brief.id)}>
                Restore
              </button>
            )}
            {restoreErrors[brief.id] && <span className="brief-error" role="alert">Not restored: {restoreErrors[brief.id]}</span>}
          </li>
        ))}
      </ul>
    </details>
  );
  if (inline) {
    const liveNeeds = groups.flatMap((group) => group.entries).filter((row) => row.phase === 'live').length;
    return (
      <>
        <div className="phead drawer-head ph-inbox-head">
          <div className="ph-seg" role="tablist" aria-label="Inbox">
            <button type="button" role="tab" aria-selected={seg === 'needs'} onClick={() => setSeg('needs')}>
              <span id="needs-title" tabIndex={-1}>Needs you</span><span className={'c' + (count ? ' need' : '')}>{count}</span>
            </button>
            <button type="button" role="tab" aria-selected={seg === 'updates'} onClick={() => setSeg('updates')}>
              Updates<span className="c">{updateRows.length}</span>
            </button>
          </div>
          {filter && <button type="button" className="btn ghost sm ph-inbox-filter" onClick={() => usePool.setState({ needsRunFilter: null })}>{filterTitle} ×</button>}
        </div>
        <div className="brief-inbox ph-inbox" ref={root} data-seg={seg}>
          {seg === 'needs' && (groups.length
            ? <>
              <div className="sec-head ph-sec"><span>Briefs</span><span className="n">{liveNeeds}</span></div>
              {groups.map((group) => <InboxGroupView key={group.runId ?? ''} runId={group.runId} rows={group.entries} onSelect={select} inline />)}
            </>
            : <div className="ib-empty"><DoneMark /><b>{filterTitle ? `Nothing in ${filterTitle} needs you` : 'Nothing needs you'}</b><span>Briefs, questions and daemon items show here.</span></div>)}
          {seg === 'updates' && (updateGroups.length
            ? <section className="brief-updates" aria-labelledby="needs-updates-title">
              <div className="sec-head brief-updates-head ph-sec">
                <h3 id="needs-updates-title">Updates <span className="brief-updates-n n">{updateRows.length}</span></h3>
                <button type="button" className="btn ghost xs brief-updates-clear" disabled={!canAct || !clearable.length}
                  title="Dismiss every update shown here (a done report counts as OK)"
                  onClick={() => void usePool.getState().dismissBriefs(clearable)}>
                  Clear all
                </button>
              </div>
              {updateGroups.map((group) => <InboxGroupView key={group.runId ?? ''} runId={group.runId} rows={group.entries} onSelect={select} update inline />)}
            </section>
            : <div className="ib-empty"><b>No updates</b><span>Replies and done reports show here.</span></div>)}
          {historyBlock}
        </div>
      </>
    );
  }
  return (
    <>
      <div className="phead drawer-head">
        <div className="drawer-title"><b id="needs-title" tabIndex={-1}>Needs you</b><span className="sm">{count} open{filterTitle && <> in {filterTitle}</>}</span></div>
        <div className="grow" />
        {!narrow && (
          <span className="kbd-hint" aria-hidden="true" title="J K move · 1–9 choose · Enter send · S wait for the desk · E trail · X dismiss">
            <span className="kbd">J</span><span className="kbd">K</span><span className="kbd">1</span><span className="kbd">2</span><span className="kbd">3</span><span className="kbd">↵</span>
          </span>
        )}
        {filter && <button type="button" className="btn ghost sm" onClick={() => usePool.setState({ needsRunFilter: null })}>Show all</button>}
        {onClose && <button type="button" className="ib" aria-label="Close" title="Close (Esc)" onClick={onClose}>×</button>}
      </div>
      <div className="brief-inbox" ref={root} onKeyDown={onKeyDown}>
        <div className="brief-split" data-pane={narrow ? pane : undefined}>
          <div className="ib-list" role="listbox" aria-label="Needs you">
            {groups.length ? groups.map((group) => <InboxGroupView key={group.runId ?? ''} runId={group.runId} rows={group.entries} selectedKey={selected?.key} onSelect={select} />)
              : <p className="hc-drawer-empty">{filterTitle ? `Nothing in ${filterTitle} needs you.` : 'Nothing needs you.'}</p>}
            {updateGroups.length > 0 && (
              <section className="brief-updates" aria-labelledby="needs-updates-title">
                <div className="sec-head brief-updates-head">
                  <h3 id="needs-updates-title">Updates <span className="brief-updates-n n">{updateRows.length}</span></h3>
                  <button type="button" className="btn ghost xs brief-updates-clear" disabled={!canAct || !clearable.length}
                    title="Dismiss every update shown here (a done report counts as OK)"
                    onClick={() => void usePool.getState().dismissBriefs(clearable)}>
                    Clear all
                  </button>
                </div>
                {updateGroups.map((group) => <InboxGroupView key={group.runId ?? ''} runId={group.runId} rows={group.entries} selectedKey={selected?.key} onSelect={select} update />)}
              </section>
            )}
            {historyBlock}
          </div>
          <div className="ib-detail">
            {narrow && selected && <button type="button" className="btn ghost sm ib-back" onClick={() => setPane('list')}>‹ All {ordered.length}</button>}
            {selected ? (
              <LeaveRow key={selected.key} className="ib-detail-row" leaveKey={selected.key} phase={selected.phase} updated={selected.updated}>
                <InboxDetail row={selected} />
              </LeaveRow>
            ) : (
              <div className="ib-empty"><DoneMark /><b>{listEmpty ? 'Nothing needs you' : 'Nothing selected'}</b>{listEmpty && <span>Briefs, questions and daemon items show here.</span>}</div>
            )}
          </div>
        </div>
      </div>
    </>
  );
}

/** Whether the inbox is narrow (a phone, the drawer as a full-screen sheet below 700 px): one pane at a time. */
function useNarrowInbox(): boolean {
  const query = () => (typeof window !== 'undefined' && typeof window.matchMedia === 'function' ? window.matchMedia('(max-width: 699px)') : null);
  const [narrow, setNarrow] = useState(() => query()?.matches ?? false);
  useEffect(() => {
    const list = query();
    if (!list) return;
    const sync = () => setNarrow(list.matches);
    sync();
    list.addEventListener?.('change', sync);
    return () => list.removeEventListener?.('change', sync);
  }, []);
  return narrow;
}

/** The selected row's card: its brief answered in place (a daemon item's richer controls under it), or the need as it is. */
function InboxDetail({ row, compact = false }: { row: InboxPresence; compact?: boolean }) {
  if (row.brief) return <InboxBriefCard key={`${row.brief.id}\n${briefRevision(row.brief)}`} brief={row.brief} leaving={row.phase} compact={compact} />;
  return row.need ? <NeedCard item={row.need} as="div" /> : null;
}

/** A brief as the inbox's right pane shows it (the full card, a daemon item's richer controls under it); the Plan view's reading sheet shows the same. */
export function InboxBriefCard({ brief, leaving, compact = false, sheet = false }: { brief: Brief; leaving?: LeavePhase; compact?: boolean; sheet?: boolean }) {
  return (
    <BriefCard brief={brief} headingLevel={2} leaving={leaving} variant={compact ? 'compact' : sheet ? 'sheet' : undefined}>
      {brief.source === 'attention' && <BriefDetail attentionId={brief.id} />}
    </BriefCard>
  );
}

/** One plan's (or session's, or the daemon's) rows under its title, in the list. */
function InboxGroupView({ runId, rows, selectedKey, onSelect, update = false, inline = false }: { runId: string | null; rows: InboxPresence[]; selectedKey?: string; onSelect: (row: InboxRow) => void; update?: boolean; inline?: boolean }) {
  // A plan, a session or a role (named after it).
  const label = usePool(useShallow((s) => runLabelOf(s, runId)));
  const name = label?.name ?? runId ?? 'Sambl';
  const workspace = label?.workspace;
  const briefs = rows.flatMap((row) => (row.phase === 'live' && row.brief?.status === 'open' ? [row.brief] : []));
  // "3 briefs from Checkout" (its subplans' included) once a plan has several.
  const title = briefs.length > 1 ? briefGroupTitle({ briefs }, name) : name;
  const headId = useId();
  return (
    <section className="brief-section" aria-labelledby={headId} data-group={runId ?? ''}>
      <h3 id={headId} className="sec-head brief-group-head">{title}{workspace && <small> · {workspace}</small>}</h3>
      <ul className="brief-group" role="presentation">
        {rows.map((row) => (
          <LeaveRow key={row.key} as="li" className="brief-row" leaveKey={row.key} phase={row.phase} updated={row.updated} data-plan={row.runId}>
            {inline ? <InboxDetail row={row} compact /> : <InboxRowButton row={row} selected={row.key === selectedKey} update={update} onSelect={() => onSelect(row)} />}
          </LeaveRow>
        ))}
      </ul>
    </section>
  );
}

/** One 28 px row: the urgency mark ("!" when blocking), the title, who asks, and the age in mono. */
function InboxRowButton({ row, selected, update, onSelect }: { row: InboxPresence; selected: boolean; update: boolean; onSelect: () => void }) {
  const now = useNow(15_000);
  const brief = row.brief;
  const need = row.need;
  const profile = usePool((s) => (brief && brief.from !== 'daemon' ? s.agents.find((agent) => agent.id === brief.from)?.profile : undefined));
  // A need's row reads like its inline line: the worker's question or the failure, else the title.
  const title = brief?.title ?? (need ? (need.kind === 'attention' ? need.title : need.detail || need.title) : '');
  const who = brief ? (brief.from === 'daemon' ? 'Sambl' : brief.from) : need?.from ?? (need ? (need.kind === 'attention' && need.attentionId && !isUpdate(need) ? 'Sambl' : needLabel(need)) : '');
  const urgency: BriefUrgency = brief?.urgency ?? row.urgency;
  return (
    <button type="button" role="option" aria-selected={selected} className={'ib-row lrow' + (update ? ' update' : '')}
      data-row={row.key} data-brief={brief?.id} data-plan={row.runId} data-kind={need?.kind} data-attention={need?.attentionId}
      data-leaving={row.phase !== 'live' || undefined} title={[title, who, profile].filter(Boolean).join(' · ')} onClick={onSelect}>
      {need?.kind === 'failed' ? <StatusMark kind="failed" className="brief-urgency bc-u u-bad" /> : need?.kind === 'blocked' ? <StatusMark kind="blocked" className="brief-urgency bc-u" /> : <UrgencyMark urgency={urgency} />}
      <span className="tt"><b>{title}</b>{who && <small>{who}</small>}</span>
      {row.at !== undefined && <span className="age num">{relativeTime(row.at, now).replace(' ago', '').replace('just now', 'now')}</span>}
    </button>
  );
}

export function closeNeeds() {
  usePool.getState().setNeedsOpen(false);
}

function Time({ at, now }: { at: number; now: number }) {
  return <time dateTime={new Date(at).toISOString()} title={new Date(at).toLocaleString()}>{relativeTime(at, now)}</time>;
}

/** The attention item behind a need, if any. */
function useAttention(item: Pick<NeedItem, 'attentionId'>): AttentionItem | undefined {
  return usePool((s) => (item.attentionId ? s.attention.find((candidate) => candidate.id === item.attentionId) : undefined));
}

/** One item in the drawer: kind, plan and workspace, title, why, its actions, and its detail panel when open. */
export function NeedCard({ item, as: Tag = 'li' }: { item: NeedItem; as?: 'li' | 'div' }) {
  const now = useNow(15_000);
  const attention = useAttention(item);
  const run = usePool((s) => (item.runId ? s.runs.find((candidate) => candidate.id === item.runId) : undefined));
  const session = usePool((s) => (item.runId && !run ? s.sessions.find((candidate) => candidate.id === item.runId) : undefined));
  const retryError = usePool((s) => (item.kind === 'failed' && item.stageId ? s.stageStatusErrors[item.stageId] : undefined));
  const detailOpen = usePool((s) => !!attention && s.attentionDetailId === attention.id && !!attentionDetailAction(attention));
  const knowledgeWorkspace = attention ? knowledgeWorkspaceOf(attention) : null;
  const role = usePool((s) => (item.runId && !run && !session ? roleOfRun(s.roles, item.runId) : undefined));
  const roleWorkspace = usePool((s) => (role ? workspaceLabelOf(s.runs, role.workspace_id) : undefined));
  const workspace = run ? workspaceLabel(run.root, run.title, run.workspaceName) : session ? 'Sessions' : roleWorkspace;
  const where = run ?? session ?? (role ? { title: role.name } : undefined);
  const detail = item.detail || (knowledgeWorkspace ? (attention?.kind === KNOWLEDGE_SIZE ? KNOWLEDGE_SIZE_DETAIL : 'Workers proposed setup, run or test knowledge for this workspace.') : NEED_FALLBACK[item.kind]);
  const quoted = !!item.detail && (item.kind === 'question' || item.kind === 'replied' || item.kind === 'blocked' || item.kind === 'failed');
  // A waiting agent's TL;DR or excerpt: its end (the question) stays in sight when it is cut to a few lines.
  const tail = quoted && attention?.kind === WAITING;
  return (
    <Tag className={'need-card ' + item.kind} data-kind={item.kind} data-plan={item.runId} data-attention-kind={attention?.kind} tabIndex={-1}>
      <div className="need-body">
        <p className="need-top">
          {item.kind === 'failed' ? <StatusMark kind="failed" className="brief-urgency bc-u u-bad" /> : item.kind === 'blocked' ? <StatusMark kind="blocked" className="brief-urgency bc-u" /> : <UrgencyMark urgency={needUrgency(item)} />}
          <span className="need-kind">{item.kind === 'attention' && !isUpdate(item) && attention?.kind ? kindWord({ kind: attention.kind, urgency: needUrgency(item), from: 'daemon', source: 'attention' }) : needLabel(item)}</span>
          {where && (knowledgeWorkspace
            ? <span className="need-where" title={workspace}><b>{workspace}</b></span>
            : <span className="need-where" title={`${where.title} · ${workspace}`}><b>{where.title}</b> · {workspace}</span>)}
          {item.at !== undefined && <Time at={item.at} now={now} />}
        </p>
        <h3 className="need-title" title={item.title}>{item.title}</h3>
        {detail && (quoted
          ? <blockquote className={'need-quote' + (tail ? ' tail' : '')}>{item.from && <cite>{item.from}</cite>}<span title={tail ? detail : undefined}>{detail}</span></blockquote>
          : <p className="need-reason">{detail}</p>)}
        {retryError && <p className="need-error" role="alert">Retry failed: {retryError}</p>}
        {attention?.kind === LANDING_CONFLICT && attention.runId && <ResolutionError item={attention} as="p" className="need-error" />}
      </div>
      <div className="need-actions">
        <NeedActions item={item} attention={attention} openPlan={!!run} />
      </div>
      {detailOpen && attention && <AttentionDetail item={attention} />}
    </Tag>
  );
}

/**
 * A daemon item's richer controls under its brief: the base-branch picker
 * (every branch, this plan or the workspace) and disk space with the
 * worktrees' sizes. A stalled worker's or dialog's screen is in the brief.
 */
function BriefDetail({ attentionId }: { attentionId: string }) {
  const attention = usePool((s) => s.attention.find((candidate) => candidate.id === attentionId));
  const open = usePool((s) => s.attentionDetailId === attentionId);
  const label = attention && (attention.kind === BASE_BRANCH || attention.kind === LOW_DISK || attention.kind === STALE_WORKTREES) ? attentionDetailAction(attention) : null;
  if (!attention || !label) return null;
  return (
    <>
      <div className="brief-actions">
        <button type="button" className="btn ghost brief-btn" aria-expanded={open} aria-controls={open ? detailPanelId(attentionId) : undefined}
          onClick={() => usePool.getState().openAttentionDetail(open ? null : attentionId)}>
          {attention.kind === BASE_BRANCH ? 'More branches' : label}
        </button>
      </div>
      {open && <AttentionDetail item={attention} />}
    </>
  );
}

/** Id of an item's detail panel, for its toggle's aria-controls. */
const detailPanelId = (id: string) => `attn-detail-${id.replace(/[^\w-]/g, '_')}`;

/** Open a plan in the Plan view, at one step when given. */
function openPlan(runId: string, stageId?: string) {
  const state = usePool.getState();
  state.setNeedsOpen(false);
  if (stageId) state.openStage(runId, stageId);
  else state.selectRun(runId, 'orch');
}

/**
 * An item's actions, shared by the drawer cards and the Plan view's inline
 * items (which leave out Open plan: they are in it).
 */
export function NeedActions({ item, attention, openPlan: withOpen = false }: { item: NeedItem; attention?: AttentionItem; openPlan?: boolean }) {
  const conn = usePool((s) => s.conn);
  const paused = usePool((s) => !!(item.runId && s.runs.find((run) => run.id === item.runId)?.paused));
  const sessions = usePool((s) => s.sessions);
  const runs = usePool((s) => s.runs);
  const detailId = usePool((s) => s.attentionDetailId);
  const brief = usePool((s) => (item.briefId ? s.briefs.find((candidate) => candidate.id === item.briefId) : undefined));
  const wakePrevious = usePool((s) => (s.previousPanes && !s.previousPanes.woken_at ? s.previousPanes.asleep.length : 0));
  const waking = useInflight(WAKE_PREVIOUS_KEY);
  const canAct = conn === 'live' || conn === 'demo';
  const live = conn === 'live';
  const offline = canAct ? undefined : 'Connect to the daemon first';
  const { runId, stageId } = item;
  const state = () => usePool.getState();
  const detail = attention ? attentionDetailAction(attention) : null;
  const detailOpen = !!attention && detailId === attention.id;
  const knowledgeWorkspace = attention ? knowledgeWorkspaceOf(attention) : null;
  const kind = attention?.kind;
  const actions: React.ReactNode[] = [];
  if (brief && answersInPlace(brief) && brief.status === 'open') {
    // Answered in place: the drawer opens at its brief.
    actions.push(<button key="answer" type="button" className={'btn sm' + (item.kind === 'replied' ? '' : ' p')} title="Answer it in the needs-you drawer" onClick={() => state().openBrief(brief.id)}>Answer</button>);
    if (withOpen && runId) actions.push(<button key="open" type="button" className="btn ghost sm" onClick={() => openPlan(runId, stageId)}>Open plan</button>);
    return <>{actions}</>;
  }
  if (item.kind === 'approval' && runId && stageId) {
    actions.push(<StageCommandButton key="approve" stageId={stageId} action="accept" label="Approve" className="btn p sm" disabled={!canAct} title={offline} onClick={() => void state().stageAccept(stageId, runId)} />);
  }
  if (item.kind === 'failed' && runId && stageId) {
    actions.push(<StageCommandButton key="retry" stageId={stageId} action="status" label="Retry" className="btn p sm" disabled={!canAct || paused} title={offline ?? (paused ? PAUSED_START_HINT : undefined)} onClick={() => void state().stageStatus(stageId, 'running', runId)} />);
  }
  if (kind === WAITING && attention) {
    actions.push(<button key="reply" type="button" className={'btn sm' + (item.kind === 'question' ? ' p' : '')} title="Open this agent's terminal with the cursor in it" onClick={() => { state().setNeedsOpen(false); state().replyToAgent(attention); }}>Reply</button>);
  } else if (item.kind === 'question' && runId) {
    actions.push(<button key="reply" type="button" className="btn p sm" title="Open the plan with its orchestrator terminal focused" onClick={() => { state().setNeedsOpen(false); state().replyInPlan(runId); }}>Reply</button>);
  } else if (attention && item.kind === 'attention') {
    if (kind === WORKER_STALLED) {
      actions.push(<StalledActions key="stalled" item={attention} live={live} detail={detail} open={detailOpen} panelId={detailPanelId(attention.id)} onToggle={() => state().openAttentionDetail(detailOpen ? null : attention.id)} />);
    } else if (kind === INPUT_HELD && attention.typeAnyway && attention.agentId) {
      // No dialog, prompt or typed text explains the hold: Sambl may not
      // recognise the pane's input box. Type anyway sends the held text.
      const agentId = attention.agentId;
      if (detail) actions.push(<button key="detail" type="button" className="btn sm" aria-expanded={detailOpen} aria-controls={detailOpen ? detailPanelId(attention.id) : undefined} onClick={() => state().openAttentionDetail(detailOpen ? null : attention.id)}>{detail}</button>);
      actions.push(<button key="type-anyway" type="button" className="btn sm" disabled={!live}
        title={live ? "Type the held text into the pane with its submit key: only if the pane shows the agent's empty, idle input box" : 'Connect to the daemon to type the held text'}
        onClick={() => state().typeAnyway(agentId)}>Type anyway</button>);
    } else if (detail) {
      actions.push(<button key="detail" type="button" className="btn sm" aria-expanded={detailOpen} aria-controls={detailOpen ? detailPanelId(attention.id) : undefined} onClick={() => state().openAttentionDetail(detailOpen ? null : attention.id)}>{detail}</button>);
    } else if (kind === AFTER_LANDING_CHECK && attention.checkId) {
      actions.push(<AfterLandingActions key="after-landing" item={attention} live={live} />);
    } else if (kind === LANDING_CONFLICT && attention.runId) {
      actions.push(<button key="land" type="button" className="btn p sm" title="Resolve the conflict in the plan worktree, then land again" onClick={() => { state().setNeedsOpen(false); state().openLand(attention.runId!); }}>Land again</button>);
      actions.push(<ResolutionActions key="resolution" item={attention} />);
    } else if (kind === DAEMON_RESTARTED || kind === MEMORY_LIMIT) {
      if (kind === DAEMON_RESTARTED && (wakePrevious > 0 || waking)) {
        actions.push(<button key="wake-previous" type="button" className="btn p sm" disabled={!live || !!waking} aria-busy={waking ? true : undefined}
          title={live ? 'Wake the panes that were awake before the restart, a few at a time; once' : 'Connect to the daemon to wake panes'}
          onClick={() => state().wakePreviousPanes()}>{waking ? <BusyLabel label={waking.label} /> : `Wake previous panes (${wakePrevious})`}</button>);
      }
      // Beside Wake previous panes (the primary), Dismiss is the quiet one (docs/mockups/v4/shots/04i-inbox-daemon-restarted.png).
      actions.push(<button key="dismiss" type="button" className={kind === DAEMON_RESTARTED && (wakePrevious > 0 || waking) ? 'btn ghost sm' : 'btn sm'} disabled={!canAct}
        title={offline ?? (kind === MEMORY_LIMIT ? 'The worker was told to run a narrower command; the limit is in Settings and Plan settings' : attention.logPath ? `Crash details are in ${attention.logPath}` : 'Acknowledge the restart')}
        onClick={() => state().dismissDaemonRestart(attention.id)}>Dismiss</button>);
    } else if (kind === MESSAGES_WAITING) {
      const paneId = messagesWaitingPane(attention.id);
      if (paneId) actions.push(<button key="wake" type="button" className="btn p sm" disabled={!live}
        title={live ? 'Wake the pane; the messages are typed in once it is ready' : 'Connect to the daemon to wake the pane'}
        onClick={() => state().wakePane(paneId)}>Wake pane</button>);
      actions.push(<button key="discard" type="button" className="btn sm" disabled={!canAct}
        title={offline ?? 'Give up on these messages: they are never typed in'}
        onClick={() => state().dismissDaemonRestart(attention.id)}>Discard messages</button>);
    } else if (kind === OVER_BUDGET) {
      actions.push(<button key="dismiss" type="button" className="btn sm" disabled={!canAct}
        title={offline ?? "Nothing was stopped. Look at the worker's pane, or tell it to wrap up; budgets are testing settings"}
        onClick={() => state().dismissDaemonRestart(attention.id)}>Dismiss</button>);
    } else if ((kind === RISKY_RERUN || kind === RISKY_CEILING) && attention.attemptId) {
      actions.push(<RiskyActions key="risky" item={attention} live={live} />);
    } else if (kind === SESSION_DIRTY_CHECKOUT) {
      actions.push(<SessionHoldAction key="session" item={attention} session={sessionForAttention(attention, sessions, runs)} onOpen={(id) => { state().setNeedsOpen(false); state().selectSession(id); }} />);
    } else if (kind === BASE_BRANCH && attention.runId) {
      actions.push(<button key="base" type="button" className="btn sm" title="Choose the plan's base branch in Plan settings" onClick={() => { state().setNeedsOpen(false); state().openPlanSettings(attention.runId!); }}>Choose base</button>);
    } else if (kind === KNOWLEDGE_SIZE) {
      if (knowledgeWorkspace) actions.push(<button key="knowledge" type="button" className="btn p sm" title="Open the workspace knowledge to merge, shorten or retire entries" onClick={() => { state().setNeedsOpen(false); state().openKnowledge(knowledgeWorkspace); }}>Open knowledge</button>);
      actions.push(<button key="dismiss" type="button" className="btn sm" disabled={!canAct}
        title={offline ?? 'Hide it until the knowledge is back under the limit'}
        onClick={() => void state().dismissBrief(attention.id)}>Dismiss</button>);
    } else if (knowledgeWorkspace || kind === KNOWLEDGE_PROPOSALS) {
      if (knowledgeWorkspace) actions.push(<button key="review" type="button" className="btn p sm" title="Review the proposed workspace knowledge" onClick={() => { state().setNeedsOpen(false); state().openKnowledge(knowledgeWorkspace); }}>Review</button>);
    } else {
      actions.push(<button key="resolve" type="button" className="btn sm" title={live ? 'Release the contested lease through the daemon' : 'Demo board: Resolve clears the item locally'} onClick={() => state().resolveAttention(attention.id)}>Resolve</button>);
    }
  }
  if (withOpen && runId && !knowledgeWorkspace) {
    actions.push(<button key="open" type="button" className="btn ghost sm" onClick={() => openPlan(runId, stageId)}>Open plan</button>);
  }
  return <>{actions}</>;
}

/** A detail panel under its item: the base-branch picker, disk space and prunable worktrees, or a saved screen. */
function AttentionDetail({ item }: { item: AttentionItem }) {
  const live = usePool((s) => s.conn === 'live');
  return (
    <div id={detailPanelId(item.id)} className="attn-detail" data-kind={item.kind}>
      {item.kind === BASE_BRANCH
        ? <BaseBranchPicker key={item.id} item={item} live={live} onDone={() => usePool.getState().openAttentionDetail(null)} />
        : item.kind === WORKER_STALLED
          ? <pre className="attn-screen" aria-label="Last lines of the worker's screen">{(item.screenLines ?? []).join('\n')}</pre>
          : item.kind === CLAUDE_DIALOG
            ? <pre className="attn-screen" aria-label="Claude Code's dialog">{(item.screenLines ?? []).join('\n')}</pre>
            : item.kind === INPUT_HELD
              ? <pre className="attn-screen" aria-label="Last lines of the pane's screen">{(item.screenLines ?? []).join('\n')}</pre>
              : <WorktreeSpace key={item.id} item={item} live={live} />}
    </div>
  );
}

/**
 * One compact inline item in the Plan view: a brief as a slim (a step row)
 * or compact (the Step tab, the callout) BriefCard answered in place,
 * Details for the rest and Open for the reading sheet; other needs as
 * kind, what it is about and their actions.
 */
function NeedInline({ item, phase = 'live', variant = 'slim' }: { item: NeedItem; phase?: LeavePhase; variant?: InlineVariant }) {
  const attention = useAttention(item);
  const sheet = useBriefSheet();
  const current = usePool((s) => (item.briefId ? s.briefs.find((candidate) => candidate.id === item.briefId) : undefined));
  // The brief as last shown, for its card while it leaves (a daemon item's brief is gone by then).
  const shown = useRef(current);
  if (current && (phase === 'live' || current.status !== 'open')) shown.current = current;
  const brief = phase === 'live' ? current : shown.current;
  if (brief && answersInPlace(brief)) {
    // Resolved while its need waits for the next snapshot: it already reads as done.
    const leaving = phase === 'live' && brief.status !== 'open' ? 'done' : phase;
    return (
      <div className="need-inline-brief" data-kind={item.kind}>
        <BriefCard key={`${brief.id}\n${briefRevision(brief)}`} brief={brief} headingLevel={4} variant={variant} leaving={leaving} onOpen={sheet ? () => sheet.open(brief.id) : undefined} />
      </div>
    );
  }
  if (phase !== 'live') return null;
  const text = item.kind === 'attention' ? item.title : item.detail || item.title;
  return (
    <div className={'need-inline ' + item.kind} data-kind={item.kind} data-attention-kind={attention?.kind}>
      <b className="need-inline-kind">{needLabel(item)}</b>
      <span className="need-inline-text" title={text}>{text}</span>
      <span className="need-inline-actions"><NeedActions item={item} attention={attention} /></span>
    </div>
  );
}

/** The selected plan's own items that the step rows do not show themselves. Workspace-wide knowledge stays in the drawer. */
function usePlanNeeds(runId: string | null): NeedItem[] {
  const items = usePool(needItemsFor);
  const attention = usePool((s) => s.attention);
  return useMemo(() => items.filter((item) => item.runId === runId && !(item.attentionId && attention.some((candidate) => candidate.id === item.attentionId && knowledgeWorkspaceOf(candidate)))), [items, runId, attention]);
}

/** How an inline brief shows: slim in a step row, compact in the Step tab and the callout, full in the step view. */
type InlineVariant = Extract<BriefCardVariant, 'slim' | 'compact' | 'full'>;

/** Plan-level items (base branch, landing conflict, the orchestrator waiting) in one compact callout at the top of the plan panel's scrolling body. */
export function PlanNeedsCallout({ runId }: { runId: string | null }) {
  const all = usePlanNeeds(runId);
  const items = useMemo(() => all.filter((item) => !item.stageId), [all]);
  const ref = useRef<HTMLElement>(null);
  const shown = useLeavingNeeds(items, ref);
  if (!shown.length) return null;
  return (
    <section ref={ref} className="plan-needs" aria-label="Needs you in this plan">
      <InlineNeeds shown={shown} variant="compact" />
    </section>
  );
}

/** Inline items with the ones whose brief was just answered or dismissed, leaving (use-leaving). */
function useLeavingNeeds(items: readonly NeedItem[], container: React.RefObject<HTMLElement | null>) {
  const briefs = usePool((s) => s.briefs);
  const keyed = useMemo(() => items.filter((item, at) => !item.briefId || items.findIndex((other) => other.briefId === item.briefId) === at), [items]);
  return useLeaving(keyed, (item) => (item.briefId ? `brief:${item.briefId}` : item.key), {
    container,
    revisionOf: (item) => briefRevision(item.briefId ? briefs.find((brief) => brief.id === item.briefId) : undefined),
  }).filter((entry) => entry.phase === 'live' || !!entry.item.briefId);
}

function InlineNeeds({ shown, variant }: { shown: ReturnType<typeof useLeavingNeeds>; variant?: InlineVariant }) {
  return (
    <>
      {shown.map((entry) => (
        <LeaveRow key={entry.key} leaveKey={entry.key} phase={entry.phase} updated={entry.updated}>
          <NeedInline item={entry.item} phase={entry.phase} variant={variant} />
        </LeaveRow>
      ))}
    </>
  );
}

/**
 * Briefs the orchestrator handed to the user (escalated, or left past its
 * escalation time), of this plan and its subplans, under the orchestrator:
 * each with the orchestrator's note and Answer, which opens it in the drawer.
 * While the plan panel is shown (`panelShown`), the ones its step rows and
 * callout answer in place are left to them, so each shows once.
 */
export function EscalatedBriefs({ runId, panelShown = false }: { runId: string; panelShown?: boolean }) {
  const briefs = usePool((s) => s.briefs);
  const runs = usePool((s) => s.runs);
  const inPanel = usePanelBriefIds(runId);
  const escalated = useMemo(() => {
    const plan = new Set([runId, ...runs.filter((run) => run.parent === runId).map((run) => run.id)]);
    return briefs.filter((brief) => brief.status === 'open' && brief.to === 'user' && !!brief.escalated_at && !!brief.run_id && plan.has(brief.run_id)
      && !(panelShown && inPanel.has(brief.id)));
  }, [briefs, runs, runId, panelShown, inPanel]);
  if (!escalated.length) return null;
  return (
    <section className="orch-escalated" aria-label="Handed to you by the orchestrator">
      <p className="orch-escalated-head">Handed to you by the orchestrator</p>
      {escalated.map((brief) => (
        <div key={brief.id} className="need-inline question" data-brief-escalated={brief.id}>
          <b className="need-inline-kind">{brief.title}</b>
          <span className="need-inline-text" title={brief.escalation_note ?? undefined}>{brief.escalation_note?.trim() || 'Handed this to you.'}</span>
          <span className="need-inline-actions">
            <button type="button" className="btn sm p" onClick={() => usePool.getState().openBrief(brief.id)}>Answer</button>
          </span>
        </div>
      ))}
    </section>
  );
}

/** Kinds a step row shows itself (Approve, Retry, the failure). */
const STEP_OWN: ReadonlySet<NeedKind> = new Set(['approval', 'failed', 'blocked']);

/** Briefs the plan panel answers in place: in the callout (no step) or in the row of one of the plan's steps. */
function usePanelBriefIds(runId: string): ReadonlySet<string> {
  const items = usePlanNeeds(runId);
  // The panel's steps are the selected plan's.
  const stages = usePool((s) => (s.runId === runId ? s.stages : s.runStages[runId]));
  return useMemo(() => new Set(items
    .filter((item) => !!item.briefId && (!item.stageId || (!STEP_OWN.has(item.kind) && !!stages?.some((stage) => stage.id === item.stageId))))
    .map((item) => item.briefId!)), [items, stages]);
}

/** A step's own items (a worker's question or reply, a stalled worker, a held lease) in its row (slim cards) or the Step tab (compact). */
export function StepNeeds({ runId, stageId, variant }: { runId: string | null; stageId: string; variant?: InlineVariant }) {
  const all = usePlanNeeds(runId);
  const items = useMemo(() => all.filter((item) => item.stageId === stageId && !STEP_OWN.has(item.kind)), [all, stageId]);
  const ref = useRef<HTMLDivElement>(null);
  const shown = useLeavingNeeds(items, ref);
  if (!shown.length) return null;
  return <div ref={ref} className="step-needs"><InlineNeeds shown={shown} variant={variant} /></div>;
}

const UNFINISHED = new Set(['queued', 'running', 'blocked']);

/**
 * A landing conflict's resolution stage: Add resolution stage asks the daemon
 * for it (`run-add-resolution-stage`) and waits while the request or the
 * stage is unfinished; View stage opens it in the plan. Live only.
 */
export function ResolutionActions({ item }: { item: AttentionItem }) {
  const runId = item.runId!;
  const key = resolutionKey(runId, item.repo);
  const live = usePool((s) => s.conn === 'live');
  const pending = usePool((s) => !!s.resolutionPending[key]);
  const stageId = usePool((s) => item.stageId ?? s.resolutionStages[key]);
  const stage = usePool((s) => (stageId ? stagesForRun(s, runId).find((candidate) => candidate.id === stageId) : undefined));
  const working = !!stage && UNFINISHED.has(stage.status);
  const title = !live ? 'Connect to the daemon to add a resolution stage'
    : working ? `${stage.title} is ${stage.status}; land again once it is done`
    : 'Add a step at the end of the plan that merges the base into the plan branch and resolves the conflict';
  return (
    <>
      <button type="button" className="btn sm" disabled={!live || pending || working} aria-busy={pending || undefined} title={title}
        onClick={() => void usePool.getState().addResolutionStage(runId, item.repo || undefined)}>
        {pending ? 'Adding…' : working ? 'Stage added' : 'Add resolution stage'}
      </button>
      {stageId && (
        <button type="button" className="btn ghost sm" title={stage ? `Open ${stage.title}` : 'Open the resolution stage'} onClick={() => usePool.getState().openStage(runId, stageId)}>
          View stage
        </button>
      )}
    </>
  );
}

/** Why the daemon refused a landing conflict's resolution stage. */
export function ResolutionError({ item, className, as: Tag = 'span' }: { item: AttentionItem; className: string; as?: 'span' | 'p' }) {
  const error = usePool((s) => (item.runId ? s.resolutionErrors[resolutionKey(item.runId, item.repo)] : undefined));
  return error ? <Tag className={className} role="alert" title={error}>Not added: {error}</Tag> : null;
}

/**
 * A stalled worker: its last screen, its pane, one more nudge, or a new
 * attempt. Restarting stops the worker, so it asks for a second click; the
 * new attempt continues from the kept checkout.
 */
function StalledActions({ item, live, detail, open, panelId, onToggle }: { item: AttentionItem; live: boolean; detail: string | null; open: boolean; panelId: string; onToggle: () => void }) {
  const paneId = usePool((s) => s.agents.find((agent) => agent.id === item.agentId)?.pane_id);
  const [confirming, setConfirming] = useState(false);
  const attemptId = item.attemptId;
  const offline = live ? undefined : 'Connect to the daemon to act on the worker';
  return (
    <span className="attn-actions-inline" role="group" aria-label="Stalled worker actions">
      {detail && (
        <button className="btn sm" aria-expanded={open} aria-controls={open ? panelId : undefined} onClick={onToggle}>
          {detail}
        </button>
      )}
      <button className="btn sm" disabled={!paneId} title={paneId ? "Open the worker's terminal" : 'The worker has no pane here'} onClick={() => { if (!paneId) return; usePool.getState().setNeedsOpen(false); usePool.getState().openPane(paneId); }}>
        Open pane
      </button>
      <button className="btn sm" disabled={!live || !attemptId} title={offline ?? 'Type the nudge into the worker again'} onClick={() => attemptId && usePool.getState().nudgeAttempt(attemptId)}>
        Nudge again
      </button>
      {confirming ? (
        <button className="btn sm p danger" disabled={!live || !attemptId} title="Stops this worker; a new attempt continues from its checkout"
          onClick={() => { setConfirming(false); if (attemptId) usePool.getState().restartAttempt(attemptId); }}>
          Confirm restart
        </button>
      ) : (
        <button className="btn sm" disabled={!live || !attemptId} title={offline ?? 'Stop this worker and start the step again in a new attempt'} onClick={() => setConfirming(true)}>
          Restart attempt
        </button>
      )}
    </span>
  );
}

/**
 * A plan merge held by a main-mode session's dirty checkout clears itself
 * once the session commits, lands or is discarded: no lease to Resolve, so
 * it opens the session instead.
 */
/**
 * A merge held for risky paths. The tooltip names each file, its glob and
 * why it is risky. Rerun (worker exited) and Allow set the step to the level
 * the files need; Accept the risk merges them at the step's own level (a
 * second click confirms).
 */
export function RiskyActions({ item, live }: { item: AttentionItem; live: boolean }) {
  const [confirming, setConfirming] = useState(false);
  const attemptId = item.attemptId!;
  const level = item.testLevel ? TEST_LEVEL_LABEL[item.testLevel] : 'the level they need';
  const files = (item.risky ?? []).map((risky) => `${risky.repo ? `${risky.repo}/` : ''}${risky.path} (${risky.glob}, min ${TEST_LEVEL_LABEL[risky.min_level]}): ${risky.reason}`).join('\n');
  const offline = live ? undefined : 'Connect to the daemon to answer';
  const resolve = (acceptRisk: boolean) => usePool.getState().resolveRisky(attemptId, acceptRisk);
  return (
    <span className="attn-actions-inline" role="group" aria-label="Held merge actions">
      {item.kind === RISKY_RERUN ? (
        <button type="button" className="btn sm p" disabled={!live} title={offline ?? `Set the step to ${level} and start it again from its kept checkout\n${files}`} onClick={() => resolve(false)}>
          Rerun at {level}
        </button>
      ) : (
        <>
          <button type="button" className="btn sm p" disabled={!live} title={offline ?? `Set this step to ${level}, above the plan's max level; the worker tests at it, then merges\n${files}`} onClick={() => resolve(false)}>
            Allow {level}
          </button>
          {confirming ? (
            <button type="button" className="btn sm danger" disabled={!live} title="Merge these files at the step's own level, without testing at the level they need" onClick={() => { setConfirming(false); resolve(true); }}>
              Confirm accept
            </button>
          ) : (
            <button type="button" className="btn sm" disabled={!live} title={offline ?? `Merge without testing at ${level}\n${files}`} onClick={() => setConfirming(true)}>
              Accept the risk
            </button>
          )}
        </>
      )}
    </span>
  );
}

function SessionHoldAction({ item, session, onOpen }: { item: AttentionItem; session?: { id: string; title: string }; onOpen: (sessionId: string) => void }) {
  if (!session) return <span className="attn-note" title={item.label}>held by a session</span>;
  return (
    <button className="btn sm" title={`Commit, land or discard ${session.title} to release the held merge`} onClick={() => onOpen(session.id)}>
      Open session
    </button>
  );
}

/**
 * Pick a plan's base branch with the BranchPicker: the repo's branches
 * (`repo-branches` by run), recommended first, each with its deploy warning
 * and evidence; until they load, the candidates the item offered. The
 * choice applies to this plan (`run-set-base-branch`) or every plan of the
 * workspace (`workspace-set-base-branch`).
 */
function BaseBranchPicker({ item, live, onDone }: { item: AttentionItem; live: boolean; onDone: () => void }) {
  const runId = item.runId!;
  const repo = item.repo ?? '';
  const candidates = useMemo(() => orderedCandidates(item.baseCandidates ?? []).map(candidateBranch), [item.baseCandidates]);
  const run = usePool((s) => s.runs.find((candidate) => candidate.id === runId));
  const demo = usePool((s) => s.conn === 'demo');
  const error = usePool((s) => s.baseBranchErrors[`${runId}
${repo}`]);
  const load = useRepoBranches({ run_id: runId }, { enabled: live || demo });
  const listing = load.status === 'ready' ? load.listing.repos.find((candidate) => candidate.repo === repo) : undefined;
  const branches = listing && !listing.error && listing.branches.length ? listing.branches : candidates;
  // Until the user picks, the suggestion: never a branch that deploys on push or was not checked.
  const [choice, setPicked] = useState<string | null>(null);
  const picked = choice ?? suggestedBranch({ branches }) ?? '';
  const [scope, setScope] = useState<'plan' | 'workspace'>('plan');
  const [pending, setPending] = useState(false);
  const uid = useId();
  const chosen = branches.find((branch) => branch.name === picked) ?? candidates.find((branch) => branch.name === picked);
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!live || !chosen || pending) return;
    setPending(true);
    void usePool.getState().setBaseBranch(runId, repo, chosen.name, !!chosen.remote_only, scope).then((ok) => {
      setPending(false);
      if (ok) onDone();
    });
  };
  const legendId = `${uid}-legend`;
  return (
    <form className="attn-form" onSubmit={submit}>
      <div className="attn-choices">
        <span id={legendId} className="attn-legend">Base branch{repo ? ` for ${repo}` : ''}{run ? ` · ${run.title}` : ''}</span>
        <BranchPicker mode="inline" labelledBy={legendId} branches={branches} value={picked || null} disabled={!live}
          onChange={(choice) => { if (choice.kind === 'branch') setPicked(choice.branch.name); }} />
        {load.status === 'error' && <p className="attn-note">Only the offered branches are listed: {load.error}</p>}
      </div>
      <fieldset className="attn-scope">
        <legend>Use it for</legend>
        <label><input type="radio" name={`${uid}-scope`} checked={scope === 'plan'} disabled={!live} onChange={() => setScope('plan')} /> This plan</label>
        <label><input type="radio" name={`${uid}-scope`} checked={scope === 'workspace'} disabled={!live} onChange={() => setScope('workspace')} /> Every plan in this workspace</label>
      </fieldset>
      {error && <p className="attn-error" role="alert">Not applied: {error}</p>}
      <div className="attn-actions">
        <button type="submit" className="btn sm p" disabled={!live || !chosen || pending} aria-busy={pending || undefined}>
          {pending ? 'Setting…' : `Use ${picked || 'branch'}`}
        </button>
      </div>
      {!live && <p className="attn-note">Connect to the daemon to choose a base branch.</p>}
    </form>
  );
}

/**
 * Low disk space and kept worktrees: free and needed space, and the
 * worktrees that could be reclaimed with their size and why they are kept.
 * Only entries of the stale-worktrees report can be pruned; plan checkouts
 * and recycled worker checkouts a low-disk item lists go with their plan.
 */
function WorktreeSpace({ item, live }: { item: AttentionItem; live: boolean }) {
  const attention = usePool((s) => s.attention);
  const pending = usePool((s) => s.prunePending);
  const error = usePool((s) => s.pruneError);
  const [selected, setSelected] = useState<string[]>([]);
  const entries = item.worktrees ?? [];
  const prunable = item.kind === STALE_WORKTREES ? new Set(entries.map((entry) => entry.path)) : prunablePaths(entries, attention);
  const chosen = selected.filter((path) => prunable.has(path) && entries.some((entry) => entry.path === path));
  const chosenBytes = entries.filter((entry) => chosen.includes(entry.path)).reduce((sum, entry) => sum + (entry.bytes ?? 0), 0);
  const toggle = (path: string, on: boolean) => setSelected((current) => (on ? [...current, path] : current.filter((candidate) => candidate !== path)));
  const prune = () => {
    if (!live || !chosen.length || pending) return;
    void usePool.getState().pruneWorktrees(chosen).then((ok) => { if (ok) setSelected([]); });
  };
  return (
    <div className="attn-form">
      {item.kind === LOW_DISK && (
        <dl className="attn-space">
          <div><dt>Free</dt><dd>{formatBytes(item.freeBytes)}</dd></div>
          <div><dt>Needed</dt><dd>{formatBytes(item.neededBytes)}</dd></div>
          {item.freeBytes != null && item.neededBytes != null && item.neededBytes > item.freeBytes && (
            <div><dt>Short by</dt><dd>{formatBytes(item.neededBytes - item.freeBytes)}</dd></div>
          )}
        </dl>
      )}
      {entries.length ? (
        <fieldset className="attn-worktrees">
          <legend>{item.kind === LOW_DISK ? 'Largest reclaimable worktrees' : 'Kept worktrees'}</legend>
          {entries.map((entry) => (
            <WorktreeRow key={entry.path} entry={entry} prunable={prunable.has(entry.path)} checked={chosen.includes(entry.path)} disabled={!live || pending} onChange={toggle} />
          ))}
        </fieldset>
      ) : <p className="attn-note">No reclaimable worktrees were found; free space on the volume or move worktrees to another drive.</p>}
      {error && <p className="attn-error" role="alert">Not all pruned: {error}</p>}
      {prunable.size > 0 && (
        <div className="attn-actions">
          <span className="attn-note">Pruning deletes the folders; commits stay on their branches.</span>
          <button type="button" className="btn sm p" disabled={!live || !chosen.length || pending} aria-busy={pending || undefined} onClick={prune}>
            {pending ? 'Pruning…' : chosen.length ? `Prune ${chosen.length} (${formatBytes(chosenBytes)})` : 'Prune selected'}
          </button>
        </div>
      )}
      {!live && <p className="attn-note">Connect to the daemon to prune worktrees.</p>}
    </div>
  );
}

function WorktreeRow({ entry, prunable, checked, disabled, onChange }: { entry: WorktreeEntry; prunable: boolean; checked: boolean; disabled: boolean; onChange: (path: string, on: boolean) => void }) {
  const text = (
    <span className="attn-choice-text">
      <span className="attn-choice-name">
        <code title={entry.path}>{entry.path}</code>
        <span className="attn-size">{formatBytes(entry.bytes)}</span>
        {entry.cache_bytes ? <span className="attn-size" title="Build caches (a Cargo target, .angular, …): Sambl deletes them once the checkout is idle">{formatBytes(entry.cache_bytes)} build caches</span> : null}
      </span>
      <span className="attn-note">{[entry.repo, entry.branch, entry.reason].filter(Boolean).join(' · ')}</span>
    </span>
  );
  if (!prunable) return <div className="attn-choice" data-kept="true">{text}</div>;
  return (
    <label className="attn-choice">
      <input type="checkbox" checked={checked} disabled={disabled} onChange={(event) => onChange(entry.path, event.target.checked)} />
      {text}
    </label>
  );
}
