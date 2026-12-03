/**
 * page-focus: whenever the page changes (a session, a plan's orchestrator,
 * its Terminals, the Overview closed), the terminal on it takes the
 * keyboard, so the user can type at once without clicking into it. It never
 * takes the keyboard from a field or a dialog the user is in.
 */
import { paneMatchesTerminalFilter, usePool, type PoolState } from './store';
import { findRole, roleKey, rolePaneId } from './roles-model';

type PageState = Pick<PoolState, 'view' | 'core' | 'sessionId' | 'runId' | 'orchestratorPaneId' | 'maximizedId' | 'paneMeta' | 'terminalFilter'> & Partial<Pick<PoolState, 'roles' | 'roleShown'>>;

/** The live pane of the role page on screen, or null (not on a role page, or its pane is not live yet). */
export function roleTerminal(state: Pick<PoolState, 'view' | 'core' | 'paneMeta'> & Partial<Pick<PoolState, 'roles' | 'roleShown'>>): string | null {
  if (state.view !== 'role') return null;
  const role = findRole(state.roles ?? [], state.roleShown);
  const paneId = role ? rolePaneId(role) : undefined;
  return paneId && state.paneMeta[paneId]?.lifecycle === 'live' && state.core.has(paneId) ? paneId : null;
}

/** The pane the page on screen types into, or null (the Overview, or no terminal yet). */
export function pageTerminal(state: PageState): string | null {
  const { core } = state;
  const pick = (ids: string[]) => (ids.find((id) => id === state.maximizedId) ?? ids.find((id) => id === core.focusedId) ?? ids[0]) ?? null;
  switch (state.view) {
    case 'session':
      return pick(core.ordered().filter((pane) => pane.runId === state.sessionId).map((pane) => pane.id));
    case 'orch':
      return state.orchestratorPaneId;
    case 'role':
      return roleTerminal(state);
    case 'work':
      return pick(core.ordered()
        .filter((pane) => pane.runId === state.runId && paneMatchesTerminalFilter(state.paneMeta[pane.id], state.terminalFilter))
        .map((pane) => pane.id));
    default:
      return null;
  }
}

/**
 * What changes the page: the view, what it shows, a fresh pick of the same
 * page (`selectionRevision`) and, in the Plan view, its orchestrator
 * arriving; on a role page, its pane going live (after Starting). Empty
 * while the Overview is open.
 */
export function pageKey(state: Pick<PoolState, 'view' | 'sessionId' | 'runId' | 'orchestratorPaneId' | 'selectionRevision'> & Partial<Pick<PoolState, 'core' | 'paneMeta' | 'roles' | 'roleShown'>>): string {
  if (state.view === 'home') return '';
  if (state.view === 'role') {
    const live = state.core && state.paneMeta ? roleTerminal({ view: state.view, core: state.core, paneMeta: state.paneMeta, roles: state.roles, roleShown: state.roleShown }) : null;
    return [state.view, state.roleShown ? roleKey(state.roleShown) : '', live ?? '', state.selectionRevision].join('|');
  }
  const shown = state.view === 'session' ? state.sessionId : state.runId;
  return [state.view, shown ?? '', state.view === 'orch' ? state.orchestratorPaneId ?? '' : '', state.selectionRevision].join('|');
}

/** A field, menu or dialog the user is in keeps the keyboard. */
export function keyboardTaken(active: Element | null): boolean {
  if (!(active instanceof HTMLElement) || active === active.ownerDocument.body) return false;
  if (active.closest('.xterm')) return false;
  if (active.closest('[role="dialog"], [role="alertdialog"], [role="menu"]')) return true;
  return active.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(active.tagName);
}

/**
 * Give the page's terminal the keyboard. A terminal that mounts later (the
 * lazy terminals chunk, a pane the daemon is still binding) takes it when it
 * attaches, as the focused pane (`PaneTerm.attach`).
 */
export function focusPageTerminal(): void {
  const state = usePool.getState();
  if (state.view === 'home' || keyboardTaken(document.activeElement)) return;
  const id = pageTerminal(state);
  if (!id) return;
  const moved = state.core.focusedId !== id;
  state.core.focus(id);
  state.handles[id]?.focus();
  // The focused tile's ring follows core.focusedId.
  if (moved) usePool.setState({});
}
