import { createContext, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { rolePaneId } from './roles-model';
import type { Role } from './wire/snapshot';
import { findOrchestrator, groupStatusOf, homeExitView, paneActivityState, planStatusOf, terminalPaneRole, useGroupStatus, usePlanStatus, usePool, type HomeTab, type PoolState } from './store';
import { effectivelyArchived, planTree, workspaceLabel, type RunSummary } from './runs-model';
import { currentStep, lastActivityAt, mergeTallies, needsByRun, relativeTime, tallyLabel, type NeedTally } from './home-model';
import { PLAN_STATUS_LABEL, groupBreakdown, needsYouLabel, stagesForRun, waitLabel, waitReason } from './plan-status';
import {
  SESSIONS_SECTION, activeWorkspaceGroups, applyFrozenOrder, cardAgents, columnsFor, freshNeed, planRank, sectionSpan, sessionRank, terminalSections, urgencyOrder, workspaceGroupKey,
  type AgentCounts, type BoardOrder, type RankedSection,
} from './overview-model';
import { beginTabMorph, finishTabMorph, refocus, settleMorph, type TabMorphStart } from './overview-morph';
import { OverviewPlans, type HeadSlots } from './OverviewTree';
import { openSessions, sessionLive, sessionOutputAt, type SessionSummary } from './sessions-model';
import { AgentsCounter, NeedsPill, needItemsFor, useAgentCounts } from './NeedsDrawer';
import { OverviewButton } from './OverviewButton';
import { initials, sessionMeta } from './Sidebar';
import { SessionMark, StatusMark, planMarkKind } from './StatusMark';
import { paneMark } from './terminals-model';
import { changedFilesLabel, useSessionPreview } from './SessionView';
import { Icon } from './icons';
import { BusyLabel, usePauseInflight } from './Busy';
import { PauseError } from './PauseControl';
import { LazyPaneView } from './terminals-lazy';
import { SleepingPane } from './SleepingPane';
import { useNow } from './use-now';

const MAC = typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(navigator.platform);
const MOD = MAC ? '⌘' : 'Ctrl+';
const plural = (n: number, one: string, many = one + 's') => `${n} ${n === 1 ? one : many}`;
const FRESH_TIP = ' · new since you opened Overview';

function Time({ at, now }: { at: number; now: number }) {
  return <time dateTime={new Date(at).toISOString()} title={new Date(at).toLocaleString()}>{relativeTime(at, now)}</time>;
}

/** Board columns, following the window width (4/3/2/1). */
function useColumns(): number {
  const [columns, setColumns] = useState(() => (typeof window === 'undefined' ? 4 : columnsFor(window.innerWidth)));
  useEffect(() => {
    const onResize = () => setColumns(columnsFor(window.innerWidth));
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);
  return columns;
}

interface WorkspaceInfo { key: string; label: string; root?: string; plans: { run: RunSummary; children: RunSummary[] }[] }

interface BoardModel {
  order: BoardOrder;
  workspaces: Map<string, WorkspaceInfo>;
  sessions: SessionSummary[];
  runs: Map<string, RunSummary>;
  children: Map<string, RunSummary[]>;
  needs: Map<string, number>;
  /** The same counts with their urgency, for the badges. */
  tallies: Map<string, NeedTally>;
}

type ModelState = Pick<PoolState, 'runs' | 'runId' | 'stages' | 'runStages' | 'sessions' | 'agents' | 'attention' | 'messages' | 'attempts' | 'briefs'>;

/** Sections, cards and their urgency order, from the store. */
function boardModel(s: ModelState): BoardModel {
  const tallies = needsByRun(needItemsFor(s));
  const needs = new Map([...tallies].map(([id, tally]) => [id, tally.count] as const));
  const status = { runId: s.runId, stages: s.stages, runStages: s.runStages };
  const sessions = openSessions(s.sessions);
  const sections: RankedSection[] = [];
  if (sessions.length) {
    sections.push({ key: SESSIONS_SECTION, items: sessions.map((session) => ({ id: session.id, rank: sessionRank({ live: sessionLive(session.id, s.agents), needs: needs.get(session.id) ?? 0 }) })) });
  }
  const workspaces = new Map<string, WorkspaceInfo>();
  const children = new Map<string, RunSummary[]>();
  for (const group of activeWorkspaceGroups(s.runs)) {
    const first = group.find((run) => !run.archived) ?? group[0];
    const root = group.find((run) => run.root)?.root;
    const key = workspaceGroupKey(group);
    const plans = planTree(group.filter((run) => !effectivelyArchived(run, s.runs)));
    for (const node of plans) children.set(node.run.id, node.children);
    workspaces.set(key, { key, label: workspaceLabel(root, first.title, first.workspaceName), root, plans });
    sections.push({
      key,
      items: plans.map(({ run, children: kids }) => ({
        id: run.id,
        rank: planRank({
          status: (groupStatusOf(status, s.runs, run.id) ?? planStatusOf(status, run)).status,
          needs: [run, ...kids].reduce((sum, member) => sum + (needs.get(member.id) ?? 0), 0),
        }),
      })),
    });
  }
  const needIds = [...needs.keys()];
  return { order: urgencyOrder(sections, needIds), workspaces, sessions, runs: new Map(s.runs.map((run) => [run.id, run] as const)), children, needs, tallies };
}

/** Where focus lands after the Overview closes: the row the user picked, the tab, or the Overview button. */
function focusAfterClose(picked: 'row' | 'tab' | 'toggle') {
  const visible = (el: HTMLElement | null) => (el && el.getClientRects().length > 0 ? el : null);
  if (picked === 'row') return refocus(visible(document.querySelector<HTMLElement>('.side .plan-item[aria-current="true"]')) ?? toggleOnScreen());
  if (picked === 'tab') return refocus(document.querySelector<HTMLElement>('.main > .top [role="tab"][aria-selected="true"]') ?? toggleOnScreen());
  refocus(toggleOnScreen());
}

/** The Overview button on screen now: the sidebar's (pressed while the Overview shows), else the compact one of the top bar or the Overview's header. */
function toggleOnScreen(): HTMLElement | null {
  const open = usePool.getState().view === 'home';
  const roots = open ? ['.side', '.hc-head'] : ['.side', '.main > .top'];
  for (const root of roots) {
    for (const el of document.querySelectorAll<HTMLElement>(`${root} .hc-ov`)) {
      const r = el.getBoundingClientRect();
      if (r.width && r.left >= 0) return el;
    }
  }
  return document.querySelector<HTMLElement>('.side .hc-ov');
}

/**
 * The Overview (Home): what needs the user on top, then every workspace's
 * plans (OverviewTree), or (its Terminals tab) every terminal grouped by
 * workspace and plan. A layer over the main panel, beside the sidebar (over
 * the whole app in the hamburger layout): the Plan view and the terminals
 * stay mounted underneath. It fades in quickly and closes at once, so a row click
 * lands straight in the plan; Plans <-> Terminals morphs (overview-morph).
 */
export function Overview() {
  const open = usePool((s) => s.view === 'home');
  const tab = usePool((s) => s.homeTab);
  const openCount = usePool((s) => s.homeOpenCount);
  const root = useRef<HTMLDivElement>(null);
  const ghosts = useRef<HTMLDivElement>(null);
  const bgs = useRef<HTMLDivElement>(null);
  const pendingTab = useRef<TabMorphStart | null>(null);
  const closing = useRef<'row' | 'tab' | 'toggle'>('toggle');
  const mounted = useRef({ open, tab });

  // The source of a transition is read synchronously, as the state changes, before React renders it.
  useEffect(() => usePool.subscribe((s, prev) => {
    const now = s.view === 'home';
    if (now !== (prev.view === 'home')) {
      settleMorph();
      if (!now) {
        closing.current = s.runId !== prev.runId || s.sessionId !== prev.sessionId || (s.view === 'session') !== (homeExitView(prev) === 'session')
          ? 'row'
          : s.view !== homeExitView(prev) ? 'tab' : 'toggle';
      }
    } else if (now && s.homeTab !== prev.homeTab) {
      pendingTab.current = beginTabMorph(s.homeTab, root.current);
    }
  }), []);

  useLayoutEffect(() => {
    if (mounted.current.open === open) return;
    mounted.current.open = open;
    if (open) refocus(toggleOnScreen());
    else focusAfterClose(closing.current);
  }, [open]);

  useLayoutEffect(() => {
    if (mounted.current.tab === tab) return;
    mounted.current.tab = tab;
    const start = pendingTab.current;
    pendingTab.current = null;
    if (!start) return;
    finishTabMorph(start, tab, { home: root.current!, ghosts: ghosts.current!, bgs: bgs.current! }, (to) => {
      refocus(root.current?.querySelector<HTMLElement>(`.hc-head [data-tab="${to}"][aria-selected="true"]`) ?? root.current?.querySelector<HTMLElement>(`.hc-head [data-tab="${to}"]`));
    });
  }, [tab]);

  return (
    <div ref={root} className="hc-home" data-open={open || undefined} inert={!open} data-tab={tab}>
      <div className="hc-backdrop" />
      <div ref={bgs} className="hc-bgs" aria-hidden="true" />
      {open && <OverviewContent open={open} tab={tab} openCount={openCount} />}
      <div ref={ghosts} className="hc-ghosts" aria-hidden="true" />
    </div>
  );
}

/** The board's model from the store. */
function useBoardModel(): BoardModel {
  const runs = usePool((s) => s.runs);
  const runId = usePool((s) => s.runId);
  const stages = usePool((s) => s.stages);
  const runStages = usePool((s) => s.runStages);
  const sessions = usePool((s) => s.sessions);
  const agents = usePool((s) => s.agents);
  const attention = usePool((s) => s.attention);
  const messages = usePool((s) => s.messages);
  const attempts = usePool((s) => s.attempts);
  // Open briefs count on the cards as in the pill: an answered or dismissed one drops at once.
  const briefs = usePool((s) => s.briefs);
  return useMemo(
    () => boardModel({ runs, runId, stages, runStages, sessions, agents, attention, messages, attempts, briefs }),
    [runs, runId, stages, runStages, sessions, agents, attention, messages, attempts, briefs],
  );
}

function OverviewContent({ open, tab, openCount }: { open: boolean; tab: HomeTab; openCount: number }) {
  const model = useBoardModel();
  // The order is taken when the board opens and kept while it is open: nothing reshuffles under the cursor.
  const frozen = useRef<{ count: number; order: BoardOrder } | null>(null);
  if (open && frozen.current?.count !== openCount) frozen.current = { count: openCount, order: model.order };
  const order = open && frozen.current ? applyFrozenOrder(frozen.current.order, model.order) : model.order;
  const fresh = (ids: readonly string[]) => open && freshNeed(frozen.current?.order ?? null, ids, (id) => (model.needs.get(id) ?? 0) > 0);
  // The Plans tab fills the header's filter tabs and actions (portals); state setters keep the refs stable.
  const [tabsSlot, setTabsSlot] = useState<HTMLElement | null>(null);
  const [actionsSlot, setActionsSlot] = useState<HTMLElement | null>(null);
  const slots = useMemo<HeadSlots>(() => ({ tabs: tabsSlot, actions: actionsSlot }), [tabsSlot, actionsSlot]);
  return (
    <>
      <OverviewHead tab={tab} tabsRef={setTabsSlot} actionsRef={setActionsSlot} />
      <main className="hc-scroll" aria-label="Overview">
        <div className="hc-inner">
          <OverviewPlans open={open} openCount={openCount} hidden={tab !== 'plans'} slots={slots} />
          <AllTerminals model={model} order={order} fresh={fresh} hidden={tab !== 'terminals'} live={open && tab === 'terminals'} />
        </div>
      </main>
    </>
  );
}

/**
 * The board in one column, as the phone shows it (its Plans tab): a card
 * per plan and session, in the urgency order taken when it mounts.
 */
export function BoardColumn() {
  const model = useBoardModel();
  const frozen = useRef<BoardOrder | null>(null);
  if (!frozen.current) frozen.current = model.order;
  const order = applyFrozenOrder(frozen.current, model.order);
  const fresh = (ids: readonly string[]) => freshNeed(frozen.current, ids, (id) => (model.needs.get(id) ?? 0) > 0);
  const counts = useAgentCounts();
  return <div className="hc-column"><Board model={model} order={order} counts={counts} fresh={fresh} hidden={false} columns={1} /></div>;
}

/** Where a card's tap goes. The phone opens its own plan and session screens; the default is the desktop's views. */
export interface CardNavigation {
  plan: (runId: string) => void;
  session: (sessionId: string) => void;
  /** A card's needs-you badge. */
  needs: (runId: string) => void;
}

const DESKTOP_NAV: CardNavigation = {
  plan: (runId) => openPlan(runId),
  session: (sessionId) => usePool.getState().selectSession(sessionId),
  needs: (runId) => usePool.getState().openNeedsFor(runId),
};

export const CardNavContext = createContext<CardNavigation | null>(null);

function useCardNav(): CardNavigation {
  return useContext(CardNavContext) ?? DESKTOP_NAV;
}

/**
 * The header bar (v6): the Overview title, then quiet tabs: the Plans tab's
 * filters with their counts (All plans, Needs you, Running, Waiting, Done;
 * filled by OverviewPlans) and Terminals; Display and the one primary New
 * plan on the right. In the hamburger layout the compact Overview button,
 * the counters, search, briefs and settings join it (the sidebar is away).
 */
function OverviewHead({ tab, tabsRef, actionsRef }: { tab: HomeTab; tabsRef: (el: HTMLElement | null) => void; actionsRef: (el: HTMLElement | null) => void }) {
  return (
    <header className="hc-head">
      <OverviewButton pressed compact />
      <h1 className="ov-title">Overview</h1>
      <div className="ov-tabs" role="tablist" aria-label="Overview views">
        <span ref={tabsRef} className="ov-tabs-slot" />
        <span className="ov-tabs-sep" aria-hidden="true" />
        <button
          type="button"
          role="tab"
          aria-selected={tab === 'terminals'}
          aria-keyshortcuts={`${MAC ? 'Meta' : 'Control'}+2`}
          title={`Terminals: every terminal, in plans and sessions (${MOD}2)`}
          className={tab === 'terminals' ? 'on' : ''}
          data-tab="terminals"
          onClick={() => usePool.getState().setHomeTab('terminals')}
        >Terminals</button>
      </div>
      <span className="ov-head-grow" />
      <div className="hc-head-right">
        <AgentsCounter />
        <NeedsPill />
        <span className="hc-head-icons">
          <button type="button" className="sfoot-ib" aria-label="Search" title={`Search (${MAC ? '⌘K' : 'Ctrl+K'})`} onClick={() => usePool.getState().setPalette(true)}>
            <svg className="icon" viewBox="0 0 24 24" aria-hidden="true"><path d="m20 20-4.2-4.2M10.8 18a7.2 7.2 0 1 1 0-14.4 7.2 7.2 0 0 1 0 14.4Z" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" /></svg>
          </button>
          <button type="button" className="sfoot-ib" aria-label="Briefs" aria-haspopup="dialog" title="Briefs: what needs you" onClick={() => usePool.getState().setNeedsOpen(true)}>
            <Icon name="brief" />
          </button>
          <button type="button" className="sfoot-ib" aria-label="Settings" title="Settings" onClick={() => usePool.getState().setSettingsOpen(true)}>
            <svg className="icon" viewBox="0 0 24 24" aria-hidden="true"><path d="M4 7h9M17 7h3M4 17h3M11 17h9M15 5v4M9 15v4" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" /></svg>
          </button>
        </span>
      </div>
      <span ref={actionsRef} className="ov-head-actions" />
    </header>
  );
}

/* ------------------------------------------------------------------ */
/* The board                                                           */
/* ------------------------------------------------------------------ */

function Board({ model, order, counts, fresh, hidden, columns: fixedColumns }: { model: BoardModel; order: BoardOrder; counts: AgentCounts; fresh: (ids: readonly string[]) => boolean; hidden: boolean; columns?: number }) {
  const windowColumns = useColumns();
  const columns = fixedColumns ?? windowColumns;
  const now = useNow(15_000);
  if (!model.workspaces.size && !model.sessions.length) {
    return (
      <div className="hc-grid" hidden={hidden}>
        <section className="home-empty" aria-label="Get started">
          <h2>No workspaces yet</h2>
          <p>A workspace is a project folder. Plans, agents and terminals live inside it.</p>
          <button type="button" className="btn p" onClick={() => usePool.getState().setWorkspace(true)}>New workspace</button>
        </section>
      </div>
    );
  }
  return (
    <div className="hc-grid" style={{ '--cols': columns } as React.CSSProperties} hidden={hidden}>
      {order.sections.map(({ key, ids }) => {
        if (key === SESSIONS_SECTION) {
          const list = ids.map((id) => model.sessions.find((session) => session.id === id)).filter((session): session is SessionSummary => !!session);
          return (
            <section key={key} className="hc-sec" data-sec={key} aria-label="Sessions" style={{ gridColumn: `span ${sectionSpan(list.length, columns)}` }}>
              <h2 className="hc-sec-h sessions"><span className="t" data-fade>Sessions</span><span className="home-h-count" data-fade>{list.length}</span></h2>
              <div className="hc-list" role="list">
                {list.map((session) => <SessionCard key={session.id} session={session} agents={counts.byRun.get(session.id) ?? 0} tally={model.tallies.get(session.id)} fresh={fresh([session.id])} now={now} />)}
              </div>
            </section>
          );
        }
        const workspace = model.workspaces.get(key);
        if (!workspace) return null;
        const plans = ids.map((id) => workspace.plans.find((node) => node.run.id === id)).filter((node): node is WorkspaceInfo['plans'][number] => !!node);
        const need = workspace.plans.reduce((sum, node) => sum + [node.run, ...node.children].reduce((n, run) => n + (model.needs.get(run.id) ?? 0), 0), 0);
        return (
          <section key={key} className="hc-sec" data-sec={key} aria-label={workspace.label} style={{ gridColumn: `span ${sectionSpan(plans.length, columns)}` }}>
            <h2 className="hc-sec-h">
              <span className="ic" data-m={`ws:${key}|ic`}>{initials(workspace.label)}</span>
              <span className="t" data-m={`ws:${key}|title`}>{workspace.label}</span>
              {workspace.root && <small data-fade title={workspace.root}>{workspace.root}</small>}
              {need > 0 && <span className="home-h-count need" data-fade title={needsYouLabel(need)}>{need}</span>}
            </h2>
            <div className="hc-list" role="list">
              {plans.map(({ run, children }) => (
                <PlanCard key={run.id} run={run} subplans={children} agents={cardAgents(counts, [run.id, ...children.map((child) => child.id)])}
                  ownAgents={counts.byRun.get(run.id) ?? 0} needs={model.tallies} fresh={fresh} now={now} />
              ))}
              {!plans.length && <p className="hc-sec-empty" data-fade>No active plans.</p>}
            </div>
          </section>
        );
      })}
    </div>
  );
}

/** Open a plan in the Plan view (closing the Overview). */
function openPlan(runId: string) {
  usePool.getState().selectRun(runId, 'orch');
}

/**
 * A card's needs-you badge: open briefs and other needs, colored by the most
 * urgent. On a card it opens the drawer filtered to that plan (its subplans
 * included) or session; inside a row's own button it is only the count.
 */
function NeedBadge({ runId, tally, fresh, k, inButton = false }: { runId: string; tally?: NeedTally; fresh: boolean; k: string; inButton?: boolean }) {
  const nav = useCardNav();
  if (!tally?.count) return null;
  const className = 'badge need' + (fresh ? ' hc-fresh' : '');
  const title = tallyLabel(tally) + (fresh ? FRESH_TIP : '');
  if (inButton) return <span className={className} data-urgency={tally.urgency} title={title} data-m={`${k}|badge`}>{tally.count}</span>;
  return (
    <button type="button" className={className} data-urgency={tally.urgency} title={`${title}. Show them`} aria-label={`${title}. Show them`} aria-haspopup="dialog" data-m={`${k}|badge`}
      onClick={(event) => { event.stopPropagation(); nav.needs(runId); }}>
      {tally.count}
    </button>
  );
}

/** One subplan on its parent's card: status, title, needs-you, what it waits for, its steps. Opens that subplan. */
function SubplanLine({ run, tally, fresh }: { run: RunSummary; tally?: NeedTally; fresh: boolean }) {
  const summary = usePlanStatus(run.id);
  const runs = usePool((s) => s.runs);
  const waiting = summary.status === 'waiting' ? waitLabel(run, runs) : null;
  const nav = useCardNav();
  const k = `plan:${run.id}`;
  return (
    <li className="plan-card-sub" data-plan={run.id} data-status={summary.status}>
      <button type="button" title={waiting ? `${waiting}. ${waitReason(run, runs) ?? ''}`.trim() : `Open ${run.title}`} onClick={(event) => { event.stopPropagation(); nav.plan(run.id); }}>
        <span className={'home-status ' + summary.status} data-status={summary.status}><StatusMark kind={planMarkKind(summary.status)} label={PLAN_STATUS_LABEL[summary.status]} data-m={`${k}|dot`} /></span>
        <span className="plan-card-sub-t" data-m={`${k}|title`}>{run.title}</span>
        <NeedBadge runId={run.id} tally={tally} fresh={fresh} k={k} inButton />
        <span className="plan-card-sub-s" data-fade>{waiting ?? PLAN_STATUS_LABEL[summary.status]}</span>
        <span className="plan-card-sub-n" data-m={`${k}|count`}>{summary.done}/{summary.total}</span>
      </button>
    </li>
  );
}

/**
 * A plan's card: status, needs-you badge, title, progress with done/total and
 * percent, its subplans (a parent reads its group), the current step or what
 * it is doing, live agents, last activity and Pause/Resume. Clicking it opens
 * the plan; Pause/Resume acts without leaving the Overview.
 */
function PlanCard({ run, subplans, agents, ownAgents, needs, fresh, now }: {
  run: RunSummary; subplans: RunSummary[]; agents: number; ownAgents: number; needs: ReadonlyMap<string, NeedTally>; fresh: (ids: readonly string[]) => boolean; now: number;
}) {
  const stages = usePool((s) => stagesForRun(s, run.id));
  const selected = usePool((s) => s.homeFrom !== 'session' && (s.runId === run.id || subplans.some((child) => child.id === s.runId)));
  const conn = usePool((s) => s.conn);
  const { busy: pending, entry: pauseEntry } = usePauseInflight(run.id);
  const lastAt = usePool((s) => [run, ...subplans].reduce<number | undefined>((latest, member) => {
    const at = lastActivityAt(member.id, s.messages, s.attempts);
    return at !== undefined && (latest === undefined || at > latest) ? at : latest;
  }, undefined));
  const own = usePlanStatus(run.id);
  const group = useGroupStatus(run.id);
  const summary = group ?? own;
  const canAct = conn === 'live' || conn === 'demo';
  const nav = useCardNav();
  const k = `plan:${run.id}`;
  const ids = [run.id, ...subplans.map((child) => child.id)];
  const tally = mergeTallies(ids.map((id) => needs.get(id)));
  const isFresh = fresh(ids);
  const step = currentStep(stages);
  const label = PLAN_STATUS_LABEL[summary.status];
  const togglePause = () => {
    const state = usePool.getState();
    if (run.paused) state.resumePlan(run.id, { source: 'home' });
    else state.pausePlan(run.id, { source: 'home' });
  };
  const idle = summary.total
    ? summary.status === 'done' ? 'All steps done' : summary.status === 'paused' ? 'Paused, nothing running' : 'No step running'
    : 'No approved steps yet';
  return (
    <article className={'plan-card hc-card' + (selected ? ' selected' : '')} role="listitem" data-plan={run.id} data-status={summary.status} data-mbg={k} onClick={() => nav.plan(run.id)}>
      <span className="hc-card-bg" aria-hidden="true" />
      <p className="plan-card-top">
        <span className={'home-status ' + summary.status} data-status={summary.status}><StatusMark kind={planMarkKind(summary.status)} label={PLAN_STATUS_LABEL[summary.status]} data-m={`${k}|dot`} /><span data-fade>{label}</span></span>
        <NeedBadge runId={run.id} tally={tally} fresh={isFresh} k={k} />
      </p>
      <h3 className="plan-card-title">
        <button type="button" title={`Open ${run.title}`} data-m={`${k}|title`} onClick={(event) => { event.stopPropagation(); nav.plan(run.id); }}>{run.title}</button>
      </h3>
      <div className="plan-card-progress">
        <span className="plan-card-bar" role="progressbar" aria-label={`${run.title} progress`} aria-valuemin={0} aria-valuemax={100} aria-valuenow={summary.percent} data-m={`${k}|bar`}>
          <i style={{ width: `${summary.percent}%` }} />
        </span>
        <span className="plan-card-count" title={`${summary.done} of ${summary.total} approved steps done${group ? ` across the plan and its subplans (${groupBreakdown(group)})` : ''}`}>
          <b data-m={`${k}|count`}>{summary.done}/{summary.total}</b><span data-fade> · {summary.percent}%</span>
        </span>
      </div>
      {subplans.length > 0 && <>
        {group && <p className="plan-card-group" data-fade>{groupBreakdown(group)}</p>}
        <ul className="plan-card-subs" aria-label={`Subplans of ${run.title}`}>
          {subplans.map((child) => <SubplanLine key={child.id} run={child} tally={needs.get(child.id)} fresh={fresh([child.id])} />)}
        </ul>
      </>}
      {subplans.length > 0 && !step ? null : step ? (
        <p className="plan-card-step" title={step.title} data-fade>
          <i aria-hidden="true" />
          <span className="plan-card-step-t">{step.title}</span>
          {step.total > 0 && <span className="plan-card-step-n">{step.done}/{step.total}</span>}
          {step.others > 0 && <span className="plan-card-step-more">+{step.others} more</span>}
        </p>
      ) : <p className="plan-card-step idle" data-fade>{idle}</p>}
      <p className="plan-card-foot" data-fade>
        <span className={agents ? 'live' : undefined} title={subplans.length ? `${ownAgents} on this plan, ${agents - ownAgents} on its subplans` : undefined}><i aria-hidden="true" />{plural(agents, 'agent')} live</span>
        {summary.needsApproval > 0 && <span className="need">{summary.needsApproval} to approve</span>}
        {lastAt !== undefined && <span>Active <Time at={lastAt} now={now} /></span>}
        {summary.status !== 'done' && (
          <button
            type="button"
            className="plan-card-pause"
            aria-label={run.paused ? `Resume ${run.title}` : `Pause ${run.title}`}
            title={canAct ? (run.paused ? 'Resume: steps start again' : 'Pause: running steps finish, nothing new starts') : 'Connect to the daemon first'}
            disabled={!canAct || pending}
            aria-busy={pending || undefined}
            onClick={(event) => { event.stopPropagation(); togglePause(); }}
          >{pauseEntry ? <BusyLabel label={pauseEntry.label} /> : <><Icon name={run.paused ? 'resume' : 'pause'} /><span>{run.paused ? 'Resume' : 'Pause'}</span></>}</button>
        )}
      </p>
      <PauseError runId={run.id} source="home" className="pause-error plan-card-error" />
    </article>
  );
}

/** A plan-less session's card: live or idle, title, agent · mode · branch · changes, folder, agents and last output. Opens the session. */
function SessionCard({ session, agents, tally, fresh, now }: { session: SessionSummary; agents: number; tally?: NeedTally; fresh: boolean; now: number }) {
  const live = usePool((s) => sessionLive(session.id, s.agents));
  const selected = usePool((s) => s.homeFrom === 'session' && s.sessionId === session.id);
  const outputAt = usePool((s) => sessionOutputAt(session.id, s.agents, s.paneOutputAt));
  const preview = useSessionPreview(session);
  const files = changedFilesLabel(session, preview);
  const nav = useCardNav();
  const k = `sess:${session.id}`;
  const open = () => nav.session(session.id);
  return (
    <article className={'plan-card hc-card' + (selected ? ' selected' : '')} role="listitem" data-session={session.id} data-status={live ? 'running' : 'ready'} data-mbg={k} onClick={open}>
      <span className="hc-card-bg" aria-hidden="true" />
      <p className="plan-card-top">
        <span className={'home-status ' + (live ? 'running' : 'idle')}><SessionMark state={live ? 'live' : 'idle'} k={k} /><span data-fade>{live ? 'Live' : 'Idle'}</span></span>
        <NeedBadge runId={session.id} tally={tally} fresh={fresh} k={k} />
        <span className="plan-card-ws" data-fade>Session</span>
      </p>
      <h3 className="plan-card-title">
        <button type="button" title={`Open ${session.title}`} data-m={`${k}|title`} onClick={(event) => { event.stopPropagation(); open(); }}>{session.title}</button>
      </h3>
      <p className="hc-session-meta" data-m={`${k}|meta`}>{sessionMeta(session, files)}</p>
      <p className="hc-session-cwd" data-fade title={session.cwd}>{session.cwd}</p>
      <p className="plan-card-foot" data-fade>
        <span className={agents ? 'live' : undefined}><i aria-hidden="true" />{agents ? `${plural(agents, 'agent')} live` : 'No agent'}</span>
        {outputAt !== undefined && <span>Active <Time at={outputAt} now={now} /></span>}
      </p>
    </article>
  );
}

/* ------------------------------------------------------------------ */
/* All terminals                                                       */
/* ------------------------------------------------------------------ */

/**
 * Every terminal across plans and sessions, grouped by workspace, then plan
 * (subplans after their parent) or session, in the board's order. A group
 * header opens its plan or session; a click on a tile focuses its pane. The
 * tiles borrow the panes' long-lived xterms (no remount, scrollback kept)
 * only while this tab shows; the Board and the Plan view get them back after.
 */
function AllTerminals({ model, order, fresh, hidden, live }: { model: BoardModel; order: BoardOrder; fresh: (ids: readonly string[]) => boolean; hidden: boolean; live: boolean }) {
  const core = usePool((s) => s.core);
  const agents = usePool((s) => s.agents);
  const attempts = usePool((s) => s.attempts);
  const panes = core.ordered();
  const roles = usePool((s) => s.roles);
  const paneMeta = usePool((s) => s.paneMeta);
  // Awake role panes, by workspace: a "Roles" group in their workspace's section.
  const awakeRoles = new Map<string, { role: Role; paneId: string }[]>();
  for (const role of roles) {
    const paneId = rolePaneId(role);
    if (!paneId || paneMeta[paneId]?.lifecycle !== 'live' || !panes.some((pane) => pane.id === paneId)) continue;
    awakeRoles.set(role.workspace_id, [...(awakeRoles.get(role.workspace_id) ?? []), { role, paneId }]);
  }
  const sections = terminalSections({
    order,
    panes,
    childrenOf: (id) => (model.children.get(id) ?? []).map((child) => child.id),
    isOrchestratorPane: (paneId, runId) => findOrchestrator(runId, agents, attempts, panes)?.pane_id === paneId,
  });
  return (
    <div className="hc-terms" hidden={hidden}>
      {!sections.length && !awakeRoles.size && <p className="hc-sec-empty">No terminals are open.</p>}
      {sections.map((section) => {
        const workspace = model.workspaces.get(section.key);
        return (
          <section key={section.key} className="hc-tsec" data-sec={section.key} aria-label={workspace?.label ?? 'Sessions'}>
            {workspace ? (
              <h2 className="hc-sec-h">
                <span className="ic" data-m={`ws:${section.key}|ic`}>{initials(workspace.label)}</span>
                <span className="t" data-m={`ws:${section.key}|title`}>{workspace.label}</span>
                {workspace.root && <small data-fade title={workspace.root}>{workspace.root}</small>}
                <span className="home-h-count" data-fade>{plural(section.panes, 'terminal')}</span>
              </h2>
            ) : <h2 className="hc-sec-h sessions"><span className="t" data-fade>Sessions</span><span className="home-h-count" data-fade>{section.groups.length}</span></h2>}
            {section.groups.map((group) => (
              <TerminalGroupView key={group.id} kind={group.kind} id={group.id} parent={group.parent ? model.runs.get(group.parent) : undefined}
                run={model.runs.get(group.id)} session={model.sessions.find((session) => session.id === group.id)}
                paneIds={group.paneIds} needs={model.needs.get(group.id) ?? 0} fresh={fresh([group.id])} live={live} />
            ))}
            {workspace && <RoleTerminals awake={awakeRoles.get(section.key) ?? []} live={live} />}
          </section>
        );
      })}
      {/* Workspaces with awake roles but no plan terminals. */}
      {[...awakeRoles].filter(([key]) => !sections.some((section) => section.key === key) && model.workspaces.has(key)).map(([key, awake]) => {
        const workspace = model.workspaces.get(key)!;
        return (
          <section key={key} className="hc-tsec" data-sec={key} aria-label={workspace.label}>
            <h2 className="hc-sec-h">
              <span className="ic" data-m={`ws:${key}|ic`}>{initials(workspace.label)}</span>
              <span className="t" data-m={`ws:${key}|title`}>{workspace.label}</span>
              <span className="home-h-count" data-fade>{plural(awake.length, 'terminal')}</span>
            </h2>
            <RoleTerminals awake={awake} live={live} />
          </section>
        );
      })}
    </div>
  );
}

/** A workspace's awake role panes, as one "Roles" group; its header opens the first role's page. */
function RoleTerminals({ awake, live }: { awake: { role: Role; paneId: string }[]; live: boolean }) {
  if (!awake.length) return null;
  return (
    <div className="hc-tgroup hc-troles" data-group="roles">
      <div className="hc-tgroup-h hc-troles-h">
        <span className="hc-tg-t">Roles</span>
        {awake.map(({ role }) => (
          <button key={role.id} type="button" className="btn ghost sm" title={`Open the ${role.name} role page`}
            onClick={() => usePool.getState().openRole(role.workspace_id, role.id)}>{role.name} ›</button>
        ))}
      </div>
      <div className="hc-tiles">
        {awake.map(({ role, paneId }) => <TerminalTile key={paneId} paneId={paneId} runId={role.run_id ?? ''} inSession={false} live={live} roleName={role.name} />)}
      </div>
    </div>
  );
}

function TerminalGroupView({ kind, id, parent, run, session, paneIds, needs, fresh, live }: {
  kind: 'plan' | 'session'; id: string; parent?: RunSummary; run?: RunSummary; session?: SessionSummary; paneIds: string[]; needs: number; fresh: boolean; live: boolean;
}) {
  const summary = usePlanStatus(id);
  const runs = usePool((s) => s.runs);
  const selected = usePool((s) => (kind === 'plan' ? s.homeFrom !== 'session' && s.runId === id : s.homeFrom === 'session' && s.sessionId === id));
  const sessionIsLive = usePool((s) => kind === 'session' && sessionLive(id, s.agents));
  const preview = useSessionPreview(session);
  const title = run?.title ?? session?.title ?? id;
  const k = `${kind === 'plan' ? 'plan' : 'sess'}:${id}`;
  const status = kind === 'plan' ? summary.status : sessionIsLive ? 'running' : 'idle';
  const waiting = kind === 'plan' && run && summary.status === 'waiting' ? waitLabel(run, runs) : null;
  const open = () => (kind === 'plan' ? openPlan(id) : usePool.getState().selectSession(id));
  return (
    <div className={'hc-tgroup' + (parent ? ' sub' : '')} data-group={id}>
      <button type="button" className={'hc-card hc-tgroup-h' + (selected ? ' selected' : '')} data-mbg={k}
        aria-label={`Open ${kind === 'plan' ? 'plan' : 'session'} ${title}`} title={kind === 'plan' ? `Open ${title} in the Plan view` : `Open ${title}`} onClick={open}>
        <span className="hc-card-bg" aria-hidden="true" />
        <span className={'home-status ' + status} data-status={status}>{kind === 'plan'
          ? <StatusMark kind={planMarkKind(summary.status)} label={PLAN_STATUS_LABEL[summary.status]} data-m={`${k}|dot`} />
          : <SessionMark state={sessionIsLive ? 'live' : 'idle'} k={k} />}</span>
        {parent && <span className="hc-tg-crumb" data-fade>{parent.title} ›</span>}
        <span className="hc-tg-t" data-m={`${k}|title`}>{title}</span>
        {needs > 0 && <span className={'badge need' + (fresh ? ' hc-fresh' : '')} title={needsYouLabel(needs) + (fresh ? FRESH_TIP : '')} data-m={`${k}|badge`}>{needs}</span>}
        {kind === 'plan'
          ? <span className="hc-tg-meta" data-fade>{waiting ?? PLAN_STATUS_LABEL[summary.status]} · {plural(paneIds.length, 'terminal')}</span>
          : session && <span className="hc-tg-meta" data-m={`${k}|meta`}>{sessionMeta(session, changedFilesLabel(session, preview))}</span>}
        <span className="hc-tg-open" data-fade aria-hidden="true">{kind === 'plan' ? 'Open plan ›' : 'Open session ›'}</span>
      </button>
      <div className="hc-tiles">
        {paneIds.map((paneId) => <TerminalTile key={paneId} paneId={paneId} runId={id} inSession={kind === 'session'} live={live} />)}
      </div>
    </div>
  );
}

/** One terminal in the all-terminals view, as a Board tile; clicking focuses its pane. */
function TerminalTile({ paneId, runId, inSession, live, roleName }: { paneId: string; runId: string; inSession: boolean; live: boolean; roleName?: string }) {
  const pane = usePool((s) => s.core.ordered().find((candidate) => candidate.id === paneId));
  const meta = usePool((s) => s.paneMeta[paneId]);
  const outputAt = usePool((s) => s.paneOutputAt[paneId]);
  const focused = usePool((s) => s.core.focusedId === paneId);
  const orchestrator = usePool((s) => findOrchestrator(runId, s.agents, s.attempts, s.core.ordered())?.pane_id === paneId);
  const now = useNow(5_000);
  if (!pane) return null;
  const role = roleName ? 'Role' : terminalPaneRole(paneId, orchestrator ? paneId : null, meta?.kind ?? 'unknown', inSession);
  const activity = paneActivityState(meta, outputAt, now);
  const sleep = meta?.lifecycle === 'sleeping' ? meta.sleep : undefined;
  return (
    <div className={'tile' + (focused ? ' focus' : '')} data-kind={meta?.kind ?? 'unknown'} data-pane={paneId}
      onClick={() => { const state = usePool.getState(); state.core.focus(paneId); state.handles[paneId]?.focus(); usePool.setState({}); }}>
      <div className="th">
        <StatusMark kind={paneMark(activity)} label={activity} />
        <span className={`pane-role pane-role-${role.toLowerCase()}`}>{role}</span>
        <span className="nm"><b>{roleName ?? pane.title}</b></span>
        <span className={'state ' + activity.toLowerCase()}>{activity}</span>
      </div>
      <div className="tbody">{sleep
        ? <SleepingPane paneId={paneId} title={pane.title} sleep={sleep} orchestrator={orchestrator} />
        : live ? <LazyPaneView id={paneId} title={pane.title} /> : <div className="term" />}</div>
    </div>
  );
}
