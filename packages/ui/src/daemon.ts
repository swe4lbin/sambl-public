/**
 * daemon: HTTP client for the `sambld serve-http` sidecar.
 * Same verbs as the CLI (`snapshot`, `session`, `plan`, …) over
 * `GET /snapshot`, `GET /stream`, `POST /cmd`. No mock data here —
 * demo seeding lives in the store behind `?demo=1` only.
 */
import type { Snapshot } from './wire/snapshot';
import { liveStream, type OutputChunk, type OutputSubscription, type StreamHandlers } from './live-stream';
import { checkDaemonResponse, daemonUrl } from './daemon-auth';

export type { StreamHandlers } from './live-stream';

let rpcId = 0;

const DEFAULT_DAEMON = 'http://127.0.0.1:4499';

/**
 * `?daemon=` override, loopback only. Never let a crafted link point the UI
 * (its keystrokes and its API token) at a remote host.
 * Plain `http:` to `127.0.0.1` or `localhost`: sambld serves HTTP on IPv4
 * `127.0.0.1` only (no TLS, no `[::1]`), and the desktop shell's CSP
 * (`apps/shell/tauri.conf.json` `connect-src`) allows exactly these hosts.
 */
export function parseDaemonOverride(raw: string | null): string | null {
  if (!raw) return null;
  try {
    const url = new URL(raw);
    if (url.protocol !== 'http:') return null;
    if (!['127.0.0.1', 'localhost'].includes(url.hostname)) return null;
    return `${url.protocol}//${url.host}`;
  } catch {
    return null;
  }
}

/**
 * A page the daemon's remote listener served: it authenticates with its
 * paired device's cookie, not the loopback API token, so a 401 means the
 * device is no longer paired.
 */
function remotePage(): boolean {
  return typeof document !== 'undefined' && !!document.querySelector('meta[name="sambl-remote"]');
}

export function daemonBase(): string {
  // A page the daemon's remote listener served talks to that daemon only.
  if (remotePage()) return window.location.origin;
  return parseDaemonOverride(new URLSearchParams(window.location.search).get('daemon')) ?? DEFAULT_DAEMON;
}

/** A remote page's device token was refused (revoked, expired, never paired): back to pairing. */
export class UnpairedError extends Error {
  constructor(what: string) {
    super(`${what}: this device is not paired`);
    this.name = 'UnpairedError';
  }
}

/** The window event a refused device token raises (remote.ts listens). */
export const UNPAIRED_EVENT = 'sambl:unpaired';

function refused(what: string): UnpairedError {
  if (typeof window !== 'undefined') window.dispatchEvent(new Event(UNPAIRED_EVENT));
  return new UnpairedError(what);
}

export function isDemo(): boolean {
  return new URLSearchParams(window.location.search).get('demo') === '1';
}

/**
 * The daemon's default snapshot is the recent view (`omitted` lists what it
 * left out); `full` also returns archived runs' details and every message.
 */
export async function fetchSnapshot(base: string, options: { full?: boolean } = {}): Promise<Snapshot> {
  const url = daemonUrl(base, `/snapshot${options.full ? '?full=1' : ''}`);
  // A phone's request can sit on a connection that died without a reset: give up, and the store reconnects.
  if (remotePage()) {
    await probeLink(base);
    return (await fetchWithDeadlines(url, SNAPSHOT_DEADLINES, checkSnapshotResponse)) as Snapshot;
  }
  const res = await fetch(url);
  await checkSnapshotResponse(res);
  return (await res.json()) as Snapshot;
}

// The first snapshot of a (re)connect is where a protocol mismatch shows.
async function checkSnapshotResponse(res: Response): Promise<void> {
  if (res.status === 401 && remotePage()) throw refused('snapshot');
  await checkDaemonResponse(res, 'snapshot');
}

/**
 * How long a remote page waits for `/snapshot`: its answer may wait for a
 * busy daemon lock (seconds, rarely tens of them), and its body of tens of
 * MB takes half a minute on a phone link, so the deadlines are on silence,
 * not on the whole download.
 */
export const SNAPSHOT_DEADLINES = { answerMs: 30_000, stallMs: 15_000 };

/** `probeLink`: tries, and how long each waits. */
export const PROBE = { tries: 6, timeoutMs: 3_000 };

