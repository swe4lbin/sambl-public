import { useEffect, useMemo, useState } from 'react';
import { UsageMeter } from './UsageMeter';
import { OwnerChip, SidebarRoles } from './RolesGroup';
import { paneActivityState, useGroupStatus, usePlanStatus, usePool } from './store';
import { BOOK_PATH, GEAR_PATH, PAUSE_PATH, RESUME_PATH, connStatus } from './icons';
import { pendingCount } from './knowledge-model';
import { PauseError } from './PauseControl';
import { isMod } from './pool-core';
import { WORKSPACE_NAME_MAX, byActivity, cyclePlanId, effectivelyArchived, groupRunsByWorkspace, planTree, workspaceKey, workspaceLabel, type RunSummary } from './runs-model';
import { PLAN_STATUS_LABEL, groupBreakdown, needsYouCount, needsYouLabel, stagesForRun, waitLabel, waitReason, type PlanStatus } from './plan-status';
import { openSessions, sessionAgentLabel, sessionBranchLabel, sessionLive, sessionModeLabel, startingSessionStep, startingSessionTitle, type SessionSummary, type StartingSession } from './sessions-model';
import { changedFilesLabel, useSessionPreview } from './SessionView';
import { WAITING, isWaitingQuestion } from './attention-model';
import { OverviewButton } from './OverviewButton';
import { needCountFor, updateCountFor, updatesLabel } from './NeedsDrawer';
import { CreatePlanDialog, type CreatePlanTarget } from './CreatePlanDialog';
import { planActivity, workspaceOpen } from './overview-tree';
import { ForkPlanButton, ForkedFrom } from './ForkPlanDialog';
import { Spinner } from './Busy';
import { AGENT_MARK, SessionMark, StatusMark, planMarkKind } from './StatusMark';
import { runKey } from './inflight';
import { useNow } from './use-now';
import { AGENT_STATE_LABEL, planAgentRows, shortElapsed, type AgentRow } from './sidebar-model';
import './sidebar.css';
import { Brand } from './Logo';
import { KeepError, KeepToggle, PinMark, planRowTitle } from './PlanContact';

/** initials for a workspace/run row, e.g. "WF Migration · retry" → "WF" */
export function initials(title: string): string {
  const words = title.replace(/·.*$/, '').trim().split(/\s+/).filter(Boolean);
  return ((words[0]?.[0] ?? '') + (words[1]?.[0] ?? '')).toUpperCase() || '•';
}

type SideIconName = 'search' | 'plus' | 'brief' | 'settings' | 'gear' | 'archive' | 'unarchive' | 'home' | 'pause' | 'resume' | 'clock' | 'subplan' | 'pencil' | 'book';

const SIDE_ICON_PATHS: Record<SideIconName, string> = {
  search: 'm20 20-4.2-4.2M10.8 18a7.2 7.2 0 1 1 0-14.4 7.2 7.2 0 0 1 0 14.4Z',
  plus: 'M12 5v14M5 12h14',
  brief: 'M7 5h10M7 9h10M7 13h7M7 17h5',
  settings: 'M4 7h9M17 7h3M4 17h3M11 17h9M15 5v4M9 15v4',
  gear: GEAR_PATH,
  archive: 'M4 5h16v4H4zM5.5 9v9.5h13V9M10 13h4',
  unarchive: 'M5.5 11v7.5h13V11M12 15V4.5M8.5 8 12 4.5 15.5 8',
  home: 'M4.5 10.5 12 4.5l7.5 6M6.5 9v10h11V9M10 19v-5h4v5',
  pause: PAUSE_PATH,
  resume: RESUME_PATH,
  clock: 'M12 7.5V12l3 2M12 20a8 8 0 1 1 0-16 8 8 0 0 1 0 16Z',
  subplan: 'M6 4v10a3 3 0 0 0 3 3h5M17 14v6M14 17h6',
  pencil: 'M4.5 19.5h4l10-10-4-4-10 10v4ZM13 7l4 4',
  book: BOOK_PATH,
};

