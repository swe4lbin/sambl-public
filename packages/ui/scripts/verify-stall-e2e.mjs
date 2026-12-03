// End-to-end check of stalled-worker detection (docs/daemon-ops.md, "Stalled workers") against
// an isolated daemon (never :4499). Run after `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-stall-e2e.mjs
// It copies the binaries into %TEMP%/sambl-stall-e2e and runs a daemon on SAMBL_E2E_PORT
// (default 4721) with a rustc-built fake `omp`/`claude` that prints one line and then only echoes
// what is typed into it (`got: <line>`), like an agent waiting at a prompt. Settings put the
// stall window at 1 minute. About 4 minutes. Checks:
//   - the quiet worker is nudged once, through the normal submit path, after ~1 minute, and its
//     attempt gets stalled_since;
//   - its own echo of the nudge is not progress: ~1 minute later it gets a worker-stalled
//     attention item with its last screen lines, and the orchestrator a worker_stalled message;
//   - no second automatic nudge; attempt-nudge ("Nudge again") types it once more;
//   - a worker heartbeat clears stalled_since and the item at once;
//   - a worker that keeps getting input and printing new lines is never stalled (output alone:
//     the daemon tests);
//   - attempt-restart ("Restart attempt") cancels the attempt (no retry used up) and starts a new
//     one whose brief says to continue from the kept work.
// Output: docs/verification/stall/e2e-results.json and worker-screen.txt (VERIFY_OUT=<dir>).
import path from 'node:path';
import os from 'node:os';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, openSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/stall');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4721);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const SCRATCH = path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-stall-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const DATA = path.join(SCRATCH, 'data');
const REPO = path.join(SCRATCH, 'repo');
const WT_ROOT = path.join(SCRATCH, 'wt');
const AGENT_LOG = path.join(SCRATCH, 'fake-agent.log');
const NUDGE = 'You have made no visible progress for 1 minutes.';
mkdirSync(outDir, { recursive: true });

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
function sb(args) {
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
const count = (text, needle) => text.split(needle).length - 1;
const attemptOf = (s, id) => s.attempts.find((a) => a.id === id);
const nudgesOf = (s, attemptId) => s.messages.filter((m) => m.message_type === 'stall_nudge' && m.attempt_id === attemptId);
const itemOf = (s, attemptId) => s.attention.find((item) => item.id === `worker-stalled-${attemptId}`);

/** Stand-in for `omp`/`claude`: logs its brief, then only echoes what is typed into it. */
const FAKE_AGENT = `use std::io::{BufRead, Write};
/// The input box the daemon types into: Claude Code's ruled box with
/// its prompt marker (omp's "claude" composer looks the same).
const SAMBL_BOX: &str = "\\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\r\\n\\u{276F} \\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}";
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Ok(path) = std::env::var("FAKE_AGENT_LOG") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let brief = args.join(" ").replace('\\n', " ");
            let _ = writeln!(f, "attempt={} {}", std::env::var("SAMBL_ATTEMPT_ID").unwrap_or_default(), brief);
        }
    }
    let mut out = std::io::stdout();
    // Every word it will ever print, so only what it is sent is new.
    let _ = write!(out, "fake agent ready; it echoes each line it got\\r\\n{SAMBL_BOX}");
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim().to_string();
        if line.is_empty() { continue; }
        let _ = write!(out, "got: {}\\r\\n{SAMBL_BOX}", line);
        let _ = out.flush();
    }
    loop { std::thread::park(); }
}
`;

function gitInit(dir) {
  mkdirSync(dir, { recursive: true });
  execFileSync('git', ['init', '-q', '-b', 'main'], { cwd: dir });
  writeFileSync(path.join(dir, 'README.md'), 'stall e2e\n');
  execFileSync('git', ['add', '-A'], { cwd: dir });
  execFileSync('git', ['-c', 'user.name=stall-e2e', '-c', 'user.email=stall-e2e@example.invalid', 'commit', '-qm', 'init'], { cwd: dir });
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
gitInit(REPO);
{
  const env = cleanEnv();
  const pathKey = pathKeyOf(env);
  env[pathKey] = `${FAKEBIN};${env[pathKey]}`;
  env.SAMBL_DATA_DIR = DATA;
  env.SAMBL_WORKTREE_ROOT = WT_ROOT;
  assertIsolatedDaemonEnv(env);
  env.SAMBL_CLAUDE_BIN = path.join(FAKEBIN, 'claude.exe');
  env.FAKE_AGENT_LOG = AGENT_LOG;
  const out = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { cwd: REPO, env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
}
await waitFor('daemon', async () => (await snap()).cursor !== undefined, 30_000);

let workerScreen = '';
try {
  const settings = (await snap()).settings ?? {};
  const set = await rpc({ kind: 'settings-set', settings: { ...settings, worker_stall_minutes: 1 } });
  if (!set.ok) throw new Error(`settings-set: ${set.out}`);
  const created = await rpc({ kind: 'run-create', name: 'Stall plan', root: REPO });
  if (!created.ok) throw new Error(`run-create: ${created.out}`);
  const run = (await snap()).runs.find((r) => r.title === 'Stall plan');
  const add = sb(['plan', 'add', '--run', run.id, '--kind', 'implementor', '--title', 'Stuck work', '--spec', 'Wait for input.']);
  if (!add.ok) throw new Error(`plan add: ${add.out}`);
  const attempt = await waitFor('worker running', async () => (await snap()).attempts.find((a) => a.run_id === run.id && a.status === 'running' && a.agent_id), 60_000);
  const agent = attempt.agent_id;
  const startedAt = Date.now();
  log(`worker ${agent} on ${attempt.id}; waiting for the first nudge`);

  const nudged = await waitFor('first nudge', async () => nudgesOf(await snap(), attempt.id)[0], 120_000, 1_000);
  const nudgedAfter = Math.round((Date.now() - startedAt) / 1000);
  await waitFor('nudge typed', async () => (await screenOf(agent)).includes(`got: [Sambl message ${nudged.id}]`), 20_000).catch(() => null);
  const afterNudge = await snap();
  record('nudged-once-after-window', nudged.body.startsWith(NUDGE) && nudged.to === agent && nudgedAfter >= 55 && nudgedAfter <= 100 && attemptOf(afterNudge, attempt.id)?.stalled_since,
    `nudge ${nudged.id} to ${nudged.to} ${nudgedAfter}s after the worker started; stalled_since=${attemptOf(afterNudge, attempt.id)?.stalled_since}`);
  record('nudge-submitted', (await screenOf(agent)).includes(`got: [Sambl message ${nudged.id}]`), 'the fake read the nudge from its terminal (submitted, not left in an input box)');

  log('waiting for the attention item');
  const item = await waitFor('worker-stalled item', async () => itemOf(await snap(), attempt.id), 120_000, 1_000);
  const flagged = await snap();
  const notice = flagged.messages.find((m) => m.message_type === 'worker_stalled' && m.attempt_id === attempt.id);
  record('flagged-after-second-window', item.kind === 'worker-stalled' && item.agent_id === agent && (item.screen_lines ?? []).some((line) => line.includes('fake agent ready') || line.includes('got:')),
    `item "${item.label}" with ${item.screen_lines?.length ?? 0} screen lines: ${JSON.stringify(item.screen_lines ?? [])}`);
  record('orchestrator-told', notice?.to === 'orchestrator' && notice.body.includes(agent), `message ${notice?.id} to ${notice?.to}: ${notice?.subject}`);
  record('echo-not-progress', nudgesOf(flagged, attempt.id).length === 1, `${nudgesOf(flagged, attempt.id).length} nudge(s) before the item: the echoed nudge did not reset the window`);

  await sleep(75_000);
  const later = await snap();
  record('no-second-automatic-nudge', nudgesOf(later, attempt.id).length === 1 && itemOf(later, attempt.id), `${nudgesOf(later, attempt.id).length} nudge(s) 75 s after the item`);
  const again = await rpc({ kind: 'attempt-nudge', attempt_id: attempt.id });
  await sleep(3_000);
  workerScreen = await screenOf(agent);
  record('nudge-again', again.ok && nudgesOf(await snap(), attempt.id).length === 2 && count(workerScreen, NUDGE) >= 2 && itemOf(await snap(), attempt.id),
    `attempt-nudge: ${again.out}; the item stays until progress`);

  const beat = await rpc({ kind: 'worker-heartbeat', run_id: run.id, attempt_id: attempt.id, agent_id: agent, heartbeat_at: '' });
  const cleared = await snap();
  record('progress-clears', beat.ok && !attemptOf(cleared, attempt.id)?.stalled_since && !itemOf(cleared, attempt.id), 'a worker heartbeat cleared stalled_since and the item at once');

  log('a worker that keeps printing for 2.5 minutes');
  const words = ['alpha', 'bravo', 'charlie', 'delta', 'echo', 'foxtrot', 'golf', 'hotel', 'india', 'juliett', 'kilo', 'lima', 'mike', 'november', 'oscar', 'papa'];
  const before = nudgesOf(await snap(), attempt.id).length;
  for (const word of words) {
    // The fake prints each line it gets: new output every 10 s.
    await rpc({ kind: 'session-send', agent_id: agent, text: `building module ${word}`, trace_id: 'stall-e2e', raw: false });
    await sleep(10_000);
  }
  const printing = await snap();
  record('printing-not-stalled', nudgesOf(printing, attempt.id).length === before && !attemptOf(printing, attempt.id)?.stalled_since,
    `no nudge while lines were typed in and echoed for ${words.length * 10} s (input and new output both count; the daemon tests cover output alone)`);

  const restart = await rpc({ kind: 'attempt-restart', attempt_id: attempt.id });
  const next = await waitFor('new attempt', async () => (await snap()).attempts.find((a) => a.run_id === run.id && a.number === 2 && a.agent_id), 60_000).catch(() => null);
  const old = attemptOf(await snap(), attempt.id);
  const brief = existsSync(AGENT_LOG) ? readFileSync(AGENT_LOG, 'utf8').split('\n').find((line) => next && line.startsWith(`attempt=${next.id} `)) ?? '' : '';
  record('restart-attempt', restart.ok && old?.status === 'cancelled' && old.exit_reason?.startsWith('restarted on request') && next && brief.includes('was stopped and restarted on request'),
    `old ${attempt.id}: ${old?.status} (${old?.exit_reason}); new ${next?.id} (${next?.status}); brief continues from the kept work: ${brief.includes('was stopped and restarted on request')}`);
} catch (error) {
  record('stall-scenario', false, error instanceof Error ? error.stack ?? error.message : String(error));
} finally {
  writeFileSync(path.join(outDir, 'worker-screen.txt'), workerScreen);
  stopDaemon();
  for (const p of fakeProcesses()) killTree(p.ProcessId);
}
writeFileSync(path.join(outDir, 'e2e-results.json'), `${JSON.stringify({ at: new Date().toISOString(), results }, null, 2)}\n`);
const failed = results.filter((r) => !r.pass);
console.log(`${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
