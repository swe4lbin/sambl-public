// Daemon latency on a COPY of the live journal (docs/verification/perf/README.md).
//
//   node packages/ui/scripts/measure-daemon-perf.mjs --bin <dir with sambld.exe> --label before|after
//        [--journal <key>] [--source <dir>] [--port 4721] [--seconds 60] [--pollers 5] [--interval 100] [--terminals 8]
//
// --source <dir> copies <dir>/<key>.db (+ -wal) instead of the live folder: take one byte copy of
// the live journal first and pass it to the before and the after run, so both measure the same data.
//
// It never opens the live journal and never talks to :4499:
// 1. Copies %APPDATA%\sambl\journals\<key>.db (+ -wal) byte for byte into a scratch data dir
//    (default key: the most recently written journal).
// 2. Sanitizes the COPY so a daemon started on it cannot touch the user's repos or agents: a new
//    journal id (other worktree namespace), every plan paused, run roots, plan/worker checkout
//    paths and pane folders pointed at a folder that does not exist, workspace worktree roots
//    moved to scratch. Test mode (SAMBL_TEST_MODE=1) swaps every agent CLI for a compiled fake.
// 3. Starts `sambld serve-http` on the copy (port --port) and measures:
//    - startup: until GET /snapshot answers (includes the schema-3 migration on a new binary),
//    - snapshot: 20 sequential GET /snapshot and /snapshot?full=1 each, latency and size,
//    - load: --terminals live terminals (fake tickers; the live daemon runs about as many PTYs,
//      and an older build's exit poll costs grow with them). For --seconds, --pollers clients
//      each POST session-tail for the first terminal every
//      --interval ms (keep-alive), one SSE /stream open like the UI, and a probe POSTing a cheap
//      /cmd (worker-heartbeat of an unknown attempt: lock wait + exit poll + lookup) every 250 ms.
//      Reports p50/p95/p99/max for session-tail, the probe, and all /cmd together.
//    - stream replay: a new /stream at cursor 0 until it delivered every event, with the probe
//      timing /cmd meanwhile (`stream_replay`),
//    - resize burst: 200 session-resize calls with the size the pane already has, then 20 that
//      change it, and how many pane-resized rows they journaled (`resize_burst`),
//    - journal: the copy's size (db and WAL apart) and event counts by kind before and after,
//      and the panes table's row count (`panes_rows`).
// 4. Stops only its own daemon (and the job-held children) and writes
//    docs/verification/perf/<label>.json (VERIFY_OUT=<dir> writes elsewhere).
//
// --scenario dispatch measures what worker dispatch does to everything else, on an empty journal
// (no copy of the live one):
//   node packages/ui/scripts/measure-daemon-perf.mjs --scenario dispatch --bin <dir> --label <label>
//        [--repos 6] [--files 3000] [--plans 3] [--port 4721]
// It builds a multi-repo workspace of --repos Git repos with --files files each (scratch only),
// opens one fake ticker terminal (output every 200 ms) subscribed on a /stream like the UI, and
// probes /cmd every 100 ms. Then, --plans times, it creates a plan on the workspace (isolated
// workers, auto start) and adds a stage touching every repo: the dispatch creates a plan branch
// and plan worktree per repo and a worker worktree per repo, then starts a fake worker. Per plan:
// how long `plan-add-stage` took to answer, how long until the worker ran, the probe latencies
// meanwhile and the longest gap between the terminal's output frames (the ticker writes every
// 200 ms, so a gap far above that is a frozen terminal). Scratch goes to SAMBL_SCRATCH_DIR when set.
import path from 'node:path';
import http from 'node:http';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import { daemonToken } from './lib/daemon-auth.mjs';
import { markE2eScratch } from './lib/e2e-isolation.mjs';
import { DatabaseSync } from 'node:sqlite';

