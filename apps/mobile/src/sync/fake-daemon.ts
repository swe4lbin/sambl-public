/*
 * A fake home for the sync tests: the `/app/` reads (with ETags and 304s),
 * `/cmd` with request-id replay, and a slim `/stream` that replays from
 * `Last-Event-ID`, resets when the cursor is ahead or too far behind, and can
 * be dropped, duplicated, reordered or cut by the test. Not a test file
 * itself; only tests import it.
 */
import type { Fetch, UploadTransport } from '@/api/client';
import type { AppChatLine, Brief, StreamHint, StreamScope } from '@/wire/app';
import type { OpenedStream, StreamTransport } from './transport';

const json = (status: number, body: unknown, headers: Record<string, string> = {}) =>
  new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json', ...headers } });

/** An async iterable the test pushes text into. */
class Channel implements AsyncIterable<string> {
  private queue: string[] = [];
  private waiting: ((r: IteratorResult<string>) => void) | null = null;
  private failWaiting: ((e: unknown) => void) | null = null;
  closed = false;
  private error: unknown = null;

  push(text: string) {
    if (this.closed) return;
    if (this.waiting) {
      const resolve = this.waiting;
      this.waiting = null;
      this.failWaiting = null;
      resolve({ value: text, done: false });
    } else this.queue.push(text);
  }

  end(error?: unknown) {
    if (this.closed) return;
    this.closed = true;
    this.error = error ?? null;
    if (this.waiting) {
      const resolve = this.waiting;
      const reject = this.failWaiting;
      this.waiting = null;
      this.failWaiting = null;
      if (error) reject?.(error);
      else resolve({ value: undefined, done: true });
    }
  }

  [Symbol.asyncIterator](): AsyncIterator<string> {
    return {
      next: () => {
        const text = this.queue.shift();
        if (text !== undefined) return Promise.resolve({ value: text, done: false });
        if (this.closed) return this.error ? Promise.reject(this.error) : Promise.resolve({ value: undefined, done: true });
        return new Promise((resolve, reject) => {
          this.waiting = resolve;
          this.failWaiting = reject;
        });
      },
    };
  }
}

/** A `pane=<key>.<cursor>.<agent>` subscription of an open stream; its cursor follows the frames sent. */
export interface PaneFeed {
  key: string;
  agentId: string;
  cursor: number;
}

/** An agent's scrollback ring, one character per byte (the tests write ASCII). */
interface Ring {
  /** Byte offset of `text[0]`. */
  start: number;
  text: string;
}

export interface OpenStream {
  lastEventId: number | null;
  headers: Record<string, string>;
  /** Pane output it carries. */
  panes: PaneFeed[];
  channel: Channel;
  signal: AbortSignal;
}

interface Logged {
  seq: number;
  hint: StreamHint;
}

export const brief = (id: string, title = id, extra: Partial<Brief> = {}): Brief =>
  ({ id, title, from: 'agent-1', to: 'user', urgency: 'soon', status: 'open', answer_spec: 'ack', created_at: '1', updated_at: '1', ...extra }) as Brief;

