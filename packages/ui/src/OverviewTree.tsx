import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useShallow } from 'zustand/react/shallow';
import { runLabelOf } from './run-label';
import { createPortal } from 'react-dom';
import { findOrchestrator, groupStatusOf, planStatusOf, usePool, type PlanArchiveResult, type PoolState } from './store';
import { childrenOf, workspaceKey, workspaceLabel, type PlanNode, type RunSummary } from './runs-model';
import { currentStep, lastActivityAt } from './home-model';
import { PLAN_STATUS_LABEL, countsAsNeed, groupBreakdown, hasRunningStep, needsYouItems, needsYouLabel, stagesForRun, waitLabel, waitReason, type GroupStatusSummary, type NeedItem, type PlanStatusSummary } from './plan-status';
import { WAITING, isWaitingQuestion, type AttentionItem } from './attention-model';
import { openSessions, sessionLive, sessionOutputAt, type SessionSummary } from './sessions-model';
import { NeedActions, needItemsFor, updateCountFor, updatesLabel } from './NeedsDrawer';
import { BriefCard, CARD_KEYS } from './BriefCard';
import { CreatePlanDialog, type CreatePlanTarget } from './CreatePlanDialog';
import { OverviewRoles, OwnerChip } from './RolesGroup';
import { PlanCount, PlanGlyph, RepliedDot, initials, sessionMeta } from './Sidebar';
import { SessionMark, StatusMark, type MarkKind } from './StatusMark';
import { planAgentRows } from './sidebar-model';
import { changedFilesLabel, useSessionPreview } from './SessionView';
import { PauseError } from './PauseControl';
import { Icon } from './icons';
import { Spinner, usePauseInflight } from './Busy';
import { useNow } from './use-now';
import { ContactHint, PinMark } from './PlanContact';
import { ArchiveSuggestionsSection } from './ArchiveSuggestions';
import {
  isUnread, keepOrder, landPhase, needHeadline, needsStrip, newsAt, oneLine, overviewWorkspaces, planActivity, planDoing, staleCandidates, unseenWaiting,
  waitingKey, workspaceOpen, type LandPhase, type OverviewWorkspace, type StaleCandidate, type StripCard,
} from './overview-tree';
import {
  ROW_FILTERS, byRecent, currentStepCells, isHot, moveRow, moveStep, nowCell, rowPasses, segmentSlots, shortAge, stepPanes, stepSegments,
  type NowCell, type RowFilter, type RowSort, type StepSegment,
} from './overview-table';

/*
 * The Overview's Plans tab (v6, docs/mockups/v6/01-overview.html): the
 * needs-you list on top (one calm row per plan or session, at most four, the
 * rest behind "+N"; the focused row's brief opens under it and answers
 * there), then every workspace's plans on a fixed column grid, 38 px a row
 * with hairline dividers: status, title with its needs-you count, a thin
 * step bar with done/total, Now (the step that waits on the user, else the
 * one that runs, with its agent's state), agents and last activity.
 * Sessions sit in their workspace. Done and archived plans fold behind one
 * quiet line. The filters (quiet tabs) and the Display menu (the order) sit
 * in the Overview's header bar (portals into its slots); they read the
 * snapshot only.
 *
 * Keys: J/K row, H/L step within a row, Enter opens the plan or step, N new
 * plan, Z folds or unfolds done plans, 1-9 answer on the focused row's card.
 * Step segments and Now cells carry data-pane for the Terminal peek (later).
 */

/** The strip shows this many cards; the rest fold into "+N". */
const STRIP_MAX = 4;

/** What a plan row shows, derived once per store change. */
export interface PlanFacts {
  /** The row's status: a parent's group status, else its own. */
  summary: PlanStatusSummary;
  group: GroupStatusSummary | null;
  land: LandPhase;
  /** Needs-you count as the sidebar counts it. */
  needs: number;
  /** Every need of the plan (counted ones and updates), most urgent first. */
  items: NeedItem[];
  /** An agent replied (shown quietly, never counted). */
  replied: boolean;
  doing: string;
  /** The clock glyph's tooltip while it waits for a sibling plan. */
  waitTitle: string | null;
  /** The orchestrator's open waiting label (its TL;DR or last words). */
  said?: string;
  lastAt?: number;
  unread: boolean;
}

type TreeState = Pick<PoolState, 'runs' | 'runId' | 'stages' | 'runStages' | 'attention' | 'messages' | 'attempts' | 'briefs' | 'seen'>;

export interface TreeModel {
  workspaces: OverviewWorkspace[];
  facts: Map<string, PlanFacts>;
  /** Plans ready to land, in sidebar order. */
  readyToLand: string[];
}

/** The tree with each plan's facts, from the store. */
export function treeModel(s: TreeState): TreeModel {
  const status = { runId: s.runId, stages: s.stages, runStages: s.runStages };
  const context = { messages: s.messages, attempts: s.attempts, briefs: s.briefs };
  const waitingOf = new Map<string, AttentionItem[]>();
  for (const item of s.attention) {
    if (item.kind !== WAITING || !item.runId) continue;
    waitingOf.set(item.runId, [...(waitingOf.get(item.runId) ?? []), item]);
  }
  const facts = new Map<string, PlanFacts>();
  const factsOf = (run: RunSummary): PlanFacts => {
    const known = facts.get(run.id);
    if (known) return known;
    const own = planStatusOf(status, run);
    const group = groupStatusOf(status, s.runs, run.id);
    const summary = group ?? own;
    const children = group ? childrenOf(s.runs, run.id).filter((child) => !child.archived) : [];
    const members = [run, ...children];
    const stagesOf = (id: string) => stagesForRun(status, id);
    const step = members.map((member) => currentStep(stagesOf(member.id))).find(Boolean);
    const stuck = members.flatMap((member) => stagesOf(member.id)).find((stage) => stage.accepted && (stage.status === 'failed' || stage.status === 'blocked'))?.title;
    const waiting = summary.status === 'waiting' ? waitLabel(run, s.runs) : null;
    const land = landPhase(summary, run.branches);
    const archived = !!run.archived;
    const waitingItems = waitingOf.get(run.id) ?? [];
    // The orchestrator's own turn: a waiting item of no step.
    const said = oneLine(waitingItems.find((item) => !item.stageId)?.label) || undefined;
    const lastAt = members.reduce<number | undefined>((latest, member) => {
      const at = lastActivityAt(member.id, s.messages, s.attempts);
      return at !== undefined && (latest === undefined || at > latest) ? at : latest;
    }, undefined);
    const items = archived ? [] : needsYouItems(stagesOf(run.id), s.attention, run.id, context);
    const result: PlanFacts = {
      summary, group, land, items,
      needs: items.filter(countsAsNeed).length,
      replied: !archived && waitingItems.some((item) => item.waiting === 'replied'),
      doing: planDoing({ status: summary.status, total: summary.total, needsApproval: summary.needsApproval, step, stuck, waiting, land }),
      waitTitle: !group && waiting ? `${waiting}. ${waitReason(run, s.runs) ?? ''}`.trim() : null,
      said, lastAt,
      unread: !archived && isUnread(s.seen, run.id, newsAt(run.id, s.messages, s.attempts, s.briefs), waitingItems.map(waitingKey)),
    };
    facts.set(run.id, result);
    return result;
  };
  const workspaces = overviewWorkspaces(s.runs, (node) => factsOf(node.run).summary.status === 'done'
    && ![node.run, ...node.children].some((run) => factsOf(run).land === 'ready'),
  (runId) => planActivity(runId, s.messages, s.attempts, s.briefs));
  for (const workspace of workspaces) for (const node of [...workspace.plans, ...workspace.done, ...workspace.archived]) [node.run, ...node.children].forEach(factsOf);
  const readyToLand = workspaces.flatMap((workspace) => [...workspace.plans, ...workspace.done])
    .flatMap((node) => [node.run, ...node.children])
    .filter((run) => !run.archived && facts.get(run.id)?.land === 'ready')
    .map((run) => run.id);
  return { workspaces, facts, readyToLand };
}