/**
 * Before a phone's snapshot: a request the remote listener answers without
 * the daemon lock (HEAD of a static file, which the service worker lets
 * through). The browser sends a request on an idle keep-alive connection,
 * and after a dead link those are dead too: each try that gets no answer is
 * aborted, which closes its connection, so the snapshot after a good try
 * does not wait out its 30 s deadline on a dead one. Throws when no try is
 * answered, or at once on a network error.
 */
export async function probeLink(base: string, { tries, timeoutMs } = PROBE): Promise<void> {
  for (let i = 0; i < tries; i++) {
    const abort = new AbortController();
    const timer = setTimeout(() => abort.abort(), timeoutMs);
    try {
      await fetch(`${base}/manifest.webmanifest`, { method: 'HEAD', cache: 'no-store', signal: abort.signal });
      return;
    } catch (e) {
      if (!abort.signal.aborted) throw e;
    } finally {
      clearTimeout(timer);
    }
  }
  throw new Error(`no answer from Sambl in ${tries} tries of ${Math.round(timeoutMs / 1000)} s`);
}

/**
 * GET `url` and parse its JSON body, aborting when no answer (status and
 * headers) came within `answerMs` or the body then sent nothing for
 * `stallMs`. Throws a timeout naming which.
 */
export async function fetchWithDeadlines(
  url: string,
  { answerMs, stallMs }: { answerMs: number; stallMs: number },
  check: (res: Response) => Promise<void> = async () => {},
): Promise<unknown> {
  const abort = new AbortController();
  let timedOut: string | null = null;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const arm = (ms: number, what: string) => {
    if (timer !== undefined) clearTimeout(timer);
    timer = setTimeout(() => {
      timedOut = what;
      abort.abort();
    }, ms);
  };
  const path = url.replace(/^[a-z]+:\/\/[^/]+/i, '').replace(/\?.*$/, '');
  arm(answerMs, `no answer from Sambl to ${path} in ${Math.round(answerMs / 1000)} s`);
  try {
    const res = await fetch(url, { signal: abort.signal });
    await check(res);
    if (!res.body) return await res.json();
    // Watch the body arrive: every chunk re-arms the stall deadline.
    const reader = res.body.getReader();
    const stall = `${path} stalled: nothing from Sambl for ${Math.round(stallMs / 1000)} s`;
    const watched = new ReadableStream<Uint8Array>({
      async pull(controller) {
        arm(stallMs, stall);
        const { done, value } = await reader.read();
        if (done) controller.close();
        else controller.enqueue(value);
      },
      cancel: (reason) => reader.cancel(reason),
    });
    return await new Response(watched).json();
  } catch (e) {
    if (timedOut) throw new Error(timedOut);
    throw e;
  } finally {
    if (timer !== undefined) clearTimeout(timer);
  }
}

/** `GET /health`: the daemon's liveness, version and protocol (no token needed). */
export interface DaemonHealth {
  version?: string;
  protocol_version?: number;
  pid?: number;
  /** Background threads past their heartbeat limit; empty when healthy. */
  stalled?: string[];
}

/** The daemon's health, for the top bar's popover; throws when it does not answer. */
export async function fetchHealth(base: string): Promise<DaemonHealth> {
  const res = await fetch(daemonUrl(base, '/health'));
  if (!res.ok) throw new Error(`health ${res.status}`);
  return (await res.json()) as DaemonHealth;
}

/**
 * How long `postCmd` waits for the daemon's answer, by command kind. A
 * stalled connection must not leave a brief "Answered by you" forever.
 * Commands that may rightly take minutes (landing, pruning worktrees,
 * starting agents) wait as long as it takes (0).
 */
export const CMD_TIMEOUT_MS = 60_000;
const CMD_TIMEOUTS: Readonly<Record<string, number>> = {
  'brief-answer': 15_000,
  'message-send': 15_000,
  'run-land': 0,
  'worktree-prune': 0,
  'session-create': 0,
  'run-create': 0,
  // Creates a plan branch and worktree per repo.
  'run-fork': 0,
};

/** The daemon did not answer a command in time; it may or may not have run it. Safe to try again. */
export class CmdTimeoutError extends Error {
  readonly retryable = true;
  constructor(kind: string, ms: number) {
    super(`No answer from the daemon within ${Math.round(ms / 1000)} s${kind ? ` (${kind})` : ''}. Check the connection and try again.`);
    this.name = 'CmdTimeoutError';
  }
}