export class FakeDaemon {
  head = 0;
  /** Up to this many events a resume replays; further behind it resets ("gap"). */
  maxGap = 2000;
  log: Logged[] = [];
  briefs: Brief[] = [];
  conversations: { run_id: string; title: string; kind: string; workspace_id: string; recipient?: string; agent_id?: string | null }[] = [];
  plans: { run_id: string; title: string; kind: string; status: string; stages_done: number; stages_total: number; attempts_running: number; needs_you: number; workspace_id: string }[] = [];
  agents: { agent_id: string; pane_id: string; run_id: string; run_title: string; role: string; title: string; cols?: number; rows?: number; sleeping?: boolean; cli?: string; claude_account?: string }[] = [];
  messages = new Map<string, AppChatLine[]>();
  /** `GET /app/plans/<run>` bodies by run id (without `cursor`); an unknown run answers 404. */
  planDetails = new Map<string, Record<string, unknown>>();
  /** The plans read's `usage` (Claude usage per account); null leaves it out, as before the first reading. */
  usage: unknown = null;
  /** The `usage` command's answer for its `window`; null answers the default `{ seqs: [] }`. */
  usageReport: ((window: string) => unknown) | null = null;
  /** `GET /app/checks` cards; null answers 404, as a daemon without `app-checks` does. */
  checks: unknown[] | null = null;
  /**
   * Called with each applied plan, run, session, check or pane command before its hint goes out, to
   * change the reads; what it returns joins the answer (`{ run_id }` for `run-create`).
   */
  onCommand: ((params: Record<string, unknown>) => Record<string, unknown> | void) | null = null;
  /** `/cmd` answers by request id (`durable-request-replay`). */
  replays = new Map<string, unknown>();
  /** Every `/cmd` the daemon applied (resends answered from `replays` are not here). */
  applied: { kind: string; requestId: string | null }[] = [];
  /** The params of every applied `/cmd`, in order. */
  commands: Record<string, unknown>[] = [];
  reads: string[] = [];
  revoked = false;
  down = false;
  /** The next `/cmd` is applied but its answer is lost on the way back. */
  loseNextAnswer = false;
  /**
   * The next this many resends of an applied request (same request id) are answered "still
   * running" (STILL_RUNNING_CODE), as replay.rs does while the first try has not finished.
   */
  stillRunning = 0;
  /** `/cmd` refuses this command kind with a JSON-RPC error. */
  refuse: string | null = null;
  /** The refusal's message, as the daemon words it ("rejected: brief b1 was already answered …"). */
  refuseWith: string | null = null;
  /** whoami's `allow_terminal_input` for this device. */
  allowTerminalInput = false;
  /** whoami's `attachment_max_mb`; undefined leaves it out (an older daemon). */
  attachmentMaxMb: number | undefined = undefined;
  /** Every upload that reached the daemon (`POST /app/attachments`, `/panes/<pane>/attachments`), saved or refused. */
  uploads: { url: string; headers: Record<string, string>; name: string; saved: boolean }[] = [];
  /** The next uploads are cut off with no answer (the connection dropped). */
  dropUploads = 0;
  /** Uploads answer this status and error instead of saving (413 too big, 404 unknown run). */
  refuseUploads: { status: number; error: string } | null = null;
  /** Runs `POST /app/attachments` knows; empty: every run. */
  uploadRuns = new Set<string>();
  streams: OpenStream[] = [];
  /** Agents' scrollback rings by agent id (`session-tail`, `output` frames). */
  rings = new Map<string, Ring>();
  /** Bytes a ring keeps (the daemon's `RING_CAP` is 256 KiB). */
  ringCap = 256 * 1024;
  /** `session-send` commands applied, in order. */
  sent: { agentId: string; text: string; raw: boolean }[] = [];
  private messageSeq = 0;
  /** The journal clock of chat lines (epoch ms). */
  clock = 1_700_000_000_000;

  constructor(readonly name = 'home') {}

  // ------------------------------------------------------------ the test's levers

  /** Journals an event: every open stream gets its hint. */
  event(kind: string, scope: StreamScope, fields: Partial<StreamHint> = {}): number {
    this.head += 1;
    const hint: StreamHint = { seq: this.head, kind, scope, ...fields };
    this.log.push({ seq: this.head, hint });
    for (const s of this.open()) s.channel.push(this.frame(hint));
    return this.head;
  }

  addBrief(b: Brief) {
    this.briefs = [b, ...this.briefs];
    return this.event('brief-created', 'inbox', { id: b.id, run_id: b.run_id ?? null });
  }

  updateBrief(id: string, patch: Partial<Brief>) {
    this.briefs = this.briefs.map((b) => (b.id === id ? { ...b, ...patch } : b));
    return this.event('brief-updated', 'inbox', { id });
  }

