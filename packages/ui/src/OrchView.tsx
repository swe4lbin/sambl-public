import { useCallback, useEffect, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent as ReactKeyboardEvent, type PointerEvent as ReactPointerEvent } from 'react';
import { RoutedNote } from './RolesGroup';
import { createPortal } from 'react-dom';
import { TrustedChip } from './TrustedChip';
import { AccountChip, PlanAccountChip, paneAccountId } from './AccountChip';
import { EscalatedBriefs, PlanNeedsCallout } from './NeedsDrawer';
import { mainView, useGroupStatus, usePlanStatus, usePool } from './store';
import { LazyPaneView } from './terminals-lazy';
import { StepComposer } from './StepComposer';
import { PlanGraphArea } from './PlanGraphArea';
import { StepPanel } from './StepPanel';
import { StepView } from './StepView';
import { StepViewContext, type StepViewApi } from './step-view-context';
import { useWideSheet } from './WideSheet';
import { PlanBriefs, planBriefsOf } from './PlanBriefs';
import { PlanBriefSheet, revealFocusedCard, usePlanBriefSheet } from './PlanBriefSheet';
import { BriefSheetContext } from './brief-sheet-context';
import { PLAN_STATUS_LABEL, deskMessages, groupBreakdown, orchestratorStateLabel, waitLabel, waitReason } from './plan-status';
import { Icon } from './icons';
import { PlanSettingsPanel, planSettingsSummary } from './PlanSettingsPanel';
import { PlanSliders } from './PlanSliders';
import { PauseControl, PauseError, PausedNotice } from './PauseControl';
import { LandButton, LandDialog, PlanBranchLine, railBranchText, useLandPreview } from './LandControl';
import { SleepButton, SleepingPane } from './SleepingPane';
import { AGENT_MARK, StatusMark, planMarkKind } from './StatusMark';
import { itemsOfRun } from './selectors';
import { agentCliLabel, childrenOf, effectiveAgentCli, isAgentCli, type RunSummary } from './runs-model';
import { AGENT_STATE_LABEL, planAgentRows, type AgentRowState } from './sidebar-model';
import { defaultStep, focusStep, neighbourStep, stepPanes, stepsWaitingOnYou } from './pipeline-graph';
import { moveSlot, stepMovable } from './step-actions';
import { isOpenForUser } from './briefs-model';
import { checksOfRun } from './checks-model';
import { PlanNotesIndicator } from './PlanNotes';
import { PlanChecks } from './ChecksView';
import { KnowledgeReviewChip, KnowledgeReviewSummary } from './KnowledgeReview';
import { ErrorBoundary } from './ErrorBoundary';
import { ForkPlanButton, ForkedFrom } from './ForkPlanDialog';
import { useNow } from './use-now';
import './plan-view.css';

/**
 * The plan's family under its title: the parent it belongs to (a link), a
 * parent's combined progress over its subplans, and what a waiting plan
 * waits for. Nothing for a flat top-level plan.
 */
function PlanFamilyLine({ run }: { run: RunSummary }) {
  const runs = usePool((s) => s.runs);
  const group = useGroupStatus(run.id);
  const parent = run.parent ? runs.find((candidate) => candidate.id === run.parent) : undefined;
  const waiting = waitLabel(run, runs);
  const subplans = childrenOf(runs, run.id).filter((child) => !child.archived).length;
  if (!parent && !waiting && !subplans) return null;
  return <p className="orch-family">
    {parent && <span>Subplan of <button type="button" className="orch-family-link" title={`Open ${parent.title}`} onClick={() => usePool.getState().selectRun(parent.id, 'orch')}>{parent.title}</button></span>}
    {group && <span title={`${group.done} of ${group.total} steps across the plan and its subplans`}>{groupBreakdown(group)} · group {group.done}/{group.total}</span>}
    {waiting && <span className="orch-family-wait" title={waitReason(run, runs) ?? undefined}>{waiting}. {waitReason(run, runs)}</span>}
  </p>;
}

/**
 * The plan's title. The pencil turns it into an input that renames the plan
 * (`run-edit`): Enter saves, Escape cancels. A refusal (an empty title)
 * keeps the input open with the reason under it.
 */
function PlanTitle({ run }: { run: RunSummary }) {
  const canEdit = usePool((s) => s.conn === 'live' || s.conn === 'demo');
  const pending = usePool((s) => !!s.planEditPending[run.id]);
  const error = usePool((s) => s.planEditErrors[run.id]);
  const [draft, setDraft] = useState<string | null>(null);
  // Only a refusal of this editor's own save shows here.
  const [tried, setTried] = useState(false);
  const close = () => { setDraft(null); setTried(false); };
  const save = async () => {
    if (draft === null || pending) return;
    if (draft.trim() === run.title) { close(); return; }
    setTried(true);
    if (await usePool.getState().editPlan(run.id, { title: draft })) close();
  };
  if (draft === null) {
    return <>
      <h2 title={run.title}>{run.title}</h2>
      <button type="button" className="ib orch-rename" aria-label={`Rename plan ${run.title}`} title={canEdit ? 'Rename plan' : 'Connect to the daemon to rename plans'} disabled={!canEdit}
        onClick={() => { setTried(false); setDraft(run.title); }}><Icon name="pencil" /></button>
    </>;
  }
  return <form className="orch-rename-form" onSubmit={(event) => { event.preventDefault(); void save(); }}>
    <input
      autoFocus
      className="orch-rename-input"
      value={draft}
      disabled={pending}
      aria-label="Plan name"
      aria-invalid={tried && !!error ? true : undefined}
      title="Enter saves, Escape cancels"
      onChange={(event) => setDraft(event.target.value)}
      onKeyDown={(event) => {
        // Handled here, so a narrow plan drawer stays open.
        if (event.key === 'Escape') { event.preventDefault(); close(); }
      }}
    />
    {tried && error && <small className="settings-error" role="alert">Not renamed: {error}</small>}
  </form>;
}