export function useTreeModel(): TreeModel {
  const runs = usePool((s) => s.runs);
  const runId = usePool((s) => s.runId);
  const stages = usePool((s) => s.stages);
  const runStages = usePool((s) => s.runStages);
  const attention = usePool((s) => s.attention);
  const messages = usePool((s) => s.messages);
  const attempts = usePool((s) => s.attempts);
  const briefs = usePool((s) => s.briefs);
  const seen = usePool((s) => s.seen);
  return useMemo(
    () => treeModel({ runs, runId, stages, runStages, attention, messages, attempts, briefs, seen }),
    [runs, runId, stages, runStages, attention, messages, attempts, briefs, seen],
  );
}

/** The cards on top, in the order taken when the Overview opened. */
function useStripCards(model: TreeModel, open: boolean, openCount: number): StripCard[] {
  const items = usePool(needItemsFor);
  const sessions = usePool((s) => s.sessions);
  const attention = usePool((s) => s.attention);
  const seen = usePool((s) => s.seen);
  const roles = usePool((s) => s.roles);
  const cards = useMemo(() => needsStrip({
    items,
    sessionIds: new Set(openSessions(sessions).map((session) => session.id)),
    roleIds: new Set(roles.flatMap((role) => (role.run_id ? [role.run_id] : []))),
    replyUnread: (item) => {
      const waiting = attention.find((candidate) => candidate.id === item.attentionId);
      return !!waiting && !!item.runId && unseenWaiting(seen.marks[item.runId], [waitingKey(waiting)]).length > 0;
    },
    readyToLand: model.readyToLand,
  }), [items, sessions, roles, attention, seen, model.readyToLand]);
  // Nothing reshuffles under the cursor while the Overview is open.
  const frozen = useRef<{ count: number; order: string[] } | null>(null);
  const ids = cards.map((card) => card.id);
  if (open && frozen.current?.count !== openCount) frozen.current = { count: openCount, order: ids };
  const order = keepOrder(open ? frozen.current?.order ?? null : null, ids);
  const byId = new Map(cards.map((card) => [card.id, card] as const));
  return order.map((id) => byId.get(id)!);
}

/* ------------------------------------------------------------------ */
/* Rows                                                                */
/* ------------------------------------------------------------------ */

/** One row of the table: a plan (nested under its parent) or a session. */
export interface TableRow {
  id: string;
  kind: 'plan' | 'session';
  /** The workspace it sits in (the fold key); '' for sessions of no workspace. */
  ws: string;
  run?: RunSummary;
  session?: SessionSummary;
  nested: boolean;
  /** Behind the done fold. */
  folded: boolean;
  archived: boolean;
}

type SessionState = 'live' | 'sleeping' | 'idle';

export interface SessionFacts { state: SessionState; questions: number; outputAt?: number }

/** A workspace's rows in order: active plans (subplans nested), its sessions, then the folded done and archived plans. */
export function workspaceRows(workspace: OverviewWorkspace, sessions: readonly SessionSummary[]): TableRow[] {
  const planRows = (nodes: PlanNode[], folded: boolean, archived = false): TableRow[] => nodes.flatMap(({ run, children }) => [
    { id: run.id, kind: 'plan' as const, ws: workspace.key, run, nested: false, folded, archived },
    ...children.map((child) => ({ id: child.id, kind: 'plan' as const, ws: workspace.key, run: child, nested: true, folded, archived })),
  ]);
  return [
    ...planRows(workspace.plans, false),
    ...sessions.map((session) => ({ id: session.id, kind: 'session' as const, ws: workspace.key, session, nested: false, folded: false, archived: false })),
    ...planRows(workspace.done, true),
    ...planRows(workspace.archived, true, true),
  ];
}

/** Sessions by the workspace key their folder gives. */
export function sessionsByWorkspace(sessions: readonly SessionSummary[], keys: ReadonlySet<string>): { byKey: Map<string, SessionSummary[]>; loose: SessionSummary[] } {
  const byKey = new Map<string, SessionSummary[]>();
  const loose: SessionSummary[] = [];
  for (const session of sessions) {
    const key = workspaceKey(session.root, session.id);
    if (!keys.has(key)) { loose.push(session); continue; }
    byKey.set(key, [...(byKey.get(key) ?? []), session]);
  }
  return { byKey, loose };
}

export const LOOSE_SESSIONS: OverviewWorkspace = { key: '', label: 'Sessions', plans: [], done: [], archived: [] };

const MAC = typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(navigator.platform);
const MOD = MAC ? '⌘' : 'Ctrl+';
const plural = (n: number, one: string, many = one + 's') => `${n} ${n === 1 ? one : many}`;

const isTyping = (target: EventTarget | null) => target instanceof HTMLElement && (target.isContentEditable || /^(TEXTAREA|INPUT|SELECT)$/.test(target.tagName));

/** Where the Plans tab puts its header controls: the filter tabs and the Display / New plan actions. */
export interface HeadSlots { tabs: HTMLElement | null; actions: HTMLElement | null }

