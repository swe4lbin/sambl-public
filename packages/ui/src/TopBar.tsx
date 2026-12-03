import { useState } from 'react';
import { findRole } from './roles-model';
import { workspaceLabelOf } from './run-label';
import { mainView, usePool, type LaunchKind, type ViewMode } from './store';
import { Icon, connStatus } from './icons';
import { workspaceKey, workspaceLabel } from './runs-model';
import { startingSessionTitle } from './sessions-model';
import { OverviewButton } from './OverviewButton';
import { AgentsCounter, NeedsPill } from './NeedsDrawer';
import { DaemonHealth } from './DaemonHealth';
import { initials } from './Sidebar';
import type { AppIconName } from './icons';

/** Product labels: the segmented control never shows internal view ids. */
const NEW_ITEMS: { kind: LaunchKind; label: string; hint: string }[] = [
  { kind: 'agent', label: 'Coding agent', hint: 'Open a coding agent in this workspace' },
  { kind: 'terminal', label: 'Terminal', hint: 'Open a shell in this workspace' },
];

/** Roving arrow/Home/End focus inside a small menu. */
function moveFocus(e: React.KeyboardEvent, selector: string, index: number, count: number): boolean {
  if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(e.key)) return false;
  e.preventDefault();
  const next = e.key === 'Home' ? 0
    : e.key === 'End' ? count - 1
      : (index + (e.key === 'ArrowDown' ? 1 : -1) + count) % count;
  document.querySelectorAll<HTMLButtonElement>(selector)[next]?.focus();
  return true;
}

/*
 * Toolbar (v6, docs/mockups/v6/02-plan.html): where you are, the views,
 * the live agents and the plan's own controls. Plan | Terminals is the main
 * control: a segmented pair with icons right after the breadcrumb (the
 * Terminals count rides on it in the Plan view). The breadcrumb names the
 * workspace behind its outlined letter; the plan's title joins it only where
 * no plan header shows it (Terminals), so a title never shows twice. The
 * reconnect pill only appears when something is wrong. On the right: the
 * live agents as small grey letter glyphs, the needs-you count, the daemon,
 * a quiet launch control, then (in the Plan view) the plan's Pause,
 * settings, fork and the one primary Land, which the Plan view renders into
 * `planSlot` (OrchView). The top bar shows the view under the Overview.
 */
