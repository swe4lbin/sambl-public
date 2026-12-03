// Seeds an isolated daemon for `verify-redesign-3-e2e.mjs live|empty` (never :4499).
//
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/seed-redesign-3-live.mjs live [port]
//   SAMBL_E2E_BIN=<dir> node scripts/seed-redesign-3-live.mjs empty [port]
//   node scripts/seed-redesign-3-live.mjs stop [port]
//
// live (default port 4598): a scratch Git repo on `main` and three plans on it, with a rustc-built fake
// agent standing in for claude/omp (it parks, answers `echo <text>` and runs `for /L` lines through cmd):
//   - "Small fix": 3 queued steps;
//   - "Endpoint sweep": 10 steps, the first running with a live worker that asked a question;
//   - "Checkout redesign": 20 steps, the first failed (its worker reported failure), the second
//     blocked and the last proposed.
// Plans start manually, so nothing else dispatches. empty (default port 4597): the same daemon with no
// plans, for Home's empty states. The daemon keeps running; `stop` ends it and its fake agents.
// Scratch: %TEMP%/sambl-redesign-3-<port>. The daemon wants its token (lib/daemon-auth.mjs) and admits
// one browser origin, http://127.0.0.1:<SAMBL_E2E_UI_PORT, default port + 100>, where
// verify-redesign-3-e2e.mjs and verify-bundle-split.mjs serve the UI.
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { copyFileSync, mkdirSync, openSync, rmSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch } from './lib/daemon-auth.mjs';
import { markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const MODE = process.argv[2] ?? 'live';
const PORT = Number(process.argv[3] ?? (MODE === 'empty' ? 4597 : 4598));
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(here, '../../../target/debug'));
const SCRATCH = path.join(process.env.TEMP ?? process.env.TMP, `sambl-redesign-3-${PORT}`);
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const REPO = path.join(SCRATCH, 'repo');
const DATA = path.join(SCRATCH, 'data');
const UI_ORIGIN = `http://127.0.0.1:${Number(process.env.SAMBL_E2E_UI_PORT ?? PORT + 100)}`;
const GIT_ID = ['-c', 'user.name=redesign-3', '-c', 'user.email=redesign-3@example.invalid'];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (line) => console.log(`[${new Date().toISOString().slice(11, 19)}] ${line}`);

const psJson = (script) => {
  const out = execFileSync('powershell', ['-NoProfile', '-Command', `${script} | ConvertTo-Json -Compress`], { encoding: 'utf8' }).trim();
  if (!out) return [];
  const value = JSON.parse(out);
  return Array.isArray(value) ? value : [value];
};
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* gone */ } };
const stop = () => {
  const daemons = psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${PORT}*' } | Select-Object ProcessId`);
  const fakes = psJson(`Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -like '*sambl-redesign-3-${PORT}*fakebin*' } | Select-Object ProcessId`);
  for (const { ProcessId } of [...daemons, ...fakes]) killTree(ProcessId);
};
if (MODE === 'stop') {
  stop();
  log(`stopped the daemon on :${PORT} and its fake agents`);
  process.exit(0);
}

