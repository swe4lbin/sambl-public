/*
 * The typed client of one home's remote listener (ADR-010 section 7,
 * docs/remote-access.md). Request and response types come from the generated
 * wire modules (src/wire, from packages/wire/schema); the two answers that have
 * no schema root yet (`/remote/whoami`, `POST /pair`) are typed here after
 * packages/daemon/src/http.rs.
 *
 * Every request sends the device token as `Authorization: Bearer`, names the
 * protocol in `X-Sambl-Protocol` and omits cookies. A 401 is an
 * `ApiError('unauthorized')` and calls `onUnauthorized`, so the app can send
 * that home (and only it) back to pairing.
 */
import type { PickedFile, Uploaded } from '@/attach/model';
import type { Command } from '@/wire/command';
import type { RpcRequest } from '@/wire/rpc_request';
import type { RpcResponse } from '@/wire/rpc_response';
import type { Snapshot } from '@/wire/snapshot';

/**
 * `sambl_wire::PROTOCOL_VERSION` (packages/wire/src/lib.rs). Not in the
 * schema; protocol.test.ts fails when the Rust constant changes.
 */
export const PROTOCOL_VERSION = 2;
/** `sambl_wire::PROTOCOL_HEADER`. */
export const PROTOCOL_HEADER = 'X-Sambl-Protocol';

/** `GET /remote/whoami` on the remote listener, for a paired device. */
export interface WhoAmI {
  device_id: string;
  /** Whether this device may type raw terminal input (terminal-level commands). */
  allow_terminal_input: boolean;
  /** The home's Web Push key, when it has one. */
  vapid_public_key?: string | null;
  push_enabled?: boolean;
  /** The computer's attachment cap (`attachment_max_mb`); absent from older daemons (25). */
  attachment_max_mb?: number;
}

/** `POST /pair` answer: the new device and its token. */
export interface Paired {
  device_id: string;
  token: string;
}

export type ApiErrorKind =
  /** 401: no token, or the home revoked it. */
  | 'unauthorized'
  /** 409: the daemon speaks another protocol version. */
  | 'protocol'
  /** No answer: Tailscale off, computer asleep, wrong address. */
  | 'unreachable'
  /** The address answered, but not as a Sambl remote listener. */
  | 'not-sambl'
  /**
   * A paired home without the app API (`/app/`): an older Sambl. Its remote listener answers 404,
   * or serves the web UI (200 text/html) for any GET it does not know.
   */
  | 'outdated'
  /** A JSON-RPC error from `/cmd`. */
  | 'rpc'
  /** Any other HTTP status. */
  | 'http';

export class ApiError extends Error {
  constructor(
    readonly kind: ApiErrorKind,
    message: string,
    readonly status?: number,
    /** A JSON-RPC error's code (`rpc`). */
    readonly code?: number,
  ) {
    super(message);
    this.name = 'ApiError';
  }
}

export type Fetch = (input: string, init?: RequestInit) => Promise<Response>;

/** One upload as the transport sends it: the file is the raw body. */
export interface UploadRequest {
  url: string;
  headers: Record<string, string>;
  file: PickedFile;
  onProgress?: (sent: number, total: number) => void;
}

/** Sends an upload; resolves to the answer's status and text (status 0: no answer). */
export type UploadTransport = (request: UploadRequest) => Promise<{ status: number; text: string }>;

/** Request header with the file's name, percent-encoded (`attachments::NAME_HEADER`). */
export const FILE_NAME_HEADER = 'X-Sambl-File-Name';

/**
 * The app's upload transport: XMLHttpRequest, for upload progress (fetch has none), with the
 * picked file's bytes read from its local URI.
 */
export const xhrUpload: UploadTransport = async ({ url, headers, file, onProgress }) => {
  let blob: Blob;
  try {
    blob = await (await fetch(file.uri)).blob();
  } catch (e) {
    // Gone from the app's cache: no resend can help.
    throw new ApiError('http', `Could not read ${file.name} on this phone (${e instanceof Error ? e.message : String(e)}): attach it again`);
  }
  return new Promise((resolve) => {
    const xhr = new XMLHttpRequest();
    xhr.open('POST', url);
    for (const [k, v] of Object.entries(headers)) xhr.setRequestHeader(k, v);
    xhr.withCredentials = false;
    if (onProgress) xhr.upload.onprogress = (e) => onProgress(e.loaded, e.lengthComputable ? e.total : blob.size);
    xhr.onload = () => resolve({ status: xhr.status, text: xhr.responseText ?? '' });
    xhr.onerror = () => resolve({ status: 0, text: '' });
    xhr.ontimeout = () => resolve({ status: 0, text: 'timed out' });
    xhr.send(blob);
  });
};