const here = path.dirname(fileURLToPath(import.meta.url));
const arg = (name, fallback) => {
  const i = process.argv.indexOf(`--${name}`);
  return i > 0 && process.argv[i + 1] !== undefined ? process.argv[i + 1] : fallback;
};
const LABEL = arg('label', 'run');
const BIN = path.resolve(arg('bin', path.resolve(here, '../../../target/debug')));
const PORT = Number(arg('port', 4721));
const SECONDS = Number(arg('seconds', 60));
const POLLERS = Number(arg('pollers', 5));
const INTERVAL = Number(arg('interval', 100));
const TERMINALS = Math.max(1, Number(arg('terminals', 8)));
const SCENARIO = arg('scenario', 'load');
const REPOS = Math.max(1, Number(arg('repos', 6)));
const FILES = Math.max(1, Number(arg('files', 3000)));
const PLANS = Math.max(1, Number(arg('plans', 3)));
if (!['load', 'dispatch'].includes(SCENARIO)) throw new Error(`unknown --scenario ${SCENARIO}`);
if (PORT === 4499) throw new Error('refusing to use the live daemon port 4499');
const OUT = path.resolve(process.env.VERIFY_OUT ?? path.resolve(here, '../../../docs/verification/perf'));
const TEMP = process.env.SAMBL_SCRATCH_DIR || process.env.TEMP || process.env.TMP;
const SCRATCH = path.join(TEMP, `sambl-perf-${LABEL}-${process.pid}`);
const DATA = path.join(SCRATCH, 'data');
const JOURNALS = path.join(DATA, 'journals');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const NOWHERE = path.join(SCRATCH, 'nowhere');
const PROJECT = path.join(SCRATCH, 'project');
const DAEMON = `http://127.0.0.1:${PORT}`;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (line) => console.log(`[${new Date().toISOString().slice(11, 19)}] ${line}`);

// ------------------------------------------------------------------ the copy
const LIVE = path.resolve(arg('source', path.join(process.env.APPDATA, 'sambl', 'journals')));
const liveKey = SCENARIO !== 'load' ? null : arg('journal', null) ?? readdirSync(LIVE)
  .filter((f) => f.endsWith('.db'))
  .map((f) => {
    const wal = path.join(LIVE, `${f}-wal`);
    const at = Math.max(statSync(path.join(LIVE, f)).mtimeMs, existsSync(wal) ? statSync(wal).mtimeMs : 0);
    return { key: f.slice(0, -3), at };
  })
  .sort((a, b) => b.at - a.at)[0]?.key;
if (SCENARIO === 'load' && !liveKey) throw new Error(`no journal in ${LIVE}`);
mkdirSync(JOURNALS, { recursive: true });
mkdirSync(FAKEBIN, { recursive: true });
mkdirSync(PROJECT, { recursive: true });
markE2eScratch(SCRATCH);
const copy = (key) => {
  const target = path.join(JOURNALS, `${key}.db`);
  // Bytes only: the live file is never opened as a database.
  copyFileSync(path.join(LIVE, `${liveKey}.db`), target);
  if (existsSync(path.join(LIVE, `${liveKey}.db-wal`))) copyFileSync(path.join(LIVE, `${liveKey}.db-wal`), `${target}-wal`);
  return target;
};

// ------------------------------------------------------------------ fakes
const FAKE = `use std::io::{BufRead, Write};
fn main() {
    // The daemon's test guard launches only binaries holding this marker as agents.
    if std::env::args().any(|a| a == "--marker") {
        println!("sambl-test-fake-agent-marker:1");
    }
    let ticker = std::env::args().any(|a| a == "--tick");
    if ticker {
        let mut n = 0u64;
        loop {
            n += 1;
            println!("tick {n} {}", "x".repeat(60));
            std::io::stdout().flush().ok();
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
    for line in std::io::stdin().lock().lines() {
        if line.is_err() { break; }
    }
}
`;
writeFileSync(path.join(SCRATCH, 'fake.rs'), FAKE);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake.rs'), '-o', path.join(FAKEBIN, 'fake.exe')], { stdio: 'inherit' });
for (const name of ['omp', 'claude', 'codex', 'ticker']) copyFileSync(path.join(FAKEBIN, 'fake.exe'), path.join(FAKEBIN, `${name}.exe`));

