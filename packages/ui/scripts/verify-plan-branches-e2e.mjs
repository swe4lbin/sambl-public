// End-to-end check of plan branches and landing against a real, isolated daemon with fake agents.
// Run after `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-plan-branches-e2e.mjs
// It copies the binaries into a scratch folder (%TEMP%/sambl-plan-branches-e2e), makes a scratch Git
// repo on `main`, starts its own daemon on SAMBL_E2E_PORT (default 4640, never 4499) with a tiny fake
// agent (built with rustc) standing in for `claude`, and drives two plans with isolated workers in one
// workspace. The user's checkout holds uncommitted edits throughout. Workers are finished by hand:
// commit in the worker's worktree, then `worker-done`. Checks: both workers run at once; neither
// plan's work reaches the other's branch or the user's checkout before landing; the user's edits
// don't block `worker done`; plan A lands, plan B's landing conflicts (attention item, nothing
// touched), a resolution stage merges the base and B lands; worker and plan worktrees are removed
// when workers exit, and leftovers are removed or reported after a daemon restart.
// Output: docs/verification/plan-branches/e2e-results.json (VERIFY_OUT=<dir> writes elsewhere).
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, openSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/plan-branches');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4640);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const TEMP = process.env.TEMP ?? process.env.TMP;
const SCRATCH = path.join(TEMP, 'sambl-plan-branches-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const REPO = path.join(SCRATCH, 'repo');
const DATA = path.join(SCRATCH, 'data');
const GIT_ID = ['-c', 'user.name=plan-e2e', '-c', 'user.email=plan-e2e@example.invalid'];
mkdirSync(outDir, { recursive: true });

const results = [];
const record = (id, pass, detail) => {
  results.push({ id, pass: !!pass, detail });
  console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (line) => console.log(`[${new Date().toISOString().slice(11, 19)}] ${line}`);

// ---------------------------------------------------------------- processes
const psJson = (script) => {
  const out = execFileSync('powershell', ['-NoProfile', '-Command', `${script} | ConvertTo-Json -Compress`], { encoding: 'utf8' }).trim();
  if (!out) return [];
  const value = JSON.parse(out);
  return Array.isArray(value) ? value : [value];
};
const daemonPids = () => psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${PORT}*' } | Select-Object ProcessId`).map((p) => p.ProcessId);
/** Fake agent processes (FAKE_AGENT built as claude.exe) under this scratch folder. */
const fakeAgents = () => psJson(`Get-CimInstance Win32_Process -Filter "Name='claude.exe'" | Where-Object { $_.ExecutablePath -like '*sambl-plan-branches-e2e*' } | Select-Object ProcessId,CommandLine`);
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* already gone */ } };
const stopDaemon = () => { for (const pid of daemonPids()) killTree(pid); };

/** A session that never exits on its own: it ignores its arguments and stays alive. */
const FAKE_AGENT = `use std::io::{BufRead, Write};
/// The input box the daemon types into: Claude Code's ruled box with
/// its prompt marker (omp's "claude" composer looks the same).
const SAMBL_BOX: &str = "\\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\r\\n\\u{276F} \\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}";
fn main() {
    let mut out = std::io::stdout();
    let _ = write!(out, "fake agent ready ({} args)\\r\\n{SAMBL_BOX}", std::env::args().count() - 1);
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        if let Some(rest) = line.trim().strip_prefix("echo ") {
            let _ = write!(out, "{rest}\\r\\n{SAMBL_BOX}");
            let _ = out.flush();
        }
    }
    loop { std::thread::park(); }
}
`;
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_')));
function startDaemon() {
  const env = cleanEnv();
  const pathKey = Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH';
  env[pathKey] = `${FAKEBIN};${env[pathKey]}`;
  env.SAMBL_DATA_DIR = DATA;
  // Never the live worktree root (lib/e2e-isolation.mjs).
  env.SAMBL_WORKTREE_ROOT = path.join(SCRATCH, 'worktrees');
  assertIsolatedDaemonEnv(env);
  env.SAMBL_CLAUDE_BIN = path.join(FAKEBIN, 'claude.exe');
  const out = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
}
const snap = async () => (await authFetch(DATA)(`${DAEMON}/snapshot`)).json();
async function waitFor(label, fn, timeout = 20_000, every = 250) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try { last = await fn(); if (last) return last; } catch (error) { last = error; }
    await sleep(every);
  }
  throw new Error(`timed out waiting for ${label}${last instanceof Error ? `: ${last.message}` : ''}`);
}

