import { homeExitView, usePool, type PoolState } from './store';
import { Icon } from './icons';

const MAC = typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(navigator.platform);
export const HOME_SHORTCUT = MAC ? '⌘⇧D' : 'Ctrl+Shift+D';

/** What closing the Overview returns to: "UI improvements", "UI improvements terminals" or a session. */
export function overviewDestination(state: Pick<PoolState, 'homeFrom' | 'homeTab' | 'runId' | 'runs' | 'sessionId' | 'sessions'>): string {
  const exit = homeExitView(state);
  if (exit === 'session') return state.sessions.find((session) => session.id === state.sessionId)?.title ?? 'the session';
  const plan = state.runs.find((run) => run.id === state.runId);
  if (!plan) return 'the app';
  return exit === 'work' ? `${plan.title} terminals` : plan.title;
}

/**
 * The Overview toggle: a full-width labeled button at the top of the sidebar
 * (a compact one in the top bar of the hamburger layout). On the Overview the
 * same button sits in the same spot, pressed, with collapse arrows; it names
 * where closing goes.
 */
export function OverviewButton({ pressed, compact = false }: { pressed: boolean; compact?: boolean }) {
  const destination = usePool(overviewDestination);
  const label = pressed ? `Close overview · back to ${destination}` : 'Overview: what needs you, every workspace, plan and session';
  const tip = pressed ? `Close overview · back to ${destination} (Esc)` : `Overview: what needs you, every plan and session (${HOME_SHORTCUT})`;
  return (
    <button
      type="button"
      className={'hc-ov' + (compact ? ' hc-ov-compact' : '')}
      data-m="hdr:ov|ov"
      aria-pressed={pressed}
      aria-label={label}
      aria-keyshortcuts={pressed ? 'Escape' : `${MAC ? 'Meta' : 'Control'}+Shift+D`}
      title={tip}
      onClick={() => usePool.getState().toggleHome()}
    >
      <Icon name={pressed ? 'restore' : 'expand'} />
      <span>Overview</span>
      {!compact && <span className="kbd" aria-hidden="true">{pressed ? 'Esc' : MAC ? '⌘⇧D' : 'Ctrl+⇧D'}</span>}
    </button>
  );
}
