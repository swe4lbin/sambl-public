/**
 * daemon-auth: the daemon API's token and protocol version (docs/daemon-ops.md,
 * "Security model").
 *
 * Every route but `GET /health` wants the per-install token. The desktop
 * shell puts it in `window.__SAMBL_DAEMON_TOKEN__` before the page loads; a
 * browser tab on the dev server gets it from a `?token=` link
 * (`sambl daemon ui-url`) and keeps it for the tab's session. Requests carry
 * it as the `token` query parameter, not a header: `EventSource` cannot send
 * headers, and a header needs a CORS preflight that daemons from before the
 * token refuse, while they ignore an unknown parameter.
 */

declare global {
  interface Window {
    __SAMBL_DAEMON_TOKEN__?: string;
  }
}

/** Must match `sambl_wire::PROTOCOL_VERSION` (daemon-auth.test.ts checks). */
export const PROTOCOL_VERSION = 2;

/** Response header naming the daemon's protocol version. */
export const PROTOCOL_HEADER = 'X-Sambl-Protocol';

const SESSION_KEY = 'sambl:daemon-token';

/** The daemon's API token, or null when this window has none. */
export function daemonToken(): string | null {
  if (typeof window === 'undefined') return null;
  if (window.__SAMBL_DAEMON_TOKEN__) return window.__SAMBL_DAEMON_TOKEN__;
  const fromLink = new URLSearchParams(window.location.search).get('token');
  try {
    if (fromLink) window.sessionStorage.setItem(SESSION_KEY, fromLink);
    return fromLink || window.sessionStorage.getItem(SESSION_KEY);
  } catch {
    return fromLink || null;
  }
}

/** `base` + `path` with the token parameter, when there is a token. */
export function daemonUrl(base: string, path: string): string {
  const token = daemonToken();
  if (!token) return `${base}${path}`;
  return `${base}${path}${path.includes('?') ? '&' : '?'}token=${encodeURIComponent(token)}`;
}

const RESTART_HINT = 'restart the daemon so it runs the current build: `sambl daemon stop`, then `sambl daemon start` (or scripts\\restart-sambl.cmd)';

/** Why this window cannot talk to a daemon of protocol `daemon`; null when it can. */
export function protocolMismatch(daemon: number, client = PROTOCOL_VERSION): string | null {
  if (daemon === client) return null;
  return daemon < client
    ? `the daemon is too old: it speaks protocol ${daemon}, this window protocol ${client}; ${RESTART_HINT}`
    : `the daemon is too new: it speaks protocol ${daemon}, this window protocol ${client}; reload the window, or rebuild it from the daemon's build`;
}

/** The daemon's protocol version from a response, null from a daemon before the handshake. */
function responseProtocol(res: Response): number | null {
  const raw = res.headers?.get?.(PROTOCOL_HEADER);
  const n = raw == null ? NaN : Number(raw);
  return Number.isInteger(n) ? n : null;
}

async function errorText(res: Response): Promise<string> {
  try {
    const text = await res.text();
    try {
      const json: unknown = JSON.parse(text);
      if (json && typeof json === 'object' && 'error' in json && typeof json.error === 'string') return json.error;
    } catch { /* not JSON */ }
    return text;
  } catch {
    return '';
  }
}

/**
 * Throw the reason a daemon response is unusable: another protocol version
 * (the store shows "protocol version" errors as a handshake mismatch), a
 * refused token, or an HTTP error with the daemon's own message. A daemon
 * from before the handshake is served as before; its 400s get a hint that it
 * may be older than this window.
 */
export async function checkDaemonResponse(res: Response, what: string): Promise<void> {
  const theirs = responseProtocol(res);
  const mismatch = theirs === null ? null : protocolMismatch(theirs);
  if (mismatch) throw new Error(`protocol version: ${mismatch}`);
  if (res.ok) return;
  const error = await errorText(res);
  if (res.status === 401) {
    throw new Error(`the daemon rejected this window's API token (${error.split(':')[0] || 'unauthorized'}): open Sambl from the desktop window, or a browser tab from \`sambl daemon ui-url\``);
  }
  if (res.status === 409) throw new Error(`protocol version: ${error}`);
  if (res.status === 400 && theirs === null) {
    throw new Error(`${what} ${res.status}: ${error}; the daemon predates the protocol handshake, so it may not know this command: ${RESTART_HINT}`);
  }
  throw new Error(error ? `${what} ${res.status}: ${error}` : `${what} ${res.status}`);
}
