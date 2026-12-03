// End-to-end check of multi-repo plans against a real, isolated daemon with fake agents.
// Run after `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-multirepo-e2e.mjs
// It copies the binaries into a scratch folder (%TEMP%/sambl-multirepo-e2e) and builds a workspace
// modelled on booking/: a root outside Git holding three repos.
//   acme-web/          master checked out; .github/workflows/deploy.yml deploys on push to master and
//                   develop; a develop branch; a bare `origin` remote.
//   acme-booking/    main; depends on `capacitor-lib` through `file:../capacitor-lib`; node_modules
//                   holds npm's junction to the sibling and a junction to `outside/shared-cache`,
//                   a folder outside every repo.
//   capacitor-lib/  main; the sibling.
// Its own daemon runs on SAMBL_E2E_PORT (default 4645, never 4499) with a rustc-built fake agent,
// and the free-space probe reads SAMBL_TEST_FREE_BYTES_FILE. Workers are played by the script:
// it commits in the worker's checkouts, then sends `worker-done`. Checks: the deploy-triggering repo
// waits for a base branch; per-repo plan branches and the mirror layout (file:../ resolves); the
// landing preview (deploy.yml, prisma migrations) and a landing that moves only local refs; link-safe
// removal of worker and plan worktrees (after a restart and on archive); low-disk deferral; reuse
// and recycling of checkouts across sequential stages.
// Output: docs/verification/multirepo/e2e-results.json (VERIFY_OUT=<dir> writes elsewhere).
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createHash } from 'node:crypto';
import { chmodSync, copyFileSync, existsSync, lstatSync, mkdirSync, openSync, readdirSync, readFileSync, readlinkSync, rmdirSync, rmSync, writeFileSync } from 'node:fs';
import { execFileSync, execSync, spawn } from 'node:child_process';
import { authFetch } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/multirepo');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4645);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const TEMP = process.env.TEMP ?? process.env.TMP;
const SCRATCH = path.join(TEMP, 'sambl-multirepo-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const DATA = path.join(SCRATCH, 'data');
const WS = path.join(SCRATCH, 'booking');
const ACME_WEB = path.join(WS, 'acme-web');
const APP = path.join(WS, 'acme-booking');
const LIB = path.join(WS, 'capacitor-lib');
const OUTSIDE = path.join(SCRATCH, 'outside', 'shared-cache');
const REMOTE = path.join(SCRATCH, 'remote', 'acme-web.git');
const FREE_FILE = path.join(SCRATCH, 'free-bytes');
const GIT_ID = ['-c', 'user.name=multirepo-e2e', '-c', 'user.email=multirepo-e2e@example.invalid'];
const TIB = 2 ** 40;
const RESERVE = 5 * 2 ** 30;
mkdirSync(outDir, { recursive: true });

const results = [];
const record = (id, pass, detail) => {
  results.push({ id, pass: !!pass, detail });
  console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
  if (process.env.SAMBL_E2E_TRACE) console.log(`  at ${new Date().toISOString()}`);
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
const fakeAgents = () => psJson(`Get-CimInstance Win32_Process -Filter "Name='claude.exe'" | Where-Object { $_.ExecutablePath -like '*sambl-multirepo-e2e*' } | Select-Object ProcessId,CommandLine`);
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* already gone */ } };
const stopDaemon = () => { for (const pid of daemonPids()) killTree(pid); };
const stopAll = () => { stopDaemon(); for (const pid of fakeAgents().map((p) => p.ProcessId)) killTree(pid); };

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
  env.SAMBL_WORKTREE_ROOT = WORKTREE_ROOT;
  assertIsolatedDaemonEnv(env);
  env.SAMBL_CLAUDE_BIN = path.join(FAKEBIN, 'claude.exe');
  env.SAMBL_TEST_FREE_BYTES_FILE = FREE_FILE;
  const out = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', WS, '--port', String(PORT)], { env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
}
async function restartDaemon() {
  stopAll();
  await sleep(1500);
  startDaemon();
  await waitFor('daemon back', async () => (await snap()).cursor !== undefined);
  await sleep(5000);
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
/** A command over HTTP, without the CLI's 8 s read timeout; timed. */
const calls = [];
async function rpc(params) {
  const started = Date.now();
  const res = await authFetch(DATA)(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json();
  const ms = Date.now() - started;
  calls.push({ kind: params.kind, title: params.title ?? params.stage_id ?? params.attempt_id ?? params.run_id, ms });
  return body.error ? { ok: false, out: JSON.stringify(body.error), ms } : { ok: true, out: JSON.stringify(body.result), result: body.result, ms };
}
const git = (cwd, ...args) => execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
const gitOk = (cwd, ...args) => { try { return { ok: true, out: git(cwd, ...args) }; } catch (error) { return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() }; } };
/** Plan branches of `run` in `repo`: `sambl/plan/<journal>/<run>` (any journal). */
const planRefs = (repo, run) => git(repo, 'for-each-ref', '--format=%(refname:short)', 'refs/heads/sambl/plan/').split('\n').filter((b) => b.endsWith(`/${run}`));
const same = (a, b) => path.resolve(a).toLowerCase() === path.resolve(b).toLowerCase();
const listDir = (dir) => { try { return readdirSync(dir); } catch { return []; } };
const isLink = (p) => { try { return lstatSync(p).isSymbolicLink(); } catch { return false; } };
const exists = (p) => { try { lstatSync(p); return true; } catch { return false; } };
/** `mklink /J`: a junction, as npm makes for `file:` dependencies on Windows. */
const junction = (link, target) => {
  mkdirSync(path.dirname(link), { recursive: true });
  execFileSync('cmd', ['/D', '/C', 'mklink', '/J', link, target], { stdio: 'ignore' });
};
/** Every entry below `dir` with a content hash, links recorded by target and never followed. */
function treeHash(dir) {
  const entries = [];
  const walk = (rel) => {
    const full = path.join(dir, rel);
    const st = lstatSync(full);
    if (st.isSymbolicLink()) { entries.push(`${rel} -> ${readlinkSync(full)}`); return; }
    if (st.isDirectory()) {
      entries.push(`${rel}/`);
      for (const name of readdirSync(full).sort()) walk(rel ? path.join(rel, name) : name);
      return;
    }
    entries.push(`${rel} ${st.size} ${createHash('sha1').update(readFileSync(full)).digest('hex')}`);
  };
  walk('');
  return { count: entries.length, hash: createHash('sha1').update(entries.join('\n')).digest('hex') };
}
const refs = (repo) => Object.fromEntries(git(repo, 'for-each-ref', '--format=%(refname) %(objectname)').split('\n').filter(Boolean).map((l) => l.split(' ')));
const worktreesOf = (repo) => git(repo, 'worktree', 'list', '--porcelain').split('\n').filter((l) => l.startsWith('worktree ')).map((l) => l.slice(9)).filter((p) => !same(p, repo));
const setFree = (bytes) => writeFileSync(FREE_FILE, String(bytes));

// ---------------------------------------------------------------- setup
log(`scratch ${SCRATCH}, daemon ${DAEMON}, binaries from ${BIN_SRC}`);
stopAll();
// Worktrees left by an earlier run of this script, found by their `.git` file (links only unlinked).
const ours = (dir) => {
  const dotGit = path.join(dir, '.git');
  try { return existsSync(dotGit) && readFileSync(dotGit, 'utf8').toLowerCase().replaceAll('\\', '/').includes(WS.toLowerCase().replaceAll('\\', '/')); } catch { return false; }
};
const removeNoFollow = (p) => {
  if (!exists(p)) return;
  if (isLink(p)) { execFileSync('cmd', ['/D', '/C', 'rmdir', p], { stdio: 'ignore' }); return; }
  if (lstatSync(p).isDirectory()) { for (const name of readdirSync(p)) removeNoFollow(path.join(p, name)); rmdirSync(p); return; }
  try { rmSync(p, { force: true }); } catch { chmodSync(p, 0o666); rmSync(p, { force: true }); }
};
// The daemon's worktree root is the script's own, never the live one (lib/e2e-isolation.mjs); %TEMP%
// for runs from before worktrees moved off it.
const WORKTREE_ROOT = path.join(SCRATCH, 'worktrees');
for (const base of [WORKTREE_ROOT, TEMP]) {
  for (const kind of ['sambl-worktrees', 'sambl-plans']) {
    for (const inst of listDir(path.join(base, kind))) {
      for (const child of listDir(path.join(base, kind, inst))) {
        const dir = path.join(base, kind, inst, child);
        const mine = ours(dir) || listDir(dir).some((name) => ours(path.join(dir, name)));
        if (mine) removeNoFollow(dir);
      }
    }
  }
}
removeNoFollow(SCRATCH);
for (const dir of [BIN, FAKEBIN, ACME_WEB, APP, LIB, OUTSIDE]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'claude.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'claude.exe'), path.join(FAKEBIN, 'omp.exe'));
setFree(TIB);

const initRepo = (dir, branch, files) => {
  git(dir, 'init', '-q', '-b', branch);
  git(dir, 'config', 'user.name', 'multirepo-e2e');
  git(dir, 'config', 'user.email', 'multirepo-e2e@example.invalid');
  git(dir, 'config', 'core.autocrlf', 'false');
  for (const [file, body] of Object.entries(files)) {
    mkdirSync(path.dirname(path.join(dir, file)), { recursive: true });
    writeFileSync(path.join(dir, file), body);
  }
  git(dir, 'add', '-A');
  git(dir, 'commit', '-q', '-m', 'init');
};
const DEPLOY_YML = `name: Deploy
on:
  push:
    branches: [master, develop]
jobs:
  deploy:
    runs-on: ubuntu-latest
    environment: production
    steps:
      - uses: actions/checkout@v4
      - run: npm ci && npm run build
      - name: Deploy to server
        uses: appleboy/ssh-action@v1
        with:
          script: cd /srv/acme-web && git pull && npm ci && pm2 restart acme-web
`;
initRepo(ACME_WEB, 'master', {
  '.github/workflows/deploy.yml': DEPLOY_YML,
  'package.json': JSON.stringify({ name: 'acme-web', version: '1.0.0', scripts: { build: 'tsc', start: 'node dist/index.js' } }, null, 2) + '\n',
  'prisma/schema.prisma': 'model Booking {\n  id Int @id\n}\n',
  'README.md': '# acme-web\n',
});
git(ACME_WEB, 'branch', 'develop');
writeFileSync(path.join(ACME_WEB, 'CHANGELOG.md'), 'develop only\n');
git(ACME_WEB, 'switch', '-q', 'develop');
git(ACME_WEB, 'add', '-A');
git(ACME_WEB, 'commit', '-q', '-m', 'develop: changelog');
git(ACME_WEB, 'switch', '-q', 'master');
mkdirSync(path.dirname(REMOTE), { recursive: true });
execFileSync('git', ['init', '-q', '--bare', '-b', 'master', REMOTE]);
git(ACME_WEB, 'remote', 'add', 'origin', REMOTE);
git(ACME_WEB, 'push', '-q', 'origin', 'master', 'develop');
git(ACME_WEB, 'remote', 'set-head', 'origin', 'master');
initRepo(LIB, 'main', {
  'package.json': JSON.stringify({ name: 'capacitor-lib', version: '1.0.0', main: 'index.js' }, null, 2) + '\n',
  'index.js': "module.exports = { name: 'capacitor-lib' };\n",
});
initRepo(APP, 'main', {
  'package.json': JSON.stringify({ name: 'acme-booking', version: '1.0.0', private: true, dependencies: { 'capacitor-lib': 'file:../capacitor-lib' } }, null, 2) + '\n',
  '.gitignore': 'node_modules/\n',
  'index.js': "console.log(require('capacitor-lib').name);\n",
});
writeFileSync(path.join(OUTSIDE, 'cache.bin'), 'shared cache outside every repo\n'.repeat(64));
mkdirSync(path.join(OUTSIDE, 'nested'), { recursive: true });
writeFileSync(path.join(OUTSIDE, 'nested', 'keep.txt'), 'must survive\n');

/** `npm install` of the file: dependency (a junction to ../capacitor-lib) plus a junction to the outside cache. */
function install(checkout) {
  let how;
  try {
    execSync('npm install --offline --no-audit --no-fund --loglevel=error', { cwd: checkout, stdio: 'pipe' });
    how = 'npm install';
  } catch (error) {
    junction(path.join(checkout, 'node_modules', 'capacitor-lib'), path.join(checkout, '..', 'capacitor-lib'));
    how = `mklink (npm failed: ${String(error.stderr ?? error.message).trim().split('\n')[0]})`;
  }
  junction(path.join(checkout, 'node_modules', 'shared-cache'), OUTSIDE);
  // npm may rewrite the committed lockfile; the worker would commit that, the script restores it.
  if (gitOk(checkout, 'ls-files', '--error-unmatch', 'package-lock.json').ok) gitOk(checkout, 'checkout', '--', 'package-lock.json');
  const resolved = execFileSync('node', ['-e', "console.log(require('capacitor-lib').name)"], { cwd: checkout, encoding: 'utf8' }).trim();
  return { how, resolved, linked: isLink(path.join(checkout, 'node_modules', 'capacitor-lib')) && isLink(path.join(checkout, 'node_modules', 'shared-cache')) };
}
const userInstall = install(APP);
if (existsSync(path.join(APP, 'package-lock.json'))) {
  git(APP, 'add', 'package-lock.json');
  git(APP, 'commit', '-q', '-m', 'lockfile');
}
log(`user checkout install: ${JSON.stringify(userInstall)}`);

/** What must never change: the outside folder, the sibling repo (whole, .git included), the user's links. */
const guarded = () => ({ outside: treeHash(OUTSIDE), lib: treeHash(LIB), appNodeModules: treeHash(path.join(APP, 'node_modules')) });
const GUARDED = guarded();
const guardedIntact = (label) => {
  const now = guarded();
  const ok = JSON.stringify(now) === JSON.stringify(GUARDED);
  record(`intact-${label}`, ok, `outside/shared-cache ${now.outside.count} entries ${now.outside.hash.slice(0, 10)}, capacitor-lib ${now.lib.count} entries ${now.lib.hash.slice(0, 10)}, acme-booking/node_modules ${now.appNodeModules.count} entries ${now.appNodeModules.hash.slice(0, 10)} ${ok ? '(unchanged)' : `CHANGED from ${JSON.stringify(GUARDED)}`}`);
  return ok;
};

if (process.env.SAMBL_E2E_TRACE) {
  const watched = [path.join(APP, 'node_modules', 'shared-cache'), path.join(APP, 'node_modules', 'capacitor-lib'), path.join(LIB, '.git', 'refs', 'tags'), path.join(LIB, '.git', 'objects', 'pack')];
  const watcher = `const fs=require('fs');const w=${JSON.stringify(watched)};let last=w.map(p=>{try{fs.lstatSync(p);return true}catch{return false}});setInterval(()=>{w.forEach((p,i)=>{let e;try{fs.lstatSync(p);e=true}catch{e=false}if(e!==last[i]){console.log(new Date().toISOString(),e?'appeared':'GONE',p);last[i]=e}})},50);setTimeout(()=>process.exit(0),900000);`;
  spawn(process.execPath, ['-e', watcher], { stdio: ['ignore', openSync(path.join(SCRATCH, 'watch.log'), 'a'), 'ignore'], detached: true, windowsHide: true }).unref();
}
startDaemon();
await waitFor('daemon', async () => (await snap()).cursor !== undefined);

const settings = (policy) => ({ granularity: 'balanced', worker_assignment: 'fresh', start_policy: 'auto', worktree_policy: policy, keep_completed_workers: false, agent_cli: 'claude' });
async function createPlan(title, policy) {
  const created = sb(['plan', 'create', '--title', title, '--root', WS]);
  const id = created.out.split(/\s+/)[0];
  if (!created.ok || !id.startsWith('run-')) throw new Error(`plan create ${title}: ${created.out}`);
  const set = await rpc({ kind: 'run-set-settings', run_id: id, settings: settings(policy) });
  if (!set.ok) throw new Error(`settings ${title}: ${set.out}`);
  return id;
}
async function addStage(run, title, repos) {
  const added = await rpc({ kind: 'plan-add-stage', run_id: run, stage_kind: 'implementor', title, spec: title, after: null, as_proposed: false, parallel_group: null, repos });
  if (!added.ok) throw new Error(`plan add ${title}: ${added.out}`);
  log(`plan add "${title}" took ${added.ms} ms`);
}
const runOf = async (id) => (await snap()).runs.find((r) => r.id === id);
const stageOf = async (run, title) => (await snap()).stages.find((s) => s.run_id === run && s.title === title) ?? (await snap()).stages.find((s) => s.title === title);
const attemptsOf = async (run, title) => {
  const s = await snap();
  const id = s.stages.find((x) => x.title === title && (!x.run_id || x.run_id === run))?.id;
  return s.attempts.filter((a) => a.run_id === run && a.stage_id === id).sort((a, b) => a.number - b.number);
};
const liveAttempt = async (run, title) => (await attemptsOf(run, title)).find((a) => a.status === 'running' && a.agent_id && a.worktree);
const repoPath = (attempt, repo) => attempt.worktree.repos.find((r) => r.repo === repo)?.path;
function commitIn(tree, files, message) {
  for (const [file, body] of Object.entries(files)) {
    mkdirSync(path.dirname(path.join(tree, file)), { recursive: true });
    writeFileSync(path.join(tree, file), body);
  }
  git(tree, 'add', '-A');
  git(tree, ...GIT_ID, 'commit', '-q', '-m', message);
}
const workerDone = (run, attempt, summary) => rpc({ kind: 'worker-done', run_id: run, attempt_id: attempt.id, agent_id: attempt.agent_id, outcome: 'succeeded', summary });
async function finishStage(run, title, attempt) {
  const done = await workerDone(run, attempt, `${title} done`);
  if (!done.ok) throw new Error(`worker-done ${title}: ${done.out}`);
  await waitFor(`${title} done`, async () => (await stageOf(run, title))?.status === 'done');
  return done;
}
function preview(run) {
  const out = sb(['plan', 'preview', '--run', run, '--json']);
  if (!out.ok) throw new Error(`preview ${run}: ${out.out}`);
  return JSON.parse(out.out.slice(out.out.indexOf('{')));
}
const land = (run, pv) => rpc({ kind: 'run-land', run_id: run, repos: null, expect: pv.repos.map((r) => ({ repo: r.repo, base_sha: r.base_sha, plan_sha: r.plan_sha })) });
const attention = async (kind) => (await snap()).attention.filter((item) => !kind || item.kind === kind);
const archive = (run) => rpc({ kind: 'run-set-archived', run_id: run, archived: true });

let RUN_A;
let RUN_B;
let RUN_C;
let WT_ROOT;
let PLANS_ROOT;
try {
  // ------------------------------------------------------------ 1. the deploy-triggering repo waits for a base branch
  RUN_A = await createPlan('Booking reference', 'isolated');
  const ra0 = await runOf(RUN_A);
  record('discovery', JSON.stringify(ra0.workspace_repos) === JSON.stringify(['acme-booking', 'acme-web', 'capacitor-lib']), `workspace repos of ${RUN_A}: ${JSON.stringify(ra0.workspace_repos)}`);
  await addStage(RUN_A, 'A1: booking reference', ['acme-booking', 'acme-web']);
  const baseItem = await waitFor('base-branch item', async () => (await attention('base-branch')).find((item) => item.run_id === RUN_A && item.repo === 'acme-web'), 20_000);
  const waiting = (await attemptsOf(RUN_A, 'A1: booking reference')).at(-1);
  const develop = baseItem.base_candidates.find((c) => c.branch === 'develop');
  const noBranches = planRefs(ACME_WEB, RUN_A).length === 0 && planRefs(APP, RUN_A).length === 0;
  record('base-branch-attention', baseItem.id === `base-branch-${RUN_A}-acme-web` && /deploy\.yml/.test(baseItem.label) && develop?.recommended && waiting && !waiting.agent_id && /Waiting for a base branch for acme-web/.test(waiting.exit_reason ?? '') && noBranches && (await baseItemsFor(RUN_A)).length === 1,
    `item ${baseItem.id}: "${baseItem.label}"; candidates ${baseItem.base_candidates.map((c) => `${c.branch}${c.recommended ? ' (recommended)' : ''}${c.warning ? ` [${c.warning}]` : ''}`).join(', ')}; attempt ${waiting?.id} waits without a worker: "${waiting?.exit_reason}"; no plan branch in acme-web or acme-booking: ${noBranches}`);
  const chosen = await rpc({ kind: 'run-set-base-branch', run_id: RUN_A, repo: 'acme-web', base_branch: 'develop', create_local: false });
  const a1 = await waitFor('A1 running', () => liveAttempt(RUN_A, 'A1: booking reference'), 30_000);
  const ra = await runOf(RUN_A);
  const planOf = (run, repo) => run.branches.find((b) => b.repo === repo);
  const DEVELOP = git(ACME_WEB, 'rev-parse', 'develop');
  const APP_MAIN = git(APP, 'rev-parse', 'main');
  record('base-branch-unblocks', chosen.ok && (await attention('base-branch')).filter((i) => i.run_id === RUN_A).length === 0 && planOf(ra, 'acme-web')?.base_branch === 'develop' && planOf(ra, 'acme-web')?.forked_from === DEVELOP,
    `run-set-base-branch acme-web=develop -> ${chosen.ok ? 'ok' : chosen.out}; A1 ${a1.id} running; base-branch items left: ${(await attention('base-branch')).filter((i) => i.run_id === RUN_A).length}; acme-web plan branch from ${planOf(ra, 'acme-web')?.base_branch}@${planOf(ra, 'acme-web')?.forked_from?.slice(0, 8)} (develop ${DEVELOP.slice(0, 8)}), master untouched`);

  // ------------------------------------------------------------ 2. per-repo plan branches and the mirror layout
  const pApp = planOf(ra, 'acme-booking');
  const pAcmeWeb = planOf(ra, 'acme-web');
  const PLAN_A_ROOT = path.dirname(pApp.worktree);
  PLANS_ROOT = path.dirname(PLAN_A_ROOT);
  WT_ROOT = path.dirname(a1.worktree.path);
  // Namespaced by the daemon's journal, like the plan folders (sambl-plans/<journal>/<run>).
  const planBranch = `sambl/plan/${path.basename(PLANS_ROOT)}/${RUN_A}`;
  record('per-repo-plan-branches', ra.branches.length === 2 && pApp.plan_branch === planBranch && pAcmeWeb.plan_branch === planBranch && pApp.base_branch === 'main' && pApp.forked_from === APP_MAIN && git(ACME_WEB, 'rev-parse', planBranch) === DEVELOP && git(APP, 'rev-parse', planBranch) === APP_MAIN && !gitOk(LIB, 'rev-parse', '--verify', '--quiet', `refs/heads/${planBranch}`).ok,
    ra.branches.map((b) => `${b.repo}: ${b.plan_branch} from ${b.base_branch}@${b.forked_from.slice(0, 8)} at ${b.worktree}`).join('; ') + '; capacitor-lib gets no plan branch');
  const planLayout = listDir(PLAN_A_ROOT).map((name) => `${name}${isLink(path.join(PLAN_A_ROOT, name)) ? ' (link)' : ''}`);
  const workerLayout = listDir(a1.worktree.path).map((name) => `${name}${isLink(path.join(a1.worktree.path, name)) ? ' (link)' : ''}`);
  const mirrorOk = (dir) => !isLink(path.join(dir, 'acme-web')) && !isLink(path.join(dir, 'acme-booking')) && isLink(path.join(dir, 'capacitor-lib')) && same(readlinkSync(path.join(dir, 'capacitor-lib')).replace(/^\\\\\?\\/, ''), LIB);
  record('mirror-layout', mirrorOk(PLAN_A_ROOT) && mirrorOk(a1.worktree.path) && a1.worktree.repos.length === 2 && a1.worktree.repos.every((r) => git(r.path, 'symbolic-ref', '--short', 'HEAD') === a1.worktree.branch),
    `plan root ${PLAN_A_ROOT}: [${planLayout.join(', ')}]; worker mirror ${a1.worktree.path}: [${workerLayout.join(', ')}]; worker repos on ${a1.worktree.branch}`);
  const workerApp = repoPath(a1, 'acme-booking');
  const workerAcmeWeb = repoPath(a1, 'acme-web');
  const wInstall = install(workerApp);
  const pInstall = install(pApp.worktree);
  record('file-dependency-resolves', wInstall.resolved === 'capacitor-lib' && pInstall.resolved === 'capacitor-lib' && wInstall.linked && pInstall.linked,
    `worker acme-booking: ${wInstall.how}, require('capacitor-lib') -> ${wInstall.resolved}; plan worktree acme-booking: ${pInstall.how}, -> ${pInstall.resolved}; both node_modules hold junctions to the sibling and to ${OUTSIDE}`);

  // A1's work; A2 (same repos) is queued behind it.
  commitIn(workerApp, { 'src/booking.js': "module.exports = (id) => `BK-${id}`;\n" }, 'A1: booking reference helper');
  commitIn(workerAcmeWeb, {
    'prisma/migrations/20260927120000_booking_ref/migration.sql': 'ALTER TABLE "Booking" ADD COLUMN "ref" TEXT;\n',
    'prisma/schema.prisma': 'model Booking {\n  id  Int    @id\n  ref String?\n}\n',
  }, 'A1: booking ref column');
  await addStage(RUN_A, 'A2: use the reference', ['acme-booking', 'acme-web']);
  await finishStage(RUN_A, 'A1: booking reference', a1);
  const tipApp = git(APP, 'rev-parse', planBranch);
  const tipAcmeWeb = git(ACME_WEB, 'rev-parse', planBranch);
  record('merged-per-repo', git(APP, 'log', '-1', '--format=%s', planBranch) === `merge ${a1.worktree.branch}` && git(ACME_WEB, 'log', '-1', '--format=%s', planBranch) === `merge ${a1.worktree.branch}` && git(ACME_WEB, 'rev-parse', 'develop') === DEVELOP && git(APP, 'rev-parse', 'main') === APP_MAIN,
    `acme-booking ${planBranch} -> ${tipApp.slice(0, 8)}, acme-web ${planBranch} -> ${tipAcmeWeb.slice(0, 8)}; develop and main not moved`);

  // ------------------------------------------------------------ 6a. the next isolated stage recycles the mirror
  const a2 = await waitFor('A2 running', () => liveAttempt(RUN_A, 'A2: use the reference'), 30_000);
  const recycledOk = a2.worktree.recycled && same(a2.worktree.path, a1.worktree.path) && a2.worktree.repos.every((r) => r.forked_from === (r.repo === 'acme-web' ? tipAcmeWeb : tipApp)) && existsSync(path.join(repoPath(a2, 'acme-booking'), 'src', 'booking.js')) && isLink(path.join(repoPath(a2, 'acme-booking'), 'node_modules', 'capacitor-lib')) && isLink(path.join(repoPath(a2, 'acme-booking'), 'node_modules', 'shared-cache'));
  record('sequential-isolated-recycles', recycledOk,
    `A2 ${a2.id} in ${a2.worktree.path} (A1's mirror: ${same(a2.worktree.path, a1.worktree.path)}), recycled=${!!a2.worktree.recycled}, on ${a2.worktree.branch}, forked from the plan tips; node_modules junctions kept: ${isLink(path.join(repoPath(a2, 'acme-booking'), 'node_modules', 'capacitor-lib'))}; worker folders under ${WT_ROOT}: [${listDir(WT_ROOT).join(', ')}]`);
  commitIn(repoPath(a2, 'acme-booking'), { 'index.js': "const ref = require('./src/booking');\nconsole.log(require('capacitor-lib').name, ref(1));\n" }, 'A2: print a booking reference');
  await finishStage(RUN_A, 'A2: use the reference', a2);

  // ------------------------------------------------------------ 4a. the last worker's mirror goes, links unfollowed
  const mirrorGone = await waitFor('A mirror removed', () => !exists(a1.worktree.path), 30_000, 500).catch(() => false);
  record('worker-mirror-removed', mirrorGone && worktreesOf(APP).every((p) => !p.toLowerCase().includes('sambl-worktrees')) && worktreesOf(ACME_WEB).every((p) => !p.toLowerCase().includes('sambl-worktrees')),
    `after the last stage the mirror ${a1.worktree.path} is ${exists(a1.worktree.path) ? 'still there' : 'removed'}; registered checkouts: acme-booking [${worktreesOf(APP).join(', ')}], acme-web [${worktreesOf(ACME_WEB).join(', ')}]`);
  guardedIntact('after-worker-mirror');

  // ------------------------------------------------------------ 3. landing preview and a local-only landing
  const pv = preview(RUN_A);
  const pvAcmeWeb = pv.repos.find((r) => r.repo === 'acme-web');
  const pvApp = pv.repos.find((r) => r.repo === 'acme-booking');
  const deployTrigger = pvAcmeWeb?.push_triggers.find((t) => t.file === '.github/workflows/deploy.yml');
  const migration = pvAcmeWeb?.pending_migrations.find((m) => m.path.includes('prisma/migrations/20260927120000_booking_ref'));
  const migrateWarning = pvAcmeWeb?.warnings.find((w) => /no prisma migrate step/.test(w));
  writeFileSync(path.join(outDir, 'e2e-preview.json'), JSON.stringify(pv, null, 2));
  record('preview-deploy-and-migration', deployTrigger?.class === 'deploy' && migration && !migration.applied_by && migrateWarning && /deploy\.yml/.test(pv.confirmation) && pvAcmeWeb.blocking.length === 0 && pvApp.blocking.length === 0 && pvApp.push_triggers.length === 0,
    `acme-web -> ${pvAcmeWeb?.base_branch}: triggers ${pvAcmeWeb?.push_triggers.map((t) => `${t.file} (${t.class}; ${t.evidence})`).join(', ')}; migrations ${pvAcmeWeb?.pending_migrations.map((m) => `${m.path} applied_by=${m.applied_by ?? 'none'}`).join(', ')}; warning "${migrateWarning}"; acme-booking -> ${pvApp?.base_branch}: ${pvApp?.files.join(', ')}; confirmation "${pv.confirmation}"`);
  const refsBefore = { acmeWeb: refs(ACME_WEB), app: refs(APP), lib: refs(LIB), remote: refs(REMOTE) };
  const acmeWebUser = { head: git(ACME_WEB, 'rev-parse', 'HEAD'), branch: git(ACME_WEB, 'symbolic-ref', '--short', 'HEAD'), status: git(ACME_WEB, 'status', '--porcelain') };
  const landed = await land(RUN_A, pv);
  const refsAfter = { acmeWeb: refs(ACME_WEB), app: refs(APP), lib: refs(LIB), remote: refs(REMOTE) };
  const changed = (a, b) => [...new Set([...Object.keys(a), ...Object.keys(b)])].filter((r) => a[r] !== b[r]).sort();
  const changedAcmeWeb = changed(refsBefore.acmeWeb, refsAfter.acmeWeb);
  const changedApp = changed(refsBefore.app, refsAfter.app);
  const onlyLocal = (list, base) => list.includes(`refs/heads/${base}`) && list.every((r) => r === `refs/heads/${base}` || r.startsWith('refs/heads/sambl/'));
  record('landing-moves-local-refs-only', landed.ok && onlyLocal(changedAcmeWeb, 'develop') && onlyLocal(changedApp, 'main') && refsAfter.acmeWeb['refs/heads/develop'] === pvAcmeWeb.plan_sha && refsAfter.app['refs/heads/main'] === git(APP, 'rev-parse', planBranch) && refsAfter.acmeWeb['refs/heads/master'] === refsBefore.acmeWeb['refs/heads/master'] && changed(refsBefore.lib, refsAfter.lib).length === 0,
    `run-land -> ${landed.ok ? 'ok' : landed.out}; acme-web refs changed: ${changedAcmeWeb.join(', ')}; acme-booking refs changed: ${changedApp.join(', ')}; capacitor-lib refs changed: ${changed(refsBefore.lib, refsAfter.lib).length}; master still ${refsAfter.acmeWeb['refs/heads/master'].slice(0, 8)}`);
  const remoteChanged = changed(refsBefore.remote, refsAfter.remote);
  const trackingChanged = changedAcmeWeb.filter((r) => r.startsWith('refs/remotes/'));
  record('bare-remote-unchanged', remoteChanged.length === 0 && trackingChanged.length === 0,
    `bare remote ${REMOTE}: ${Object.entries(refsAfter.remote).map(([r, s]) => `${r}=${s.slice(0, 8)}`).join(', ')} (${remoteChanged.length} changed); acme-web remote-tracking refs changed: ${trackingChanged.length}; nothing pushed`);
  const acmeWeb2 = { head: git(ACME_WEB, 'rev-parse', 'HEAD'), branch: git(ACME_WEB, 'symbolic-ref', '--short', 'HEAD'), status: git(ACME_WEB, 'status', '--porcelain') };
  record('user-checkouts-after-landing', JSON.stringify(acmeWeb2) === JSON.stringify(acmeWebUser) && git(APP, 'symbolic-ref', '--short', 'HEAD') === 'main' && existsSync(path.join(APP, 'src', 'booking.js')) && git(APP, 'status', '--porcelain') === '',
    `acme-web still on ${acmeWeb2.branch}@${acmeWeb2.head.slice(0, 8)}, status ${JSON.stringify(acmeWeb2.status)} (develop moved by update-ref); acme-booking main fast-forwarded in the user's checkout, status ${JSON.stringify(git(APP, 'status', '--porcelain'))}`);
  const planWtsGone = await waitFor('plan A worktrees removed', () => !exists(pApp.worktree) && !exists(pAcmeWeb.worktree), 15_000, 250).catch(() => false);
  record('plan-worktrees-removed-after-landing', planWtsGone && worktreesOf(APP).length === 0 && worktreesOf(ACME_WEB).length === 0,
    `plan worktrees ${exists(pApp.worktree) ? 'kept' : 'removed'} (acme-booking, with its node_modules junctions) / ${exists(pAcmeWeb.worktree) ? 'kept' : 'removed'} (acme-web); plan root now [${listDir(PLAN_A_ROOT).map((n) => `${n}${isLink(path.join(PLAN_A_ROOT, n)) ? ' (link)' : ''}`).join(', ')}]`);
  guardedIntact('after-landing');

  // ------------------------------------------------------------ 6b + 4. Main policy reuses the plan worktree; archive
  RUN_B = await createPlan('Main-policy follow-up', 'main');
  await addStage(RUN_B, 'B1: first', ['acme-booking']);
  const b1 = await waitFor('B1 running', () => liveAttempt(RUN_B, 'B1: first'), 30_000);
  const rb = await runOf(RUN_B);
  const pbApp = planOf(rb, 'acme-booking');
  const PLAN_B_ROOT = path.dirname(pbApp.worktree);
  const bInstall = install(pbApp.worktree);
  commitIn(pbApp.worktree, { 'b1.txt': 'b1\n' }, 'B1');
  await addStage(RUN_B, 'B2: second', ['acme-booking']);
  await finishStage(RUN_B, 'B1: first', b1);
  const b2 = await waitFor('B2 running', () => liveAttempt(RUN_B, 'B2: second'), 30_000);
  record('sequential-main-reuses-plan-worktree', same(b1.worktree.path, PLAN_B_ROOT) && same(b2.worktree.path, PLAN_B_ROOT) && same(repoPath(b2, 'acme-booking'), pbApp.worktree) && isLink(path.join(pbApp.worktree, 'node_modules', 'capacitor-lib')) && listDir(WT_ROOT).length === 0,
    `B1 and B2 both in ${PLAN_B_ROOT} (acme-booking checkout ${repoPath(b2, 'acme-booking')}, ${bInstall.how}); node_modules kept across stages: ${isLink(path.join(pbApp.worktree, 'node_modules', 'capacitor-lib'))}; worker folders created: [${listDir(WT_ROOT).join(', ')}]`);
  commitIn(pbApp.worktree, { 'b2.txt': 'b2\n' }, 'B2');
  await finishStage(RUN_B, 'B2: second', b2);
  const bLayout = listDir(PLAN_B_ROOT).map((n) => `${n}${isLink(path.join(PLAN_B_ROOT, n)) ? ' (link)' : ''}`);
  const archivedB = await archive(RUN_B);
  const bGone = await waitFor('plan B root removed', () => !exists(PLAN_B_ROOT), 15_000, 250).catch(() => false);
  record('archive-removes-plan-mirror', archivedB.ok && bGone && gitOk(APP, 'rev-parse', '--verify', '--quiet', `refs/heads/${pbApp.plan_branch}`).ok && worktreesOf(APP).length === 0,
    `archive ${RUN_B} (not landed) -> ${archivedB.ok ? 'ok' : archivedB.out}; plan root [${bLayout.join(', ')}] ${exists(PLAN_B_ROOT) ? 'kept' : 'removed'}; ${pbApp.plan_branch} kept (unlanded)`);
  guardedIntact('after-archive');

  // ------------------------------------------------------------ 5. low disk defers worktree creation
  RUN_C = await createPlan('Low disk', 'isolated');
  setFree(RESERVE + 100); // above the reserve, below reserve + 1.5 × a checkout
  await addStage(RUN_C, 'C1: after space is freed', ['acme-booking']);
  const lowItem = await waitFor('low-disk item', async () => (await attention('low-disk')).find((item) => item.run_id === RUN_C), 20_000);
  const cWaiting = (await attemptsOf(RUN_C, 'C1: after space is freed')).at(-1);
  const PLAN_C_ROOT = path.join(PLANS_ROOT, RUN_C);
  const nothingMade = planRefs(APP, RUN_C).length === 0 && !exists(path.join(PLAN_C_ROOT, 'acme-booking')) && listDir(WT_ROOT).length === 0;
  record('low-disk-defers', lowItem && lowItem.free_bytes === RESERVE + 100 && lowItem.needed_bytes > RESERVE + 100 && cWaiting && !cWaiting.agent_id && /Waiting for disk space/.test(cWaiting.exit_reason ?? '') && nothingMade,
    `item ${lowItem.id}: "${lowItem.label}" (free ${lowItem.free_bytes}, needed ${lowItem.needed_bytes}, reclaimable ${lowItem.worktrees?.length ?? 0}); attempt ${cWaiting?.id} waits: "${cWaiting?.exit_reason}"; no plan branch or worktree created: ${nothingMade}`);
  guardedIntact('after-low-disk');
  setFree(TIB);
  const freedAt = Date.now();
  const c1 = await waitFor('C1 running after space is freed', () => liveAttempt(RUN_C, 'C1: after space is freed'), 90_000, 1000);
  record('low-disk-resumes', c1 && (await attention('low-disk')).filter((i) => i.run_id === RUN_C).length === 0,
    `free space set to 1 TiB; C1 ${c1.id} started ${Math.round((Date.now() - freedAt) / 1000)} s later (periodic check, every 60 s) in ${c1.worktree.path}; low-disk item cleared`);

  // ------------------------------------------------------------ 4b. a held checkout, a restart, then archive
  const cApp = repoPath(c1, 'acme-booking');
  guardedIntact('after-c1-dispatch');
  install(cApp);
  guardedIntact('after-c1-install');
  commitIn(cApp, { 'c1.txt': 'c1\n' }, 'C1');
  mkdirSync(path.join(cApp, 'held'));
  const holder = spawn('powershell', ['-NoProfile', '-Command', 'Start-Sleep -Seconds 600'], { cwd: path.join(cApp, 'held'), stdio: 'ignore', windowsHide: true });
  await sleep(1500);
  await finishStage(RUN_C, 'C1: after space is freed', c1);
  await sleep(2000);
  const heldLeft = exists(c1.worktree.path);
  const heldEntries = heldLeft ? listDir(cApp) : [];
  record('held-mirror-left', true, `with a process inside ${cApp}\\held the mirror ${heldLeft ? `is left behind (acme-booking holds [${heldEntries.join(', ')}])` : 'was removed anyway'}`);
  guardedIntact('after-held-removal');
  killTree(holder.pid);
  await restartDaemon();
  // A serving daemon's startup sweep runs on the maintenance thread (sweep_soon), after it serves.
  await waitFor('startup sweep removed the C1 mirror', () => !exists(c1.worktree.path), 60_000).catch(() => {});
  const s = await snap();
  const stale = s.attention.find((item) => item.kind === 'stale-worktrees');
  record('restart-removes-residue', !exists(c1.worktree.path) && worktreesOf(APP).every((p) => !p.toLowerCase().includes('sambl-worktrees')),
    `after the restart the C1 mirror ${exists(c1.worktree.path) ? `still exists: [${listDir(c1.worktree.path).join(', ')}]` : 'is gone'}; stale-worktrees item: ${stale ? `${stale.label} ${JSON.stringify(stale.worktrees)}` : 'none'}`);
  guardedIntact('after-restart');
  const pcApp = planOf(await runOf(RUN_C), 'acme-booking');
  install(pcApp.worktree);
  const archivedC = await archive(RUN_C);
  const cGone = await waitFor('plan C root removed', () => !exists(PLAN_C_ROOT), 15_000, 250).catch(() => false);
  record('archive-after-restart', archivedC.ok && cGone, `archive ${RUN_C} after the restart (plan worktree with node_modules junctions) -> ${archivedC.ok ? 'ok' : archivedC.out}; plan root ${exists(PLAN_C_ROOT) ? `kept: [${listDir(PLAN_C_ROOT).join(', ')}]` : 'removed'}`);
  const archivedA = await archive(RUN_A);
  const aGone = await waitFor('plan A root removed', () => !exists(PLAN_A_ROOT), 15_000, 250).catch(() => false);
  record('archive-landed-plan', archivedA.ok && aGone && !gitOk(APP, 'rev-parse', '--verify', '--quiet', `refs/heads/${planBranch}`).ok && !gitOk(ACME_WEB, 'rev-parse', '--verify', '--quiet', `refs/heads/${planBranch}`).ok,
    `archive ${RUN_A} (landed) -> ${archivedA.ok ? 'ok' : archivedA.out}; plan root ${exists(PLAN_A_ROOT) ? 'kept' : 'removed'}; ${planBranch} deleted in acme-booking and acme-web`);
  guardedIntact('after-archives');

  // ------------------------------------------------------------ final: another restart, nothing left
  await restartDaemon();
  const s3 = await snap();
  const stale3 = s3.attention.find((item) => item.kind === 'stale-worktrees');
  const left = { worktrees: listDir(WT_ROOT), plans: listDir(PLANS_ROOT), app: worktreesOf(APP), acmeWeb: worktreesOf(ACME_WEB), lib: worktreesOf(LIB) };
  record('final-clean', left.worktrees.length === 0 && left.plans.length === 0 && left.app.length === 0 && left.acmeWeb.length === 0 && left.lib.length === 0 && !stale3,
    `after a second restart: ${WT_ROOT} [${left.worktrees.join(', ')}], ${PLANS_ROOT} [${left.plans.join(', ')}], extra checkouts ${JSON.stringify({ app: left.app, acmeWeb: left.acmeWeb, lib: left.lib })}, stale-worktrees item ${stale3 ? stale3.label : 'none'}`);
  guardedIntact('final');
  record('final-user-checkouts', git(ACME_WEB, 'symbolic-ref', '--short', 'HEAD') === 'master' && git(ACME_WEB, 'status', '--porcelain') === '' && git(APP, 'status', '--porcelain') === '' && git(LIB, 'status', '--porcelain') === '',
    `acme-web on master (develop ${git(ACME_WEB, 'log', '--format=%s', '-3', 'develop').split('\n').join(' / ')}), acme-booking on main (${git(APP, 'log', '--format=%s', '-4', 'main').split('\n').join(' / ')}), all clean; branches: acme-web [${git(ACME_WEB, 'for-each-ref', '--format=%(refname:short)', 'refs/heads/').split('\n').join(', ')}], acme-booking [${git(APP, 'for-each-ref', '--format=%(refname:short)', 'refs/heads/').split('\n').join(', ')}]`);
} catch (error) {
  record('script', false, `threw: ${error.stack ?? error.message}`);
} finally {
  writeFileSync(path.join(outDir, 'e2e-results.json'), JSON.stringify({ daemon: DAEMON, runs: { a: RUN_A, b: RUN_B, c: RUN_C }, results, calls }, null, 2));
  if (!process.env.SAMBL_E2E_KEEP) {
    stopAll();
    await sleep(1000);
    removeNoFollow(SCRATCH);
    for (const dir of [WT_ROOT, PLANS_ROOT]) if (dir && exists(dir) && listDir(dir).length === 0) rmdirSync(dir);
  }
}

async function baseItemsFor(run) {
  return (await attention('base-branch')).filter((item) => item.run_id === run);
}

const failures = results.filter((r) => !r.pass);
console.log(`\n${results.length - failures.length}/${results.length} passed`);
process.exit(failures.length ? 1 : 0);