  /** The brief closes without an answer from here (`brief-withdrawn`, `brief-expired`, or answered elsewhere). */
  closeBrief(id: string, kind = 'brief-withdrawn') {
    this.briefs = this.briefs.filter((b) => b.id !== id);
    return this.event(kind, 'inbox', { id });
  }

  frame(hint: StreamHint) {
    return `id: ${hint.seq}\ndata: ${JSON.stringify(hint)}\n\n`;
  }

  /** Streams still open. */
  open(): OpenStream[] {
    return this.streams.filter((s) => !s.channel.closed && !s.signal.aborted);
  }

  /** The newest open stream. */
  get stream(): OpenStream | undefined {
    return this.open().at(-1);
  }

  /** The server closes every stream (a daemon restart, a proxy timeout). */
  dropStreams(error?: unknown) {
    for (const s of this.open()) s.channel.end(error);
  }

  /** The daemon dies: streams end, requests fail. */
  kill() {
    this.down = true;
    this.dropStreams(new TypeError('Network request failed'));
  }

  revoke() {
    this.revoked = true;
    for (const s of this.open()) s.channel.end();
  }

  count(path: string) {
    return this.reads.filter((r) => r === path).length;
  }

  /** An agent writes output: its ring grows and every stream subscribed to it gets the new bytes. */
  output(agentId: string, text: string) {
    const ring = this.rings.get(agentId) ?? { start: 0, text: '' };
    ring.text += text;
    if (ring.text.length > this.ringCap) {
      const cut = ring.text.length - this.ringCap;
      ring.text = ring.text.slice(cut);
      ring.start += cut;
    }
    this.rings.set(agentId, ring);
    for (const s of this.open()) for (const feed of s.panes) if (feed.agentId === agentId) this.pushOutput(s, feed);
  }

  /** The end of an agent's ring (its next byte's offset). */
  end(agentId: string) {
    const ring = this.rings.get(agentId);
    return ring ? ring.start + ring.text.length : 0;
  }

  /** The `output` frame for what `feed` has not had yet, as `StreamDelta` (packages/daemon/src/http.rs). */
  private pushOutput(stream: OpenStream, feed: PaneFeed) {
    const ring = this.rings.get(feed.agentId);
    if (!ring) return;
    const end = ring.start + ring.text.length;
    if (feed.cursor === end) return;
    // Behind the ring, or a cursor from another ring: all of it, flagged.
    const truncated = feed.cursor < ring.start || feed.cursor > end;
    const from = truncated ? ring.start : feed.cursor;
    const frame = { key: feed.key, agent_id: feed.agentId, after: feed.cursor, tail: ring.text.slice(from - ring.start), cursor: end, truncated };
    feed.cursor = end;
    stream.channel.push(`event: output\ndata: ${JSON.stringify(frame)}\n\n`);
  }

  private tail(agentId: string, maxBytes: number, after: number | undefined) {
    const ring = this.rings.get(agentId);
    if (!ring) return null;
    const end = ring.start + ring.text.length;
    const bounded = Math.max(ring.start, end - maxBytes);
    const start = Math.min(Math.max(after ?? bounded, bounded), end);
    const truncated = after === undefined ? start > 0 : after < start;
    return { tail: ring.text.slice(start - ring.start), cursor: end, truncated, alive: true };
  }

  // ------------------------------------------------------------ fetch and stream

  fetch: Fetch = async (input, init = {}) => {
    if (this.down) throw new TypeError('Network request failed');
    const headers = Object.fromEntries(Object.entries((init.headers ?? {}) as Record<string, string>).map(([k, v]) => [k.toLowerCase(), v]));
    if (this.revoked || headers.authorization !== `Bearer token-${this.name}`) return json(401, { error: 'this device is not paired' });
    const url = new URL(input);
    const method = init.method ?? 'GET';
    if (method === 'GET' && url.pathname === '/remote/whoami') {
      return json(200, { device_id: `device-${this.name}`, allow_terminal_input: this.allowTerminalInput, ...(this.attachmentMaxMb === undefined ? {} : { attachment_max_mb: this.attachmentMaxMb }) });
    }
    if (method === 'GET' && url.pathname.startsWith('/app/')) return this.read(url, headers['if-none-match'] ?? null);
    if (method === 'POST' && url.pathname === '/cmd') return this.cmd(JSON.parse(String(init.body)));
    return json(404, { error: 'not found' });
  };