const daemonEnv = () => {
  const env = { ...process.env };
  for (const name of Object.keys(env)) if (/^SAMBL_/.test(name)) delete env[name];
  return {
    ...env,
    SAMBL_DATA_DIR: DATA,
    SAMBL_TEST_MODE: '1',
    SAMBL_TEST_FAKE_DIR: FAKEBIN,
    SAMBL_TEST_NAME: `measure-daemon-perf-${LABEL}`,
    SAMBL_CLAUDE_BIN: path.join(FAKEBIN, 'claude.exe'),
    SAMBL_WORKTREE_ROOT: path.join(SCRATCH, 'worktrees'),
    CLAUDE_CONFIG_DIR: path.join(SCRATCH, 'claude-config'),
    PATH: `${FAKEBIN};${process.env.PATH}`,
  };
};

let child;
const startDaemon = () => {
  child = spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', PROJECT, '--port', String(PORT)], {
    env: daemonEnv(),
    stdio: ['ignore', 'ignore', 'pipe'],
    windowsHide: true,
  });
  let stderr = '';
  child.stderr.on('data', (chunk) => { stderr += chunk; });
  return () => stderr;
};
const stopDaemon = async () => {
  if (!child || child.exitCode !== null) return;
  try { execFileSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* gone */ }
  await sleep(500);
};

// ------------------------------------------------------------------ http
const agent = new http.Agent({ keepAlive: true, maxSockets: 64 });
// The API token (lib/daemon-auth.mjs), read once the daemon has written it; kept so the timings skip the file read.
let token;
const authorization = () => `Bearer ${token ??= daemonToken(DATA)}`;
const request = (method, target, body) => new Promise((resolve, reject) => {
  const payload = body === undefined ? undefined : JSON.stringify(body);
  const req = http.request(`${DAEMON}${target}`, {
    method,
    agent,
    headers: { Authorization: authorization(), ...(payload ? { 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(payload) } : {}) },
  }, (res) => {
    const chunks = [];
    res.on('data', (c) => chunks.push(c));
    res.on('end', () => resolve({ status: res.statusCode, text: Buffer.concat(chunks).toString('utf8') }));
  });
  req.on('error', reject);
  req.setTimeout(600_000, () => req.destroy(new Error(`${method} ${target} timed out`)));
  if (payload) req.write(payload);
  req.end();
});
let rpcId = 1;
const cmd = async (params) => {
  const started = performance.now();
  const res = await request('POST', '/cmd', { jsonrpc: '2.0', id: rpcId++, method: 'cmd', params });
  return { ms: performance.now() - started, body: JSON.parse(res.text) };
};
const stats = (samples) => {
  const sorted = [...samples].sort((a, b) => a - b);
  const at = (q) => sorted.length ? Number(sorted[Math.min(sorted.length - 1, Math.floor(q * sorted.length))].toFixed(2)) : null;
  return { n: sorted.length, p50: at(0.5), p95: at(0.95), p99: at(0.99), max: sorted.length ? Number(sorted[sorted.length - 1].toFixed(2)) : null };
};

const journalFacts = (file) => {
  const size = (f) => (existsSync(f) ? statSync(f).size : 0);
  const db = new DatabaseSync(file, { readOnly: true });
  const kinds = Object.fromEntries(db.prepare('SELECT kind, COUNT(*) AS n FROM events GROUP BY kind ORDER BY n DESC').all().map((r) => [r.kind, r.n]));
  const events = db.prepare('SELECT COUNT(*) AS n FROM events').get().n;
  const hasOutbox = db.prepare("SELECT COUNT(*) AS n FROM sqlite_master WHERE name = 'outbox'").get().n > 0;
  const outbox = hasOutbox ? db.prepare('SELECT COUNT(*) AS n FROM outbox').get().n : 0;
  const version = db.prepare("SELECT value FROM journal_meta WHERE key = 'schema_version'").get()?.value;
  const panes = db.prepare('SELECT COUNT(*) AS n FROM panes').get().n;
  db.close();
  return { bytes: size(file) + size(`${file}-wal`), db_bytes: size(file), wal_bytes: size(`${file}-wal`), events, outbox, schema_version: version, panes_rows: panes, kinds };
};

