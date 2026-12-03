// End-to-end check of heavy-job slots (docs/daemon-ops.md, "Heavy jobs and memory-aware
// dispatch") against an isolated daemon (never :4499). Run after
// `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-heavy-jobs-e2e.mjs
// It copies the binaries into %TEMP%/sambl-heavy-jobs-e2e (not SAMBL_SCRATCH_DIR: that lies inside
// the live worktree root, which assertIsolatedDaemonEnv refuses) and runs a
// daemon on SAMBL_E2E_PORT (default 4727) with a rustc-built fake `omp`/`claude` that only
// echoes what is typed into it. Three plans each start one fake worker; each worker runs a
// "heavy" command (a `node -e` that sleeps about 3 s and records when it ran; it allocates
// nothing) through `sambl check run`, all three at once. About 1 minute. Checks:
//   - with the default `max_heavy_jobs` (1) the three commands never overlap;
//   - two of the three `check run` outputs say they were queued and name the check holding the
//     slot, and all three pass;
//   - while one waits, `sambl plan status` shows its stage waiting for the heavy-job slot;
//   - with `sambl settings --max-heavy-jobs 0` the three run at once.
// The real machine's memory never holds the workers: the dispatch memory reserve is set to 0.
// Output: docs/verification/heavy-jobs/e2e-results.json (VERIFY_OUT=<dir>).
import path from 'node:path';
import os from 'node:os';
import { fileURLToPath } from 'node:url';
import { copyFileSync, mkdirSync, openSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/heavy-jobs');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4727);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const SCRATCH = path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-heavy-jobs-e2e');
const DATA = path.join(SCRATCH, 'data');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const WT_ROOT = path.join(SCRATCH, 'wt');
const RUNS = path.join(SCRATCH, 'heavy-runs.log');
mkdirSync(outDir, { recursive: true });

/** A stand-in heavy command: appends `<tag> start|end <epoch ms>` around a 3 s wait. */
const heavy = (tag) => `node -e "const f=require('fs');const p=process.argv[1];f.appendFileSync(p,'${tag} start '+Date.now()+'\\n');setTimeout(()=>f.appendFileSync(p,'${tag} end '+Date.now()+'\\n'),3000)" "${RUNS}"`;