/** Run the CLI against the test daemon. Returns { ok, out }. */
function sb(args) {
  try {
    const out = execFileSync(path.join(BIN, 'sambl.exe'), args, { env: { ...cleanEnv(), SAMBL_DAEMON_URL: DAEMON, SAMBL_DATA_DIR: DATA }, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
    return { ok: true, out: out.trim() };
  } catch (error) {
    return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() };
  }
}
const cmd = (params) => sb(['cmd', JSON.stringify(params)]);
/** A command that may dispatch a worker, over HTTP without the CLI's 8 s read timeout; timed. */
const slowCalls = [];
async function rpc(params) {
  const started = Date.now();
  const res = await authFetch(DATA)(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json();
  const ms = Date.now() - started;
  slowCalls.push({ kind: params.kind, title: params.title ?? params.stage_id ?? params.attempt_id, ms });
  return body.error ? { ok: false, out: JSON.stringify(body.error), ms } : { ok: true, out: JSON.stringify(body.result), ms };
}
const git = (cwd, ...args) => execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
const gitOk = (cwd, ...args) => { try { return { ok: true, out: git(cwd, ...args) }; } catch (error) { return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() }; } };
const lastLine = (out) => out.trim().split('\n').pop();
const read = (file) => (existsSync(file) ? readFileSync(file, 'utf8').replaceAll('\r\n', '\n') : null);
const same = (a, b) => path.resolve(a).toLowerCase() === path.resolve(b).toLowerCase();
/** Files on `ref` (a branch or commit). */
const filesOn = (ref) => git(REPO, 'ls-tree', '-r', '--name-only', ref).split('\n').filter(Boolean);
const showOn = (ref, file) => gitOk(REPO, 'show', `${ref}:${file}`).out.replaceAll('\r\n', '\n');
/** `git worktree list` paths other than the user's checkout. */
const extraWorktrees = () => git(REPO, 'worktree', 'list', '--porcelain').split('\n').filter((l) => l.startsWith('worktree ')).map((l) => l.slice(9)).filter((p) => !same(p, REPO));
const userState = () => ({ head: git(REPO, 'rev-parse', 'HEAD'), branch: git(REPO, 'symbolic-ref', '--short', 'HEAD'), status: git(REPO, 'status', '--porcelain'), readme: read(path.join(REPO, 'README.md')) });
const listDir = (dir) => (existsSync(dir) ? readdirSync(dir) : []);

// ---------------------------------------------------------------- setup
log(`scratch ${SCRATCH}, daemon ${DAEMON}, binaries from ${BIN_SRC}`);
stopDaemon();
for (const pid of fakeAgents().map((p) => p.ProcessId)) killTree(pid);
// Worktrees and plan worktrees left by an earlier run of this script, found by their `.git` file.
const repoKey = REPO.toLowerCase().replaceAll('\\', '/');
const ours = (dir) => {
  const dotGit = path.join(dir, '.git');
  try { return existsSync(dotGit) && readFileSync(dotGit, 'utf8').toLowerCase().replaceAll('\\', '/').includes(repoKey); } catch { return false; }
};
for (const kind of ['sambl-worktrees', 'sambl-plans']) {
  for (const inst of listDir(path.join(TEMP, kind))) {
    const dir = path.join(TEMP, kind, inst);
    for (const child of (() => { try { return readdirSync(dir); } catch { return []; } })()) {
      if (ours(path.join(dir, child))) rmSync(path.join(dir, child), { recursive: true, force: true });
    }
  }
}
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, REPO]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'claude.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'claude.exe'), path.join(FAKEBIN, 'omp.exe'));
git(REPO, 'init', '-q', '-b', 'main');
git(REPO, 'config', 'user.name', 'plan-e2e');
git(REPO, 'config', 'user.email', 'plan-e2e@example.invalid');
git(REPO, 'config', 'core.autocrlf', 'false');
writeFileSync(path.join(REPO, 'README.md'), '# plan branches e2e\n');
writeFileSync(path.join(REPO, 'shared.txt'), 'base\n');
git(REPO, 'add', '.');
git(REPO, 'commit', '-q', '-m', 'init');
const INITIAL = git(REPO, 'rev-parse', 'main');

// The user's own work in progress: a modified tracked file (which plan A's worker also changes),
// a staged new file and an untracked file. It stays for the whole worker phase.
const USER_README = '# plan branches e2e\nuser: work in progress\n';
writeFileSync(path.join(REPO, 'README.md'), USER_README);
writeFileSync(path.join(REPO, 'user-staged.txt'), 'user staged\n');
git(REPO, 'add', 'user-staged.txt');
writeFileSync(path.join(REPO, 'scratch-notes.txt'), 'user notes, never tracked\n');
const USER_BEFORE = userState();

startDaemon();
await waitFor('daemon', async () => (await snap()).cursor !== undefined);