export interface ClientOptions {
  /** The home's public address, e.g. https://desk.example.ts.net (no trailing slash needed). */
  baseUrl: string;
  token: string;
  fetch?: Fetch;
  /** Called on every 401, before the error is thrown. */
  onUnauthorized?: () => void;
  /** How uploads go (tests pass a fake). */
  upload?: UploadTransport;
}

/** `https://desk.example.ts.net/` → `https://desk.example.ts.net`. */
export const normalizeBase = (url: string) => url.trim().replace(/\/+$/, '');

const defaultFetch: Fetch = (input, init) => fetch(input, init);

/** The fetch error of an unreachable host, as an ApiError. */
const unreachable = (base: string, e: unknown) =>
  new ApiError('unreachable', `Can't reach ${hostOf(base)}: ${e instanceof Error ? e.message : String(e)}`);

export const hostOf = (base: string) => {
  try {
    return new URL(base).host;
  } catch {
    return base;
  }
};

async function errorText(res: Response): Promise<string> {
  const text = await res.text().catch(() => '');
  try {
    const json = JSON.parse(text) as { error?: unknown };
    if (typeof json.error === 'string') return json.error;
  } catch {
    // not JSON
  }
  return text.slice(0, 300) || `HTTP ${res.status}`;
}

/** An `/app/` read: the body and its `ETag`, or `not-modified` for a 304 to `If-None-Match`. */
export type AppRead<T> = { status: 'ok'; body: T; etag: string | null } | { status: 'not-modified' };

/**
 * The daemon's answer to a resend whose first try is still running (packages/wire
 * `STILL_RUNNING_CODE`, replay.rs): nothing was refused; ask again under the same request id.
 */
export const STILL_RUNNING_CODE = -32001;

/** A resend whose first try still runs on the daemon: it may yet be applied. */
export const isStillRunning = (e: unknown) => e instanceof ApiError && e.kind === 'rpc' && e.code === STILL_RUNNING_CODE;

/** A fresh idempotency key for one user action (`request_id` on `/cmd`). */
export const freshRequestId = () => `m${Date.now().toString(36)}${Math.random().toString(36).slice(2, 10)}`;

/** One agent's output subscribed on a home's `/stream`. */
export interface StreamPane {
  /** Names the subscription in its `output` frames; no dots. */
  key: string;
  /** The byte the output follows. */
  cursor: number;
  agentId: string;
}

export interface HomeClient {
  readonly baseUrl: string;
  whoami(): Promise<WhoAmI>;
  /** `GET /snapshot`: the recent snapshot; `full` adds archived plans and older messages. */
  snapshot(options?: { full?: boolean }): Promise<Snapshot>;
  /**
   * `POST /cmd` with one command; resolves to the JSON-RPC result. With a
   * `requestId` the daemon applies it once: a resend (same id, even after a
   * daemon restart) gets the first answer.
   */
  cmd<T = unknown>(command: Command, options?: { requestId?: string }): Promise<T>;
  /** `GET /app/<path>` with `If-None-Match` when an `etag` is given. */
  read<T>(path: string, etag?: string | null): Promise<AppRead<T>>;
  /** The URL and headers of the slim stream from `cursor` (sent as `Last-Event-ID`). */
  /**
   * `panes` subscribes each agent's output from its byte cursor on the same stream
   * (`pane=<key>.<cursor>.<agent id>`, `event: output` frames).
   */
  streamRequest(cursor: number | null, heartbeatSecs: number, panes?: readonly StreamPane[]): { url: string; headers: Record<string, string> };
  /** Block `n`'s image of a brief, for `<Image source>` (native sends the headers). */
  briefImageSource(briefId: string, n: number): { uri: string; headers: Record<string, string> };
  /** Block `n`'s image of a brief, fetched with the token. */
  briefImage(briefId: string, n: number): Promise<Blob>;
  /**
   * Uploads a picked file as the raw body of `POST <path>` (`/app/attachments?run=<run>` for a
   * chat, `/panes/<pane>/attachments` for a terminal); resolves to its path on the computer.
   * A refusal (too big, attachments off, unknown run) is an `ApiError('http')` with its status.
   */
  upload(path: string, file: PickedFile, onProgress?: (sent: number, total: number) => void): Promise<Uploaded>;
  /** An image the home serves at `path` (a chat file's `url`), for `<Image source>`. */
  imageSource(path: string): { uri: string; headers: Record<string, string> };
  /** That image fetched with the token (the web build, whose `<img>` cannot send headers). */
  image(path: string): Promise<Blob>;
}