/** The Plans tab: the needs-you list, then the table; its filters and actions in the header's slots. */
export function OverviewPlans({ open, openCount, hidden, slots }: { open: boolean; openCount: number; hidden: boolean; slots?: HeadSlots }) {
  const model = useTreeModel();
  const cards = useStripCards(model, open, openCount);
  const allSessions = usePool((s) => s.sessions);
  const sessions = useMemo(() => openSessions(allSessions), [allSessions]);
  const sessionFacts = useSessionFacts(sessions);
  const now = useNow(15_000);
  const updates = usePool(updateCountFor);
  const canCreate = usePool((s) => s.conn === 'live' || s.conn === 'demo');
  const [filter, setFilter] = useState<RowFilter>('all');
  const [sort, setSort] = useState<RowSort>('tree');
  /** Workspaces whose done plans are unfolded. */
  const [unfolded, setUnfolded] = useState<Record<string, boolean>>({});
  /** The focused row (the keyboard's): the current plan or session until the user moves, then where J/K went. */
  const currentId = usePool((s) => (s.homeFrom === 'session' ? s.sessionId : s.runId));
  const [moved, setMoved] = useState<string | null | undefined>(undefined);
  const sel = moved === undefined ? currentId : moved;
  const setSel = (next: string | null) => setMoved(next);
  const [kstep, setKstep] = useState<string | null>(null);
  const [creating, setCreating] = useState<CreatePlanTarget | null>(null);
  // The H/L step cursor is state, not focus: it asks the terminal peek (TerminalPeek) for the step's terminal itself.
  useEffect(() => {
    if (!open || hidden) return;
    const focused = kstep ? document.querySelector('.ov-row.sel .kf[data-peek], .ov-row.sel .ov-now.kf') : null;
    if (focused) focused.dispatchEvent(new CustomEvent('sambl-peek', { bubbles: true }));
    else document.dispatchEvent(new CustomEvent('sambl-peek-off'));
  }, [kstep, sel, open, hidden]);

  const keys = useMemo(() => new Set(model.workspaces.map((workspace) => workspace.key)), [model.workspaces]);
  const grouped = useMemo(() => sessionsByWorkspace(sessions, keys), [sessions, keys]);
  const workspaces = grouped.loose.length ? [...model.workspaces, LOOSE_SESSIONS] : model.workspaces;

  // Every row the table shows, in order, with the filter and the sort applied (folded rows only when unfolded).
  const rowFacts = (row: TableRow) => {
    if (row.kind === 'session') return { needs: sessionFacts.get(row.id)?.questions ?? 0, status: sessionFacts.get(row.id)?.state ?? 'idle' as const };
    const facts = model.facts.get(row.id);
    return { needs: facts?.needs ?? 0, status: facts?.summary.status ?? 'ready' as const, running: !!facts && hasRunningStep({ running: facts.summary.running, paused: row.run?.paused }) };
  };
  const lastOf = (row: TableRow) => (row.kind === 'plan' ? model.facts.get(row.id)?.lastAt : sessionFacts.get(row.id)?.outputAt);
  const counts: Record<RowFilter, number> = { all: 0, needs: 0, running: 0, waiting: 0, done: 0 };
  // Done reads the plans behind the fold too (never the archived ones); the others only the active rows.
  const passes = (id: RowFilter, row: TableRow) => (id === 'done' ? !row.archived : !row.folded) && rowPasses(id, rowFacts(row));
  const sections = workspaces.map((workspace) => {
    const all = workspaceRows(workspace, workspace.key ? grouped.byKey.get(workspace.key) ?? [] : grouped.loose);
    for (const row of all) for (const { id } of ROW_FILTERS) if (passes(id, row)) counts[id] += 1;
    const shown = all.filter((row) => (filter === 'all' ? !row.folded || !!unfolded[workspace.key] : passes(filter, row)));
    const rows = sort === 'recent' ? byRecent(shown, lastOf) : shown;
    return { workspace, rows, doneCount: workspace.done.length, archivedCount: workspace.archived.length, empty: all.length === 0 };
  });
  const visible = sections.flatMap((section) => section.rows);
  const visibleIds = visible.map((row) => row.id);
  const selected = visible.find((row) => row.id === sel) ?? null;

  const [display, setDisplay] = useState(false);
  // Needs-you rows: the first four, and always the focused row's.
  const focusCard = selected ? cards.find((card) => card.id === selected.id) ?? null : null;
  let shownCards = cards.slice(0, STRIP_MAX);
  if (focusCard && !shownCards.includes(focusCard)) shownCards = [...shownCards.slice(0, STRIP_MAX - 1), focusCard];
  const moreCards = cards.length - shownCards.length;

  const stepIdsOf = (row: TableRow | null) => (row?.kind === 'plan' ? stagesForRun(usePool.getState(), row.id).map((stage) => stage.id) : []);
  // The keyboard reads the latest render through this ref, never a stale closure.
  const live = useRef({ visibleIds, selected, kstep, sections, workspaces, canCreate });
  live.current = { visibleIds, selected, kstep, sections, workspaces, canCreate };
  /** New plan in the given workspace (the focused row's, else the first with a folder). */
  const createIn = (key: string | null) => {
    const { workspaces: list, canCreate: can } = live.current;
    const workspace = list.find((candidate) => candidate.key === key && !!key) ?? list.find((candidate) => !!candidate.root);
    if (!can || !workspace?.root) return;
    setCreating({ workspaceId: workspace.key, workspaceName: workspace.label, root: workspace.root });
  };
  /** Z: fold or unfold one workspace's done plans, or all of them when no row is focused. */
  const toggleDone = (key: string | null) => {
    if (key) { setUnfolded((was) => ({ ...was, [key]: !was[key] })); return; }
    setUnfolded((was) => {
      const keys = live.current.sections.map((section) => section.workspace.key).filter(Boolean);
      const anyOpen = keys.some((candidate) => was[candidate]);
      return Object.fromEntries(keys.map((candidate) => [candidate, !anyOpen]));
    });
  };
  const openRow = (row: TableRow) => (row.kind === 'plan' ? openPlan(row.id) : usePool.getState().selectSession(row.id));

  // The keyboard, while the tab shows and nothing floats above it.
  useEffect(() => {
    if (!open || hidden) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey || isTyping(event.target)) return;
      const state = usePool.getState();
      if (state.needsOpen || state.paletteOpen || state.settingsOpen || state.launchKind || state.workspaceOpen || state.knowledgeWorkspace || creating) return;
      const target = event.target instanceof HTMLElement ? event.target : null;
      if (target?.closest('[role="dialog"], .xterm')) return;
      // A focused card answers its own keys.
      if (target?.closest('.brief-card') && CARD_KEYS.test(event.key)) return;
      const { visibleIds: ids, selected: row, kstep: step } = live.current;
      const key = event.key;
      const go = (next: string | null) => { setSel(next); setKstep(null); };
      if (key === 'j' || key === 'ArrowDown') { event.preventDefault(); go(moveRow(ids, row?.id ?? null, 1)); return; }
      if (key === 'k' || key === 'ArrowUp') { event.preventDefault(); go(moveRow(ids, row?.id ?? null, -1)); return; }
      if (key === 'h' || key === 'l' || key === 'ArrowLeft' || key === 'ArrowRight') {
        const steps = stepIdsOf(row);
        if (!steps.length) return;
        event.preventDefault();
        setKstep(moveStep(steps, step, key === 'l' || key === 'ArrowRight'));
        return;
      }
      if (key === 'Enter') {
        if (!row || target?.closest('button, a, summary')) return;
        event.preventDefault();
        if (step && row.kind === 'plan') state.openStepView(row.id, step);
        else openRow(row);
        return;
      }
      if (key === 'n' || key === 'N') { event.preventDefault(); createIn(row?.ws ?? null); return; }
      if (key === 'z' || key === 'Z') { event.preventDefault(); toggleDone(row?.ws || null); return; }
      if (/^[1-9]$/.test(key)) {
        const card = document.querySelector<HTMLElement>('.ov-needs .ov-need.focus');
        if (!card) return;
        const brief = card.querySelector<HTMLElement>('.brief-card');
        if (brief) {
          event.preventDefault();
          brief.focus();
          brief.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
          return;
        }
        const button = card.querySelectorAll<HTMLButtonElement>('.ov-need-acts button')[Number(key) - 1];
        if (button && !button.disabled) { event.preventDefault(); button.click(); }
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, hidden, creating]);

  // The focused row stays on screen.
  useLayoutEffect(() => {
    if (!sel) return;
    document.querySelector('.ov-plans .ov-row.sel')?.scrollIntoView?.({ block: 'nearest' });
  }, [sel]);

  if (!model.workspaces.length && !sessions.length) {
    return (
      <div className="hc-plans ov-plans" hidden={hidden}>
        <section className="home-empty" aria-label="Get started">
          <h2>No workspaces yet</h2>
          <p>A workspace is a project folder. Plans, agents and terminals live inside it.</p>
          <button type="button" className="btn p" onClick={() => usePool.getState().setWorkspace(true)}>New workspace</button>
        </section>
      </div>
    );
  }
  const pickFilter = (id: RowFilter) => {
    setFilter(id);
    if (hidden) usePool.getState().setHomeTab('plans');
  };
  return (
    <div className="hc-plans ov-plans" hidden={hidden} data-filter={filter} data-sort={sort}>
      {slots?.tabs && createPortal(ROW_FILTERS.map(({ id, label }) => (
        <button key={id} type="button" role="tab" data-tab="plans" data-filter={id} aria-selected={!hidden && filter === id} className={!hidden && filter === id ? 'on' : undefined}
          aria-keyshortcuts={id === 'all' ? `${MAC ? 'Meta' : 'Control'}+1` : undefined}
          title={id === 'all' ? `Every workspace, plan and session (${MOD}1)` : id === 'done' ? 'Done plans, from behind the fold' : `Only rows that are ${label.toLowerCase()}`}
          onClick={() => pickFilter(id)}>
          {label}{id !== 'all' && counts[id] > 0 && <span className={'c' + (id === 'needs' ? ' need' : '')}>{counts[id]}</span>}
        </button>
      )), slots.tabs)}
      {slots?.actions && createPortal(<>
        {!hidden && <DisplayMenu open={display} setOpen={setDisplay} sort={sort} setSort={setSort} />}
        <button type="button" className="btn p sm ov-newplan" title={canCreate ? 'New plan (N)' : 'Connect to the daemon first'} disabled={!canCreate} aria-haspopup="dialog"
          onClick={() => createIn(selected?.ws ?? null)}><Icon name="plus" />New plan</button>
      </>, slots.actions)}
      {cards.length > 0 && (
        <section className="ov-needs" aria-label="Needs you">
          <h2 className="ov-lbl">
            <Icon name="brief" />
            <span className="ov-lbl-t">Needs you</span>
            <span className="ov-lbl-n" title={`${cards.length} ${cards.length === 1 ? 'plan or session needs' : 'plans or sessions need'} you`}>{cards.length}</span>
            <span className="ov-keys" aria-hidden="true">
              <span><kbd className="kbd">J</kbd><kbd className="kbd">K</kbd> move</span>
              <span><kbd className="kbd">1–3</kbd> answer</span>
              <span><kbd className="kbd">Z</kbd> done</span>
            </span>
          </h2>
          <div className="ov-need-list" role="list">
            {shownCards.map((card) => <NeedRow key={card.id} card={card} facts={model.facts.get(card.id)} now={now} focus={focusCard?.id === card.id} onPick={(id) => { setSel(id); setKstep(null); }} />)}
            {moreCards > 0 && (
              <button type="button" className="ov-nc-more" aria-haspopup="dialog" title="Open the needs-you inbox" onClick={() => usePool.getState().setNeedsOpen(true)}>
                +{moreCards} more in the inbox
              </button>
            )}
          </div>
        </section>
      )}
      {/* Updates (replies, FYIs) never make a row: one quiet line opens them in the drawer. */}
      {updates > 0 && (
        <p className="ov-updates">
          <button type="button" className="btn ghost sm" aria-haspopup="dialog" title="Replies and FYIs (done reports, notices): read or clear them in the drawer"
            onClick={() => usePool.getState().setNeedsOpen(true)}>
            {updatesLabel(updates)}
          </button>
        </p>
      )}
      <div className="ov-table">
        {sections.map(({ workspace, rows, doneCount, archivedCount, empty }) => (
          <WorkspaceBlock key={workspace.key || 'sessions'} workspace={workspace} rows={rows} doneCount={doneCount} archivedCount={archivedCount} empty={empty}
            facts={model.facts} sessionFacts={sessionFacts} now={now} sel={selected?.id ?? null} kstep={kstep} filtered={filter !== 'all'}
            unfolded={!!unfolded[workspace.key]} onFold={() => toggleDone(workspace.key)} onCreate={() => createIn(workspace.key)} canCreate={canCreate}
            onPick={(id) => { setSel(id); setKstep(null); }} onPickStep={(id, step) => { setSel(id); setKstep(step); }} />
        ))}
      </div>
      {filter === 'all' && <ArchiveSuggestionsSection />}
      {creating && <CreatePlanDialog key={`plan:${creating.workspaceId}`} target={creating} onClose={() => setCreating(null)} />}
    </div>
  );
}

