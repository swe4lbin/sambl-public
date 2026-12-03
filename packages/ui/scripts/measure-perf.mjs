// UI load measurements for docs/verification/perf/README.md. Never touches the :4499 daemon.
//
//   node scripts/measure-perf.mjs snapshot <path to a COPY of a journal .db>
//     Snapshot bytes of that journal: the full dump (what `GET /snapshot` served before) and the
//     recent view (the default now), read with the CLI and no daemon, so the copy's panes are never
//     resumed and its plans never dispatch. Copies the .db (and -wal/-shm next to it) into
//     %TEMP%/sambl-perf/snapshot first.
//
//   SAMBL_E2E_BIN=<dir with sambl.exe, sambld.exe> [UI_DIST=<dist dir>] [MEASURE_LABEL=after]
//   node scripts/measure-perf.mjs load
//     An isolated daemon (SAMBL_E2E_PORT, default 4721) on a scratch repo with a rustc fake agent,
//     seeded with SEED_PLANS archived plans of SEED_MESSAGES messages each (default 20 x 150) and one
//     live plan with 5 busy panes (a line every 20 ms each). The UI (UI_DIST, default dist/) shows
//     the 5 panes in Terminals while the script adds EVENTS_PER_SEC journal events (default 10).
//     Over MEASURE_SECONDS (default 15) it records: /cmd requests per second by kind, /snapshot
//     fetches per second and their bytes, journal events per second, renderer script time per
//     event (CDP Performance.getMetrics ScriptDuration delta / events), `sambl:apply-snapshot`
//     measures when the build has them, and the browser's open connections to the daemon.
//     Run it once with UI_DIST built from the commit before this change (MEASURE_LABEL=before) and
//     once with this build. Daemon and UI must come from the same commit for each run.
//
// Output: docs/verification/perf/<label>-<mode>.json (VERIFY_OUT=<dir> writes elsewhere).
import { chromium } from 'playwright-core';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, openSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { authHeaders, freePort, uiQuery } from './lib/daemon-auth.mjs';
import { execFileSync, spawn } from 'node:child_process';
import { markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/perf');
const MODE = process.argv[2];
const LABEL = process.env.MEASURE_LABEL ?? 'after';
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4721);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const TEMP = process.env.TEMP ?? process.env.TMP;
const SCRATCH = path.join(TEMP, 'sambl-perf');
const BIN = path.join(SCRATCH, 'bin');
mkdirSync(outDir, { recursive: true });

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (line) => console.log(`[${new Date().toISOString().slice(11, 19)}] ${line}`);
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_')));
const save = (name, data) => {
  const file = path.join(outDir, `${LABEL}-${name}.json`);
  writeFileSync(file, JSON.stringify(data, null, 2));
  log(`wrote ${file}`);
};
const copyBinaries = () => {
  mkdirSync(BIN, { recursive: true });
  for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
};

// ---------------------------------------------------------------- snapshot bytes
async function snapshotMode(journal) {
  if (!journal || !existsSync(journal)) throw new Error('usage: measure-perf.mjs snapshot <journal copy .db>');
  const dir = path.join(SCRATCH, 'snapshot');
  rmSync(dir, { recursive: true, force: true });
  const data = path.join(dir, 'data');
  const project = path.join(dir, 'project');
  mkdirSync(project, { recursive: true });
  markE2eScratch(SCRATCH);
  copyBinaries();
  const env = { ...cleanEnv(), SAMBL_DATA_DIR: data };
  const cli = (...args) => execFileSync(path.join(BIN, 'sambl.exe'), args, { env, encoding: 'utf8', maxBuffer: 1 << 30 });
  // The CLI creates the journal at the key it computes for --project; put the copy there.
  cli('snapshot', '--project', project, '--json');
  const journals = path.join(data, 'journals');
  const created = readdirSync(journals).find((name) => name.endsWith('.db'));
  if (!created) throw new Error(`no journal created under ${journals}`);
  for (const suffix of ['', '-wal', '-shm']) {
    rmSync(path.join(journals, created + suffix), { force: true });
    if (existsSync(journal + suffix)) copyFileSync(journal + suffix, path.join(journals, created + suffix));
  }
  const full = cli('snapshot', '--project', project, '--json').trim();
  const recent = cli('snapshot', '--project', project, '--json', '--recent').trim();
  const f = JSON.parse(full);
  const r = JSON.parse(recent);
  const counts = (s) => ({
    runs: s.runs.length, archived_runs: s.runs.filter((run) => run.archived).length,
    stages: s.stages.length, attempts: s.attempts.length, messages: s.messages.length,
    artifacts: s.artifacts.length, panes: s.panes.length, agents: s.agents.length,
  });
  const result = {
    journal,
    full: { bytes: Buffer.byteLength(full), ...counts(f) },
    recent: { bytes: Buffer.byteLength(recent), ...counts(r), omitted_archived_runs: r.omitted?.archived_runs.length ?? 0, omitted_messages: (r.omitted?.messages ?? []).reduce((sum, m) => sum + m.count, 0) },
  };
  console.log(JSON.stringify(result, null, 2));
  save('snapshot', result);
}

