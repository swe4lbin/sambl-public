// What the web phone client costs and how it survives a phone's network (docs/mobile/phone-diagnosis.md).
//
//   node packages/ui/scripts/measure-phone.mjs --bin <dir with sambld.exe> [--label before]
//        [--source <dir holding a journal copy>] [--journal <key>] [--port 4790]
//        [--seconds 30] [--event-every-ms 2000] [--ui-dist packages/ui/dist]
//        [--browser chromium|webkit|none] [--skip <phase,phase>] (phases: static, snapshot, stream, app, terminal, browser)
//
// Never talks to :4499 and never opens the live journal: it copies the bytes of the newest journal
// in %APPDATA%\sambl\journals (or --source) into scratch, sanitizes the COPY (lib/journal-copy.mjs:
// plans paused, paths pointed nowhere, push keys dropped, remote access moved to a port of its own)
// and runs `sambld serve-http` on it in test mode (compiled fake agents), with the remote listener on
// loopback and the built UI (--ui-dist) as its bundle. It pairs a test device the way a phone does
// (`remote-pair-start`, then `POST /pair` on the remote listener) and measures, through the remote
// listener with the device cookie only:
//
// - pairing: the `sambl_device` cookie's attributes (never its value).
// - static: index.html and every asset it names: bytes, Content-Encoding, Cache-Control, ETag, and
//   what gzip/brotli would make of them.
// - snapshot: GET /snapshot (recent) and ?full=1, 10 each: time to first byte and total, bytes,
//   Content-Encoding, gzip/brotli bytes, bytes per top-level key and row counts.
// - stream: time to the first frame; frames and bytes by type while a journaled event is posted every
//   --event-every-ms for --seconds with one ticker terminal subscribed; the longest silent gap on an
//   idle stream (keepalive); resume: events posted while closed and what a reopen at the last seq,
//   at the original cursor, and at the original cursor with `Last-Event-ID` (an EventSource
//   auto-retry, once the daemon sends `id:`) deliver.
// - app: the app API (daemons with `GET /app/capabilities`, docs/remote-access.md "App API"):
//   each `/app/` read 10 times (ms, bytes, wire bytes with gzip), an ETag revalidation, the slim
//   stream's frames under the same load as `stream`, and a slim resume from far behind (reset).
// - terminal: the phone's 256 KiB `session-tail` replay of a busy pane (ms, bytes).
// - browser (Playwright, a 390x844 touch phone profile; CDP metrics in Chromium only):
//   cold load (unthrottled, then "phone over Tailscale": 100 ms RTT, 10/3 Mbit/s, CPU 4x) and a warm
//   reload, each until the header shows live; steady state on Briefs (snapshot fetches and bytes,
//   script and long-task time, `sambl:apply-snapshot`, event-to-fresh-snapshot latency); React's
//   share (commits and components rendered per snapshot, through React's DevTools hook); the
//   terminal screen (tail, stream reopens, script time); Chat's "Load older messages" after a plan
//   was opened (full snapshots per event; only when the copy offers the button); and, through a TCP proxy standing in for
//   `tailscale serve`, a connection reset (drop), dead sockets that never close (dead_link: a network
//   switch or NAT timeout), and a page frozen 30 s while its sockets are reset or go dead
//   (freeze_reset, freeze_dead: Safari/PWA backgrounding).
//
// Writes docs/mobile/measurements/phone-<label>.json (VERIFY_OUT=<dir> writes elsewhere). Only
// numbers, hashed asset names and key names go there: no titles, tokens, paths or host names.
// Scratch goes to SAMBL_SCRATCH_DIR (else %TEMP%) and is removed unless SAMBL_E2E_KEEP=1.
import path from 'node:path';
import http from 'node:http';
import net from 'node:net';
import zlib from 'node:zlib';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import { daemonToken, freePort } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';
import { copyJournal, journalFacts, newestJournalKey, sanitizeJournal } from './lib/journal-copy.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const arg = (name, fallback) => {
  const i = process.argv.indexOf(`--${name}`);
  return i > 0 && process.argv[i + 1] !== undefined ? process.argv[i + 1] : fallback;
};
const LABEL = arg('label', 'run');
const BIN = path.resolve(arg('bin', path.resolve(here, '../../../target/release')));
const PORT = Number(arg('port', 4790));
const SECONDS = Number(arg('seconds', 30));
const EVENT_EVERY_MS = Number(arg('event-every-ms', 2000));
const DIST = path.resolve(arg('ui-dist', path.resolve(here, '../dist')));
const BROWSER = arg('browser', 'chromium');
const SKIP = new Set(arg('skip', '').split(',').filter(Boolean));
if (PORT === 4499 || PORT === 4500) throw new Error('refusing the live daemon ports 4499/4500');
if (!existsSync(path.join(BIN, 'sambld.exe'))) throw new Error(`no sambld.exe in ${BIN} (--bin)`);
const NEEDS_UI = !SKIP.has('static') || (BROWSER !== 'none' && !SKIP.has('browser'));
if (NEEDS_UI && !existsSync(path.join(DIST, 'index.html'))) throw new Error(`no built UI in ${DIST}: pnpm --filter sambl-ui build`);
const OUT = path.resolve(process.env.VERIFY_OUT ?? path.resolve(here, '../../../docs/mobile/measurements'));
const TEMP = process.env.SAMBL_SCRATCH_DIR || process.env.TEMP || process.env.TMP;
const SCRATCH = path.join(TEMP, `sambl-measure-phone-${LABEL}-${process.pid}`);
// The worktree root must lie outside the live one (assertIsolatedDaemonEnv); nothing is checked out.
const WORKTREES = path.join(process.env.TEMP || TEMP, `sambl-measure-phone-wt-${process.pid}`);
const DATA = path.join(SCRATCH, 'data');
const JOURNALS = path.join(DATA, 'journals');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const PROJECT = path.join(SCRATCH, 'project');
const DAEMON = `http://127.0.0.1:${PORT}`;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (line) => console.log(`[${new Date().toISOString().slice(11, 19)}] ${line}`);
const round = (n, d = 1) => (n === null || n === undefined || Number.isNaN(n) ? null : Number(n.toFixed(d)));
const stats = (samples) => {
  const sorted = [...samples].sort((a, b) => a - b);
  const at = (q) => (sorted.length ? round(sorted[Math.min(sorted.length - 1, Math.floor(q * sorted.length))]) : null);
  return { n: sorted.length, p50: at(0.5), p95: at(0.95), max: sorted.length ? round(sorted.at(-1)) : null };
};
const gz = (buf) => zlib.gzipSync(buf, { level: 6 }).length;
const br = (buf) => zlib.brotliCompressSync(buf, { params: { [zlib.constants.BROTLI_PARAM_QUALITY]: 5 } }).length;