  /** The upload transport (`UploadTransport`): saves into a fake chat-files or pane folder. */
  upload: UploadTransport = async ({ url: input, headers: given, file, onProgress }) => {
    const headers = Object.fromEntries(Object.entries(given).map(([k, v]) => [k.toLowerCase(), v]));
    const name = decodeURIComponent(headers['x-sambl-file-name'] ?? '');
    if (this.down) throw new TypeError('Network request failed');
    if (this.dropUploads > 0) {
      this.dropUploads -= 1;
      this.uploads.push({ url: input, headers, name, saved: false });
      onProgress?.(Math.floor((file.size ?? 2) / 2), file.size ?? 2);
      return { status: 0, text: '' };
    }
    if (this.revoked || headers.authorization !== `Bearer token-${this.name}`) return { status: 401, text: JSON.stringify({ error: 'this device is not paired' }) };
    const url = new URL(input);
    const refused = (status: number, error: string) => {
      this.uploads.push({ url: input, headers, name, saved: false });
      return { status, text: JSON.stringify({ error }) };
    };
    if (this.refuseUploads) return refused(this.refuseUploads.status, this.refuseUploads.error);
    onProgress?.(file.size ?? 1, file.size ?? 1);
    if (url.pathname === '/app/attachments') {
      const run = url.searchParams.get('run') ?? '';
      if (this.uploadRuns.size && !this.uploadRuns.has(run)) return refused(404, `no conversation "${run}" to attach a file to`);
      this.uploads.push({ url: input, headers, name, saved: true });
      return { status: 200, text: JSON.stringify({ path: `C:\\Sambl\\chat-files\\${run}\\${name}`, name, bytes: file.size ?? 0, url: `/app/attachments/${run}/${encodeURIComponent(name)}` }) };
    }
    const pane = /^\/panes\/([^/]+)\/attachments$/.exec(url.pathname)?.[1];
    if (pane) {
      if (!this.allowTerminalInput) return refused(403, 'not allowed from this device: turn on "Allow terminal input" for this device');
      this.uploads.push({ url: input, headers, name, saved: true });
      return { status: 200, text: JSON.stringify({ path: `C:\\work\\sambl-scratch\\${pane}\\attachments\\${name}`, name, bytes: file.size ?? 0 }) };
    }
    return refused(404, 'not found');
  };

  transport: StreamTransport = async (input, headers, signal): Promise<OpenedStream> => {
    if (this.down) throw new TypeError('Network request failed');
    const lower = Object.fromEntries(Object.entries(headers).map(([k, v]) => [k.toLowerCase(), v]));
    const channel = new Channel();
    const lastEventId = lower['last-event-id'] !== undefined ? Number(lower['last-event-id']) : null;
    const panes = new URL(input).searchParams.getAll('pane').flatMap((value): PaneFeed[] => {
      const m = /^([^.]+)\.(\d+)\.(.+)$/.exec(value);
      return m ? [{ key: m[1]!, cursor: Number(m[2]), agentId: m[3]! }] : [];
    });
    const stream: OpenStream = { lastEventId, headers: lower, panes, channel, signal };
    this.streams.push(stream);
    signal.addEventListener('abort', () => channel.end(Object.assign(new Error('aborted'), { name: 'AbortError' })));
    if (this.revoked || lower.authorization !== `Bearer token-${this.name}`) {
      channel.end();
      return { status: 401, chunks: channel };
    }
    const url = new URL(input);
    expect(url.searchParams.get('slim')).toBe('1');
    let cursor = lastEventId ?? 0;
    let opening = 'retry: 3000\n\n';
    const reset = cursor > this.head ? 'ahead' : this.head - cursor > this.maxGap ? 'gap' : null;
    if (reset) {
      opening += `event: reset\ndata: ${JSON.stringify({ reason: reset, cursor: this.head, head: this.head })}\n\n`;
      cursor = this.head;
    }
    opening += `event: hello\ndata: ${JSON.stringify({ cursor, head: this.head, heartbeat_secs: 15, app_api_version: 1 })}\n\n`;
    for (const { seq, hint } of this.log) if (seq > cursor) opening += this.frame(hint);
    channel.push(opening);
    for (const feed of panes) this.pushOutput(stream, feed);
    return { status: 200, chunks: channel };
  };

