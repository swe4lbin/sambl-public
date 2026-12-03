// End-to-end check of subplans, workspace names and workspace knowledge against a real, isolated
// daemon with fake agents, driven through the CLI and a real browser (Chrome via playwright-core).
// Run after `cargo build -p sambl-daemon -p sambl-cli` and `pnpm build`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-subplans-knowledge-e2e.mjs
// It copies the binaries into %TEMP%/sambl-subplans-e2e, makes scratch Git repos, starts its own
// daemon on SAMBL_E2E_PORT (default 4671, never 4499) with a fake agent (built with rustc) standing
// in for `claude` and `omp`. The fake agent records its argv and SAMBL_* ids in argv/, which is how
// worker briefs and orchestrator contexts are checked. Workers are finished by hand (commit in the
// worker's worktree, then `worker-done`).
// Checks: a parent with three subplans, one waiting for a sibling (starts only after it finishes),
// aggregated progress in `plan list` and the UI, cycle and depth refusals, archive/restore of the
// parent, workspace rename across a restart, naming a new workspace with `sambl up --name` and the
// UI's Name field, renaming a plan in the UI, a worker's knowledge proposal reviewed in the UI
// (badge, panel, accept, reject), the entry in a new worker's brief and in orchestrator contexts
// (with the Workspace: line) before and after a daemon restart, and a flat plan beside the family.
// Output: docs/verification/subplans-e2e/ (VERIFY_OUT=<dir> writes elsewhere).
import { chromium } from 'playwright-core';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, openSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch, freePort, uiQuery } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/subplans-e2e');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4671);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const TEMP = process.env.TEMP ?? process.env.TMP;
const SCRATCH = path.join(TEMP, 'sambl-subplans-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const ARGV = path.join(SCRATCH, 'argv');
const REPO = path.join(SCRATCH, 'acme');
const REPO_UP = path.join(SCRATCH, 'upnamed');
const REPO_UI = path.join(SCRATCH, 'uinamed');
const DATA = path.join(SCRATCH, 'data');
// The UI server's port is picked up front: the daemon must list its origin in SAMBL_ALLOWED_ORIGINS.
const UI_ORIGIN = `http://127.0.0.1:${await freePort()}`;
const WT_ROOT = path.join(SCRATCH, 'wt');
const GIT_ID = ['-c', 'user.name=subplans-e2e', '-c', 'user.email=subplans-e2e@example.invalid'];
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
const fakeAgents = () => psJson(`Get-CimInstance Win32_Process | Where-Object { ($_.Name -eq 'claude.exe' -or $_.Name -eq 'omp.exe') -and $_.ExecutablePath -like '*sambl-subplans-e2e*' } | Select-Object ProcessId`);
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* already gone */ } };
const stopDaemon = () => { for (const pid of daemonPids()) killTree(pid); for (const p of fakeAgents()) killTree(p.ProcessId); };

/**
 * A session that never exits on its own. It records its arguments and Sambl ids in E2E_ARGV_DIR
 * (fields separated by U+001E), so briefs and system prompts passed on the command line can be read.
 */