/** Display: how the table is ordered (the plan tree, or most recent first). A small menu under the header button. */
function DisplayMenu({ open, setOpen, sort, setSort }: { open: boolean; setOpen: (open: boolean) => void; sort: RowSort; setSort: (sort: RowSort) => void }) {
  const box = useRef<HTMLDivElement>(null);
  const menuId = useId();
  useEffect(() => {
    if (!open) return;
    const away = (event: PointerEvent) => { if (!box.current?.contains(event.target as Node)) setOpen(false); };
    document.addEventListener('pointerdown', away);
    return () => document.removeEventListener('pointerdown', away);
  }, [open, setOpen]);
  const option = (id: RowSort, label: string) => (
    <button type="button" className="ov-sort" data-sort={id} aria-pressed={sort === id} onClick={() => { setSort(id); setOpen(false); }}>{label}</button>
  );
  return (
    <div ref={box} className="ov-display" onKeyDown={(event) => { if (open && event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); setOpen(false); } }}>
      <button type="button" className={'btn ghost sm ov-display-btn' + (sort === 'recent' ? ' on' : '')} aria-expanded={open} aria-controls={open ? menuId : undefined}
        title={sort === 'recent' ? 'Display: most recent first' : 'Display: the plan tree'} onClick={() => setOpen(!open)}>
        <svg className="icon" viewBox="0 0 16 16" aria-hidden="true"><path d="M2.5 4h11M4.5 8h7M6.5 12h3" fill="none" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" /></svg>
        Display
      </button>
      {open && (
        <div id={menuId} className="ov-display-pop" role="group" aria-label="Order">
          <span className="ov-display-h">Order</span>
          {option('tree', 'Plan tree')}
          {option('recent', 'Most recent first')}
        </div>
      )}
    </div>
  );
}

/** Each open session's liveness, open questions and last output, for its row and the filters. */
export function useSessionFacts(sessions: readonly SessionSummary[]): Map<string, SessionFacts> {
  const agents = usePool((s) => s.agents);
  const core = usePool((s) => s.core);
  const paneMeta = usePool((s) => s.paneMeta);
  const paneOutputAt = usePool((s) => s.paneOutputAt);
  const attention = usePool((s) => s.attention);
  return useMemo(() => {
    const panes = core.ordered();
    return new Map(sessions.map((session) => {
      const live = sessionLive(session.id, agents);
      const sleeping = !live && panes.some((pane) => pane.runId === session.id && paneMeta[pane.id]?.lifecycle === 'sleeping');
      return [session.id, {
        state: live ? 'live' : sleeping ? 'sleeping' : 'idle',
        questions: attention.filter((item) => item.runId === session.id && isWaitingQuestion(item)).length,
        outputAt: sessionOutputAt(session.id, agents, paneOutputAt),
      } satisfies SessionFacts];
    }));
  }, [sessions, agents, core, paneMeta, paneOutputAt, attention]);
}