// Point everything the copy knows about the outside world at `nowhere`.
const sanitize = (file) => {
  const db = new DatabaseSync(file);
  const nowhere = NOWHERE.replace(/\\/g, '/');
  db.exec('PRAGMA journal_mode=WAL;');
  db.prepare("UPDATE journal_meta SET value = 'perf' || substr(value, 1, 6) WHERE key = 'journal_id'").run();
  const runs = db.prepare('SELECT id, payload FROM runs').all();
  const setRun = db.prepare('UPDATE runs SET payload = ? WHERE id = ?');
  for (const { id, payload } of runs) {
    const run = JSON.parse(payload);
    run.root = `${nowhere}/${id}`;
    run.paused = true;
    for (const plan of run.branches ?? []) plan.worktree = `${nowhere}/plans/${id}/${plan.repo ?? ''}`;
    if (run.session) run.session.cwd = `${nowhere}/sessions/${id}`;
    setRun.run(JSON.stringify(run), id);
  }
  const attempts = db.prepare('SELECT id, payload FROM attempts').all();
  const setAttempt = db.prepare('UPDATE attempts SET payload = ? WHERE id = ?');
  for (const { id, payload } of attempts) {
    const attempt = JSON.parse(payload);
    if (attempt.worktree) {
      attempt.worktree.path = `${nowhere}/worktrees/${id}`;
      for (const repo of attempt.worktree.repos ?? []) repo.path = `${nowhere}/worktrees/${id}/${repo.repo}`;
    }
    setAttempt.run(JSON.stringify(attempt), id);
  }
  const panes = db.prepare('SELECT id, payload FROM panes').all();
  const setPane = db.prepare('UPDATE panes SET payload = ? WHERE id = ?');
  for (const { id, payload } of panes) {
    const pane = JSON.parse(payload);
    if (pane.restart) pane.restart.cwd = `${nowhere}/panes/${id}`;
    setPane.run(JSON.stringify(pane), id);
  }
  const settings = db.prepare("SELECT key, payload FROM settings WHERE key LIKE 'workspace:%'").all();
  const setSettings = db.prepare('UPDATE settings SET payload = ? WHERE key = ?');
  for (const { key, payload } of settings) {
    const value = JSON.parse(payload);
    if (value.worktree_root) value.worktree_root = path.join(SCRATCH, 'worktrees');
    setSettings.run(JSON.stringify(value), key);
  }
  db.exec('PRAGMA wal_checkpoint(TRUNCATE);');
  db.close();
  return { runs: runs.length, attempts: attempts.length, panes: panes.length };
};

// ------------------------------------------------------------------ run
const result = SCENARIO === 'load'
  ? { label: LABEL, bin: BIN, journal_key: liveKey, seconds: SECONDS, pollers: POLLERS, interval_ms: INTERVAL, terminals: TERMINALS, at: new Date().toISOString() }
  : { label: LABEL, scenario: SCENARIO, bin: BIN, repos: REPOS, files_per_repo: FILES, plans: PLANS, at: new Date().toISOString() };