// ---------------------------------------------------------------- load
const psJson = (script) => {
  const out = execFileSync('powershell', ['-NoProfile', '-Command', `${script} | ConvertTo-Json -Compress`], { encoding: 'utf8' }).trim();
  if (!out) return [];
  const value = JSON.parse(out);
  return Array.isArray(value) ? value : [value];
};
const daemonPids = () => psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${PORT}*' } | Select-Object ProcessId`).map((p) => p.ProcessId);
const fakeAgents = () => psJson(`Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -like '*sambl-perf*fakebin*' } | Select-Object ProcessId`).map((p) => p.ProcessId);
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* already gone */ } };
const stopAll = () => { for (const pid of [...daemonPids(), ...fakeAgents()]) killTree(pid); };

// `busy <ms>` prints a numbered line every <ms> forever; `echo <text>` echoes.
const FAKE_AGENT = `use std::io::{BufRead, Write};
fn main() {
    let _ = write!(std::io::stdout(), "fake agent ready\\r\\n");
    let _ = std::io::stdout().flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim().to_string();
        if let Some(rest) = line.strip_prefix("busy ") {
            let ms: u64 = rest.trim().parse().unwrap_or(20);
            std::thread::spawn(move || {
                let mut n: u64 = 0;
                loop {
                    n += 1;
                    let mut out = std::io::stdout();
                    let _ = write!(out, "busy line {n} \\u{2500}\\u{2500} lorem ipsum dolor sit amet\\r\\n");
                    let _ = out.flush();
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                }
            });
        } else if let Some(rest) = line.strip_prefix("echo ") {
            let _ = write!(std::io::stdout(), "{rest}\\r\\n");
            let _ = std::io::stdout().flush();
        }
    }
    loop { std::thread::park(); }
}
`;