/* ------------------------------------------------------------------ */
/* Workspaces and plan rows                                            */
/* ------------------------------------------------------------------ */

function WorkspaceBlock({ workspace, rows, doneCount, archivedCount, empty, facts, sessionFacts, now, sel, kstep, filtered, unfolded, onFold, onCreate, canCreate, onPick, onPickStep }: {
  workspace: OverviewWorkspace; rows: TableRow[]; doneCount: number; archivedCount: number; empty: boolean;
  facts: ReadonlyMap<string, PlanFacts>; sessionFacts: ReadonlyMap<string, SessionFacts>; now: number; sel: string | null; kstep: string | null; filtered: boolean;
  unfolded: boolean; onFold: () => void; onCreate: () => void; canCreate: boolean; onPick: (id: string) => void; onPickStep: (id: string, step: string) => void;
}) {
  const runId = usePool((s) => s.runId);
  const openGroups = usePool((s) => s.openGroups);
  const listId = useId();
  const loose = !workspace.key;
  const all = [...workspace.plans, ...workspace.done, ...workspace.archived].flatMap((node) => [node.run, ...node.children]);
  const current = all.some((run) => run.id === runId);
  const open = loose || workspaceOpen(openGroups, workspace.key);
  const need = [...workspace.plans, ...workspace.done].flatMap((node) => [node.run, ...node.children]).reduce((sum, run) => sum + (facts.get(run.id)?.needs ?? 0), 0);
  const active = rows.filter((row) => !row.folded).length;
  // Done or quiet plans, offered for archiving (Tidy up).
  const stale = useMemo(() => staleCandidates([...workspace.plans, ...workspace.done], (id) => {
    const fact = facts.get(id);
    return fact && { status: fact.summary.status, land: fact.land, needs: fact.needs, lastAt: fact.lastAt };
  }, now), [workspace, facts, now]);
  const [tidying, setTidying] = useState(false);
  const [tidied, setTidied] = useState<TidyResult[] | null>(null);
  const plans = workspace.plans.reduce((sum, node) => sum + 1 + node.children.length, 0);
  const sessions = rows.filter((row) => row.kind === 'session').length;
  const size = [plans || !sessions ? plural(plans, 'plan') : '', sessions ? plural(sessions, 'session') : ''].filter(Boolean).join(' · ');
  return (
    <section className={'ov-sec ov-ws' + (loose ? ' ov-ws-loose' : '')} data-ws={workspace.key || undefined} aria-label={workspace.label}>
      <h2 className="ov-ws-h">
        <button type="button" className={'ov-ws-toggle' + (current ? ' current' : '')} aria-expanded={open} aria-controls={listId} title={workspace.root || workspace.label} disabled={loose}
          onClick={() => usePool.getState().setGroupOpen(workspace.key, !open)}>
          {!loose && <span className="ic" data-m={`ws:${workspace.key}|ic`}>{initials(workspace.label)}</span>}
          <span className="t" data-m={`ws:${workspace.key}|title`}>{workspace.label}</span>
          <span className="ov-ws-n" title={`${active} active`}>· {loose ? plural(sessions, 'session') : size}</span>
          {!loose && <span className={'ws-caret' + (open ? ' open' : '')} aria-hidden="true">›</span>}
        </button>
        {need > 0 && <span className="ov-ws-need">{needsYouLabel(need)}</span>}
        <span className="ov-ws-grow" />
        {open && !filtered && !loose && stale.length > 0 && (
          <button type="button" className="ov-tidy" aria-expanded={tidying} onClick={() => setTidying(!tidying)} title="Archive plans that are done or have had no activity for two weeks">
            <svg className="icon" viewBox="0 0 16 16" aria-hidden="true"><rect x="2.5" y="3" width="11" height="3" rx=".5" fill="none" stroke="currentColor" strokeWidth="1.2" /><path d="M3.5 6v6.5h9V6M6.5 8.5h3" fill="none" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" /></svg>
            Tidy up · {stale.length} {stale.length === 1 ? 'plan' : 'plans'} to archive
          </button>
        )}
        {!loose && workspace.root && (
          <button type="button" className="ib sm ov-ws-new" aria-label={`New plan in ${workspace.label}`} title={canCreate ? `New plan in ${workspace.label}` : 'Connect to the daemon first'} disabled={!canCreate} aria-haspopup="dialog" onClick={onCreate}>
            <Icon name="plus" />
          </button>
        )}
      </h2>
      {open && !loose && !filtered && <OverviewRoles workspaceId={workspace.key} />}
      {open && (
        <div id={listId} className="ov-rows" role="list" aria-label={`Plans in ${workspace.label}`}>
          {tidied && <TidyResults results={tidied} label={workspace.label} onClose={() => setTidied(null)} />}
          {!tidied && tidying && !filtered && stale.length > 0 && <TidyUp candidates={stale} label={workspace.label} onClose={() => setTidying(false)}
            onDone={(results) => { setTidying(false); setTidied(results); }} />}
          {rows.map((row) => (row.kind === 'plan'
            ? <PlanRow key={row.id} run={row.run!} facts={facts.get(row.id)!} now={now} nested={row.nested} archived={row.archived} sel={sel === row.id} kstep={sel === row.id ? kstep : null} onPick={onPick} onPickStep={onPickStep} />
            : <SessionLine key={row.id} session={row.session!} facts={sessionFacts.get(row.id)!} now={now} sel={sel === row.id} onPick={onPick} />))}
          {!rows.length && (empty || filtered) && <p className="ov-empty">{filtered ? 'Nothing here under this filter.' : 'No active plans.'}</p>}
          {!filtered && (doneCount > 0 || archivedCount > 0) && (
            <button type="button" className="ov-fold" aria-expanded={unfolded} onClick={onFold} title={unfolded ? 'Hide done and archived plans (Z)' : 'Show done and archived plans (Z)'}>
              <span className={'ws-caret' + (unfolded ? ' open' : '')} aria-hidden="true">›</span>
              <span>{[doneCount ? `${doneCount} done` : '', archivedCount ? `${archivedCount} archived` : ''].filter(Boolean).join(' · ')}</span>
            </button>
          )}
        </div>
      )}
    </section>
  );
}

/**
 * Archive plans that are done or went quiet (staleCandidates): Tidy up in
 * the workspace header opens a checklist (all checked) with why each one is
 * offered. Archived plans stay in history and can be restored.
 */