const FAKE_AGENT = `use std::io::{BufRead, Write};
/// The input box the daemon types into: Claude Code's ruled box with
/// its prompt marker (omp's "claude" composer looks the same).
const SAMBL_BOX: &str = "\\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\r\\n\\u{276F} \\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}";
fn main() {
    if let Ok(dir) = std::env::var("E2E_ARGV_DIR") {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let mut text = String::new();
        for key in ["SAMBL_RUN_ID", "SAMBL_AGENT_ID", "SAMBL_ATTEMPT_ID"] {
            text.push_str(&format!("{}={}\\u{1e}", key, std::env::var(key).unwrap_or_default()));
        }
        for arg in std::env::args() { text.push_str(&arg); text.push('\\u{1e}'); }
        let _ = std::fs::write(format!("{}/{}-{}.txt", dir, nanos, std::process::id()), text);
    }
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
/** Every recorded launch: { file, at, run, agent, attempt, args, text }. */
function launches() {
  if (!existsSync(ARGV)) return [];
  return readdirSync(ARGV).sort().map((file) => {
    const parts = readFileSync(path.join(ARGV, file), 'utf8').split('\u001e');
    const env = Object.fromEntries(parts.slice(0, 3).map((kv) => [kv.slice(0, kv.indexOf('=')), kv.slice(kv.indexOf('=') + 1)]));
    const args = parts.slice(3, -1);
    return { file, at: Number(BigInt(file.split('-')[0]) / 1_000_000n), run: env.SAMBL_RUN_ID, agent: env.SAMBL_AGENT_ID, attempt: env.SAMBL_ATTEMPT_ID, args, text: args.join('\n') };
  });
}
const orchestratorLaunches = () => launches().filter((l) => !l.attempt && /--append-system-prompt|--system-prompt/.test(l.text) && /Sambl orchestrator/.test(l.text));
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_')));
function startDaemon() {
  const env = cleanEnv();
  const pathKey = Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH';
  env[pathKey] = `${FAKEBIN};C:\\Windows\\System32;${env[pathKey]}`;
  env.SAMBL_DATA_DIR = DATA;
  env.SAMBL_ALLOWED_ORIGINS = UI_ORIGIN;
  env.SAMBL_CLAUDE_BIN = path.join(FAKEBIN, 'claude.exe');
  env.SAMBL_WORKTREE_ROOT = WT_ROOT;
  assertIsolatedDaemonEnv(env);
  env.E2E_ARGV_DIR = ARGV;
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
async function restartDaemon() {
  stopDaemon();
  await waitFor('daemon stopped', async () => daemonPids().length === 0, 15_000);
  startDaemon();
  await waitFor('daemon restarted', async () => (await snap()).cursor !== undefined, 30_000);
}

/** Run the CLI against the test daemon. Returns { ok, out }. */
function sb(args, extraEnv = {}, input) {
  try {
    const out = execFileSync(path.join(BIN, 'sambl.exe'), args, { env: { ...cleanEnv(), SAMBL_DAEMON_URL: DAEMON, SAMBL_DATA_DIR: DATA, ...extraEnv }, encoding: 'utf8', input, stdio: [input == null ? 'ignore' : 'pipe', 'pipe', 'pipe'] });
    return { ok: true, out: out.trim() };
  } catch (error) {
    return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() };
  }
}
/**
 * A restart brings every agent pane back asleep (docs/c4.md, "Sleeping panes"): wake the
 * orchestrators of `runIds` with a fresh conversation, which launches with the context of now.
 */
async function wakeOrchestratorsFresh(runIds) {
  const panes = (await snap()).panes.filter((p) => runIds.includes(p.run_id) && /^orchestrator/.test(p.title) && p.sleeping);
  for (const pane of panes) await rpc({ kind: 'pane-wake', pane_id: pane.id, fresh: true });
  return panes.length;
}

async function rpc(params) {
  const res = await authFetch(DATA)(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json();
  return body.error ? { ok: false, out: JSON.stringify(body.error) } : { ok: true, out: JSON.stringify(body.result) };
}
const git = (cwd, ...args) => execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
const same = (a, b) => path.resolve(a).toLowerCase() === path.resolve(b).toLowerCase();
const wsKey = (dir) => `root:${path.resolve(dir).replaceAll('\\', '/').replace(/\/+$/, '').toLowerCase()}`;
const firstWord = (out) => (out.match(/\b(run-\d+)\b/) ?? [])[1];

function initRepo(dir, files) {
  mkdirSync(dir, { recursive: true });
  git(dir, 'init', '-q', '-b', 'main');
  git(dir, 'config', 'user.name', 'subplans-e2e');
  git(dir, 'config', 'user.email', 'subplans-e2e@example.invalid');
  git(dir, 'config', 'core.autocrlf', 'false');
  for (const [file, body] of Object.entries(files)) {
    mkdirSync(path.dirname(path.join(dir, file)), { recursive: true });
    writeFileSync(path.join(dir, file), body);
  }
  git(dir, 'add', '.');
  git(dir, 'commit', '-q', '-m', 'init');
}

// ---------------------------------------------------------------- setup
log(`scratch ${SCRATCH}, daemon ${DAEMON}, binaries from ${BIN_SRC}`);
stopDaemon();
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, ARGV, WT_ROOT]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'claude.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'claude.exe'), path.join(FAKEBIN, 'omp.exe'));
initRepo(REPO, { 'README.md': '# acme\n', 'local-dev/dev.cjs': '// starts the local stack\n' });
initRepo(REPO_UP, { 'README.md': '# up named\n' });
initRepo(REPO_UI, { 'README.md': '# ui named\n' });

startDaemon();
await waitFor('daemon', async () => (await snap()).cursor !== undefined, 30_000);

const SETTINGS = { granularity: 'balanced', worker_assignment: 'fresh', start_policy: 'auto', worktree_policy: 'isolated', keep_completed_workers: false, agent_cli: 'claude' };
async function createPlan(title, extra = []) {
  const made = sb(['plan', 'create', '--title', title, '--root', REPO, ...extra]);
  const id = made.ok ? firstWord(made.out) : null;
  if (!id) throw new Error(`plan create ${title}: ${made.out}`);
  const set = await rpc({ kind: 'run-set-settings', run_id: id, settings: SETTINGS });
  if (!set.ok) throw new Error(`settings ${title}: ${set.out}`);
  return id;
}
async function addStage(run, title, spec = title) {
  const added = await rpc({ kind: 'plan-add-stage', run_id: run, stage_kind: 'implementor', title, spec, after: null, as_proposed: false, parallel_group: null, repos: [] });
  if (!added.ok) throw new Error(`plan add ${title}: ${added.out}`);
}
const runOf = async (id) => (await snap()).runs.find((r) => r.id === id);
const attemptsOf = async (run, title) => {
  const s = await snap();
  const ids = s.stages.filter((x) => x.title === title).map((x) => x.id);
  return s.attempts.filter((a) => a.run_id === run && ids.includes(a.stage_id)).sort((a, b) => a.number - b.number);
};
const liveAttempt = async (run, title) => (await attemptsOf(run, title)).find((a) => a.status === 'running' && a.agent_id && a.worktree);
const stageStatus = async (run, title) => {
  const s = await snap();
  const r = s.runs.find((x) => x.id === run);
  return s.stages.find((x) => r.pipeline.stages.includes(x.id) && x.title === title)?.status;
};
async function finishWorker(run, attempt, file) {
  writeFileSync(path.join(attempt.worktree.path, file), `${run} ${attempt.id}\n`);
  git(attempt.worktree.path, 'add', '-A');
  git(attempt.worktree.path, ...GIT_ID, 'commit', '-q', '-m', `${attempt.id}: ${file}`);
  const done = await rpc({ kind: 'worker-done', run_id: run, attempt_id: attempt.id, agent_id: attempt.agent_id, outcome: 'succeeded', summary: `wrote ${file}` });
  if (!done.ok) throw new Error(`worker-done ${attempt.id}: ${done.out}`);
}
const planJson = () => { const out = sb(['plan', 'list', '--root', REPO, '--json']); return JSON.parse(out.out.slice(out.out.indexOf('['))); };
const workerEnv = (attempt) => ({ SAMBL_RUN_ID: attempt.run_id, SAMBL_AGENT_ID: attempt.agent_id, SAMBL_ATTEMPT_ID: attempt.id });
const wsSettings = async (dir) => (await snap()).workspace_settings?.find((w) => w.workspace_id === wsKey(dir));

// ---------------------------------------------------------------- browser
const MIME = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml' };
const server = createServer(async (req, res) => {
  try {
    let p = decodeURIComponent(new URL(req.url, 'http://x').pathname);
    if (p === '/') p = '/index.html';
    const data = await readFile(path.join(root, 'dist', p.slice(1)));
    res.writeHead(200, { 'content-type': MIME[path.extname(p)] ?? 'application/octet-stream' });
    res.end(data);
  } catch { res.writeHead(404); res.end(); }
});
await new Promise((r) => server.listen(Number(new URL(UI_ORIGIN).port), '127.0.0.1', r));
const base = `${UI_ORIGIN}/?daemon=${DAEMON}&${uiQuery(DATA)}`;
const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
const context = await browser.newContext({ reducedMotion: 'reduce', viewport: { width: 1360, height: 900 } });
const page = await context.newPage();
const errors = [];
page.on('pageerror', (error) => errors.push(error.message));
page.on('console', (message) => { if (message.type() === 'error' && !/Failed to load resource|ERR_CONNECTION_REFUSED|net::ERR/.test(message.text())) errors.push(`console: ${message.text()}`); });
const shot = (name, selector) => (selector ? page.locator(selector).first() : page).screenshot({ path: path.join(outDir, `${name}.png`) });
const sidebarShot = async (name) => {
  const box = await page.locator('#sidebar, .side').first().boundingBox();
  await page.screenshot({ path: path.join(outDir, `${name}.png`), clip: { x: box.x, y: box.y, width: box.width, height: Math.min(box.height, 700) } });
};
async function home() {
  await page.keyboard.press('Control+Shift+D');
  await page.waitForSelector('.home', { timeout: 10_000 });
}
/** Open a workspace group in the sidebar (by its label) unless its plans are already listed. */
async function openWorkspace(label, runId) {
  const row = page.locator(`.side [data-plan="${runId}"]`);
  if (await row.count()) return;
  await page.locator('.side button.ws').filter({ has: page.locator(`.t:text-is("${label}")`) }).first().click();
  await row.first().waitFor({ timeout: 10_000 });
}
async function selectPlan(label, runId) {
  await openWorkspace(label, runId);
  await page.locator(`.side [data-plan="${runId}"] .plan-item`).first().click();
  await page.waitForSelector('.orch-title-row', { timeout: 10_000 });
}
/** Run one check group; a thrown error records a failure with a screenshot and continues. */
async function step(id, fn) {
  try { await fn(); } catch (error) {
    record(id, false, `error: ${error.message.split('\n')[0]}`);
    try { await shot(`fail-${id}`); } catch { /* browser gone */ }
  }
}

let P; let A; let B; let C; let H;
try {
  await page.goto(base);
  await page.waitForSelector('.side', { timeout: 20_000 });

  // ------------------------------------------------------------ 1. a parent with three subplans, B waits for A
  await step('family-created', async () => {
    P = await createPlan('Acme Admin');
    A = await createPlan('Admin API', ['--parent', P]);
    B = await createPlan('Admin UI', ['--parent', P, '--wait-for', A]);
    C = await createPlan('Admin docs', ['--parent', P]);
    H = await createPlan('Hotfix');
    const s = await snap();
    const byId = Object.fromEntries(s.runs.map((r) => [r.id, r]));
    record('family-created', byId[A].parent === P && byId[B].parent === P && byId[C].parent === P && !byId[P].parent && !byId[H].parent
      && byId[B].waits?.length === 1 && byId[B].waits[0].run_id === A && !byId[B].waits[0].released_at && (byId[H].waits ?? []).length === 0,
      `P=${P} children ${A},${B},${C}; ${B}.waits=${JSON.stringify(byId[B].waits)}; flat plan ${H} (parent ${byId[H].parent ?? 'none'})`);
  });

  let a1; let c1; let h1;
  await step('wait-holds', async () => {
    await addStage(A, 'API: endpoints');
    await addStage(B, 'UI: screens');
    await addStage(C, 'Docs: readme');
    await addStage(H, 'Hotfix: patch');
    [a1, c1, h1] = await waitFor('A1, C1 and H1 running', async () => {
      const x = await liveAttempt(A, 'API: endpoints'); const y = await liveAttempt(C, 'Docs: readme'); const z = await liveAttempt(H, 'Hotfix: patch');
      return x && y && z && [x, y, z];
    }, 40_000);
    // Give the scheduler several passes: B must stay undispatched while A runs.
    await sleep(6_000);
    const bAttempts = await attemptsOf(B, 'UI: screens');
    const bStatus = await stageStatus(B, 'UI: screens');
    record('wait-holds', bAttempts.length === 0 && bStatus === 'queued', `with ${A}/${a1.id} running for 6 s: ${B} has ${bAttempts.length} attempts, stage ${bStatus}; ${C}/${c1.id} (no wait) and flat ${H}/${h1.id} run`);
    // A manual Start can't bypass the wait.
    const s = await snap();
    const bStage = s.stages.find((x) => s.runs.find((r) => r.id === B).pipeline.stages.includes(x.id));
    const start = sb(['plan', 'update', '--run', B, '--stage', bStage.id, '--status', 'running']);
    await sleep(1_500);
    const after = await attemptsOf(B, 'UI: screens');
    record('manual-start-refused-while-waiting', !start.ok && after.length === 0 && /wait/i.test(start.out), `plan update --status running on ${B}/${bStage.id}: ${start.ok ? `accepted! ${start.out}` : start.out.split('\n').pop()}; attempts ${after.length}`);
  });

  await step('cli-tree-waiting', async () => {
    const tree = sb(['plan', 'list', '--root', REPO]);
    writeFileSync(path.join(outDir, 'plan-list-waiting.txt'), `${tree.out}\n`);
    const lines = tree.out.split('\n');
    const bLine = lines.find((l) => l.includes(`${B} `)) ?? '';
    const pLine = lines.find((l) => l.startsWith(`${P} `)) ?? '';
    const json = planJson();
    const pj = json.find((r) => r.id === P);
    const bj = json.find((r) => r.id === B);
    record('cli-tree-waiting', /^\s+/.test(bLine) && /waiting/.test(bLine) && bLine.includes(A) && /3 subplans/.test(pLine) && bj?.waiting === true && pj?.aggregate?.total === 3 && pj?.aggregate?.done === 0 && JSON.stringify(pj?.children) === JSON.stringify([A, B, C]),
      `parent: "${pLine.trim()}"; B: "${bLine.trim()}"; json aggregate ${JSON.stringify(pj?.aggregate)}, children ${JSON.stringify(pj?.children)}, B.waiting=${bj?.waiting}`);
  });

  await step('ui-tree-waiting', async () => {
    await page.reload();
    await page.waitForSelector('.side');
    await openWorkspace('acme', P);
    await page.waitForSelector(`[role="group"][aria-label="Subplans of Acme Admin"]`, { timeout: 10_000 });
    const titles = await page.locator(`.side .plan-slot:has([data-plan="${P}"]) .plan-item .t`).allTextContents();
    const count = await page.locator(`.side [data-plan="${P}"] .plan-count`).first().textContent();
    const note = await page.locator(`.side .plan-wait-note`).allTextContents();
    const flatFamily = await page.locator(`.side .plan-slot:has([data-plan="${H}"])`).evaluate((slot) => slot.querySelectorAll('.plan-caret, .plan-children, .plan-wait-note').length);
    record('ui-tree-waiting', titles.join('|') === 'Acme Admin|Admin API|Admin UI|Admin docs' && count === '0/3' && note.join('|') === 'Waiting for Admin API' && flatFamily === 0,
      `sidebar ${titles.join(' > ')}; parent count ${count}; notes ${note.join('|')}; flat plan family elements ${flatFamily}`);
    await sidebarShot('01-sidebar-tree-waiting');
    await home();
    const card = page.locator(`.plan-card[data-plan="${P}"]`);
    await card.waitFor({ timeout: 10_000 });
    const group = await card.locator('.plan-card-group').textContent();
    const subs = await card.locator('.plan-card-sub').evaluateAll((items) => items.map((item) => `${item.querySelector('.plan-card-sub-t').textContent}: ${item.querySelector('.plan-card-sub-s').textContent}`));
    const cardCount = await card.locator('.plan-card-count').textContent();
    record('ui-home-parent-card', /3 subplans/.test(group) && /waiting/.test(group) && subs.includes('Admin UI: Waiting for Admin API'), `count ${cardCount}; ${group}; ${subs.join(', ')}`);
    await card.scrollIntoViewIfNeeded();
    const box = await card.boundingBox();
    await page.screenshot({ path: path.join(outDir, '02-home-parent-card-waiting.png'), clip: { x: box.x - 8, y: box.y - 8, width: box.width + 16, height: box.height + 16 } });
    await selectPlan('acme', B);
    await page.waitForSelector('.orch-family');
    const family = await page.locator('.orch-family').textContent();
    const status = await page.locator('.orch-meta .orch-status').textContent();
    const crumb = await page.locator('.crumb').first().textContent();
    record('ui-plan-waiting', status === 'Waiting' && family.includes('Waiting for Admin API') && crumb.includes('Acme Admin›Admin UI'), `crumb "${crumb}"; status ${status}; ${family}`);
    await shot('03-plan-waiting-subplan');
    // The step's Start button while the plan waits: what the UI offers and what a click does.
    const startButton = page.locator('#plan-panel button:text-is("Start"), .orch-plan button:text-is("Start")').first();
    const offered = await startButton.count();
    const disabled = offered ? await startButton.isDisabled() : null;
    let shown = '';
    if (offered && !disabled) {
      await startButton.click();
      await page.waitForTimeout(2_000);
      shown = (await page.locator('[role="alert"]').allTextContents()).join(' | ');
      await shot('03b-plan-waiting-start-clicked');
    }
    const after = await attemptsOf(B, 'UI: screens');
    record('ui-start-while-waiting', after.length === 0, `Start button offered ${offered > 0}, disabled ${disabled}; after a click: ${after.length} attempts, alert "${shown || 'none'}"`);
  });

  // ------------------------------------------------------------ 2. A finishes, B starts only then
  let b1;
  await step('wait-releases-after-sibling', async () => {
    await finishWorker(A, a1, 'api.txt');
    const aDone = await waitFor('A1 attempt finished', async () => (await attemptsOf(A, 'API: endpoints')).find((x) => x.id === a1.id && x.finished_at));
    b1 = await waitFor('B1 running', async () => liveAttempt(B, 'UI: screens'), 30_000);
    const rb = await runOf(B);
    const released = rb.waits?.[0]?.released_at;
    const notice = (await snap()).messages.find((m) => m.run_id === B && (m.message_type === 'plan_wait_released' || /plan_wait_released/.test(JSON.stringify(m))));
    record('wait-releases-after-sibling', Number(b1.started_at) >= Number(aDone.finished_at) && Number(released) >= Number(aDone.finished_at) && Number(b1.started_at) >= Number(released),
      `A1 finished ${aDone.finished_at}, wait released ${released}, B1 (${b1.id}) started ${b1.started_at} (+${Number(b1.started_at) - Number(aDone.finished_at)} ms)`);
    record('wait-release-notice', !!notice, notice ? `message to ${notice.to ?? '?'}: ${(notice.subject ?? notice.body ?? '').toString().slice(0, 140)}` : 'no plan_wait_released message for B');
  });

  await step('aggregate-progress', async () => {
    await finishWorker(C, c1, 'docs.txt');
    await waitFor('C1 done', async () => (await stageStatus(C, 'Docs: readme')) === 'done');
    const tree = sb(['plan', 'list', '--root', REPO]);
    writeFileSync(path.join(outDir, 'plan-list-progress.txt'), `${tree.out}\n`);
    const pLine = tree.out.split('\n').find((l) => l.startsWith(`${P} `)) ?? '';
    const pj = planJson().find((r) => r.id === P);
    record('cli-aggregate', pj?.aggregate?.done === 2 && pj?.aggregate?.total === 3 && pj?.aggregate?.percent === 67 && /2\/3/.test(pLine),
      `"${pLine.trim()}"; json ${JSON.stringify(pj?.aggregate)}`);
    await page.waitForFunction((id) => document.querySelector(`.side [data-plan="${id}"] .plan-count`)?.textContent === '2/3', P, { timeout: 15_000, polling: 250 });
    const count = await page.locator(`.side [data-plan="${P}"] .plan-count`).first().textContent();
    await home();
    const card = page.locator(`.plan-card[data-plan="${P}"]`);
    const cardCount = await card.locator('.plan-card-count').textContent();
    const group = await card.locator('.plan-card-group').textContent();
    record('ui-aggregate', count === '2/3' && cardCount.startsWith('2/3') && /1 running/.test(group), `sidebar ${count}; card ${cardCount}; ${group}`);
    await sidebarShot('04-sidebar-aggregate');
    const box = await card.boundingBox();
    await page.screenshot({ path: path.join(outDir, '05-home-parent-card-progress.png'), clip: { x: box.x - 8, y: box.y - 8, width: box.width + 16, height: box.height + 16 } });
  });

  // ------------------------------------------------------------ 3. cycles and depth are refused
  await step('cycle-refused', async () => {
    const direct = sb(['plan', 'edit', '--run', A, '--wait-for', B]);
    const cToB = sb(['plan', 'edit', '--run', C, '--wait-for', B]);
    const threeWay = sb(['plan', 'edit', '--run', A, '--wait-for', C]);
    const aWaits = (await runOf(A)).waits ?? [];
    record('cycle-refused', !direct.ok && cToB.ok && !threeWay.ok && aWaits.length === 0 && /cycle/i.test(direct.out + threeWay.out),
      `A->B: ${direct.ok ? 'accepted!' : direct.out.split('\n').pop()}; C->B: ${cToB.ok ? 'ok' : cToB.out}; A->C (A->C->B->A): ${threeWay.ok ? 'accepted!' : threeWay.out.split('\n').pop()}; A.waits ${JSON.stringify(aWaits)}`);
    const cleared = sb(['plan', 'edit', '--run', C, '--wait-for', '']);
    const cWaits = (await runOf(C)).waits ?? [];
    record('wait-cleared', cleared.ok && cWaits.length === 0, `plan edit --run ${C} --wait-for "" -> ${cleared.ok ? 'ok' : cleared.out}; waits ${JSON.stringify(cWaits)}`);
  });
  await step('depth-refused', async () => {
    const grand = sb(['plan', 'create', '--title', 'Too deep', '--parent', A]);
    const parentAsChild = sb(['plan', 'edit', '--run', P, '--parent', H]);
    const self = sb(['plan', 'edit', '--run', H, '--parent', H]);
    const tooDeep = (await snap()).runs.filter((r) => r.title === 'Too deep');
    record('depth-refused', !grand.ok && !parentAsChild.ok && !self.ok && tooDeep.length === 0 && !(await runOf(P)).parent,
      `grandchild: ${grand.out.split('\n').pop()}; parent under ${H}: ${parentAsChild.out.split('\n').pop()}; own parent: ${self.out.split('\n').pop()}`);
  });

  // ------------------------------------------------------------ 4. archive and restore the parent
  await step('archive-restore-parent', async () => {
    const archived = sb(['plan', 'archive', '--run', P]);
    await addStage(C, 'Docs: changelog');
    await sleep(5_000);
    const s = await snap();
    const flags = Object.fromEntries([P, A, B, C].map((id) => [id, !!s.runs.find((r) => r.id === id).archived]));
    const c2Attempts = await attemptsOf(C, 'Docs: changelog');
    const listed = sb(['plan', 'list', '--root', REPO]).out;
    await page.waitForFunction((id) => !document.querySelector(`.side [data-plan="${id}"]`), P, { timeout: 10_000, polling: 250 }).catch(() => null);
    const inSidebar = await page.locator(`.side [data-plan="${P}"], .side [data-plan="${C}"]`).count();
    await sidebarShot('06-sidebar-parent-archived');
    record('archive-parent', archived.ok && flags[P] && !flags[A] && !flags[B] && !flags[C] && c2Attempts.length === 0 && inSidebar === 0,
      `archive ${archived.ok ? 'ok' : archived.out}; archived flags ${JSON.stringify(flags)}; new stage in ${C} while the parent is archived: ${c2Attempts.length} attempts; group rows in the sidebar ${inSidebar}; plan list:\n${listed}`);
    const restored = sb(['plan', 'restore', '--run', P]);
    const c2 = await waitFor('C2 dispatched after restore', async () => liveAttempt(C, 'Docs: changelog'), 30_000).catch(() => null);
    await page.locator(`.side [data-plan="${P}"]`).first().waitFor({ timeout: 10_000 }).catch(() => null);
    const back = await page.locator(`.side .plan-slot:has([data-plan="${P}"]) .plan-item .t`).allTextContents();
    record('restore-parent', restored.ok && !!c2 && !(await runOf(P)).archived && back.join('|') === 'Acme Admin|Admin API|Admin UI|Admin docs',
      `restore ${restored.ok ? 'ok' : restored.out}; ${C} "Docs: changelog" ${c2 ? `dispatched as ${c2.id}` : 'not dispatched'}; sidebar ${back.join(' > ')}`);
    if (c2) await finishWorker(C, c2, 'changelog.txt');
  });

  // ------------------------------------------------------------ 5. workspace rename survives a restart
  const WS_NAME = 'Acme Workspace';
  await step('workspace-rename', async () => {
    const renamed = sb(['workspace', 'rename', '--root', REPO, '--name', WS_NAME]);
    const shown = sb(['workspace', 'show', '--root', REPO]);
    const settings = await wsSettings(REPO);
    record('workspace-rename', renamed.ok && settings?.display_name === WS_NAME && shown.out.includes(WS_NAME) && (await runOf(P)).root && same((await runOf(P)).root, REPO),
      `rename ${renamed.ok ? 'ok' : renamed.out}; display_name ${settings?.display_name}; show: ${shown.out.split('\n').slice(0, 3).join(' | ')}`);
    await page.locator(`.side button.ws .t:text-is("${WS_NAME}")`).first().waitFor({ timeout: 10_000 });
  });
  await step('restart-keeps-name-and-family', async () => {
    const before = await snap();
    await restartDaemon();
    const after = await snap();
    const fam = (s) => JSON.stringify(s.runs.filter((r) => [P, A, B, C, H].includes(r.id)).map((r) => ({ id: r.id, parent: r.parent ?? null, waits: r.waits ?? [], archived: !!r.archived, title: r.title })));
    const settings = await wsSettings(REPO);
    const listJson = planJson();
    record('restart-keeps-name-and-family', settings?.display_name === WS_NAME && fam(before) === fam(after) && listJson.every((r) => r.workspace_name === WS_NAME),
      `after restart: display_name ${settings?.display_name}; family unchanged ${fam(before) === fam(after)}; plan list workspace_name ${[...new Set(listJson.map((r) => r.workspace_name))].join(',')}`);
    await page.reload();
    await page.waitForSelector('.side');
    await page.locator(`.side button.ws .t:text-is("${WS_NAME}")`).first().waitFor({ timeout: 15_000 });
    await openWorkspace(WS_NAME, P);
    const crumbRun = await page.locator(`.side [data-plan="${P}"]`).count();
    record('ui-workspace-name-after-restart', crumbRun > 0, `sidebar lists "${WS_NAME}" with its plans after the restart`);
    await sidebarShot('07-sidebar-renamed-workspace');
  });

  // ------------------------------------------------------------ 6. naming a new workspace
  await step('up-name', async () => {
    const up = sb(['up', '--root', REPO_UP, '--name', 'Named via up'], { SAMBL_OMP_BIN: path.join(FAKEBIN, 'omp.exe') });
    const settings = await wsSettings(REPO_UP);
    const run = (await snap()).runs.find((r) => same(r.root ?? '', REPO_UP));
    const again = sb(['up', '--root', REPO, '--name', 'Not a rename'], { SAMBL_OMP_BIN: path.join(FAKEBIN, 'omp.exe') });
    const kept = await wsSettings(REPO);
    record('up-name-new-workspace', up.ok && settings?.display_name === 'Named via up' && run?.title === 'Named via up',
      `up: ${up.out.split('\n')[0]}; workspace display_name ${settings?.display_name}; plan title ${run?.title}`);
    record('up-name-existing-workspace-kept', again.ok && kept?.display_name === WS_NAME, `up --name "Not a rename" on the renamed workspace: display_name still ${kept?.display_name}`);
  });
  await step('ui-create-workspace-name', async () => {
    await page.getByRole('button', { name: 'New workspace' }).last().click();
    await page.waitForSelector('.wsform');
    await page.locator('.wsform-f input').first().fill(REPO_UI);
    const nameInput = page.locator('.wsform-f:has-text("Name") input').first();
    await nameInput.fill('Named in UI');
    await page.waitForTimeout(800);
    await shot('08-create-workspace-name', '.wsform');
    await page.locator('.wsform button:has-text("Create")').click();
    const settings = await waitFor('UI workspace named', async () => { const w = await wsSettings(REPO_UI); return w?.display_name && w; }, 15_000).catch(() => null);
    const run = (await snap()).runs.find((r) => same(r.root ?? '', REPO_UI));
    await page.locator(`.side button.ws .t:text-is("Named in UI")`).first().waitFor({ timeout: 10_000 }).catch(() => null);
    const label = await page.locator(`.side button.ws .t:text-is("Named in UI")`).count();
    record('ui-create-workspace-name', settings?.display_name === 'Named in UI' && !!run && label > 0, `display_name ${settings?.display_name}; plan "${run?.title}"; sidebar label shown ${label > 0}`);
    await sidebarShot('09-sidebar-ui-named-workspace');
  });
  await step('ui-rename-plan', async () => {
    await selectPlan(WS_NAME, C);
    await page.locator('.orch-rename').first().click();
    const input = page.locator('.orch-rename-input');
    await input.fill('');
    await input.press('Enter');
    await page.waitForSelector('.orch-rename-form .settings-error', { timeout: 5_000 });
    const refusal = await page.locator('.orch-rename-form .settings-error').textContent();
    await shot('10-rename-plan-empty-refused', '.orch-title-row');
    await input.fill('Admin docs v2');
    await input.press('Enter');
    const renamed = await waitFor('plan renamed', async () => (await runOf(C)).title === 'Admin docs v2', 10_000).catch(() => false);
    await page.waitForFunction((id) => document.querySelector(`.side [data-plan="${id}"] .t`)?.textContent === 'Admin docs v2', C, { timeout: 10_000, polling: 250 }).catch(() => null);
    const sideTitle = await page.locator(`.side [data-plan="${C}"] .t`).first().textContent();
    record('ui-rename-plan', renamed && sideTitle === 'Admin docs v2' && /empty|title/i.test(refusal), `empty title: "${refusal}"; after rename: snapshot "${(await runOf(C)).title}", sidebar "${sideTitle}"`);
    await shot('11-plan-renamed');
  });

  // ------------------------------------------------------------ 7. knowledge: a worker proposes, the user reviews in the UI
  let entryId;
  const KN_TITLE = 'Start the local stack';
  const KN_BODY = 'node local-dev/dev.cjs --port 4300, then open http://localhost:4300. Stop it with Ctrl+C.';
  await step('worker-proposes', async () => {
    b1 = (await liveAttempt(B, 'UI: screens')) ?? b1;
    const first = sb(['workspace', 'knowledge', 'propose', '--section', 'run', '--title', KN_TITLE, '--body', KN_BODY, '--reason', 'Had to find the dev script; started it and loaded the page.', '--path', 'local-dev/dev.cjs'], workerEnv(b1));
    const second = sb(['workspace', 'knowledge', 'propose', '--section', 'environment', '--title', 'Tests need the VPN', '--body', 'Connect the VPN before running tests.', '--reason', 'A guess from one failed run.'], workerEnv(b1));
    const s = await snap();
    const pending = s.knowledge_proposals ?? [];
    const attention = s.attention.find((a) => a.kind === 'knowledge-proposals' || String(a.id).startsWith('knowledge:'));
    const notice = s.messages.filter((m) => /knowledge_proposed/.test(JSON.stringify(m)));
    record('worker-proposes', first.ok && second.ok && pending.length === 2 && pending.every((p) => p.author.role === 'worker' && p.author.agent_id === b1.agent_id && p.source.attempt_id === b1.id),
      `propose: ${first.out.split('\n').pop()} / ${second.out.split('\n').pop()}; pending ${pending.map((p) => `${p.id} by ${p.author.role} ${p.author.agent_id} (${p.source.run_id}/${p.source.attempt_id})`).join(', ')}`);
    record('proposal-attention-and-notice', !!attention && notice.length >= 1, `attention ${attention ? `${attention.id} "${attention.label}"` : 'none'}; knowledge_proposed messages ${notice.length} (to ${[...new Set(notice.map((m) => m.to))].join(',')})`);
    const refused = sb(['workspace', 'knowledge', 'accept', pending[0]?.id ?? 'kp-0'], workerEnv(b1));
    record('worker-cannot-accept', !refused.ok, refused.out.split('\n').pop());
  });
  await step('ui-knowledge-review', async () => {
    await page.reload();
    await page.waitForSelector('.side');
    const badge = page.locator('.side .ws-knowledge-n').first();
    await badge.waitFor({ timeout: 15_000 });
    const n = await badge.textContent();
    const bookLabel = await page.locator('.side button:has(.ws-knowledge-n)').first().getAttribute('aria-label');
    record('ui-pending-badge', n === '2' && /2 to review/.test(bookLabel ?? ''), `badge "${n}", button "${bookLabel}"`);
    await sidebarShot('12-sidebar-knowledge-badge');
    await home();
    const needs = await page.locator('.home').textContent();
    record('ui-home-needs-you-knowledge', /knowledge/i.test(needs), `Home mentions knowledge proposals: ${/2 knowledge proposals/.test(needs) ? '"2 knowledge proposals"' : /knowledge/i.test(needs)}`);
    await page.locator('.side button:has(.ws-knowledge-n)').first().click();
    await page.waitForSelector('.knowledge-dialog .kn-proposal', { timeout: 10_000 });
    const cards = await page.locator('.knowledge-dialog .kn-proposal .kn-title').allTextContents();
    const meta = await page.locator('.knowledge-dialog .kn-proposal .kn-meta').first().textContent();
    await shot('13-knowledge-panel-pending', '.knowledge-dialog');
    const pending = (await snap()).knowledge_proposals;
    const good = pending.find((p) => p.title === KN_TITLE);
    const guess = pending.find((p) => p.title !== KN_TITLE);
    await page.locator(`.knowledge-dialog [data-proposal="${guess.id}"] button:has-text("Reject")`).click();
    await page.locator(`.knowledge-dialog [data-proposal="${guess.id}"] input`).fill('A guess, not verified');
    await page.locator(`.knowledge-dialog [data-proposal="${guess.id}"] button[type="submit"]:has-text("Reject")`).click();
    await page.locator(`.knowledge-dialog [data-proposal="${good.id}"] button:has-text("Accept")`).first().click();
    await page.waitForFunction(() => !document.querySelector('.knowledge-dialog .kn-proposal'), null, { timeout: 10_000, polling: 250 });
    await page.waitForSelector('.knowledge-dialog .kn-card', { timeout: 10_000 });
    await shot('14-knowledge-panel-accepted', '.knowledge-dialog');
    const s = await snap();
    const entry = (s.knowledge ?? []).find((e) => e.title === KN_TITLE);
    entryId = entry?.id;
    const shownEntries = await page.locator('.knowledge-dialog .kn-card .kn-title').allTextContents();
    record('ui-knowledge-review', cards.length === 2 && entry?.status === 'active' && entry?.accepted_by?.role === 'user' && entry?.author?.role === 'worker' && (s.knowledge_proposals ?? []).length === 0 && shownEntries.includes(KN_TITLE) && !(s.knowledge ?? []).some((e) => e.title === 'Tests need the VPN'),
      `panel listed ${cards.join(' / ')} (${meta.trim()}); after Reject + Accept: entry ${entry?.id} ${entry?.status}, author ${entry?.author?.role}, accepted by ${entry?.accepted_by?.role}; pending left ${(s.knowledge_proposals ?? []).length}; panel shows ${shownEntries.join(', ')}`);
    await page.locator('.knowledge-dialog button:has-text("Done")').click();
    await page.waitForFunction(() => !document.querySelector('.side .ws-knowledge-n'), null, { timeout: 10_000, polling: 250 }).catch(() => null);
    const left = await page.locator('.side .ws-knowledge-n').count();
    record('ui-badge-cleared', left === 0 && !(await snap()).attention.some((a) => String(a.id).startsWith('knowledge:')), `badges left ${left}`);
    await sidebarShot('15-sidebar-knowledge-no-badge');
  });

  // ------------------------------------------------------------ 8. the entry reaches new workers and orchestrators
  const hasEntry = (text) => text.includes(KN_TITLE) && text.includes('local-dev/dev.cjs --port 4300');
  const workspaceLine = `Workspace: ${WS_NAME}`;
  await step('new-worker-brief', async () => {
    b1 = (await liveAttempt(B, 'UI: screens')) ?? b1;
    const before = launches().find((l) => l.attempt === b1.id);
    await addStage(B, 'UI: polish');
    await finishWorker(B, b1, 'screens.txt');
    const b2 = await waitFor('B2 running', async () => liveAttempt(B, 'UI: polish'), 30_000);
    const brief = await waitFor('B2 launch recorded', async () => launches().find((l) => l.attempt === b2.id), 10_000);
    writeFileSync(path.join(outDir, 'worker-brief-with-knowledge.txt'), brief.text);
    record('new-worker-brief', hasEntry(brief.text) && !(before && hasEntry(before.text)), `B2 ${b2.id} brief has "${KN_TITLE}": ${hasEntry(brief.text)}; B1's earlier brief had it: ${!!(before && hasEntry(before.text))}`);
  });
  await step('orchestrator-context', async () => {
    const since = Date.now();
    const spawned = await rpc({ kind: 'agent-spawn', run_id: A, pane_id: `pane-e2e-orch-${Date.now()}`, profile: { name: 'orchestrator · claude', binary: 'claude', args: [], profile: '' } });
    const launch = await waitFor('orchestrator launch', async () => orchestratorLaunches().find((l) => l.at >= since - 1000 && l.run === A), 15_000);
    writeFileSync(path.join(outDir, 'orchestrator-context.txt'), launch.text);
    const line = launch.text.split('\n').find((l) => l.startsWith('Workspace:')) ?? '';
    record('orchestrator-context', spawned.ok && line.startsWith(workspaceLine) && line.includes(REPO) && hasEntry(launch.text) && /Plan family|Subplan|parent/i.test(launch.text),
      `spawn ${spawned.ok ? 'ok' : spawned.out}; "${line}"; knowledge ${hasEntry(launch.text)}`);
  });
  await step('knowledge-survives-restart', async () => {
    const since = Date.now();
    await restartDaemon();
    const s = await snap();
    const entry = (s.knowledge ?? []).find((e) => e.id === entryId);
    const shown = sb(['workspace', 'knowledge', 'show', '--root', REPO]);
    record('knowledge-survives-restart', entry?.status === 'active' && shown.out.includes(KN_TITLE), `after restart: ${entryId} ${entry?.status}; knowledge show:\n${shown.out.split('\n').slice(0, 6).join('\n')}`);
    const woken = await wakeOrchestratorsFresh((await snap()).runs.map((r) => r.id));
    const relaunched = await waitFor('orchestrators relaunched', async () => { const l = orchestratorLaunches().filter((x) => x.at >= since); return l.length >= woken && l; }, 20_000).catch(() => []);
    // Orchestrators of this workspace get the entry; the "Named in UI" workspace's orchestrator must not.
    const family = relaunched.filter((l) => [P, A, B, C, H].includes(l.run));
    const others = relaunched.filter((l) => ![P, A, B, C, H].includes(l.run));
    const withKn = family.filter((l) => hasEntry(l.text) && l.text.includes(workspaceLine));
    record('orchestrator-context-after-restart', family.length > 0 && withKn.length === family.length, `${woken} sleeping orchestrators woken fresh; ${family.length} orchestrators of the workspace relaunched after the restart (${family.map((l) => l.run).join(', ')}); with the Workspace: line and the entry: ${withKn.length}`);
    const wsLine = (l) => (l.text.split('\n').find((x) => x.startsWith('Workspace:')) ?? 'no Workspace: line').slice(0, 70);
    record('knowledge-scoped-to-workspace', others.every((l) => !hasEntry(l.text)), `other workspaces' orchestrators without the entry: ${others.filter((l) => !hasEntry(l.text)).length}/${others.length} (${others.map((l) => `${l.run}: ${wsLine(l)}`).join('; ') || 'none'})`);
    await addStage(H, 'Hotfix: follow-up');
    const hNow = await waitFor('H1 relaunched after the restart', async () => liveAttempt(H, 'Hotfix: patch'), 30_000);
    await finishWorker(H, hNow, 'patch.txt');
    const h2 = await waitFor('H2 running', async () => liveAttempt(H, 'Hotfix: follow-up'), 30_000);
    const brief = await waitFor('H2 launch recorded', async () => launches().find((l) => l.attempt === h2.id), 10_000);
    record('new-worker-brief-after-restart', hasEntry(brief.text), `flat plan ${H} worker ${h2.id} after the restart gets the entry: ${hasEntry(brief.text)}`);
  });

  // ------------------------------------------------------------ 9. the flat plan beside the family
  await step('flat-plan-unchanged', async () => {
    const tree = sb(['plan', 'list', '--root', REPO]);
    writeFileSync(path.join(outDir, 'plan-list-final.txt'), `${tree.out}\n`);
    const hLine = tree.out.split('\n').find((l) => l.startsWith(`${H} `)) ?? '';
    const hj = planJson().find((r) => r.id === H);
    const flat = sb(['plan', 'list', '--root', REPO, '--flat']).out.split('\n').find((l) => l.startsWith(`${H} `)) ?? '';
    record('flat-plan-unchanged', hLine && !/\d+ subplans|waits for/.test(hLine) && hj && !hj.parent && (hj.children ?? []).length === 0 && !hj.aggregate && !hj.waiting,
      `tree "${hLine.trim()}"; --flat "${flat.trim()}"; json parent ${hj?.parent ?? null} children ${JSON.stringify(hj?.children ?? [])} aggregate ${JSON.stringify(hj?.aggregate ?? null)}`);
    await page.reload();
    await page.waitForSelector('.side');
    await selectPlan(WS_NAME, H);
    const family = await page.locator('.orch-family').count();
    const crumb = await page.locator('.crumb').first().textContent();
    record('ui-flat-plan-unchanged', family === 0 && !crumb.includes('›Hotfix'), `family line ${family}; crumb "${crumb}"`);
    await shot('16-flat-plan');
    await home();
    await shot('17-home-final');
  });
} catch (error) {
  record('script', false, error.stack ?? String(error));
} finally {
  record('no-page-errors', errors.length === 0, errors.join('; ') || 'no page or console errors');
  writeFileSync(path.join(outDir, 'results.json'), JSON.stringify({ port: PORT, results, errors }, null, 2));
  await browser.close().catch(() => {});
  server.close();
  stopDaemon();
  // Worktrees of this run live under SCRATCH (SAMBL_WORKTREE_ROOT); the scratch folder stays for inspection.
}
const failed = results.filter((r) => !r.pass);
console.log(`${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