function SideIcon({ name }: { name: SideIconName }) {
  return (
    <svg className="icon" viewBox="0 0 24 24" aria-hidden="true">
      <path d={SIDE_ICON_PATHS[name]} fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

const MAX_SEGMENTS = 8;
const OFFLINE_HINT = 'Connect to the daemon to create or archive plans';
const MAC = typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(navigator.platform);

/**
 * A plan's status mark (StatusMark): paused bars while the plan is paused,
 * the dashed ring while it waits for a sibling plan, else its status. A
 * paused plan that needs the user (failed, blocked, steps to approve) keeps
 * that amber or red mark. `progress` (0..1) draws a running plan's arc.
 * `k` is the morph key.
 */
export function PlanGlyph({ run, status, waitTitle, k, progress }: { run: RunSummary; status: PlanStatus; waitTitle: string | null; k: string; progress?: number }) {
  const statusTitle = run.paused && status !== 'paused' ? `${PLAN_STATUS_LABEL.paused} · ${PLAN_STATUS_LABEL[status]}` : PLAN_STATUS_LABEL[status];
  const needsUser = status === 'failed' || status === 'blocked' || status === 'needs-approval';
  if (run.paused && !needsUser) return <StatusMark kind="paused" className="plan-mark" label={statusTitle} data-status="paused" data-m={`${k}|dot`} />;
  if (waitTitle && !needsUser) return <StatusMark kind="waiting" className="plan-mark" label={waitTitle} data-status="waiting" data-m={`${k}|dot`} />;
  return <StatusMark kind={planMarkKind(status)} className="plan-mark" label={statusTitle} progress={status === 'running' ? progress : undefined} data-status={status} data-m={`${k}|dot`} />;
}

/** "9/10" in tabular mono, the slash dimmed (its text stays "9/10"). */
export function PlanCount({ done, total, k }: { done: number; total: number; k?: string }) {
  return <span className="plan-count prog-n" data-m={k && `${k}|count`}>{done}<i>/</i>{total}</span>;
}

/**
 * A segmented mini bar of done/total in thin grey fills: the running steps
 * right after the done ones, then failed steps (its only colour) in muted
 * red. Long plans compress into MAX_SEGMENTS; running and failed steps keep
 * at least one segment while there is room.
 */
export function PlanSegments({ done, total, running = 0, failed = 0, k }: { done: number; total: number; running?: number; failed?: number; k?: string }) {
  const segments = total ? Math.min(total, MAX_SEGMENTS) : 1;
  const upTo = (steps: number) => (total ? Math.round((steps / total) * segments) : 0);
  // Each kind ends where its steps end, a little later when it would get no segment.
  const end = (before: number, n: number, steps: number) => Math.min(segments, n ? Math.max(before + 1, upTo(steps)) : before);
  const filled = upTo(done);
  const runEnd = end(filled, running, done + running);
  const badEnd = end(runEnd, failed, done + running + failed);
  return (
    <span className="plan-segs" aria-hidden="true" data-m={k && `${k}|bar`}>
      {Array.from({ length: segments }, (_, i) => <i key={i} className={i < filled ? 'on' : i < runEnd ? 'run' : i < badEnd ? 'bad' : ''} />)}
    </span>
  );
}

/**
 * Status glyph, title, and a segmented mini bar + done/total. A parent shows
 * its group: its own steps plus those of its subplans that are not archived.
 */
function PlanItemBody({ run }: { run: RunSummary }) {
  const own = usePlanStatus(run.id);
  const group = useGroupStatus(run.id);
  const runs = usePool((s) => s.runs);
  const { status, done, total, running, failed } = group ?? own;
  const k = `plan:${run.id}`;
  const waiting = !group && status === 'waiting' ? waitLabel(run, runs) : null;
  const waitTitle = waiting ? `${waiting}. ${waitReason(run, runs) ?? ''}`.trim() : null;
  const progressTitle = `${PLAN_STATUS_LABEL[status]} · ${total ? `${done} of ${total} steps done${running ? `, ${running} running` : ''}` : 'No approved steps yet'}`;
  return <>
    <PlanGlyph run={run} status={status} waitTitle={waitTitle} k={k} progress={total ? done / total : 0} />
    <span className="t" data-m={`${k}|title`}>{run.title}</span>
    {run.kept && <PinMark />}
    <OwnerChip run={run} />
    <span className="plan-progress" title={group ? `${progressTitle} · ${groupBreakdown(group)}` : progressTitle}>
      <PlanSegments done={done} total={total} running={running} failed={failed} k={k} />
      <PlanCount done={done} total={total} k={k} />
    </span>
  </>;
}

/** The needs-you count in amber, after the small amber need mark (.badge.need). */
function NeedMark({ n, k }: { n: number; k: string }) {
  return <span className="badge need nb" title={needsYouLabel(n)} data-m={`${k}|badge`}>{n}</span>;
}

/** An agent row's state mark: the turning arc while it works or starts, else its quiet mark (amber while stalled). */
function AgentMark({ state }: { state: AgentRow['state'] }) {
  return <StatusMark kind={AGENT_MARK[state]} className="agent-mark" label={AGENT_STATE_LABEL[state]} data-state={state} />;
}

/**
 * The open plan's agents under its row: the orchestrator, then its workers,
 * each with its state from the snapshot. Every row names its pane in
 * `data-pane` (the hook for the Terminal peek); a click opens it.
 */
function PlanAgentRows({ runId }: { runId: string }) {
  const now = useNow(5_000);
  const orchestratorPaneId = usePool((s) => s.orchestratorPaneId);
  const core = usePool((s) => s.core);
  const paneMeta = usePool((s) => s.paneMeta);
  // Output ticks arrive often: re-render only when one of this plan's panes starts or stops working.
  const working = usePool((s) => core.ordered()
    .filter((pane) => pane.runId === runId && paneActivityState(s.paneMeta[pane.id], s.paneOutputAt[pane.id], now) === 'Working')
    .map((pane) => pane.id).join(' '));
  const agents = usePool((s) => s.agents);
  const attempts = usePool((s) => s.attempts);
  const stages = usePool((s) => s.stages);
  const attention = usePool((s) => s.attention);
  // The pane core is mutated in place (its identity stays), so the rows are derived on every render.
  const paneOutputAt = Object.fromEntries(working.split(' ').filter(Boolean).map((paneId) => [paneId, now]));
  const rows = planAgentRows({ runId, orchestratorPaneId, panes: core.ordered(), paneMeta, paneOutputAt, agents, attempts, stages, attention, now });
  if (!rows.length) return null;
  const open = (row: AgentRow) => {
    const state = usePool.getState();
    if (row.role === 'orchestrator') {
      state.selectRun(runId, 'orch');
      if (row.paneId) state.focusPane(row.paneId);
    } else if (row.stageId) state.openStepView(runId, row.stageId);
    else if (row.paneId) state.openPane(row.paneId);
  };
  return (
    <div className="agent-rows" role="group" aria-label="Agents on this plan">
      {rows.map((row) => {
        const label = AGENT_STATE_LABEL[row.state];
        return (
          <button
            key={row.key}
            type="button"
            className="agent-row lrow sm"
            data-peek=""
            data-run={runId}
            data-pane={row.paneId ?? undefined}
            data-stage={row.stageId ?? undefined}
            data-role={row.role}
            data-state={row.state}
            title={`${row.title} · ${label}${row.needsYou ? ' · waits for your answer' : ''}`}
            onClick={() => open(row)}
          >
            <AgentMark state={row.state} />
            <span className="t">{row.title}</span>
            {row.needsYou && <StatusMark kind="need" className="agent-need" label="Waits for your answer" />}
            {row.state === 'asleep' || row.state === 'stalled' || row.state === 'stopped'
              ? <span className="meta agent-state">{row.state}</span>
              : row.startedAt !== undefined && <span className="meta">{shortElapsed(now - row.startedAt)}</span>}
          </button>
        );
      })}
    </div>
  );
}

/** An agent finished its turn without a question: shown, never counted. */
export function RepliedDot() {
  return <span className="badge replied" title="An agent replied and waits for you">replied</span>;
}

/** "Claude Code · worktree · sambl/session-7 · 3 files changed": a session's agent, mode, branch and changes. */
export function sessionMeta(session: SessionSummary, files: string | null): string {
  return [sessionAgentLabel(session), sessionModeLabel(session.mode), sessionBranchLabel(session), files].filter(Boolean).join(' · ');
}

/**
 * One session: its live/idle mark, title, and agent · mode · branch · changed
 * files. Selecting it opens the Session view with its panes.
 */
function SessionRow({ session, selected }: { session: SessionSummary; selected: boolean }) {
  const live = usePool((s) => sessionLive(session.id, s.agents));
  // Sleeping panes keep their conversation but are not live.
  const sleeping = usePool((s) => !live && s.core.ordered().some((pane) => pane.runId === session.id && s.paneMeta[pane.id]?.lifecycle === 'sleeping'));
  const preview = useSessionPreview(session);
  const files = changedFilesLabel(session, preview);
  const state = live ? 'live' : sleeping ? 'sleeping' : 'idle';
  // Its agents waiting for a reply: a question counts, a plain reply shows quietly.
  const questions = usePool((s) => s.attention.filter((item) => item.runId === session.id && isWaitingQuestion(item)).length);
  const replied = usePool((s) => s.attention.some((item) => item.runId === session.id && item.kind === WAITING && item.waiting === 'replied'));
  const meta = sessionMeta(session, files);
  const k = `sess:${session.id}`;
  return (
    <div className="ws-row plan-row session-row" data-session={session.id}>
      <button
        className={'plan-item session-item' + (selected ? ' on' : '')}
        aria-current={selected ? 'true' : undefined}
        title={`${session.title}
${meta}
${session.cwd}`}
        data-mbg={k}
        onClick={() => usePool.getState().selectSession(session.id)}
      >
        <SessionMark state={state} k={k} />
        <span className="session-copy">
          <span className="t" data-m={`${k}|title`}>{session.title}</span>
          {/* One 28 px line; the selected session also shows its agent, mode, branch and changes. */}
          <span className="session-meta" data-m={`${k}|meta`}>{meta}</span>
        </span>
        <span className="session-state" data-state={state}>{state}</span>
        {questions > 0 ? <NeedMark n={questions} k={k} />
          : replied && <RepliedDot />}
      </button>
    </div>
  );
}

/** A New session the daemon is still creating: shown the moment it is asked for, replaced by its row once created. */
function StartingSessionRow({ starting, selected }: { starting: StartingSession; selected: boolean }) {
  const workspaceName = usePool((s) => s.workspaceNames[workspaceKey(starting.root, starting.root)]);
  const meta = [sessionModeLabel(starting.mode), workspaceLabel(starting.root, starting.root, workspaceName)].join(' · ');
  return (
    <div className="ws-row plan-row session-row" data-starting="">
      <button
        className={'plan-item session-item' + (selected ? ' on' : '')}
        aria-current={selected ? 'true' : undefined}
        aria-busy="true"
        title={`${startingSessionStep(starting)}\n${starting.root}`}
        onClick={() => usePool.setState((s) => ({ view: 'session', sessionId: null, maximizedId: null, selectionRevision: s.selectionRevision + 1 }))}
      >
        <SessionMark state="starting" />
        <span className="session-copy">
          <span className="t">{startingSessionTitle(starting)}</span>
          <span className="session-meta">{meta}</span>
        </span>
        <span className="session-state" data-state="starting">starting</span>
      </button>
    </div>
  );
}

/**
 * Mod+Alt+ArrowUp/ArrowDown cycles active plans in sidebar order. Captured on
 * window so a focused xterm never also receives the combo; every other key
 * reaches the terminal untouched. Ignored while typing in form fields.
 */
function usePlanCycleShortcut() {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!isMod(e) || !e.altKey || e.shiftKey || (e.key !== 'ArrowUp' && e.key !== 'ArrowDown')) return;
      const target = e.target instanceof HTMLElement ? e.target : null;
      const inTerminal = !!target?.closest('.xterm');
      if (!inTerminal && target && (['INPUT', 'TEXTAREA', 'SELECT'].includes(target.tagName) || target.isContentEditable)) return;
      e.preventDefault();
      e.stopPropagation();
      const { runs, runId, view, selectRun, messages, attempts, briefs } = usePool.getState();
      // In the order the sidebar shows them.
      const next = cyclePlanId(runs, runId, e.key === 'ArrowDown' ? 1 : -1, (id) => planActivity(id, messages, attempts, briefs));
      if (next) selectRun(next, view);
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, []);
}