function TidyUp({ candidates, label, onClose, onDone }: { candidates: StaleCandidate[]; label: string; onClose: () => void; onDone: (results: TidyResult[]) => void }) {
  const [skip, setSkip] = useState<ReadonlySet<string>>(new Set());
  // Busy with its own batch only: single archives elsewhere go on meanwhile.
  const [busy, setBusy] = useState(false);
  const error = usePool((s) => s.archivePlanError);
  const chosen = candidates.filter((candidate) => !skip.has(candidate.id));
  const toggle = (id: string) => setSkip((current) => {
    const next = new Set(current);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    return next;
  });
  return (
    <div className="ov-tidy-panel" role="group" aria-label={`Plans to archive in ${label}`}
      onKeyDown={(event) => { if (event.key === 'Escape') { event.stopPropagation(); onClose(); } }}>
      <ul>
        {candidates.map((candidate) => (
          <li key={candidate.id}>
            <label>
              <input type="checkbox" checked={!skip.has(candidate.id)} onChange={() => toggle(candidate.id)} />
              <span className="t">{candidate.title}</span>
              <small>{candidate.reason}</small>
            </label>
          </li>
        ))}
      </ul>
      <div className="ov-tidy-actions">
        <button type="button" className="btn p sm" disabled={!chosen.length || busy}
          onClick={() => {
            setBusy(true);
            // One batch request for all of them (runs-set-archived), then each plan's result.
            void usePool.getState().archivePlans(chosen.map((candidate) => candidate.id)).then((done) => {
              setBusy(false);
              if (done) onDone(done.map((result) => ({ ...result, title: chosen.find((candidate) => candidate.id === result.run_id)?.title ?? result.run_id })));
            });
          }}>
          Archive {chosen.length}
        </button>
        <button type="button" className="btn ghost sm" onClick={onClose}>Cancel</button>
        {error && <span className="ov-tidy-err" role="alert">{error}</span>}
      </div>
      <small className="ov-tidy-note">Archived plans stay in history; restore them from the archived list.</small>
    </div>
  );
}

/** One plan's result of a batch archive, with its title. */
type TidyResult = PlanArchiveResult & { title: string };

/** What a batch archive did per plan: archived, or refused and why. */
function TidyResults({ results, label, onClose }: { results: TidyResult[]; label: string; onClose: () => void }) {
  const refused = results.filter((result) => result.refused).length;
  return (
    <div className="ov-tidy-panel" role="group" aria-label={`Archived in ${label}`}
      onKeyDown={(event) => { if (event.key === 'Escape') { event.stopPropagation(); onClose(); } }}>
      <ul className="ov-tidy-results">
        {results.map((result) => (
          <li key={result.run_id} data-result={result.refused ? 'refused' : 'archived'}>
            <span className="t">{result.title}</span>
            <small>{result.refused ? `refused: ${result.refused}` : 'archived'}</small>
          </li>
        ))}
      </ul>
      <div className="ov-tidy-actions">
        <button type="button" className="btn ghost sm" onClick={onClose}>Close</button>
        <small className="ov-tidy-note">{plural(results.length - refused, 'plan')} archived{refused ? `, ${refused} refused` : ''}.</small>
      </div>
    </div>
  );
}

/** Open a plan in the Plan view; the Overview closes with it. */
function openPlan(runId: string) {
  usePool.getState().selectRun(runId, 'orch');
}

/** A step's segment: its status, fill and pane. Hover and H/L land here; the Terminal peek reads data-pane. */
function Segment({ segment, now, focused, onPick }: { segment: StepSegment; now: boolean; focused: boolean; onPick: () => void }) {
  const status = segment.status === 'needs' ? 'needs you' : segment.status;
  return (
    <i className={`ms ${segment.status}${now ? ' now' : ''}${focused ? ' kf' : ''}`} data-peek="" data-step={segment.id} data-pane={segment.paneId ?? undefined}
      role="img" aria-label={`${now ? 'Now · ' : ''}${segment.n} ${segment.title} · ${status}`} title={`${segment.n} ${segment.title} · ${status}`}
      onClick={(event) => { event.stopPropagation(); onPick(); }}>
      <b style={{ width: `${Math.round(segment.fill * 100)}%` }} />
    </i>
  );
}

/** The quiet Now marks: waiting, paused, done, ready to land (done), queued. */
const QUIET_MARK: Record<NonNullable<NowCell['glyph']>, { kind: MarkKind; label: string }> = {
  wait: { kind: 'waiting', label: 'Waiting' },
  paused: { kind: 'paused', label: 'Paused' },
  done: { kind: 'done', label: 'Done' },
  land: { kind: 'done', label: 'Ready to land' },
  queued: { kind: 'queued', label: 'Queued' },
};

/** The Now cell's mark: amber when it waits on you, the turning arc while it runs, else the quiet mark. */
export function NowMark({ cell }: { cell: NowCell }) {
  if (cell.kind === 'need') return <StatusMark kind="need" label="Needs you" />;
  if (cell.kind === 'run') return <StatusMark kind="running" />;
  const { kind, label } = QUIET_MARK[cell.glyph ?? 'queued'];
  return <StatusMark kind={kind} label={label} />;
}

/**
 * A plan's step segments, its Now cell (and every current step as its own
 * cell, for the phone), its live and asleep agents: the table row's Steps,
 * Now and Agents columns, which the phone's plan screen reads too.
 */
export function usePlanNow(runId: string, facts: PlanFacts, now: number) {
  const stages = usePool((s) => stagesForRun(s, runId));
  const attempts = usePool((s) => s.attempts);
  const agents = usePool((s) => s.agents);
  const core = usePool((s) => s.core);
  const paneMeta = usePool((s) => s.paneMeta);
  const paneOutputAt = usePool((s) => s.paneOutputAt);
  const attention = usePool((s) => s.attention);
  const status = facts.summary.status;
  return useMemo(() => {
    const panes = core.ordered();
    const orchestratorPaneId = findOrchestrator(runId, agents, attempts, panes)?.pane_id ?? null;
    const paneOf = stepPanes({ runId, attempts, agents, paneIds: new Set(panes.map((pane) => pane.id)) });
    const counted = facts.items.filter((item) => countsAsNeed(item) && item.stageId);
    const segments = stepSegments({ stages, needStageIds: new Set(counted.map((item) => item.stageId!)), paneOf: (id) => paneOf.get(id) ?? null });
    const rows = planAgentRows({ runId, orchestratorPaneId, panes, paneMeta, paneOutputAt, agents, attempts, stages, attention, now });
    const input = {
      status, segments, orchestratorPaneId, doing: facts.doing, land: facts.land, now,
      needOf: (stageId: string) => counted.find((item) => item.stageId === stageId),
      agentOf: (stageId: string) => rows.find((row) => row.stageId === stageId),
    };
    const live = agents.filter((agent) => agent.run_id === runId && paneMeta[agent.pane_id]?.kind !== 'terminal' && paneMeta[agent.pane_id]?.lifecycle !== 'sleeping' && paneMeta[agent.pane_id]?.lifecycle !== 'stopped').length;
    const asleep = panes.filter((pane) => pane.runId === runId && paneMeta[pane.id]?.kind === 'agent' && paneMeta[pane.id]?.lifecycle === 'sleeping').length;
    return { segments, cell: nowCell(input), current: currentStepCells(input), live, asleep };
  }, [runId, stages, attempts, agents, core, paneMeta, paneOutputAt, attention, facts, status, now]);
}

/**
 * One plan: status mark, title (with its tinted needs-you count, the "new"
 * dot or the quiet replied mark), a thin bar of one segment per step with
 * done/total, Now, agents and last activity. Pause/Resume acts in place.
 */
