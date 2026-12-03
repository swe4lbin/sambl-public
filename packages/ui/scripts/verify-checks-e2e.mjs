// End-to-end check of Sambl-run checks (docs/daemon-ops.md, "Checks"; docs/adr/002-cli-contract.md,
// "Sambl-run checks") against an isolated daemon (never :4499). Run after
// `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-checks-e2e.mjs
// It copies the binaries into %TEMP%/sambl-checks-e2e and runs a daemon on SAMBL_E2E_PORT
// (default 4723) with a rustc-built fake `omp`/`claude` that logs its brief and then only echoes
// what is typed into it. Test commands are `node -e` one-liners. About 2 minutes. Checks:
//   - a plan whose workspace has test commands gets an auto-added "Verify plan" stage, last;
//   - `sambl check run` from the worker's identity blocks with progress lines until the daemon's
//     job ends (exit 0 on pass, 1 on fail) and prints the log path;
//   - the Verify plan stage merges the base, runs the final checks and is done with no agent;
//   - a failing Verify plan starts an agent whose brief has the failing check and its log;
//   - with final verification after landing, Land runs the checks on the landed base in the
//     background; a failure raises an after-landing-check item, `sambl check fix --target
//     new-plan` proposes the fix stage in a new plan, and the base stays landed;
//   - a daemon restart ends a running check as interrupted.
// Output: docs/verification/checks/e2e-results.json (VERIFY_OUT=<dir>).
import path from 'node:path';
import os from 'node:os';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, openSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/checks');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4723);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const SCRATCH = path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-checks-e2e');
const DATA = path.join(SCRATCH, 'data');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const WT_ROOT = path.join(SCRATCH, 'wt');
const AGENT_LOG = path.join(SCRATCH, 'fake-agent.log');
mkdirSync(outDir, { recursive: true });

