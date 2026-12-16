import { memo, useEffect, useState } from 'react';
import { useShallow } from 'zustand/react/shallow';
import { mainView, paneActivityState, paneMatchesTerminalFilter, terminalPaneRole, usePool, type LaunchKind, type ViewMode } from './store';
import type { PaneRecord } from './pool-core';
import { PaneView } from './PaneView';
import { tileClass } from './layout';
import { Icon } from './icons';
import { useVisiblePaneCount } from './WorkFilterBar';
import { SleepButton, SleepingPane } from './SleepingPane';
import { PaneBriefBanner } from './PaneBriefBanner';
import { TrustedChip } from './TrustedChip';
import { AccountChip, MoveAccountAction, paneAccountId } from './AccountChip';
import { ErrorBoundary } from './ErrorBoundary';
import { startingSessionStep } from './sessions-model';
import { agentGlyph, movePane, paneTileState, paneWhere, type PaneMove } from './terminals-model';
import { StatusMark } from './StatusMark';
import { parseTime, stagesForRun } from './plan-status';
import { paneBriefs } from './briefs-model';

/** Keys the Terminals view answers while no terminal, field or dialog has the keyboard. */
const PANE_MOVES: readonly string[] = ['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown'];

/** The tiles the arrow keys walk: the board's visible tiles in grid order, and how many share its first row. */
function tileGrid(board: HTMLElement): { ids: string[]; columns: number } {
  const tiles = [...board.querySelectorAll<HTMLElement>('.tile[data-pane]')].filter((tile) => !tile.classList.contains('pane-hidden'));
  const top = tiles[0]?.offsetTop;
  const columns = Math.max(1, tiles.filter((tile) => tile.offsetTop === top).length);
  return { ids: tiles.map((tile) => tile.dataset.pane!), columns };
}

/** The Terminals view's keys (docs/mockups/v4/03-terminals.html): arrows move between panes, Enter zooms the pane, W wakes a sleeping one. */
export function paneKeyAction(key: string, state: Pick<ReturnType<typeof usePool.getState>, 'core' | 'paneMeta' | 'panePending' | 'conn'>, grid: { ids: string[]; columns: number }): (() => void) | null {
  const focused = state.core.focusedId;
  if (PANE_MOVES.includes(key)) {
    const next = movePane(grid.ids, focused && grid.ids.includes(focused) ? focused : null, key as PaneMove, grid.columns);
    if (!next || next === focused) return null;
    // Selection only: the keyboard stays with the page, so the next arrow moves on instead of typing into the pane.
    return () => { state.core.focus(next); usePool.setState({}); };
  }
  if (!focused) return null;
  if (key === 'Enter') return () => usePool.getState().toggleMaximize(focused);
  if (key === 'w' || key === 'W') {
    const meta = state.paneMeta[focused];
    if (meta?.lifecycle !== 'sleeping' || meta.sleep?.cannot_resume || state.panePending[focused] || (state.conn !== 'live' && state.conn !== 'demo')) return null;
    return () => usePool.getState().wakePane(focused, false);
  }
  return null;
}

export { terminalPaneRole };

/*
 * Every pane keeps one xterm for the whole app session (PaneView); a tile is
 * only an owner slot. The orchestrator's slot is OrchView everywhere but
 * Terminals, and its terminal moves between the two without a reset or a
 * replay. The focused xterm hands keystrokes straight to the PTY via term-bind.
 *
 * The board re-renders for its pane list, focus and layout; each tile reads
 * its own pane's telemetry, so one busy pane re-renders only its tile.
 */