// ------------------------------------------------------------------ scratch, copy, fakes
mkdirSync(JOURNALS, { recursive: true });
mkdirSync(FAKEBIN, { recursive: true });
mkdirSync(PROJECT, { recursive: true });
mkdirSync(WORKTREES, { recursive: true });
markE2eScratch(SCRATCH);
markE2eScratch(WORKTREES);
const SOURCE = path.resolve(arg('source', path.join(process.env.APPDATA, 'sambl', 'journals')));
const KEY = arg('journal', null) ?? newestJournalKey(SOURCE);
if (!KEY) throw new Error(`no journal in ${SOURCE}`);
const REMOTE_PORT = await freePort();
const REMOTE = `http://127.0.0.1:${REMOTE_PORT}`;
const result = { label: LABEL, at: new Date().toISOString(), seconds: SECONDS, event_every_ms: EVENT_EVERY_MS, browser: BROWSER };
const FAKE = `use std::io::{BufRead, Write};
fn main() {
    // The daemon's test guard launches only binaries holding this marker as agents.
    if std::env::args().any(|a| a == "--marker") { println!("sambl-test-fake-agent-marker:1"); }
    if std::env::args().any(|a| a == "--tick") {
        let mut n = 0u64;
        loop {
            n += 1;
            println!("\\x1b[32mtick {n}\\x1b[0m {}", "x".repeat(60));
            std::io::stdout().flush().ok();
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
    for line in std::io::stdin().lock().lines() { if line.is_err() { break; } }
}
`;
writeFileSync(path.join(SCRATCH, 'fake.rs'), FAKE);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake.rs'), '-o', path.join(FAKEBIN, 'fake.exe')], { stdio: 'inherit' });
for (const name of ['omp', 'claude', 'codex', 'ticker']) copyFileSync(path.join(FAKEBIN, 'fake.exe'), path.join(FAKEBIN, `${name}.exe`));

// ------------------------------------------------------------------ daemon
const env = { ...process.env };
for (const name of Object.keys(env)) if (/^SAMBL_/.test(name)) delete env[name];
const pathKey = Object.keys(env).find((k) => k.toLowerCase() === 'path') ?? 'PATH';
Object.assign(env, {
  [pathKey]: `${FAKEBIN};${env[pathKey]}`,
  SAMBL_DATA_DIR: DATA,
  SAMBL_TEST_MODE: '1',
  SAMBL_TEST_FAKE_DIR: FAKEBIN,
  SAMBL_TEST_NAME: `measure-phone-${LABEL}`,
  SAMBL_CLAUDE_BIN: path.join(FAKEBIN, 'claude.exe'),
  SAMBL_WORKTREE_ROOT: WORKTREES,
  SAMBL_UI_DIR: DIST,
  CLAUDE_CONFIG_DIR: path.join(SCRATCH, 'claude-config'),
});
assertIsolatedDaemonEnv(env);
let child;
let daemonStderr = '';
const startDaemon = () => {
  daemonStderr = '';
  child = spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', PROJECT, '--port', String(PORT)], {
    env, stdio: ['ignore', 'ignore', 'pipe'], windowsHide: true,
  });
  child.stderr.on('data', (chunk) => { daemonStderr = (daemonStderr + chunk).slice(-20_000); });
};
const stopDaemon = async () => {
  if (!child || child.exitCode !== null) return;
  try { execFileSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* gone */ }
  await sleep(500);
};
// The daemon names its journal after --project: learn the name on an empty data dir first.
startDaemon();
let journalFile;
for (let i = 0; i < 100 && !journalFile; i++) {
  await sleep(100);
  journalFile = /journal at (.+?)\)/.exec(daemonStderr)?.[1];
}
await stopDaemon();
if (!journalFile) throw new Error(`the daemon never named its journal:\n${daemonStderr}`);
for (const suffix of ['', '-wal', '-shm']) rmSync(`${journalFile}${suffix}`, { force: true });
const COPY_KEY = path.basename(journalFile, '.db');
{
  const copy = copyJournal(SOURCE, KEY, JOURNALS, COPY_KEY);
  // A public URL a phone could open (pairing refuses loopback ones); requests come over loopback.
  const sanitized = sanitizeJournal(copy, {
    nowhere: path.join(SCRATCH, 'nowhere'),
    worktreeRoot: WORKTREES,
    remote: { enabled: true, listen: `127.0.0.1:${REMOTE_PORT}`, public_url: 'https://phone.example.net' },
  });
  result.journal = { ...journalFacts(copy), sanitized };
  log(`journal copy: ${(result.journal.bytes / 1e6).toFixed(0)} MB, ${result.journal.events} events`);
}
startDaemon();

// ------------------------------------------------------------------ http
const agent = new http.Agent({ keepAlive: true, maxSockets: 16 });
let deviceToken = null;
/** The busy terminal's agent id (set once it registers). */
let ticker;
/** One request; `remote` goes through the remote listener with the device cookie, else loopback with the API token. */
const request = (method, target, { body, remote = false, headers = {}, base } = {}) => new Promise((resolve, reject) => {
  const payload = body === undefined ? undefined : JSON.stringify(body);
  const auth = remote ? (deviceToken ? { Cookie: `sambl_device=${deviceToken}` } : {}) : { Authorization: `Bearer ${daemonToken(DATA)}` };
  const started = performance.now();
  let ttfb = null;
  const req = http.request(`${base ?? (remote ? REMOTE : DAEMON)}${target}`, {
    method,
    agent,
    headers: { ...auth, ...(remote ? { Origin: REMOTE } : {}), ...headers, ...(payload ? { 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(payload) } : {}) },
  }, (res) => {
    const chunks = [];
    res.on('data', (c) => { ttfb ??= performance.now() - started; chunks.push(c); });
    res.on('end', () => {
      // `wire` is what crossed the network; `buf` the body, unpacked when the daemon gzipped it.
      const wire = Buffer.concat(chunks);
      const buf = res.headers['content-encoding'] === 'gzip' ? zlib.gunzipSync(wire) : wire;
      resolve({ status: res.statusCode, headers: res.headers, buf, wire: wire.length, text: buf.toString('utf8'), ms: performance.now() - started, ttfb: ttfb ?? performance.now() - started });
    });
  });
  req.on('error', reject);
  req.setTimeout(300_000, () => req.destroy(new Error(`${method} ${target} timed out`)));
  if (payload) req.write(payload);
  req.end();
});
let rpcId = 1;
const cmd = async (params, opts = {}) => {
  const res = await request('POST', '/cmd', { ...opts, body: { jsonrpc: '2.0', id: rpcId++, method: 'cmd', params, trace_id: `t-measure-${rpcId}` } });
  const json = JSON.parse(res.text);
  if (json.error) throw new Error(`${params.kind}: ${json.error.message ?? JSON.stringify(json.error)}`);
  return json.result;
};
const cursorNow = async () => JSON.parse((await request('GET', '/snapshot')).text).cursor;
// A journaled no-op: the same default CLI again (one `settings-changed` event).
let defaultCli = 'claude';
const postEvent = () => cmd({ kind: 'settings-set', settings: { default_cli: defaultCli } });