const SETTINGS = { granularity: 'balanced', worker_assignment: 'fresh', start_policy: 'auto', worktree_policy: 'isolated', keep_completed_workers: false, agent_cli: 'claude' };
function createPlan(title) {
  const id = sb(['plan', 'create', '--title', title, '--root', REPO]).out.split(/\s+/)[0];
  const set = cmd({ kind: 'run-set-settings', run_id: id, settings: SETTINGS });
  if (!set.ok) throw new Error(`settings ${title}: ${set.out}`);
  return id;
}
async function addStage(run, title, spec) {
  const added = await rpc({ kind: 'plan-add-stage', run_id: run, stage_kind: 'implementor', title, spec, after: null, as_proposed: false, parallel_group: null, repos: [] });
  if (!added.ok) throw new Error(`plan add ${title}: ${added.out}`);
  log(`plan add "${title}" took ${added.ms} ms`);
}
const runOf = async (id) => (await snap()).runs.find((r) => r.id === id);
const stageOf = async (run, title) => (await snap()).stages.find((s) => s.run_id === run && s.title === title) ?? (await snap()).stages.find((s) => s.title === title);
const attemptsOf = async (run, title) => {
  const s = await snap();
  const id = s.stages.find((x) => x.title === title)?.id;
  return s.attempts.filter((a) => a.run_id === run && a.stage_id === id).sort((a, b) => a.number - b.number);
};
const liveAttempt = async (run, title) => (await attemptsOf(run, title)).find((a) => a.status === 'running' && a.agent_id && a.worktree);
function commitIn(tree, files, message) {
  for (const [file, body] of Object.entries(files)) writeFileSync(path.join(tree, file), body);
  git(tree, 'add', '-A');
  git(tree, ...GIT_ID, 'commit', '-q', '-m', message);
}
function workerDone(run, attempt, summary) {
  return rpc({ kind: 'worker-done', run_id: run, attempt_id: attempt.id, agent_id: attempt.agent_id, outcome: 'succeeded', summary });
}
/** Landing preview (read-only) as JSON. */
function preview(run) {
  const out = sb(['plan', 'preview', '--run', run, '--json']);
  if (!out.ok) throw new Error(`preview ${run}: ${out.out}`);
  return JSON.parse(out.out.slice(out.out.indexOf('{')));
}
function land(run, repoPreview) {
  return sb(['plan', 'land', '--run', run, '--base-sha', repoPreview.base_sha, '--plan-sha', repoPreview.plan_sha]);
}
const attention = async (kind) => (await snap()).attention.filter((item) => !kind || item.kind === kind);