export function Board({ onLaunch }: { onLaunch: (kind: LaunchKind) => void }) {
  const view = usePool(mainView);
  const conn = usePool((s) => s.conn);
  const connect = usePool((s) => s.connect);
  const hasRun = usePool((s) => !!s.runId && s.runs.some((r) => r.id === s.runId));
  const canSpawn = usePool((s) => s.conn === 'live' && s.runId !== null);
  const focusedId = usePool((s) => s.core.focusedId);
  const starting = usePool((s) => (s.sessionId ? null : s.sessionStarting));
  const [now, setNow] = useState(Date.now());
  const orchestratorPaneId = usePool((s) => s.orchestratorPaneId);
  const orchViewPaneId = usePool((s) => s.orchViewPaneId);
  const maximizedId = usePool((s) => s.maximizedId);
  const terminalFilter = usePool((s) => s.terminalFilter);
  const visiblePaneCount = useVisiblePaneCount();
  // The Session view shows its session's panes; every other view the selected plan's.
  const inSession = view === 'session';
  const panes = usePool(useShallow((s) => {
    const scopeId = inSession ? s.sessionId : s.runId;
    return s.core.ordered().filter((pane) => pane.runId === scopeId);
  }));

  // The pool returns from `display:none` (Plan view) with stale cols/rows: refit what is shown.
  useEffect(() => {
    const raf = requestAnimationFrame(() => {
      for (const h of Object.values(usePool.getState().handles)) {
        try { h.refit(); } catch { /* pane mid-mount */ }
      }
    });
    return () => cancelAnimationFrame(raf);
  }, [view, maximizedId]);
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 5_000);
    return () => window.clearInterval(timer);
  }, []);
  // Arrows, Enter and W on the Terminals view, while nothing else has the keyboard.
  useEffect(() => {
    if (view !== 'work') return;
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey) return;
      if (!PANE_MOVES.includes(e.key) && e.key !== 'Enter' && e.key !== 'w' && e.key !== 'W') return;
      const state = usePool.getState();
      if (mainView(state) !== 'work' || state.paletteOpen || state.needsOpen || state.settingsOpen || state.launchKind || state.workspaceOpen || state.knowledgeWorkspace) return;
      const target = e.target instanceof HTMLElement ? e.target : null;
      if (target?.closest('.xterm, input, textarea, select, button, a, [contenteditable="true"], [role="dialog"], [role="menu"]')) return;
      const board = document.querySelector<HTMLElement>('.board[data-v="work"]');
      if (!board) return;
      const action = paneKeyAction(e.key, state, tileGrid(board));
      if (!action) return;
      e.preventDefault();
      action();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [view]);

  return (
    <div className={'board' + (view === 'orch' || view === 'role' ? ' pool-hidden' : '')} data-v={view} aria-hidden={view === 'orch' || view === 'role'}>
      {visiblePaneCount === 0 && inSession && starting && (
        <div className="empty-state board-empty board-starting" role="status">
          <span className="empty-icon" aria-hidden="true">
            <svg viewBox="0 0 24 24">
              <circle cx="12" cy="12" r="8" fill="none" stroke="currentColor" strokeWidth="1.5" strokeDasharray="32 18" strokeLinecap="round" />
            </svg>
          </span>
          <span className="eyebrow">Starting</span>
          <b>{startingSessionStep(starting)}</b>
          <p>Its terminal opens here, ready to type in.</p>
        </div>
      )}
      {visiblePaneCount === 0 && inSession && !starting && (
        <div className="empty-state board-empty" role="status">
          <span className="eyebrow">Session</span>
          <b>No open panes</b>
          <p>Its panes were closed. Land or discard the session from its header.</p>
        </div>
      )}
      {visiblePaneCount === 0 && !inSession && (
        <div className="empty-state board-empty" role="status">
          <span className="empty-icon" aria-hidden="true">
            <svg viewBox="0 0 24 24">
              <rect x="3.5" y="4.5" width="17" height="15" rx="2.5" fill="none" stroke="currentColor" strokeWidth="1.5" />
              <path d="m7.5 9 2.5 2-2.5 2M12 14h4" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
            </svg>
          </span>
          <span className="eyebrow">{conn === 'boot' ? 'Connecting' : hasRun ? 'Workspace ready' : 'Get started'}</span>
          <b>{hasRun ? 'No matching terminals' : 'Select or create a workspace'}</b>
          <p>{hasRun ? 'Change the Terminals filter or open another session.' : 'Workspaces keep terminals, runs, and attention together.'}</p>
          {!hasRun ? (
            <button className="btn p" onClick={() => usePool.getState().setWorkspace(true)}><Icon name="plus" />New workspace</button>
          ) : canSpawn ? (
            <div className="empty-actions">
              <button className="btn" onClick={() => onLaunch('terminal')}><Icon name="plus" />Terminal</button>
              <button className="btn p" onClick={() => onLaunch('agent')}><Icon name="plus" />Coding agent</button>
            </div>
          ) : (
            <button className="btn" onClick={() => connect()}>Retry connection</button>
          )}
        </div>
      )}
      {panes.map((p) => (
        // The Plan view owns the orchestrator's terminal everywhere but Terminals, so the Overview keeps it mounted underneath.
        view !== 'work' && (p.id === orchestratorPaneId || p.id === orchViewPaneId) ? null : (
          <PaneTile
            key={p.id}
            pane={p}
            view={view}
            now={now}
            focused={p.id === focusedId}
            orchestrator={p.id === orchestratorPaneId}
            orchestratorPaneId={orchestratorPaneId}
            maximizedId={maximizedId}
            terminalFilter={terminalFilter}
          />
        )
      ))}
    </div>
  );
}

