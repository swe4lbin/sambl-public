// Final verification of the Testing levels plan (plan run-74510) against an isolated daemon
// (never :4499) with a rustc-built fake `omp`/`claude`. Run after `pnpm build` in packages/ui and
// `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-testing-levels-e2e.mjs
// It copies the binaries into %TEMP%/sambl-testing-levels-e2e and runs a daemon on SAMBL_E2E_PORT
// (default 4724). Test commands are `node -e` one-liners. About 3 minutes. Checks:
//   - Hotfix and Careful presets write their plan layer; `plan testing --json` shows the effective
//     values and where each comes from (plan, workspace, built-in);
//   - stages added by an orchestrator at levels inside the plan's range, refusals below the min and
//     without a reason, and a user-set level beyond the limits;
//   - a worker brief has the spec, then the plan notes, then TESTING FOR THIS STAGE with the
//     workspace's test commands for its level;
//   - a Normal plan's worker touching a risky path: done is held, the level is raised (message with
//     the regenerated section), done again merges;
//   - a Hotfix plan hits the risky ceiling: a risky-ceiling item; Accept the risk merges one step,
//     Allow raises another;
//   - the Verify plan stage passes with no agent; a stage merged after it requeues it; the requeued
//     verification fails and starts an agent;
//   - knowledge proposed from a plan-branch worker is pending landing, hidden from a plan based on
//     main, workspace-wide after Land; the knowledge_review task reaches the orchestrator pane and
//     `review --done` marks the entries;
//   - screenshots of the level chips and editor, Plan settings, the Checks section, the risky
//     ceiling item, the knowledge badges, the landing summary and the create-plan dialog.
// Output: docs/verification/testing-levels/ (VERIFY_OUT=<dir>): e2e-results.json and *.png.
import path from 'node:path';
import os from 'node:os';
import { fileURLToPath } from 'node:url';
import { createServer } from 'node:http';
import { readFile } from 'node:fs/promises';
import { copyFileSync, existsSync, mkdirSync, openSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch, freePort, uiQuery } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';
import { chromium } from 'playwright-core';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/testing-levels');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4724);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const SCRATCH = path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-testing-levels-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const WT_ROOT = path.join(SCRATCH, 'wt');
const DATA = path.join(SCRATCH, 'data');
// The UI server's port is picked up front: the daemon must list its origin in SAMBL_ALLOWED_ORIGINS.
const UI_ORIGIN = `http://127.0.0.1:${await freePort()}`;
const AGENT_LOG = path.join(SCRATCH, 'fake-agent.log');
mkdirSync(outDir, { recursive: true });

