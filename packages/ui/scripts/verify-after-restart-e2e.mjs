// End-to-end check of "After a restart" (docs/c4.md, "After a restart") against an isolated daemon
// (never :4499). Run after `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-after-restart-e2e.mjs
// It copies the binaries into %TEMP%/sambl-after-restart-e2e and starts sambld on SAMBL_E2E_PORT
// (default 4705) with a rustc-built fake `claude` (it logs each launch, keeps a Claude-style
// transcript once it gets input, echoes what is typed and draws an input box).
//   1. Setting previous: plan A's orchestrator and a helper agent, plan B's orchestrator awake
//      (each typed into once, so each can resume), one more agent of plan A put to sleep. The
//      daemon is killed (agents too) and started again. Checks: Snapshot.previous_panes.awake is
//      the 3 awake panes; all 3 are relaunched with --resume, orchestrators before the helper; the
//      sleeping one stays asleep; `sambl panes wake --previous` works once, then is refused.
//   2. Setting workers (the default): killed and started again. Checks: nothing is relaunched;
//      previous_panes.asleep lists the 3; `sambl panes wake --previous` relaunches them.
// Output: docs/verification/after-restart/e2e-results.json (VERIFY_OUT=<dir>).
import path from 'node:path';
import os from 'node:os';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, openSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/after-restart');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4705);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const SCRATCH = path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-after-restart-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const REPO = path.join(SCRATCH, 'repo');
const DATA = path.join(SCRATCH, 'data');
const WT_ROOT = path.join(SCRATCH, 'wt');
const CLAUDE_CFG = path.join(SCRATCH, 'claude-config');
const AGENT_LOG = path.join(SCRATCH, 'fake-agent.log');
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
const daemonPids = () => psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${PORT}*' } | Select-Object ProcessId`);
const stopDaemon = () => { for (const p of daemonPids()) killTree(p.ProcessId); };
const killDaemonOnly = () => { for (const p of daemonPids()) { try { execFileSync('taskkill', ['/PID', String(p.ProcessId), '/F'], { stdio: 'ignore' }); } catch { /* gone */ } } };
const fakeProcesses = () => psJson(`Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -like '${FAKEBIN.replaceAll("'", "''")}*' } | Select-Object ProcessId`);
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
const snap = async () => (await authFetch(DATA)(`${DAEMON}/snapshot?full=1`)).json();
async function rpc(params) {
  const res = await authFetch(DATA)(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json();
  return body.error ? { ok: false, out: JSON.stringify(body.error) } : { ok: true, result: body.result, out: JSON.stringify(body.result) };
}
function sb(args) {
  commands.push(`SAMBL_DAEMON_URL=${DAEMON} sambl ${args.map((a) => (/[\s"']/.test(a) ? JSON.stringify(a) : a)).join(' ')}`);
  try {
    return { ok: true, out: execFileSync(path.join(BIN, 'sambl.exe'), args, { env: { ...cleanEnv(), SAMBL_DAEMON_URL: DAEMON, SAMBL_DATA_DIR: DATA }, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim() };
  } catch (error) {
    return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() };
  }
}
const clean = (text) => text.replace(/\x1b\[(\d*)C/g, (_, n) => ' '.repeat(Number(n || 1))).replace(/\x1b\[[0-9;?]*[ -\/]*[@-~]/g, '').replace(/\x1b\][^\x07]*\x07/g, '');
async function screenOf(agentId) {
  const res = await rpc({ kind: 'session-tail', agent_id: agentId, max_bytes: 65_536 });
  return res.ok ? clean(String(res.result?.tail ?? '')) : '';
}
const agentIn = async (paneId) => (await snap()).agents.find((agent) => agent.pane_id === paneId);
const paneOf = async (paneId) => (await snap()).panes.find((pane) => pane.id === paneId);
/** Launch log lines since `since`: [at, pid, mode=..., sid=..., agent=...]. */
const launches = (since) => (existsSync(AGENT_LOG) ? readFileSync(AGENT_LOG, 'utf8').split('\n').filter(Boolean) : [])
  .map((line) => line.split(' ')).filter(([at]) => Number(at) >= since);

const SAMBL_BOX = `\\r\\n${'\\u{2500}'.repeat(40)}\\r\\n\\u{276F} \\r\\n${'\\u{2500}'.repeat(40)}`;
/** Stand-in for `claude`: logs launches, keeps a transcript once it gets input, echoes input. */
const FAKE_AGENT = `use std::io::{BufRead, Write};
const SAMBL_BOX: &str = "${SAMBL_BOX}";
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let find = |flag: &str| args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone());
    let (mode, sid) = match (find("--resume"), find("--session-id")) {
        (Some(id), _) => ("resume", Some(id)),
        (None, Some(id)) => ("fresh", Some(id)),
        _ => ("none", None),
    };
    let env = |key: &str| std::env::var(key).unwrap_or_default();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    if let Ok(path) = std::env::var("FAKE_AGENT_LOG") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{} {} mode={} sid={} agent={}", now, std::process::id(), mode, sid.clone().unwrap_or_default(), env("SAMBL_AGENT_ID"));
        }
    }
    let transcript = sid.as_ref().and_then(|id| std::env::var("CLAUDE_CONFIG_DIR").ok().map(|dir| std::path::Path::new(&dir).join("projects").join("fake-e2e").join(format!("{id}.jsonl"))));
    let mut out = std::io::stdout();
    let _ = write!(out, "fake agent ready mode={}\\r\\n{SAMBL_BOX}", mode);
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

function startDaemon() {
  const env = cleanEnv();
  const pathKey = pathKeyOf(env);
  env.SAMBL_DATA_DIR = DATA;
  env.SAMBL_WORKTREE_ROOT = WT_ROOT;
  assertIsolatedDaemonEnv(env);
  env[pathKey] = `${FAKEBIN};${env[pathKey]}`;
  env.SAMBL_CLAUDE_BIN = path.join(FAKEBIN, 'claude.exe');
  env.CLAUDE_CONFIG_DIR = CLAUDE_CFG;
  env.FAKE_AGENT_LOG = AGENT_LOG;
  const out = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { cwd: REPO, env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
  commands.push(`PATH=${FAKEBIN};$PATH SAMBL_CLAUDE_BIN=${env.SAMBL_CLAUDE_BIN} CLAUDE_CONFIG_DIR=${CLAUDE_CFG} SAMBL_DATA_DIR=${DATA} SAMBL_WORKTREE_ROOT=${WT_ROOT} (cwd ${REPO}) sambld serve-http --project ${REPO} --port ${PORT}`);
}
/** Kill the daemon as a crash does, then its agents; start it again. */
async function crashAndRestart() {
  killDaemonOnly();
  await waitFor('daemon down', async () => { try { await snap(); return false; } catch { return true; } }, 10_000);
  for (const p of fakeProcesses()) killTree(p.ProcessId);
  await sleep(1_000);
  startDaemon();
  await waitFor('daemon back', async () => (await snap()).cursor !== undefined, 30_000);
}
async function createPlan(title) {
  const res = await rpc({ kind: 'run-create', name: title, root: REPO });
  if (!res.ok) throw new Error(`run-create ${title}: ${res.out}`);
  const run = (await snap()).runs.find((candidate) => candidate.title === title);
  const set = await rpc({ kind: 'run-set-settings', run_id: run.id, settings: { ...run.settings, agent_cli: 'claude' } });
  if (!set.ok) throw new Error(`run-set-settings ${title}: ${set.out}`);
  return run.id;
}
/** Spawn a fake Claude into `paneId` and type into it once, so it has a transcript to resume. */
async function spawnAgent(runId, paneId, name) {
  const res = await rpc({ kind: 'agent-spawn', run_id: runId, pane_id: paneId, profile: { name, binary: 'claude', args: [], profile: '' } });
  if (!res.ok) throw new Error(`agent-spawn ${paneId}: ${res.out}`);
  const agent = await waitFor(`${paneId} live`, () => agentIn(paneId), 20_000);
  sb(['session', 'send', '--agent', agent.id, '--text', `hello ${paneId}`]);
  await waitFor(`${paneId} echoed`, async () => (await screenOf(agent.id)).includes(`got: hello ${paneId}`), 15_000);
  return agent;
}

// ---------------------------------------------------------------- setup
log(`scratch ${SCRATCH}, daemon ${DAEMON}, binaries from ${BIN_SRC}`);
stopDaemon();
for (const p of fakeProcesses()) killTree(p.ProcessId);
await sleep(500);
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, WT_ROOT, CLAUDE_CFG, REPO]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'claude.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'claude.exe'), path.join(FAKEBIN, 'omp.exe'));
execFileSync('git', ['init', '-q', '-b', 'main'], { cwd: REPO });
writeFileSync(path.join(REPO, 'README.md'), 'after restart e2e\n');
execFileSync('git', ['add', '-A'], { cwd: REPO });
execFileSync('git', ['-c', 'user.name=after-restart-e2e', '-c', 'user.email=after-restart-e2e@example.invalid', 'commit', '-qm', 'init'], { cwd: REPO });
startDaemon();
await waitFor('daemon', async () => (await snap()).cursor !== undefined, 30_000);

const ORCH_A = 'pane-orch-a';
const HELPER_A = 'pane-helper-a';
const ASLEEP_A = 'pane-asleep-a';
const ORCH_B = 'pane-orch-b';
const AWAKE = [ORCH_A, HELPER_A, ORCH_B];

try {
  // ---------------------------------------------------------------- 1. previous
  const planA = await createPlan('After restart A');
  const planB = await createPlan('After restart B');
  await spawnAgent(planA, ORCH_A, 'orchestrator · claude');
  await spawnAgent(planA, HELPER_A, 'claude');
  await spawnAgent(planA, ASLEEP_A, 'claude');
  await spawnAgent(planB, ORCH_B, 'orchestrator · claude');
  const slept = sb(['pane', 'sleep', '--pane', ASLEEP_A]);
  const set = sb(['settings', '--after-restart', 'previous']);
  record('setting-previous', slept.ok && set.ok && (await snap()).settings.after_restart === 'previous', `pane sleep: ${slept.ok}; sambl settings --after-restart previous: ${set.out.split('\n').find((line) => line.startsWith('after_restart')) ?? set.out}`);

  log('crash and restart (previous)');
  let restartedAt = Date.now();
  await crashAndRestart();
  let previous = (await snap()).previous_panes;
  record('awake-recorded', previous && [...previous.awake].sort().join() === [...AWAKE].sort().join(), `previous_panes.awake = ${JSON.stringify(previous?.awake)}`);
  const woken = await waitFor('the 3 awake panes relaunched', async () => {
    const agents = await Promise.all(AWAKE.map(agentIn));
    return agents.every(Boolean) ? agents : false;
  }, 60_000).catch(() => null);
  await sleep(3_000);
  const relaunched = launches(restartedAt);
  const order = relaunched.map((fields) => woken?.find((agent) => fields.includes(`agent=${agent.id}`))?.pane_id).filter(Boolean);
  record('previous-woken', !!woken && relaunched.length === 3 && relaunched.every((fields) => fields.includes('mode=resume')),
    `relaunched ${relaunched.length} agent(s), all with --resume: ${relaunched.map((fields) => fields.slice(2).join(' ')).join(' | ')}`);
  record('orchestrators-first', order.length === 3 && order.indexOf(HELPER_A) === 2, `launch order: ${order.join(', ')}`);
  const asleep = await paneOf(ASLEEP_A);
  record('asleep-stays-asleep', !!asleep?.sleeping && !(await agentIn(ASLEEP_A)), `${ASLEEP_A} sleeping: ${JSON.stringify(asleep?.sleeping?.reason)}`);
  const once = sb(['panes', 'wake', '--previous']);
  const twice = sb(['panes', 'wake', '--previous']);
  record('wake-previous-once', once.ok && !twice.ok && twice.out.includes('already woken'), `first: ${once.ok ? 'ok' : once.out}; second: ${twice.out}`);

  // ---------------------------------------------------------------- 2. workers + one click
  sb(['settings', '--after-restart', 'workers']);
  log('crash and restart (workers)');
  restartedAt = Date.now();
  await crashAndRestart();
  await sleep(8_000);
  previous = (await snap()).previous_panes;
  record('workers-wakes-none', launches(restartedAt).length === 0 && (await snap()).agents.length === 0, `relaunched after the restart: ${launches(restartedAt).length}`);
  record('asleep-counted', previous && [...previous.asleep].sort().join() === [...AWAKE].sort().join() && !previous.woken_at,
    `previous_panes.asleep (the N of Wake previous panes) = ${JSON.stringify(previous?.asleep)}`);
  const brief = (await snap()).briefs.find((candidate) => candidate.actions?.some((action) => action.id === 'wake-previous'));
  record('brief-action-label', !brief || brief.actions.find((action) => action.id === 'wake-previous').label === 'Wake previous panes (3)',
    brief ? `daemon-restarted brief action: ${brief.actions.find((action) => action.id === 'wake-previous').label}` : 'no daemon-restarted item (no supervisor): label checked by the daemon unit test');
  const click = sb(['panes', 'wake', '--previous']);
  const back = await waitFor('the 3 panes woken by the one click', async () => {
    const agents = await Promise.all(AWAKE.map(agentIn));
    return agents.every(Boolean) ? agents : false;
  }, 60_000).catch(() => null);
  record('one-click-wakes', click.ok && !!back && !(await agentIn(ASLEEP_A)), `sambl panes wake --previous: ${click.ok ? 'ok' : click.out}; woken: ${back ? back.map((agent) => agent.pane_id).join(', ') : 'no'}`);
} catch (error) {
  record('script', false, String(error?.stack ?? error));
} finally {
  stopDaemon();
  for (const p of fakeProcesses()) killTree(p.ProcessId);
}

writeFileSync(path.join(outDir, 'e2e-results.json'), `${JSON.stringify({ port: PORT, results, commands }, null, 2)}\n`);
const failed = results.filter((result) => !result.pass);
console.log(`${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
