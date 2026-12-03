import { memo, Suspense, useEffect, useState } from 'react';
import { mainView, usePool, type HomeTab, type ViewMode } from './store';
import { isMod } from './pool-core';
import { NeedsAnnouncer, NeedsDrawer } from './NeedsDrawer';
import { Sidebar } from './Sidebar';
import { Palette } from './Palette';
import { TerminalPeek } from './TerminalPeek';
import { PauseError } from './PauseControl';
import { CreateWorkspace } from './CreateWorkspace';
import { LaunchModal } from './LaunchModal';
import { ForkPlanHost } from './ForkPlanDialog';
import { SessionView } from './SessionView';
import { RoleView } from './RoleView';
import { TopBar } from './TopBar';
import { TitleBar } from './TitleBar';
import { OrchView } from './OrchView';
import { TerminalsStatusBar, WorkFilterBar, useVisiblePaneCount } from './WorkFilterBar';
import { LazyBoard } from './terminals-lazy';
import { Overview } from './Overview';
import { ErrorBoundary, retryableLazy } from './ErrorBoundary';
import { platformNotificationApi, startWaitingNotifications } from './notify';
import { briefIdFromPath, parseDeepLink } from './deep-links';
import { startPhonePush } from './push';
import { PhoneApp, useIsPhone } from './PhoneApp';
import { focusPageTerminal, pageKey } from './page-focus';
import './app.css';
// The Overview's rules follow the shell's, as in the mockup's cascade.
import './home.css';
import './overview.css';
import './terminals.css';

// Rarely opened dialogs load on first open; a null fallback keeps a fast load from flashing.
// A chunk that failed to load shows in its boundary, whose Retry imports it again.
const SettingsModal = retryableLazy(() => import('./SettingsModal').then((m) => ({ default: m.SettingsModal })));
const KnowledgePanel = retryableLazy(() => import('./KnowledgePanel').then((m) => ({ default: m.KnowledgePanel })));

// The shell re-renders for its own state (dialogs); the views below
// read the store themselves and take no props that change, so they skip it.
const MemoSidebar = memo(Sidebar);
const MemoOverview = memo(Overview);
const MemoSessionView = memo(SessionView);
const MemoRoleView = memo(RoleView);
const MemoOrchView = memo(OrchView);
const MemoBoard = memo(LazyBoard);
const MemoTopBar = memo(TopBar);

/** Mod+1 = Plan, Mod+2 = Terminals; on the Overview, Plans and Terminals. */
const VIEWS: ViewMode[] = ['orch', 'work'];
const HOME_TABS: HomeTab[] = ['plans', 'terminals'];

/*
 * Shell: titlebar (draggable) + sidebar + main column, and the Overview layer
 * over both. Main is the toolbar (with the live-agents counter and the
 * needs-you pill), then the active view: Plan, Terminals or a session. The
 * Overview lies over the view it opened from, which stays mounted (no xterm
 * remount, no scrollback loss). Board retains worker terminals throughout;
 * the active terminal surface owns the orchestrator xterm. What needs the
 * user lives in the pill's drawer and inline in the Plan view.
 */
/** Run `open` once connected (live or demo). Returns a cancel while it waits. */
function whenConnected(open: () => void): (() => void) | undefined {
  const ready = (state: ReturnType<typeof usePool.getState>) => state.conn === 'live' || state.conn === 'demo';
  if (ready(usePool.getState())) { open(); return undefined; }
  const stop = usePool.subscribe((state) => {
    if (!ready(state)) return;
    stop();
    open();
  });
  return stop;
}

/** Open the brief the page's path names, once connected; the path then goes back to /. Returns a cancel. */
export function openBriefLink(): (() => void) | undefined {
  const briefId = typeof location === 'undefined' ? null : briefIdFromPath(location.pathname);
  if (!briefId) return undefined;
  return whenConnected(() => {
    usePool.getState().focusBrief(briefId);
    history.replaceState(history.state, '', `/${location.search}${location.hash}`);
  });
}

/** The desktop shell's deep-link plugin event: each OS-level `sambl://` link opened while the app runs. */
const DEEP_LINK_EVENT = 'deep-link://new-url';

/**
 * OS-level `sambl://brief/<id>` and step (`sambl://run/<id>?step=<s>`) links in the desktop app (tauri-plugin-deep-link):
 * the one that started it, then each one opened while it runs (a second
 * launch forwards its link), opened in context once connected. Returns a cancel.
 */