interface TileProps {
  pane: PaneRecord;
  view: ViewMode;
  now: number;
  focused: boolean;
  orchestrator: boolean;
  orchestratorPaneId: string | null;
  maximizedId: string | null;
  terminalFilter: ReturnType<typeof usePool.getState>['terminalFilter'];
}

/** One pane's tile: header, close confirmation, and the terminal or sleeping screen behind its own error boundary. */
const PaneTile = memo(function PaneTile({ pane: p, view, now, focused, orchestrator, orchestratorPaneId, maximizedId, terminalFilter }: TileProps) {
  const meta = usePool((s) => s.paneMeta[p.id]);
  const outputAt = usePool((s) => s.paneOutputAt[p.id]);
  const inSession = usePool((s) => s.sessions.some((session) => session.id === p.runId));
  const boundAgent = usePool((s) => s.agents.some((agent) => agent.pane_id === p.id));
  const closing = usePool((s) => !!s.paneClosing[p.id]);
  // Workers of running attempts never sleep; their plan's pause stops them.
  const runningWorker = usePool((s) => s.attempts.some((attempt) => (attempt.status === 'created' || attempt.status === 'running')
    && (p.id === `pane-${attempt.id}` || s.agents.some((agent) => agent.id === attempt.agent_id && agent.pane_id === p.id))));
  // The running attempt's start: the header's "running 1h".
  const startedAt = usePool((s) => {
    const attempt = s.attempts.find((candidate) => (candidate.status === 'created' || candidate.status === 'running')
      && (p.id === `pane-${candidate.id}` || s.agents.some((agent) => agent.id === candidate.agent_id && agent.pane_id === p.id)));
    return parseTime(attempt?.started_at);
  });
  const asks = usePool((s) => paneBriefs(s.briefs, p.id, s.agents).some((brief) => brief.urgency !== 'fyi'));
  const profile = usePool((s) => s.agents.find((agent) => agent.pane_id === p.id)?.profile);
  const [confirming, setConfirming] = useState(false);
  const role = terminalPaneRole(p.id, orchestratorPaneId, meta?.kind ?? 'unknown', inSession);
  // The header's plan and step links: the pane's plan or session, and a worker's step.
  const where = usePool(useShallow((s) => paneWhere({
    paneId: p.id, runId: p.runId,
    runTitle: s.runs.find((run) => run.id === p.runId)?.title ?? s.sessions.find((session) => session.id === p.runId)?.title,
    stages: stagesForRun(s, p.runId), attempts: s.attempts, agents: s.agents,
  })));
  const activity = paneActivityState(meta, outputAt, now);
  const sleep = meta?.lifecycle === 'sleeping' ? meta.sleep : undefined;
  const canSleep = meta?.lifecycle === 'live' && meta.kind === 'agent' && !runningWorker;
  // Closing kills the pane's process: ask first when a coding agent runs in it.
  const liveAgent = boundAgent && meta?.kind !== 'terminal';
  const hidden = (view === 'work' && !paneMatchesTerminalFilter(meta, terminalFilter))
    || (!!maximizedId && maximizedId !== p.id);
  const close = () => usePool.getState().closePane(p.id);
  const state = paneTileState({ activity, asks, startedAt, outputAt, now });
  // A shell has no agent: a dashed glyph.
  const shell = meta?.kind === 'terminal';
  const glyph = shell ? '$' : agentGlyph(meta?.agentCli, profile?.split('·').pop() ?? p.title);
  // A worker says its step; anything else its title.
  const stepFirst = !!where?.stepId && role === 'Worker';
  return (
    <div
      className={`${tileClass(view, p.id, focused ? p.id : null)}${hidden ? ' pane-hidden' : ''}`}
      data-kind={meta?.kind ?? 'unknown'}
      data-pane={p.id}
      data-state={activity.toLowerCase()}
      aria-hidden={hidden}
      onClick={() => usePool.getState().focusPane(p.id)}
    >
      <div className="th" title={`${role} · ${p.title}${where ? ` · ${where.runTitle}` : ''}${where?.stepId ? ` · ${where.stepNumber} ${where.stepTitle}` : ''} · ${activity.toLowerCase()}`}>
        <span className={'ag' + (shell ? ' z' : '')} aria-hidden="true">{glyph}</span>
        <span className="who">
          <span className={`pane-role pane-role-${role.toLowerCase()}`}>{role}</span>
          {/* A worker's title stays for screen readers and lookups; its step says what it does. */}
          <span className={'nm' + (stepFirst ? ' sr-only' : '')}><b>{p.title}</b></span>
          {where && (
            <span className="tp-where">
              {where.stepId && (
                <button type="button" className="tp-link tp-step" title={`Open step ${where.stepNumber} ${where.stepTitle} in the Plan view`}
                  onClick={(e) => { e.stopPropagation(); usePool.getState().openStage(where.runId, where.stepId!); }}>{where.stepNumber} {where.stepTitle}</button>
              )}
              {!orchestrator && (
                <button type="button" className="tp-link tp-plan" title={`Open ${where.runTitle}`}
                  onClick={(e) => { e.stopPropagation(); if (inSession) usePool.getState().selectSession(where.runId); else usePool.getState().selectRun(where.runId, 'orch'); }}>{where.runTitle}</button>
              )}
            </span>
          )}
        </span>
        <AccountChip accountId={paneAccountId(meta)} />
        {/* A standing role takes its workspace's account at its next refresh. */}
        {!p.id.startsWith('pane-role-') && <MoveAccountAction paneId={p.id} title={p.title} meta={meta} />}
        {meta?.trustAccepted && <TrustedChip trust={meta.trustAccepted} />}
        {meta?.skipPermissions && <span className="pane-skip" title="Claude Code runs every tool without asking, including file edits and shell commands.">skip perms</span>}
        <span className={'state ' + activity.toLowerCase()} data-tile-state={state.mark}>
          <StatusMark kind={state.mark} label={state.word} />
          <span className="state-word">{state.word}{state.time && <span className="state-time"> {state.time}</span>}</span>
        </span>
        {canSleep && <SleepButton paneId={p.id} title={p.title} className="act act-text" />}
        <button className="act" title={maximizedId === p.id ? 'Restore grid' : 'Fullscreen terminal'} aria-label={maximizedId === p.id ? `Restore ${p.title}` : `Fullscreen ${p.title}`} onClick={(e) => { e.stopPropagation(); usePool.getState().toggleMaximize(p.id); }}>
          <Icon name={maximizedId === p.id ? 'restore' : 'expand'} />
        </button>
        {!orchestrator && (confirming && liveAgent ? (
          <span className="close-confirm" role="group" aria-label={`Close ${p.title}?`} onClick={(e) => e.stopPropagation()}>
            Stop the agent and close?
            <button type="button" className="btn sm danger-btn" disabled={closing} onClick={() => { setConfirming(false); close(); }}>Close</button>
            <button type="button" className="btn sm" autoFocus onClick={() => setConfirming(false)}>Cancel</button>
          </span>
        ) : (
          <button className="act" title="Close terminal" aria-label={`Close ${p.title}`} disabled={closing} onClick={(e) => {
            e.stopPropagation();
            if (liveAgent) setConfirming(true);
            else close();
          }}>
            <Icon name="close" />
          </button>
        ))}
      </div>
      {!sleep && <PaneBriefBanner paneId={p.id} />}
      <div className="tbody">
        <ErrorBoundary name={p.title} compact>
          {sleep
            ? <SleepingPane paneId={p.id} title={p.title} sleep={sleep} orchestrator={orchestrator} />
            : <PaneView id={p.id} title={p.title} />}
        </ErrorBoundary>
      </div>
    </div>
  );
});