  private read(url: URL, ifNoneMatch: string | null): Response {
    const path = url.pathname.slice('/app/'.length);
    this.reads.push(path);
    let body: Record<string, unknown>;
    if (path === 'inbox') body = { briefs: this.briefs, attention: [] };
    else if (path === 'conversations') body = { conversations: this.conversations };
    else if (path === 'plans') body = this.usage ? { plans: this.plans, usage: this.usage } : { plans: this.plans };
    else if (path === 'agents') body = { agents: this.agents };
    else if (path === 'checks' && this.checks) body = { checks: this.checks };
    else if (path.startsWith('plans/') && this.planDetails.has(decodeURIComponent(path.slice('plans/'.length)))) body = this.planDetails.get(decodeURIComponent(path.slice('plans/'.length)))!;
    else {
      const m = /^conversations\/([^/]+)\/messages$/.exec(path);
      if (!m) return json(404, { error: 'unknown read' });
      const run = decodeURIComponent(m[1] ?? '');
      // Newest first up to `before`, a page of `limit` (default 50), oldest first in the answer.
      let lines = this.messages.get(run) ?? [];
      const before = url.searchParams.get('before');
      if (before) {
        const at = lines.findIndex((l) => l.message.id === before);
        lines = at >= 0 ? lines.slice(0, at) : [];
      }
      const limit = Number(url.searchParams.get('limit') ?? 50);
      body = { run_id: run, lines: lines.slice(-limit), more_before: lines.length > limit };
    }
    const etag = `"${hash(JSON.stringify(body))}"`;
    if (ifNoneMatch === etag) return new Response(null, { status: 304, headers: { ETag: etag } });
    return json(200, { ...body, cursor: this.head }, { ETag: etag });
  }

