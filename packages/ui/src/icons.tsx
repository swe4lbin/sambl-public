import type { Conn } from './store';

/** Settings cog, shared by the Plan header and the sidebar plan row. */
export const GEAR_PATH = 'M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2ZM12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6Z';

/** Pause (two bars) and resume (play), shared by the Plan header, Home cards and the sidebar. */
export const PAUSE_PATH = 'M9 6.5v11M15 6.5v11';
export const RESUME_PATH = 'M8.5 6.2v11.6L17.5 12Z';

/** Open book: workspace knowledge, on the sidebar workspace row and the knowledge panel. */
export const BOOK_PATH = 'M12 6.5C10.3 5.2 8 4.5 4.5 4.5v13c3.5 0 5.8.7 7.5 2 1.7-1.3 4-2 7.5-2v-13c-3.5 0-5.8.7-7.5 2Zm0 0v13';

/** Fork: one plan splitting in two, for Fork plan and the "forked from" chip. */
export const FORK_PATH = 'M7 4.5a2 2 0 1 0 0 4 2 2 0 0 0 0-4ZM17 4.5a2 2 0 1 0 0 4 2 2 0 0 0 0-4ZM12 15.5a2 2 0 1 0 0 4 2 2 0 0 0 0-4ZM7 8.5V10a2.5 2.5 0 0 0 2.5 2.5h5A2.5 2.5 0 0 0 17 10V8.5M12 12.5v3';

export type AppIconName = 'menu' | 'brief' | 'plus' | 'expand' | 'restore' | 'close' | 'caret' | 'gear' | 'pause' | 'resume' | 'land' | 'branch' | 'book' | 'pencil' | 'fork' | 'moon' | 'search' | 'terminal' | 'wake' | 'layers' | 'chevron' | 'role';

const APP_ICON_PATHS: Record<AppIconName, string> = {
  menu: 'M4 7h16M4 12h16M4 17h16',
  brief: 'M7 5h10M7 9h10M7 13h7M7 17h5',
  plus: 'M12 5v14M5 12h14',
  expand: 'M9 4H4v5M15 4h5v5M9 20H4v-5M15 20h5v-5',
  restore: 'M4 9h5V4M20 9h-5V4M4 15h5v5M20 15h-5v5',
  close: 'm7 7 10 10M17 7 7 17',
  caret: 'm7 10 5 5 5-5',
  gear: GEAR_PATH,
  pause: PAUSE_PATH,
  resume: RESUME_PATH,
  land: 'M12 4v10M7.5 9.5 12 14l4.5-4.5M5 19h14',
  branch: 'M7 4v16M17 4v3a6 6 0 0 1-6 6H7',
  book: BOOK_PATH,
  pencil: 'M4.5 19.5h4l10-10-4-4-10 10v4ZM13 7l4 4',
  fork: FORK_PATH,
  /* Terminals (v4): a sleeping pane, the palette search, a terminal, wake. */
  moon: 'M19 14.5A7.5 7.5 0 0 1 9.5 5a7.5 7.5 0 1 0 9.5 9.5Z',
  search: 'M10.5 4.5a6 6 0 1 0 0 12 6 6 0 0 0 0-12ZM15 15l4.5 4.5',
  terminal: 'M4.5 5.5h15v13h-15zM8 9.5l2.5 2.5L8 14.5M12.5 14.5h4',
  wake: 'M12 4v3M12 17v3M4 12h3M17 12h3M6.3 6.3l2.2 2.2M15.5 15.5l2.2 2.2M6.3 17.7l2.2-2.2M15.5 8.5l2.2-2.2',
  /* Plan view (v6): the Plan tab (stacked steps) and a breadcrumb or "more" chevron. */
  layers: 'M12 4 20 8.5 12 13 4 8.5ZM4 13l8 4.5 8-4.5',
  chevron: 'm10 7 5 5-5 5',
  /** A standing role (ADR-008): a diamond, as in the roles mockup. */
  role: 'M12 4.5 19.5 12 12 19.5 4.5 12Z',
};

export function Icon({ name }: { name: AppIconName }) {
  return (
    <svg className="icon" viewBox="0 0 24 24" aria-hidden="true">
      <path d={APP_ICON_PATHS[name]} fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

/** One wording for connection state everywhere: the status never lies. */
export function connStatus(conn: Conn, reason: string | null, reconnecting = false): { label: string; hint: string } {
  if (conn === 'live') return { label: '● live', hint: 'Daemon connected — click to reconnect' };
  if (conn === 'demo') return { label: '◆ demo', hint: 'Demo board (?demo=1) — click to reach for the daemon' };
  if (conn === 'boot') return { label: '… boot', hint: 'Reaching for the daemon…' };
  if (conn === 'offline' && reconnecting) {
    return { label: '↻ reconnecting', hint: 'Lost the daemon (' + (reason ?? 'unreachable') + '); reconnecting on its own, a crashed daemon is restarted within seconds — click to retry now' };
  }
  // Up but unusable: retrying alone will not help, so say what is wrong.
  if (reason?.startsWith('handshake mismatch')) return { label: '⚠ version mismatch', hint: 'Daemon ' + reason + ' — click to retry' };
  if (reason?.includes('API token')) return { label: '⚠ no access', hint: 'Daemon: ' + reason + ' — click to retry' };
  return { label: '○ offline', hint: 'Daemon offline: ' + (reason ?? 'unreachable') + ' — click to retry' };
}