/**
 * `requestId` is the command's idempotency key (`request_id`, replay.rs): the daemon applies it
 * once, and a resend under the same key gets the first try's answer. A JSON-RPC error is thrown
 * with its code as `rpcCode` (phone-model.ts `refusedByDaemon`).
 */
export async function postCmd(base: string, params: unknown, init: { keepalive?: boolean; timeoutMs?: number; requestId?: string } = {}): Promise<unknown> {
  const kind = params !== null && typeof params === 'object' && typeof (params as Record<string, unknown>).kind === 'string'
    ? (params as Record<string, string>).kind
    : '';
  const timeoutMs = init.timeoutMs ?? CMD_TIMEOUTS[kind] ?? CMD_TIMEOUT_MS;
  if (!timeoutMs) return sendCmd(base, params, init);
  const abort = new AbortController();
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<never>((_, reject) => {
    timer = setTimeout(() => {
      abort.abort();
      reject(new CmdTimeoutError(kind, timeoutMs));
    }, timeoutMs);
  });
  try {
    return await Promise.race([sendCmd(base, params, init, abort.signal), timeout]);
  } finally {
    clearTimeout(timer);
  }
}

async function sendCmd(base: string, params: unknown, init: { keepalive?: boolean; requestId?: string }, signal?: AbortSignal): Promise<unknown> {
  const n = ++rpcId;
  const trace = `t-ui-${Date.now().toString(36)}-${n}`;
  // `session-send` requires a per-command trace; stamp the envelope's so
  // UI callers (including xterm auto-replies routed through LineEdit)
  // never hit a missing-field 400.
  const stamped =
    params !== null && typeof params === 'object' &&
    (params as Record<string, unknown>).kind === 'session-send' &&
    (params as Record<string, unknown>).trace_id === undefined
      ? { ...(params as Record<string, unknown>), trace_id: trace }
      : params;
  const res = await fetch(daemonUrl(base, '/cmd'), {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ jsonrpc: '2.0', id: n, method: 'cmd', params: stamped, trace_id: trace, ...(init.requestId ? { request_id: init.requestId } : {}) }),
    ...(init.keepalive ? { keepalive: true } : {}),
    ...(signal ? { signal } : {}),
  });
  if (res.status === 401 && remotePage()) throw refused('cmd');
  await checkDaemonResponse(res, 'cmd');
  const json: unknown = await res.json();
  if (json && typeof json === 'object' && 'error' in json && json.error) {
    const error = json.error;
    const message = error && typeof error === 'object' && 'message' in error && typeof error.message === 'string'
      ? error.message
      : 'cmd failed';
    const code = error && typeof error === 'object' && 'code' in error && typeof error.code === 'number' ? error.code : undefined;
    throw Object.assign(new Error(message), code === undefined ? {} : { rpcCode: code });
  }
  return json;
}
export interface TailResult {
  tail: string;
  cursor: number;
  truncated: boolean;
  alive: boolean;
}

interface RpcResult {
  result?: TailResult;
  error?: { message?: string };
}

export async function tailSession(base: string, agentId: string, maxBytes = 32768, after?: number): Promise<TailResult> {
  const res = (await postCmd(base, {
    kind: 'session-tail', agent_id: agentId, max_bytes: maxBytes, ...(after === undefined ? {} : { after }),
  })) as RpcResult;
  if (!res || res.error || !res.result) throw new Error(res?.error?.message ?? 'no scrollback');
  return res.result;
}

export async function resizeSession(base: string, agentId: string, cols: number, rows: number): Promise<unknown> {
  return postCmd(base, { kind: 'session-resize', agent_id: agentId, cols, rows });
}

export async function sendSession(base: string, agentId: string, text: string): Promise<unknown> {
  // Raw passthrough: the daemon writes bytes verbatim (no CRLF), so
  // escape sequences survive whole and single keys reach TUIs.
  return postCmd(base, { kind: 'session-send', agent_id: agentId, text, raw: true });
}

/** Open the window's SSE stream at `cursor`; every event triggers `onEvent`. */
export function openStream(base: string, cursor: number, handlers: StreamHandlers): () => void {
  return liveStream.open(base, cursor, handlers);
}

/** Push a session's output over the open stream; null while none is open. */
export function subscribePaneOutput(
  agentId: string,
  cursor: number,
  onChunk: (chunk: OutputChunk) => void,
  onDetach: () => void,
): OutputSubscription | null {
  return liveStream.subscribe(agentId, cursor, onChunk, onDetach);
}