  private cmd(rpc: { id: number; params: Record<string, unknown>; request_id?: string }): Response {
    const requestId = rpc.request_id ?? null;
    if (requestId && this.replays.has(requestId) && this.stillRunning > 0) {
      this.stillRunning -= 1;
      return json(200, { jsonrpc: '2.0', id: rpc.id, error: { code: -32001, message: `request ${requestId} is still running; ask again with the same request id` } });
    }
    if (requestId && this.replays.has(requestId)) return json(200, { jsonrpc: '2.0', id: rpc.id, result: this.replays.get(requestId) });
    const kind = String(rpc.params.kind);
    if (this.refuse === kind) return json(200, { jsonrpc: '2.0', id: rpc.id, error: { code: -32000, message: this.refuseWith ?? `refused: ${kind}` } });
    this.applied.push({ kind, requestId });
    this.commands.push(rpc.params);
    let result: unknown = { seqs: [] };
    if (kind === 'message-send') {
      const run = String(rpc.params.run_id);
      const id = `msg-${this.name}-${++this.messageSeq}`;
      const line = { side: 'user', delivery: 'sent', message: { id, run_id: run, from: 'user', to: String(rpc.params.to), body: String(rpc.params.body), subject: '', message_type: 'message', created_at: this.stamp() } } as AppChatLine;
      this.messages.set(run, [...(this.messages.get(run) ?? []), line]);
      const seq = this.event('message-created', 'chat', { id, run_id: run });
      result = { message_id: id, delivery: 'not-running', seqs: [seq] };
    } else if (kind === 'session-tail') {
      const after = rpc.params.after;
      result = this.tail(String(rpc.params.agent_id), Number(rpc.params.max_bytes), typeof after === 'number' ? after : undefined);
      if (!result) return json(200, { jsonrpc: '2.0', id: rpc.id, error: { code: -32000, message: `rejected: no scrollback for ${String(rpc.params.agent_id)}` } });
    } else if (kind === 'session-send') {
      this.sent.push({ agentId: String(rpc.params.agent_id), text: String(rpc.params.text), raw: !!rpc.params.raw });
    } else if (kind === 'brief-answer') {
      const id = String(rpc.params.brief_id);
      this.briefs = this.briefs.filter((b) => b.id !== id);
      result = { seqs: [this.event('brief-answered', 'inbox', { id })] };
    } else if (kind === 'brief-dismiss') {
      const id = String(rpc.params.brief_id);
      this.briefs = this.briefs.filter((b) => b.id !== id);
      result = { seqs: [this.event('brief-dismissed', 'inbox', { id })] };
    } else if (kind === 'usage' && this.usageReport) {
      result = this.usageReport(String(rpc.params.window ?? '5h'));
    } else if (/^(plan|run|session|check|pane)-/.test(kind)) {
      const extra = this.onCommand?.(rpc.params) ?? {};
      const runId = typeof rpc.params.run_id === 'string' ? rpc.params.run_id : typeof extra.run_id === 'string' ? extra.run_id : null;
      result = { ...extra, seqs: [this.event(kind.startsWith('pane-') ? 'pane-slept' : `${kind}-applied`, kind.startsWith('pane-') ? 'agents' : 'plans', { run_id: runId })] };
    }
    if (requestId) this.replays.set(requestId, result);
    if (this.loseNextAnswer) {
      this.loseNextAnswer = false;
      throw new TypeError('Network request failed');
    }
    return json(200, { jsonrpc: '2.0', id: rpc.id, result });
  }

  /** Journal time of the next line: a minute after the last, from a fixed start. */
  private stamp() {
    this.clock += 60_000;
    return String(this.clock);
  }

  /** Lines written straight into a conversation (history, or a reply), oldest first; one chat hint for all. */
  addLines(run: string, lines: { side: 'user' | 'agent'; body: string; delivery?: AppChatLine['delivery'] }[]) {
    const made = lines.map(({ side, body, delivery }) => {
      const id = `msg-${this.name}-${++this.messageSeq}`;
      return {
        side,
        delivery: side === 'user' ? (delivery ?? 'delivered') : null,
        message: { id, run_id: run, from: side === 'user' ? 'user' : 'agent-1', to: side === 'user' ? 'orchestrator' : 'user', body, subject: '', message_type: side === 'agent' ? 'agent_reply' : 'message', created_at: this.stamp() },
      } as AppChatLine;
    });
    this.messages.set(run, [...(this.messages.get(run) ?? []), ...made]);
    const last = made.at(-1);
    if (last) this.event('message-created', 'chat', { id: last.message.id, run_id: run });
    return made;
  }

  /** The agent answers in a conversation (an `agent_reply` turn-end line). */
  reply(run: string, body: string) {
    return this.addLines(run, [{ side: 'agent', body }])[0]!;
  }

  /** Marks a message delivered, as the daemon does when it types it into the pane. */
  deliver(messageId: string) {
    for (const [run, lines] of this.messages) {
      if (!lines.some((l) => l.message.id === messageId)) continue;
      this.messages.set(run, lines.map((l) => (l.message.id === messageId ? { ...l, delivery: 'delivered' } : l)));
      return this.event('message-delivered', 'chat', { id: messageId, run_id: run });
    }
    return null;
  }
}

function hash(text: string) {
  let h = 0;
  for (let i = 0; i < text.length; i += 1) h = (Math.imul(31, h) + text.charCodeAt(i)) | 0;
  return (h >>> 0).toString(36);
}
