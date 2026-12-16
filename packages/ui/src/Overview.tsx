import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { rolePaneId } from './roles-model';
import type { Role } from './wire/snapshot';
import { findOrchestrator, groupStatusOf, homeExitView, paneActivityState, planStatusOf, terminalPaneRole, usePlanStatus, usePool, type HomeTab, type PoolState } from './store';
import { effectivelyArchived, planTree, workspaceLabel, type RunSummary } from './runs-model';
import { needsByRun } from './home-model';
import { PLAN_STATUS_LABEL, needsYouLabel, waitLabel } from './plan-status';
import {
  SESSIONS_SECTION, activeWorkspaceGroups, applyFrozenOrder, freshNeed, planRank, sessionRank, terminalSections, urgencyOrder, workspaceGroupKey,
  type BoardOrder, type RankedSection,
} from './overview-model';
import { beginTabMorph, finishTabMorph, refocus, settleMorph, type TabMorphStart } from './overview-morph';
import { OverviewPlans, type HeadSlots } from './OverviewTree';
import { openSessions, sessionLive, type SessionSummary } from './sessions-model';
import { AgentsCounter, NeedsPill, needItemsFor } from './NeedsDrawer';
import { OverviewButton } from './OverviewButton';
import { initials, sessionMeta } from './Sidebar';
import { SessionMark, StatusMark, planMarkKind } from './StatusMark';
import { paneMark } from './terminals-model';
import { changedFilesLabel, useSessionPreview } from './SessionView';
import { Icon } from './icons';
import { LazyPaneView } from './terminals-lazy';
import { SleepingPane } from './SleepingPane';
import { useNow } from './use-now';

const MAC = typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(navigator.platform);
const MOD = MAC ? '⌘' : 'Ctrl+';
const plural = (n: number, one: string, many = one + 's') => `${n} ${n === 1 ? one : many}`;
const FRESH_TIP = ' · new since you opened Overview';

interface WorkspaceInfo { key: string; label: string; root?: string }

interface BoardModel {
  order: BoardOrder;
  workspaces: Map<string, WorkspaceInfo>;
  sessions: SessionSummary[];
  runs: Map<string, RunSummary>;
  children: Map<string, RunSummary[]>;
  needs: Map<string, number>;
}

type ModelState = Pick<PoolState, 'runs' | 'runId' | 'stages' | 'runStages' | 'sessions' | 'agents' | 'attention' | 'messages' | 'attempts' | 'briefs'>;

/** Sections, cards and their urgency order, from the store. */
function boardModel(s: ModelState): BoardModel {
  const needs = new Map([...needsByRun(needItemsFor(s))].map(([id, tally]) => [id, tally.count] as const));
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
    workspaces.set(key, { key, label: workspaceLabel(root, first.title, first.workspaceName), root });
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
  return { order: urgencyOrder(sections, needIds), workspaces, sessions, runs: new Map(s.runs.map((run) => [run.id, run] as const)), children, needs };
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
  // Open briefs count as in the pill: an answered or dismissed one drops at once.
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

/** Open a plan in the Plan view (closing the Overview). */
function openPlan(runId: string) {
  usePool.getState().selectRun(runId, 'orch');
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