const PASS = `node -e "console.log('suites-ok')"`;
const FAIL = `node -e "console.log('about-to-fail'); process.exit(5)"`;
const TWO_SECONDS = `node -e "setTimeout(() => console.log('slow-ok'), 2500)"`;
const SLOW = `node -e "setTimeout(() => {}, 300000)"`;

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
async function waitFor(label, fn, timeout = 20_000, every = 500) {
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
/** The CLI, as the user or (with `worker`) from a worker's identity. */
function sb(args, worker) {
  const env = { ...cleanEnv(), SAMBL_DAEMON_URL: DAEMON, SAMBL_DATA_DIR: DATA };
  if (worker) Object.assign(env, { SAMBL_RUN_ID: worker.run, SAMBL_ATTEMPT_ID: worker.attempt, SAMBL_AGENT_ID: worker.agent });
  const started = Date.now();
  try {
    const out = execFileSync(path.join(BIN, 'sambl.exe'), args, { env, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
    return { ok: true, code: 0, out, ms: Date.now() - started };
  } catch (error) {
    return { ok: false, code: error.status, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim(), ms: Date.now() - started };
  }
}
const git = (dir, args) => execFileSync('git', ['-c', 'user.name=checks-e2e', '-c', 'user.email=checks-e2e@example.invalid', ...args], { cwd: dir, encoding: 'utf8' }).trim();

/** Stand-in for `omp`/`claude`: logs its brief, then only echoes what is typed into it. */
const FAKE_AGENT = `use std::io::{BufRead, Write};
/// The input box the daemon types into: Claude Code's ruled box with
/// its prompt marker (omp's "claude" composer looks the same).
const SAMBL_BOX: &str = "\\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\r\\n\\u{276F} \\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}";
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Ok(path) = std::env::var("FAKE_AGENT_LOG") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let brief = args.join(" ").replace('\\n', "\\\\n");
            let _ = writeln!(f, "attempt={} {}", std::env::var("SAMBL_ATTEMPT_ID").unwrap_or_default(), brief);
        }
    }
    let mut out = std::io::stdout();
    let _ = write!(out, "fake agent ready\\r\\n{SAMBL_BOX}");
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let _ = write!(out, "got: {}\\r\\n{SAMBL_BOX}", line.trim());
        let _ = out.flush();
    }
    loop { std::thread::park(); }
}
`;

function gitInit(dir) {
  mkdirSync(dir, { recursive: true });
  execFileSync('git', ['init', '-q', '-b', 'main'], { cwd: dir });
  writeFileSync(path.join(dir, 'README.md'), 'checks e2e\n');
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
  env.FAKE_AGENT_LOG = AGENT_LOG;
  const out = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', repo, '--port', String(PORT)], { cwd: repo, env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
}

/** A manual plan on a new repo whose workspace has `full` as its full test command. */
async function manualPlan(name, full, testingFlags = []) {
  const repo = path.join(SCRATCH, name.toLowerCase().replaceAll(' ', '-'));
  gitInit(repo);
  const added = sb(['workspace', 'knowledge', 'add', '--root', repo, '--section', 'test-commands', '--change-only', PASS, '--full', full]);
  const created = await rpc({ kind: 'run-create', name, root: repo });
  if (!created.ok) throw new Error(`run-create ${name}: ${created.out}`);
  const run = (await snap()).runs.find((r) => r.title === name);
  if (!added.ok) {
    // A workspace is known once a plan exists: add the commands now.
    const again = sb(['workspace', 'knowledge', 'add', '--root', repo, '--section', 'test-commands', '--change-only', PASS, '--full', full]);
    if (!again.ok) throw new Error(`test commands for ${name}: ${again.out}`);
  }
  const settings = await rpc({ kind: 'run-set-settings', run_id: run.id, settings: { ...run.settings, start_policy: 'manual', worktree_policy: 'isolated' } });
  if (!settings.ok) throw new Error(`run-set-settings ${name}: ${settings.out}`);
  if (testingFlags.length) {
    const testing = sb(['plan', 'testing', '--run', run.id, ...testingFlags]);
    if (!testing.ok) throw new Error(`plan testing ${name}: ${testing.out}`);
  }
  const add = sb(['plan', 'add', '--run', run.id, '--kind', 'implementor', '--title', 'Work', '--spec', 'Wait for input.']);
  if (!add.ok) throw new Error(`plan add ${name}: ${add.out}`);
  return { repo, run: (await snap()).runs.find((r) => r.id === run.id) };
}
const stagesOf = (s, run) => run.pipeline.stages.map((id) => s.stages.find((stage) => stage.id === id)).filter(Boolean);
const planOf = async (runId) => (await snap()).runs.find((r) => r.id === runId);
const setStage = (runId, stageId, status) => sb(['plan', 'update', '--run', runId, '--stage', stageId, '--status', status]);

/** Start the plan's Work stage and wait for its fake worker; commit a file in its checkout. */
async function workerOf(runId, stageId, file) {
  const started = setStage(runId, stageId, 'running');
  if (!started.ok) throw new Error(`start ${stageId}: ${started.out}`);
  const attempt = await waitFor('worker running', async () => (await snap()).attempts.find((a) => a.run_id === runId && a.stage_id === stageId && a.status === 'running' && a.agent_id), 60_000);
  const checkout = attempt.worktree?.path;
  if (file && checkout) {
    writeFileSync(path.join(checkout, file), `${file}\n`);
    git(checkout, ['add', '-A']);
    git(checkout, ['commit', '-qm', `add ${file}`]);
  }
  return { run: runId, attempt: attempt.id, agent: attempt.agent_id, checkout };
}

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
  // A: the Verify plan stage is added, a worker's check blocks, the stage passes with no agent.
  {
    const { run } = await manualPlan('Verify pass', PASS);
    const s = await snap();
    const stages = stagesOf(s, run);
    const verify = stages.at(-1);
    record('verify-stage-added', verify?.auto_added && verify.kind === 'verify' && verify.title === 'Verify plan' && stages.length === 2,
      `stages: ${stages.map((st) => `${st.title}${st.auto_added ? ' (auto-added)' : ''}`).join(', ')}`);

    const worker = await workerOf(run.id, stages[0].id, 'work.txt');
    const blocked = sb(['check', 'run', '--commands', TWO_SECONDS, '--commands', PASS], worker);
    record('check-run-blocks-with-progress', blocked.ok && blocked.ms >= 2000 && /\[check-\d+ 1\/2\]/.test(blocked.out) && blocked.out.includes(' pass after ') && blocked.out.includes('Log: '),
      `exit ${blocked.code} after ${blocked.ms} ms:\n${blocked.out}`);
    const failing = sb(['check', 'run', '--commands', FAIL], worker);
    record('check-run-failure-exit-1', failing.code === 1 && failing.out.includes('exited with code 5') && failing.out.includes('about-to-fail'), `exit ${failing.code}:\n${failing.out}`);

    const done = sb(['worker', 'done', '--run', worker.run, '--attempt', worker.attempt, '--agent', worker.agent, '--outcome', 'succeeded', '--summary', 'work'], null);
    if (!done.ok) throw new Error(`worker done: ${done.out}`);
    // The base moves on meanwhile: the verification merges it.
    const repo = (await planOf(run.id)).root;
    writeFileSync(path.join(repo, 'base.txt'), 'base\n');
    git(repo, ['add', '-A']);
    git(repo, ['commit', '-qm', 'base work']);
    const baseTip = git(repo, ['rev-parse', 'main']);
    const started = setStage(run.id, verify.id, 'running');
    const finished = await waitFor('verify done', async () => {
      const now = await snap();
      const stage = now.stages.find((st) => st.id === verify.id);
      return ['done', 'failed'].includes(stage?.status) || now.attempts.some((a) => a.stage_id === verify.id) ? now : null;
    }, 120_000);
    const check = finished.checks.filter((c) => c.stage_id === verify.id).at(-1);
    const stage = finished.stages.find((st) => st.id === verify.id);
    const branch = (await planOf(run.id)).branches[0]?.plan_branch;
    let merged = false;
    try { git(repo, ['merge-base', '--is-ancestor', baseTip, branch]); merged = true; } catch { merged = false; }
    record('verify-passes-without-agent', started.ok && stage?.status === 'done' && check?.status === 'pass' && check.commands[0]?.kind === 'merge' && merged
      && !finished.attempts.some((a) => a.stage_id === verify.id) && finished.messages.some((m) => m.message_type === 'verify_passed' && m.run_id === run.id),
    `stage ${stage?.status}, check ${check?.id} ${check?.status}, base merged ${merged}, steps ${check?.commands.map((c) => c.command).join(' | ')}`);
  }

  // B: a failing Verify plan starts an agent with the log in its brief.
  let failingWorker = null;
  {
    const { run } = await manualPlan('Verify fail', FAIL);
    const stages = stagesOf(await snap(), run);
    setStage(run.id, stages[0].id, 'skipped');
    const verify = stages.at(-1);
    setStage(run.id, verify.id, 'running');
    const attempt = await waitFor('verify agent', async () => (await snap()).attempts.find((a) => a.stage_id === verify.id && a.agent_id && a.status === 'running'), 120_000);
    const check = (await snap()).checks.filter((c) => c.stage_id === verify.id).at(-1);
    const brief = await waitFor('brief logged', async () => existsSync(AGENT_LOG) && readFileSync(AGENT_LOG, 'utf8').split('\n').find((line) => line.startsWith(`attempt=${attempt.id} `)), 20_000);
    record('verify-failure-starts-agent', check?.status === 'fail' && brief.includes('FINAL VERIFICATION FAILED') && brief.includes('about-to-fail') && brief.includes('check-logs') && brief.includes('sambl check run --final'),
      `check ${check?.id} ${check?.status}; brief has the failure: ${brief.includes('FINAL VERIFICATION FAILED')}`);
    failingWorker = { run: run.id, attempt: attempt.id, agent: attempt.agent_id };
  }

  // C: after landing, a failure raises attention and the fix goes where the user says.
  {
    const { run, repo } = await manualPlan('After landing', FAIL, ['--final-verification', 'full-suites', '--final-verification-when', 'after-landing']);
    const stages = stagesOf(await snap(), run);
    record('no-verify-stage-after-landing', !stages.some((st) => st.auto_added), `stages: ${stages.map((st) => st.title).join(', ')}`);
    const worker = await workerOf(run.id, stages[0].id, 'landed.txt');
    const done = sb(['worker', 'done', '--run', worker.run, '--attempt', worker.attempt, '--agent', worker.agent, '--outcome', 'succeeded', '--summary', 'work']);
    if (!done.ok) throw new Error(`worker done: ${done.out}`);
    const preview = await rpc({ kind: 'run-land-preview', run_id: run.id });
    const expect = preview.result.repos.map((r) => ({ repo: r.repo, base_sha: r.base_sha, plan_sha: r.plan_sha }));
    const landed = await rpc({ kind: 'run-land', run_id: run.id, expect });
    const landedTip = git(repo, ['rev-parse', 'main']);
    const item = await waitFor('after-landing item', async () => (await snap()).attention.find((a) => a.kind === 'after-landing-check' && a.run_id === run.id), 120_000);
    const check = (await snap()).checks.find((c) => c.id === item.check_id);
    record('after-landing-failure-attention', landed.ok && check?.purpose === 'after-landing' && check.status === 'fail' && check.commit === landedTip && !existsSync(check.commands[0].dir) && git(repo, ['rev-parse', 'main']) === landedTip,
      `land ${landed.out}; item "${item.label}"; check ${check?.id} ${check?.status} at ${check?.commit}`);
    const plansBefore = (await snap()).runs.length;
    const fix = sb(['check', 'fix', '--check', item.check_id, '--target', 'new-plan']);
    const after = await snap();
    const newPlan = after.runs.length === plansBefore + 1 ? after.runs.at(-1) : null;
    const fixStage = newPlan ? stagesOf(after, newPlan).find((st) => st.title.startsWith('Fix after landing')) : null;
    record('fix-in-new-plan', fix.ok && fixStage && !fixStage.accepted && !after.attention.some((a) => a.kind === 'after-landing-check' && a.run_id === run.id),
      `${fix.out}; new plan ${newPlan?.title}; stage ${fixStage?.title}`);
  }

  // D: a restart ends a running check as interrupted.
  if (failingWorker) {
    const started = sb(['check', 'run', '--commands', SLOW, '--no-wait', '--json'], failingWorker);
    const running = started.ok ? JSON.parse(started.out.split('\n').at(-1)) : null;
    stopDaemon();
    await sleep(1_000);
    startDaemon(HOME_REPO);
    await waitFor('daemon back', async () => (await snap()).cursor !== undefined, 30_000);
    const check = (await snap()).checks.find((c) => c.id === running?.id);
    record('restart-interrupts', running?.status === 'running' && check?.status === 'interrupted', `${running?.id}: ${running?.status} -> ${check?.status}`);
  }
} catch (error) {
  record('checks-scenario', false, error instanceof Error ? error.stack ?? error.message : String(error));
} finally {
  stopDaemon();
  for (const p of fakeProcesses()) killTree(p.ProcessId);
}
writeFileSync(path.join(outDir, 'e2e-results.json'), `${JSON.stringify({ at: new Date().toISOString(), results }, null, 2)}\n`);
const failed = results.filter((r) => !r.pass);
console.log(`${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