function PlanRow({ run, facts, now, nested = false, archived = false, sel, kstep, onPick, onPickStep }: {
  run: RunSummary; facts: PlanFacts; now: number; nested?: boolean; archived?: boolean; sel: boolean; kstep: string | null; onPick: (id: string) => void; onPickStep: (id: string, step: string) => void;
}) {
  const selected = usePool((s) => s.homeFrom !== 'session' && s.runId === run.id);
  const canAct = usePool((s) => s.conn === 'live' || s.conn === 'demo');
  const { busy: pending } = usePauseInflight(run.id);
  const { summary, group } = facts;
  const k = `plan:${run.id}`;
  const { segments, cell, live, asleep } = usePlanNow(run.id, facts, now);
  const progressTitle = `${PLAN_STATUS_LABEL[summary.status]} · ${summary.total ? `${summary.done} of ${summary.total} steps done${summary.running ? `, ${summary.running} running` : ''}` : 'No approved steps yet'}${group ? ` · ${groupBreakdown(group)}` : ''}`;
  const togglePause = () => {
    const state = usePool.getState();
    if (run.paused) state.resumePlan(run.id, { source: 'home' });
    else state.pausePlan(run.id, { source: 'home' });
  };
  const nowTitle = cell.stepId ? `${cell.n} ${cell.label}${cell.meta ? ` · ${cell.meta}` : ''}${cell.others ? ` · ${cell.others} more running` : ''}` : `${cell.label}${cell.meta ? ` · ${cell.meta}` : ''}`;
  return (
    <div role="listitem" className={'ov-row' + (nested ? ' sub' : '') + (archived ? ' archived' : '') + (sel ? ' sel' : '') + (facts.unread ? ' unread' : '')}
      data-plan={run.id} data-status={summary.status} data-land={facts.land === 'none' ? undefined : facts.land} aria-selected={sel || undefined}>
      <button type="button" className={'ov-main ov-cols' + (selected ? ' on' : '')} title={`Open ${run.title}`} data-mbg={k} onClick={() => openPlan(run.id)} onFocus={() => onPick(run.id)}>
        <span className="ov-glyph"><PlanGlyph run={run} status={summary.status} waitTitle={facts.waitTitle} k={k} progress={summary.total ? summary.done / summary.total : 0} /></span>
        <span className="ov-name">
          <span className="t" data-m={`${k}|title`}>{run.title}</span>
          {run.kept && <PinMark />}
          <OwnerChip run={run} />
          {facts.unread && <span className="ov-new" title="New since you last opened it" />}
          {facts.needs > 0 && <span className="badge need" title={needsYouLabel(facts.needs)} data-m={`${k}|badge`}>{facts.needs}</span>}
          {facts.needs === 0 && facts.replied && <RepliedDot />}
          <ContactHint run={run} now={now} />
        </span>
        <span className="ov-steps" title={progressTitle}>
          <span className="ov-segs" data-m={`${k}|bar`}>
            {segmentSlots(segments).map((slot) => slot.length > 1
              ? <span key={slot[0].id} className="ov-msg">{slot.map((segment) => <Segment key={segment.id} segment={segment} now={cell.stepId === segment.id} focused={kstep === segment.id} onPick={() => onPickStep(run.id, segment.id)} />)}</span>
              : <Segment key={slot[0].id} segment={slot[0]} now={cell.stepId === slot[0].id} focused={kstep === slot[0].id} onPick={() => onPickStep(run.id, slot[0].id)} />)}
            {!segments.length && <i className="ms none" aria-hidden="true" />}
          </span>
          <PlanCount done={summary.done} total={summary.total} k={k} />
        </span>
        <span className={`ov-now ${cell.kind}${kstep && kstep === cell.stepId ? ' kf' : ''}`} data-peek={cell.paneId || cell.stepId ? '' : undefined} data-pane={cell.paneId ?? undefined} data-step={cell.stepId} title={nowTitle}>
          <NowMark cell={cell} />
          <span className="nl">
            {cell.n !== undefined && <span className="n num">{cell.n}</span>}
            <span className="ov-doing">{cell.label}</span>
          </span>
          {cell.meta && <span className="nm num">{cell.meta}</span>}
          {cell.others > 0 && <span className="plus num" title={`${cell.others} more running`}><StatusMark kind="running" label={`${cell.others} more running`} />+{cell.others}</span>}
          {facts.said && <q className="ov-said" title={facts.said}>{facts.said}</q>}
        </span>
        <span className="ov-agents num" title={`${live} live${asleep ? `, ${asleep} asleep` : ''}`}>
          {live > 0 && <span className="ov-ag">{live}</span>}
          {asleep > 0 && <span className="ov-ag"><StatusMark kind="asleep" label={`${asleep} asleep`} />{asleep}</span>}
          {!live && !asleep && <span className="ov-ag none" aria-label="No agents">–</span>}
        </span>
        <span className={'ov-when num' + (facts.lastAt !== undefined && isHot(facts.lastAt, now) ? ' hot' : '')}>
          {facts.lastAt !== undefined && <time dateTime={new Date(facts.lastAt).toISOString()} title={`Active ${new Date(facts.lastAt).toLocaleString()}`}>{shortAge(facts.lastAt, now)}</time>}
        </span>
      </button>
      {!archived && summary.status !== 'done' && (
        <button type="button" className={'ov-act ov-pause' + (run.paused ? ' on' : '')} aria-label={run.paused ? `Resume ${run.title}` : `Pause ${run.title}`}
          title={canAct ? (run.paused ? 'Resume: steps start again' : 'Pause: running steps finish, nothing new starts') : 'Connect to the daemon first'}
          disabled={!canAct || pending} aria-busy={pending || undefined} onClick={togglePause}>
          {pending ? <Spinner /> : <Icon name={run.paused ? 'resume' : 'pause'} />}
        </button>
      )}
      <PauseError runId={run.id} source="home" className="pause-error ov-row-error" />
    </div>
  );
}

/** A plan-less session: live, sleeping or idle, title, agent · mode · branch and its agent's last words in Now, last output, questions. */
function SessionLine({ session, facts, now, sel, onPick }: { session: SessionSummary; facts: SessionFacts; now: number; sel: boolean; onPick: (id: string) => void }) {
  const selected = usePool((s) => s.homeFrom === 'session' && s.sessionId === session.id);
  const waitingLabel = usePool((s) => s.attention.findLast((item) => item.runId === session.id && item.kind === WAITING)?.label);
  const replied = usePool((s) => s.attention.some((item) => item.runId === session.id && item.kind === WAITING && item.waiting === 'replied'));
  const unread = usePool((s) => isUnread(s.seen, session.id, newsAt(session.id, s.messages, s.attempts, s.briefs),
    s.attention.filter((item) => item.runId === session.id && item.kind === WAITING).map(waitingKey)));
  const paneId = usePool((s) => s.core.ordered().find((pane) => pane.runId === session.id)?.id);
  const preview = useSessionPreview(session);
  const { state, questions, outputAt } = facts;
  const meta = sessionMeta(session, changedFilesLabel(session, preview));
  const said = oneLine(waitingLabel) || undefined;
  const k = `sess:${session.id}`;
  return (
    <div role="listitem" className={'ov-row ov-session' + (sel ? ' sel' : '') + (unread ? ' unread' : '')} data-session={session.id} data-state={state} aria-selected={sel || undefined}>
      <button type="button" className={'ov-main ov-cols' + (selected ? ' on' : '')} title={`Open ${session.title}\n${session.cwd}`} data-mbg={k} onClick={() => usePool.getState().selectSession(session.id)} onFocus={() => onPick(session.id)}>
        <span className="ov-glyph"><SessionMark state={state} k={k} /></span>
        <span className="ov-name">
          <span className="t" data-m={`${k}|title`}>{session.title}</span>
          {unread && <span className="ov-new" title="New since you last opened it" />}
          {questions > 0 && <span className="badge need" title={needsYouLabel(questions)} data-m={`${k}|badge`}>{questions}</span>}
          {questions === 0 && replied && <RepliedDot />}
        </span>
        <span className="ov-steps ov-state num">{state === 'live' ? 'session' : state}</span>
        <span className={'ov-now ' + (state === 'live' ? 'run' : 'quiet')} data-peek={paneId ? '' : undefined} data-pane={paneId} data-run={session.id} title={meta}>
          <SessionMark state={state} />
          <span className="nl"><span className="ov-doing" data-m={`${k}|meta`}>{meta}</span></span>
          {said && <q className="ov-said" title={said}>{said}</q>}
        </span>
        <span className="ov-agents num">{state === 'live' ? <span className="ov-ag">1</span> : state === 'sleeping' ? <span className="ov-ag"><StatusMark kind="asleep" label="1 asleep" />1</span> : <span className="ov-ag none" aria-label="No agents">–</span>}</span>
        <span className={'ov-when num' + (outputAt !== undefined && isHot(outputAt, now) ? ' hot' : '')}>
          {outputAt !== undefined && <time dateTime={new Date(outputAt).toISOString()} title={`Output ${new Date(outputAt).toLocaleString()}`}>{shortAge(outputAt, now)}</time>}
        </span>
      </button>
    </div>
  );
}