let RUN_A;
let RUN_B;
let RUN_C;
const worktreeDirs = new Set();
try {
  // ------------------------------------------------------------ 1. two plans, concurrent isolated workers
  RUN_A = createPlan('Plan A');
  RUN_B = createPlan('Plan B');
  await addStage(RUN_A, 'A1: feature a', 'Write a.txt, set shared.txt to A and note plan A in README.md');
  await addStage(RUN_B, 'B1: feature b', 'Write b.txt and set shared.txt to B');
  const [a1, b1] = await waitFor('A1 and B1 running', async () => { const x = await liveAttempt(RUN_A, 'A1: feature a'); const y = await liveAttempt(RUN_B, 'B1: feature b'); return x && y && [x, y]; }, 30_000);
  const both = (await snap()).attempts.filter((a) => [a1.id, b1.id].includes(a.id) && a.status === 'running');
  record('concurrent-workers', both.length === 2, `${RUN_A}/${a1.id} and ${RUN_B}/${b1.id} running at the same time`);
  const ra = await runOf(RUN_A);
  const rb = await runOf(RUN_B);
  const pa = ra.branches[0];
  const pb = rb.branches[0];
  // Plan branches are namespaced by the daemon's journal, like its worker folders (sambl-worktrees/<journal>/...).
  const journal = path.basename(path.dirname(a1.worktree.path));
  record('plan-branches-created', pa?.plan_branch === `sambl/plan/${journal}/${RUN_A}` && pb?.plan_branch === `sambl/plan/${journal}/${RUN_B}` && pa.base_branch === 'main' && pb.base_branch === 'main' && pa.forked_from === INITIAL && pb.forked_from === INITIAL,
    `A: ${pa?.plan_branch} from ${pa?.base_branch}@${pa?.forked_from?.slice(0, 8)} at ${pa?.worktree}; B: ${pb?.plan_branch} from ${pb?.base_branch}@${pb?.forked_from?.slice(0, 8)} at ${pb?.worktree}`);
  const ta = a1.worktree;
  const tb = b1.worktree;
  for (const t of [ta.path, tb.path, pa.worktree, pb.worktree]) worktreeDirs.add(t);
  record('workers-isolated', !same(ta.path, REPO) && !same(tb.path, REPO) && !same(ta.path, tb.path) && ta.plan_branch === pa.plan_branch && tb.plan_branch === pb.plan_branch && ta.forked_from === INITIAL && tb.forked_from === INITIAL,
    `A1 in ${ta.path} on ${ta.branch} -> ${ta.plan_branch}; B1 in ${tb.path} on ${tb.branch} -> ${tb.plan_branch}; both forked from ${INITIAL.slice(0, 8)}`);
  record('user-checkout-untouched-at-dispatch', JSON.stringify(userState()) === JSON.stringify(USER_BEFORE), `user checkout still on ${USER_BEFORE.branch}@${USER_BEFORE.head.slice(0, 8)} with status ${JSON.stringify(USER_BEFORE.status)}`);

  // ------------------------------------------------------------ 2. both workers commit and finish while the user's edits stay
  commitIn(ta.path, { 'a.txt': 'plan A\n', 'shared.txt': 'A\n', 'README.md': '# plan branches e2e\nplan A was here\n' }, 'A1: feature a');
  commitIn(tb.path, { 'b.txt': 'plan B\n', 'shared.txt': 'B\n' }, 'B1: feature b');
  const doneA = await workerDone(RUN_A, a1, 'A1 done');
  record('done-despite-user-edits-a', doneA.ok, `worker-done A1 with README.md modified, user-staged.txt staged and scratch-notes.txt untracked in the user's checkout (A1 also changed README.md) -> ${doneA.ok ? 'ok' : doneA.out}`);
  await waitFor('A1 stage done', async () => (await stageOf(RUN_A, 'A1: feature a'))?.status === 'done');
  // Mid-way: B1 still running, A's work only on A's plan branch.
  const midB = await liveAttempt(RUN_B, 'B1: feature b');
  record('isolation-mid', midB && filesOn(pa.plan_branch).includes('a.txt') && !filesOn(pb.plan_branch).includes('a.txt') && !existsSync(path.join(tb.path, 'a.txt')) && git(REPO, 'rev-parse', 'main') === INITIAL,
    `with B1 still running: ${pa.plan_branch} has a.txt; ${pb.plan_branch} and B1's worktree don't; main still ${INITIAL.slice(0, 8)}`);
  const doneB = await workerDone(RUN_B, b1, 'B1 done');
  record('done-despite-user-edits-b', doneB.ok, `worker-done B1 -> ${doneB.ok ? 'ok' : doneB.out}`);
  await waitFor('B1 stage done', async () => (await stageOf(RUN_B, 'B1: feature b'))?.status === 'done');

  const onA = filesOn(pa.plan_branch);
  const onB = filesOn(pb.plan_branch);
  record('isolation-plan-branches', onA.includes('a.txt') && !onA.includes('b.txt') && onB.includes('b.txt') && !onB.includes('a.txt') && showOn(pa.plan_branch, 'shared.txt') === 'A' && showOn(pb.plan_branch, 'shared.txt') === 'B',
    `${pa.plan_branch}: ${onA.join(', ')} (shared.txt=A); ${pb.plan_branch}: ${onB.join(', ')} (shared.txt=B)`);
  const log1 = git(REPO, 'log', '--format=%s', '-3', pa.plan_branch).split('\n');
  record('merged-into-plan-branch', log1[0] === `merge ${ta.branch}`, `${pa.plan_branch} tip: "${log1[0]}"`);
  const userNow = userState();
  record('isolation-user-checkout', JSON.stringify(userNow) === JSON.stringify(USER_BEFORE) && git(REPO, 'rev-parse', 'main') === INITIAL && !existsSync(path.join(REPO, 'a.txt')) && !existsSync(path.join(REPO, 'b.txt')),
    `before landing: main ${git(REPO, 'rev-parse', 'main').slice(0, 8)} (= initial), user checkout on ${userNow.branch}, no a.txt/b.txt, README.md still the user's edit, status ${JSON.stringify(userNow.status)}`);

  // Worker worktrees go away once their workers exit (both plans have no stage left).
  const gone = await waitFor('worker worktrees removed', () => !existsSync(ta.path) && !existsSync(tb.path), 30_000, 500).catch(() => false);
  const wtAfter = extraWorktrees();
  record('worker-worktrees-removed', gone && wtAfter.length === 2 && wtAfter.every((p) => same(p, pa.worktree) || same(p, pb.worktree)),
    `A1/B1 worktree folders exist: ${existsSync(ta.path)}/${existsSync(tb.path)}; git worktree list beyond the user's checkout: ${wtAfter.join(', ')}`);
  const workerBranches = git(REPO, 'for-each-ref', '--format=%(refname:short)', 'refs/heads/sambl/').split('\n').filter((b) => !b.startsWith('sambl/plan/'));
  record('worker-branches', true, `worker branches left: ${workerBranches.length ? workerBranches.join(', ') : 'none'}`);

  // ------------------------------------------------------------ 3. landing A, then B
  const pvDirty = preview(RUN_A).repos[0];
  record('landing-blocked-by-dirty-checkout', pvDirty.blocking.length > 0 && pvDirty.base_checkout_clean === false && same(pvDirty.base_checked_out_at ?? '', REPO),
    `preview A while the user's edits are there: base ${pvDirty.base_branch} checked out at ${pvDirty.base_checked_out_at}, clean=${pvDirty.base_checkout_clean}; blocking: ${pvDirty.blocking.join(' | ')}`);
  const refused = land(RUN_A, pvDirty);
  const userRefused = userState();
  record('landing-refused-leaves-checkout', !refused.ok && JSON.stringify(userRefused) === JSON.stringify(USER_BEFORE) && git(REPO, 'rev-parse', 'main') === INITIAL,
    `plan land A -> ${lastLine(refused.out)}; main and the user's checkout unchanged`);

  // The user commits their staged file (main moves) and drops the README edit; notes stay untracked.
  git(REPO, ...GIT_ID, 'commit', '-q', '-m', 'user: staged work');
  git(REPO, 'checkout', '--', 'README.md');
  const USER_MAIN = git(REPO, 'rev-parse', 'main');
  const pvA = preview(RUN_A).repos[0];
  record('preview-a', pvA.blocking.length === 0 && pvA.base_sha === USER_MAIN && pvA.files.includes('a.txt') && !pvA.files.includes('b.txt'),
    `preview A: ${pvA.base_branch} ${pvA.base_sha.slice(0, 8)} <- ${pvA.plan_branch} ${pvA.plan_sha.slice(0, 8)}, files ${pvA.files.join(', ')}, blocking ${pvA.blocking.length}`);
  const landA = land(RUN_A, pvA);
  const mainA = git(REPO, 'rev-parse', 'main');
  const planATip = git(REPO, 'rev-parse', pa.plan_branch);
  const ra2 = await runOf(RUN_A);
  record('land-a', landA.ok && mainA === planATip && git(REPO, 'merge-base', '--is-ancestor', USER_MAIN, mainA) === '' && existsSync(path.join(REPO, 'a.txt')) && !existsSync(path.join(REPO, 'b.txt')) && read(path.join(REPO, 'scratch-notes.txt')) !== null && git(REPO, 'status', '--porcelain') === '?? scratch-notes.txt' && ra2.branches[0].landed?.to === mainA,
    `plan land A -> ${landA.ok ? 'ok' : landA.out}; main ${USER_MAIN.slice(0, 8)} -> ${mainA.slice(0, 8)} (= ${pa.plan_branch}, which merged the user's commit first: "${git(REPO, 'log', '--format=%s', '-1', `${mainA}^2`) || ''}" / "${git(REPO, 'log', '--format=%s', '-1', mainA)}"); user checkout fast-forwarded, status ${JSON.stringify(git(REPO, 'status', '--porcelain'))}`);
  const planAGone = await waitFor('plan A worktree removed', () => !existsSync(pa.worktree), 10_000, 250).catch(() => false);
  record('plan-a-worktree-removed', planAGone && git(REPO, 'rev-parse', '--verify', '--quiet', pa.plan_branch) === planATip, `after landing: plan A worktree ${existsSync(pa.worktree) ? 'still at' : 'removed from'} ${pa.worktree}; ${pa.plan_branch} kept`);

  const pvB = preview(RUN_B).repos[0];
  const beforeB = userState();
  const planBTip = git(REPO, 'rev-parse', pb.plan_branch);
  const landB = land(RUN_B, pvB);
  const conflict = (await attention('landing-conflict')).filter((item) => item.run_id === RUN_B);
  const afterB = userState();
  record('land-b-conflict', !landB.ok && /shared\.txt/.test(landB.out) && conflict.length === 1 && /shared\.txt/.test(conflict[0].label),
    `plan land B -> ${lastLine(landB.out)}; attention ${conflict.map((item) => `${item.id}: ${item.label}`).join(' | ')}`);
  record('land-b-conflict-touches-nothing', JSON.stringify(afterB) === JSON.stringify(beforeB) && git(REPO, 'rev-parse', 'main') === mainA && git(REPO, 'rev-parse', pb.plan_branch) === planBTip && git(pb.worktree, 'status', '--porcelain') === '' && !existsSync(path.join(pb.worktree, '.git', 'MERGE_HEAD')) && !gitOk(pb.worktree, 'rev-parse', '--verify', '--quiet', 'MERGE_HEAD').ok,
    `main still ${mainA.slice(0, 8)}, user checkout ${afterB.branch}@${afterB.head.slice(0, 8)} status ${JSON.stringify(afterB.status)}, ${pb.plan_branch} still ${planBTip.slice(0, 8)}, plan B worktree clean and not merging`);

  // A resolution stage in plan B merges main and resolves; then B lands cleanly.
  await addStage(RUN_B, 'B2: resolve landing conflict', 'Merge main into the plan branch and resolve shared.txt');
  const b2 = await waitFor('B2 running', () => liveAttempt(RUN_B, 'B2: resolve landing conflict'), 30_000);
  worktreeDirs.add(b2.worktree.path);
  record('resolution-forks-from-plan-tip', b2.worktree.forked_from === planBTip && b2.worktree.plan_branch === pb.plan_branch, `B2 in ${b2.worktree.path}, forked from ${b2.worktree.forked_from?.slice(0, 8)} (${pb.plan_branch} tip)`);
  const merge = gitOk(b2.worktree.path, ...GIT_ID, 'merge', '--no-ff', '-m', 'merge main into plan B', 'main');
  writeFileSync(path.join(b2.worktree.path, 'shared.txt'), 'A\nB\n');
  git(b2.worktree.path, 'add', 'shared.txt');
  git(b2.worktree.path, ...GIT_ID, 'commit', '-q', '--no-edit');
  const doneB2 = await workerDone(RUN_B, b2, 'B2 resolved');
  await waitFor('B2 stage done', async () => (await stageOf(RUN_B, 'B2: resolve landing conflict'))?.status === 'done');
  record('resolution-merged', !merge.ok && doneB2.ok, `worker merges main (conflict as expected: ${!merge.ok}), resolves shared.txt, worker-done -> ${doneB2.ok ? 'ok' : doneB2.out}`);
  const pvB2 = preview(RUN_B).repos[0];
  const landB2 = land(RUN_B, pvB2);
  const mainB = git(REPO, 'rev-parse', 'main');
  record('land-b', landB2.ok && mainB === git(REPO, 'rev-parse', pb.plan_branch) && read(path.join(REPO, 'shared.txt')) === 'A\nB\n' && ['a.txt', 'b.txt', 'user-staged.txt'].every((f) => existsSync(path.join(REPO, f))) && git(REPO, 'status', '--porcelain') === '?? scratch-notes.txt',
    `plan land B -> ${landB2.ok ? 'ok' : landB2.out}; main -> ${mainB.slice(0, 8)} with a.txt, b.txt, user-staged.txt, shared.txt "A\\nB"; status ${JSON.stringify(git(REPO, 'status', '--porcelain'))}`);
  const conflictAfter = (await attention('landing-conflict')).filter((item) => item.run_id === RUN_B);
  record('conflict-item-cleared', conflictAfter.length === 0, `landing-conflict items for B after landing: ${conflictAfter.length}`);
  const cleaned = await waitFor('plan B and worker worktrees removed', () => !existsSync(pb.worktree) && !existsSync(b2.worktree.path), 30_000, 500).catch(() => false);
  record('all-worktrees-removed-after-landing', cleaned && extraWorktrees().length === 0, `plan B worktree ${existsSync(pb.worktree) ? 'kept' : 'removed'}, B2 worktree ${existsSync(b2.worktree.path) ? 'kept' : 'removed'}; git worktree list beyond the user's checkout: ${extraWorktrees().join(', ') || 'none'}`);

  // ------------------------------------------------------------ 4. leftovers and a daemon restart
  // Plan C: its worker's folder is held open by another process when the worker finishes (Windows
  // can't delete a folder that is some process's working directory), and the daemon is killed
  // while a second worker runs. A stray folder nobody references is planted as well.
  RUN_C = createPlan('Plan C');
  await addStage(RUN_C, 'C1: held folder', 'Write c1.txt');
  const c1 = await waitFor('C1 running', () => liveAttempt(RUN_C, 'C1: held folder'), 30_000);
  worktreeDirs.add(c1.worktree.path);
  const pc = (await runOf(RUN_C)).branches[0];
  const inst = path.basename(path.dirname(c1.worktree.path));
  const WT_ROOT = path.dirname(c1.worktree.path);
  const PLANS_ROOT = path.dirname(pc.worktree);
  commitIn(c1.worktree.path, { 'c1.txt': 'c1\n' }, 'C1');
  mkdirSync(path.join(c1.worktree.path, 'held'));
  const holder = spawn('powershell', ['-NoProfile', '-Command', 'Start-Sleep -Seconds 600'], { cwd: path.join(c1.worktree.path, 'held'), stdio: 'ignore', windowsHide: true });
  await sleep(1500);
  const doneC1 = await workerDone(RUN_C, c1, 'C1 done');
  await waitFor('C1 stage done', async () => (await stageOf(RUN_C, 'C1: held folder'))?.status === 'done');
  await sleep(2000);
  const heldLeft = existsSync(c1.worktree.path);
  record('held-folder-left', doneC1.ok, `worker-done C1 -> ${doneC1.ok ? 'ok' : doneC1.out}; with a process inside it the C1 folder ${heldLeft ? 'is left behind' : 'was still removed'} (registered: ${extraWorktrees().some((p) => same(p, c1.worktree.path))})`);
  killTree(holder.pid);

  await addStage(RUN_C, 'C2: interrupted', 'Write c2.txt');
  const c2 = await waitFor('C2 running', () => liveAttempt(RUN_C, 'C2: interrupted'), 30_000);
  worktreeDirs.add(c2.worktree.path);
  commitIn(c2.worktree.path, { 'c2.txt': 'c2\n' }, 'C2: unmerged work');
  const STRAY = path.join(WT_ROOT, `${RUN_C}-attempt-999999`);
  mkdirSync(STRAY, { recursive: true });
  writeFileSync(path.join(STRAY, 'leftover.txt'), 'stray\n');

  // Restart: kill the daemon (and so its workers) and start it again.
  stopDaemon();
  for (const pid of fakeAgents().map((p) => p.ProcessId)) killTree(pid);
  await sleep(1500);
  startDaemon();
  await waitFor('daemon back', async () => (await snap()).cursor !== undefined);
  // A serving daemon's startup sweep runs on the maintenance thread (sweep_soon), not before it serves.
  await waitFor('startup sweep', async () => !existsSync(c1.worktree.path) && (await snap()).attention.some((item) => item.kind === 'stale-worktrees'), 60_000).catch(() => {});
  await sleep(1000);
  const s = await snap();
  const c2After = s.attempts.find((a) => a.id === c2.id);
  const stale = s.attention.find((item) => item.kind === 'stale-worktrees');
  const staleList = (stale?.worktrees ?? []).map((w) => `${path.basename(w.path)} (${w.reason})`);
  record('restart-removes-held-folder', !existsSync(c1.worktree.path), `after restart the held C1 folder ${existsSync(c1.worktree.path) ? 'still exists' : 'is gone'}`);
  record('restart-keeps-unmerged-work', existsSync(c2.worktree.path) && git(REPO, 'log', '--format=%s', '-1', c2.worktree.branch) === 'C2: unmerged work',
    `C2's worker was killed with the daemon; after the restart its attempt is ${c2After?.status}${c2After?.exit_reason ? ` (${c2After.exit_reason})` : ''}, worker process relaunched: ${fakeAgents().some((p) => p.CommandLine?.includes(c2.id))}; its worktree with the unmerged commit is kept at ${c2.worktree.path}`);
  record('restart-reports-stray', stale && (stale.worktrees ?? []).some((w) => same(w.path, STRAY)),
    `stale-worktrees item: ${stale ? `"${stale.label}": ${staleList.join('; ')}` : 'none'}`);
  writeFileSync(path.join(outDir, 'e2e-stale-after-restart.json'), JSON.stringify(stale ?? null, null, 2));

  // Prune what the report lists; the unmerged C2 checkout only goes when the user asks.
  const prune = cmd({ kind: 'worktree-prune', paths: (stale?.worktrees ?? []).map((w) => w.path) });
  await sleep(1500);
  const s2 = await snap();
  const stale2 = s2.attention.find((item) => item.kind === 'stale-worktrees');
  record('prune-leftovers', prune.ok && !existsSync(STRAY), `worktree-prune of the listed entries -> ${prune.ok ? 'ok' : prune.out}; stray ${existsSync(STRAY) ? 'kept' : 'removed'}, C2 ${existsSync(c2.worktree.path) ? 'kept' : 'removed'}; stale item after: ${stale2 ? stale2.label : 'none'}`);

  // Finish plan C (the next C2 attempt reuses or forks fresh), land it, and restart once more.
  const c2Stage = await stageOf(RUN_C, 'C2: interrupted');
  let c2b = await waitFor('C2 running again', () => liveAttempt(RUN_C, 'C2: interrupted'), 5_000).catch(() => null);
  let retried = '';
  if (!c2b) {
    const retry = await rpc({ kind: 'plan-update-stage', run_id: RUN_C, stage_id: c2Stage.id, status: 'running', progress: 0, done_items: 0, total_items: 0 });
    retried = `; stage was ${c2Stage.status}, retried with plan update --status running -> ${retry.ok ? 'ok' : retry.out}`;
    c2b = await waitFor('C2 running again', () => liveAttempt(RUN_C, 'C2: interrupted'), 30_000).catch(() => null);
  }
  const c2Attempts = (await attemptsOf(RUN_C, 'C2: interrupted')).map((a) => `${a.id}:${a.status}${a.worktree?.recycled ? ' (recycled checkout)' : ''}${a.exit_reason ? ` "${a.exit_reason}"` : ''}`);
  record('c2-resumes', !!c2b, `C2 attempts after the restart: ${c2Attempts.join(', ')}${retried}${c2b ? `; running attempt in ${c2b.worktree.path}, forked from ${c2b.worktree.forked_from?.slice(0, 8)}` : ''}`);
  if (c2b) {
    worktreeDirs.add(c2b.worktree.path);
    if (!existsSync(path.join(c2b.worktree.path, 'c2.txt'))) commitIn(c2b.worktree.path, { 'c2.txt': 'c2\n' }, 'C2 again');
    await workerDone(RUN_C, c2b, 'C2 done');
    await waitFor('C2 stage done', async () => (await stageOf(RUN_C, 'C2: interrupted'))?.status === 'done');
    const pvC = preview(RUN_C).repos[0];
    const landC = land(RUN_C, pvC);
    record('land-c', landC.ok, `plan land C -> ${landC.ok ? 'ok' : landC.out}`);
  } else {
    record('land-c', false, `C2 did not run again after the restart: ${JSON.stringify((await attemptsOf(RUN_C, 'C2: interrupted')).map((a) => `${a.id}:${a.status}`))}`);
  }
  stopDaemon();
  for (const pid of fakeAgents().map((p) => p.ProcessId)) killTree(pid);
  await sleep(1500);
  startDaemon();
  await waitFor('daemon back again', async () => (await snap()).cursor !== undefined);
  await sleep(5000);
  // The startup sweep runs on the maintenance thread: give it time to finish.
  await waitFor('startup sweep done', async () => listDir(WT_ROOT).length === 0 && listDir(PLANS_ROOT).length === 0, 60_000).catch(() => {});
  const leftWt = listDir(WT_ROOT);
  const leftPlans = listDir(PLANS_ROOT);
  const s3 = await snap();
  const stale3 = s3.attention.find((item) => item.kind === 'stale-worktrees');
  const prunable = git(REPO, 'worktree', 'prune', '--dry-run', '-v');
  record('final-clean', leftWt.length === 0 && leftPlans.length === 0 && extraWorktrees().length === 0 && !stale3 && prunable === '',
    `after landing C and a second restart: ${WT_ROOT} holds [${leftWt.join(', ')}], ${PLANS_ROOT} holds [${leftPlans.join(', ')}], git worktree list beyond the user's checkout [${extraWorktrees().join(', ')}], prunable registrations "${prunable}", stale-worktrees item ${stale3 ? stale3.label : 'none'} (journal ${inst})`);
  const branches = git(REPO, 'for-each-ref', '--format=%(refname:short)', 'refs/heads/').split('\n');
  record('final-branches', true, `branches left: ${branches.join(', ')}`);
  record('final-user-checkout', git(REPO, 'symbolic-ref', '--short', 'HEAD') === 'main' && git(REPO, 'status', '--porcelain') === '?? scratch-notes.txt', `user checkout on main at ${git(REPO, 'log', '--oneline', '-1')}, status ${JSON.stringify(git(REPO, 'status', '--porcelain'))}; main log: ${git(REPO, 'log', '--format=%s', '-12', 'main').split('\n').join(' / ')}`);
} catch (error) {
  record('script', false, `threw: ${error.stack ?? error.message}`);
} finally {
  writeFileSync(path.join(outDir, 'e2e-results.json'), JSON.stringify({ daemon: DAEMON, runs: { a: RUN_A, b: RUN_B, c: RUN_C }, results, calls: slowCalls }, null, 2));
  if (!process.env.SAMBL_E2E_KEEP) {
    stopDaemon();
    for (const pid of fakeAgents().map((p) => p.ProcessId)) killTree(pid);
    for (const dir of worktreeDirs) rmSync(dir, { recursive: true, force: true });
  }
}
const failures = results.filter((r) => !r.pass);
console.log(`\n${results.length - failures.length}/${results.length} passed`);
process.exit(failures.length ? 1 : 0);
