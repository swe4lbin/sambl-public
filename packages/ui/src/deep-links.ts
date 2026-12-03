/**
 * deep-links: `sambl://run/<id>?view=<v>&pane=<p>&step=<s>`, `sambl://brief/<id>`
 * and `sambl://home` parsing/formatting; the web UI's `/brief/<id>` path
 * (a phone push or a shared link) is the same brief link. Pure module — the shell (Tauri/Electron/web) hands URLs
 * here and routes the result. Unknown views fall back to `work`, never to an
 * error screen; the removed `status` view opens `work` filtered to agents, and
 * the removed dashboard (`view=dashboard|plans|agents`, `sambl://dashboard`)
 * opens Home.
 */
import type { TerminalFilter, ViewMode } from './store';

export type DeepView = ViewMode;

export interface DeepRoute {
  /** null only for Home links, which name no plan. */
  runId: string | null;
  view: DeepView;
  paneId: string | null;
  /** Set only for legacy links whose view implied a Terminals filter. */
  terminalFilter?: TerminalFilter;
  /** A brief link: open it in context (store focusBrief). runId is null; the brief names its plan. */
  briefId?: string;
  /** A step of the plan: open it in the Plan view's step view (store openStepView). */
  stepId?: string;
}

const BRIEF_PATH = /^\/*brief\/([^/?#]+)\/?$/;

/** The brief a web path names (`/brief/<id>`), else null. */
export function briefIdFromPath(pathname: string): string | null {
  const match = BRIEF_PATH.exec(pathname);
  if (!match) return null;
  try {
    return decodeURIComponent(match[1]) || null;
  } catch {
    return null;
  }
}

/** View ids of the dashboard that Home replaced. */
const LEGACY_HOME_VIEWS = new Set(['home', 'dashboard', 'overview', 'plans', 'agents']);

/**
 * Untrusted view ids (deep links, stored values) resolve to a current view.
 * The removed Status view becomes the Terminals view filtered to agents; the
 * removed dashboard and its lenses become Home.
 */
export function resolveView(raw: string | null | undefined): { view: ViewMode; terminalFilter?: TerminalFilter } {
  if (raw === 'orch' || raw === 'work') return { view: raw };
  if (raw === 'status') return { view: 'work', terminalFilter: 'agents' };
  if (raw && LEGACY_HOME_VIEWS.has(raw)) return { view: 'home' };
  return { view: 'work' };
}

export function parseDeepLink(url: string): DeepRoute | null {
  let u: URL;
  try {
    u = new URL(url);
  } catch {
    return null;
  }
  if (u.protocol !== 'sambl:') return null;
  const path = u.pathname.replace(/^\/+|\/+$/g, '');
  // `sambl://home` parses as host === 'home'; `sambl:///home` as a path.
  const top = (u.host || path).toLowerCase();
  if ((top === 'home' || top === 'dashboard') && (!u.host || !path)) return { runId: null, view: 'home', paneId: null };
  // `sambl://brief/<id>` parses as host === 'brief'; `sambl:///brief/<id>` as a path.
  const briefId = u.host === 'brief' ? briefIdFromPath(`brief/${path}`) : !u.host ? briefIdFromPath(path) : null;
  if (briefId) return { runId: null, view: 'home', paneId: null, briefId };
  const m = path.match(/^run\/([^/]+)$/);
  // `sambl://run/<id>` parses as host === 'run'; accept both shapes.
  const id = m ? m[1] : u.host === 'run' ? path : '';
  if (!id) return null;
  const { view, terminalFilter } = resolveView(u.searchParams.get('view'));
  const pane = u.searchParams.get('pane');
  const step = u.searchParams.get('step');
  return {
    runId: id,
    view,
    paneId: pane || null,
    ...(terminalFilter ? { terminalFilter } : {}),
    ...(step ? { stepId: step } : {}),
  };
}

export function formatDeepLink(r: DeepRoute): string {
  if (r.briefId) return `sambl://brief/${encodeURIComponent(r.briefId)}`;
  if (!r.runId) return 'sambl://home';
  const q = new URLSearchParams({ view: r.view });
  if (r.paneId) q.set('pane', r.paneId);
  if (r.stepId) q.set('step', r.stepId);
  return `sambl://run/${r.runId}?${q.toString()}`;
}
