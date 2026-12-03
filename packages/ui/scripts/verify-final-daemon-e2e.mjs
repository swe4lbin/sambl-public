// Final verification of plan run-77619, daemon side, against isolated daemons with fake agents only
// (never :4499). Run after `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-final-daemon-e2e.mjs
// About 9 minutes (the --temp listings walk all of %TEMP%). It copies the binaries into
// %TEMP%/sambl-final-daemon-e2e, builds the test fake
// (packages/test-fakes/src/fake_agent.rs) as `claude` and as a `--hold` grandchild, and a small
// worker fake `omp` that starts such a grandchild (pid files in <scratch>/gc), then checks on a
// daemon at SAMBL_E2E_PORT (default 4761):
//   1. processes: four workers with grandchildren end by worker done, agent kill, the plan's Stop
//      workers and pane close, and a plain agent pane with one by pane sleep (worker panes refuse
//      it); no grandchild, worker fake, conhost.exe or OpenConsole.exe of theirs is left and
//      the sambld thread count comes back to its baseline;
//   2. barrier: a 3-member parallel group, then a sequential stage that is dispatched only after
//      the last member merged, from a plan-branch commit holding all three members' work;
//   3. kill: killing a worker whose fake started a grandchild kills the grandchild;
//   4. dialogs: a fake Claude showing a dialog gets nothing typed and raises a claude-dialog item
//      (the held message follows once Esc closes it); a fake Claude whose screen the detection
//      does not know gets nothing typed and, after the hold minute, an input-held item;
//   5. crash during worker done: (a) killed after the merge and its intent, (b) killed after the
//      intent only, (c) killed 40/150/400/1200 ms into a real worker-done: after a restart the
//      journal agrees with Git every time and no intent is left;
//   6. janitor: `sambl scratch list/clean [--temp]` and `sambl scratch clean --temp --legacy` dry
//      runs delete nothing;
//   7. supervision: a supervised daemon (SAMBL_E2E_PORT+1) that hangs (SAMBLD_DEBUG_HANG) is killed
//      and restarted with a "stopped answering" item; /health lists background thread heartbeats.
// Output: docs/verification/final-run-77619/daemon-e2e-results.json (VERIFY_OUT=<dir>).
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, openSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import { DatabaseSync } from 'node:sqlite';
import { authFetch, daemonToken } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const repoRoot = path.resolve(root, '../..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/final-run-77619');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4761);
const HANG_PORT = PORT + 1;
if (PORT === 4499 || HANG_PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.join(repoRoot, 'target', 'debug'));
const TEMP = process.env.TEMP ?? process.env.TMP;
const SCRATCH = path.join(TEMP, 'sambl-final-daemon-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const GC = path.join(SCRATCH, 'gc');
const REPO = path.join(SCRATCH, 'repo');
const DLG_ROOT = path.join(SCRATCH, 'dialog-root');
const ODD_ROOT = path.join(SCRATCH, 'odd-root');
const DATA = path.join(SCRATCH, 'data');
const WT_ROOT = path.join(SCRATCH, 'worktrees');
const HANG_REPO = path.join(SCRATCH, 'hang-repo');
const HANG_DATA = path.join(SCRATCH, 'hang-data');
const GIT_ID = ['-c', 'user.name=final-e2e', '-c', 'user.email=final-e2e@example.invalid'];
mkdirSync(outDir, { recursive: true });

const started = Date.now();
const results = [];
const record = (id, pass, detail) => { results.push({ id, pass: !!pass, detail }); console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (line) => console.log(`[${new Date().toISOString().slice(11, 19)}] ${line}`);
const psJson = (script) => {
  const out = execFileSync('powershell', ['-NoProfile', '-Command', `${script} | ConvertTo-Json -Compress`], { encoding: 'utf8' }).trim();
  if (!out) return [];
  const value = JSON.parse(out);
  return Array.isArray(value) ? value : value == null ? [] : [value];
};
const killPid = (pid, tree = false) => { try { execFileSync('taskkill', ['/PID', String(pid), ...(tree ? ['/T'] : []), '/F'], { stdio: 'ignore' }); } catch { /* gone */ } };
const sambldOn = (port) => psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${port}*' } | Select-Object ProcessId,ParentProcessId,CommandLine`);
const ours = () => psJson(`Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -like '${SCRATCH.replaceAll("'", "''")}\\*' } | Select-Object ProcessId,ParentProcessId,Name,CommandLine`);
const alive = (pid) => psJson(`Get-CimInstance Win32_Process -Filter "ProcessId=${Number(pid)}" | Select-Object ProcessId`).filter(Boolean).length > 0;
const threadCount = (pid) => Number(execFileSync('powershell', ['-NoProfile', '-Command', `(Get-Process -Id ${Number(pid)}).Threads.Count`], { encoding: 'utf8' }).trim());
const consoleHosts = (pid) => psJson(`Get-CimInstance Win32_Process -Filter "ParentProcessId=${Number(pid)}" | Where-Object { $_.Name -in 'conhost.exe','OpenConsole.exe' } | Select-Object ProcessId,Name`);
const stopAll = () => { for (const port of [PORT, HANG_PORT]) for (const p of sambldOn(port)) killPid(p.ProcessId, true); for (const p of ours()) killPid(p.ProcessId, true); };
async function waitFor(label, fn, timeout = 30_000, every = 250) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try { last = await fn(); if (last) return last; } catch (error) { last = error; }
    await sleep(every);
  }
  throw new Error(`timed out waiting for ${label}${last instanceof Error ? `: ${last.message}` : ''}`);
}
const soon = (label, fn, timeout, every) => waitFor(label, fn, timeout, every).catch(() => null);
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_') && !key.startsWith('SAMBLD_') && !key.startsWith('CLAUDE_CODE') && key !== 'CLAUDECODE'));
function daemonEnv(data, extra = {}) {
  const env = cleanEnv();
  const pathKey = Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH';
  env[pathKey] = `${FAKEBIN};${env[pathKey]}`;
  Object.assign(env, {
    SAMBL_DATA_DIR: data,
    SAMBL_WORKTREE_ROOT: WT_ROOT,
    SAMBL_CLAUDE_BIN: path.join(FAKEBIN, 'claude.exe'),
    CLAUDE_CONFIG_DIR: path.join(SCRATCH, 'claude-config'),
    SAMBL_FAKE_AGENT_SECS: '3600',
    E2E_GC_DIR: GC,
    E2E_HOLDER: path.join(FAKEBIN, 'holder.exe'),
    ...extra,
  });
  return assertIsolatedDaemonEnv(env);
}
function startDaemon() {
  const out = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { env: daemonEnv(DATA), detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
}
const daemonPid = () => { try { return Number(readFileSync(path.join(DATA, 'journals', 'daemon.lock'), 'utf8').trim()); } catch { return 0; } };
const snap = async () => (await authFetch(DATA)(`${DAEMON}/snapshot?full=1`)).json();
const up = async () => { try { return (await snap()).cursor !== undefined; } catch { return false; } };
function sb(args, timeout = 60_000) {
  try {
    return { ok: true, out: execFileSync(path.join(BIN, 'sambl.exe'), args, { cwd: REPO, env: { ...cleanEnv(), SAMBL_DAEMON_URL: DAEMON, SAMBL_DATA_DIR: DATA }, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout }).trim() };
  } catch (error) {
    return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}${error.code === 'ETIMEDOUT' ? ' (timed out)' : ''}`.trim() };
  }
}
async function rpc(params) {
  const res = await authFetch(DATA)(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', trace_id: 't-final-e2e', params }) });
  const body = await res.json();
  return body.error ? { ok: false, out: JSON.stringify(body.error) } : { ok: true, out: JSON.stringify(body.result) };
}
const git = (cwd, ...args) => execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
const gitOk = (cwd, ...args) => { try { return { ok: true, out: git(cwd, ...args) }; } catch (error) { return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() }; } };
const filesOn = (ref) => git(REPO, 'ls-tree', '-r', '--name-only', ref).split('\n').filter(Boolean);
const isAncestor = (a, b) => gitOk(REPO, 'merge-base', '--is-ancestor', a, b).ok;
const same = (a, b) => path.resolve(a).toLowerCase() === path.resolve(b).toLowerCase();

const SETTINGS = { granularity: 'balanced', worker_assignment: 'fresh', start_policy: 'auto', worktree_policy: 'isolated', keep_completed_workers: false, agent_cli: 'omp' };
async function createPlan(title, rootDir = REPO) {
  const made = sb(['plan', 'create', '--title', title, '--root', rootDir]);
  const id = made.out.split(/\s+/)[0];
  if (!made.ok || !id.startsWith('run-')) throw new Error(`plan create ${title}: ${made.out}`);
  const set = await rpc({ kind: 'run-set-settings', run_id: id, settings: SETTINGS });
  if (!set.ok) throw new Error(`settings ${title}: ${set.out}`);
  return id;
}
async function addStage(run, title, group = null) {
  const added = await rpc({ kind: 'plan-add-stage', run_id: run, stage_kind: 'implementor', title, spec: `Do ${title}.`, after: null, as_proposed: false, parallel_group: group, repos: [] });
  if (!added.ok) throw new Error(`plan add ${title}: ${added.out}`);
}
const stageOf = (s, run, title) => s.stages.find((x) => x.title === title && (x.run_id === undefined || x.run_id === run));
const attemptsOf = (s, run, title) => { const id = stageOf(s, run, title)?.id; return s.attempts.filter((a) => a.run_id === run && a.stage_id === id).sort((a, b) => a.number - b.number); };
const liveAttempt = async (run, title) => attemptsOf(await snap(), run, title).find((a) => a.status === 'running' && a.agent_id && a.worktree);
const commitIn = (tree, file, body, message) => { writeFileSync(path.join(tree, file), body); git(tree, 'add', '-A'); git(tree, ...GIT_ID, 'commit', '-q', '-m', message); return git(tree, 'rev-parse', 'HEAD'); };
const workerDone = (run, attempt, summary) => rpc({ kind: 'worker-done', run_id: run, attempt_id: attempt.id, agent_id: attempt.agent_id, outcome: 'succeeded', summary });
/** The newest worker fake in `cwd` and the grandchild it started (written by FAKE_WORKER).
 *  Newest: recycled checkouts reuse a folder, so earlier fakes may have run there too. */
function workerProcs(cwd) {
  let best = null;
  for (const file of existsSync(GC) ? readdirSync(GC) : []) {
    if (!file.endsWith('.cwd')) continue;
    const dir = readFileSync(path.join(GC, file), 'utf8').trim();
    if (!same(dir, cwd)) continue;
    const at = statSync(path.join(GC, file)).mtimeMs;
    const pid = Number(file.slice(0, -4));
    const grandchild = Number(readFileSync(path.join(GC, `${pid}.pid`), 'utf8').trim());
    if (!best || at > best.at) best = { pid, grandchild, at };
  }
  return best;
}
const goneWithin = (pid, ms) => soon(`pid ${pid} gone`, () => !alive(pid), ms, 250).then((v) => v !== null);
const tail = (agent) => { const t = sb(['session', 'tail', '--agent', agent, '--bytes', '8000']); try { return JSON.parse(t.out).tail ?? ''; } catch { return t.out; } };
const attention = async (kind) => (await snap()).attention.filter((item) => !kind || item.kind === kind);
const journalFile = () => { const dir = path.join(DATA, 'journals'); const db = readdirSync(dir).find((f) => f.endsWith('.db')); return db ? path.join(dir, db) : null; };
const pendingKeys = () => { const db = new DatabaseSync(journalFile(), { readOnly: true }); try { return db.prepare("SELECT key FROM journal_meta WHERE key LIKE 'pending-%'").all().map((r) => r.key); } finally { db.close(); } };
const writeMeta = (key, value) => { const db = new DatabaseSync(journalFile()); try { db.prepare('INSERT INTO journal_meta (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value').run(key, value); } finally { db.close(); } };
/** Kill only the daemon's pid, as a crash ends it, and wait until it is gone. */
async function crashDaemon() {
  const pid = daemonPid();
  killPid(pid);
  await waitFor('daemon gone', () => !alive(pid), 15_000);
  return pid;
}
async function restartDaemon() {
  startDaemon();
  await waitFor('daemon back', up, 60_000);
}

// The worker `omp`: starts the test fake as a `--hold` grandchild (pid in gc/<own pid>.pid, own
// working folder in gc/<own pid>.cwd), then draws an input box and echoes typed lines. It carries
// the test-fake marker like the real fake does.
const FAKE_WORKER = `use std::io::{BufRead, Write};
static FAKE_AGENT_MARKER: [u8; 30] = *b"sambl-test-fake-agent-marker:1";
const RULE: &str = "\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}";
fn main() {
    std::hint::black_box(&FAKE_AGENT_MARKER);
    let dir = std::env::var("E2E_GC_DIR").expect("E2E_GC_DIR");
    let holder = std::env::var("E2E_HOLDER").expect("E2E_HOLDER");
    let me = std::process::id();
    let pid_file = format!("{dir}\\\\{me}.pid");
    let _ = std::fs::create_dir_all(&dir);
    std::process::Command::new(holder)
        .args(["--hold", &pid_file])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("start the grandchild");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::fs::read_to_string(&pid_file).map_or(true, |p| p.is_empty()) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let cwd = std::env::current_dir().map(|d| d.display().to_string()).unwrap_or_default();
    let _ = std::fs::write(format!("{dir}\\\\{me}.cwd"), cwd);
    let gc = std::fs::read_to_string(&pid_file).unwrap_or_default();
    let mut out = std::io::stdout();
    let _ = write!(out, "fake worker pid={me} grandchild={gc}\\r\\n\\r\\n{RULE}\\r\\n\\u{276F} \\r\\n{RULE}");
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let _ = write!(out, "got: {}\\r\\n\\r\\n{RULE}\\r\\n\\u{276F} \\r\\n{RULE}", line.trim());
        let _ = out.flush();
    }
    loop { std::thread::park(); }
}
`;

// ---------------------------------------------------------------- setup
log(`scratch ${SCRATCH}, daemon ${DAEMON} (hang check on :${HANG_PORT}), binaries from ${BIN_SRC}`);
stopAll();
await sleep(500);
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, GC, REPO, DLG_ROOT, ODD_ROOT, WT_ROOT, HANG_REPO, path.join(SCRATCH, 'claude-config')]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
const FAKE_SRC = path.join(repoRoot, 'packages', 'test-fakes', 'src', 'fake_agent.rs');
execFileSync('rustc', ['--edition', '2021', '--crate-type', 'bin', '--crate-name', 'sambl_fake_agent', '-C', 'opt-level=1', '-C', 'debuginfo=0', '-o', path.join(FAKEBIN, 'claude.exe'), FAKE_SRC], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'claude.exe'), path.join(FAKEBIN, 'holder.exe'));
writeFileSync(path.join(SCRATCH, 'fake-worker.rs'), FAKE_WORKER);
execFileSync('rustc', ['--edition', '2021', '-O', path.join(SCRATCH, 'fake-worker.rs'), '-o', path.join(FAKEBIN, 'omp.exe')], { stdio: 'inherit' });
for (const [dir, name] of [[REPO, 'final e2e'], [HANG_REPO, 'hang e2e']]) {
  git(dir, 'init', '-q', '-b', 'main');
  git(dir, 'config', 'core.autocrlf', 'false');
  writeFileSync(path.join(dir, 'README.md'), `# ${name}\n`);
  git(dir, 'add', '-A');
  git(dir, ...GIT_ID, 'commit', '-q', '-m', 'init');
}
// The fake Claude opens its dialog / draws an unknown input box when its folder holds these.
writeFileSync(path.join(DLG_ROOT, 'sambl-fake-dialog.txt'), '');
writeFileSync(path.join(ODD_ROOT, 'sambl-fake-odd-box.txt'), '');