// ------------------------------------------------------------------ SSE client
/** Open /stream through the remote listener; frames are classified as they arrive. */
function openStream(query, { base = REMOTE, headers = {} } = {}) {
  const frames = [];
  const state = { frames, open: true, firstFrameMs: null, startedAt: performance.now(), lastByteAt: null, gaps: [] };
  const req = http.get(`${base}/stream?${query}`, { headers: { Cookie: `sambl_device=${deviceToken}`, Origin: REMOTE, ...headers } }, (res) => {
    state.status = res.statusCode;
    let pending = '';
    res.on('data', (chunk) => {
      const now = performance.now();
      if (state.lastByteAt !== null) state.gaps.push(now - state.lastByteAt);
      state.lastByteAt = now;
      pending += chunk.toString('utf8');
      let cut;
      while ((cut = pending.indexOf('\n\n')) >= 0) {
        const raw = pending.slice(0, cut);
        pending = pending.slice(cut + 2);
        state.firstFrameMs ??= now - state.startedAt;
        // `retry:` alone, a comment, a named event (output, activity, hello, ping, reset) or an event.
        const named = /^event: (\S+)/m.exec(raw)?.[1];
        const type = raw.startsWith(':') ? 'keepalive' : named ?? (/^data: /m.test(raw) ? 'event' : 'retry');
        const id = /^id: (\d+)/m.exec(raw)?.[1];
        let seq = null;
        let data = null;
        try { data = JSON.parse(/^data: (.*)$/m.exec(raw)?.[1] ?? 'null'); } catch { /* not JSON */ }
        if (type === 'event') seq = data?.seq ?? null;
        frames.push({ type, bytes: Buffer.byteLength(raw) + 2, at: now, seq, id: id === undefined ? null : Number(id), data: type === 'event' ? null : data });
      }
    });
    res.on('end', () => { state.open = false; });
  });
  req.on('error', () => { state.open = false; });
  state.close = () => { req.destroy(); state.open = false; };
  return state;
}
const summarizeFrames = (frames, seconds) => {
  const by = {};
  for (const f of frames) {
    by[f.type] ??= { count: 0, bytes: 0 };
    by[f.type].count += 1;
    by[f.type].bytes += f.bytes;
  }
  for (const v of Object.values(by)) v.bytes_per_s = round(v.bytes / seconds, 0);
  return by;
};

// ------------------------------------------------------------------ TCP proxy (stands in for `tailscale serve`)
function startProxy(targetPort) {
  const pairs = new Set();
  const server = net.createServer((client) => {
    const pair = { client, up: net.connect(targetPort, '127.0.0.1'), dead: false };
    pairs.add(pair);
    client.on('data', (d) => { if (!pair.dead) pair.up.write(d); });
    pair.up.on('data', (d) => { if (!pair.dead) client.write(d); });
    const end = () => { pairs.delete(pair); client.destroy(); pair.up.destroy(); };
    for (const s of [client, pair.up]) { s.on('error', end); s.on('close', end); }
  });
  return new Promise((resolve) => server.listen(0, '127.0.0.1', () => resolve({
    port: server.address().port,
    connections: () => pairs.size,
    /** Every open connection is reset, as a network drop or daemon restart does. */
    reset() { for (const pair of [...pairs]) { pair.client.resetAndDestroy?.() ?? pair.client.destroy(); pair.up.destroy(); } },
    /** Every open connection goes silent and never closes (a network switch, a NAT timeout); new ones work. */
    deaden() { for (const pair of pairs) pair.dead = true; },
    close() { this.reset(); server.close(); },
  })));
}