const FAKE_AGENT = `use std::io::{BufRead, Write};
fn main() {
    let mut out = std::io::stdout();
    let _ = write!(out, "fake agent ready\\r\\n");
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("echo ") {
            let _ = write!(out, "{rest}\\r\\n");
            let _ = out.flush();
        } else if line.starts_with("for /L ") {
            // The e2e's scrollback filler; its output goes straight to the console.
            let _ = std::process::Command::new("cmd").args(["/d", "/c", line]).status();
        }
    }
    loop { std::thread::park(); }
}
`;
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_')));
function sb(args, extra = {}) {
  try {
    const out = execFileSync(path.join(BIN, 'sambl.exe'), args, { env: { ...cleanEnv(), SAMBL_DAEMON_URL: DAEMON, SAMBL_DATA_DIR: DATA, ...extra }, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
    return out.trim();
  } catch (error) {
    throw new Error(`sambl ${args.join(' ')}: ${`${error.stdout ?? ''}${error.stderr ?? ''}`.trim()}`);
  }
}
const cmd = (params) => sb(['cmd', JSON.stringify(params)]);
const snap = async () => (await authFetch(DATA)(`${DAEMON}/snapshot?full=1`)).json();
async function waitFor(label, fn, timeout = 30_000) {
  const end = Date.now() + timeout;
  while (Date.now() < end) {
    try { const value = await fn(); if (value) return value; } catch { /* not yet */ }
    await sleep(250);
  }
  throw new Error(`timed out waiting for ${label}`);
}

stop();
await sleep(500);
rmSync(SCRATCH, { recursive: true, force: true, maxRetries: 5 });
for (const dir of [BIN, FAKEBIN, REPO]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'claude.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'claude.exe'), path.join(FAKEBIN, 'omp.exe'));
const git = (...args) => execFileSync('git', args, { cwd: REPO, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
git('init', '-q', '-b', 'main');
writeFileSync(path.join(REPO, 'README.md'), '# redesign-3 scratch\n');
git('add', '.');
git(...GIT_ID, 'commit', '-q', '-m', 'init');
{
  const env = cleanEnv();
  const pathKey = Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH';
  env[pathKey] = `${FAKEBIN};${env[pathKey]}`;
  env.SAMBL_DATA_DIR = DATA;
  env.SAMBL_ALLOWED_ORIGINS = UI_ORIGIN;
  env.SAMBL_WORKTREE_ROOT = path.join(SCRATCH, 'worktrees');
  env.SAMBL_CLAUDE_BIN = path.join(FAKEBIN, 'claude.exe');
  env.CLAUDE_CONFIG_DIR = path.join(SCRATCH, 'claude-config');
  const out = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { cwd: REPO, env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
}
await waitFor('daemon', async () => (await snap()).cursor !== undefined);
log(`daemon ${DAEMON} on ${REPO}, data ${DATA}, UI origin ${UI_ORIGIN}`);
if (MODE === 'empty') {
  log('no plans (empty mode)');
  process.exit(0);
}

const settings = { granularity: 'balanced', worker_assignment: 'fresh', start_policy: 'manual', worktree_policy: 'isolated', keep_completed_workers: false, agent_cli: 'claude' };
async function plan(title, steps) {
  const run = sb(['plan', 'create', '--title', title, '--root', REPO]).split(/\s+/)[0];
  cmd({ kind: 'run-set-settings', run_id: run, settings });
  for (let i = 1; i <= steps; i += 1) {
    sb(['plan', 'add', '--run', run, '--kind', 'implementor', '--title', `${title}: step ${i}`, '--spec', `Step ${i} of ${title}.`]);
  }
  const stages = (await snap()).runs.find((r) => r.id === run).pipeline.stages;
  log(`${run} "${title}": ${stages.length} steps`);
  return { run, stages };
}
const start = async (run, stageId) => {
  sb(['plan', 'update', '--run', run, '--stage', stageId, '--status', 'running']);
  return waitFor(`worker of ${stageId}`, async () => (await snap()).attempts.find((a) => a.stage_id === stageId && a.status === 'running' && a.agent_id), 60_000);
};

await plan('Small fix', 3);

const sweep = await plan('Endpoint sweep', 10);
const asking = await start(sweep.run, sweep.stages[0]);
sb(['worker', 'ask', '--run', sweep.run, '--attempt', asking.id, '--agent', asking.agent_id, '--question', 'Should the sweep also cover the admin endpoints?']);
log(`Endpoint sweep: ${asking.id} asked a question`);

const checkout = await plan('Checkout redesign', 19);
const failing = await start(checkout.run, checkout.stages[0]);
cmd({ kind: 'worker-done', run_id: checkout.run, attempt_id: failing.id, agent_id: failing.agent_id, outcome: 'failed', summary: 'The payment form tests fail on the new layout.' });
await waitFor('failed step', async () => (await snap()).stages.find((s) => s.id === checkout.stages[0])?.status === 'failed');
sb(['plan', 'update', '--run', checkout.run, '--stage', checkout.stages[1], '--status', 'blocked']);
sb(['plan', 'add', '--run', checkout.run, '--kind', 'implementor', '--title', 'Checkout redesign: step 20', '--spec', 'Proposed follow-up.', '--proposed']);
const final = await snap();
const statuses = (run) => final.runs.find((r) => r.id === run).pipeline.stages.map((id) => final.stages.find((s) => s.id === id)).map((s) => (s.accepted ? s.status : 'proposed'));
log(`Checkout redesign: ${statuses(checkout.run).join(', ')}`);
log(`seeded; run: node scripts/verify-redesign-3-e2e.mjs live ${DAEMON}`);
