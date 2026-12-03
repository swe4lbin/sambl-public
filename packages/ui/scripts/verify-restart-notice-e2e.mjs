// End-to-end check of the restart notice (docs/c4.md, "Sleeping panes", "Restart notice" and
// "Worker fallback") against isolated daemons (never :4499). Run after
// `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-restart-notice-e2e.mjs
// It copies the binaries into %TEMP%/sambl-restart-notice-e2e and runs:
//   - SAMBL_E2E_PORT (default 4703): a rustc-built fake `claude`/`omp` with CLAUDE_CONFIG_DIR,
//     SAMBL_DATA_DIR and SAMBL_WORKTREE_ROOT in the scratch folder. The fake logs each launch
//     (argv mode, session, attempt, whether its prompt says it was interrupted), keeps a
//     transcript once it gets input, and echoes every line typed into it (`got: <line>`).
//     Two plans each run a worker; one worker got input (so Claude has a transcript to resume),
//     the other did not. An orchestrator sleeps with a report queued for it. The daemon is killed
//     and started again. Checks: the resumed worker gets exactly one notice (time, downtime, new
//     agent ID, attempt, stage, checkout, git status); a message to its old agent ID reaches it;
//     the worker without a transcript starts fresh in the same attempt and checkout with the
//     "interrupted" brief and gets no notice; the orchestrator woken by its report gets the
//     notice with a summary before the report; a later sleep and wake gets no second notice.
//   - SAMBL_E2E_REAL_PORT (default 4704): the real Claude Code (the user's login). An
//     orchestrator answers once (so it has a transcript), the daemon is killed and started again,
//     a worker_done message wakes it, and the notice must reach Claude's transcript (it was
//     submitted, not left in the input box). Skipped with SAMBL_E2E_REAL_CLAUDE=0 or when
//     `claude` is not on PATH.
// Output: docs/verification/restart-notice/*.txt and e2e-results.json (VERIFY_OUT=<dir>).
import path from 'node:path';
import os from 'node:os';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, openSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/restart-notice');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4703);
const REAL_PORT = Number(process.env.SAMBL_E2E_REAL_PORT ?? 4704);
if (PORT === 4499 || REAL_PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const REAL = `http://127.0.0.1:${REAL_PORT}`;
// Each daemon's data dir by URL: its API token lives there (lib/daemon-auth.mjs).
const daemonData = {};
const dataOf = (url) => daemonData[url];
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const SCRATCH = path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-restart-notice-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const REPO = path.join(SCRATCH, 'repo');
// A new path per run: Claude keys folder trust per repository.
const REAL_REPO = path.join(SCRATCH, `real-${Date.now().toString(36)}`);
const WT_ROOT = path.join(SCRATCH, 'wt');
const CLAUDE_CFG = path.join(SCRATCH, 'claude-config');
const AGENT_LOG = path.join(SCRATCH, 'fake-agent.log');
const NOTICE = 'Sambl daemon restarted at ';
const INTERRUPTED = 'A previous run of this attempt was interrupted by a daemon restart.';
mkdirSync(outDir, { recursive: true });

const results = [];
const commands = [];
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
const daemonPids = (port) => psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${port}*' } | Select-Object ProcessId`);
const stopDaemon = (port) => { for (const p of daemonPids(port)) killTree(p.ProcessId); };
const killDaemonOnly = (port) => { for (const p of daemonPids(port)) { try { execFileSync('taskkill', ['/PID', String(p.ProcessId), '/F'], { stdio: 'ignore' }); } catch { /* gone */ } } };
const fakeProcesses = () => psJson(`Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -like '${FAKEBIN.replaceAll("'", "''")}*' } | Select-Object ProcessId`);
const claudeWith = (sid) => psJson(`Get-CimInstance Win32_Process -Filter "Name='claude.exe'" | Where-Object { $_.CommandLine -like '*${sid}*' } | Select-Object ProcessId,CommandLine`);
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_') && !key.startsWith('CLAUDE_CODE') && key !== 'CLAUDECODE'));
const pathKeyOf = (env) => Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH';
async function waitFor(label, fn, timeout = 20_000, every = 250) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try { last = await fn(); if (last) return last; } catch (error) { last = error; }
    await sleep(every);
  }
  throw new Error(`timed out waiting for ${label}${last instanceof Error ? `: ${last.message}` : ''}`);
}
// The full snapshot: restart notices are messages, and the default one keeps only recent ones.
const snapAt = async (url) => (await authFetch(dataOf(url))(`${url}/snapshot?full=1`)).json();
const snap = () => snapAt(DAEMON);
async function rpcAt(url, params) {
  const res = await authFetch(dataOf(url))(`${url}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json();
  return body.error ? { ok: false, out: JSON.stringify(body.error) } : { ok: true, result: body.result, out: JSON.stringify(body.result) };
}
function sbAt(url, args) {
  commands.push(`SAMBL_DAEMON_URL=${url} sambl ${args.map((a) => (/[\s"']/.test(a) ? JSON.stringify(a) : a)).join(' ')}`);
  try {
    return { ok: true, out: execFileSync(path.join(BIN, 'sambl.exe'), args, { env: { ...cleanEnv(), SAMBL_DAEMON_URL: url, SAMBL_DATA_DIR: dataOf(url) }, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim() };
  } catch (error) {
    return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() };
  }
}
const sb = (args) => sbAt(DAEMON, args);
async function tailOf(agentId, url = DAEMON, bytes = 65_536) {
  const res = await rpcAt(url, { kind: 'session-tail', agent_id: agentId, max_bytes: bytes });
  return res.ok ? String(res.result?.tail ?? '') : '';
}
// Claude Code draws spaces as cursor-forward (ESC[nC); keep them as spaces.
const clean = (text) => text.replace(/\x1b\[(\d*)C/g, (_, n) => ' '.repeat(Number(n || 1))).replace(/\x1b\[[0-9;?]*[ -\/]*[@-~]/g, '').replace(/\x1b\][^\x07]*\x07/g, '');
const screenOf = async (agentId, url = DAEMON) => clean(await tailOf(agentId, url)).replace(/[^\S\n]+\n/g, '\n').replace(/\n{3,}/g, '\n\n');
const paneOf = async (paneId, url = DAEMON) => (await snapAt(url)).panes.find((pane) => pane.id === paneId);
const agentIn = async (paneId, url = DAEMON) => (await snapAt(url)).agents.find((agent) => agent.pane_id === paneId);
const runByTitle = async (title, url = DAEMON) => (await snapAt(url)).runs.find((run) => run.title === title);
const agentLog = () => (existsSync(AGENT_LOG) ? readFileSync(AGENT_LOG, 'utf8').split('\n').filter(Boolean) : []);
const listDir = (dir) => { try { return readdirSync(dir).sort(); } catch { return []; } };
const count = (text, needle) => text.split(needle).length - 1;
const noticesTo = (snapshot, agentId) => snapshot.messages.filter((m) => m.message_type === 'daemon_restarted' && (!agentId || m.to === agentId));

/** Stand-in for `claude`/`omp`: logs launches, keeps a transcript once it gets input, echoes input. */
const FAKE_AGENT = `use std::io::{BufRead, Write};
/// The input box the daemon types into: Claude Code's ruled box with
/// its prompt marker (omp's "claude" composer looks the same).
const SAMBL_BOX: &str = "\\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\r\\n\\u{276F} \\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}";
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let find = |flag: &str| args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone());
    let (mode, sid) = match (find("--resume"), find("--session-id")) {
        (Some(id), _) => ("resume", Some(id)),
        (None, Some(id)) => ("fresh", Some(id)),
        _ => ("none", None),
    };
    let interrupted = args.iter().any(|a| a.contains("${INTERRUPTED}"));
    let env = |key: &str| std::env::var(key).unwrap_or_default();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    if let Ok(path) = std::env::var("FAKE_AGENT_LOG") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{} {} mode={} sid={} run={} role={} attempt={} agent={} interrupted={} cwd={}", now, std::process::id(), mode, sid.clone().unwrap_or_default(), env("SAMBL_RUN_ID"), env("SAMBL_ROLE"), env("SAMBL_ATTEMPT_ID"), env("SAMBL_AGENT_ID"), interrupted, std::env::current_dir().map(|d| d.display().to_string()).unwrap_or_default());
        }
    }
    let transcript = sid.as_ref().and_then(|id| std::env::var("CLAUDE_CONFIG_DIR").ok().map(|dir| std::path::Path::new(&dir).join("projects").join("fake-e2e").join(format!("{id}.jsonl"))));
    let mut out = std::io::stdout();
    let _ = write!(out, "fake agent ready mode={} role={}\\r\\n{SAMBL_BOX}", mode, env("SAMBL_ROLE"));
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim().to_string();
        if line.is_empty() { continue; }
        if let Some(t) = &transcript {
            let _ = std::fs::create_dir_all(t.parent().unwrap());
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(t) { let _ = writeln!(f, "{}", line); }
        }
        let _ = write!(out, "got: {}\\r\\n{SAMBL_BOX}", line);
        let _ = out.flush();
    }
    loop { std::thread::park(); }
}
`;

function startDaemon({ port, repo, data, real = false, logName }) {
  const env = cleanEnv();
  const pathKey = pathKeyOf(env);
  env.SAMBL_DATA_DIR = data;
  daemonData[`http://127.0.0.1:${port}`] = data;
  env.SAMBL_WORKTREE_ROOT = WT_ROOT;
  assertIsolatedDaemonEnv(env);
  if (!real) {
    env[pathKey] = `${FAKEBIN};${env[pathKey]}`;
    env.SAMBL_CLAUDE_BIN = path.join(FAKEBIN, 'claude.exe');
    env.CLAUDE_CONFIG_DIR = CLAUDE_CFG;
    env.FAKE_AGENT_LOG = AGENT_LOG;
  }
  const out = openSync(path.join(SCRATCH, logName), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', repo, '--port', String(port)], { cwd: repo, env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
  commands.push(`${real ? '' : `PATH=${FAKEBIN};$PATH SAMBL_CLAUDE_BIN=${path.join(FAKEBIN, 'claude.exe')} CLAUDE_CONFIG_DIR=${CLAUDE_CFG} `}SAMBL_DATA_DIR=${data} SAMBL_WORKTREE_ROOT=${WT_ROOT} (cwd ${repo}) sambld serve-http --project ${repo} --port ${port}`);
}
/** Kill only the daemon, as a crash does, then its agents; start it again. */
async function crashAndRestart({ port, url, repo, data, real = false, logName, agents }) {
  killDaemonOnly(port);
  await waitFor('daemon down', async () => { try { await snapAt(url); return false; } catch { return true; } }, 10_000);
  agents();
  // Long enough to read as "down 1 min" rather than "under a minute".
  await sleep(Number(process.env.SAMBL_E2E_DOWN_MS ?? 70_000));
  startDaemon({ port, repo, data, real, logName });
  await waitFor('daemon back', async () => (await snapAt(url)).cursor !== undefined, 30_000);
}
function gitInit(dir, name) {
  mkdirSync(dir, { recursive: true });
  execFileSync('git', ['init', '-q', '-b', 'main'], { cwd: dir });
  writeFileSync(path.join(dir, 'README.md'), `${name}\n`);
  execFileSync('git', ['add', '-A'], { cwd: dir });
  execFileSync('git', ['-c', 'user.name=notice-e2e', '-c', 'user.email=notice-e2e@example.invalid', 'commit', '-qm', 'init'], { cwd: dir });
}
async function createPlan(url, title, rootDir) {
  const res = await rpcAt(url, { kind: 'run-create', name: title, root: rootDir });
  if (!res.ok) throw new Error(`run-create ${title}: ${res.out}`);
  const run = await runByTitle(title, url);
  // Claude Code: the fake keeps Claude-style transcripts, which the daemon checks before --resume.
  const set = await rpcAt(url, { kind: 'run-set-settings', run_id: run.id, settings: { ...run.settings, agent_cli: 'claude' } });
  if (!set.ok) throw new Error(`run-set-settings ${title}: ${set.out}`);
  return run.id;
}
async function spawnOrchestrator(url, runId) {
  const paneId = `pane-orch-${runId}`;
  const res = await rpcAt(url, { kind: 'agent-spawn', run_id: runId, pane_id: paneId, profile: { name: 'orchestrator · claude', binary: 'claude', args: [], profile: '' } });
  if (!res.ok) throw new Error(`agent-spawn ${runId}: ${res.out}`);
  return paneId;
}
async function startWorker(runId, title) {
  const add = sb(['plan', 'add', '--run', runId, '--kind', 'implementor', '--title', title, '--spec', 'Keep working.']);
  if (!add.ok) throw new Error(`plan add ${title}: ${add.out}`);
  const attempt = await waitFor(`${title} worker running`, async () => (await snap()).attempts.find((a) => a.run_id === runId && a.status === 'running' && a.agent_id), 60_000);
  return { attempt, pane: `pane-${attempt.id}` };
}
const messageTo = (url, runId, to, body, subject = 'stage finished') => sbAt(url, ['message', 'send', '--run', runId, '--from', 'agent-worker-e2e', '--to', to, '--type', 'worker_done', '--subject', subject, '--body', body]);

// ---------------------------------------------------------------- setup
log(`scratch ${SCRATCH}, daemons ${DAEMON} and ${REAL}, binaries from ${BIN_SRC}`);
stopDaemon(PORT);
stopDaemon(REAL_PORT);
for (const p of fakeProcesses()) killTree(p.ProcessId);
await sleep(500);
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, WT_ROOT, CLAUDE_CFG]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'claude.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'claude.exe'), path.join(FAKEBIN, 'omp.exe'));
gitInit(REPO, 'restart notice e2e');
const DATA = path.join(SCRATCH, 'data');
startDaemon({ port: PORT, repo: REPO, data: DATA, logName: 'daemon.log' });
await waitFor('daemon', async () => (await snap()).cursor !== undefined, 30_000);

try {
  // ---------------------------------------------------------------- before the restart
  log('setup: two workers, an orchestrator with a queued report');
  const planA = await createPlan(DAEMON, 'Resumed plan', REPO);
  const planB = await createPlan(DAEMON, 'Fresh plan', REPO);
  const resumed = await startWorker(planA, 'Resumed work');
  const fresh = await startWorker(planB, 'Fresh work');
  const oldWorker = resumed.attempt.agent_id;
  // Input gives the worker a transcript, so the daemon resumes it; the other has none.
  sb(['session', 'send', '--agent', oldWorker, '--text', 'progress: half done']);
  await waitFor('worker echoed', async () => (await screenOf(oldWorker)).includes('got: progress: half done'), 15_000);
  const orchPane = await spawnOrchestrator(DAEMON, planA);
  const orch = await waitFor('orchestrator live', () => agentIn(orchPane), 20_000);
  sb(['session', 'send', '--agent', orch.id, '--text', 'watch the plan']);
  await waitFor('orchestrator echoed', async () => (await screenOf(orch.id)).includes('got: watch the plan'), 15_000);
  const checkouts = Object.fromEntries(await Promise.all([resumed, fresh].map(async (w) => [w.pane, (await paneOf(w.pane)).restart.cwd])));

  // ---------------------------------------------------------------- restart
  log('crash and restart');
  const restartedAt = Date.now();
  await crashAndRestart({ port: PORT, url: DAEMON, repo: REPO, data: DATA, logName: 'daemon.log', agents: () => { for (const p of fakeProcesses()) killTree(p.ProcessId); } });
  // A report arrives while the orchestrator is still asleep: it wakes for it.
  const report = messageTo(DAEMON, planA, 'orchestrator', 'worker_done: stage one finished');

  // ---------------------------------------------------------------- resumed worker
  const back = await waitFor('resumed worker back', async () => { const s = await snap(); const a = s.attempts.find((x) => x.id === resumed.attempt.id); return a?.status === 'running' && a.agent_id !== oldWorker && s.agents.some((g) => g.id === a.agent_id) ? a : false; }, 60_000);
  const workerNotice = await waitFor('worker notice', async () => noticesTo(await snap(), back.agent_id)[0], 90_000).catch(() => null);
  await sleep(3_000);
  let workerScreen = await screenOf(back.agent_id);
  const launches = agentLog().map((line) => line.split(' ')).filter(([at]) => Number(at) >= restartedAt);
  const launchOf = (attemptId) => launches.find((fields) => fields.includes(`attempt=${attemptId}`));
  record('worker-resumed', launchOf(resumed.attempt.id)?.includes('mode=resume'), `the worker with a transcript was relaunched with --resume into ${resumed.attempt.id}: ${launchOf(resumed.attempt.id)?.slice(2).join(' ')}`);
  const expected = [NOTICE, `Your agent ID is now ${back.agent_id}.`, `Attempt ${resumed.attempt.id} of stage 'Resumed work' is still running in ${checkouts[resumed.pane]}.`, 'run git status', 'sambl worker done'];
  const noticeText = workerNotice?.body ?? '';
  record('worker-notice-content', expected.every((part) => noticeText.includes(part)) && /restarted at \d\d:\d\d UTC \(down \d+ min\)/.test(noticeText),
    `notice: "${noticeText}"`);
  record('worker-notice-typed', count(workerScreen, `got: ${NOTICE}`) === 1, `the fake read the notice ${count(workerScreen, `got: ${NOTICE}`)} time(s) from its terminal (worker-screen.txt)`);

  // ---------------------------------------------------------------- old agent ID
  const routed = messageTo(DAEMON, planA, oldWorker, 'rebase before you finish', 'from the orchestrator');
  const routedId = (await snap()).messages.find((m) => m.to === oldWorker && m.body === 'rebase before you finish')?.id;
  await waitFor('old-ID message typed', async () => (await screenOf(back.agent_id)).includes(`got: [Sambl message ${routedId}]`), 30_000).catch(() => null);
  workerScreen = await screenOf(back.agent_id);
  record('old-id-routed', routed.ok && workerScreen.includes(`got: [Sambl message ${routedId}]`), `a message to the old agent ID ${oldWorker} reached the attempt's current agent ${back.agent_id}`);

  // ---------------------------------------------------------------- fresh fallback
  const freshBack = await waitFor('fresh worker back', async () => { const s = await snap(); const a = s.attempts.find((x) => x.id === fresh.attempt.id); return a?.status === 'running' && a.agent_id !== fresh.attempt.agent_id && s.agents.some((g) => g.id === a.agent_id) ? a : false; }, 60_000).catch(() => null);
  await sleep(8_000);
  const freshLaunch = launchOf(fresh.attempt.id) ?? agentLog().map((line) => line.split(' ')).filter(([at]) => Number(at) >= restartedAt).find((f) => f.includes(`attempt=${fresh.attempt.id}`));
  const freshAttempts = (await snap()).attempts.filter((a) => a.run_id === planB);
  record('fresh-fallback-same-attempt', !!freshBack && freshAttempts.length === 1 && freshLaunch?.includes('mode=fresh') && freshLaunch?.includes('interrupted=true') && (await paneOf(fresh.pane)).restart.cwd === checkouts[fresh.pane],
    `the worker without a transcript started fresh in the same attempt ${fresh.attempt.id} (${freshAttempts.length} attempt(s)) and checkout ${checkouts[fresh.pane]}, its brief saying it was interrupted: ${freshLaunch?.slice(2).join(' ')}`);
  record('fresh-fallback-no-notice', freshBack && noticesTo(await snap(), freshBack.agent_id).length === 0, 'a fresh start gets its brief, not a restart notice');

  // ---------------------------------------------------------------- orchestrator
  const orchBack = await waitFor('orchestrator woken', () => agentIn(orchPane), 60_000);
  const reportId = (await snap()).messages.find((m) => m.body === 'worker_done: stage one finished')?.id;
  await waitFor('report delivered', async () => (await snap()).messages.find((m) => m.id === reportId && m.delivered_at), 60_000).catch(() => null);
  await sleep(3_000);
  const orchScreen = await screenOf(orchBack.id);
  const orchNotice = noticesTo(await snap(), orchBack.id)[0]?.body ?? '';
  const noticeAt = orchScreen.indexOf(`got: ${NOTICE}`);
  const reportAt = orchScreen.indexOf(`got: [Sambl message ${reportId}]`);
  record('orchestrator-notice-first', report.ok && noticeAt >= 0 && reportAt > noticeAt, `the notice was typed before the queued report (${noticeAt} < ${reportAt}; orchestrator-screen.txt)`);
  record('orchestrator-summary', /Since the restart:|Nothing in your plan changed/.test(orchNotice) && orchNotice.includes(`Attempt ${resumed.attempt.id} of stage 'Resumed work' restarted (its session resumed)`) && orchNotice.includes('1 message queued for you follows this notice.'),
    `notice: "${orchNotice}"`);

  // ---------------------------------------------------------------- once only
  const sleepOrch = sb(['pane', 'sleep', '--pane', orchPane]);
  messageTo(DAEMON, planA, 'orchestrator', 'worker_done: stage two finished');
  const again = await waitFor('orchestrator woken again', async () => { const a = await agentIn(orchPane); return a && a.id !== orchBack.id ? a : false; }, 60_000).catch(() => null);
  await sleep(12_000);
  const final = await snap();
  const againScreen = again ? await screenOf(again.id) : '';
  record('notice-once-per-restart', sleepOrch.ok && !!again && !againScreen.includes(NOTICE) && noticesTo(final).length === 2 && count(await screenOf(back.agent_id), `got: ${NOTICE}`) === 1,
    `an idle/requested wake after the restart got no notice; ${noticesTo(final).length} daemon_restarted messages in the journal (one per resumed pane)`);
  writeFileSync(path.join(outDir, 'worker-screen.txt'), await screenOf(back.agent_id));
  writeFileSync(path.join(outDir, 'orchestrator-screen.txt'), orchScreen);
} catch (error) {
  record('fake-agent-scenarios', false, error instanceof Error ? error.stack ?? error.message : String(error));
} finally {
  stopDaemon(PORT);
  for (const p of fakeProcesses()) killTree(p.ProcessId);
}

// ---------------------------------------------------------------- real Claude Code
const realClaude = process.env.SAMBL_E2E_REAL_CLAUDE !== '0' && (() => { try { execFileSync('where', ['claude'], { stdio: 'ignore' }); return true; } catch { return false; } })();
let realSid = null;
const transcriptOf = (sid) => {
  const projects = path.join(os.homedir(), '.claude', 'projects');
  for (const dir of listDir(projects)) {
    const file = path.join(projects, dir, `${sid}.jsonl`);
    if (existsSync(file)) return readFileSync(file, 'utf8');
  }
  return '';
};
if (!realClaude) {
  record('real-claude', true, 'skipped: SAMBL_E2E_REAL_CLAUDE=0 or no claude on PATH');
} else {
  log('real Claude Code');
  const data = path.join(SCRATCH, 'data-real');
  try {
    gitInit(REAL_REPO, 'real claude restart notice e2e');
    startDaemon({ port: REAL_PORT, repo: REAL_REPO, data, real: true, logName: 'daemon-real.log' });
    await waitFor('real daemon', async () => (await snapAt(REAL)).cursor !== undefined, 30_000);
    const plan = await createPlan(REAL, 'Real notice plan', REAL_REPO);
    const pane = await spawnOrchestrator(REAL, plan);
    const agent = await waitFor('real orchestrator', () => agentIn(pane, REAL), 30_000);
    realSid = (await paneOf(pane, REAL)).restart.profile.native_session.value;
    const ready = /shift\+tab|for shortcuts|\? for/i;
    const first = await waitFor('claude started', async () => { const t = await screenOf(agent.id, REAL); return /trust this folder|for shortcuts|shift\+tab/i.test(t) ? t : false; }, 90_000, 1000);
    if (/trust this folder/i.test(first)) {
      await waitFor('claude prompt', async () => ready.test((await screenOf(agent.id, REAL)).split(/trust this folder/i).pop()), 60_000, 1000);
    }
    await sleep(2000);
    sbAt(REAL, ['session', 'send', '--agent', agent.id, '--text', 'Reply with just OK. Do not run any tools or sambl commands.']);
    await waitFor('claude OK', async () => /●\s*OK\b/.test(await screenOf(agent.id, REAL)), 120_000, 2000);
    await waitFor('transcript', () => transcriptOf(realSid), 30_000, 1000);
    await crashAndRestart({ port: REAL_PORT, url: REAL, repo: REAL_REPO, data, real: true, logName: 'daemon-real.log', agents: () => { for (const p of claudeWith(realSid)) killTree(p.ProcessId); } });
    const sent = messageTo(REAL, plan, 'orchestrator', 'worker_done: the build stage finished. Reply with just ACK. Do not run any tools or sambl commands.');
    const resumedClaude = await waitFor('claude --resume', () => claudeWith(realSid).find((p) => /--resume/.test(p.CommandLine)), 60_000, 1000).catch(() => null);
    const woken = await waitFor('real orchestrator woken', () => agentIn(pane, REAL), 60_000).catch(() => null);
    const notice = await waitFor('notice recorded', async () => noticesTo(await snapAt(REAL), woken?.id)[0], 120_000, 1000).catch(() => null);
    // Claude writes a prompt to its transcript only once it is submitted.
    const submitted = await waitFor('notice in transcript', () => transcriptOf(realSid).includes(NOTICE), 120_000, 2000).catch(() => false);
    const screen = woken ? await screenOf(woken.id, REAL) : '';
    writeFileSync(path.join(outDir, 'real-claude-screen.txt'), screen);
    record('real-claude-notice-submitted', sent.ok && !!resumedClaude && !!notice && !!submitted && noticesTo(await snapAt(REAL)).length === 1,
      `Claude resumed with "${(resumedClaude?.CommandLine.match(/--resume \S+/) ?? ['(none)'])[0]}"; the restart notice ("${notice?.body?.split('.')[0] ?? 'none'}") was recorded once and ${submitted ? 'reached' : 'never reached'} the session transcript (real-claude-screen.txt)`);
  } catch (error) {
    record('real-claude', false, error instanceof Error ? error.stack ?? error.message : String(error));
  } finally {
    stopDaemon(REAL_PORT);
    if (realSid) for (const p of claudeWith(realSid)) killTree(p.ProcessId);
  }
}

writeFileSync(path.join(outDir, 'e2e-results.json'), `${JSON.stringify({ ports: [PORT, REAL_PORT], results, commands }, null, 2)}\n`);
// Real-claude transcripts of this scratch run live in the user's ~/.claude/projects; drop only ours.
for (const dir of listDir(path.join(os.homedir(), '.claude', 'projects')).filter((d) => /sambl-restart-notice-e2e/i.test(d))) {
  rmSync(path.join(os.homedir(), '.claude', 'projects', dir), { recursive: true, force: true });
}
if (!process.env.SAMBL_E2E_KEEP) rmSync(SCRATCH, { recursive: true, force: true });
const failed = results.filter((r) => !r.pass);
console.log(`${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