// ------------------------------------------------------------------ dispatch scenario
const git = (dir, args) => execFileSync('git', ['-C', dir, '-c', 'user.email=perf@sambl', '-c', 'user.name=perf', '-c', 'commit.gpgsign=false', ...args], { stdio: 'pipe' }).toString().trim();
const makeWorkspace = () => {
  const root = path.join(SCRATCH, 'workspace');
  for (let r = 0; r < REPOS; r++) {
    const repo = path.join(root, `repo-${r}`);
    mkdirSync(path.join(repo, 'src'), { recursive: true });
    git(repo, ['init', '-q', '-b', 'main']);
    const line = `${'x'.repeat(63)}\n`.repeat(24);
    for (let f = 0; f < FILES; f++) {
      const dir = path.join(repo, 'src', `d${f % 50}`);
      if (f < 50) mkdirSync(dir, { recursive: true });
      writeFileSync(path.join(dir, `f${f}.txt`), `${f}\n${line}`);
    }
    git(repo, ['add', '-A']);
    git(repo, ['commit', '-q', '-m', 'init']);
  }
  return root;
};
const awaitSnapshot = async (until, what, limitMs = 300_000) => {
  const started = performance.now();
  for (;;) {
    const snap = JSON.parse((await request('GET', '/snapshot?full=1')).text);
    const found = until(snap);
    if (found) return found;
    if (performance.now() - started > limitMs) {
      const facts = { stages: snap.stages?.slice(-3), attempts: snap.attempts?.slice(-3), attention: snap.attention };
      throw new Error(`timed out waiting for ${what}: ${JSON.stringify(facts).slice(0, 4000)}`);
    }
    await sleep(100);
  }
};
const measureDispatch = async () => {
  const root = makeWorkspace();
  log(`workspace: ${REPOS} repos x ${FILES} files in ${root}`);
  const stderrOf = startDaemon();
  const started = performance.now();
  for (;;) {
    if (child.exitCode !== null) throw new Error(`daemon exited:\n${stderrOf()}`);
    try {
      if ((await request('GET', '/snapshot')).status === 200) break;
    } catch { /* not up yet */ }
    await sleep(50);
    if (performance.now() - started > 120_000) throw new Error('daemon did not come up in 2 minutes');
  }
  const createPlan = async (name) => {
    const created = await cmd({ kind: 'run-create', name, root });
    if (created.body.error) throw new Error(`run-create: ${created.body.error.message}`);
    const run = await awaitSnapshot((snap) => snap.runs.find((r) => r.title === name), `plan ${name}`);
    const settings = { ...run.settings, worktree_policy: 'isolated', start_policy: 'auto' };
    const set = await cmd({ kind: 'run-set-settings', run_id: run.id, settings });
    if (set.body.error) throw new Error(`run-set-settings: ${set.body.error.message}`);
    return run.id;
  };
  // The terminal: a ticker in a plan of its own, its output on a stream like the UI's.
  const tickerRun = await createPlan('perf-terminal');
  const spawned = await cmd({
    kind: 'agent-spawn',
    run_id: tickerRun,
    pane_id: 'pane-perf-ticker',
    profile: { name: 'ticker', binary: path.join(FAKEBIN, 'ticker.exe'), args: ['--tick'], profile: '' },
  });
  if (spawned.body.error) throw new Error(`ticker: ${spawned.body.error.message}`);
  const snapshot = JSON.parse((await request('GET', '/snapshot?full=1')).text);
  const ticker = snapshot.agents.find((a) => a.pane_id === 'pane-perf-ticker')?.id;
  if (!ticker) throw new Error('the ticker terminal did not register');
  const frames = [];
  const stream = http.get(`${DAEMON}/stream?cursor=${snapshot.cursor}&pane=t.0.${encodeURIComponent(ticker)}`, { headers: { Authorization: authorization() } }, (res) => {
    let buffer = '';
    res.on('data', (chunk) => {
      buffer += chunk.toString('utf8');
      let at;
      while ((at = buffer.indexOf('\n\n')) >= 0) {
        const frame = buffer.slice(0, at);
        buffer = buffer.slice(at + 2);
        if (frame.startsWith('event: output')) frames.push(performance.now());
      }
    });
  });
  stream.on('error', () => {});
  // The probe: a cheap /cmd every 100 ms, from now to the end.
  const probes = [];
  let probing = true;
  const probe = (async () => {
    while (probing) {
      const t0 = performance.now();
      try {
        const { ms } = await cmd({ kind: 'worker-heartbeat', run_id: tickerRun, attempt_id: 'attempt-perf-probe', agent_id: 'agent-perf-probe', heartbeat_at: '0' });
        probes.push([t0, ms]);
      } catch { /* counted as missing */ }
      await sleep(Math.max(0, 100 - (performance.now() - t0)));
    }
  })();
  await sleep(3000);
  const quiet = probes.map(([, ms]) => ms);
  const plans = [];
  const during = [];
  for (let i = 1; i <= PLANS; i++) {
    const runId = await createPlan(`perf-dispatch-${i}`);
    await sleep(1000);
    const t0 = performance.now();
    const added = await cmd({
      kind: 'plan-add-stage',
      run_id: runId,
      stage_kind: 'implementor',
      title: `dispatch ${i}`,
      spec: 'perf',
      after: null,
      as_proposed: false,
      parallel_group: null,
      repos: [],
    });
    if (added.body.error) throw new Error(`plan-add-stage: ${added.body.error.message}`);
    const attempt = await awaitSnapshot(
      (snap) => snap.attempts.find((a) => a.run_id === runId && a.agent_id) ?? (snap.attempts.find((a) => a.run_id === runId && a.status === 'failed') && { failed: true }),
      `the worker of plan ${i}`,
      Number(arg('dispatch-timeout', 300)) * 1000,
    ).catch((error) => {
      throw new Error(`${error.message}
daemon stderr (tail):
${stderrOf().slice(-3000)}`);
    });
    if (attempt.failed) throw new Error(`the dispatch of plan ${i} failed`);
    const t1 = performance.now();
    await sleep(500);
    const inWindow = probes.filter(([at]) => at >= t0 && at <= t1).map(([, ms]) => ms);
    during.push(...inWindow);
    const window = frames.filter((at) => at >= t0 - 1000 && at <= t1 + 500);
    let gap = 0;
    for (let k = 1; k < window.length; k++) gap = Math.max(gap, window[k] - window[k - 1]);
    const plan = {
      add_stage_ms: Number(added.ms.toFixed(1)),
      until_worker_ms: Number((t1 - t0).toFixed(0)),
      probe_cmd: stats(inWindow),
      output_frames: window.length,
      max_output_gap_ms: Number(gap.toFixed(0)),
      repos_in_checkout: attempt.worktree?.repos?.length ?? 0,
    };
    plans.push(plan);
    log(`plan ${i}: plan-add-stage ${plan.add_stage_ms} ms, worker after ${plan.until_worker_ms} ms, probe p50 ${plan.probe_cmd.p50} max ${plan.probe_cmd.max} ms, longest output gap ${plan.max_output_gap_ms} ms`);
  }
  probing = false;
  await probe;
  stream.destroy();
  result.quiet_probe_cmd = stats(quiet);
  result.dispatches = plans;
  result.add_stage_ms = stats(plans.map((p) => p.add_stage_ms));
  result.until_worker_ms = stats(plans.map((p) => p.until_worker_ms));
  result.probe_cmd_during_dispatch = stats(during);
  result.max_output_gap_ms = Math.max(...plans.map((p) => p.max_output_gap_ms));
};