/** A terminal tab: the orchestrator, a worker or other pane of the plan (`pane:<id>`), the inbox or the terminal list. */
type AgentTab = 'terminal' | 'messages' | 'terminals' | `pane:${string}`;
interface TabItem { id: AgentTab; dom: string; label: string; title?: string; count?: number; paneId?: string; state?: AgentRowState; needsYou?: boolean }
/** The plan panel's tabs: the selected step, the plan's checks and its briefs. The graph above lists the steps. */
type PanelTab = 'step' | 'checks' | 'briefs';

/** Plan panel geometry. Kept in localStorage (a per-machine layout preference), not the store. */
export const PLAN_PANEL_WIDTH_KEY = 'sambl:plan-panel:width';
export const PLAN_PANEL_COLLAPSED_KEY = 'sambl:plan-panel:collapsed';
export const PLAN_PANEL_MIN = 300;
export const PLAN_PANEL_MAX = 560;
export const PLAN_PANEL_DEFAULT = 380;
/** Below this the plan panel is an overlay drawer, so the terminal keeps the full width. */
const NARROW_QUERY = '(max-width: 900px)';

const clampWidth = (width: number) => Math.round(Math.min(PLAN_PANEL_MAX, Math.max(PLAN_PANEL_MIN, width)));

function readStored(key: string): string | null {
  try { return typeof window === 'undefined' ? null : window.localStorage.getItem(key); } catch { return null; }
}
function writeStored(key: string, value: string) {
  try { window.localStorage.setItem(key, value); } catch { /* storage unavailable: layout still works for this session */ }
}

function usePlanPanelLayout() {
  const [width, setWidthState] = useState(() => {
    const stored = Number(readStored(PLAN_PANEL_WIDTH_KEY));
    return stored ? clampWidth(stored) : PLAN_PANEL_DEFAULT;
  });
  const [collapsed, setCollapsedState] = useState(() => readStored(PLAN_PANEL_COLLAPSED_KEY) === 'true');
  const setWidth = useCallback((next: number, persist = true) => {
    const clamped = clampWidth(next);
    setWidthState(clamped);
    if (persist) writeStored(PLAN_PANEL_WIDTH_KEY, String(clamped));
  }, []);
  const setCollapsed = useCallback((next: boolean) => {
    setCollapsedState(next);
    writeStored(PLAN_PANEL_COLLAPSED_KEY, String(next));
  }, []);
  return { width, setWidth, collapsed, setCollapsed };
}