const CHANGE_ONLY = `node -e "console.log('change-only-ok')"`;
const AFFECTED = `node -e "console.log('affected-ok')"`;
const FULL = `node -e "process.exit(require('fs').existsSync('broken.txt') ? 3 : 0)"`;
const E2E = `node -e "console.log('e2e-ok')"`;
const NOTES = 'Never touch the live :4499 daemon.\n- Keep core/ small.';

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
async function waitFor(label, fn, timeout = 20_000, every = 400) {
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
/** The CLI, as the user or with `ids` ({run, attempt?, agent}) as a worker or orchestrator. */
function sb(args, ids) {
  const env = { ...cleanEnv(), SAMBL_DAEMON_URL: DAEMON, SAMBL_DATA_DIR: DATA };
  if (ids?.run) env.SAMBL_RUN_ID = ids.run;
  if (ids?.attempt) env.SAMBL_ATTEMPT_ID = ids.attempt;
  if (ids?.agent) env.SAMBL_AGENT_ID = ids.agent;
  try {
    return { ok: true, code: 0, out: execFileSync(path.join(BIN, 'sambl.exe'), args, { env, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim() };
  } catch (error) {
    return { ok: false, code: error.status, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() };
  }
}
const sbJson = (args, ids) => { const r = sb([...args, '--json'], ids); if (!r.ok) throw new Error(`sambl ${args.join(' ')}: ${r.out}`); return JSON.parse(r.out.slice(r.out.search(/[[{]/))); };
const git = (dir, args) => execFileSync('git', ['-c', 'user.name=levels-e2e', '-c', 'user.email=levels-e2e@example.invalid', ...args], { cwd: dir, encoding: 'utf8' }).trim();
const clean = (text) => text.replace(/\x1b\[(\d*)C/g, (_, n) => ' '.repeat(Number(n || 1))).replace(/\x1b\[[0-9;?]*[ -\/]*[@-~]/g, '').replace(/\x1b\][^\x07]*\x07/g, '');
async function screenOf(agentId) {
  const res = await rpc({ kind: 'session-tail', agent_id: agentId, max_bytes: 262_144 });
  return res.ok ? clean(String(res.result?.tail ?? '')) : '';
}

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
            let _ = writeln!(f, "attempt={} agent={} {}", std::env::var("SAMBL_ATTEMPT_ID").unwrap_or_default(), std::env::var("SAMBL_AGENT_ID").unwrap_or_default(), brief);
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
const briefOf = (attemptId) => waitFor(`brief of ${attemptId}`, async () => existsSync(AGENT_LOG)
  && readFileSync(AGENT_LOG, 'utf8').split('\n').find((line) => line.startsWith(`attempt=${attemptId} `))?.replaceAll('\\n', '\n'), 20_000);

function gitInit(dir) {
  mkdirSync(path.join(dir, 'core'), { recursive: true });
  execFileSync('git', ['init', '-q', '-b', 'main'], { cwd: dir });
  writeFileSync(path.join(dir, 'README.md'), 'testing levels e2e\n');
  writeFileSync(path.join(dir, 'core', 'engine.txt'), 'engine\n');
  git(dir, ['add', '-A']);
  git(dir, ['commit', '-qm', 'init']);
}
function startDaemon(repo) {
  const env = cleanEnv();
  const pathKey = pathKeyOf(env);
  env[pathKey] = `${FAKEBIN};${env[pathKey]}`;
  env.SAMBL_DATA_DIR = DATA;
  env.SAMBL_ALLOWED_ORIGINS = UI_ORIGIN;
  env.SAMBL_WORKTREE_ROOT = WT_ROOT;
  assertIsolatedDaemonEnv(env);
  env.SAMBL_CLAUDE_BIN = path.join(FAKEBIN, 'claude.exe');
  env.CLAUDE_CONFIG_DIR = path.join(SCRATCH, 'claude-config');
  env.FAKE_AGENT_LOG = AGENT_LOG;
  const out = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', repo, '--port', String(PORT)], { cwd: repo, env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
}

const stagesOf = (s, run) => run.pipeline.stages.map((id) => s.stages.find((stage) => stage.id === id)).filter(Boolean);
const planOf = async (runId) => (await snap()).runs.find((r) => r.id === runId);
const stageBy = async (runId, title) => { const s = await snap(); return stagesOf(s, s.runs.find((r) => r.id === runId)).find((st) => st.title === title); };
// Straight to /cmd: the CLI's 8 s read timeout can cut off a dispatch on a busy machine.
const setStage = (runId, stageId, status) => rpc({ kind: 'plan-update-stage', run_id: runId, stage_id: stageId, status, progress: 0, done_items: 0, total_items: 0 });
async function manual(runId) {
  const run = await planOf(runId);
  const res = await rpc({ kind: 'run-set-settings', run_id: runId, settings: { ...run.settings, start_policy: 'manual', worktree_policy: 'isolated' } });
  if (!res.ok) throw new Error(`run-set-settings ${runId}: ${res.out}`);
}
async function createPlan(title, repo, preset) {
  const made = sbJson(['plan', 'create', '--title', title, '--root', repo, ...(preset ? ['--preset', preset] : [])]);
  await manual(made.run_id);
  return made;
}
/** An orchestrator pane for the plan (fake claude); returns its agent id. */
async function orchestratorOf(runId) {
  const pane = `pane-e2e-orch-${runId}`;
  const res = await rpc({ kind: 'agent-spawn', run_id: runId, pane_id: pane, profile: { name: 'orchestrator · claude', binary: 'claude', args: [], profile: '' } });
  if (!res.ok) throw new Error(`agent-spawn ${runId}: ${res.out}`);
  const agent = await waitFor('orchestrator agent', async () => (await snap()).agents.find((a) => a.pane_id === pane || a.pane === pane), 20_000);
  return agent.id;
}
async function addStage(runId, title, extra = [], ids) {
  const r = sb(['plan', 'add', '--run', runId, '--kind', 'implementor', '--title', title, '--spec', `Spec of ${title}.`, ...extra], ids);
  return { ...r, stage: r.ok ? await stageBy(runId, title) : null };
}
/** Start the stage and wait for its fake worker; commit `files` in its checkout. */
async function workerOf(runId, stageId, files = []) {
  const started = await setStage(runId, stageId, 'running');
  if (!started.ok) throw new Error(`start ${stageId}: ${started.out}`);
  const attempt = await waitFor('worker running', async () => (await snap()).attempts.find((a) => a.run_id === runId && a.stage_id === stageId && a.status === 'running' && a.agent_id), 60_000);
  const checkout = attempt.worktree?.path;
  if (files.length && checkout) commitIn(checkout, files);
  return { run: runId, stage: stageId, attempt: attempt.id, agent: attempt.agent_id, checkout };
}
function commitIn(checkout, files) {
  for (const file of files) {
    mkdirSync(path.dirname(path.join(checkout, file)), { recursive: true });
    writeFileSync(path.join(checkout, file), `${file} ${Date.now()}\n`);
  }
  git(checkout, ['add', '-A']);
  git(checkout, ['commit', '-qm', `change ${files.join(', ')}`]);
}
const done = (w) => rpc({ kind: 'worker-done', run_id: w.run, attempt_id: w.attempt, agent_id: w.agent, outcome: 'succeeded', summary: `done ${w.stage}` });
const attemptOf = async (id) => (await snap()).attempts.find((a) => a.id === id);
async function landPlan(runId) {
  const preview = await rpc({ kind: 'run-land-preview', run_id: runId });
  if (!preview.ok) throw new Error(`preview ${runId}: ${preview.out}`);
  const expect = preview.result.repos.map((r) => ({ repo: r.repo, base_sha: r.base_sha, plan_sha: r.plan_sha }));
  return rpc({ kind: 'run-land', run_id: runId, expect });
}

// ---------------------------------------------------------------- setup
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
const LEVELS = path.join(SCRATCH, 'levels');
const KNOW = path.join(SCRATCH, 'know');
gitInit(LEVELS);
gitInit(KNOW);
startDaemon(LEVELS);
await waitFor('daemon', async () => (await snap()).cursor !== undefined, 30_000);

// The UI from packages/ui/dist against this daemon.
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
const UI = `${UI_ORIGIN}/`;
const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
const context = await browser.newContext({ reducedMotion: 'reduce', viewport: { width: 1440, height: 960 } });
const page = await context.newPage();
const errors = [];
page.on('pageerror', (error) => errors.push(error.message));
page.on('console', (message) => { if (message.type() === 'error' && !/Failed to load resource|ERR_CONNECTION_REFUSED|net::ERR/.test(message.text())) errors.push(`console: ${message.text()}`); });
const shot = async (name, selector) => {
  try { await (selector ? page.locator(selector).first() : page).screenshot({ path: path.join(outDir, `${name}.png`) }); return true; } catch (error) { log(`shot ${name}: ${error.message.split('\n')[0]}`); return false; }
};
async function selectPlan(runId, repo) {
  await page.bringToFront();
  const row = page.locator(`.side [data-plan="${runId}"] .plan-item`);
  if (!(await row.count())) {
    const ws = page.locator(`.side button.ws[title="${repo}"]`);
    if (await ws.count()) await ws.first().click();
    else await page.locator('.side button.ws').filter({ hasText: path.basename(repo) }).first().click();
    await row.first().waitFor({ timeout: 10_000 });
  }
  await row.first().click();
  await page.waitForSelector('.orch-title-row', { timeout: 10_000 });
  await sleep(600);
}
async function step(id, fn) {
  try { await fn(); } catch (error) {
    record(id, false, `error: ${error instanceof Error ? error.stack ?? error.message : String(error)}`);
    await shot(`fail-${id}`);
  }
}

// Workspace knowledge for the levels repo: test commands and a risky path.
const levelsKn = () => sb(['workspace', 'knowledge', 'add', '--root', LEVELS, '--section', 'test-commands', '--change-only', CHANGE_ONLY, '--affected', AFFECTED, '--full', FULL, '--e2e', E2E, '--body', 'node one-liners']);
const riskyKn = () => sb(['workspace', 'knowledge', 'add', '--root', LEVELS, '--section', 'risky-paths', '--glob', 'core/**', '--min-level', 'affected', '--body', 'core/ runs every request']);

let hotfix; let careful; let normal; let careOrch;
try {
  await page.goto(`${UI}?daemon=${DAEMON}&${uiQuery(DATA)}`);
  await page.waitForSelector('.side', { timeout: 20_000 });

  // ------------------------------------------------------------ 1. presets and effective settings
  await step('presets-effective', async () => {
    hotfix = await createPlan('Hotfix plan', LEVELS, 'hotfix');
    for (const add of [levelsKn, riskyKn]) { const r = add(); if (!r.ok) throw new Error(r.out); }
    sb(['workspace', 'testing', '--root', LEVELS, '--budget-full', '90']);
    careful = await createPlan('Careful plan', LEVELS, 'careful');
    normal = await createPlan('Normal plan', LEVELS, 'normal');
    const h = sbJson(['plan', 'testing', '--run', hotfix.run_id]);
    const c = sbJson(['plan', 'testing', '--run', careful.run_id]);
    const n = sbJson(['plan', 'testing', '--run', normal.run_id]);
    const is = (v, value, source) => v?.value === value && v?.source === source;
    const hotOk = hotfix.preset === 'hotfix' && hotfix.testing?.max_test_level === 'hotfix' && is(h.effective.test_level, 'hotfix', 'plan') && is(h.effective.max_test_level, 'hotfix', 'plan')
      && is(h.effective.final_verification_when, 'after-landing', 'plan') && is(h.effective.real_agent_checks, 'never', 'plan') && is(h.effective.budgets.hotfix, 5, 'plan');
    const carefulOk = careful.preset === 'careful' && is(c.effective.test_level, 'affected', 'plan') && is(c.effective.min_test_level, 'affected', 'plan')
      && is(c.effective.max_test_level, 'full', 'built-in') && is(c.effective.budgets.full, 90, 'workspace') && is(c.effective.final_verification_mode ?? c.effective.final_verification, 'full-suites-e2e', 'plan');
    const normalOk = normal.testing == null && JSON.stringify(n.testing) === '{}' && is(n.effective.test_level, 'change-only', 'built-in') && is(n.effective.budgets.full, 90, 'workspace');
    record('presets-effective', hotOk && carefulOk && normalOk,
      `hotfix ${JSON.stringify(h.effective)}\ncareful ${JSON.stringify(c.effective)}\nnormal ${JSON.stringify(n.effective)}`);
  });

  // ------------------------------------------------------------ 2. stage levels within and beyond limits
  await step('stage-levels', async () => {
    careOrch = await orchestratorOf(careful.run_id);
    const as = { run: careful.run_id, agent: careOrch };
    const full = await addStage(careful.run_id, 'Journal migration', ['--test-level', 'full', '--test-reason', 'touches the journal schema'], as);
    const aff = await addStage(careful.run_id, 'Refactor parser', ['--test-level', 'affected', '--test-reason', 'parser package only'], as);
    const low = await addStage(careful.run_id, 'Copy fix', ['--test-level', 'change-only', '--test-reason', 'docs only'], as);
    const noReason = await addStage(careful.run_id, 'No reason', ['--test-level', 'full'], as);
    const user = await addStage(careful.run_id, 'User hotfix', ['--test-level', 'hotfix', '--test-reason', 'the user says so']);
    const dflt = await addStage(careful.run_id, 'Default level', []);
    record('stage-levels', full.ok && full.stage?.test_level === 'full' && full.stage?.test_level_set_by?.role === 'agent'
      && aff.ok && aff.stage?.test_level === 'affected'
      && !low.ok && /ask the user/i.test(low.out) && !noReason.ok
      && user.ok && user.stage?.test_level === 'hotfix' && user.stage?.test_level_set_by?.role === 'user'
      && dflt.ok && !dflt.stage?.test_level,
    `full: ${full.stage?.test_level} by ${JSON.stringify(full.stage?.test_level_set_by)}; affected: ${aff.stage?.test_level}; change-only below min: exit ${low.code} "${low.out}"; no reason: "${noReason.out}"; user hotfix: ${user.stage?.test_level} by ${JSON.stringify(user.stage?.test_level_set_by)}; default: ${dflt.stage?.test_level ?? '(plan default)'}`);
    await selectPlan(careful.run_id, LEVELS);
    const chips = await page.locator('.plevel').allInnerTexts();
    await shot('level-chips', '.orch-main, .orch, main');
    await shot('level-chips-page');
    const chip = page.locator('button.plevel').first();
    await chip.click();
    const editor = await page.locator('.plevel-edit').first().isVisible().catch(() => false);
    await shot('level-editor', '.plevel-edit');
    await shot('level-editor-page');
    await page.keyboard.press('Escape');
    const beyond = await page.locator('.plevel.beyond').count();
    record('ui-level-chips', chips.length >= 5 && editor && beyond >= 1, `chips: ${chips.join(', ')}; editor open ${editor}; beyond-limit chips ${beyond}`);
    // The plan header's Testing indicator replaced the testing line; its hover keeps the summary.
    await page.locator('.orch-head .pd-strip').first().screenshot({ path: path.join(outDir, 'testing-summary-careful.png') }).catch(() => null);
    const summary = await page.locator('.orch-head .pd-chip[data-slider="testing"]').first().getAttribute('title').catch(() => '') ?? '';
    record('ui-testing-summary', /Affected/i.test(summary), `header: ${summary}`);
  });

  // ------------------------------------------------------------ 3. brief order + risky raise on a Normal plan
  let normalWorker;
  await step('brief-order', async () => {
    const notes = sb(['plan', 'notes', '--run', normal.run_id, '--set', NOTES]);
    if (!notes.ok) throw new Error(notes.out);
    const added = await addStage(normal.run_id, 'Core change');
    normalWorker = await workerOf(normal.run_id, added.stage.id);
    const brief = await briefOf(normalWorker.attempt);
    const at = (needle) => brief.indexOf(needle);
    const spec = at('Acceptance specification: Spec of Core change.');
    const notesAt = at('Plan notes (standing');
    const testing = at('TESTING FOR THIS STAGE');
    const knowledgeAt = at('Workspace knowledge for');
    const run = brief.slice(at('\nRun:\n'), at('\nDo not run:\n'));
    const dontRun = brief.slice(at('\nDo not run:\n'), at('\nLong runs go through Sambl'));
    writeFileSync(path.join(outDir, 'worker-brief.txt'), brief);
    record('brief-order', spec >= 0 && notesAt > spec && testing > notesAt && brief.includes('Never touch the live :4499 daemon.')
      // Run: the level's own commands; higher levels' commands only under "Do not run".
      && run.includes(CHANGE_ONLY) && !run.includes(AFFECTED) && dontRun.includes(AFFECTED) && dontRun.includes(FULL) && brief.includes('Level: change-only'),
    `spec at ${spec}, plan notes at ${notesAt}, testing at ${testing}, knowledge at ${knowledgeAt}; change-only command in the testing section: ${brief.slice(testing).includes(CHANGE_ONLY)}`);
  });
  await step('risky-raise', async () => {
    const w = normalWorker;
    await waitFor('worker ready', async () => (await screenOf(w.agent)).includes('fake agent ready'), 20_000);
    commitIn(w.checkout, ['core/engine.txt']);
    const first = await done(w);
    const raised = await attemptOf(w.attempt);
    const msg = await waitFor('risky message', async () => (await snap()).messages.find((m) => m.to === w.agent && m.message_type === 'risky_paths'), 10_000);
    const typed = await waitFor('message typed', async () => (await screenOf(w.agent)).includes(`[Sambl message ${msg.id}]`), 20_000).catch(() => false);
    const stageHeld = await stageBy(normal.run_id, 'Core change');
    const second = await done(w);
    const merged = await waitFor('merged', async () => (await stageBy(normal.run_id, 'Core change'))?.status === 'done', 20_000).catch(() => false);
    const planBranch = (await planOf(normal.run_id)).branches?.[0]?.plan_branch;
    const onBranch = planBranch ? git(LEVELS, ['log', '--format=%s', planBranch]).includes('change core/engine.txt') : false;
    record('risky-raise', !first.ok && /risky/i.test(first.out) && raised?.test_level?.level === 'affected' && raised?.test_level?.source === 'risky-paths'
      && stageHeld?.status === 'running' && msg.body.includes(AFFECTED) && msg.body.includes('TESTING FOR THIS STAGE') && typed && second.ok && merged && onBranch,
    `first done: exit ${first.code} "${first.out.split('\n')[0]}"; attempt level ${JSON.stringify(raised?.test_level)}; message ${msg.id} "${msg.subject}" typed ${typed}, has affected command ${msg.body.includes(AFFECTED)}; second done ok ${second.ok}; merged ${merged} on ${planBranch}: ${onBranch}`);
  });

  // ------------------------------------------------------------ 4. risky ceiling on the Hotfix plan
  await step('risky-ceiling', async () => {
    const a = await addStage(hotfix.run_id, 'Hotfix core A');
    const w = await workerOf(hotfix.run_id, a.stage.id, ['core/a.txt']);
    const held = await done(w);
    const item = await waitFor('ceiling item', async () => (await snap()).attention.find((x) => x.kind === 'risky-ceiling' && x.run_id === hotfix.run_id), 10_000);
    await selectPlan(hotfix.run_id, LEVELS);
    await page.locator('.attn-actions, .attn-actions-inline').filter({ hasText: /Accept the risk/ }).first().waitFor({ timeout: 10_000 }).catch(() => null);
    const buttons = await page.locator('button').filter({ hasText: /Allow|Accept the risk/ }).allInnerTexts();
    await shot('risky-ceiling-page');
    const accept = sb(['plan', 'risky', '--run', hotfix.run_id, '--attempt', w.attempt, '--accept-risk']);
    const told = await waitFor('answer message', async () => (await snap()).messages.find((m) => m.to === w.agent && m.message_type === 'risky_paths' && /accepted the risk/.test(m.body)), 10_000).catch(() => null);
    const again = await done(w);
    const mergedA = await waitFor('A merged', async () => (await stageBy(hotfix.run_id, 'Hotfix core A'))?.status === 'done', 20_000).catch(() => false);
    const stageA = await stageBy(hotfix.run_id, 'Hotfix core A');
    record('risky-ceiling-accept', !held.ok && /max level/.test(held.out) && item.test_level === 'affected' && buttons.some((b) => /Allow/.test(b)) && buttons.some((b) => /Accept the risk/.test(b))
      && accept.ok && told && again.ok && mergedA && stageA?.risk_accepted === 'affected',
    `held: "${held.out.split('\n')[0]}"; item "${item.label}"; UI buttons ${JSON.stringify(buttons)}; accept ${accept.out}; worker told ${!!told}; done again ${again.ok}; merged ${mergedA}; risk_accepted ${stageA?.risk_accepted}`);

    const b = await addStage(hotfix.run_id, 'Hotfix core B');
    const wb = await workerOf(hotfix.run_id, b.stage.id, ['core/b.txt']);
    const heldB = await done(wb);
    await waitFor('ceiling item B', async () => (await snap()).attention.find((x) => x.kind === 'risky-ceiling' && x.run_id === hotfix.run_id), 10_000);
    const allow = sb(['plan', 'risky', '--run', hotfix.run_id, '--attempt', wb.attempt, '--allow']);
    const raisedB = await waitFor('B raised', async () => { const at = await attemptOf(wb.attempt); return at?.test_level?.level === 'affected' ? at : null; }, 10_000).catch(() => null);
    const stageB = await stageBy(hotfix.run_id, 'Hotfix core B');
    const againB = await done(wb);
    const mergedB = await waitFor('B merged', async () => (await stageBy(hotfix.run_id, 'Hotfix core B'))?.status === 'done', 20_000).catch(() => false);
    record('risky-ceiling-allow', !heldB.ok && allow.ok && raisedB && stageB?.test_level === 'affected' && stageB?.test_level_set_by?.role === 'user' && againB.ok && mergedB,
      `allow ${allow.out}; attempt level ${JSON.stringify(raisedB?.test_level)}; step level ${stageB?.test_level} by ${JSON.stringify(stageB?.test_level_set_by)}; done again ${againB.ok} ${againB.out.split('\n')[0]}; merged ${mergedB}`);
  });

  // ------------------------------------------------------------ 5. final verification: pass, requeue, fail
  await step('verify-pass', async () => {
    const s = await snap();
    const stages = stagesOf(s, s.runs.find((r) => r.id === normal.run_id));
    const verify = stages.at(-1);
    if (!verify?.auto_added) throw new Error(`no auto-added Verify plan stage: ${stages.map((x) => x.title).join(', ')}`);
    await setStage(normal.run_id, verify.id, 'running');
    const finished = await waitFor('verify finished', async () => {
      const now = await snap();
      const st = now.stages.find((x) => x.id === verify.id);
      return ['done', 'failed'].includes(st?.status) || now.attempts.some((a) => a.stage_id === verify.id) ? now : null;
    }, 120_000);
    const check = finished.checks.filter((c) => c.stage_id === verify.id).at(-1);
    const st = finished.stages.find((x) => x.id === verify.id);
    record('verify-pass-no-agent', st?.status === 'done' && check?.status === 'pass' && !finished.attempts.some((a) => a.stage_id === verify.id)
      && check.commands.some((c) => c.command === FULL) && check.commands.some((c) => c.command === E2E),
    `stage ${st?.status}; check ${check?.id} ${check?.status}; steps ${check?.commands.map((c) => `${c.kind ?? ''}:${c.command}`).join(' | ')}`);
    await selectPlan(normal.run_id, LEVELS);
    await page.locator('.checks').first().waitFor({ timeout: 10_000 }).catch(() => null);
    const hist = page.locator('.checks-history li, .checks-history > *').first();
    if (await hist.count()) { await hist.click().catch(() => null); await sleep(300); }
    const checksText = await page.locator('.checks').first().innerText().catch(() => '');
    await shot('checks-section', '.checks');
    await shot('checks-page');
    // The opened check (long merge command, log) stays inside the checks section.
    const overflow = await page.locator('.checks').first().evaluate((el) => {
      const right = el.getBoundingClientRect().right;
      return Math.max(0, ...[...el.querySelectorAll('*')].map((child) => child.getBoundingClientRect().right - right));
    }).catch(() => -1);
    record('ui-checks-section', /Verify plan/i.test(checksText) && /pass/i.test(checksText) && overflow >= 0 && overflow < 1,
      `${checksText.split('\n').slice(0, 6).join(' / ')}; widest child sticks out ${overflow} px`);
  });
  await step('verify-requeue-and-fail', async () => {
    const added = await addStage(normal.run_id, 'Late change');
    const order = stagesOf(await snap(), await planOf(normal.run_id)).map((x) => x.title);
    const w = await workerOf(normal.run_id, added.stage.id, ['broken.txt']);
    const d = await done(w);
    const requeued = await waitFor('verify requeued', async () => {
      const s = await snap();
      const stages = stagesOf(s, s.runs.find((r) => r.id === normal.run_id));
      const v = stages.find((x) => x.auto_added);
      return v?.status === 'queued' && stages.at(-1).id === v.id ? { v, s, stages } : null;
    }, 60_000);
    const told = requeued.s.messages.some((m) => m.run_id === normal.run_id && m.message_type === 'verify_requeued');
    record('verify-requeued', d.ok && told, `order when added: ${order.join(', ')}; after merge: ${requeued.stages.map((x) => `${x.title}:${x.status}`).join(', ')}; verify_requeued message ${told}`);
    await setStage(normal.run_id, requeued.v.id, 'running');
    const attempt = await waitFor('verify agent', async () => (await snap()).attempts.find((a) => a.stage_id === requeued.v.id && a.agent_id && a.status === 'running'), 120_000);
    const check = (await snap()).checks.filter((c) => c.stage_id === requeued.v.id).at(-1);
    const brief = await briefOf(attempt.id);
    writeFileSync(path.join(outDir, 'verify-agent-brief.txt'), brief);
    record('verify-fail-starts-agent', check?.status === 'fail' && brief.includes('FINAL VERIFICATION FAILED') && brief.includes('Late change'),
      `check ${check?.id} ${check?.status} (${check?.failing_command ?? check?.failed_command ?? ''}); agent ${attempt.agent_id} started; brief names the failure ${brief.includes('FINAL VERIFICATION FAILED')}`);
    await selectPlan(normal.run_id, LEVELS);
    await sleep(500);
    await shot('checks-failed', '.checks');
  });

  // ------------------------------------------------------------ 6. knowledge in step with the base branch
  await step('knowledge-sync', async () => {
    const ka = await createPlan('Knowledge plan', KNOW, 'normal');
    const kb = await createPlan('Other plan', KNOW, 'normal');
    const orch = await orchestratorOf(ka.run_id);
    const s1 = await addStage(ka.run_id, 'Add dev script');
    const w = await workerOf(ka.run_id, s1.stage.id, ['tools/dev.cjs']);
    const proposed = sb(['workspace', 'knowledge', 'propose', '--section', 'run', '--title', 'Start the dev script', '--body', 'Run `node tools/dev.cjs`.', '--reason', 'Added it in this stage.', '--path', 'tools/dev.cjs'], w);
    const kp = (await snap()).knowledge_proposals.find((p) => p.title === 'Start the dev script');
    const accepted = sb(['workspace', 'knowledge', 'accept', kp.id]);
    const entry = (await snap()).knowledge.find((e) => e.title === 'Start the dev script');
    const shown = sb(['workspace', 'knowledge', 'show', '--root', KNOW]);
    record('knowledge-pending-landing', proposed.ok && kp?.origin?.run_id === ka.run_id && accepted.ok && entry?.origin?.run_id === ka.run_id && /PENDING LANDING/.test(shown.out) && !/STALE/.test(shown.out.split('\n').find((l) => l.includes('Start the dev script')) ?? ''),
      `proposal ${kp?.id} origin ${JSON.stringify(kp?.origin)}; entry ${entry?.id}; show: ${shown.out.split('\n').find((l) => l.includes('Start the dev script'))}`);
    // Another plan based on main does not see it; a new stage of the origin plan does.
    const other = await addStage(kb.run_id, 'Other work');
    const wo = await workerOf(kb.run_id, other.stage.id);
    const otherBrief = await briefOf(wo.attempt);
    const d = await done(w);
    await waitFor('KA stage done', async () => (await stageBy(ka.run_id, 'Add dev script'))?.status === 'done', 20_000);
    const s2 = await addStage(ka.run_id, 'Use dev script');
    const w2 = await workerOf(ka.run_id, s2.stage.id);
    const ownBrief = await briefOf(w2.attempt);
    const ownLine = ownBrief.split('\n').find((line) => line.includes('Start the dev script')) ?? '';
    record('knowledge-hidden-from-main-plan', d.ok && !otherBrief.includes('Start the dev script') && ownBrief.includes('Start the dev script') && !ownLine.includes('STALE'),
      `other plan's brief has it: ${otherBrief.includes('Start the dev script')}; origin plan's next brief: ${ownLine}`);
    await page.bringToFront();
    const wsKnow = page.locator(`.side button.ws-knowledge[aria-label^="know workspace knowledge"]`);
    let pendingBadge = 0;
    if (await wsKnow.count()) {
      await wsKnow.first().click();
      await page.locator('.kn-pending-landing').first().waitFor({ timeout: 5_000 }).catch(() => null);
      pendingBadge = await page.locator('.kn-pending-landing').count();
      await shot('knowledge-pending-landing-page');
      await page.keyboard.press('Escape');
    }
    const dd = await done(w2);
    await waitFor('KA stage 2 done', async () => (await stageBy(ka.run_id, 'Use dev script'))?.status === 'done', 20_000);
    const landed = await landPlan(ka.run_id);
    const after = await waitFor('landed entry', async () => { const e = (await snap()).knowledge.find((x) => x.id === entry.id); return e?.origin?.landed || e?.origin == null || e?.origin?.landed_at ? e : null; }, 20_000).catch(() => null);
    const shownAfter = sb(['workspace', 'knowledge', 'show', '--root', KNOW]);
    record('knowledge-workspace-wide-after-land', dd.ok && landed.ok && !/PENDING LANDING/.test(shownAfter.out) && shownAfter.out.includes('Start the dev script'),
      `land ${landed.out.slice(0, 200)}; entry origin ${JSON.stringify(after?.origin)}; UI pending badges before landing ${pendingBadge}`);
    const review = await waitFor('review message', async () => (await snap()).messages.find((m) => m.run_id === ka.run_id && m.message_type === 'knowledge_review'), 20_000);
    const typed = await waitFor('review typed', async () => (await screenOf(orch)).includes(`[Sambl message ${review.id}]`), 30_000).catch(() => false);
    const reviewJson = sbJson(['workspace', 'knowledge', 'review', '--run', ka.run_id]);
    writeFileSync(path.join(outDir, 'orchestrator-screen.txt'), await screenOf(orch));
    record('knowledge-review-task', review.to === orch || review.to === 'orchestrator' ? typed : false,
      `message ${review.id} to ${review.to} "${review.subject}" typed into ${orch}: ${typed}; review ${JSON.stringify(reviewJson).slice(0, 400)}`);
    await selectPlan(ka.run_id, KNOW);
    await page.locator('.kn-review').first().waitFor({ timeout: 10_000 }).catch(() => null);
    const summaryOpen = await page.locator('.kn-review').first().innerText().catch(() => '');
    await shot('landing-summary-open', '.kn-review');
    await shot('landing-summary-page');
    const closed = sb(['workspace', 'knowledge', 'review', '--run', ka.run_id, '--done', '--obsolete', 'the old manual start']);
    const marked = await waitFor('needs review', async () => { const e = (await snap()).knowledge.find((x) => x.id === entry.id); return e?.needs_review ? e : null; }, 10_000).catch(() => null);
    const shownDone = sb(['workspace', 'knowledge', 'show', '--root', KNOW]);
    await sleep(800);
    const summaryClosed = await page.locator('.kn-review').first().innerText().catch(() => '');
    await shot('landing-summary-closed', '.kn-review');
    record('knowledge-review-done', closed.ok && /NEEDS REVIEW/.test(shownDone.out) && !!marked && /open|review/i.test(summaryOpen) && /Closed/i.test(summaryClosed),
      `review --done: ${closed.out.split('\n')[0]}; entry needs_review ${JSON.stringify(marked?.needs_review)}; UI summary open: "${summaryOpen.split('\n').slice(0, 2).join(' / ')}", closed: "${summaryClosed.split('\n').slice(0, 2).join(' / ')}"`);
    const wsKnow2 = page.locator('.side button.ws-knowledge').filter({ has: page.locator('svg') });
    const btn = page.locator(`.side button.ws-knowledge[aria-label^="know workspace knowledge"]`);
    if (await btn.count()) { await btn.first().click(); await page.locator('.kn-needs-review').first().waitFor({ timeout: 5_000 }).catch(() => null); await shot('knowledge-needs-review-page'); }
    record('ui-knowledge-badges', pendingBadge > 0 && (await page.locator('.kn-needs-review').count()) > 0 && (await wsKnow2.count()) >= 0,
      `pending-landing badges before landing ${pendingBadge}; needs-review badges after review ${await page.locator('.kn-needs-review').count()}`);
    await page.keyboard.press('Escape');
  });

  // ------------------------------------------------------------ 7. Plan settings and presets in the UI
  await step('ui-plan-settings', async () => {
    await selectPlan(hotfix.run_id, LEVELS);
    await page.locator('.orch-settings-gear').first().click();
    const section = page.locator('.ps-field.testing-section').first();
    await section.waitFor({ timeout: 10_000 });
    await section.scrollIntoViewIfNeeded();
    await sleep(400);
    const effective = Object.fromEntries(await section.locator('.tset-row').evaluateAll((rows) => rows.map((row) => [row.dataset.field, row.querySelector('.tset-effective')?.textContent ?? ''])));
    await shot('plan-settings-hotfix');
    await section.screenshot({ path: path.join(outDir, 'plan-settings-testing.png') }).catch(() => null);
    const values = Object.values(effective);
    record('ui-plan-settings', values.some((v) => v === 'Hotfix (from plan)') && values.some((v) => /After landing \(from plan\)/i.test(v)) && values.some((v) => /\(from workspace\)/.test(v)) && values.some((v) => /\(built-in/.test(v)),
      JSON.stringify(effective));
    await page.keyboard.press('Escape');
    await sleep(300);
    const newPlan = page.locator('.side button[aria-label^="New plan in "]').first();
    if (await newPlan.count()) { await newPlan.click(); await sleep(500); }
    // The create-plan dialog's sliders replaced the preset picker (plan run-80818).
    const sliders = await page.locator('.pd-dialog .pd-row').count();
    await shot('create-plan-dialog-page');
    record('ui-preset-picker', sliders === 4, `create-plan dialog sliders visible: ${sliders}`);
    await page.keyboard.press('Escape');
  });

  // ------------------------------------------------------------ 8. demo mode (no daemon): Settings > Testing, New workspace presets, plan header
  await step('ui-demo', async () => {
    const demo = await context.newPage();
    demo.on('pageerror', (error) => errors.push(`demo: ${error.message}`));
    await demo.goto(`${UI}?demo=1`);
    await demo.waitForSelector('.side', { timeout: 20_000 });
    await demo.locator('.plan-item').filter({ hasText: 'Checkout redesign' }).first().click();
    await demo.waitForSelector('.orch-head, .orch-title-row', { timeout: 10_000 });
    await sleep(500);
    const header = await demo.locator('.orch-head .pd-chip[data-slider="testing"]').first().getAttribute('title').catch(() => '') ?? '';
    const chips = await demo.locator('.plevel').count();
    await demo.screenshot({ path: path.join(outDir, 'demo-plan.png') });
    await demo.locator('button[aria-label="Settings"]').first().click();
    const testing = demo.locator('.settings-section.testing-section').first();
    await testing.waitFor({ timeout: 10_000 });
    await testing.scrollIntoViewIfNeeded();
    await sleep(300);
    const globalRows = await testing.locator('.tset-row').count();
    await testing.screenshot({ path: path.join(outDir, 'demo-settings-testing.png') }).catch(() => null);
    await demo.keyboard.press('Escape');
    await sleep(300);
    await demo.getByText('New workspace', { exact: true }).first().click();
    await demo.locator('.wsform .pd-row[data-slider="testing"]').first().waitFor({ timeout: 10_000 });
    const presets = await demo.locator('.wsform .pd-row[data-slider="testing"] .pd-tick').allInnerTexts();
    await demo.screenshot({ path: path.join(outDir, 'demo-new-workspace-presets.png') });
    await demo.close();
    record('ui-demo', /^Testing: /.test(header) && chips > 0 && globalRows >= 8 && presets.join(',') === 'Hotfix,Normal,Careful,Release',
      `header "${header}"; level chips ${chips}; Settings > Testing rows ${globalRows}; presets ${presets.join(', ')}`);
  });
} catch (error) {
  record('testing-levels-scenario', false, error instanceof Error ? error.stack ?? error.message : String(error));
} finally {
  record('no-page-errors', errors.length === 0, errors.slice(0, 5).join(' | ') || 'none');
  await browser.close().catch(() => null);
  server.close();
  stopDaemon();
  for (const p of fakeProcesses()) killTree(p.ProcessId);
}
writeFileSync(path.join(outDir, 'e2e-results.json'), `${JSON.stringify({ at: new Date().toISOString(), results }, null, 2)}\n`);
const failed = results.filter((r) => !r.pass);
console.log(`${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