try {
  if (SCENARIO === 'dispatch') {
    await measureDispatch();
  } else {
  // The daemon names its journal after --project: learn the name on an empty data dir first.
  const stderrOf = startDaemon();
  let journalFile;
  for (let i = 0; i < 100 && !journalFile; i++) {
    await sleep(100);
    journalFile = /journal at (.+?)\)/.exec(stderrOf())?.[1];
  }
  await stopDaemon();
  if (!journalFile) throw new Error(`the daemon never named its journal:\n${stderrOf()}`);
  for (const suffix of ['', '-wal', '-shm']) rmSync(`${journalFile}${suffix}`, { force: true });
  const key = path.basename(journalFile, '.db');
  const file = copy(key);
  log(`copied journal ${liveKey} to ${file}`);
  result.sanitized = sanitize(file);
  result.journal_before = journalFacts(file);
  log(`copy: ${(result.journal_before.bytes / 1e6).toFixed(1)} MB, ${result.journal_before.events} events, outbox ${result.journal_before.outbox}`);

  const started = performance.now();
  const stderrOfRun = startDaemon();
  for (;;) {
    if (child.exitCode !== null) throw new Error(`daemon exited:\n${stderrOfRun()}`);
    try {
      const res = await request('GET', '/snapshot');
      if (res.status === 200) break;
    } catch { /* not up yet */ }
    await sleep(50);
    if (performance.now() - started > 180_000) throw new Error('daemon did not come up in 3 minutes');
  }
  result.startup_ms = Number((performance.now() - started).toFixed(0));
  log(`daemon up in ${result.startup_ms} ms`);

  // `/snapshot` is the recent view on builds since 9219b5e; `?full=1` is the whole dump there
  // and ignored (whole dump) before.
  for (const [name, target] of [['snapshot', '/snapshot'], ['snapshot_full', '/snapshot?full=1']]) {
    const samples = [];
    let bytes = 0;
    for (let i = 0; i < 20; i++) {
      const t = performance.now();
      const res = await request('GET', target);
      samples.push(performance.now() - t);
      bytes = res.text.length;
      if (res.status !== 200 || bytes < 1000) throw new Error(`${target} answered ${res.status}: ${res.text.slice(0, 500)}`);
    }
    result[name] = { ...stats(samples), bytes };
    log(`${target} p50 ${result[name].p50} ms, p95 ${result[name].p95} ms, ${bytes} bytes`);
  }

  // Live terminals; the pollers tail the first.
  const snapshot = JSON.parse((await request('GET', '/snapshot?full=1')).text);
  const runId = snapshot.runs?.[0]?.id ?? 'run-perf';
  const spawnMs = [];
  for (let i = 0; i < TERMINALS; i++) {
    const spawned = await cmd({
      kind: 'agent-spawn',
      run_id: runId,
      pane_id: `pane-perf-ticker-${i}`,
      profile: { name: 'ticker', binary: path.join(FAKEBIN, 'ticker.exe'), args: ['--tick'], profile: '' },
    });
    if (spawned.body.error) throw new Error(`ticker: ${spawned.body.error.message}`);
    spawnMs.push(spawned.ms);
  }
  result.spawn = stats(spawnMs);
  const ticker = JSON.parse((await request('GET', '/snapshot?full=1')).text).agents.find((a) => a.pane_id === 'pane-perf-ticker-0')?.id;
  if (!ticker) throw new Error('the ticker terminal did not register');

  // A client reconnecting at cursor 0 (a new window, a phone): how long until it has every
  // event, and what /cmd latency looks like meanwhile.
  {
    const target = JSON.parse((await request('GET', '/snapshot')).text).cursor;
    const replayProbes = [];
    let replaying = true;
    const replayProbe = (async () => {
      while (replaying) {
        const t0 = performance.now();
        try {
          const { ms } = await cmd({ kind: 'worker-heartbeat', run_id: runId, attempt_id: 'attempt-perf-probe', agent_id: 'agent-perf-probe', heartbeat_at: '0' });
          replayProbes.push(ms);
        } catch { /* counted as missing */ }
        await sleep(Math.max(0, 50 - (performance.now() - t0)));
      }
    })();
    const started = performance.now();
    let events = 0;
    let bytes = 0;
    await new Promise((resolve, reject) => {
      const replay = http.get(`${DAEMON}/stream?cursor=0`, { headers: { Authorization: authorization() } }, (res) => {
        let buffer = '';
        res.on('data', (chunk) => {
          bytes += chunk.length;
          buffer += chunk.toString('utf8');
          let at;
          while ((at = buffer.indexOf('\n\n')) >= 0) {
            const frame = buffer.slice(0, at);
            buffer = buffer.slice(at + 2);
            // Event frames: `id: <seq>` then `data:`; named and `retry:` frames are not events.
            const data = /^data: (.*)$/m.exec(frame)?.[1];
            if (!data || /^event: /m.test(frame)) continue;
            events += 1;
            if (JSON.parse(data).seq >= target) {
              replay.destroy();
              resolve();
              return;
            }
          }
        });
      });
      replay.on('error', (error) => { if (events === 0) reject(error); });
      setTimeout(() => { replay.destroy(); reject(new Error(`replay timed out after ${events} events`)); }, 180_000);
    });
    replaying = false;
    await replayProbe;
    result.stream_replay = { events, bytes, ms: Number((performance.now() - started).toFixed(0)), probe_cmd: stats(replayProbes) };
    log(`stream replay: ${events} events in ${result.stream_replay.ms} ms, probe p95 ${result.stream_replay.probe_cmd.p95} max ${result.stream_replay.probe_cmd.max} ms`);
  }

  // The UI keeps one event stream open; it polls the daemon too.
  const stream = http.get(`${DAEMON}/stream?cursor=${snapshot.cursor}`, { headers: { Authorization: authorization() } }, (res) => res.resume());
  stream.on('error', () => {});

  const tails = [];
  const probes = [];
  const errors = [];
  const until = performance.now() + SECONDS * 1000;
  const poller = async () => {
    let cursor;
    while (performance.now() < until) {
      const t0 = performance.now();
      try {
        const { ms, body } = await cmd({ kind: 'session-tail', agent_id: ticker, max_bytes: 65536, after: cursor });
        tails.push(ms);
        if (body.error) errors.push(body.error.message);
        else cursor = body.result.cursor;
      } catch (error) { errors.push(String(error)); }
      await sleep(Math.max(0, INTERVAL - (performance.now() - t0)));
    }
  };
  const probe = async () => {
    while (performance.now() < until) {
      const t0 = performance.now();
      try {
        const { ms } = await cmd({ kind: 'worker-heartbeat', run_id: runId, attempt_id: 'attempt-perf-probe', agent_id: 'agent-perf-probe', heartbeat_at: '0' });
        probes.push(ms);
      } catch (error) { errors.push(String(error)); }
      await sleep(Math.max(0, 250 - (performance.now() - t0)));
    }
  };
  log(`load: ${POLLERS} session-tail pollers every ${INTERVAL} ms + probe + 1 stream for ${SECONDS} s`);
  await Promise.all([...Array.from({ length: POLLERS }, poller), probe()]);
  stream.destroy();
  result.session_tail = stats(tails);
  result.probe_cmd = stats(probes);
  result.all_cmd = stats([...tails, ...probes]);
  result.errors = [...new Set(errors)].slice(0, 5);
  result.error_count = errors.length;
  log(`session-tail p50 ${result.session_tail.p50} p95 ${result.session_tail.p95} p99 ${result.session_tail.p99} ms (n=${result.session_tail.n})`);
  log(`probe /cmd  p50 ${result.probe_cmd.p50} p95 ${result.probe_cmd.p95} p99 ${result.probe_cmd.p99} ms (n=${result.probe_cmd.n})`);
  log(`all /cmd    p95 ${result.all_cmd.p95} ms`);
  // A UI resends its size on every layout pass; only changes need a row.
  {
    const rows = () => {
      const db = new DatabaseSync(file, { readOnly: true });
      const n = db.prepare("SELECT COUNT(*) AS n FROM events WHERE kind = 'pane-resized'").get().n;
      db.close();
      return n;
    };
    const before = rows();
    const resizeMs = [];
    const resize = async (cols, rows_) => {
      const { ms, body } = await cmd({ kind: 'session-resize', agent_id: ticker, cols, rows: rows_ });
      if (body.error) throw new Error(`session-resize: ${body.error.message}`);
      resizeMs.push(ms);
    };
    await resize(100, 30);
    const afterFirst = rows();
    for (let i = 0; i < 200; i++) await resize(100, 30);
    const afterSame = rows();
    for (let i = 0; i < 20; i++) await resize(100 + (i % 2) + 1, 30);
    const afterChanges = rows();
    result.resize_burst = {
      same_size_calls: 200,
      same_size_rows: afterSame - afterFirst,
      changing_calls: 20,
      changing_rows: afterChanges - afterSame,
      first_call_rows: afterFirst - before,
      resize_cmd: stats(resizeMs),
    };
    log(`resize burst: 200 same-size calls -> ${result.resize_burst.same_size_rows} rows, 20 changes -> ${result.resize_burst.changing_rows} rows`);
  }
  await stopDaemon();
  result.journal_after = journalFacts(file);
  log(`journal after: ${(result.journal_after.bytes / 1e6).toFixed(1)} MB, ${result.journal_after.events} events, schema ${result.journal_after.schema_version}`);
  }
} finally {
  await stopDaemon();
  agent.destroy();
  mkdirSync(OUT, { recursive: true });
  writeFileSync(path.join(OUT, `${LABEL}.json`), `${JSON.stringify(result, null, 2)}\n`);
  log(`wrote ${path.join(OUT, `${LABEL}.json`)}`);
  if (!process.env.KEEP_SCRATCH) rmSync(SCRATCH, { recursive: true, force: true, maxRetries: 5 });
}
