// End-to-end check of the auto-accept settings against a real, isolated daemon with fake agents,
// driven through the CLI and a real browser (Chrome via playwright-core).
// Run after `cargo build -p sambl-daemon -p sambl-cli` and `pnpm build`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-auto-accept-e2e.mjs
// Its own daemon listens on SAMBL_E2E_PORT (default 4681, never 4499); scratch lives in %TEMP%/sambl-auto-accept-e2e.
// The fake agent records its argv, which is how worker briefs and orchestrator contexts are read.
// Checks: everything off keeps proposals waiting; global auto-accept stages with auto and manual start;
// plan overrides beating the global value both ways and inherit clearing them; knowledge auto-accept
// (active at once, marked, in a new worker brief), a secret still refused, items pending before the
// toggle left alone; the Settings and Plan settings controls and the stage and knowledge markers in
// the browser; the orchestrator context lines; persistence across a daemon restart.
// Output: docs/verification/auto-accept-e2e/ (VERIFY_OUT=<dir> writes elsewhere).
import { chromium } from 'playwright-core';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, openSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch, freePort, uiQuery } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';
import { closeOverview } from './lib/ui-e2e.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/auto-accept-e2e');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4681);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const TEMP = process.env.TEMP ?? process.env.TMP;
const SCRATCH = path.join(TEMP, 'sambl-auto-accept-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const ARGV = path.join(SCRATCH, 'argv');
const REPO = path.join(SCRATCH, 'acme');
const DATA = path.join(SCRATCH, 'data');
// The UI server's port is picked up front: the daemon must list its origin in SAMBL_ALLOWED_ORIGINS.
const UI_ORIGIN = `http://127.0.0.1:${await freePort()}`;
const WT_ROOT = path.join(SCRATCH, 'wt');
const GIT_ID = ['-c', 'user.name=auto-accept-e2e', '-c', 'user.email=auto-accept-e2e@example.invalid'];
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
const fakeAgents = () => psJson(`Get-CimInstance Win32_Process | Where-Object { ($_.Name -eq 'claude.exe' -or $_.Name -eq 'omp.exe') -and $_.ExecutablePath -like '*sambl-auto-accept-e2e*' } | Select-Object ProcessId`);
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
const firstWord = (out) => (out.match(/\b(run-\d+)\b/) ?? [])[1];

function initRepo(dir, files) {
  mkdirSync(dir, { recursive: true });
  git(dir, 'init', '-q', '-b', 'main');
  git(dir, 'config', 'user.name', 'auto-accept-e2e');
  git(dir, 'config', 'user.email', 'auto-accept-e2e@example.invalid');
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
async function finishWorker(run, attempt, file) {
  writeFileSync(path.join(attempt.worktree.path, file), `${run} ${attempt.id}\n`);
  git(attempt.worktree.path, 'add', '-A');
  git(attempt.worktree.path, ...GIT_ID, 'commit', '-q', '-m', `${attempt.id}: ${file}`);
  const done = await rpc({ kind: 'worker-done', run_id: run, attempt_id: attempt.id, agent_id: attempt.agent_id, outcome: 'succeeded', summary: `wrote ${file}` });
  if (!done.ok) throw new Error(`worker-done ${attempt.id}: ${done.out}`);
}
const planJson = () => { const out = sb(['plan', 'list', '--root', REPO, '--json']); return JSON.parse(out.out.slice(out.out.indexOf('['))); };
const workerEnv = (attempt) => ({ SAMBL_RUN_ID: attempt.run_id, SAMBL_AGENT_ID: attempt.agent_id, SAMBL_ATTEMPT_ID: attempt.id });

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


const stageOf = async (run, title) => {
  const s = await snap();
  const r = s.runs.find((x) => x.id === run);
  return s.stages.find((x) => r.pipeline.stages.includes(x.id) && x.title === title);
};
async function propose(run, title) {
  const added = await rpc({ kind: 'plan-add-stage', run_id: run, stage_kind: 'implementor', title, spec: title, after: null, as_proposed: true, parallel_group: null, repos: [] });
  if (!added.ok) throw new Error(`propose ${title}: ${added.out}`);
  return stageOf(run, title);
}
const setGlobal = (flags) => { const out = sb(['settings', ...flags]); if (!out.ok) throw new Error(`settings ${flags.join(' ')}: ${out.out}`); return out.out; };
const setPlan = (run, flags) => { const out = sb(['plan', 'settings', '--run', run, ...flags]); if (!out.ok) throw new Error(`plan settings ${flags.join(' ')}: ${out.out}`); return out.out; };
const KN_TITLE = 'Start the local stack';
const KN_BODY = 'Run `node local-dev/dev.cjs`; the web app listens on :4200.';
const hasEntry = (text) => text.includes(KN_TITLE) && text.includes('local-dev/dev.cjs');
const STAGES_LINE = 'Auto-accept stages is on for this plan';
const KNOWLEDGE_LINE = 'Auto-accept knowledge is on for this plan';

let W; let w1; let pendingStage; let pendingKp; let Y; let M; let O1; let O2;
try {
  await page.goto(base);
  await page.waitForSelector('.side', { timeout: 20_000 });
  await closeOverview(page);

  // ------------------------------------------------------------ 1. everything off: unchanged behaviour
  await step('off-unchanged', async () => {
    const shown = sb(['settings', '--json']);
    const global = JSON.parse(shown.out);
    W = await createPlan('Worker plan');
    await addStage(W, 'W: discover');
    w1 = await waitFor('W1 running', async () => liveAttempt(W, 'W: discover'), 40_000);
    pendingStage = await propose(W, 'W: proposed while off');
    const kp = sb(['workspace', 'knowledge', 'propose', '--section', 'run', '--title', 'Pending before the toggle', '--body', 'Run `npm test` in `web/`.', '--reason', 'Found it while off.', '--command', 'npm test'], workerEnv(w1));
    await sleep(2_000);
    const s = await snap();
    pendingKp = (s.knowledge_proposals ?? []).find((p) => p.title === 'Pending before the toggle');
    const stage = await stageOf(W, 'W: proposed while off');
    record('off-unchanged', !global.auto_accept_stages && !global.auto_accept_knowledge && stage && !stage.accepted && !stage.auto_accepted && kp.ok && pendingKp?.status === 'pending' && (s.knowledge ?? []).length === 0
      && kp.out.trim() === `proposed ${pendingKp.id}; it becomes active once the orchestrator or the user accepts it`,
      `settings ${shown.out}; proposed stage ${stage?.id} accepted=${stage?.accepted}; knowledge proposal ${pendingKp?.id} ${pendingKp?.status}; active entries ${(s.knowledge ?? []).length}; sambl printed "${kp.out.trim()}"`);
  });

  // ------------------------------------------------------------ 2. global stages on: auto and manual start
  await step('global-stages-auto-start', async () => {
    setGlobal(['--auto-accept-stages', 'on']);
    Y = await createPlan('Auto start plan');
    const stage = await propose(Y, 'Y: proposed');
    const attempt = await waitFor('Y1 dispatched', async () => liveAttempt(Y, 'Y: proposed'), 40_000);
    const row = planJson().find((r) => r.id === Y);
    record('global-stages-auto-start', stage.accepted && stage.auto_accepted && attempt && row?.auto_accept_stages === true && row?.stages?.[0]?.auto_accepted === true,
      `${Y} (start auto): proposed ${stage.id} accepted=${stage.accepted} auto_accepted=${stage.auto_accepted}; dispatched ${attempt?.id}; plan list --json auto_accept_stages=${row?.auto_accept_stages}, stage auto_accepted=${row?.stages?.[0]?.auto_accepted}`);
  });
  await step('global-stages-manual-waits', async () => {
    M = await createPlan('Manual start plan');
    await rpc({ kind: 'run-set-settings', run_id: M, settings: { ...SETTINGS, start_policy: 'manual' } });
    const stage = await propose(M, 'M: proposed');
    await sleep(4_000);
    const before = await attemptsOf(M, 'M: proposed');
    const start = sb(['plan', 'update', '--run', M, '--stage', stage.id, '--status', 'running']);
    const after = await waitFor('M1 dispatched after Start', async () => liveAttempt(M, 'M: proposed'), 40_000).catch(() => null);
    record('global-stages-manual-waits', stage.accepted && stage.auto_accepted && before.length === 0 && start.ok && after,
      `${M} (start manual): ${stage.id} accepted=${stage.accepted} auto_accepted=${stage.auto_accepted}; attempts after 4 s ${before.length}; Start: ${start.ok ? 'ok' : start.out}; then ${after?.id ?? 'no attempt'}`);
  });

  // ------------------------------------------------------------ 3. plan overrides win
  await step('plan-off-beats-global-on', async () => {
    O1 = await createPlan('Override off plan');
    const shown = setPlan(O1, ['--auto-accept-stages', 'off', '--auto-accept-knowledge', 'off']);
    const stage = await propose(O1, 'O1: proposed');
    await sleep(1_500);
    const attempts = await attemptsOf(O1, 'O1: proposed');
    record('plan-off-beats-global-on', !stage.accepted && !stage.auto_accepted && attempts.length === 0 && /auto_accept_stages: off \(plan\)/.test(shown),
      `global on, ${O1} override off: ${stage.id} accepted=${stage.accepted}, attempts ${attempts.length}; plan settings:\n${shown}`);
  });
  await step('plan-on-beats-global-off', async () => {
    setGlobal(['--auto-accept-stages', 'off']);
    O2 = await createPlan('Override on plan');
    await rpc({ kind: 'run-set-settings', run_id: O2, settings: { ...SETTINGS, start_policy: 'manual' } });
    const shown = setPlan(O2, ['--auto-accept-stages', 'on']);
    const stage = await propose(O2, 'O2: proposed');
    const inheritY = await propose(Y, 'Y: proposed while global off');
    record('plan-on-beats-global-off', stage.accepted && stage.auto_accepted && !inheritY.accepted && /auto_accept_stages: on \(plan\)/.test(shown),
      `global off, ${O2} override on: ${stage.id} accepted=${stage.accepted} auto=${stage.auto_accepted}; ${Y} (inherit) new proposal accepted=${inheritY.accepted}`);
    const inherit = setPlan(O2, ['--auto-accept-stages', 'inherit']);
    const run = await runOf(O2);
    record('plan-inherit-clears', run.settings.auto_accept_stages == null && /auto_accept_stages: off \(global\)/.test(inherit), `after inherit: override ${JSON.stringify(run.settings.auto_accept_stages)}; ${inherit.split('\n').slice(1).join(' | ')}`);
    setPlan(O2, ['--auto-accept-stages', 'on']);
    setGlobal(['--auto-accept-stages', 'on']);
  });

  // ------------------------------------------------------------ 4. knowledge
  await step('knowledge-auto-accept', async () => {
    setGlobal(['--auto-accept-knowledge', 'on']);
    const proposed = sb(['workspace', 'knowledge', 'propose', '--section', 'run', '--title', KN_TITLE, '--body', KN_BODY, '--reason', 'Had to find the dev script; started it and loaded the page.', '--path', 'local-dev/dev.cjs'], workerEnv(w1));
    const s = await snap();
    const entry = (s.knowledge ?? []).find((e) => e.title === KN_TITLE);
    const stillPending = (s.knowledge_proposals ?? []).find((p) => p.id === pendingKp?.id);
    const notice = s.messages.find((m) => m.message_type === 'knowledge_auto_accepted');
    record('knowledge-auto-accept', proposed.ok && entry?.status === 'active' && entry?.accepted_by?.role === 'auto' && entry?.author?.role === 'worker' && !!notice,
      `propose: ${proposed.out.split('\n')[0]}; entry ${entry?.id} ${entry?.status}, author ${entry?.author?.role}, accepted_by ${JSON.stringify(entry?.accepted_by)}; orchestrator notice: ${notice?.subject ?? 'none'}`);
    record('pending-not-retroactive', stillPending?.status === 'pending' && !(await stageOf(W, 'W: proposed while off')).accepted,
      `knowledge ${pendingKp?.id} still ${stillPending?.status}; stage ${pendingStage?.id} accepted=${(await stageOf(W, 'W: proposed while off')).accepted}`);
    const kpId = (await snap()).messages.find((m) => m.message_type === 'knowledge_auto_accepted')?.subject.match(/kp-\d+/)?.[0];
    const expected = `proposed ${kpId}; auto-accepted as ${entry?.id} (auto_accept_knowledge is on), active now`;
    record('cli-propose-message', !!kpId && kpId !== pendingKp?.id && proposed.out.trim() === expected,
      `the proposal was ${kpId}, auto-accepted as ${entry?.id} (older pending ${pendingKp?.id}); sambl printed "${proposed.out.trim()}"`);
    const shown = sb(['workspace', 'knowledge', 'show', '--root', REPO]);
    writeFileSync(path.join(outDir, 'knowledge-show.txt'), `${shown.out}\n`);
    record('cli-shows-auto-accept', shown.out.includes('auto-accept'), shown.out.split('\n').filter((l) => /auto-accept|Start the local/.test(l)).join(' | '));
  });
  await step('secret-refused', async () => {
    const cursor = (await snap()).cursor;
    const refused = sb(['workspace', 'knowledge', 'propose', '--section', 'setup', '--title', 'DB login', '--body', 'DB_PASSWORD=hunter22', '--reason', 'needed it'], workerEnv(w1));
    const s = await snap();
    record('secret-refused', !refused.ok && /secret/.test(refused.out) && !(s.knowledge ?? []).some((e) => e.title === 'DB login') && !(s.knowledge_proposals ?? []).some((p) => p.title === 'DB login'),
      `${refused.ok ? 'accepted!' : refused.out.split('\n').pop()}; cursor ${cursor} -> ${s.cursor}`);
  });
  await step('new-worker-brief', async () => {
    await addStage(W, 'W: follow-up');
    // The earlier proposed-while-off stage sits before the follow-up; accept it by hand so the plan can proceed.
    await rpc({ kind: 'plan-accept-proposed', run_id: W, stage_id: pendingStage.id });
    await finishWorker(W, w1, 'discover.txt');
    const w2 = await waitFor('W2 running', async () => liveAttempt(W, 'W: proposed while off'), 40_000);
    const brief = await waitFor('W2 launch recorded', async () => launches().find((l) => l.attempt === w2.id), 10_000);
    writeFileSync(path.join(outDir, 'worker-brief.txt'), brief.text);
    record('new-worker-brief', hasEntry(brief.text), `new worker ${w2.id} brief has "${KN_TITLE}": ${hasEntry(brief.text)}`);
  });

  // ------------------------------------------------------------ 5. browser: Settings, Plan settings, markers, orchestrator context
  await step('ui-settings', async () => {
    await page.reload();
    await page.waitForSelector('.side');
    await closeOverview(page);
    await page.locator('.sfoot-ib[aria-label="Settings"]').click();
    await page.waitForSelector('.settings-dialog');
    // Wait for the live connection: offline the switches are disabled and show defaults.
    await page.waitForFunction(() => { const row = [...document.querySelectorAll('.settings-dialog .switch-row')].find((r) => r.textContent.includes('Auto-accept proposed')); return row && !row.querySelector('[role=switch]').disabled; }, null, { timeout: 15_000, polling: 250 });
    const sw = (label) => page.locator('.settings-dialog .switch-row').filter({ hasText: label }).locator('button[role=switch]');
    const stagesOn = await sw('Auto-accept proposed stages').getAttribute('aria-checked');
    const knowledgeOn = await sw('Auto-accept knowledge proposals').getAttribute('aria-checked');
    await shot('01-settings-both-on', '.settings-dialog');
    await sw('Auto-accept knowledge proposals').click();
    await waitFor('knowledge off in daemon', async () => (await snap()).settings.auto_accept_knowledge === false, 10_000);
    await page.waitForFunction(() => [...document.querySelectorAll('.settings-dialog .switch-row')].find((r) => r.textContent.includes('Auto-accept knowledge'))?.querySelector('[role=switch]')?.getAttribute('aria-checked') === 'false', null, { timeout: 10_000, polling: 250 });
    await shot('02-settings-knowledge-off', '.settings-dialog');
    await sw('Auto-accept knowledge proposals').click();
    await waitFor('knowledge on again', async () => (await snap()).settings.auto_accept_knowledge === true, 10_000);
    const hints = await page.locator('.settings-dialog .skip-field small').allTextContents();
    record('ui-settings', stagesOn === 'true' && knowledgeOn === 'true' && hints.some((h) => /step start still decides/.test(h)) && hints.some((h) => /secret scan/.test(h)),
      `switches stages=${stagesOn} knowledge=${knowledgeOn}; toggling knowledge off and on reached the daemon; hints: ${hints.filter((h) => /Auto|accepted|secret/.test(h)).join(' / ')}`);
    await page.keyboard.press('Escape');
  });
  await step('ui-plan-settings', async () => {
    await selectPlan('acme', O1);
    await page.locator('button[aria-label="Plan settings"]').click();
    await page.waitForSelector('.plan-settings');
    const field = (label) => page.locator('.plan-settings .ps-field').filter({ has: page.locator(`.ps-name:text-is("${label}")`) });
    const pressed = async (label) => field(label).locator('button[aria-pressed="true"]').textContent();
    const before = [await pressed('Auto-accept proposed stages'), await pressed('Auto-accept knowledge')];
    await shot('03-plan-settings-overrides-off', '.plan-settings');
    await field('Auto-accept knowledge').locator('button:text-is("Inherit")').click();
    await waitFor('O1 knowledge inherits', async () => (await runOf(O1)).settings.auto_accept_knowledge == null, 10_000);
    await page.waitForFunction(() => /Inherits Settings: On/.test([...document.querySelectorAll('.plan-settings .ps-field')].find((f) => f.textContent.includes('Auto-accept knowledge'))?.textContent ?? ''), null, { timeout: 10_000, polling: 250 });
    const help = await field('Auto-accept knowledge').locator('.ps-help').textContent();
    await shot('04-plan-settings-knowledge-inherit', '.plan-settings');
    await field('Auto-accept proposed stages').locator('button:text-is("On")').click();
    await waitFor('O1 stages on', async () => (await runOf(O1)).settings.auto_accept_stages === true, 10_000);
    await field('Auto-accept proposed stages').locator('button:text-is("Off")').click();
    await waitFor('O1 stages off', async () => (await runOf(O1)).settings.auto_accept_stages === false, 10_000);
    await field('Auto-accept knowledge').locator('button:text-is("Off")').click();
    await waitFor('O1 knowledge off', async () => (await runOf(O1)).settings.auto_accept_knowledge === false, 10_000);
    record('ui-plan-settings', before.join('/') === 'Off/Off' && help.startsWith('Inherits Settings: On.'),
      `O1 showed ${before.join('/')}; Inherit sent null and shows "${help}"; On/Off reached the daemon`);
    await page.locator('button[aria-label="Close plan settings"]').click();
  });
  await step('ui-stage-marker', async () => {
    await selectPlan('acme', M);
    await page.waitForSelector('.pstep');
    const markers = await page.locator('.pstep .pauto').allTextContents();
    await shot('05-plan-view-auto-accepted-stage', '.pipeline, .plan-strip, .orch');
    await selectPlan('acme', O1);
    await page.waitForSelector('.pstep');
    const o1Markers = await page.locator('.pstep .pauto').count();
    const o1State = await page.locator('.pstep .pstate').first().textContent();
    await shot('06-plan-view-proposed-stage', '.pipeline, .plan-strip, .orch');
    record('ui-stage-marker', markers.length === 1 && markers[0] === 'Auto-accepted' && o1Markers === 0 && /Needs approval/.test(o1State),
      `${M}: markers ${JSON.stringify(markers)}; ${O1}: markers ${o1Markers}, state "${o1State}"`);
  });
  await step('ui-knowledge-marker', async () => {
    await page.locator('.side button.ws-knowledge').first().click();
    await page.waitForSelector('.knowledge-dialog .kn-entry');
    const entry = page.locator('.knowledge-dialog .kn-entry').filter({ hasText: KN_TITLE });
    const badge = await entry.locator('.kn-auto').textContent();
    const meta = await entry.locator('.kn-meta').textContent();
    const pending = await page.locator('.knowledge-dialog .kn-proposal .kn-title').allTextContents();
    await shot('07-knowledge-auto-accepted', '.knowledge-dialog');
    record('ui-knowledge-marker', badge === 'auto-accepted' && /accepted by auto-accept/.test(meta) && pending.includes('Pending before the toggle'),
      `badge "${badge}"; meta "${meta.trim()}"; still pending: ${JSON.stringify(pending)}`);
    await page.keyboard.press('Escape');
  });
  await step('orchestrator-context', async () => {
    // Selecting a plan in the UI spawned its orchestrator.
    const launchOf = (run) => orchestratorLaunches().filter((l) => l.run === run).at(-1);
    const m = await waitFor('M orchestrator', async () => launchOf(M), 20_000);
    const o1 = await waitFor('O1 orchestrator', async () => launchOf(O1), 20_000);
    writeFileSync(path.join(outDir, 'orchestrator-context-on.txt'), m.text);
    writeFileSync(path.join(outDir, 'orchestrator-context-off.txt'), o1.text);
    // M launched with global stages on and knowledge on; O1 launched with both overrides off.
    record('orchestrator-context', m.text.includes(STAGES_LINE) && m.text.includes(KNOWLEDGE_LINE) && !o1.text.includes(STAGES_LINE) && !o1.text.includes(KNOWLEDGE_LINE),
      `${M}: stages line ${m.text.includes(STAGES_LINE)}, knowledge line ${m.text.includes(KNOWLEDGE_LINE)}; ${O1}: stages ${o1.text.includes(STAGES_LINE)}, knowledge ${o1.text.includes(KNOWLEDGE_LINE)}`);
  });

  // ------------------------------------------------------------ 6. restart
  await step('restart-persists', async () => {
    const since = Date.now();
    await restartDaemon();
    const s = await snap();
    const run = (id) => s.runs.find((r) => r.id === id);
    const mStage = await stageOf(M, 'M: proposed');
    const entry = (s.knowledge ?? []).find((e) => e.title === KN_TITLE);
    record('restart-persists', s.settings.auto_accept_stages && s.settings.auto_accept_knowledge && run(O1).settings.auto_accept_stages === false && run(O1).settings.auto_accept_knowledge === false
      && run(O2).settings.auto_accept_stages === true && run(Y).settings.auto_accept_stages == null && mStage.auto_accepted && entry?.accepted_by?.role === 'auto'
      && (s.knowledge_proposals ?? []).some((p) => p.id === pendingKp.id),
      `settings ${JSON.stringify(s.settings)}; O1 ${JSON.stringify(run(O1).settings)}; O2 stages ${run(O2).settings.auto_accept_stages}; ${mStage.id} auto_accepted=${mStage.auto_accepted}; entry accepted_by ${JSON.stringify(entry?.accepted_by)}; ${pendingKp.id} still pending`);
    const after = await propose(O2, 'O2: proposed after restart');
    record('auto-accept-after-restart', after.accepted && after.auto_accepted, `${after.id} accepted=${after.accepted} auto=${after.auto_accepted}`);
    const woken = await wakeOrchestratorsFresh([M]);
    const relaunched = await waitFor('orchestrators relaunched', async () => { const l = orchestratorLaunches().filter((x) => x.at >= since && x.run === M); return l.length && l; }, 20_000).catch(() => []);
    record('orchestrator-context-after-restart', relaunched.length > 0 && relaunched.every((l) => l.text.includes(STAGES_LINE) && l.text.includes(KNOWLEDGE_LINE)), `${woken} sleeping orchestrator(s) of ${M} woken fresh after the restart; ${relaunched.length} launches with both lines`);
    await page.reload();
    await page.waitForSelector('.side');
    await closeOverview(page);
    await selectPlan('acme', M);
    await page.waitForSelector('.pstep .pauto', { timeout: 10_000 });
    await shot('08-after-restart-stage-marker');
    const list = sb(['plan', 'list', '--root', REPO]);
    writeFileSync(path.join(outDir, 'plan-list.txt'), `${list.out}\n`);
    record('cli-plan-list', list.out.split('\n').some((l) => l.startsWith(`${Y} `) && /auto-accepts stages and knowledge/.test(l)) && list.out.split('\n').some((l) => l.startsWith(`${O1} `) && !/auto-accepts/.test(l)),
      list.out.split('\n').filter((l) => [Y, O1, O2].some((id) => l.startsWith(`${id} `))).join(' | '));
  });
} catch (error) {
  record('script', false, error.stack ?? String(error));
} finally {
  record('no-page-errors', errors.length === 0, errors.join('; ') || 'no page or console errors');
  writeFileSync(path.join(outDir, 'results.json'), JSON.stringify({ port: PORT, results, errors }, null, 2));
  await browser.close().catch(() => {});
  server.close();
  stopDaemon();
}
const failed = results.filter((r) => !r.pass);
console.log(`${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