/* ------------------------------------------------------------------ */
/* Needs-you rows                                                      */
/* ------------------------------------------------------------------ */

/**
 * One plan or session that needs the user, as one calm row: the status
 * mark, a grey kind (Question, Ready to land, Failed, Approve N steps), the
 * need itself, grey context (plan · workspace, "+N" more needs), one plain
 * action and the age. A brief answers under its row: the focused row's
 * opens (so 1-3 answer it), Answer opens any other.
 */
function NeedRow({ card, facts, now, focus, onPick }: { card: StripCard; facts?: PlanFacts; now: number; focus: boolean; onPick: (id: string) => void }) {
  const run = usePool((s) => (card.kind === 'plan' ? s.runs.find((candidate) => candidate.id === card.id) : undefined));
  const session = usePool((s) => (card.kind === 'session' ? s.sessions.find((candidate) => candidate.id === card.id) : undefined));
  const live = usePool((s) => card.kind === 'session' && sessionLive(card.id, s.agents));
  const outputAt = usePool((s) => (card.kind === 'session' ? sessionOutputAt(card.id, s.agents, s.paneOutputAt) : undefined));
  const attention = usePool((s) => (card.need?.attentionId ? s.attention.find((item) => item.id === card.need!.attentionId) : undefined));
  const brief = usePool((s) => (card.need?.briefId ? s.briefs.find((candidate) => candidate.id === card.need!.briefId) : undefined));
  // A role's card is named after the role ("Coordinator · repo-a").
  const role = usePool(useShallow((s) => (card.kind === 'role' ? runLabelOf(s, card.id) : undefined)));
  const [answering, setAnswering] = useState(false);
  const [focusAsk, setFocusAsk] = useState(0);
  const box = useRef<HTMLElement>(null);
  const title = run?.title ?? session?.title ?? role?.name ?? card.id;
  const where = run ? workspaceLabel(run.root, run.title, run.workspaceName) : role ? role.workspace ?? 'Role' : 'Session';
  const lastAt = card.need?.at ?? (run ? facts?.lastAt : outputAt);
  const open = () => (card.kind === 'plan' ? openPlan(card.id)
    : card.kind === 'role' ? (role?.roleId && role.workspaceId ? usePool.getState().openRole(role.workspaceId, role.roleId) : undefined)
      : usePool.getState().selectSession(card.id));
  const headline = card.need ? needHeadline(card.need, brief)
    : { label: 'Ready to land', text: facts ? `All ${facts.summary.total} steps done` : 'All steps done' };
  const approvals = card.need?.kind === 'approval' ? Math.max(1, facts?.items.filter((item) => item.kind === 'approval' && countsAsNeed(item)).length ?? 1) : 0;
  const kind = card.reason === 'land' ? 'Ready to land' : approvals ? `Approve ${plural(approvals, 'step')}` : headline.label;
  const text = card.reason === 'land' ? title : headline.text;
  const context = card.reason === 'land' ? `${headline.text} · ${where}` : `${title} · ${where}`;
  const status = facts?.summary.status;
  const more = card.count - 1;
  const expanded = !!brief && (focus || answering);
  useEffect(() => {
    if (focusAsk) box.current?.querySelector<HTMLElement>('.brief-card')?.focus();
  }, [focusAsk]);
  const mark = card.reason === 'needs'
    ? <StatusMark kind={card.need?.kind === 'failed' ? 'failed' : card.need?.kind === 'blocked' ? 'blocked' : 'need'} label={card.need?.kind === 'failed' ? 'Failed' : card.need?.kind === 'blocked' ? 'Blocked' : card.urgency === 'blocking' ? 'Blocking' : card.urgency === 'soon' ? 'Soon' : 'Needs you'} />
    : card.reason === 'land' ? <StatusMark kind="done" label="Ready to land" /> : <StatusMark kind="queued" label="Replied" />;
  return (
    <article ref={box} role="listitem" className={'ov-need' + (focus ? ' focus' : '') + (expanded ? ' open' : '')} data-card={card.id} data-reason={card.reason} data-urgency={card.urgency}
      aria-label={`${title}: ${kind}`} aria-current={focus || undefined}>
      <div className="ov-need-row">
        {mark}
        <span className="ov-need-kind">{kind}</span>
        <button type="button" className="ov-need-t" title={`${text}
Open ${title}${status ? ` · ${PLAN_STATUS_LABEL[status]}` : live ? ' · live' : ''}`} onClick={open}>{text}</button>
        <span className="ov-need-s" title={run?.root ?? session?.cwd}>
          <span className="ov-need-where">{context}</span>
          {more > 0 && (
            <button type="button" className="chip num ov-need-more" aria-haspopup="dialog" title={`${needsYouLabel(card.count)}: show them all`} aria-label={`${needsYouLabel(card.count)}. Show them`}
              onClick={() => usePool.getState().openNeedsFor(card.id)}>+{more}</button>
          )}
        </span>
        <span className="ov-need-acts">
          {brief ? (
            <button type="button" className="btn sm" aria-expanded={expanded} title="Answer it here" onClick={() => { setAnswering(true); onPick(card.id); setFocusAsk((n) => n + 1); }}>Answer</button>
          ) : <>
            {card.need && <NeedActions item={card.need} attention={attention} />}
            {card.reason === 'land' && <button type="button" className="btn sm" title="Review and land the plan branch" onClick={() => usePool.getState().openLand(card.id)}><Icon name="land" />Land</button>}
            {card.reason === 'replied' && <button type="button" className="btn sm" onClick={open}>Open</button>}
          </>}
        </span>
        {lastAt !== undefined
          ? <time className="ov-need-age num" dateTime={new Date(lastAt).toISOString()} title={new Date(lastAt).toLocaleString()}>{shortAge(lastAt, now)}</time>
          : <span className="ov-need-age" />}
      </div>
      {expanded && brief && (
        <div className="ov-need-detail">
          <BriefCard brief={brief} variant="strip" headingLevel={3} />
        </div>
      )}
    </article>
  );
}