// ------------------------------------------------------------------ run
try {
  const started = performance.now();
  for (;;) {
    if (child.exitCode !== null) throw new Error(`daemon exited:\n${daemonStderr}`);
    try { if ((await request('GET', '/snapshot')).status === 200) break; } catch { /* not up yet */ }
    await sleep(100);
    if (performance.now() - started > 300_000) throw new Error('daemon did not come up in 5 minutes');
  }
  result.startup_ms = round(performance.now() - started, 0);
  log(`daemon up in ${result.startup_ms} ms; remote listener ${REMOTE}`);
  defaultCli = JSON.parse((await request('GET', '/snapshot')).text).settings?.default_cli ?? 'claude';
  await cmd({ kind: 'remote-set-settings', settings: { enabled: true, listen: `127.0.0.1:${REMOTE_PORT}`, public_url: 'https://phone.example.net' } });
  for (let i = 0; ; i++) {
    try { if ((await request('GET', '/remote/whoami', { remote: true })).status === 401) break; } catch { /* binding */ }
    if (i > 100) throw new Error(`the remote listener did not come up on ${REMOTE}: ${JSON.stringify(await cmd({ kind: 'remote-status' }).catch((e) => e.message)).slice(0, 600)}`);
    await sleep(100);
  }

  // ---------------------------------------------------------------- pairing
  {
    const pairing = await cmd({ kind: 'remote-pair-start' });
    const t = performance.now();
    const res = await request('POST', '/pair', { remote: true, body: { code: pairing.code, name: 'measure-phone' } });
    if (res.status !== 200) throw new Error(`pair ${res.status}: ${res.text}`);
    const cookie = [res.headers['set-cookie']].flat()[0] ?? '';
    deviceToken = /sambl_device=([^;]+)/.exec(cookie)?.[1] ?? JSON.parse(res.text).token;
    const deviceId = JSON.parse(res.text).device_id;
    const attrs = cookie.split(';').slice(1).map((s) => s.trim());
    const maxAge = Number(attrs.find((a) => /^max-age=/i.test(a))?.split('=')[1]);
    result.pairing = {
      ms: round(performance.now() - t),
      cookie_attributes: attrs,
      max_age_days: Number.isFinite(maxAge) ? round(maxAge / 86400, 0) : null,
      has_expires: attrs.some((a) => /^expires=/i.test(a)),
      secure_over_plain_http: attrs.some((a) => /^secure$/i.test(a)),
    };
    await cmd({ kind: 'remote-device-set', device_id: deviceId, allow_terminal_input: true });
    log(`paired: ${attrs.join('; ')}`);
  }

  // ---------------------------------------------------------------- static bundle
  if (!SKIP.has('static')) {
    const accept = { 'Accept-Encoding': 'gzip, deflate, br' };
    const index = await request('GET', '/', { remote: true, headers: accept });
    const assets = [...new Set([...index.text.matchAll(/(?:src|href)="(\/assets\/[^"]+)"/g)].map((m) => m[1]))];
    const describe = (res) => ({
      bytes: res.buf.length,
      wire_bytes: res.wire,
      gzip: gz(res.buf),
      br: br(res.buf),
      content_encoding: res.headers['content-encoding'] ?? null,
      cache_control: res.headers['cache-control'] ?? null,
      etag: res.headers.etag ?? null,
      last_modified: res.headers['last-modified'] ?? null,
      ms: round(res.ms),
    });
    const entry = {};
    for (const asset of assets) entry[asset] = describe(await request('GET', asset, { remote: true, headers: accept }));
    const sw = await request('GET', '/sw.js', { remote: true, headers: accept });
    const etagRetry = index.headers.etag ? await request('GET', '/', { remote: true, headers: { ...accept, 'If-None-Match': index.headers.etag } }) : null;
    const dist = readdirSync(path.join(DIST, 'assets')).map((f) => ({ f, buf: readFileSync(path.join(DIST, 'assets', f)) }));
    const js = dist.filter((d) => d.f.endsWith('.js'));
    result.static = {
      index: describe(index),
      index_conditional_status: etagRetry?.status ?? 'no ETag sent',
      sw: describe(sw),
      entry_assets: entry,
      entry_total: { bytes: Object.values(entry).reduce((a, e) => a + e.bytes, 0), gzip: Object.values(entry).reduce((a, e) => a + e.gzip, 0), br: Object.values(entry).reduce((a, e) => a + e.br, 0) },
      dist_js: { files: js.length, bytes: js.reduce((a, d) => a + d.buf.length, 0), gzip: js.reduce((a, d) => a + gz(d.buf), 0) },
      dist_largest: dist.sort((a, b) => b.buf.length - a.buf.length).slice(0, 8).map((d) => ({ file: d.f, bytes: d.buf.length, gzip: gz(d.buf) })),
    };
    log(`static: entry ${result.static.entry_total.bytes} B (gzip ${result.static.entry_total.gzip}), encoding ${result.static.index.content_encoding}`);
  }

  // ---------------------------------------------------------------- snapshot
  if (!SKIP.has('snapshot')) {
    result.snapshot = {};
    for (const [name, target] of [['recent', '/snapshot'], ['full', '/snapshot?full=1']]) {
      const total = [];
      const ttfb = [];
      let last;
      for (let i = 0; i < 10; i++) {
        last = await request('GET', target, { remote: true, headers: { 'Accept-Encoding': 'gzip, deflate, br' } });
        if (last.status !== 200) throw new Error(`${target} ${last.status}: ${last.text.slice(0, 300)}`);
        total.push(last.ms);
        ttfb.push(last.ttfb);
      }
      const snap = JSON.parse(last.text);
      const keys = Object.fromEntries(Object.entries(snap)
        .map(([key, value]) => [key, Buffer.byteLength(JSON.stringify(value))])
        .sort((a, b) => b[1] - a[1]));
      const counts = Object.fromEntries(Object.entries(snap).filter(([, v]) => Array.isArray(v)).map(([k, v]) => [k, v.length]));
      result.snapshot[name] = {
        bytes: last.buf.length, wire_bytes: last.wire, gzip: gz(last.buf), br: br(last.buf), content_encoding: last.headers['content-encoding'] ?? null,
        total_ms: stats(total), ttfb_ms: stats(ttfb), bytes_by_key: keys, counts,
        message_body_bytes: (snap.messages ?? []).reduce((a, m) => a + Buffer.byteLength(m.body ?? ''), 0),
      };
      log(`${target}: ${last.buf.length} B (gzip ${result.snapshot[name].gzip}), p50 ${result.snapshot[name].total_ms.p50} ms`);
    }
  }

  // ---------------------------------------------------------------- a busy terminal
  const snap0 = JSON.parse((await request('GET', '/snapshot?full=1')).text);
  const tickerRun = (await cmd({ kind: 'run-create', name: 'measure-phone terminal', root: PROJECT })) && JSON.parse((await request('GET', '/snapshot')).text).runs.filter((r) => r.title === 'measure-phone terminal').at(-1)?.id;
  if (!tickerRun) throw new Error('could not create the terminal plan');
  await cmd({ kind: 'agent-spawn', run_id: tickerRun, pane_id: 'pane-measure-ticker', profile: { name: 'ticker', binary: path.join(FAKEBIN, 'ticker.exe'), args: ['--tick'], profile: '' } });
  for (let i = 0; i < 50 && !ticker; i++) {
    ticker = JSON.parse((await request('GET', '/snapshot')).text).agents.find((a) => a.pane_id === 'pane-measure-ticker')?.id;
    if (!ticker) await sleep(200);
  }
  if (!ticker) throw new Error('the ticker terminal did not register');
  result.agents_live = snap0.agents?.length ?? null;

  // ---------------------------------------------------------------- stream
  if (!SKIP.has('stream')) {
    const cursor = await cursorNow();
    const s = openStream(`cursor=${cursor}&activity=1&pane=${encodeURIComponent(`1.0.${ticker}`)}`);
    await sleep(1000);
    const t0 = performance.now();
    const fromFrame = s.frames.length;
    let posted = 0;
    while (performance.now() - t0 < SECONDS * 1000) {
      const tick = performance.now();
      await postEvent();
      posted += 1;
      await sleep(Math.max(0, EVENT_EVERY_MS - (performance.now() - tick)));
    }
    const elapsed = (performance.now() - t0) / 1000;
    const frames = s.frames.slice(fromFrame);
    s.close();
    const delivered = frames.filter((f) => f.type === 'event').length;
    result.stream = {
      first_frame_ms: round(s.firstFrameMs),
      steady: { seconds: round(elapsed), events_posted: posted, journal_events: (await cursorNow()) - cursor, events_delivered: delivered, frames: summarizeFrames(frames, elapsed) },
    };
    // Idle: no panes, no events; the longest silence is what a proxy or NAT sees.
    const idle = openStream(`cursor=${await cursorNow()}&activity=1`);
    await sleep(40_000);
    idle.close();
    result.stream.idle = { seconds: 40, longest_gap_ms: round(Math.max(0, ...idle.gaps), 0), frames: summarizeFrames(idle.frames, 40) };
    // Resume: what a reopen at the last seq and at the original cursor deliver.
    const c0 = await cursorNow();
    const a = openStream(`cursor=${c0}&activity=1`);
    for (let i = 0; i < 3; i++) { await postEvent(); await sleep(300); }
    await sleep(800);
    const lastSeq = Math.max(c0, ...a.frames.filter((f) => f.seq !== null).map((f) => f.seq));
    a.close();
    for (let i = 0; i < 5; i++) await postEvent();
    const lastId = Math.max(0, ...a.frames.filter((f) => f.id !== null).map((f) => f.id));
    const atSeq = openStream(`cursor=${lastSeq}&activity=1`);
    const atOrigin = openStream(`cursor=${c0}&activity=1`);
    // An EventSource's own retry: the original URL plus the last `id:` it saw.
    const retried = lastId ? openStream(`cursor=${c0}&activity=1`, { headers: { 'Last-Event-ID': String(lastId) } }) : null;
    await sleep(1500);
    atSeq.close();
    atOrigin.close();
    retried?.close();
    const seqs = (st) => st.frames.filter((f) => f.type === 'event').map((f) => f.seq);
    result.stream.resume = {
      seen_before_close: seqs(a).length,
      posted_while_closed: 5,
      reopen_at_last_seq_delivers: seqs(atSeq).length,
      reopen_at_original_cursor_delivers: seqs(atOrigin).length,
      duplicates_on_original_cursor: seqs(atOrigin).filter((q) => q <= lastSeq).length,
      sse_id_field_sent: a.frames.some((f) => f.type === 'event' && f.id !== null),
      retry_field_sent: a.frames.some((f) => f.type === 'retry'),
      reopen_with_last_event_id_delivers: retried ? seqs(retried).length : null,
      duplicates_with_last_event_id: retried ? seqs(retried).filter((q) => q <= lastSeq).length : null,
    };
    log(`stream: ${delivered} events in ${round(elapsed)} s, idle gap ${result.stream.idle.longest_gap_ms} ms`);
  }

  // ---------------------------------------------------------------- app API
  if (!SKIP.has('app')) result.app = await measureApp();

  // ---------------------------------------------------------------- terminal replay
  if (!SKIP.has('terminal')) {
    await sleep(2000);
    const samples = [];
    let tail;
    for (let i = 0; i < 5; i++) {
      const t = performance.now();
      const res = await request('POST', '/cmd', { remote: true, body: { jsonrpc: '2.0', id: rpcId++, method: 'cmd', params: { kind: 'session-tail', agent_id: ticker, max_bytes: 256 * 1024 } } });
      samples.push(performance.now() - t);
      tail = { response_bytes: res.buf.length, tail_bytes: Buffer.byteLength(JSON.parse(res.text).result?.tail ?? '') };
    }
    result.terminal = { session_tail_256k: { ms: stats(samples), ...tail } };
  }

  // ---------------------------------------------------------------- browser
  if (BROWSER !== 'none' && !SKIP.has('browser')) result.browser = await measureBrowser();
} catch (error) {
  result.error = error.stack ?? String(error);
  console.error(error);
} finally {
  await stopDaemon();
  mkdirSync(OUT, { recursive: true });
  const file = path.join(OUT, `phone-${LABEL}.json`);
  writeFileSync(file, `${JSON.stringify(result, null, 2)}\n`);
  log(`wrote ${file}`);
  if (!process.env.SAMBL_E2E_KEEP) {
    rmSync(SCRATCH, { recursive: true, force: true });
    rmSync(WORKTREES, { recursive: true, force: true });
  }
}
process.exit(result.error ? 1 : 0);

// ------------------------------------------------------------------ the app API
/** The app API's phone-sized reads and slim stream; `{ supported: false }` on a daemon without it. */
async function measureApp() {
  const caps = await request('GET', '/app/capabilities', { remote: true });
  if (caps.status !== 200) return { supported: false, status: caps.status };
  const out = { supported: true, features: JSON.parse(caps.text).features, limits: JSON.parse(caps.text).limits, reads: {} };
  const accept = { 'Accept-Encoding': 'gzip, deflate, br' };
  const measureRead = async (name, target) => {
    const total = [];
    let last;
    for (let i = 0; i < 10; i++) {
      last = await request('GET', target, { remote: true, headers: accept });
      if (last.status !== 200) throw new Error(`${target} ${last.status}: ${last.text.slice(0, 300)}`);
      total.push(last.ms);
    }
    const tag = last.headers.etag;
    const again = tag ? await request('GET', target, { remote: true, headers: { ...accept, 'If-None-Match': tag } }) : null;
    out.reads[name] = {
      bytes: last.buf.length, wire_bytes: last.wire, content_encoding: last.headers['content-encoding'] ?? null,
      total_ms: stats(total), etag_revalidation_status: again?.status ?? null,
    };
    log(`${target}: ${last.buf.length} B (wire ${last.wire}), p50 ${out.reads[name].total_ms.p50} ms`);
    return JSON.parse(last.text);
  };
  const inbox = await measureRead('inbox', '/app/inbox');
  out.reads.inbox.rows = { briefs: inbox.briefs.length, more: inbox.more, attention: inbox.attention.length };
  const conversations = await measureRead('conversations', '/app/conversations');
  out.reads.conversations.rows = conversations.conversations.length;
  const plans = await measureRead('plans', '/app/plans');
  out.reads.plans.rows = plans.plans.length;
  const agents = await measureRead('agents', '/app/agents');
  out.reads.agents.rows = agents.agents.length;
  // The first conversation with lines (the Coordinator's, when it has some), default and maximum
  // page; the plan with the most stages.
  const busiest = conversations.conversations.find((c) => c.last);
  if (busiest) {
    const page = await measureRead('messages_page', `/app/conversations/${encodeURIComponent(busiest.run_id)}/messages`);
    out.reads.messages_page.rows = page.lines.length;
    out.reads.messages_page.more_before = page.more_before;
    const max = await measureRead('messages_page_max', `/app/conversations/${encodeURIComponent(busiest.run_id)}/messages?limit=100000`);
    out.reads.messages_page_max.rows = max.lines.length;
  }
  const biggest = [...plans.plans].sort((a, b) => b.stages_total - a.stages_total)[0];
  if (biggest) {
    const detail = await measureRead('plan_detail', `/app/plans/${encodeURIComponent(biggest.run_id)}`);
    out.reads.plan_detail.rows = { stages: detail.stages.length, attempts: detail.attempts.length, omitted_attempts: detail.omitted_attempts, checks: detail.checks.length, omitted_checks: detail.omitted_checks };
  }
  // The slim stream under the same load as the full one.
  const cursor = await cursorNow();
  const s = openStream(`slim=1&since=${cursor}&pane=${encodeURIComponent(`1.0.${ticker}`)}`);
  await sleep(1000);
  const t0 = performance.now();
  const from = s.frames.length;
  let posted = 0;
  while (performance.now() - t0 < SECONDS * 1000) {
    const tick = performance.now();
    await postEvent();
    posted += 1;
    await sleep(Math.max(0, EVENT_EVERY_MS - (performance.now() - tick)));
  }
  const elapsed = (performance.now() - t0) / 1000;
  const frames = s.frames.slice(from);
  s.close();
  out.slim_stream = {
    first_frame_ms: round(s.firstFrameMs), hello: s.frames.find((f) => f.type === 'hello')?.data ?? null,
    steady: { seconds: round(elapsed), events_posted: posted, frames: summarizeFrames(frames, elapsed) },
  };
  // Far behind: a reset to the head instead of a replay of the gap.
  const head = await cursorNow();
  const behind = openStream(`slim=1&since=${Math.max(0, head - 50_000)}`);
  await sleep(1500);
  behind.close();
  out.slim_stream.resume_far_behind = {
    asked_behind: Math.min(head, 50_000),
    reset: behind.frames.find((f) => f.type === 'reset')?.data ?? null,
    events_replayed: behind.frames.filter((f) => f.type === 'event').length,
    first_frame_ms: round(behind.firstFrameMs),
  };
  log(`slim stream: ${JSON.stringify(out.slim_stream.steady.frames)}`);
  return out;
}

// ------------------------------------------------------------------ the browser phases
async function measureBrowser() {
  const { chromium, webkit } = await import('playwright-core');
  const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
  const browser = BROWSER === 'webkit'
    ? await webkit.launch()
    : await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
  const chromiumOnly = BROWSER !== 'webkit';
  const proxy = await startProxy(REMOTE_PORT);
  const ORIGIN = `http://127.0.0.1:${proxy.port}`;
  const out = {};
  const context = await browser.newContext({
    viewport: { width: 390, height: 844 }, deviceScaleFactor: 3, isMobile: chromiumOnly, hasTouch: true,
    userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1',
  });
  // The device cookie as pairing set it (SameSite=Strict, HttpOnly), for the proxy's origin.
  await context.addCookies([{ name: 'sambl_device', value: deviceToken, domain: '127.0.0.1', path: '/', httpOnly: true, sameSite: 'Strict' }]);
  // React's DevTools hook, so a production build reports its commits: while `__samblProfile` is
  // on, each commit records when it happened and how many components rendered in it (fibers new
  // since the last commit with React's PerformedWork flag), by component name (minified).
  await context.addInitScript(() => {
    const seen = { fibers: new WeakSet() };
    window.__samblCommits = [];
    window.__samblProfile = false;
    window.__REACT_DEVTOOLS_GLOBAL_HOOK__ = {
      supportsFiber: true,
      renderers: new Map(),
      inject(renderer) { this.renderers.set(1, renderer); return 1; },
      checkDCE() {},
      onScheduleFiberRoot() {},
      onCommitFiberUnmount() {},
      onPostCommitFiberRoot() {},
      onCommitFiberRoot(_id, root) {
        if (!window.__samblProfile) return;
        const at = performance.now();
        const fibers = new WeakSet();
        const names = {};
        let rendered = 0;
        let total = 0;
        const stack = [root.current];
        while (stack.length) {
          const fiber = stack.pop();
          fibers.add(fiber);
          if ([0, 1, 11, 14, 15].includes(fiber.tag)) {
            total += 1;
            if (!seen.fibers.has(fiber) && (fiber.flags & 1)) {
              rendered += 1;
              const type = fiber.type?.type ?? fiber.type?.render ?? fiber.type;
              const name = type?.displayName || type?.name || '?';
              names[name] = (names[name] ?? 0) + 1;
            }
          }
          if (fiber.sibling) stack.push(fiber.sibling);
          if (fiber.child) stack.push(fiber.child);
        }
        seen.fibers = fibers;
        window.__samblCommits.push({ at, rendered, total, names, walk_ms: performance.now() - at });
      },
    };
  });
  const page = await context.newPage();
  const cdp = chromiumOnly ? await context.newCDPSession(page) : null;
  if (cdp) await cdp.send('Performance.enable');
  const metrics = async () => (cdp ? Object.fromEntries((await cdp.send('Performance.getMetrics')).metrics.map((m) => [m.name, m.value])) : {});

  // Every request the page makes; snapshot fetches with their start, end and size. Their bodies are
  // never read here: Chromium keeps no body of tens of MB for the debugger.
  const requests = [];
  const snapshots = [];
  const bySnapshotRequest = new Map();
  page.on('request', (req) => {
    const url = new URL(req.url());
    let kind = url.pathname;
    if (kind === '/cmd') { try { kind = `cmd:${JSON.parse(req.postData() ?? '{}').params?.kind}`; } catch { /* not JSON */ } }
    requests.push({ kind, at: performance.now(), url: req.url(), resourceType: req.resourceType() });
    if (kind === '/snapshot') {
      const entry = { start: Date.now(), end: null, bytes: null, failed: false, full: url.searchParams.has('full') };
      snapshots.push(entry);
      bySnapshotRequest.set(req, entry);
    }
  });
  page.on('requestfinished', async (req) => {
    const entry = bySnapshotRequest.get(req);
    if (!entry) return;
    entry.end = Date.now();
    try {
      entry.bytes = (await req.sizes()).responseBodySize;
    } catch {
      entry.bytes = Number((await req.response())?.headers()['content-length'] ?? NaN);
    }
  });
  page.on('requestfailed', (req) => {
    const entry = bySnapshotRequest.get(req);
    if (entry) { entry.failed = true; entry.end = Date.now(); }
  });
  /** When (epoch ms) each snapshot the page applied was done (`sambl:apply-snapshot`, store.ts). */
  const appliedAt = () => page.evaluate(() => performance.getEntriesByName('sambl:apply-snapshot')
    .map((m) => performance.timeOrigin + m.startTime + m.duration)).catch(() => []);
  const connState = () => page.evaluate(() => {
    const dot = document.querySelector('.ph-conn');
    const banner = document.querySelector('.ph-banner')?.textContent ?? null;
    return { live: !!dot?.classList.contains('conn-live'), cls: dot?.className ?? null, banner };
  });
  const waitLive = async (limitMs = 120_000) => {
    const t = performance.now();
    await page.waitForFunction(() => document.querySelector('.ph-conn')?.classList.contains('conn-live'), null, { timeout: limitMs, polling: 50 });
    return performance.now() - t;
  };
  // An event journaled before epoch `since` is on the page once a snapshot fetched after `since` was
  // applied. One refresh runs at a time (coalesce.ts: fetch, then apply), so the first apply that ends
  // after such a fetch started is that fetch's. Returns ms from `since`, or null after `limitMs`.
  const freshAfter = async (since, limitMs) => {
    for (;;) {
      const fetch = snapshots.find((s) => s.start >= since && !s.failed);
      if (fetch) {
        const done = (await appliedAt()).find((at) => at >= fetch.start);
        if (done !== undefined) return done - since;
      }
      if (Date.now() - since > limitMs) return null;
      await sleep(100);
    }
  };
  /** Journal one event; returns when it was journaled (epoch ms). */
  const postAndStamp = async () => { await postEvent(); return Date.now(); };
  const netBytes = [];
  if (cdp) {
    await cdp.send('Network.enable');
    cdp.on('Network.loadingFinished', (e) => netBytes.push(e.encodedDataLength));
  }
  const loadOnce = async (name, { throttle = false, clearCache = true } = {}) => {
    if (cdp && clearCache) {
      // Cold: no HTTP cache, no service worker or its cache; the device cookie stays.
      await cdp.send('Network.clearBrowserCache');
      await cdp.send('Storage.clearDataForOrigin', { origin: ORIGIN, storageTypes: 'service_workers,cache_storage' });
      await page.goto('about:blank');
    }
    if (cdp) {
      await cdp.send('Network.emulateNetworkConditions', throttle
        ? { offline: false, latency: 100, downloadThroughput: 10e6 / 8, uploadThroughput: 3e6 / 8 }
        : { offline: false, latency: 0, downloadThroughput: -1, uploadThroughput: -1 });
      await cdp.send('Emulation.setCPUThrottlingRate', { rate: throttle ? 4 : 1 });
    }
    netBytes.length = 0;
    const from = requests.length;
    const t = performance.now();
    await page.goto(`${ORIGIN}/`, { waitUntil: 'commit' });
    await waitLive(180_000);
    const ms = performance.now() - t;
    const reqs = requests.slice(from);
    const types = {};
    for (const r of reqs) types[r.resourceType] = (types[r.resourceType] ?? 0) + 1;
    out[name] = {
      ms_to_live: round(ms, 0),
      requests: reqs.length,
      by_type: types,
      network_bytes: cdp ? netBytes.reduce((a, b) => a + b, 0) : null,
      snapshot_fetches: reqs.filter((r) => r.kind === '/snapshot').length,
    };
    if (cdp) {
      await cdp.send('Emulation.setCPUThrottlingRate', { rate: 1 });
      await cdp.send('Network.emulateNetworkConditions', { offline: false, latency: 0, downloadThroughput: -1, uploadThroughput: -1 });
    }
    log(`${name}: live after ${out[name].ms_to_live} ms, ${out[name].requests} requests, ${out[name].network_bytes} B`);
  };

  try {
    await loadOnce('cold_load');
    await loadOnce('cold_load_phone_network', { throttle: true });
    await sleep(3000);
    await loadOnce('warm_reload', { clearCache: false });
    out.service_worker = await page.evaluate(async () => ({
      controlled: !!navigator.serviceWorker?.controller,
      registrations: (await navigator.serviceWorker?.getRegistrations?.())?.length ?? 0,
    }));

    // Steady state on Briefs, the default tab.
    await page.locator('[data-tab=briefs]').click();
    await sleep(2000);
    {
      await page.evaluate(() => {
        performance.clearMeasures('sambl:apply-snapshot');
        window.__longTasks = [];
        try {
          new PerformanceObserver((list) => { for (const e of list.getEntries()) window.__longTasks.push(e.duration); }).observe({ type: 'longtask', buffered: false });
        } catch { /* no longtask support */ }
      });
      const m0 = await metrics();
      const from = requests.length;
      const snapFrom = snapshots.length;
      netBytes.length = 0;
      const fresh = [];
      const t0 = performance.now();
      while (performance.now() - t0 < SECONDS * 1000) {
        const tick = performance.now();
        const lag = await freshAfter(await postAndStamp(), Math.max(EVENT_EVERY_MS * 3, 20_000));
        fresh.push(lag);
        await sleep(Math.max(0, EVENT_EVERY_MS - (performance.now() - tick)));
      }
      const elapsed = (performance.now() - t0) / 1000;
      const m1 = await metrics();
      const snaps = snapshots.slice(snapFrom);
      const kinds = {};
      for (const r of requests.slice(from)) kinds[r.kind] = (kinds[r.kind] ?? 0) + 1;
      const applied = await page.evaluate(() => performance.getEntriesByName('sambl:apply-snapshot').map((m) => m.duration));
      const longTasks = await page.evaluate(() => window.__longTasks ?? []);
      out.steady_briefs = {
        seconds: round(elapsed),
        events_posted: fresh.length,
        requests_by_kind: kinds,
        snapshot_fetches: snaps.length,
        snapshot_bytes_total: snaps.reduce((a, s) => a + (s.bytes || 0), 0),
        snapshot_bytes_per_minute: round(snaps.reduce((a, s) => a + (s.bytes || 0), 0) / elapsed * 60, 0),
        snapshot_fetch_ms: stats(snaps.filter((s) => s.end !== null && !s.failed).map((s) => s.end - s.start)),
        network_bytes: cdp ? netBytes.reduce((a, b) => a + b, 0) : null,
        event_to_fresh_ms: stats(fresh.filter((x) => x !== null)),
        events_never_fresh: fresh.filter((x) => x === null).length,
        script_ms_per_snapshot: cdp && snaps.length ? round((m1.ScriptDuration - m0.ScriptDuration) * 1000 / snaps.length) : null,
        task_ms_per_second: cdp ? round((m1.TaskDuration - m0.TaskDuration) * 1000 / elapsed) : null,
        js_heap_mb: cdp ? round(m1.JSHeapUsedSize / 1e6) : null,
        apply_snapshot_ms: stats(applied),
        long_tasks: { count: longTasks.length, total_ms: round(longTasks.reduce((a, b) => a + b, 0), 0), max_ms: round(Math.max(0, ...longTasks), 0) },
      };
      // The same, with the CPU of a phone (4x slower).
      if (cdp) {
        await cdp.send('Emulation.setCPUThrottlingRate', { rate: 4 });
        const n0 = await metrics();
        const s0 = snapshots.length;
        const lags = [];
        const t1 = performance.now();
        while (performance.now() - t1 < Math.min(SECONDS, 20) * 1000) {
          const tick = performance.now();
          lags.push(await freshAfter(await postAndStamp(), Math.max(EVENT_EVERY_MS * 3, 20_000)));
          await sleep(Math.max(0, EVENT_EVERY_MS - (performance.now() - tick)));
        }
        const n1 = await metrics();
        const count = snapshots.length - s0;
        out.steady_briefs.cpu_4x = {
          snapshot_fetches: count,
          script_ms_per_snapshot: count ? round((n1.ScriptDuration - n0.ScriptDuration) * 1000 / count) : null,
          task_ms_per_second: round((n1.TaskDuration - n0.TaskDuration) * 1000 / ((performance.now() - t1) / 1000)),
          event_to_fresh_ms: stats(lags.filter((x) => x !== null)),
        };
        await cdp.send('Emulation.setCPUThrottlingRate', { rate: 1 });
      }
      log(`steady: ${out.steady_briefs.snapshot_fetches} snapshots, ${out.steady_briefs.snapshot_bytes_per_minute} B/min, fresh p50 ${out.steady_briefs.event_to_fresh_ms.p50} ms`);
    }

    // React's share of a snapshot: commits per snapshot, components rendered per commit, and the
    // time from the end of `sambl:apply-snapshot` (the store's set) to React's commit.
    {
      await page.evaluate(() => {
        performance.clearMeasures('sambl:apply-snapshot');
        window.__samblCommits = [];
        window.__samblProfile = true;
      });
      const posted = [];
      const t0 = performance.now();
      while (performance.now() - t0 < Math.min(SECONDS, 20) * 1000) {
        const tick = performance.now();
        posted.push(await freshAfter(await postAndStamp(), 20_000));
        await sleep(Math.max(0, EVENT_EVERY_MS - (performance.now() - tick)));
      }
      const { commits, applies } = await page.evaluate(() => {
        window.__samblProfile = false;
        return {
          commits: window.__samblCommits,
          applies: performance.getEntriesByName('sambl:apply-snapshot').map((m) => ({ start: m.startTime, end: m.startTime + m.duration })),
        };
      });
      // Each apply's first commit after it: React rendering the snapshot's changes.
      const afterApply = applies.map((a) => commits.find((c) => c.at >= a.end)).filter(Boolean);
      const commitLag = applies.map((a) => { const c = commits.find((x) => x.at >= a.end); return c ? c.at - a.end : null; }).filter((x) => x !== null);
      const names = {};
      for (const c of afterApply) for (const [n, k] of Object.entries(c.names)) names[n] = (names[n] ?? 0) + k;
      out.react_briefs = {
        events_posted: posted.length,
        snapshots_applied: applies.length,
        commits: commits.length,
        apply_ms: stats(applies.map((a) => a.end - a.start)),
        apply_end_to_commit_ms: stats(commitLag),
        components_rendered_per_snapshot: stats(afterApply.map((c) => c.rendered)),
        components_mounted: afterApply.at(-1)?.total ?? null,
        most_rendered: Object.entries(names).sort((a, b) => b[1] - a[1]).slice(0, 12).map(([name, count]) => ({ name, per_snapshot: round(count / Math.max(1, afterApply.length)) })),
        note: 'production build: names are minified; apply_end_to_commit_ms includes this tool walking the fiber tree only after the commit',
      };
      log(`react: ${out.react_briefs.components_rendered_per_snapshot.p50} of ${out.react_briefs.components_mounted} components per snapshot, commit ${out.react_briefs.apply_end_to_commit_ms.p50} ms after apply`);
    }

    // The terminal screen: Agents, then the ticker.
    {
      await page.locator('[data-tab=agents]').click();
      const from = requests.length;
      const m0 = await metrics();
      const t = performance.now();
      const tail = page.waitForResponse((r) => new URL(r.url()).pathname === '/cmd' && (r.request().postData() ?? '').includes('session-tail'), { timeout: 30_000 });
      tail.catch(() => {});
      await page.locator(`[data-agent="${ticker}"]`).click();
      const tailBytes = (await (await tail).body()).length;
      const firstOutput = performance.now() - t;
      await sleep(10_000);
      const m1 = await metrics();
      const reqs = requests.slice(from);
      out.terminal = {
        ms_to_first_output: round(firstOutput, 0),
        first_tail_response_bytes: tailBytes,
        session_tail_calls: reqs.filter((r) => r.kind === 'cmd:session-tail').length,
        stream_opens: reqs.filter((r) => r.kind === '/stream').length,
        script_ms_per_second: cdp ? round((m1.ScriptDuration - m0.ScriptDuration) * 1000 / ((performance.now() - t) / 1000)) : null,
      };
      // Back out: the subscription lingers, then the stream reopens without it.
      const back = requests.length;
      await page.locator('.ph-back').click();
      await sleep(6500);
      out.terminal.stream_opens_after_leaving = requests.slice(back).filter((r) => r.kind === '/stream').length;
      await page.locator('[data-tab=briefs]').click();
      log(`terminal: first output ${out.terminal.ms_to_first_output} ms, ${out.terminal.stream_opens} stream opens`);
    }

    // Chat's "Load older messages" once a plan was opened (the store's view is then 'orch'): from
    // then on every event refetches the full snapshot (wantsFullSnapshot, store.ts).
    {
      await page.locator('[data-tab=plans]').click();
      await page.locator('article.plan-card[data-plan]').first().click({ timeout: 10_000 }).catch(() => {});
      await sleep(1500);
      await page.locator('[data-tab=chat]').click();
      await sleep(1000);
      const older = page.getByRole('button', { name: 'Load older messages' });
      const button = (await older.count()) > 0;
      const snapFrom = snapshots.length;
      if (button) await older.first().click();
      const t0 = Date.now();
      for (let i = 0; i < 5; i++) { await postEvent(); await sleep(EVENT_EVERY_MS); }
      await sleep(8000);
      const snaps = snapshots.slice(snapFrom);
      const full = snaps.filter((x) => x.full);
      out.full_history_after_load_older = {
        load_older_button_shown: button,
        events_posted: 5,
        seconds: round((Date.now() - t0) / 1000),
        snapshot_fetches: snaps.length,
        full_snapshot_fetches: full.length,
        full_snapshot_bytes: full.reduce((a, x) => a + (x.bytes || 0), 0),
        full_fetch_ms: stats(full.filter((x) => x.end !== null && !x.failed).map((x) => x.end - x.start)),
      };
      log(`load older: button ${button}, ${full.length} full snapshots of ${snaps.length}`);
      // A reload forgets fullHistory and the plan selection.
      await page.reload({ waitUntil: 'commit' });
      await waitLive(120_000).catch(() => {});
      await page.locator('[data-tab=briefs]').click().catch(() => {});
    }

    // A connection reset (network drop, daemon restart): until live and fresh again.
    const scenario = async (name, { before, during, after, holdMs = 0, limitMs = 90_000 }) => {
      await sleep(1500);
      const from = requests.length;
      const snapFrom = snapshots.length;
      await before?.();
      const t = performance.now();
      if (holdMs) {
        const end = performance.now() + holdMs;
        while (performance.now() < end) { await postEvent(); await sleep(EVENT_EVERY_MS); }
      }
      await during?.();
      const resumed = performance.now();
      const stamped = await postAndStamp();
      const resumedEpoch = Date.now() - (performance.now() - resumed);
      const states = [];
      let liveAt = null;
      let freshAt = null;
      while (performance.now() - resumed < limitMs) {
        const st = await connState().catch(() => ({ live: false, cls: 'evaluate failed', banner: null }));
        if (!states.length || states.at(-1).cls !== st.cls || states.at(-1).banner !== st.banner) states.push({ at_ms: round(performance.now() - resumed, 0), cls: st.cls, banner: st.banner });
        if (freshAt === null) {
          const lag = await freshAfter(stamped, 0);
          if (lag !== null) freshAt = lag + (stamped - resumedEpoch);
        }
        if (st.live && liveAt === null && states.some((x) => !/conn-live/.test(x.cls ?? ''))) liveAt = performance.now() - resumed;
        if (freshAt !== null && (liveAt !== null || !states.some((x) => !/conn-live/.test(x.cls ?? '')))) break;
        // Events keep coming meanwhile, as they do on a working daemon.
        await postEvent();
        await sleep(500);
      }
      await after?.();
      // Dead connections stay dead: drop them so the next scenario starts clean.
      proxy.reset();
      const reqs = requests.slice(from);
      out[name] = {
        ms_to_fresh: freshAt === null ? `not within ${limitMs} ms` : round(freshAt, 0),
        ms_to_live_again: liveAt === null ? null : round(liveAt, 0),
        ui_said_live_throughout: !states.some((x) => !/conn-live/.test(x.cls ?? '')),
        states,
        snapshot_fetches: reqs.filter((r) => r.kind === '/snapshot').length,
        stream_opens: reqs.filter((r) => r.kind === '/stream').length,
      };
      log(`${name}: fresh ${out[name].ms_to_fresh}, live again ${out[name].ms_to_live_again}, said live throughout ${out[name].ui_said_live_throughout}`);
      // Start the next scenario from a clean, live page.
      await page.reload({ waitUntil: 'commit' });
      await waitLive(120_000).catch(() => {});
    };
    await scenario('drop', { during: () => proxy.reset() });
    await scenario('dead_link', { during: () => proxy.deaden(), limitMs: 90_000 });
    if (cdp) {
      await scenario('freeze_reset', {
        before: () => cdp.send('Page.setWebLifecycleState', { state: 'frozen' }),
        holdMs: 30_000,
        during: async () => { proxy.reset(); await cdp.send('Page.setWebLifecycleState', { state: 'active' }); },
      });
      await scenario('freeze_dead', {
        before: () => cdp.send('Page.setWebLifecycleState', { state: 'frozen' }),
        holdMs: 30_000,
        during: async () => { proxy.deaden(); await cdp.send('Page.setWebLifecycleState', { state: 'active' }); },
        limitMs: 90_000,
      });
    }
    out.proxy = 'a TCP proxy in front of the remote listener, standing in for tailscale serve';
  } catch (error) {
    out.error = error.stack ?? String(error);
    await page.screenshot({ path: path.join(SCRATCH, 'failure.png') }).catch(() => {});
    console.error(error);
  } finally {
    await browser.close();
    proxy.close();
  }
  return out;
}