startDaemon();
await waitFor('daemon', up, 60_000);

try {
  // ------------------------------------------------------------ 1. processes
  log('1. processes');
  {
    const pid = daemonPid();
    await sleep(3_000);
    const baseThreads = threadCount(pid);
    const baseHosts = consoleHosts(pid).length;
    const run = await createPlan('Processes');
    sb(['plan', 'pause', '--run', run]);
    for (const t of ['P1 done', 'P2 kill', 'P3 stop', 'P4 close']) await addStage(run, t, 'procs');
    sb(['plan', 'resume', '--run', run]);
    const attempts = await waitFor('four workers', async () => { const xs = await Promise.all(['P1 done', 'P2 kill', 'P3 stop', 'P4 close'].map((t) => liveAttempt(run, t))); return xs.every(Boolean) && xs; }, 90_000);
    // Worker panes refuse pane sleep (the plan's Stop workers stops them): sleep a plain agent pane
    // running the same fake in the plan's root instead.
    const spawned = await rpc({ kind: 'agent-spawn', run_id: run, pane_id: 'pane-sleeper', profile: { name: 'omp', binary: 'omp', args: [], profile: '' } });
    if (!spawned.ok) throw new Error(`agent-spawn: ${spawned.out}`);
    const procs = await waitFor('five grandchildren', () => { const ps = [...attempts.map((a) => workerProcs(a.worktree.path)), workerProcs(REPO)]; return ps.every(Boolean) && ps; }, 30_000);
    const peakThreads = threadCount(pid);
    const peakHosts = consoleHosts(pid);
    log(`workers ${procs.map((p) => `${p.pid}->${p.grandchild}`).join(', ')}; threads ${baseThreads} -> ${peakThreads}; console hosts ${baseHosts} -> ${peakHosts.length}`);
    sb(['plan', 'pause', '--run', run]);
    const [p1, p2, p3, p4] = attempts;
    commitIn(p1.worktree.path, 'p1.txt', 'p1\n', 'P1');
    const done = await workerDone(run, p1, 'P1 done');
    const kill = await rpc({ kind: 'agent-kill', agent_id: p2.agent_id });
    const closed = await rpc({ kind: 'pane-close', pane_id: `pane-${p4.id}` });
    const stopped = sb(['plan', 'pause', '--run', run, '--stop-workers']);
    const refusedSleep = sb(['pane', 'sleep', '--pane', `pane-${p3.id}`]);
    const slept = sb(['pane', 'sleep', '--pane', 'pane-sleeper']);
    log(`pane sleep on a worker pane: ${refusedSleep.ok ? 'accepted' : refusedSleep.out}`);
    const ways = [['worker done', done.ok, done.out], ['agent-kill', kill.ok, kill.out], ['stop workers', stopped.ok, stopped.out], ['pane-close', closed.ok, closed.out], ['pane sleep', slept.ok, slept.out]];
    const allGone = [];
    for (let i = 0; i < 5; i += 1) {
      const p = procs[i];
      const fakeGone = await goneWithin(p.pid, 15_000);
      const gcGone = await goneWithin(p.grandchild, 15_000);
      allGone.push(fakeGone && gcGone);
      record(`processes-${ways[i][0].replace(' ', '-')}`, ways[i][1] && fakeGone && gcGone, `${ways[i][0]} (${ways[i][1] ? 'ok' : ways[i][2]}): worker fake ${p.pid} ${fakeGone ? 'gone' : 'ALIVE'}, grandchild ${p.grandchild} ${gcGone ? 'gone' : 'ALIVE'}`);
    }
    const leftovers = await soon('no fakes left', () => ours().filter((p) => p.Name !== 'sambld.exe' && p.Name !== 'sambl.exe').length === 0 || null, 15_000) ? [] : ours().filter((p) => p.Name !== 'sambld.exe' && p.Name !== 'sambl.exe');
    const hostsBack = await soon('console hosts back', () => consoleHosts(pid).length <= baseHosts, 20_000);
    const hostsNow = consoleHosts(pid);
    const leftHosts = hostsNow.length - baseHosts;
    // HTTP connection threads come and go with this script's own keep-alive requests: allow two.
    const threadsBack = await soon('threads back', () => threadCount(pid) <= baseThreads + 2, 30_000, 500);
    const threadsNow = threadCount(pid);
    record('processes-no-leftovers', leftovers.length === 0 && hostsBack, `processes under the scratch folder left: ${leftovers.map((p) => `${p.Name} ${p.ProcessId}`).join(', ') || 'none'}; conhost/OpenConsole children of sambld ${pid}: baseline ${baseHosts}, with 4 workers + 1 pane ${peakHosts.length} (${peakHosts.map((h) => h.Name).join(', ')}), after ${hostsNow.length} (${leftHosts > 0 ? `${leftHosts} left` : 'none left'})`);
    record('processes-threads-baseline', !!threadsBack, `sambld threads: baseline ${baseThreads}, with 4 workers + 1 pane ${peakThreads}, after ${threadsNow}`);
    const s = await snap();
    log(`P stages: ${['P1 done', 'P2 kill', 'P3 stop', 'P4 close'].map((t) => `${t}=${stageOf(s, run, t)?.status}`).join(', ')}`);
    sb(['plan', 'archive', '--run', run]);
  }

  // ------------------------------------------------------------ 2. barrier
  log('2. parallel group barrier');
  let lastWorker = null;
  let barrierRun = null;
  {
    const run = await createPlan('Barrier');
    barrierRun = run;
    sb(['plan', 'pause', '--run', run]);
    for (const t of ['G1', 'G2', 'G3']) await addStage(run, t, 'grp');
    await addStage(run, 'S4 after the group');
    sb(['plan', 'resume', '--run', run]);
    const members = await waitFor('three members running', async () => { const xs = await Promise.all(['G1', 'G2', 'G3'].map((t) => liveAttempt(run, t))); return xs.every(Boolean) && xs; }, 90_000);
    const planBranch = (await snap()).runs.find((r) => r.id === run).branches[0].plan_branch;
    let s = await snap();
    record('barrier-members-run-together', members.length === 3 && attemptsOf(s, run, 'S4 after the group').length === 0,
      `G1..G3 running at once (${members.map((a) => a.id).join(', ')}); S4 ${stageOf(s, run, 'S4 after the group').status} with no attempt`);
    const tips = [];
    for (const [i, a] of members.entries()) {
      const title = `G${i + 1}`;
      tips.push(commitIn(a.worktree.path, `g${i + 1}.txt`, `${title}\n`, title));
      const done = await workerDone(run, a, `${title} done`);
      await waitFor(`${title} done`, async () => stageOf(await snap(), run, title)?.status === 'done', 30_000);
      const merged = isAncestor(tips[i], planBranch);
      if (i < 2) {
        // Nothing may dispatch S4 while a member is still out: watch for 4 s (pump runs every 250 ms-5 s).
        let early = null;
        const end = Date.now() + 4_000;
        while (Date.now() < end && !early) { early = attemptsOf(await snap(), run, 'S4 after the group')[0] ?? null; await sleep(250); }
        s = await snap();
        record(`barrier-holds-after-${title}`, done.ok && merged && !early && stageOf(s, run, 'S4 after the group').status === 'queued',
          `${title} worker done ${done.ok ? 'ok' : done.out}, merged into ${planBranch}: ${merged}; 4 s later S4 is ${stageOf(s, run, 'S4 after the group').status}${early ? ` with attempt ${early.id} (EARLY)` : ', no attempt'}`);
      } else {
        const s4 = await waitFor('S4 dispatched', () => liveAttempt(run, 'S4 after the group'), 60_000).catch(() => null);
        s = await snap();
        const g3 = attemptsOf(s, run, 'G3')[0];
        const files = s4 ? filesOn(s4.worktree.forked_from ?? 'HEAD') : [];
        const s4Files = s4 ? readdirSync(s4.worktree.path) : [];
        const fork = s4?.worktree.forked_from;
        record('barrier-releases-after-last-merge', done.ok && merged && !!s4 && ['g1.txt', 'g2.txt', 'g3.txt'].every((f) => files.includes(f) && s4Files.includes(f)) && tips.every((t) => isAncestor(t, fork)) && Number(s4.started_at ?? 0) >= Number(g3.finished_at ?? 0),
          `G3 worker done, merged: ${merged}; S4 attempt ${s4?.id} started at ${s4?.started_at} (G3 finished ${g3?.finished_at}), forked from ${fork?.slice(0, 8)} holding ${files.filter((f) => f.startsWith('g')).join(', ')}; its checkout has ${s4Files.filter((f) => f.startsWith('g')).join(', ')}`);
        lastWorker = s4;
      }
    }
  }

  // ------------------------------------------------------------ 3. kill a worker with a grandchild
  log('3. kill a worker whose fake started a grandchild');
  if (lastWorker) {
    sb(['plan', 'pause', '--run', barrierRun]);
    const p = await waitFor('S4 grandchild', () => { const w = workerProcs(lastWorker.worktree.path); return w && alive(w.pid) && w; }, 20_000);
    const before = alive(p.grandchild);
    const kill = await rpc({ kind: 'agent-kill', agent_id: lastWorker.agent_id });
    const t0 = Date.now();
    const gcGone = await goneWithin(p.grandchild, 10_000);
    const ms = Date.now() - t0;
    const fakeGone = !alive(p.pid);
    record('kill-takes-grandchild', kill.ok && before && gcGone && fakeGone, `agent-kill ${lastWorker.agent_id} (${kill.ok ? 'ok' : kill.out}): worker fake ${p.pid} ${fakeGone ? 'gone' : 'ALIVE'}, grandchild ${p.grandchild} (alive before: ${before}) ${gcGone ? `gone within ${ms} ms` : 'ALIVE after 10 s'}`);
    sb(['plan', 'archive', '--run', barrierRun]);
  } else {
    record('kill-takes-grandchild', false, 'no S4 worker to kill (barrier check failed)');
  }

  // ------------------------------------------------------------ 4. dialogs
  log('4. dialogs');
  {
    const dlgRun = await createPlan('Dialog', DLG_ROOT);
    const oddRun = await createPlan('Odd box', ODD_ROOT);
    const claude = { name: 'claude', binary: 'claude', args: [], profile: '' };
    const sp1 = await rpc({ kind: 'agent-spawn', run_id: dlgRun, pane_id: 'pane-dialog', profile: claude });
    const sp2 = await rpc({ kind: 'agent-spawn', run_id: oddRun, pane_id: 'pane-odd', profile: claude });
    if (!sp1.ok || !sp2.ok) throw new Error(`agent-spawn: ${sp1.out} ${sp2.out}`);
    const agentOf = async (pane) => (await snap()).agents.find((a) => a.pane_id === pane && !a.exited_at)?.id;
    const dlgAgent = await waitFor('dialog agent', () => agentOf('pane-dialog'));
    const oddAgent = await waitFor('odd agent', () => agentOf('pane-odd'));
    const item = await waitFor('claude-dialog item', async () => (await attention('claude-dialog')).find((a) => a.agent_id === dlgAgent), 30_000).catch(() => null);
    await waitFor('odd box drawn', () => tail(oddAgent).includes('Sambl does not know'), 20_000).catch(() => null);
    sb(['message', 'send', '--run', dlgRun, '--from', 'tester', '--to', dlgAgent, '--body', 'held while the dialog is up']);
    sb(['message', 'send', '--run', oddRun, '--from', 'tester', '--to', oddAgent, '--body', 'held for the unknown box']);
    await sleep(3_000);
    const keysFile = path.join(DLG_ROOT, 'sambl-fake-dialog-keys.txt');
    const msg = async (run) => (await snap()).messages.find((m) => m.run_id === run && m.from === 'tester');
    const held = await msg(dlgRun);
    const dlgTail = tail(dlgAgent);
    record('dialog-nothing-typed', !!item && !existsSync(keysFile) && held && !held.delivered_at && !/got: |\[Sambl message/.test(dlgTail),
      `claude-dialog item ${item?.id}: "${item?.label}", screen ${JSON.stringify(item?.screen_lines ?? [])}; message ${held?.id} queued_for ${held?.queued_for}, delivered_at ${held?.delivered_at ?? 'none'} after 3 s; dialog keys file: ${existsSync(keysFile) ? JSON.stringify(readFileSync(keysFile, 'utf8')) : 'none'}`);
    sb(['session', 'send', '--agent', dlgAgent, '--text', '\u001b', '--raw']);
    const delivered = await waitFor('held message typed', async () => (await msg(dlgRun))?.delivered_at, 30_000).catch(() => null);
    const cleared = await soon('dialog item cleared', async () => !(await attention('claude-dialog')).some((a) => a.agent_id === dlgAgent), 15_000);
    await sleep(1_000);
    const after = tail(dlgAgent);
    const keys = existsSync(keysFile) ? readFileSync(keysFile, 'utf8') : '';
    record('dialog-closes-then-delivers', !!delivered && !!cleared && keys === 'esc\n' && after.includes('dialog cancelled') && !after.includes('dialog chose') && (after.match(/held while the dialog is up/g) ?? []).length >= 1,
      `after the user's Esc: dialog keys ${JSON.stringify(keys)}, item cleared: ${!!cleared}, message delivered_at ${delivered}; screen shows "dialog cancelled": ${after.includes('dialog cancelled')}, "dialog chose": ${after.includes('dialog chose')}`);
    // The unknown input box: nothing typed, an input-held item after the hold minute.
    const oddItem = await waitFor('input-held item', async () => (await attention('input-held')).find((a) => a.agent_id === oddAgent), 100_000, 1_000).catch(() => null);
    const oddMsg = await msg(oddRun);
    const oddTail = tail(oddAgent);
    record('unknown-box-nothing-typed', !!oddItem && oddItem.type_anyway && oddMsg && !oddMsg.delivered_at && !/got: |\[Sambl message/.test(oddTail),
      `input-held item ${oddItem?.id} (type_anyway ${oddItem?.type_anyway}): "${oddItem?.label}"; message delivered_at ${oddMsg?.delivered_at ?? 'none'}; screen has typed text: ${/got: |\[Sambl message/.test(oddTail)}`);
    for (const pane of ['pane-dialog', 'pane-odd']) await rpc({ kind: 'pane-close', pane_id: pane });
    sb(['plan', 'archive', '--run', dlgRun]);
    sb(['plan', 'archive', '--run', oddRun]);
  }

  // ------------------------------------------------------------ 5. crash during worker done
  log('5. crash during worker done');
  {
    const run = await createPlan('Crash');
    sb(['plan', 'pause', '--run', run]);
    for (const t of ['C1', 'C2', 'C3']) await addStage(run, t);
    sb(['plan', 'resume', '--run', run]);
    const planOf = async () => (await snap()).runs.find((r) => r.id === run).branches[0];
    // (a) the merge and its intent happened, the journal record did not.
    const c1 = await waitFor('C1 running', () => liveAttempt(run, 'C1'), 60_000);
    const { plan_branch: planBranch, worktree: planTree } = await planOf();
    const tip1 = commitIn(c1.worktree.path, 'c1.txt', 'c1\n', 'C1');
    const p1 = workerProcs(c1.worktree.path);
    const crashed = await crashDaemon();
    const agentDiedA = p1 ? !alive(p1.pid) : null;
    git(planTree, ...GIT_ID, 'merge', '--no-ff', '-m', `merge ${c1.worktree.branch}`, c1.worktree.branch);
    writeMeta(`pending-done:${c1.id}`, JSON.stringify({ run_id: run, outcome: 'succeeded', summary: 'C1 crashed after its merge', tips: [{ repo: planTree, tip: tip1, target: planBranch }] }));
    await restartDaemon();
    let s = await snap();
    let a1 = s.attempts.find((a) => a.id === c1.id);
    const doneMsg = s.messages.find((m) => m.message_type === 'worker_done' && m.attempt_id === c1.id);
    record('crash-after-merge-recorded', a1.status === 'succeeded' && a1.exit_reason === 'C1 crashed after its merge' && stageOf(s, run, 'C1').status === 'done' && attemptsOf(s, run, 'C1').length === 1 && doneMsg?.body === 'C1 crashed after its merge' && pendingKeys().length === 0 && !s.attention.some((i) => i.id === 'restart-recovery'),
      `killed daemon ${crashed} (worker fake died with it: ${agentDiedA}); merged ${c1.worktree.branch} into ${planBranch} by hand and left pending-done:${c1.id}; after restart: attempt ${a1.status} ("${a1.exit_reason}"), stage C1 ${stageOf(s, run, 'C1').status}, ${attemptsOf(s, run, 'C1').length} attempt(s), worker_done message "${doneMsg?.body}", pending keys ${JSON.stringify(pendingKeys())}, recovery item: ${s.attention.some((i) => i.id === 'restart-recovery')}`);
    // (b) only the intent was written: the merge never happened.
    const c2 = await waitFor('C2 running', () => liveAttempt(run, 'C2'), 60_000);
    const tip2 = commitIn(c2.worktree.path, 'c2.txt', 'c2\n', 'C2');
    await crashDaemon();
    writeMeta(`pending-done:${c2.id}`, JSON.stringify({ run_id: run, outcome: 'succeeded', summary: 'C2 never merged', tips: [{ repo: planTree, tip: tip2, target: planBranch }] }));
    await restartDaemon();
    s = await snap();
    const a2 = s.attempts.find((a) => a.id === c2.id);
    const c2Now = await waitFor('C2 running again', () => liveAttempt(run, 'C2'), 60_000).catch(() => null);
    s = await snap();
    record('crash-before-merge-recovers', a2.status !== 'succeeded' && !isAncestor(tip2, planBranch) && stageOf(s, run, 'C2').status !== 'done' && pendingKeys().length === 0 && !!c2Now,
      `pending-done:${c2.id} without a merge; after restart: attempt ${a2.status} ("${a2.exit_reason ?? ''}"), stage C2 ${stageOf(s, run, 'C2').status}, C2 tip on ${planBranch}: ${isAncestor(tip2, planBranch)}, running again as ${c2Now?.id} (agent ${c2Now?.agent_id}), pending keys ${JSON.stringify(pendingKeys())}`);
    // (c) a real worker done raced by a kill, after several delays (C2, then C3 once C2 is done).
    const liveTitle = async () => ((await liveAttempt(run, 'C2')) ? 'C2' : (await liveAttempt(run, 'C3')) ? 'C3' : null);
    for (const [n, delay] of (process.env.SAMBL_E2E_RACE_MS ?? '40,150,400,1200').split(',').map(Number).entries()) {
      const title = await waitFor('C2 or C3 worker', liveTitle, 60_000).catch(() => null);
      if (!title) { record(`crash-racing-done-${delay}ms`, false, 'no live C2/C3 worker to race'); break; }
      const worker = await liveAttempt(run, title);
      const tip = commitIn(worker.worktree.path, `race-${n}.txt`, `race ${n}\n`, `${title} race ${n}`);
      const pid = daemonPid();
      const racing = workerDone(run, worker, `${title} done (raced ${delay} ms)`).catch((error) => ({ ok: false, out: error.message }));
      await sleep(delay);
      killPid(pid);
      const raced = await racing;
      await waitFor('daemon gone', () => !alive(pid), 15_000);
      await restartDaemon();
      s = await snap();
      const a = s.attempts.find((x) => x.id === worker.id);
      const merged = isAncestor(tip, planBranch);
      const stage = stageOf(s, run, title).status;
      const consistent = (a.status === 'succeeded') === merged && (stage === 'done') === merged;
      record(`crash-racing-done-${delay}ms`, consistent && pendingKeys().length === 0,
        `${title}: worker-done ${raced.ok ? 'answered ok' : `got no answer (${raced.out.slice(0, 60)})`}, daemon killed ${delay} ms after sending it; after restart: attempt ${worker.id} ${a.status} ("${a.exit_reason ?? ''}"), tip merged into the plan branch: ${merged}, stage ${stage}, pending keys ${JSON.stringify(pendingKeys())}`);
    }
    sb(['plan', 'pause', '--run', run, '--stop-workers']);
    sb(['plan', 'archive', '--run', run]);
  }

  // ------------------------------------------------------------ 6. janitor dry runs
  log('6. janitor dry runs');
  {
    const runs = [
      ['scratch-list-temp', ['scratch', 'list', '--temp']],
      ['scratch-clean', ['scratch', 'clean']],
      ['scratch-clean-temp', ['scratch', 'clean', '--temp']],
      ['scratch-clean-temp-legacy', ['scratch', 'clean', '--temp', '--legacy']],
    ];
    for (const [id, args] of runs) {
      const t0 = Date.now();
      const out = sb(args, 300_000);
      const ms = Date.now() - t0;
      writeFileSync(path.join(SCRATCH, `${id}.txt`), out.out);
      // Every folder outside this script's scratch that the dry run names must still be there
      // afterwards. Inside it, the isolated daemon's own janitor removes archived plans' pane
      // scratch while the (slow) listing runs: reported, not a dry-run removal.
      const paths = [...new Set((out.out.match(/[A-Za-z]:\\[^\s"'|,()]+/g) ?? []).map((p) => p.replace(/[.:;]+$/, '')))].filter((p) => !p.endsWith('.log') && !p.includes('*'));
      const outsideScratch = paths.filter((p) => !p.toLowerCase().startsWith(SCRATCH.toLowerCase()));
      const vanished = outsideScratch.filter((p) => !existsSync(p));
      const ownJanitor = paths.filter((p) => !outsideScratch.includes(p) && !existsSync(p));
      const lines = out.out.split('\n');
      record(`janitor-${id}`, out.ok && vanished.length === 0,
        `sambl ${args.join(' ')} (${ms} ms, exit ${out.ok ? 0 : 'non-zero'}): ${lines.length} lines; first: ${lines.slice(0, 4).join(' | ')}; last: ${lines.slice(-3).join(' | ')}; ${outsideScratch.length} paths outside the e2e scratch named, missing right after: ${vanished.length ? vanished.slice(0, 5).join(', ') : 'none'}; the isolated daemon's own janitor meanwhile removed ${ownJanitor.length} pane scratch folder(s) of archived plans`);
    }
  }
} catch (error) {
  record('run', false, error instanceof Error ? error.stack ?? error.message : String(error));
}
for (const p of sambldOn(PORT)) killPid(p.ProcessId, true);

// ------------------------------------------------------------ 7. supervision: a hung daemon
log('7. hung daemon under the supervisor');
try {
  const marker = path.join(SCRATCH, 'hang-once');
  writeFileSync(marker, '');
  const hangLog = path.join(SCRATCH, 'hang-supervisor.log');
  const out = openSync(hangLog, 'a');
  const env = daemonEnv(HANG_DATA, { SAMBLD_DEBUG_HANG: marker, SAMBLD_SUPERVISE_PROBE_MS: '200,500,3,10000', SAMBLD_SUPERVISE_BACKOFF_MS: '50' });
  const sup = spawn(path.join(BIN, 'sambld.exe'), ['supervise', '--project', HANG_REPO, '--port', String(HANG_PORT)], { env, detached: true, stdio: ['ignore', out, out], windowsHide: true });
  sup.unref();
  const URL_H = `http://127.0.0.1:${HANG_PORT}`;
  const snapH = async () => (await authFetch(HANG_DATA)(`${URL_H}/snapshot`)).json();
  const served = await waitFor('restarted daemon serving', async () => !existsSync(marker) && (await snapH()).cursor !== undefined && (await snapH()), 90_000, 500);
  const text = readFileSync(hangLog, 'utf8');
  const hung = /SAMBLD_DEBUG_HANG: hanging/.test(text);
  const missLine = text.split('\n').find((l) => l.includes('gave no answer to 3 health checks in a row')) ?? '';
  const restartLine = text.split('\n').find((l) => l.includes(' hung (no answer to health checks') && l.includes('restarting in')) ?? '';
  const item = served.attention.find((a) => a.kind === 'daemon-restarted');
  record('hung-daemon-restarted', hung && missLine && restartLine && item?.label?.startsWith('The daemon stopped answering') && sup.exitCode === null,
    `log: "${missLine.trim()}" / "${restartLine.trim()}"; daemon-restarted item: "${item?.label}"; supervisor pid ${sup.pid} still running: ${sup.exitCode === null}`);
  const health = await (await fetch(`${URL_H}/health`)).json();
  const threads = (health.threads ?? []).map((t) => `${t.name}: beat ${t.beat_ms_ago} ms ago, ${t.panics ?? t.panicked ?? 0} panics`);
  record('health-thread-heartbeats', health.service === 'sambld' && (health.threads ?? []).length >= 2 && (health.threads ?? []).every((t) => typeof t.beat_ms_ago === 'number') && Array.isArray(health.stalled) && health.stalled.length === 0,
    `GET /health -> pid ${health.pid}, threads [${threads.join('; ')}], stalled ${JSON.stringify(health.stalled)}`);
  await fetch(`${URL_H}/shutdown`, { method: 'POST', headers: { authorization: `Bearer ${daemonToken(HANG_DATA)}` } }).catch(() => null);
  const exited = await soon('supervisor exits', () => !alive(sup.pid), 30_000, 500);
  record('hung-supervisor-clean-stop', !!exited, `POST /shutdown: supervisor ${sup.pid} ${exited ? 'exited' : 'still running'}`);
} catch (error) {
  record('hang', false, error instanceof Error ? error.stack ?? error.message : String(error));
}

stopAll();
await sleep(1_000);
const leftProcs = ours();
// Worktrees the daemons made outside the scratch folder (there should be none: SAMBL_WORKTREE_ROOT is inside it).
const outside = [];
const repoKey = REPO.toLowerCase().replaceAll('\\', '/');
for (const base of [path.join(TEMP, 'sambl-worktrees'), path.join(TEMP, 'sambl-plans'), path.join(process.env.LOCALAPPDATA ?? TEMP, 'Sambl', 'worktrees')]) {
  const walk = (dir, depth) => {
    let entries = [];
    try { entries = readdirSync(dir, { withFileTypes: true }); } catch { return; }
    for (const e of entries) {
      if (!e.isDirectory()) continue;
      const full = path.join(dir, e.name);
      try { if (readFileSync(path.join(full, '.git'), 'utf8').toLowerCase().replaceAll('\\', '/').includes(repoKey)) { outside.push(full); continue; } } catch { /* not a checkout */ }
      if (depth > 0) walk(full, depth - 1);
    }
  };
  walk(base, 2);
}
record('cleanup', leftProcs.length === 0 && outside.length === 0, `processes left under the scratch folder: ${leftProcs.map((p) => `${p.Name} ${p.ProcessId}`).join(', ') || 'none'}; checkouts of the scratch repo outside it: ${outside.join(', ') || 'none'}`);
const daemonLogTail = existsSync(path.join(SCRATCH, 'daemon.log')) ? readFileSync(path.join(SCRATCH, 'daemon.log'), 'utf8') : '';
const resets = (daemonLogTail.match(/1005[34]|10060/g) ?? []).length;
writeFileSync(path.join(outDir, 'daemon-e2e-results.json'), `${JSON.stringify({ at: new Date().toISOString(), port: PORT, seconds: Math.round((Date.now() - started) / 1000), socket_errors_in_daemon_log: resets, results }, null, 2)}\n`);
if (!process.env.SAMBL_E2E_KEEP) rmSync(SCRATCH, { recursive: true, force: true });
const failed = results.filter((r) => !r.pass);
console.log(`${results.length - failed.length}/${results.length} passed in ${Math.round((Date.now() - started) / 1000)} s`);
process.exit(failed.length ? 1 : 0);