const results = [];
const record = (id, pass, detail) => { results.push({ id, pass: !!pass, detail }); console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (line) => console.log(`[${new Date().toISOString().slice(11, 19)}] ${line}`);
const psJson = (script) => {
  const out = execFileSync('powershell', ['-NoProfile', '-Command', `${script} | ConvertTo-Json -Compress`], { encoding: 'utf8' }).trim();
  if (!out) return [];
  const value = JSON.parse(out);
  return Array.isArray(value) ? value : [value];
};
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* gone */ } };
const stopDaemon = () => { for (const p of psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${PORT}*' } | Select-Object ProcessId`)) killTree(p.ProcessId); };
const fakeProcesses = () => psJson(`Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -like '${FAKEBIN.replaceAll("'", "''")}*' } | Select-Object ProcessId`);
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_') && !key.startsWith('CLAUDE_CODE') && key !== 'CLAUDECODE'));
const pathKeyOf = (env) => Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH';
async function waitFor(label, fn, timeout = 20_000, every = 300) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try { last = await fn(); if (last) return last; } catch (error) { last = error; }
    await sleep(every);
  }
  throw new Error(`timed out waiting for ${label}${last instanceof Error ? `: ${last.message}` : ''}`);
}
const snap = async () => (await authFetch(DATA)(`${DAEMON}/snapshot?full=1`)).json();
async function rpc(params) {
  const res = await authFetch(DATA)(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json();
  return body.error ? { ok: false, out: JSON.stringify(body.error) } : { ok: true, result: body.result, out: JSON.stringify(body.result) };
}
const cliEnv = (worker) => {
  const env = { ...cleanEnv(), SAMBL_DAEMON_URL: DAEMON, SAMBL_DATA_DIR: DATA };
  if (worker) Object.assign(env, { SAMBL_RUN_ID: worker.run, SAMBL_ATTEMPT_ID: worker.attempt, SAMBL_AGENT_ID: worker.agent });
  return env;
};
/** The CLI, as the user or (with `worker`) from a worker's identity. */
function sb(args, worker) {
  try {
    const out = execFileSync(path.join(BIN, 'sambl.exe'), args, { env: cliEnv(worker), encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
    return { ok: true, code: 0, out };
  } catch (error) {
    return { ok: false, code: error.status, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() };
  }
}
/** `sambl check run` from `worker`, in the background: resolves with its exit code and output. */
function checkRun(worker, command) {
  return new Promise((resolve) => {
    const child = spawn(path.join(BIN, 'sambl.exe'), ['check', 'run', '--commands', command], { env: cliEnv(worker), windowsHide: true });
    let out = '';
    child.stdout.on('data', (chunk) => { out += chunk; });
    child.stderr.on('data', (chunk) => { out += chunk; });
    child.on('close', (code) => resolve({ code, out }));
  });
}
const git = (dir, args) => execFileSync('git', ['-c', 'user.name=heavy-e2e', '-c', 'user.email=heavy-e2e@example.invalid', ...args], { cwd: dir, encoding: 'utf8' }).trim();

/** Stand-in for `omp`/`claude`: only echoes what is typed into it. */
const FAKE_AGENT = `use std::io::{BufRead, Write};
fn main() {
    let mut out = std::io::stdout();
    let _ = write!(out, "fake agent ready\\r\\n> ");
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let _ = write!(out, "got: {}\\r\\n> ", line.trim());
        let _ = out.flush();
    }
    loop { std::thread::park(); }
}
`;

function gitInit(dir) {
  mkdirSync(dir, { recursive: true });
  execFileSync('git', ['init', '-q', '-b', 'main'], { cwd: dir });
  writeFileSync(path.join(dir, 'README.md'), 'heavy jobs e2e\n');
  git(dir, ['add', '-A']);
  git(dir, ['commit', '-qm', 'init']);
}

function startDaemon(repo) {
  const env = cleanEnv();
  const pathKey = pathKeyOf(env);
  env[pathKey] = `${FAKEBIN};${env[pathKey]}`;
  env.SAMBL_DATA_DIR = DATA;
  env.SAMBL_WORKTREE_ROOT = WT_ROOT;
  assertIsolatedDaemonEnv(env);
  env.SAMBL_CLAUDE_BIN = path.join(FAKEBIN, 'claude.exe');
  const out = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', repo, '--port', String(PORT)], { cwd: repo, env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
}

/** A manual plan on a new repo with one Work stage, started: its fake worker's identity. */
async function startedWorker(name) {
  const repo = path.join(SCRATCH, name);
  gitInit(repo);
  const created = await rpc({ kind: 'run-create', name, root: repo });
  if (!created.ok) throw new Error(`run-create ${name}: ${created.out}`);
  const run = (await snap()).runs.find((r) => r.title === name);
  const settings = await rpc({ kind: 'run-set-settings', run_id: run.id, settings: { ...run.settings, start_policy: 'manual', worktree_policy: 'isolated' } });
  if (!settings.ok) throw new Error(`run-set-settings ${name}: ${settings.out}`);
  const add = sb(['plan', 'add', '--run', run.id, '--kind', 'implementor', '--title', `Work ${name}`, '--spec', 'Wait for input.']);
  if (!add.ok) throw new Error(`plan add ${name}: ${add.out}`);
  const plan = (await snap()).runs.find((r) => r.id === run.id);
  const stageId = plan.pipeline.stages[0];
  const started = sb(['plan', 'update', '--run', run.id, '--stage', stageId, '--status', 'running']);
  if (!started.ok) throw new Error(`start ${name}: ${started.out}`);
  const attempt = await waitFor(`${name} worker`, async () => (await snap()).attempts.find((a) => a.run_id === run.id && a.status === 'running' && a.agent_id), 60_000);
  return { name, run: run.id, stage: stageId, attempt: attempt.id, agent: attempt.agent_id };
}

/** `[tag, start, end]` of each heavy command in the runs log. */
function heavyRuns() {
  const lines = readFileSync(RUNS, 'utf8').split('\n').filter(Boolean).map((line) => line.split(' '));
  const tags = [...new Set(lines.map(([tag]) => tag))];
  return tags.map((tag) => [tag, Number(lines.find((l) => l[0] === tag && l[1] === 'start')?.[2]), Number(lines.find((l) => l[0] === tag && l[1] === 'end')?.[2])]);
}
const overlaps = (runs) => runs.some(([, s1, e1], i) => runs.some(([, s2, e2], j) => i !== j && s1 < e2 && s2 < e1));

log(`scratch ${SCRATCH}, daemon ${DAEMON}, binaries from ${BIN_SRC}`);
stopDaemon();
for (const p of fakeProcesses()) killTree(p.ProcessId);
await sleep(500);
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, WT_ROOT]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'omp.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'omp.exe'), path.join(FAKEBIN, 'claude.exe'));
const HOME_REPO = path.join(SCRATCH, 'home');
gitInit(HOME_REPO);
startDaemon(HOME_REPO);
await waitFor('daemon', async () => (await snap()).cursor !== undefined, 30_000);

try {
  const reserve = sb(['settings', '--dispatch-memory-reserve-mb', '0']);
  if (!reserve.ok) throw new Error(`settings: ${reserve.out}`);
  const workers = [];
  for (const name of ['alpha', 'beta', 'gamma']) workers.push(await startedWorker(name));
  record('three-workers', workers.length === 3, workers.map((w) => `${w.name}=${w.agent}`).join(', '));

  // One at a time (the default).
  writeFileSync(RUNS, '');
  const running = workers.map((worker) => checkRun(worker, heavy(worker.name)));
  // While one waits, plan status says so.
  const waitLine = await waitFor('a stage waiting for the heavy-job slot', async () => {
    for (const worker of workers) {
      const status = sb(['plan', 'status', '--run', worker.run]);
      const line = status.out.split('\n').find((l) => l.includes('waits for the heavy-job slot held by'));
      if (line) return line.trim();
    }
    return null;
  }, 30_000, 200);
  record('plan-status-shows-wait', !!waitLine, waitLine);
  const done = await Promise.all(running);
  const runs = heavyRuns();
  record('all-pass', done.every((r) => r.code === 0), done.map((r) => r.code).join(','));
  const queued = done.filter((r) => /queued: waiting for the heavy-job slot held by check-\d+ \(stage 'Work /.test(r.out));
  record('two-queued-with-holder', queued.length === 2, queued.map((r) => r.out.split('\n').find((l) => l.includes('queued:'))).join(' | '));
  record('one-at-a-time', runs.length === 3 && runs.every(([, s, e]) => s && e) && !overlaps(runs), JSON.stringify(runs));

  // No limit: all three at once.
  const unlimited = sb(['settings', '--max-heavy-jobs', '0']);
  if (!unlimited.ok) throw new Error(`settings: ${unlimited.out}`);
  writeFileSync(RUNS, '');
  const parallel = await Promise.all(workers.map((worker) => checkRun(worker, heavy(`${worker.name}-2`))));
  const together = heavyRuns();
  record('no-limit-runs-together', parallel.every((r) => r.code === 0 && !r.out.includes('queued:')) && together.length === 3 && overlaps(together), JSON.stringify(together));
} catch (error) {
  record('heavy-jobs-scenario', false, error instanceof Error ? error.stack ?? error.message : String(error));
} finally {
  stopDaemon();
  for (const p of fakeProcesses()) killTree(p.ProcessId);
}
writeFileSync(path.join(outDir, 'e2e-results.json'), `${JSON.stringify({ at: new Date().toISOString(), results }, null, 2)}\n`);
const failed = results.filter((r) => !r.pass);
console.log(`${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