async function loadMode() {
  const FAKEBIN = path.join(SCRATCH, 'fakebin');
  const REPO = path.join(SCRATCH, 'repo');
  const DATA = path.join(SCRATCH, 'data');
  const DIST = path.resolve(process.env.UI_DIST ?? path.join(root, 'dist'));
  const SECONDS = Number(process.env.MEASURE_SECONDS ?? 15);
  const EVENTS_PER_SEC = Number(process.env.EVENTS_PER_SEC ?? 10);
  const SEED_PLANS = Number(process.env.SEED_PLANS ?? 20);
  const SEED_MESSAGES = Number(process.env.SEED_MESSAGES ?? 150);
  const PANES = 5;
  log(`scratch ${SCRATCH}, daemon ${DAEMON}, binaries ${BIN_SRC}, UI ${DIST}, label ${LABEL}`);
  stopAll();
  rmSync(SCRATCH, { recursive: true, force: true });
  for (const dir of [FAKEBIN, REPO]) mkdirSync(dir, { recursive: true });
  markE2eScratch(SCRATCH);
  copyBinaries();
  writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
  execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'claude.exe')], { stdio: 'inherit' });
  copyFileSync(path.join(FAKEBIN, 'claude.exe'), path.join(FAKEBIN, 'omp.exe'));
  const git = (...args) => execFileSync('git', args, { cwd: REPO, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
  git('init', '-q', '-b', 'main');
  git('-c', 'user.name=perf', '-c', 'user.email=perf@example.invalid', 'commit', '-q', '--allow-empty', '-m', 'init');

  // The UI server's port is picked up front: the daemon must list its origin in SAMBL_ALLOWED_ORIGINS.
  const UI_ORIGIN = `http://127.0.0.1:${await freePort()}`;
  const env = cleanEnv();
  const pathKey = Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH';
  env[pathKey] = `${FAKEBIN};${env[pathKey]}`;
  env.SAMBL_DATA_DIR = DATA;
  env.SAMBL_ALLOWED_ORIGINS = UI_ORIGIN;
  env.SAMBL_CLAUDE_BIN = path.join(FAKEBIN, 'claude.exe');
  const out = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();

  let rpcId = 0;
  const rpc = async (params) => {
    const res = await fetch(`${DAEMON}/cmd`, { method: 'POST', headers: authHeaders(DATA, { 'content-type': 'application/json' }), body: JSON.stringify({ jsonrpc: '2.0', id: ++rpcId, method: 'cmd', params, trace_id: `t-perf-${rpcId}` }) });
    const json = await res.json();
    if (json.error) throw new Error(`${params.kind}: ${JSON.stringify(json.error)}`);
    return json.result;
  };
  const snap = async (full = true) => (await fetch(`${DAEMON}/snapshot${full ? '?full=1' : ''}`, { headers: authHeaders(DATA) })).json();
  const end = Date.now() + 20_000;
  while (Date.now() < end) {
    try { if ((await snap()).cursor !== undefined) break; } catch { /* binding */ }
    await sleep(250);
  }
  const plan = async (name) => {
    await rpc({ kind: 'run-create', name, root: REPO });
    return (await snap()).runs.filter((run) => run.title === name).at(-1).id;
  };

  // Seed: archived plans with message history, then the live plan.
  log(`seeding ${SEED_PLANS} archived plans x ${SEED_MESSAGES} messages`);
  for (let p = 0; p < SEED_PLANS; p += 1) {
    const id = await plan(`Archived ${p + 1}`);
    for (let m = 0; m < SEED_MESSAGES; m += 1) {
      await rpc({ kind: 'message-send', run_id: id, from: 'perf-worker', to: 'perf-sink', message_type: 'message', subject: `seed ${m}`, body: 'x'.repeat(400), stage_id: null, attempt_id: null });
    }
    await rpc({ kind: 'run-set-archived', run_id: id, archived: true });
  }
  const RUN = await plan('Perf live');
  for (let m = 0; m < SEED_MESSAGES; m += 1) {
    await rpc({ kind: 'message-send', run_id: RUN, from: 'perf-worker', to: 'perf-sink', message_type: 'message', subject: `live ${m}`, body: 'y'.repeat(400), stage_id: null, attempt_id: null });
  }
  const profile = { name: 'claude', binary: path.join(FAKEBIN, 'claude.exe'), args: [], profile: '' };
  for (let i = 1; i <= PANES; i += 1) await rpc({ kind: 'agent-spawn', run_id: RUN, pane_id: `pane-perf-${i}`, profile });
  const busyAgents = (await snap()).agents.filter((agent) => agent.run_id === RUN && agent.pane_id.startsWith('pane-perf-'));
  for (const agent of busyAgents) await rpc({ kind: 'session-send', agent_id: agent.id, text: 'busy 20\r', raw: true, trace_id: `t-perf-busy-${agent.id}` });
  log(`plan ${RUN}: ${busyAgents.length} busy panes`);

  // UI
  const MIME = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml' };
  const server = createServer(async (req, res) => {
    try {
      let p = decodeURIComponent(new URL(req.url, 'http://x').pathname);
      if (p === '/') p = '/index.html';
      const data = await readFile(path.join(DIST, p.slice(1)));
      res.writeHead(200, { 'content-type': MIME[path.extname(p)] ?? 'application/octet-stream' });
      res.end(data);
    } catch { res.writeHead(404); res.end(); }
  });
  await new Promise((r) => server.listen(Number(new URL(UI_ORIGIN).port), '127.0.0.1', r));
  const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
  const browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
  const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
  const requests = [];
  page.on('request', (request) => {
    const url = request.url();
    if (!url.startsWith(DAEMON)) return;
    let kind = new URL(url).pathname;
    if (kind === '/cmd') {
      try { kind = `cmd:${JSON.parse(request.postData() ?? '{}').params?.kind}`; } catch { /* not JSON */ }
    }
    requests.push({ kind, at: Date.now() });
  });
  const snapshotBytes = [];
  page.on('response', async (response) => {
    if (!response.url().startsWith(`${DAEMON}/snapshot`)) return;
    try { snapshotBytes.push((await response.body()).length); } catch { /* aborted */ }
  });
  const result = { label: LABEL, dist: DIST, daemon: DAEMON, seconds: SECONDS, panes: busyAgents.length, events_per_sec_target: EVENTS_PER_SEC };
  try {
    await page.goto(`${UI_ORIGIN}/?daemon=${DAEMON}&${uiQuery(DATA)}`);
    await page.waitForSelector('[role=tab]');
    // Open on the live plan: the store restores the selected plan per daemon.
    await page.evaluate(([id, daemon]) => localStorage.setItem(`sambl:selected-run:${daemon}`, id), [RUN, DAEMON]);
    await page.reload();
    await page.waitForSelector('[role=tab]');
    await page.getByRole('tab', { name: 'Terminals', exact: true }).first().click();
    await page.waitForFunction((n) => [...document.querySelectorAll('.xterm-rows')].filter((rows) => rows.textContent.includes('busy line')).length >= n, busyAgents.length, { timeout: 30_000, polling: 250 });
    await sleep(2000);

    const cdp = await page.context().newCDPSession(page);
    await cdp.send('Performance.enable');
    const metrics = async () => Object.fromEntries((await cdp.send('Performance.getMetrics')).metrics.map((m) => [m.name, m.value]));
    await page.evaluate(() => performance.clearMeasures('sambl:apply-snapshot'));
    const cursorBefore = (await snap(false)).cursor;
    const metricsBefore = await metrics();
    const startAt = Date.now();
    requests.length = 0;
    snapshotBytes.length = 0;
    let settingsToggle = 0;
    const cli = (await snap()).settings?.default_cli ?? 'claude';
    while (Date.now() - startAt < SECONDS * 1000) {
      const tick = Date.now();
      // A journaled no-op: the same default CLI again.
      await rpc({ kind: 'settings-set', settings: { default_cli: cli } }).catch(() => {});
      settingsToggle += 1;
      await sleep(Math.max(0, 1000 / EVENTS_PER_SEC - (Date.now() - tick)));
    }
    const elapsed = (Date.now() - startAt) / 1000;
    const metricsAfter = await metrics();
    const events = (await snap(false)).cursor - cursorBefore;
    const byKind = {};
    for (const r of requests) byKind[r.kind] = (byKind[r.kind] ?? 0) + 1;
    const measures = await page.evaluate(() => performance.getEntriesByName('sambl:apply-snapshot').map((m) => m.duration));
    const sorted = [...measures].sort((a, b) => a - b);
    const connections = (() => {
      try {
        const netstat = execFileSync('netstat', ['-ano', '-p', 'tcp'], { encoding: 'utf8' });
        return netstat.split('\n').filter((line) => line.includes(`127.0.0.1:${PORT}`) && line.includes('ESTABLISHED') && !line.trim().split(/\s+/)[1]?.endsWith(`:${PORT}`)).length;
      } catch { return null; }
    })();
    Object.assign(result, {
      elapsed_s: elapsed,
      journal_events: events,
      events_posted: settingsToggle,
      requests_per_sec: Object.fromEntries(Object.entries(byKind).map(([kind, n]) => [kind, +(n / elapsed).toFixed(2)])),
      cmd_requests_per_sec: +(requests.filter((r) => r.kind.startsWith('cmd:')).length / elapsed).toFixed(2),
      snapshot_fetches: snapshotBytes.length,
      snapshot_bytes_mean: snapshotBytes.length ? Math.round(snapshotBytes.reduce((a, b) => a + b, 0) / snapshotBytes.length) : null,
      script_ms_per_event: events ? +((metricsAfter.ScriptDuration - metricsBefore.ScriptDuration) * 1000 / events).toFixed(2) : null,
      task_ms_per_second: +((metricsAfter.TaskDuration - metricsBefore.TaskDuration) * 1000 / elapsed).toFixed(1),
      apply_snapshot_ms: measures.length ? { count: measures.length, mean: +(measures.reduce((a, b) => a + b, 0) / measures.length).toFixed(2), p95: +sorted[Math.floor(sorted.length * 0.95)].toFixed(2) } : 'not instrumented in this build',
      browser_connections_to_daemon: connections,
      full_snapshot_bytes: Buffer.byteLength(JSON.stringify(await snap(true))),
      recent_snapshot_bytes: Buffer.byteLength(JSON.stringify(await snap(false))),
    });
    await page.screenshot({ path: path.join(outDir, `${LABEL}-load.png`) });
  } catch (error) {
    result.error = error.stack ?? error.message;
    await page.screenshot({ path: path.join(outDir, `${LABEL}-load-failure.png`) }).catch(() => {});
  } finally {
    console.log(JSON.stringify(result, null, 2));
    save('load', result);
    await browser.close();
    server.close();
    if (!process.env.SAMBL_E2E_KEEP) stopAll();
  }
  process.exit(result.error ? 1 : 0);
}

if (MODE === 'snapshot') await snapshotMode(process.argv[3]);
else if (MODE === 'load') await loadMode();
else {
  console.error('usage: measure-perf.mjs snapshot <journal copy .db> | load');
  process.exit(2);
}