export function openShellDeepLinks(): (() => void) | undefined {
  if (!(globalThis as unknown as { isTauri?: boolean }).isTauri) return undefined;
  let closed = false;
  const stops: (() => void)[] = [];
  const open = (urls: unknown) => {
    if (closed || !Array.isArray(urls)) return;
    for (const url of urls) {
      const route = typeof url === 'string' ? parseDeepLink(url) : null;
      const briefId = route?.briefId;
      const step = route?.runId && route.stepId ? { runId: route.runId, stepId: route.stepId } : null;
      const stop = briefId ? whenConnected(() => usePool.getState().focusBrief(briefId))
        : step ? whenConnected(() => usePool.getState().openStepView(step.runId, step.stepId)) : undefined;
      if (stop) stops.push(stop);
    }
  };
  void import('@tauri-apps/api/core')
    .then(({ invoke }) => invoke<string[] | null>('plugin:deep-link|get_current'))
    .then(open)
    .catch(() => { /* no plugin: nothing to open */ });
  void import('@tauri-apps/api/event')
    .then(({ listen }) => listen<string[]>(DEEP_LINK_EVENT, (event) => open(event.payload)))
    .then((stop) => { if (closed) stop(); else stops.push(stop); })
    .catch(() => {});
  return () => { closed = true; stops.forEach((stop) => stop()); };
}

export function App() {
  const connect = usePool((s) => s.connect);
  const phone = useIsPhone();

  // Live data: demo seed behind `?demo=1`, else daemon snapshot + stream.
  useEffect(() => connect(), [connect]);
  // A paired phone: tell the daemon when the app is in front (no push then), open briefs from notification taps.
  useEffect(() => startPhonePush(), []);
  // Desktop notifications for agents that finished their turn and new briefs (Settings decide which).
  useEffect(() => {
    const api = platformNotificationApi();
    return api ? startWaitingNotifications(api) : undefined;
  }, []);
  // A /brief/<id> link (phone push, shared link): opened in context once the first snapshot is in.
  useEffect(() => openBriefLink(), []);
  // An OS-level sambl://brief/<id> link in the desktop app.
  useEffect(() => openShellDeepLinks(), []);

  // Below the phone breakpoint: tabs instead of the desktop shell, which is unchanged above it.
  return phone ? <PhoneApp /> : <DesktopShell />;
}