/**
 * Sidebar: brand, the Overview button, omni (Mod+K), Workspace → Plan
 * navigator, footer with connection, Briefs (the needs-you drawer) and
 * Settings. The Overview is this navigator widened; both share which
 * workspaces are expanded (store `openGroups`).
 */
export function Sidebar({ inert = false }: { inert?: boolean } = {}) {
  const runs = usePool((s) => s.runs);
  const core = usePool((s) => s.core);
  const agents = usePool((s) => s.agents);
  const runId = usePool((s) => s.runId);
  const view = usePool((s) => s.view);
  const homeOpen = view === 'home';
  const conn = usePool((s) => s.conn);
  const connReason = usePool((s) => s.connReason);
  const needsOpen = usePool((s) => s.needsOpen);
  // The footer's Briefs badge counts what the pill counts (needsYouItems across plans and sessions).
  const briefCount = usePool(needCountFor);
  // Updates (replies, FYIs) get a neutral number only while nothing needs the user.
  const updateCount = usePool(updateCountFor);
  const workspaceError = usePool((s) => s.workspaceError);
  const workspaceRenameErrors = usePool((s) => s.workspaceRenameErrors);
  const knowledgeProposals = usePool((s) => s.knowledgeProposals);
  const archiveError = usePool((s) => s.archivePlanError);
  const archivingPlanIds = usePool((s) => s.archivingPlanIds);
  const allSessions = usePool((s) => s.sessions);
  const sessions = useMemo(() => openSessions(allSessions), [allSessions]);
  const sessionId = usePool((s) => s.sessionId);
  const sessionCreateError = usePool((s) => s.sessionCreateError);
  const sessionStarting = usePool((s) => s.sessionStarting);
  const pausePending = usePool((s) => s.pausePending);
  const inflight = usePool((s) => s.inflight);
  // "Needs you" per plan, counted as on Home: attention, open questions, proposed, blocked and failed steps.
  const attention = usePool((s) => s.attention);
  const stages = usePool((s) => s.stages);
  const runStages = usePool((s) => s.runStages);
  const messages = usePool((s) => s.messages);
  const attempts = usePool((s) => s.attempts);
  const briefs = usePool((s) => s.briefs);
  // Counted once per plan per change to what they read, not on every render.
  const needFor = useMemo(() => {
    const counts = new Map<string, number>();
    return (id: string) => {
      let count = counts.get(id);
      if (count === undefined) {
        count = needsYouCount(stagesForRun({ runId, stages, runStages }, id), attention, id, { messages, attempts, briefs });
        counts.set(id, count);
      }
      return count;
    };
  }, [runId, stages, runStages, attention, messages, attempts, briefs]);
  const reconnecting = usePool((s) => s.reconnecting);
  const status = connStatus(conn, connReason, reconnecting);
  const live = conn === 'live';
  const home = view === 'home';
  const homeShortcut = MAC ? '⌘⇧D' : 'Ctrl+Shift+D';
  const workspaceGroups = groupRunsByWorkspace(runs);
  const archivedGroups = workspaceGroups.filter((group) => group.some((run) => run.workspaceArchived));
  const [showArchived, setShowArchived] = useState(false);
  // Explicit expand/collapse per workspace, shared with the Overview; otherwise the selected plan's workspace is open.
  const openGroups = usePool((s) => s.openGroups);
  const [archivedOpen, setArchivedOpen] = useState<Record<string, boolean>>({});
  // The workspace the create-plan dialog makes a plan in.
  const [creatingIn, setCreatingIn] = useState<CreatePlanTarget | null>(null);
  // The workspace whose display name is being edited (also opened from the
  // palette), and the draft, which starts at its current name.
  const renamingIn = usePool((s) => s.renamingWorkspaceId);
  const setRenamingIn = (workspaceId: string | null) => usePool.getState().setRenamingWorkspace(workspaceId);
  const [workspaceName, setWorkspaceName] = useState('');
  const canRename = live || conn === 'demo';
  // Demo opens the create-plan dialog to look at; only a live daemon creates.
  const canOpenCreate = live || conn === 'demo';
  useEffect(() => {
    if (!renamingIn) return;
    const named = usePool.getState().runs.find((run) => workspaceKey(run.root, run.id) === renamingIn);
    setWorkspaceName(named?.workspaceName ?? '');
  }, [renamingIn]);
  const [archiveTarget, setArchiveTarget] = useState<{ id: string; archived: boolean } | null>(null);
  // For the rows' last-contact tooltips.
  const now = useNow(60_000);

  usePlanCycleShortcut();

  const setPlanArchived = (id: string, archived: boolean) => {
    setArchiveTarget({ id, archived });
    usePool.getState().archivePlan(id, archived);
  };

  const [collapsedParents, setCollapsedParents] = useState<Record<string, boolean>>({});
  // In the store, so the palette's "New subplan…" can open the form too.
  const subplanUnder = usePool((s) => s.subplanFormFor);
  const setSubplanUnder = (runId: string | null) => usePool.getState().setSubplanForm(runId);
  useEffect(() => {
    if (!subplanUnder) return;
    setCollapsedParents((all) => ({ ...all, [subplanUnder]: false }));
  }, [subplanUnder]);
  const subplanParent = subplanUnder ? runs.find((run) => run.id === subplanUnder && !!run.root) : undefined;

  /**
   * One plan row. A parent (a top-level plan with subplans) gets a caret and
   * its subplans in an indented group; a waiting plan names what it waits
   * for under its row. `children` are the subplans listed with it.
   */
  const planRow = (run: RunSummary, children: RunSummary[] = [], nested = false) => {
    // The Session view shows a session, not the selected plan.
    const selected = run.id === runId && view !== 'session';
    const hiddenWithParent = !run.archived && effectivelyArchived(run, runs);
    const archived = run.archived || hiddenWithParent;
    const parent = children.length > 0;
    const collapsed = parent && !!collapsedParents[run.id];
    // A collapsed parent also counts what its subplans need.
    const n = archived ? 0 : needFor(run.id) + (collapsed ? children.filter((child) => !child.archived).reduce((sum, child) => sum + needFor(child.id), 0) : 0);
    const verb = run.archived ? 'Restore' : 'Archive';
    // Each row shows its own archive in flight; other rows stay clickable.
    const archiving = archivingPlanIds.includes(run.id);
    const pauseVerb = run.paused ? 'Resume' : 'Pause';
    const waiting = archived ? null : waitLabel(run, runs);
    const childListId = `subplans-${run.id}`;
    const canNest = !nested && !run.parent && !archived && !!run.root;
    return (
      <div key={run.id} className={'plan-slot' + (nested ? ' subplan' : '') + (parent ? ' parent' : '')}>
        <div className="ws-row plan-row" data-plan={run.id}>
          <div className="plan-core">
            {parent && <button
              type="button"
              className={'plan-caret' + (collapsed ? '' : ' open')}
              aria-expanded={!collapsed}
              aria-controls={childListId}
              aria-label={`${collapsed ? 'Show' : 'Hide'} subplans of ${run.title}`}
              title={collapsed ? 'Show subplans' : 'Hide subplans'}
              onClick={() => setCollapsedParents((all) => ({ ...all, [run.id]: !collapsed }))}
            ><span aria-hidden="true">›</span></button>}
            <button
              className={'plan-item' + (selected && !home ? ' on' : '') + (archived ? ' archived' : '')}
              aria-current={selected && !home ? 'true' : undefined}
              title={planRowTitle(run, now)}
              data-mbg={`plan:${run.id}`}
              onClick={() => usePool.getState().selectRun(run.id)}
            >
              <PlanItemBody run={run} />
              {n > 0 ? <NeedMark n={n} k={`plan:${run.id}`} />
                : !archived && attention.some((item) => item.runId === run.id && item.kind === WAITING && item.waiting === 'replied') && <RepliedDot />}
            </button>
            <span className="row-actions">
              {canNest && <button
                className="ws-archive"
                aria-label={`New subplan of ${run.title}`}
                title={canOpenCreate ? 'New subplan' : OFFLINE_HINT}
                aria-haspopup="dialog"
                disabled={!canOpenCreate}
                onClick={() => setSubplanUnder(run.id)}
              ><SideIcon name="subplan" /></button>}
              <ForkPlanButton run={run} className="ws-archive" />
              <button
                className="ws-archive"
                aria-label={`Plan settings for ${run.title}`}
                title="Plan settings…"
                aria-haspopup="dialog"
                onClick={() => usePool.getState().openPlanSettings(run.id)}
              ><SideIcon name="gear" /></button>
              {!archived && <button
                className={'ws-archive plan-pause' + (run.paused ? ' on' : '')}
                aria-label={`${pauseVerb} plan ${run.title}`}
                title={live || conn === 'demo' ? `${pauseVerb} plan` : 'Connect to the daemon to pause or resume plans'}
                aria-busy={pausePending[run.id] || undefined}
                disabled={(!live && conn !== 'demo') || !!pausePending[run.id]}
                onClick={() => {
                  const state = usePool.getState();
                  if (run.paused) state.resumePlan(run.id, { source: 'sidebar' });
                  else state.pausePlan(run.id, { source: 'sidebar' });
                }}
              >{pausePending[run.id] || inflight[runKey(run.id, 'pause')] ? <Spinner /> : <SideIcon name={run.paused ? 'resume' : 'pause'} />}</button>}
              {!hiddenWithParent && <KeepToggle run={run} className="ws-archive" />}
              {!hiddenWithParent && <button
                className="ws-archive"
                aria-label={`${verb} plan ${run.title}`}
                title={live ? `${verb} plan` : OFFLINE_HINT}
                aria-busy={archiving || undefined}
                disabled={!live || archiving}
                onClick={() => setPlanArchived(run.id, !run.archived)}
              >{archiving ? <Spinner /> : <SideIcon name={run.archived ? 'unarchive' : 'archive'} />}</button>}
            </span>
          </div>
        </div>
        {waiting && <p className="plan-note plan-wait-note" title={waitReason(run, runs) ?? undefined}>{waiting}</p>}
        {run.forkedFrom && !archived && <ForkedFrom run={run} variant="note" />}
        <PauseError runId={run.id} source="sidebar" className="pause-error plan-note" />
        <KeepError runId={run.id} className="plan-note" />
        {archiveError && archiveTarget?.id === run.id && (
          <p className="plan-note" role="alert">
            {archiveError}
            <button type="button" onClick={() => setPlanArchived(run.id, archiveTarget.archived)}>Retry</button>
          </p>
        )}
        {selected && !home && <PlanAgentRows runId={run.id} />}
        {parent && !collapsed && (
          <div id={childListId} className="plan-children" role="group" aria-label={`Subplans of ${run.title}`}>
            {children.map((child) => planRow(child, [], true))}
          </div>
        )}
      </div>
    );
  };

  /** Top-level plans with their subplans nested under them. */
  // Most recently active plans first (a worker running now, then the latest news).
  const planRows = (list: RunSummary[]) => byActivity(planTree(list), (id) => planActivity(id, messages, attempts, briefs))
    .map(({ run, children }) => planRow(run, children));

  return (
    <aside id="sidebar" className="side" aria-label="Sidebar" inert={inert}>
      <div className="brand">
        <div className="brand-core">
          <button type="button" className="brand-home" title={`Overview (${homeShortcut})`} onClick={() => usePool.getState().goHome()}>
            <Brand />
          </button>
        </div>
      </div>
      <OverviewButton pressed={homeOpen} />
      <button className="omni" aria-keyshortcuts={`${MAC ? 'Meta' : 'Control'}+K`} onClick={() => usePool.getState().setPalette(true)}>
        <SideIcon name="search" />
        <span>Search</span>
        <span className="kbd" aria-hidden="true">{MAC ? '⌘K' : 'Ctrl+K'}</span>
      </button>

      <div className="scroll">
          <div className="side-section-head">
            <span className="lbl">Sessions</span>
            <button
              className="ws-archive"
              aria-label="New session"
              title={live || conn === 'demo' ? 'New session: an agent or terminal, no plan needed' : 'Connect to the daemon to start sessions'}
              disabled={(!live && conn !== 'demo') || !!sessionStarting}
              aria-busy={!!sessionStarting || undefined}
              onClick={() => usePool.getState().setLaunch('agent')}
            ><SideIcon name="plus" /></button>
          </div>
          <div className="plans sessions" role="group" aria-label="Sessions">
            {sessions.map((session) => <SessionRow key={session.id} session={session} selected={view === 'session' && session.id === sessionId} />)}
            {sessionStarting && <StartingSessionRow starting={sessionStarting} selected={view === 'session' && !sessionId} />}
            {!sessions.length && !sessionStarting && <p className="plan-empty">No open sessions.</p>}
            {sessionCreateError && <p className="plan-note" role="alert">{sessionCreateError}</p>}
          </div>
          <div className="lbl">Workspaces</div>
          {runs.length === 0 && (
            <div className="side-empty">No workspaces yet — create one.</div>
          )}
          {workspaceGroups.filter((group) => !group.some((run) => run.workspaceArchived)).map((group, index) => {
            const first = group.find((run) => !run.archived) ?? group[0];
            const root = group.find((run) => run.root)?.root;
            const label = workspaceLabel(root, first.title, first.workspaceName);
            const folderName = workspaceLabel(root, first.title);
            const workspaceId = workspaceKey(first.root, first.id);
            const renaming = renamingIn === workspaceId;
            const renameError = workspaceRenameErrors[workspaceId];
            const proposals = pendingCount(knowledgeProposals, workspaceId);
            const current = group.some((run) => run.id === runId);
            const creating = creatingIn?.workspaceId === workspaceId;
            const subplanHere = !!subplanUnder && group.some((run) => run.id === subplanUnder);
            const open = creating || subplanHere || workspaceOpen(openGroups, workspaceId);
            // A subplan is archived with its parent, whatever its own flag.
            const activePlans = group.filter((run) => !effectivelyArchived(run, runs));
            const archivedPlans = group.filter((run) => effectivelyArchived(run, runs));
            const showArchivedPlans = archivedOpen[workspaceId] ?? false;
            const n = activePlans.reduce((sum, run) => sum + needFor(run.id), 0);
            const groupRunIds = new Set(group.map((run) => run.id));
            const hasOpenSessions = core.ordered().some((pane) => groupRunIds.has(pane.runId));
            const hasLiveWorkers = agents.some((agent) => groupRunIds.has(agent.run_id));
            const listId = `ws-plans-${index}`;
            // Enter saves (empty restores the folder name), Escape cancels.
            const saveRename = async () => {
              if (await usePool.getState().renameWorkspace(workspaceId, workspaceName) === null) setRenamingIn(null);
            };
            const knowledgeButton = <button
              className={'ws-archive ws-knowledge' + (proposals ? ' pending' : '')}
              aria-label={`${label} workspace knowledge${proposals ? `, ${proposals} to review` : ''}`}
              title={proposals ? `Workspace knowledge: ${proposals} proposal${proposals === 1 ? '' : 's'} to review` : 'Workspace knowledge'}
              onClick={() => usePool.getState().openKnowledge(workspaceId)}
              ><SideIcon name="book" />{proposals > 0 && <span className="ws-knowledge-n" aria-hidden="true">{proposals}</span>}</button>;
            return (
              <div key={workspaceId} className="ws-group">
                <div className="ws-row">
                  {renaming ? (
                    <form className="plan-create ws-rename" onSubmit={(event) => { event.preventDefault(); void saveRename(); }}>
                      <input
                        autoFocus
                        value={workspaceName}
                        maxLength={WORKSPACE_NAME_MAX}
                        onChange={(event) => setWorkspaceName(event.target.value)}
                        onKeyDown={(event) => { if (event.key === 'Escape') setRenamingIn(null); }}
                        placeholder={folderName}
                        aria-label="Workspace name"
                        title={`Display name only; the folder ${root || folderName} stays. Empty restores "${folderName}".`}
                      />
                    </form>
                  ) : <button
                    className={'ws' + (current ? ' current' : '')}
                    aria-expanded={open}
                    aria-controls={listId}
                    onClick={() => usePool.getState().setGroupOpen(workspaceId, !open)}
                    title={root || label}
                  >
                    <span className="ic" data-m={`ws:${workspaceId}|ic`}>{initials(label)}</span>
                    <span className="t" data-m={`ws:${workspaceId}|title`}>{label}</span>
                    {!open && n > 0 && <span className="badge need">{n}</span>}
                    <span className={'ws-caret' + (open ? ' open' : '')} aria-hidden="true">›</span>
                  </button>}
                  {/* A knowledge button with proposals to review stays in the row; the other actions float in on hover. */}
                  {!renaming && proposals > 0 && knowledgeButton}
                  <span className="row-actions ws-actions">
                    {!renaming && !proposals && knowledgeButton}
                    {!renaming && <button
                      className="ws-archive"
                      aria-label={`Rename ${label} workspace`}
                      title={canRename ? 'Rename workspace (display name only)' : 'Connect to the daemon to rename workspaces'}
                      disabled={!canRename}
                      onClick={() => setRenamingIn(workspaceId)}
                    ><SideIcon name="pencil" /></button>}
                    <button
                      className="ws-archive"
                      aria-label={`New plan in ${label}`}
                      title={!canOpenCreate ? OFFLINE_HINT : root ? 'New plan' : 'This workspace has no folder'}
                      disabled={!canOpenCreate || !root}
                      aria-haspopup="dialog"
                      onClick={() => { if (root) setCreatingIn({ workspaceId, workspaceName: label, root }); }}
                    ><SideIcon name="plus" /></button>
                    <button
                      className="ws-archive"
                      aria-label={`Archive ${label} workspace`}
                      title="Archive workspace"
                      disabled={!live}
                      onClick={async () => {
                        if (hasOpenSessions || hasLiveWorkers) {
                          try {
                            const { confirm } = await import('@tauri-apps/plugin-dialog');
                            if (!await confirm(`Archive ${label}? Open sessions keep running; this only removes workspace navigation. Continue?`, { title: 'Archive workspace', kind: 'warning' })) return;
                          } catch {
                            return;
                          }
                        }
                        usePool.getState().archiveWorkspace(workspaceId, true);
                      }}
                    ><SideIcon name="archive" /></button>
                  </span>
                </div>
                {renameError && <p className="side-empty" role="alert">{renameError}</p>}
                {open && (
                  <div id={listId} className="plans" role="group" aria-label={`Plans in ${label}`}>
                    <SidebarRoles workspaceId={workspaceId} />
                    {!activePlans.length && <p className="plan-empty">No active plans.</p>}
                    {planRows(activePlans)}
                    {archivedPlans.length > 0 && <>
                      <button
                        type="button"
                        className="plan-archived-toggle"
                        aria-expanded={showArchivedPlans}
                        onClick={() => setArchivedOpen((all) => ({ ...all, [workspaceId]: !showArchivedPlans }))}
                      >{showArchivedPlans ? '−' : '+'} {archivedPlans.length} archived</button>
                      {showArchivedPlans && planRows(archivedPlans)}
                    </>}
                  </div>
                )}
              </div>
            );
          })}
          {archivedGroups.length > 0 && <>
            <button
              id="archived-workspaces-toggle"
              className="lbl archived-toggle"
              type="button"
              aria-expanded={showArchived}
              aria-controls="archived-workspaces-list"
              onClick={() => setShowArchived((shown) => !shown)}
            >
              <span>Archived workspaces</span>
              <span className="archived-toggle-count">{archivedGroups.length}</span>
              <span className="archived-toggle-indicator" aria-hidden="true">{showArchived ? '−' : '+'}</span>
            </button>
            <div
              id="archived-workspaces-list"
              className="archived-workspaces-list"
              role="region"
              aria-labelledby="archived-workspaces-toggle"
              hidden={!showArchived}
            >
              {archivedGroups.map((group) => {
                const chosen = group[0];
                const label = workspaceLabel(chosen.root, chosen.title, chosen.workspaceName);
                const workspaceId = workspaceKey(chosen.root, chosen.id);
                return <div className="ws-row" key={workspaceId}>
                  <div className="ws archived" title={chosen.root || label}>
                    <span className="ic">{initials(label)}</span><span className="t">{label}</span>
                  </div>
                  <button className="ws-archive" aria-label={`Restore ${label} workspace`} title="Restore workspace" disabled={!live}
                    onClick={() => usePool.getState().archiveWorkspace(workspaceId, false)}><SideIcon name="unarchive" /></button>
                </div>;
              })}
            </div>
        </>}
        {workspaceError && <p className="side-empty" role="alert">{workspaceError}</p>}
        {archiveError && !runs.some((run) => run.id === archiveTarget?.id) && <p className="side-empty" role="alert">{archiveError}</p>}
        <button className="add" onClick={() => usePool.getState().setWorkspace(true)}>
          <SideIcon name="plus" />
          <span>New workspace</span>
        </button>
      </div>
      {creatingIn && <CreatePlanDialog key={`plan:${creatingIn.workspaceId}`} target={creatingIn} onClose={() => setCreatingIn(null)} />}
      {!creatingIn && subplanParent?.root && <CreatePlanDialog key={`subplan:${subplanParent.id}`}
        target={{ workspaceId: workspaceKey(subplanParent.root, subplanParent.id), workspaceName: workspaceLabel(subplanParent.root, subplanParent.title, subplanParent.workspaceName), root: subplanParent.root, parent: subplanParent }}
        onClose={() => setSubplanUnder(null)} />}

      <UsageMeter />
      <div className="sfoot-row">
        <button className="sfoot-ib" aria-label="Settings" title="Settings" onClick={() => usePool.getState().setSettingsOpen(true)}>
          <SideIcon name="settings" />
        </button>
        <button className={'sfoot-ib' + (needsOpen ? ' on' : '')} aria-label="Briefs" aria-pressed={needsOpen} aria-haspopup="dialog" title={briefCount ? `Briefs: ${needsYouLabel(briefCount)}` : updateCount ? `Briefs: ${updatesLabel(updateCount)}` : 'Briefs: what needs you'} onClick={() => usePool.getState().setNeedsOpen(!usePool.getState().needsOpen)}>
          <SideIcon name="brief" />
          {briefCount > 0 ? <span className="badge need" aria-hidden="true">{briefCount}</span>
            : updateCount > 0 && <span className="badge update" aria-hidden="true">{updateCount}</span>}
        </button>
        <span className="grow" />
        <button className={'sfoot conn-' + conn + (reconnecting ? ' reconnecting' : '')} title={status.hint} onClick={() => usePool.getState().connect()}>
          {/* The one demo indicator: the connection label reads "demo". */}
          {/* The dot before it carries the state; the label's own glyph (●, ◆, ○) would repeat it. */}
          <span className="sfoot-conn">{status.label.replace(/^\S+\s+/, '')}</span>
        </button>
      </div>
    </aside>
  );
}