export function TopBar({ onLaunch, terminals, planSlot }: {
  onLaunch: (kind: LaunchKind) => void;
  /** The Terminals count, shown on its tab in both views. */
  terminals?: number;
  /** Where the Plan view puts the plan's controls (Pause, settings, Land). */
  planSlot?: (el: HTMLElement | null) => void;
}) {
  const view = usePool(mainView);
  const setView = usePool((s) => s.setView);
  const conn = usePool((s) => s.conn);
  const connReason = usePool((s) => s.connReason);
  const connect = usePool((s) => s.connect);
  const sideOpen = usePool((s) => s.sideOpen);
  const runs = usePool((s) => s.runs);
  const runId = usePool((s) => s.runId);
  const session = usePool((s) => (mainView(s) === 'session' ? s.sessions.find((candidate) => candidate.id === s.sessionId) : undefined));
  // A New session still starting stands in for its session.
  const starting = usePool((s) => (mainView(s) === 'session' && !s.sessionId ? s.sessionStarting : null));
  const shown = session ?? (starting ? { root: starting.root, id: starting.root, title: startingSessionTitle(starting) } : undefined);
  const sessionWorkspaceName = usePool((s) => (shown ? s.workspaceNames[workspaceKey(shown.root, shown.id)] : undefined));
  const [newOpen, setNewOpen] = useState(false);
  // The Role page names its workspace and role ("repo-a / Roles / Coordinator").
  const role = usePool((s) => (mainView(s) === 'role' ? findRole(s.roles, s.roleShown) : undefined));
  const roleWorkspace = usePool((s) => (role ? workspaceLabelOf(s.runs, role.workspace_id) : undefined));

  const run = runs.find((r) => r.id === runId) ?? null;
  const parent = run?.parent ? runs.find((r) => r.id === run.parent) ?? null : null;
  // Sessions need no plan: launching only needs the daemon.
  const canSpawn = conn === 'live' || conn === 'demo';
  const reconnecting = usePool((s) => s.reconnecting);
  const status = connStatus(conn, connReason, reconnecting);
  const mac = typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(navigator.platform);
  const modifier = mac ? '⌘' : 'Ctrl+';
  // Shortcut hints live in the tooltip and aria-keyshortcuts, not as visible chips.
  // The Plan tab names the plan it shows.
  const tab = (id: ViewMode, label: string, key: string, icon: AppIconName, hint = label, count?: number) => (
    <button
      role="tab"
      aria-selected={view === id}
      aria-keyshortcuts={`${mac ? 'Meta' : 'Control'}+${key.slice(-1)}`}
      title={`${hint} (${key})`}
      className={view === id ? 'on' : ''}
      onClick={() => setView(id)}
    >
      <Icon name={icon} />
      <span className="sl">{label}</span>
      {count !== undefined && <span className="c">{count}</span>}
    </button>
  );
  const workspace = shown
    ? workspaceLabel(shown.root, 'Sessions', sessionWorkspaceName)
    : run ? workspaceLabel(run.root, run.title, run.workspaceName) : null;

  return (
    <div className="top">
      <button className="ib menu" aria-label="Menu" onClick={() => usePool.getState().setSide(!sideOpen)}>
        <Icon name="menu" />
      </button>
      <OverviewButton pressed={false} compact />
      <div className="title">
        {role ? (
          <nav className="crumb" aria-label="Breadcrumb">
            <span className="crumb-ic" aria-hidden="true">{initials(roleWorkspace ?? '')}</span>
            <span className="crumb-ws">{roleWorkspace}</span>
            <span className="crumb-sep" aria-hidden="true">/</span>
            <span className="crumb-parent">Roles</span>
            <span className="crumb-sep" aria-hidden="true">/</span>
            <b aria-current="page" title={role.id}>{role.name}</b>
          </nav>
        ) : shown ? (
          <nav className="crumb" aria-label="Breadcrumb">
            <span className="crumb-ic" aria-hidden="true">{initials(workspace ?? '')}</span>
            <span className="crumb-ws" title={shown.root}>{workspace}</span>
            <span className="crumb-sep" aria-hidden="true">/</span>
            <b aria-current="page" title={shown.title}>{shown.title}</b>
          </nav>
        ) : run ? (
          <nav className="crumb" aria-label="Breadcrumb">
            <span className="crumb-ic" aria-hidden="true">{initials(workspace ?? '')}</span>
            <span className="crumb-ws" title={run.root}>{workspace}</span>
            {parent && <>
              <span className="crumb-sep" aria-hidden="true">/</span>
              <span className="crumb-parent" title={parent.title}>{parent.title}</span>
            </>}
            {/* In the Plan view the header below names the plan. */}
            {view !== 'orch' && <>
              <span className="crumb-sep" aria-hidden="true">{parent ? '›' : '/'}</span>
              <b aria-current="page" title={run.title}>{run.title}</b>
            </>}
          </nav>
        ) : <b>No workspace selected</b>}
      </div>
      <div className="seg view-tabs" role="tablist" aria-label="Views" data-m="hdr:seg|seg">
        {tab('orch', 'Plan', `${modifier}1`, 'layers', run ? `Plan · ${run.title}` : 'Plan')}
        {tab('work', 'Terminals', `${modifier}2`, 'terminal', terminals === undefined ? 'Terminals' : `Terminals · ${terminals} terminal${terminals === 1 ? '' : 's'}`, terminals)}
      </div>
      <span className="grow" />
      <AgentsCounter />
      <NeedsPill />
      {/* Demo mode is already labelled once, in the sidebar footer. */}
      {conn !== 'live' && conn !== 'demo' && (
        <button className={'pill conn-' + conn + (reconnecting ? ' reconnecting' : '')} title={status.hint} onClick={() => connect()}>
          {status.label}
        </button>
      )}
      <DaemonHealth />
      <span
        className="new-split"
        onBlur={(e) => { if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setNewOpen(false); }}
      >
        <button
          className="btn ghost sm new-main"
          disabled={!canSpawn}
          title={canSpawn ? NEW_ITEMS[0].hint : 'Launching needs a live daemon'}
          onClick={() => onLaunch('agent')}
        >
          <Icon name="plus" />
          Agent
        </button>
        <button
          id="new-menu-trigger"
          className="btn ghost sm new-caret"
          disabled={!canSpawn}
          aria-label="More launch options"
          aria-haspopup="menu"
          aria-expanded={newOpen}
          aria-controls="new-menu"
          onClick={() => setNewOpen((open) => !open)}
        >
          <Icon name="caret" />
        </button>
        {newOpen && (
          <div id="new-menu" className="new-menu" role="menu" aria-label="Launch">
            {NEW_ITEMS.map((item, index) => (
              <button
                key={item.kind}
                type="button"
                role="menuitem"
                data-new-item={item.kind}
                title={item.hint}
                autoFocus={index === 0}
                onClick={() => { setNewOpen(false); onLaunch(item.kind); }}
                onKeyDown={(e) => {
                  if (e.key === 'Escape') {
                    e.preventDefault();
                    setNewOpen(false);
                    document.getElementById('new-menu-trigger')?.focus();
                    return;
                  }
                  moveFocus(e, '[data-new-item]', index, NEW_ITEMS.length);
                }}
              >
                <Icon name="plus" />
                {item.label}
              </button>
            ))}
          </div>
        )}
      </span>
      {/* The Plan view's own controls (OrchView fills it): Pause, settings, fork, Land. */}
      {view === 'orch' && run && <span ref={planSlot} className="top-plan" role="group" aria-label="Plan controls" />}
    </div>
  );
}