export function createClient({ baseUrl, token, fetch = defaultFetch, onUnauthorized, upload = xhrUpload }: ClientOptions): HomeClient {
  const base = normalizeBase(baseUrl);
  const headers = (extra: Record<string, string> = {}) => ({
    Authorization: `Bearer ${token}`,
    [PROTOCOL_HEADER]: String(PROTOCOL_VERSION),
    ...extra,
  });
  let rpcId = 0;

  async function request(path: string, init: RequestInit = {}): Promise<Response> {
    let res: Response;
    try {
      res = await fetch(`${base}${path}`, {
        ...init,
        credentials: 'omit',
        headers: headers(init.headers as Record<string, string> | undefined),
      });
    } catch (e) {
      throw unreachable(base, e);
    }
    if (res.ok || res.status === 304) return res;
    if (res.status === 401) {
      onUnauthorized?.();
      throw new ApiError('unauthorized', await errorText(res), 401);
    }
    if (res.status === 409) throw new ApiError('protocol', await errorText(res), 409);
    throw new ApiError('http', await errorText(res), res.status);
  }

  return {
    baseUrl: base,
    async whoami() {
      return (await (await request('/remote/whoami')).json()) as WhoAmI;
    },
    async snapshot(options = {}) {
      return (await (await request(`/snapshot${options.full ? '?full=1' : ''}`)).json()) as Snapshot;
    },
    async cmd<T>(command: Command, options: { requestId?: string } = {}) {
      rpcId += 1;
      const body: RpcRequest = { jsonrpc: '2.0', id: rpcId, method: 'cmd', params: command, ...(options.requestId ? { request_id: options.requestId } : {}) };
      const res = await request('/cmd', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(body),
      });
      const json = (await res.json()) as RpcResponse;
      if (json.error) throw new ApiError('rpc', json.error.message, undefined, json.error.code);
      return json.result as T;
    },
    async read<T>(path: string, etag?: string | null) {
      const res = await request(`/app/${path.replace(/^\/+/, '')}`, etag ? { headers: { 'If-None-Match': etag } } : {});
      if (res.status === 304) return { status: 'not-modified' } as const;
      // An older daemon's remote listener answers unknown GETs with the web UI's index.html.
      const type = res.headers.get('Content-Type') ?? '';
      if (type && !/json/i.test(type)) throw new ApiError('outdated', `${hostOf(base)} has no app API (it answered ${type.split(';')[0]})`, res.status);
      let body: T;
      try {
        body = (await res.json()) as T;
      } catch {
        throw new ApiError('outdated', `${hostOf(base)} has no app API (its answer is not JSON)`, res.status);
      }
      return { status: 'ok', body, etag: res.headers.get('ETag') } as const;
    },
    streamRequest(cursor, heartbeatSecs, panes = []) {
      const subscribed = panes.map((p) => `&pane=${encodeURIComponent(`${p.key}.${p.cursor}.${p.agentId}`)}`).join('');
      return {
        url: `${base}/stream?slim=1&heartbeat=${heartbeatSecs}${subscribed}`,
        headers: headers({ Accept: 'text/event-stream', ...(cursor !== null ? { 'Last-Event-ID': String(cursor) } : {}) }),
      };
    },
    briefImageSource(briefId, n) {
      return { uri: `${base}/briefs/${encodeURIComponent(briefId)}/images/${n}`, headers: headers() };
    },
    async briefImage(briefId, n) {
      return (await request(`/briefs/${encodeURIComponent(briefId)}/images/${n}`)).blob();
    },
    async upload(path, file, onProgress) {
      const res = await upload({
        url: `${base}${path}`,
        headers: headers({ 'Content-Type': file.mime || 'application/octet-stream', [FILE_NAME_HEADER]: encodeURIComponent(file.name) }),
        file,
        onProgress,
      }).catch((e: unknown) => {
        throw e instanceof ApiError ? e : unreachable(base, e);
      });
      const message = () => {
        try {
          const json = JSON.parse(res.text) as { error?: unknown };
          if (typeof json.error === 'string') return json.error;
        } catch {
          // not JSON
        }
        return res.text.slice(0, 300) || `HTTP ${res.status}`;
      };
      if (res.status === 0) throw unreachable(base, new Error(res.text || 'the upload got no answer'));
      if (res.status === 401) {
        onUnauthorized?.();
        throw new ApiError('unauthorized', message(), 401);
      }
      if (res.status === 409) throw new ApiError('protocol', message(), 409);
      if (res.status < 200 || res.status >= 300) throw new ApiError('http', message(), res.status);
      let body: Partial<Uploaded>;
      try {
        body = JSON.parse(res.text) as Partial<Uploaded>;
      } catch {
        throw new ApiError('outdated', `${hostOf(base)} cannot take attachments (its answer is not JSON)`, res.status);
      }
      if (typeof body.path !== 'string' || !body.path) throw new ApiError('http', 'The computer answered the upload without a path', res.status);
      return { path: body.path, name: body.name ?? file.name, bytes: body.bytes ?? 0, ...(typeof body.url === 'string' ? { url: body.url } : {}) };
    },
    imageSource(path) {
      return { uri: `${base}${path}`, headers: headers() };
    },
    async image(path) {
      return (await request(path)).blob();
    },
  };
}