function useNarrow(): boolean {
  const query = () => (typeof window !== 'undefined' && typeof window.matchMedia === 'function' ? window.matchMedia(NARROW_QUERY) : null);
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

function Chevron({ dir }: { dir: 'left' | 'right' }) {
  return <svg className="icon" viewBox="0 0 24 24" aria-hidden="true">
    <path d={dir === 'left' ? 'm14 7-5 5 5 5' : 'm10 7 5 5-5 5'} fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" />
  </svg>;
}

/** The mark before a terminal tab's name: what its pane does, amber when it waits for you. */
function TabDot({ state, needsYou }: { state?: AgentRowState; needsYou?: boolean }) {
  if (!state) return null;
  return <StatusMark kind={needsYou ? 'need' : AGENT_MARK[state]} label={needsYou ? 'Waits for your answer' : AGENT_STATE_LABEL[state]} data-state={needsYou ? 'needs' : state} />;
}

/*
 * The Plan view (v6, docs/mockups/v6/02-plan.html): the plan's header (the
 * title once, then one quiet line of status, progress, briefs, sliders,
 * branch and knowledge) over its pipeline graph, then a split: the plan's terminals as
 * tabs on the left (the orchestrator, every worker, the inbox, the terminal
 * list) and the plan panel on the right with its own tabs (Steps, Step,
 * Checks, Briefs). The panel scrolls on its own, resizes by its left edge and
 * collapses to a thin rail; under 900px it is an overlay drawer. The
 * orchestrator terminal stays mounted under every tab and through every
 * panel change (it only refits). Clicking a graph node selects its step and
 * opens its worker's terminal tab; H and L move between steps, Enter opens
 * the terminal, O the Overview, the period key scrolls to the current step.
 * The plan's controls (notes, Pause, settings, fork, Land) sit in the top
 * bar: `barSlot` is its slot (App); without one they stay in the title row.
 */
/** Messages the inbox renders at once; "Show older" adds another page. */
const MESSAGE_PAGE = 100;

const TYPING = 'input, textarea, select, [contenteditable="true"]';
/** Where the plan's single-key shortcuts stay out of the way: text fields, terminals, brief cards, menus, dialogs. */
const KEY_SCOPE_OUT = `${TYPING}, .orch-agent-body, .term, .xterm, [data-brief], .need-inline-brief, [role="menu"], [role="dialog"], .pd-pop`;

export function OrchView({ barSlot = null }: { barSlot?: HTMLElement | null } = {}) {
  const conn = usePool((s) => s.conn);
  const view = usePool(mainView);
  const runs = usePool((s) => s.runs);
  const runId = usePool((s) => s.runId);
  const stages = usePool((s) => s.stages);
  const allMessages = usePool((s) => s.messages);
  const olderMessages = usePool((s) => (runId ? s.omittedMessages[runId] ?? 0 : 0));
  const handles = usePool((s) => s.handles);
  const paneMeta = usePool((s) => s.paneMeta);
  const paneOutputAt = usePool((s) => s.paneOutputAt);
  const attention = usePool((s) => s.attention);
  const attempts = usePool((s) => s.attempts);
  const briefs = usePool((s) => s.briefs);
  const checks = usePool((s) => s.checks);
  const core = usePool((s) => s.core);
  const agents = usePool((s) => s.agents);
  const orchestratorPaneId = usePool((s) => s.orchestratorPaneId);
  const orchestratorSpawnError = usePool((s) => s.orchestratorSpawnError);
  const orchestratorSpawnPending = usePool((s) => s.orchestratorSpawnPending);
  const globalSettings = usePool((s) => s.globalSettings);
  const settingsOpen = usePool((s) => s.planSettingsOpen);
  const settingsError = usePool((s) => (runId ? s.planSettingsErrors[runId] : undefined));
  const focusStageId = usePool((s) => s.focusStageId);
  const now = useNow(5_000);
  const [tab, setTab] = useState<AgentTab>('terminal');
  const [panelTab, setPanelTab] = useState<PanelTab>('step');
  const [chosenStage, setChosenStage] = useState<string | null>(null);
  // The new-step form, in the Step tab (the graph's Add step node opens it).
  const [composing, setComposing] = useState(false);
  // The knowledge review shows under the header only when asked for (its header chip), per plan.
  const [reviewShownFor, setReviewShownFor] = useState<string | null>(null);
  // Full history is for the Messages tab only: closing it (or leaving the Plan view) goes back to the recent snapshot.
  const messagesShown = tab === 'messages' && view === 'orch';
  useEffect(() => {
    if (!messagesShown) usePool.getState().closeFullHistory();
  }, [messagesShown]);
  useEffect(() => () => usePool.getState().closeFullHistory(), []);
  // The inbox renders the newest page of messages; older loaded ones a page at a time.
  const [messageLimit, setMessageLimit] = useState(MESSAGE_PAGE);
  useEffect(() => { setMessageLimit(MESSAGE_PAGE); setTab('terminal'); setPanelTab('step'); setChosenStage(null); setComposing(false); }, [runId]);
  const { width, setWidth, collapsed, setCollapsed } = usePlanPanelLayout();
  const narrow = useNarrow();
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [resizing, setResizing] = useState(false);
  const panelRef = useRef<HTMLElement>(null);
  const mainRef = useRef<HTMLElement>(null);
  // The brief reading sheet over the terminal area, opened from the plan panel's cards.
  const sheet = usePlanBriefSheet(runId, panelRef);
  // The step view over the lower area (StepView); closing it puts focus back on the step: the element it was opened from, else its graph node.
  const stepSheet = useWideSheet<string>({
    resetKey: runId,
    returnTo: (stageId, opener) => {
      const id = stageId.replace(/["\\]/g, '\\$&');
      if (opener?.closest(`[data-step="${id}"], [data-stage="${id}"]`)) return opener;
      return mainRef.current?.querySelector<HTMLElement>(`.plan-graph [data-step="${id}"]`);
    },
    fallback: () => mainRef.current?.querySelector<HTMLElement>('.plan-graph [aria-current="true"]'),
  });
  // Opening the drawer from its toggle moves focus into it, so Esc and Tab act on the drawer.
  const focusDrawer = useRef(false);
  useEffect(() => {
    if (!drawerOpen || !focusDrawer.current) return;
    focusDrawer.current = false;
    panelRef.current?.querySelector<HTMLButtonElement>('.plan-collapse')?.focus();
  }, [drawerOpen]);
  const allPanes = core.ordered().filter((pane) => pane.runId === runId);
  const run = runs.find((candidate) => candidate.id === runId) ?? null;
  const panelOpen = settingsOpen && !!run && view === 'orch';
  const setSettingsOpen = usePool.getState().setPlanSettingsOpen;
  // Leaving the Plan view closes the panel so it never reopens unasked.
  useEffect(() => {
    if (settingsOpen && (!run || view !== 'orch')) setSettingsOpen(false);
  }, [settingsOpen, run, view, setSettingsOpen]);
  // Plan settings and step deep links (dashboard chips) need the plan panel in view; a deep link selects its step in the Step tab.
  useEffect(() => {
    if (!panelOpen && !focusStageId) return;
    if (focusStageId) {
      setPanelTab('step');
      setChosenStage(focusStageId);
      setComposing(false);
      usePool.setState({ focusStageId: null });
    }
    if (narrow) setDrawerOpen(true);
    else if (collapsed) setCollapsed(false);
  }, [panelOpen, focusStageId, narrow, collapsed, setCollapsed]);
  const showPlan = narrow ? drawerOpen : !collapsed;

  const summaryParts = run ? planSettingsSummary(run.settings, globalSettings.default_cli) : [];
  const summary = summaryParts.join(' · ');
  const reviewShown = !!run && reviewShownFor === run.id;
  const orchestratorPane = allPanes.find((pane) => pane.id === orchestratorPaneId) ?? null;
  // A running orchestrator keeps its launch CLI ("orchestrator · claude"); otherwise the plan's.
  const launchedCli = orchestratorPane?.title.split('·').pop()?.trim() ?? '';
  const orchestratorCli = agentCliLabel(isAgentCli(launchedCli) ? launchedCli : effectiveAgentCli(run?.settings, globalSettings));
  const openPanes = allPanes.filter((pane) => pane.id !== orchestratorPaneId);
  const messages = runId ? deskMessages(itemsOfRun(allMessages, runId)) : [];
  const plan = usePlanStatus(runId ?? '');
  const landPreview = useLandPreview(run ? run.id : null)?.preview;
  const railBranch = run ? railBranchText(run.branches ?? [], landPreview) : null;
  const { done, total, percent: pct, needsApproval } = plan;
  const running = stages.filter((stage) => stage.status === 'running').length;
  const statusLabel = run ? PLAN_STATUS_LABEL[plan.status] : 'No plan';
  const agentLive = conn === 'live' && agents.some((agent) => agent.run_id === runId && agent.pane_id === orchestratorPane?.id);
  // A sleeping orchestrator keeps its conversation; the terminal slot shows its last screen and Wake.
  const orchestratorSleep = orchestratorPane && paneMeta[orchestratorPane.id]?.lifecycle === 'sleeping' ? paneMeta[orchestratorPane.id]?.sleep : undefined;
  const agentState = orchestratorStateLabel({ spawnError: !!orchestratorSpawnError, live: agentLive, demo: conn === 'demo', pending: !!orchestratorSpawnPending, sleeping: !!orchestratorSleep });

  // The plan's agents (sidebar-model): the pane of each step's worker, and a terminal tab per worker pane.
  const agentRows = useMemo(() => (runId ? planAgentRows({ runId, orchestratorPaneId, panes: core.ordered(), paneMeta, paneOutputAt, agents, attempts, stages, attention, now }) : []),
    [runId, orchestratorPaneId, core, paneMeta, paneOutputAt, agents, attempts, stages, attention, now]);
  const paneOf = useMemo(() => stepPanes(agentRows), [agentRows]);
  // The step the view follows: waiting on you, else failed, else running, else next queued (none once the plan is done).
  const focusId = useMemo(() => focusStep(stages, stepsWaitingOnYou(stages.map((stage) => stage.id), briefs, runId, agentRows)), [stages, briefs, runId, agentRows]);
  // The period key (or the graph's Current step button) brings the focus step back into view.
  const [jumpRequest, setJumpRequest] = useState(0);
  const workerRows = agentRows.filter((row) => row.role === 'worker' && row.paneId);
  const rowPanes = new Set(workerRows.map((row) => row.paneId));
  const paneTabs: TabItem[] = [
    ...workerRows.map((row) => ({ id: `pane:${row.paneId}` as const, dom: `pane-${row.paneId}`, label: row.title, title: `${row.title} · ${row.paneId}`, paneId: row.paneId!, state: row.state, needsYou: row.needsYou })),
    ...openPanes.filter((pane) => !rowPanes.has(pane.id)).map((pane) => ({
      id: `pane:${pane.id}` as const, dom: `pane-${pane.id}`, label: pane.title, title: `${pane.title} · ${pane.id}`, paneId: pane.id,
      state: (paneMeta[pane.id]?.lifecycle === 'sleeping' ? 'asleep' : 'idle') as AgentRowState,
    })),
  ];
  const orchestratorState: AgentRowState = orchestratorSleep ? 'asleep' : agentLive ? 'running' : 'idle';
  const tabs: TabItem[] = [
    { id: 'terminal', dom: 'terminal', label: 'Orchestrator', title: `Orchestrator · ${orchestratorCli}`, state: orchestratorState, needsYou: agentRows[0]?.role === 'orchestrator' ? agentRows[0].needsYou : false },
    ...paneTabs,
    { id: 'messages', dom: 'messages', label: 'Messages', count: messages.length },
    { id: 'terminals', dom: 'terminals', label: 'Terminals', count: openPanes.length },
  ];
  const paneTab = tab.startsWith('pane:') ? paneTabs.find((item) => item.id === tab) : undefined;
  const paneTabPane = paneTab ? allPanes.find((pane) => pane.id === paneTab.paneId) : undefined;
  // A pane tab whose pane left (closed, finished) falls back to the orchestrator.
  useEffect(() => {
    if (tab.startsWith('pane:') && !paneTab) setTab('terminal');
  }, [tab, paneTab]);
  // Outside Terminals the Board leaves the shown worker pane to this view (store.orchViewPaneId).
  const shownPaneId = paneTabPane?.id ?? null;
  useEffect(() => {
    usePool.setState({ orchViewPaneId: shownPaneId });
  }, [shownPaneId]);
  useEffect(() => () => usePool.setState({ orchViewPaneId: null }), []);
  const paneSleep = paneTabPane && paneMeta[paneTabPane.id]?.lifecycle === 'sleeping' ? paneMeta[paneTabPane.id]?.sleep : undefined;

  // The step the panel shows: the chosen one, else the first running step.
  const selectedStage = (chosenStage && stages.some((stage) => stage.id === chosenStage) ? chosenStage : null) ?? defaultStep(stages);
  const openBriefs = run ? planBriefsOf(briefs, runs, run.id).filter(isOpenForUser).length : 0;
  const checkCount = checksOfRun(checks ?? [], runId).length;
  const showPanel = useCallback(() => {
    if (narrow) setDrawerOpen(true);
    else if (collapsed) setCollapsed(false);
  }, [narrow, collapsed, setCollapsed]);
  const openPanelTab = (next: PanelTab) => { setPanelTab(next); showPanel(); };
  const openTerminal = (stageId: string | null) => {
    const paneId = stageId ? paneOf[stageId] : undefined;
    if (paneId) setTab(`pane:${paneId}`);
  };
  /** A graph node: its step goes to the Step tab and its worker's terminal opens. */
  const selectStep = (stageId: string, terminal: boolean) => {
    setChosenStage(stageId);
    setComposing(false);
    openPanelTab('step');
    if (terminal) openTerminal(stageId);
  };
  /** The step big: the step view with its worker's terminal (that pane's tab too, so it returns there), the Step tab under it (a Steps row keeps the list, so focus can go back to the row). */
  const openStep = (stageId: string, keepTab = false) => {
    setChosenStage(stageId);
    setComposing(false);
    if (!keepTab) setPanelTab('step');
    openTerminal(stageId);
    if (sheet.briefId) sheet.close();
    stepSheet.open(stageId);
  };
  /** Prev/Next in the step view (and H/L on the graph while it is open). */
  const showStep = (stageId: string) => {
    setChosenStage(stageId);
    openTerminal(stageId);
    stepSheet.show(stageId);
  };
  const openStepRef = useRef(openStep);
  openStepRef.current = openStep;
  const stepViewApi = useMemo<StepViewApi>(() => ({ open: (stageId) => openStepRef.current(stageId, true) }), []);
  // Opened from elsewhere (the sidebar's worker row, the Overview, a peek, a deep link): store.openStepView.
  const stepViewId = usePool((s) => s.stepViewId);
  useEffect(() => {
    if (!stepViewId) return;
    usePool.setState({ stepViewId: null });
    if (stages.some((stage) => stage.id === stepViewId)) openStepRef.current(stepViewId);
  }, [stepViewId, stages]);

  // Roving tab stop: arrows move between tabs and select them.
  const onTabKey = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    const at = tabs.findIndex((item) => item.id === tab);
    const step = e.key === 'ArrowRight' ? 1 : e.key === 'ArrowLeft' ? -1 : 0;
    if (!step) return;
    e.preventDefault();
    const next = tabs[(at + step + tabs.length) % tabs.length];
    setTab(next.id);
    e.currentTarget.querySelector<HTMLButtonElement>(`#orch-tab-${next.dom}`)?.focus();
  };
  const panelTabs: { id: PanelTab; label: string; count?: number }[] = [
    { id: 'step', label: 'Step' },
    { id: 'checks', label: 'Checks', count: checkCount || undefined },
    { id: 'briefs', label: 'Briefs', count: openBriefs || undefined },
  ];
  const onPanelTabKey = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    const at = panelTabs.findIndex((item) => item.id === panelTab);
    const step = e.key === 'ArrowRight' ? 1 : e.key === 'ArrowLeft' ? -1 : 0;
    if (!step) return;
    e.preventDefault();
    const next = panelTabs[(at + step + panelTabs.length) % panelTabs.length].id;
    setPanelTab(next);
    e.currentTarget.querySelector<HTMLButtonElement>(`#plan-tab-${next}`)?.focus();
  };

  // Single keys over the plan (outside text fields, terminals, cards and menus): H/L move the selected step, Enter opens its terminal, O the Overview, . scrolls to the current step.
  const onMainKey = (e: ReactKeyboardEvent<HTMLElement>) => {
    if (e.defaultPrevented || e.ctrlKey || e.metaKey || e.shiftKey) return;
    const target = e.target as HTMLElement;
    if (!(target instanceof HTMLElement) || target.closest(KEY_SCOPE_OUT)) return;
    // Alt+H / Alt+L move the selected step one place earlier or later (as dragging its node does).
    if (e.altKey) {
      if ((e.key !== 'h' && e.key !== 'l') || !selectedStage) return;
      const at = stages.findIndex((stage) => stage.id === selectedStage);
      const stage = stages[at];
      const slot = moveSlot(at, stages.length, e.key === 'l' ? 1 : -1);
      if (!stage || slot === null || !stepMovable(stage, usePool.getState().conn)) return;
      e.preventDefault();
      void usePool.getState().stageMove(selectedStage, slot);
      return;
    }
    if (e.key === 'h' || e.key === 'l') {
      const next = neighbourStep(stages, selectedStage, e.key === 'l' ? 1 : -1);
      if (!next) return;
      e.preventDefault();
      if (stepSheet.shown) showStep(next);
      else selectStep(next, false);
      mainRef.current?.querySelector<HTMLButtonElement>(`.gnode[data-step="${next.replace(/"/g, '\\"')}"]`)?.focus();
    } else if (e.key === 'Enter') {
      // A focused control keeps its own Enter (a node's click opens its terminal already).
      if (target.closest('button, a, summary, [role="tab"], [role="option"]')) return;
      if (selectedStage) { e.preventDefault(); openStep(selectedStage); }
    } else if (e.key === 'o') {
      e.preventDefault();
      usePool.getState().goHome();
    } else if (e.key === '.' && focusId) {
      e.preventDefault();
      setJumpRequest((n) => n + 1);
    }
  };

  // Drag the panel's left edge: moving left widens it. Persist once, on release.
  const onResizeStart = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    const startX = e.clientX;
    const startWidth = panelRef.current?.getBoundingClientRect().width || width;
    let latest = width;
    setResizing(true);
    const move = (ev: PointerEvent | MouseEvent) => {
      latest = clampWidth(startWidth + startX - ev.clientX);
      setWidth(latest, false);
    };
    const up = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      window.removeEventListener('pointercancel', up);
      setResizing(false);
      setWidth(latest);
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
    window.addEventListener('pointercancel', up);
  };
  const onResizeKey = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    const next = e.key === 'ArrowLeft' ? width + 20
      : e.key === 'ArrowRight' ? width - 20
      : e.key === 'Home' ? PLAN_PANEL_MIN
      : e.key === 'End' ? PLAN_PANEL_MAX
      : null;
    if (next === null) return;
    e.preventDefault();
    setWidth(next);
  };
  const hidePlan = () => {
    // Settings sit over the plan panel, so they go with it.
    if (panelOpen) setSettingsOpen(false);
    if (narrow) setDrawerOpen(false);
    else setCollapsed(true);
  };
  const onPanelKey = (e: ReactKeyboardEvent<HTMLElement>) => {
    if (narrow && e.key === 'Escape' && !e.defaultPrevented && !panelOpen) {
      e.preventDefault();
      setDrawerOpen(false);
      document.querySelector<HTMLButtonElement>('.orch-plan-toggle')?.focus();
    }
  };

  const planProgress = total ? `${done} of ${total} steps` : 'No approved steps yet';
  // The plan's controls: in the top bar (its slot) while the Plan view shows, else in the title row.
  const actionsInBar = !!barSlot && view === 'orch';
  const planActions = run ? <>
    <PlanNotesIndicator run={run} onOpen={() => setSettingsOpen(true)} />
    <PauseControl runId={run.id} title={run.title} />
    <button type="button" className="ib orch-settings-gear" aria-label="Plan settings" title="Plan settings" aria-haspopup="dialog" aria-expanded={panelOpen} onClick={() => setSettingsOpen(!panelOpen)}><Icon name="gear" /></button>
    <ForkPlanButton run={run} className="ib orch-fork" />
    <LandButton runId={run.id} title={run.title} preview={landPreview} />
  </> : null;
  const rootClass = 'orch orch-split'
    + (panelOpen ? ' has-panel' : '')
    + (narrow ? ' plan-narrow' : '')
    + (showPlan ? ' plan-shown' : ' plan-hidden')
    + (resizing ? ' plan-resizing' : '');

  return (
    <main ref={mainRef} className={rootClass} aria-label="Orchestration workspace" onKeyDown={onMainKey}>
      <header className="orch-head plan-head">
        <div className="orch-title-row">
          {run ? <PlanTitle key={run.id} run={run} /> : <h2>No plan selected</h2>}
          <span className="grow" />
          {!actionsInBar && planActions}
        </div>
        {barSlot && actionsInBar && planActions && createPortal(planActions, barSlot)}
        {/* One quiet line of `label value` text, no boxes: status, steps, briefs, then the sliders, branch and knowledge. */}
        <div className="orch-meta">
          <span className="orch-status" data-status={run ? plan.status : undefined}>{run && <StatusMark kind={planMarkKind(plan.status)} label={statusLabel} progress={plan.status === 'running' && total ? done / total : undefined} />}{statusLabel}</span>
          {total > 0
            ? <span className="orch-prog" role="progressbar" aria-label="Plan progress" aria-valuemin={0} aria-valuemax={100} aria-valuenow={pct} title={`${planProgress} done${running ? `, ${running} running` : ''}`}>
              <span className="orch-ring" aria-hidden="true" style={{ '--v': total ? done / total : 0 } as CSSProperties} />
              <span className="orch-plan-progress"><b>{done}</b> of {total} steps</span>
            </span>
            : <span className="orch-plan-progress">{planProgress}</span>}
          {needsApproval > 0 && <span className="orch-need"><i className="orch-dot need" aria-hidden="true" /><b className="n-need">{needsApproval}</b> needs approval</span>}
          {run && openBriefs > 0 && (
            <button type="button" className="orch-briefs" title="Open briefs of this plan: show them" aria-pressed={showPlan && panelTab === 'briefs'} onClick={() => openPanelTab('briefs')}>
              <i className="orch-dot need" aria-hidden="true" /><b className="n-need">{openBriefs}</b> {openBriefs === 1 ? 'brief' : 'briefs'}
            </button>
          )}
          {run && <span className="orch-sep" aria-hidden="true" />}
          {run && <PlanSliders key={run.id} run={run} extra={
            // What the sliders do not cover (agent CLI, workers, finished workers): its own indicator, the rest in its title.
            <button type="button" className="pd-chip orch-settings-summary" title={`${summary}. Click to change plan settings`} aria-label={`Plan settings: ${summary}`} aria-haspopup="dialog" aria-expanded={panelOpen} onClick={() => setSettingsOpen(true)}>
              <span>Agents</span><b>{summaryParts[0]}</b>
            </button>
          } />}
          {run && <PlanAccountChip runId={run.id} onOpen={() => setSettingsOpen(true)} />}
          {run && <PlanBranchLine runId={run.id} preview={landPreview} />}
          {run && <KnowledgeReviewChip runId={run.id} shown={reviewShown} onToggle={() => setReviewShownFor(reviewShown ? null : run.id)} />}
          {run && <ForkedFrom run={run} />}
        </div>
        {run && <PlanFamilyLine run={run} />}
        {run && reviewShown && <KnowledgeReviewSummary runId={run.id} />}
        {run && <PauseError runId={run.id} source={['plan', 'palette']} />}
        {run && settingsError && !panelOpen && <p className="orch-settings-line"><small className="settings-error" role="alert">Plan settings were not applied: {settingsError}</small></p>}
      </header>
      {run && (
        <PlanGraphArea
          selectedId={selectedStage}
          paneOf={paneOf}
          focusId={focusId}
          onSelect={(stageId) => openStep(stageId)}
          onPick={(stageId) => openStep(stageId)}
          jumpRequest={jumpRequest}
          onAdd={() => { setComposing(true); openPanelTab('step'); }}
        />
      )}
      <div className="orch-lower">
      {/* The step view covers the terminals and the plan panel: they leave the tab order (and take no focus) while it is open. */}
      <section className="orch-agent" aria-label="Plan terminals" inert={stepSheet.shown ? true : undefined}>
        <header className="orch-agent-heading">
          <div className="orch-tabs" role="tablist" aria-label="Plan terminals" onKeyDown={onTabKey}>
            {tabs.map((item) => (
              <button
                key={item.id}
                id={`orch-tab-${item.dom}`}
                type="button"
                role="tab"
                aria-selected={tab === item.id}
                aria-controls={`orch-panel-${item.paneId ? 'pane' : item.dom}`}
                tabIndex={tab === item.id ? 0 : -1}
                className={(tab === item.id ? 'on' : '') + (item.paneId ? ' pane-tab' : '')}
                title={item.title}
                data-pane={item.paneId ?? (item.id === 'terminal' ? orchestratorPane?.id : undefined)}
                data-state={item.needsYou ? 'needs' : item.state}
                onClick={() => setTab(item.id)}
              >
                <TabDot state={item.state} needsYou={item.needsYou} />
                <span className="orch-tab-label">{item.label}</span>
                {item.count !== undefined && <span className="orch-count">{item.count}</span>}
              </button>
            ))}
          </div>
          <span className={'orch-agent-state' + (agentLive ? ' live' : '') + (orchestratorSleep ? ' sleeping' : '')} title={orchestratorSleep ? 'The orchestrator sleeps: its process is stopped, its conversation kept' : stages.length ? `Coordinating ${stages.length} step${stages.length === 1 ? '' : 's'}` : 'Ask it to draft a plan for this workspace'}><StatusMark kind={agentLive ? 'running' : orchestratorSleep ? 'asleep' : 'queued'} label={agentState} />{agentState}</span>
          {agentLive && orchestratorPane && <SleepButton paneId={orchestratorPane.id} title="the orchestrator" className="btn sm ghost" />}
          {narrow && (
            <button type="button" className="orch-plan-toggle" aria-controls="plan-panel" aria-expanded={drawerOpen} onClick={() => { focusDrawer.current = !drawerOpen; setDrawerOpen(!drawerOpen); }}>
              Plan{total > 0 && <span className="orch-count">{done}/{total}</span>}
              {needsApproval > 0 && <i className="orch-plan-toggle-need" aria-label={`${needsApproval} needs approval`} />}
            </button>
          )}
        </header>
        {run && <EscalatedBriefs runId={run.id} panelShown={showPlan} />}
        <div className="orch-agent-body">
          {/* Always the slot outside Terminals: the other tabs cover it, and the plan panel is a sibling, so the PTY only ever refits. The xterm itself moves to the Board tile and back without a reset. */}
          <div
            id="orch-panel-terminal"
            role="tabpanel"
            aria-labelledby="orch-tab-terminal"
            className="orch-agent-terminal"
            aria-hidden={tab !== 'terminal' || undefined}
            inert={tab !== 'terminal' || undefined}
          >
            {orchestratorPane
              ? <ErrorBoundary key={orchestratorPane.id} name={orchestratorPane.title} compact>
                {orchestratorSleep
                  ? <SleepingPane paneId={orchestratorPane.id} title={orchestratorPane.title} sleep={orchestratorSleep} orchestrator />
                  : (view !== 'work' && <LazyPaneView id={orchestratorPane.id} title={orchestratorPane.title} />)}
              </ErrorBoundary>
              : <div className="orch-agent-terminal-empty">
                <b>{orchestratorSpawnPending ? 'Starting the orchestrator…' : 'Orchestrator unavailable'}</b>
                <span>{orchestratorSpawnError ?? (orchestratorSpawnPending ? `A ${orchestratorCli} session is launching for this plan.` : conn === 'live' ? 'No orchestrator session is attached to this plan.' : 'Connect to the Sambl daemon to talk to the orchestrator.')}</span>
                {orchestratorSpawnError && <button type="button" className="btn sm" onClick={() => usePool.getState().ensureOrchestrator()}>Start a new orchestrator</button>}
              </div>}
          </div>
          {paneTab && paneTabPane && (
            // A worker's terminal: the same pane the Board shows in Terminals, moved here while its tab is open.
            <div id="orch-panel-pane" role="tabpanel" aria-labelledby={`orch-tab-${paneTab.dom}`} className="orch-agent-terminal orch-worker-terminal" data-pane={paneTabPane.id}>
              <ErrorBoundary key={paneTabPane.id} name={paneTabPane.title} compact>
                {paneSleep
                  ? <SleepingPane paneId={paneTabPane.id} title={paneTabPane.title} sleep={paneSleep} />
                  : (view !== 'work' && <LazyPaneView id={paneTabPane.id} title={paneTabPane.title} />)}
              </ErrorBoundary>
            </div>
          )}
          {tab === 'messages' && (
            <div id="orch-panel-messages" role="tabpanel" aria-labelledby="orch-tab-messages" className="orch-panel orch-inbox" tabIndex={0}>
              {!messages.length && <div className="orch-empty"><b>No messages yet</b><p>Questions, handoffs, and completions from workers land here.</p></div>}
              {messages.slice(-messageLimit).reverse().map((message) => (
                <article key={message.id} className="orch-message">
                  <header>
                    <b>{message.subject || message.message_type}</b><span className="orch-message-route">{message.from} → {message.to}</span>
                    {message.undeliverable && <span className="orch-message-undeliverable">Undeliverable: {message.undeliverable}</span>}
                    <RoutedNote message={message} className="orch-message-routed" />
                  </header>
                  <p>{message.body}</p>
                </article>
              ))}
              {messages.length > messageLimit && (
                <button type="button" className="btn sm orch-older" onClick={() => setMessageLimit((limit) => limit + MESSAGE_PAGE)}>
                  Show {Math.min(MESSAGE_PAGE, messages.length - messageLimit)} older {messages.length - messageLimit === 1 ? 'message' : 'messages'}
                </button>
              )}
              {messages.length <= messageLimit && olderMessages > 0 && (
                <button type="button" className="btn sm orch-older" onClick={() => usePool.getState().loadFullHistory()}>
                  Show {olderMessages} older {olderMessages === 1 ? 'message' : 'messages'}
                </button>
              )}
            </div>
          )}
          {tab === 'terminals' && (
            <div id="orch-panel-terminals" role="tabpanel" aria-labelledby="orch-tab-terminals" className="orch-panel orch-sessions" tabIndex={0}>
              {!openPanes.length && <div className="orch-empty"><b>No other terminals</b><p>Worker and shell sessions for this plan show up here.</p></div>}
              {openPanes.map((pane) => {
                const meta = paneMeta[pane.id];
                const live = meta?.lifecycle === 'live';
                const asleep = meta?.lifecycle === 'sleeping';
                return <button key={pane.id} className="orch-session" onClick={() => usePool.getState().openPane(pane.id)}>
                  <span className="orch-session-head">
                    <StatusMark kind={live ? 'running' : asleep ? 'asleep' : 'queued'} label={live ? 'Live' : asleep ? 'Sleeping' : 'Idle'} />
                    <b>{pane.title}</b>
                    <small>{asleep ? 'sleeping' : meta?.activityTitle ?? meta?.kind ?? 'terminal'}</small>
                    <AccountChip accountId={paneAccountId(meta)} />
                    {meta?.trustAccepted && <TrustedChip trust={meta.trustAccepted} />}
                    <span className="orch-open" aria-hidden="true">Open</span>
                  </span>
                  <pre aria-label={`${pane.title} terminal output`}>{asleep ? meta?.sleep?.screen || 'Sleeping' : handles[pane.id]?.readVisible() || 'Waiting for terminal output'}</pre>
                </button>;
              })}
            </div>
          )}
        </div>
      </section>
      {narrow && drawerOpen && <div className="plan-scrim" aria-hidden="true" onClick={() => setDrawerOpen(false)} />}
      {showPlan ? (
        <aside
          ref={panelRef}
          id="plan-panel"
          className={'plan-panel' + (narrow ? ' is-drawer' : '')}
          style={narrow ? undefined : { width }}
          aria-label="Plan"
          inert={stepSheet.shown ? true : undefined}
          onKeyDown={onPanelKey}
        >
          {!narrow && (
            <div
              className="plan-resize"
              role="separator"
              aria-orientation="vertical"
              aria-label="Resize plan panel"
              aria-controls="plan-panel"
              aria-valuemin={PLAN_PANEL_MIN}
              aria-valuemax={PLAN_PANEL_MAX}
              aria-valuenow={width}
              tabIndex={0}
              title="Drag to resize · double-click to reset"
              onPointerDown={onResizeStart}
              onKeyDown={onResizeKey}
              onDoubleClick={() => setWidth(PLAN_PANEL_DEFAULT)}
            />
          )}
          <div className="plan-panel-head">
            <div className="plan-tabs" role="tablist" aria-label="Plan panel" onKeyDown={onPanelTabKey}>
              {panelTabs.map((item) => (
                <button
                  key={item.id}
                  id={`plan-tab-${item.id}`}
                  type="button"
                  role="tab"
                  aria-selected={panelTab === item.id}
                  aria-controls="plan-panel-body"
                  tabIndex={panelTab === item.id ? 0 : -1}
                  className={panelTab === item.id ? 'on' : undefined}
                  data-needs={item.id === 'briefs' && openBriefs > 0 ? 'true' : undefined}
                  onClick={() => setPanelTab(item.id)}
                >
                  {item.label}{item.count !== undefined && <span className="orch-count">{item.count}</span>}
                </button>
              ))}
            </div>
            <button type="button" className="ib plan-collapse" aria-label={narrow ? 'Close plan' : 'Collapse plan panel'} title={narrow ? 'Close plan (Esc)' : 'Collapse plan panel'} aria-controls="plan-panel" aria-expanded={true} onClick={hidePlan}>
              {narrow ? <Icon name="close" /> : <Chevron dir="right" />}
            </button>
          </div>
          {run && <PausedNotice runId={run.id} />}
          {/* The one vertical scroller of the panel: the plan-level callout scrolls with the tab's content, so a tall brief never squeezes it. */}
          <BriefSheetContext.Provider value={sheet.api}>
          <StepViewContext.Provider value={stepViewApi}>
          <div id="plan-panel-body" className="plan-panel-scroll" role="tabpanel" aria-labelledby={`plan-tab-${panelTab}`} data-tab={panelTab} onFocus={revealFocusedCard}>
            {run && <PlanNeedsCallout runId={run.id} />}
            {panelTab === 'step' && (composing
              ? <StepComposer id="pipeline-composer" onClose={() => setComposing(false)} hint="Adds at the end. To insert at a position, drag a kind onto a step in the graph. Esc closes." />
              : <StepPanel
                stageId={selectedStage}
                paneId={selectedStage ? paneOf[selectedStage] ?? null : null}
                onOpenStep={() => { if (selectedStage) openStep(selectedStage); }}
                onOpenTerminal={() => openTerminal(selectedStage)}
                onOpenChecks={() => setPanelTab('checks')}
              />)}
            {panelTab === 'checks' && run && (checkCount ? <PlanChecks runId={run.id} /> : <div className="orch-empty"><b>No checks yet</b><p>Checks of this plan's steps and its final verification land here.</p></div>)}
            {panelTab === 'briefs' && run && <PlanBriefs runId={run.id} />}
          </div>
          </StepViewContext.Provider>
          </BriefSheetContext.Provider>
          {panelOpen && <PlanSettingsPanel key={run.id} run={run} onClose={() => setSettingsOpen(false)} />}
        </aside>
      ) : !narrow && (
        <div className="plan-rail">
          <button type="button" className="plan-rail-button" aria-label="Expand plan panel" aria-controls="plan-panel" aria-expanded={false} title={`Show plan · ${statusLabel} · ${planProgress}${railBranch ? `
${railBranch.title}` : ''}`} onClick={() => setCollapsed(false)}>
            <Chevron dir="left" />
            {run && <span className="orch-status" data-status={plan.status}><StatusMark kind={planMarkKind(plan.status)} label={statusLabel} /></span>}
            <span className="plan-rail-label">Plan{total > 0 ? ` · ${done}/${total}` : ''}</span>
            {needsApproval > 0 && <span className="plan-rail-need">{needsApproval}</span>}
            {railBranch?.text && <span className="plan-rail-branch">{railBranch.text}</span>}
          </button>
        </div>
      )}
      {run && stepSheet.shown && (
        <StepView runId={run.id} stageId={stepSheet.shown} paneId={paneOf[stepSheet.shown] ?? null} onMove={showStep} onClose={stepSheet.close}
          style={{ right: 0 }} />
      )}
      {run && sheet.briefId && (
        <PlanBriefSheet runId={run.id} briefId={sheet.briefId} onSelect={sheet.setBriefId} onClose={sheet.close}
          style={{ right: narrow ? 0 : showPlan ? width : 40 }} />
      )}
      </div>
      <LandDialog />
    </main>
  );
}