function DesktopShell() {
  const view = usePool(mainView);
  const overview = usePool((s) => s.view === 'home');
  const setView = usePool((s) => s.setView);
  const core = usePool((s) => s.core);
  const sideOpen = usePool((s) => s.sideOpen);
  const runId = usePool((s) => s.runId);
  const commandError = usePool((s) => s.commandError);
  const settingsOpen = usePool((s) => s.settingsOpen);
  // The New session dialog opens from the toolbar, the board, the sidebar and the palette.
  const launchKind = usePool((s) => s.launchKind);
  const setLaunchKind = usePool((s) => s.setLaunch);
  const knowledgeOpen = usePool((s) => !!s.knowledgeWorkspace);
  const visiblePaneCount = useVisiblePaneCount();
  // The top bar's slot for the Plan view's own controls (Pause, settings, Land): OrchView renders them into it.
  const [planSlot, setPlanSlot] = useState<HTMLElement | null>(null);
  // A new page with a terminal on it (a session, a plan, Terminals, the Overview closed) types into it at once.
  const page = usePool(pageKey);
  useEffect(() => {
    if (!page) return;
    focusPageTerminal();
    // Once more after the next paint, for views that mount their terminal a commit later.
    const frame = requestAnimationFrame(focusPageTerminal);
    return () => cancelAnimationFrame(frame);
  }, [page]);

  // Window controls (Tauri frameless window). Safe to call on web (no-op).
  const handleMinimize = async () => {
    if (!(globalThis as unknown as { isTauri?: boolean }).isTauri) return;
    try {
      const { getCurrentWindow } = await import('@tauri-apps/api/window');
      await getCurrentWindow().minimize();
    } catch { /* web or error */ }
  };
  const handleMaximize = async () => {
    if (!(globalThis as unknown as { isTauri?: boolean }).isTauri) return;
    try {
      const { getCurrentWindow } = await import('@tauri-apps/api/window');
      await getCurrentWindow().toggleMaximize();
    } catch { /* web or error */ }
  };
  const handleClose = async () => {
    if (!(globalThis as unknown as { isTauri?: boolean }).isTauri) return;
    try {
      const { getCurrentWindow } = await import('@tauri-apps/api/window');
      await getCurrentWindow().close();
    } catch { /* web or error */ }
  };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const key = e.key.toLowerCase();
      const target = e.target as HTMLElement;
      const isEditable = ['INPUT', 'TEXTAREA'].includes(target.tagName) || target.isContentEditable;
      if (e.key === 'F5' || (e.key === 'Backspace' && !isEditable) || (isMod(e) && ['r', 'p', 'f', '=', '+', '-', '0'].includes(key))) {
        e.preventDefault();
        return;
      }
      if (!isMod(e)) return;
      if (e.key >= '1' && e.key <= '2' && !e.shiftKey && !e.altKey) {
        e.preventDefault();
        // Within the current scope: the Overview's Plans | Terminals, or the plan's Plan | Terminals.
        const state = usePool.getState();
        if (state.view === 'home') state.setHomeTab(HOME_TABS[+e.key - 1]);
        else setView(VIEWS[+e.key - 1]);
      }
      if (e.key === ']' || e.key === '[') {
        e.preventDefault();
        core.focusNext(e.key === ']' ? 1 : -1);
        const id = core.focusedId;
        if (id) usePool.getState().focusPane(id);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [setView, core]);

  // Mod+Shift+D opens or closes the Overview (plain Ctrl+D stays terminal EOF). Captured on window so a focused xterm never also receives it.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!isMod(e) || !e.shiftKey || e.altKey || (e.code !== 'KeyD' && e.key.toLowerCase() !== 'd')) return;
      e.preventDefault();
      e.stopPropagation();
      usePool.getState().toggleHome();
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, []);

  // Esc closes the Overview, unless a dialog or the drawer is open (they close first) or a terminal has the key.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented) return;
      const state = usePool.getState();
      if (state.view !== 'home' || state.needsOpen || state.paletteOpen || state.settingsOpen || state.launchKind || state.workspaceOpen || state.knowledgeWorkspace) return;
      const target = e.target instanceof HTMLElement ? e.target : null;
      if (target?.closest('.xterm, input, textarea, select, [role="dialog"]')) return;
      e.preventDefault();
      state.leaveHome();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  return (
    <div className="shell">
      <TitleBar controls={{ onMinimize: handleMinimize, onMaximize: handleMaximize, onClose: handleClose }} />
      <div className={'app' + (sideOpen ? ' side-open' : '')} data-view={overview ? 'home' : view}>
        {/* The Overview covers the main panel: the sidebar stays in reach beside it, the main panel laid out underneath (the way back). */}
        <ErrorBoundary name="Sidebar"><MemoSidebar /></ErrorBoundary>
        <div className="main" data-v={view} inert={overview}>
          <ErrorBoundary name="Toolbar"><MemoTopBar onLaunch={setLaunchKind} terminals={visiblePaneCount} planSlot={setPlanSlot} /></ErrorBoundary>
          {commandError && (
            <div className="command-error" role="alert">{commandError}</div>
          )}
          {/* A palette pause/resume that failed: the Plan header shows it in the Plan view, this everywhere else. */}
          {runId && view !== 'orch' && <PauseError runId={runId} source="palette" className="command-error pause-error" />}
          {view === 'work' && <WorkFilterBar />}
          {view === 'session' && <ErrorBoundary name="Session view"><MemoSessionView /></ErrorBoundary>}
          {view === 'role' && <ErrorBoundary name="Role page"><MemoRoleView /></ErrorBoundary>}
          <div className="orch-slot" hidden={view !== 'orch'}>
            <ErrorBoundary name="Plan view"><MemoOrchView barSlot={planSlot} /></ErrorBoundary>
          </div>
          <ErrorBoundary name="Terminals"><MemoBoard onLaunch={setLaunchKind} /></ErrorBoundary>
          {view === 'work' && <TerminalsStatusBar />}
        </div>
        <ErrorBoundary name="Overview"><MemoOverview /></ErrorBoundary>
        <ErrorBoundary name="Needs"><NeedsDrawer /></ErrorBoundary>
        <NeedsAnnouncer />
        {settingsOpen && <ErrorBoundary name="Settings" onRetry={SettingsModal.retry}><Suspense fallback={null}><SettingsModal.Component /></Suspense></ErrorBoundary>}
        {knowledgeOpen && <ErrorBoundary name="Knowledge" onRetry={KnowledgePanel.retry}><Suspense fallback={null}><KnowledgePanel.Component /></Suspense></ErrorBoundary>}
        <Palette />
        <TerminalPeek />
        <CreateWorkspace />
        <ForkPlanHost />
        {launchKind && <LaunchModal kind={launchKind} onClose={() => setLaunchKind(null)} />}
      </div>
    </div>
  );
}