/**
 * Whether a failed `/app/` read means the home runs an older Sambl without the app API: a 404, or
 * an answer that is not JSON. (A plan view's 404 can also mean the plan is gone.)
 */
export const isOlderDaemon = (e: unknown) => e instanceof ApiError && (e.kind === 'outdated' || (e.kind === 'http' && e.status === 404));

/**
 * Whether `baseUrl` is a Sambl remote listener: `GET /remote/whoami` without a
 * token answers 401 there (app-design, "Pairing", step 2).
 */
export async function probeHome(baseUrl: string, fetchImpl: Fetch = defaultFetch): Promise<void> {
  const base = normalizeBase(baseUrl);
  let res: Response;
  try {
    res = await fetchImpl(`${base}/remote/whoami`, { credentials: 'omit', headers: { [PROTOCOL_HEADER]: String(PROTOCOL_VERSION) } });
  } catch (e) {
    throw unreachable(base, e);
  }
  if (res.status === 401) return;
  if (res.status === 409) throw new ApiError('protocol', await errorText(res), 409);
  throw new ApiError('not-sambl', `${hostOf(base)} answered ${res.status}: not a Sambl remote listener`, res.status);
}

/**
 * `POST /pair {code, name}` → `{device_id, token}` from the body (the
 * `Set-Cookie` it also sends is for the web client and is ignored). A wrong,
 * used or expired code is a 403 whose message says so.
 */
export async function pairDevice(baseUrl: string, code: string, name: string, fetchImpl: Fetch = defaultFetch): Promise<Paired> {
  const base = normalizeBase(baseUrl);
  let res: Response;
  try {
    res = await fetchImpl(`${base}/pair`, {
      method: 'POST',
      credentials: 'omit',
      headers: { 'Content-Type': 'application/json', [PROTOCOL_HEADER]: String(PROTOCOL_VERSION) },
      body: JSON.stringify({ code: code.trim(), name }),
    });
  } catch (e) {
    throw unreachable(base, e);
  }
  if (!res.ok) {
    throw new ApiError(res.status === 409 ? 'protocol' : 'http', await errorText(res), res.status);
  }
  const body = (await res.json()) as Partial<Paired>;
  if (typeof body.token !== 'string' || typeof body.device_id !== 'string') {
    throw new ApiError('not-sambl', `${hostOf(base)} answered the pairing without a token`);
  }
  return { device_id: body.device_id, token: body.token };
}
