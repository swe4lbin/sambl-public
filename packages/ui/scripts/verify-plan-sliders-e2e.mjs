// End-to-end check of the create-plan dialog's sliders (plan run-80818) against an isolated daemon
// (never :4499) with a rustc-built fake `omp`/`claude`. Run after `pnpm build` in packages/ui and
// `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-plan-sliders-e2e.mjs
// It copies the binaries into %TEMP%/sambl-plan-sliders-e2e and runs a daemon on SAMBL_E2E_PORT
// (default 4733) with its own data folder and API token (scripts/lib/daemon-auth.mjs), and closes
// the Overview the UI opens on before it clicks the sidebar. About 3 minutes. Checks, through the UI:
//   - New plan starts at Normal / Brief me / Balanced / Up to 2; moving sliders and Create writes
//     the stops' settings into the new plan (testing layer, autonomy, granularity, max_workers and
//     worktree policy), read back from the daemon's snapshot;
//   - every stop of every slider (Release included) and a Testing value edited under Advanced
//     (Custom), read back with `sambl plan settings --json` and `sambl plan testing --json` and
//     compared with the plan notes' table of the stops;
//   - "Make these the defaults" stores the positions as the workspace's plan_slider_defaults, and
//     the next New plan starts there;
//   - a value under Advanced that matches no stop reads Custom and is created as edited;
//   - New subplan starts as "Same as <parent>" and the subplan gets the parent's settings;
//   - Claude Code's permission mode (plan run-83142): each Autonomy stop on a Claude plan writes
//     claude_permission_mode (default for Ask first and Ask on changes, none for Brief me and Full
//     auto), and the plan's fake Claude orchestrator starts with `--permission-mode default`
//     exactly at those two stops (`--dangerously-skip-permissions` at Full auto), read from the
//     argv the fake agent writes and the pane's restart profile; Advanced's permission mode
//     control turns Autonomy Custom and back; screenshots permission-*.png at 1440 px;
//   - the warnings (Nobody checks this plan, broad steps in parallel) show for their combinations;
//   - screenshots at 1440, 1024 and 600 px;
//   - the plan header: the four indicators read the plan's stops (Custom in the warning colour),
//     clicking one opens its slider in place and Esc closes it, moving it writes run-set-settings;
//     an orchestrator suggestion (`sambl plan suggest` as the plan's fake orchestrator) shows the
//     banner with the accent border on its indicator, Keep dismisses and Use applies it; the
//     drawer under 900 px. Measured step times need finished attempts and are covered by vitest
//     (plan-sliders-header.test.tsx);
//   - Parallel = Up to 2 on a three-member parallel group: at most two workers at once, and the
//     step after the group starts only once all three merged (from a checkout holding all three);
//   - header sliders moved mid-run: the settings change, the orchestrator gets only the existing
//     plan-settings notice (typed for Step size alone), the running worker gets nothing;
//   - screenshots at 1440, 1024 and 600 px (below 700 px the phone layout), and side-by-side
//     images with the mockup's screenshots from the local branch mockup/plan-sliders, written to
//     VERIFY_COMPARE_OUT (default <scratch>/compare), never into the repo.
// Output: docs/verification/plan-sliders/ (VERIFY_OUT=<dir>): e2e-results.json and *.png.
import path from 'node:path';
import os from 'node:os';
import { fileURLToPath } from 'node:url';
import { createServer } from 'node:http';
import { readFile } from 'node:fs/promises';
import { copyFileSync, existsSync, mkdirSync, openSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import { chromium } from 'playwright-core';
import { authFetch, freePort, uiQuery } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/plan-sliders');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4733);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const SCRATCH = path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-plan-sliders-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const REPO = path.join(SCRATCH, 'sliders-repo');
const WT_ROOT = path.join(SCRATCH, 'wt');
const ARGV_DIR = path.join(SCRATCH, 'argv');
const DATA = path.join(SCRATCH, 'data');
// The UI's origin is known before the daemon starts, which lists it in SAMBL_ALLOWED_ORIGINS.
const UI_ORIGIN = `http://127.0.0.1:${await freePort()}`;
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
async function waitFor(label, fn, timeout = 20_000, every = 400) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try { last = await fn(); if (last) return last; } catch (error) { last = error; }
    await sleep(every);
  }
  throw new Error(`timed out waiting for ${label}${last instanceof Error ? `: ${last.message}` : ''}`);
}
/** fetch with the test daemon's API token. */
const api = authFetch(DATA);
const snap = async () => (await api(`${DAEMON}/snapshot?full=1`)).json();
async function cmd(params) {
  const res = await api(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: Date.now(), method: 'cmd', params }) });
  const body = await res.json();
  if (body.error) throw new Error(`${params.kind}: ${JSON.stringify(body.error)}`);
  return body.result;
}
const planNamed = async (title) => (await snap()).runs.find((run) => run.title === title);
/** The copied `sambl` CLI against the test daemon; `env` adds e.g. SAMBL_AGENT_ID. */
function sb(args, env = {}) {
  return execFileSync(path.join(BIN, 'sambl.exe'), args, { env: { ...cleanEnv(), SAMBL_DAEMON_URL: DAEMON, SAMBL_DATA_DIR: DATA, ...env }, encoding: 'utf8', timeout: 30_000, windowsHide: true });
}
const sbJson = (args, env) => JSON.parse(sb([...args, '--json'], env));
/** A pane's screen text (escape sequences removed), via `session-tail`. */
async function paneText(agentId) {
  const r = await cmd({ kind: 'session-tail', agent_id: agentId, max_bytes: 65_536 });
  return String(r.tail ?? '').replace(/\x1b\[(\d*)C/g, (_, n) => ' '.repeat(Number(n || 1))).replace(/\x1b\[[0-9;?]*[ -/]*[@-~]/g, '').replace(/\x1b\][^\x07]*\x07/g, '');
}
/** The lines the fake agent echoed back, i.e. everything typed into the pane. */
// Each echo is numbered by the fake; the raw stream may show one wrapped at the pane's width and redrawn in full,
// so a number keeps its longest text.
const typedLines = async (agentId) => {
  const byNumber = new Map();
  for (const m of (await paneText(agentId)).matchAll(/got#(\d+): ([^\r\n>]*)/g)) {
    const n = Number(m[1]);
    const text = m[2].trim();
    if ((byNumber.get(n) ?? '').length < text.length) byNumber.set(n, text);
  }
  return [...byNumber.keys()].sort((a, b) => a - b).map((n) => byNumber.get(n));
};
const liveAttempts = (s, runId) => s.attempts.filter((a) => a.run_id === runId && (a.status === 'created' || a.status === 'running'));
const stageOf = (s, runId, title) => { const run = s.runs.find((r) => r.id === runId); return s.stages.find((x) => run.pipeline.stages.includes(x.id) && x.title === title); };
const sortKeys = (value) => (Array.isArray(value) ? value.map(sortKeys) : value && typeof value === 'object'
  ? Object.fromEntries(Object.keys(value).sort().filter((k) => value[k] != null).map((k) => [k, sortKeys(value[k])])) : value);
const sameJson = (a, b) => JSON.stringify(sortKeys(a ?? {})) === JSON.stringify(sortKeys(b ?? {}));

/** A rule of the input box the fake draws, as Rust escapes. */
const BOX_RULE = '\\u{2500}'.repeat(40);

/**
 * Stand-in for `omp`/`claude`: prints a prompt and echoes what is typed into it.
 * It draws an input box (a prompt between two rules, as verify-briefs-loop-e2e's
 * fake does): the daemon types only into an empty box it recognises (kn-80802).
 * With FAKE_ARGV_DIR set it first writes its arguments, one per line, to
 * <dir>/<SAMBL_AGENT_ID>.txt.
 */
const FAKE_AGENT = `use std::io::{BufRead, Write};
const SAMBL_BOX: &str = "\\r\\n${BOX_RULE}\\r\\n\\u{276F} \\r\\n${BOX_RULE}";
fn main() {
    if let (Some(dir), Some(agent)) = (std::env::var_os("FAKE_ARGV_DIR"), std::env::var_os("SAMBL_AGENT_ID")) {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let mut file = std::path::Path::new(&dir).join(agent);
        file.set_extension("txt");
        let _ = std::fs::write(file, args.join("\\n"));
    }
    let mut out = std::io::stdout();
    let _ = write!(out, "fake agent ready\\r\\n{SAMBL_BOX}");
    let _ = out.flush();
    let mut n = 0u32;
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        n += 1;
        let _ = write!(out, "got#{n}: {}\\r\\n{SAMBL_BOX}", line.trim());
        let _ = out.flush();
    }
    loop { std::thread::park(); }
}
`;

function gitInit(dir) {
  mkdirSync(dir, { recursive: true });
  execFileSync('git', ['init', '-q', '-b', 'main'], { cwd: dir });
  writeFileSync(path.join(dir, 'README.md'), 'plan sliders e2e\n');
  execFileSync('git', ['add', '-A'], { cwd: dir });
  execFileSync('git', ['-c', 'user.name=sliders-e2e', '-c', 'user.email=sliders-e2e@example.invalid', 'commit', '-qm', 'init'], { cwd: dir });
}

log(`scratch ${SCRATCH}, daemon ${DAEMON}, binaries from ${BIN_SRC}`);
stopDaemon();
for (const p of fakeProcesses()) killTree(p.ProcessId);
await sleep(500);
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, WT_ROOT, ARGV_DIR]) mkdirSync(dir, { recursive: true });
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
  env.SAMBL_ALLOWED_ORIGINS = UI_ORIGIN;
  env.SAMBL_CLAUDE_BIN = path.join(FAKEBIN, 'claude.exe');
  env.CLAUDE_CONFIG_DIR = path.join(SCRATCH, 'claude-config');
  env.FAKE_ARGV_DIR = ARGV_DIR;
  // Fake agents: the machine's free memory must not hold dispatch (memory-aware dispatch).
  env.SAMBL_TEST_FREE_MEMORY_MB = '262144';
  assertIsolatedDaemonEnv(env);
  const out = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { cwd: REPO, env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
}
await waitFor('daemon', async () => (await snap()).cursor !== undefined, 30_000);

// A first plan so the workspace shows in the sidebar (created without sliders, like `sambl up`).
{
  const res = await api(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params: { kind: 'run-create', name: 'Base plan', root: REPO } }) });
  const body = await res.json();
  if (body.error) throw new Error(`run-create: ${JSON.stringify(body.error)}`);
}
await waitFor('base plan', () => planNamed('Base plan'));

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
const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
const context = await browser.newContext({ reducedMotion: 'reduce', viewport: { width: 1440, height: 900 } });
const page = await context.newPage();
const errors = [];
page.on('pageerror', (error) => errors.push(error.message));
page.on('console', (message) => { if (message.type() === 'error' && !/Failed to load resource|ERR_CONNECTION_REFUSED|net::ERR/.test(message.text())) errors.push(`console: ${message.text()}`); });
const shot = (name) => page.screenshot({ path: path.join(outDir, `${name}.png`) }).catch((error) => log(`shot ${name}: ${error.message.split('\n')[0]}`));
async function step(id, fn) {
  try { await fn(); } catch (error) {
    record(id, false, `error: ${error instanceof Error ? error.stack ?? error.message : String(error)}`);
    await shot(`fail-${id}`);
    await page.keyboard.press('Escape').catch(() => null);
  }
}
const positions = () => page.$$eval('.pd-dialog .pd-range', (els) => els.map((el) => el.getAttribute('aria-valuetext')));
const tick = (slider, stop) => page.click(`.pd-dialog .pd-row[data-slider="${slider}"] .pd-tick[data-stop="${stop}"]`);
async function openNewPlan() {
  await page.locator('.side button[aria-label^="New plan in "]').first().click();
  await page.waitForSelector('.pd-dialog');
}
async function create(name, ready = (run) => run.settings?.max_workers != null || run.settings?.worktree_policy === 'main') {
  await page.fill('.pd-dialog .pd-field input', name);
  await page.click('.pd-dialog button[type="submit"]');
  await page.waitForSelector('.pd-dialog', { state: 'detached', timeout: 10_000 });
  // run-create, then run-set-settings once the plan is in the snapshot.
  return waitFor(`plan ${name} with its settings`, async () => { const run = await planNamed(name); return run && ready(run) ? run : null; }, 15_000);
}

try {
  await page.goto(`${UI_ORIGIN}/?daemon=${DAEMON}&${uiQuery(DATA)}`);
  await page.waitForSelector('.side', { timeout: 20_000 });
  // The UI opens on the Overview, which covers the sidebar and the Plan view: Esc closes it.
  await sleep(300);
  if (await page.locator('.hc-home[data-open="true"]').count()) {
    await page.keyboard.press('Escape');
    await page.waitForSelector('.hc-home[data-open="true"]', { state: 'detached', timeout: 10_000 });
  }
  await sleep(300);

  await step('create-writes-stops', async () => {
    await openNewPlan();
    const start = await positions();
    await shot('create-1440');
    await tick('testing', 'careful');
    await tick('autonomy', 'ask-first');
    await tick('size', 'focused');
    await tick('parallel', '3');
    const run = await create('Sliders plan');
    const s = run.settings;
    const ok = start.join() === 'Normal,Brief me,Balanced,Up to 2'
      && s.testing?.test_level === 'affected' && s.testing?.min_test_level === 'affected'
      && s.start_policy === 'manual' && s.auto_accept_stages === false && s.auto_accept_knowledge === false && s.claude_skip_permissions === false
      && s.granularity === 'focused' && s.max_workers === 3 && s.worktree_policy === 'isolated';
    record('create-writes-stops', ok, `start ${start.join(' / ')}; settings ${JSON.stringify(s)}`);
  });

  // Every stop of every slider, created from the dialog and read back with `sambl plan settings
  // --json` and `sambl plan testing --json` against the plan notes' table.
  const TESTING_STOPS = {
    hotfix: { test_level: 'hotfix', max_test_level: 'hotfix', final_verification: { mode: 'full-suites', when: 'after-landing' }, real_agent_checks: 'never', budgets: { hotfix: 5 } },
    normal: {},
    careful: { test_level: 'affected', min_test_level: 'affected', final_verification: { mode: 'full-suites-e2e', when: 'before-landing' } },
    release: { test_level: 'full', min_test_level: 'full', max_test_level: 'full', final_verification: { mode: 'full-suites-e2e', when: 'before-landing' }, real_agent_checks: 'every-stage' },
  };
  const AUTONOMY_STOPS = {
    'ask-first': { start_policy: 'manual', auto_accept_stages: false, auto_accept_knowledge: false, claude_skip_permissions: false, claude_permission_mode: 'default' },
    'ask-on-changes': { start_policy: 'auto', auto_accept_stages: false, auto_accept_knowledge: false, claude_skip_permissions: false, claude_permission_mode: 'default' },
    'brief-me': { start_policy: 'auto', auto_accept_stages: true, auto_accept_knowledge: true, claude_skip_permissions: false, claude_permission_mode: undefined },
    'full-auto': { start_policy: 'auto', auto_accept_stages: true, auto_accept_knowledge: true, claude_skip_permissions: true, claude_permission_mode: undefined },
  };
  /** Effective testing value per plan-layer key, as `plan testing --json` names it. */
  const effectiveOf = (eff) => ({
    test_level: eff.test_level, min_test_level: eff.min_test_level, max_test_level: eff.max_test_level,
    'final_verification.mode': eff.final_verification_mode, 'final_verification.when': eff.final_verification_when, real_agent_checks: eff.real_agent_checks,
  });
  const flat = (layer) => {
    const out = {};
    for (const [key, value] of Object.entries(layer)) {
      if (key === 'budgets') continue;
      if (value && typeof value === 'object') for (const [k, v] of Object.entries(value)) out[`${key}.${k}`] = v; else out[key] = value;
    }
    return out;
  };
  /** Mismatches between a plan's CLI-reported settings and the stops' table. */
  function checkStops(name, settingsInfo, testingInfo, { testing, autonomy, size, parallel }) {
    const s = settingsInfo.settings;
    const bad = [];
    const want = (what, got, expected) => { if (JSON.stringify(got) !== JSON.stringify(expected)) bad.push(`${what} ${JSON.stringify(got)} != ${JSON.stringify(expected)}`); };
    if (testing !== undefined) {
      if (!sameJson(s.testing, TESTING_STOPS[testing])) bad.push(`testing layer ${JSON.stringify(s.testing)} != ${JSON.stringify(TESTING_STOPS[testing])}`);
      if (!sameJson(testingInfo.testing, TESTING_STOPS[testing])) bad.push(`plan testing layer ${JSON.stringify(testingInfo.testing)}`);
      const eff = effectiveOf(testingInfo.effective);
      const expected = flat(TESTING_STOPS[testing]);
      for (const [key, sourced] of Object.entries(eff)) {
        if (key in expected) { if (sourced.value !== expected[key] || sourced.source !== 'plan') bad.push(`effective ${key} ${JSON.stringify(sourced)}`); }
        else if (sourced.source === 'plan') bad.push(`effective ${key} from the plan: ${JSON.stringify(sourced)}`);
      }
      if (testing === 'hotfix' && (testingInfo.effective.budgets?.hotfix?.value !== 5 || testingInfo.effective.budgets?.hotfix?.source !== 'plan')) bad.push(`hotfix budget ${JSON.stringify(testingInfo.effective.budgets?.hotfix)}`);
    }
    if (autonomy) {
      for (const [key, value] of Object.entries(AUTONOMY_STOPS[autonomy])) want(key, s[key], value);
      want('effective auto_accept_stages', settingsInfo.effective.auto_accept_stages, AUTONOMY_STOPS[autonomy].auto_accept_stages);
      want('effective auto_accept_knowledge', settingsInfo.effective.auto_accept_knowledge, AUTONOMY_STOPS[autonomy].auto_accept_knowledge);
    }
    if (size) want('granularity', s.granularity, size);
    if (parallel) { want('max_workers', s.max_workers, parallel); want('worktree_policy', s.worktree_policy, parallel === 1 ? 'auto-when-busy' : 'isolated'); }
    return bad.length ? `${name}: ${bad.join('; ')}` : '';
  }
  const LABEL = { hotfix: 'Hotfix', normal: 'Normal', careful: 'Careful', release: 'Release', 'ask-first': 'Ask first', 'ask-on-changes': 'Ask on changes', 'brief-me': 'Brief me', 'full-auto': 'Full auto',
    broad: 'Broad', balanced: 'Balanced', focused: 'Focused', 1: 'One at a time', 2: 'Up to 2', 3: 'Up to 3', 4: 'Up to 4' };

  await step('stops-table', async () => {
    const combos = [
      { name: 'Stops hotfix', testing: 'hotfix', autonomy: 'ask-first', size: 'broad', parallel: 1 },
      { name: 'Stops normal', testing: 'normal', autonomy: 'ask-on-changes', size: 'balanced', parallel: 2 },
      { name: 'Stops careful', testing: 'careful', autonomy: 'brief-me', size: 'focused', parallel: 3 },
      { name: 'Stops release', testing: 'release', autonomy: 'full-auto', size: 'focused', parallel: 4 },
    ];
    const problems = [];
    const seen = [];
    for (const combo of combos) {
      await openNewPlan();
      for (const slider of ['testing', 'autonomy', 'size', 'parallel']) await tick(slider, String(combo[slider]));
      const shown = await positions();
      const expectShown = ['testing', 'autonomy', 'size', 'parallel'].map((slider) => LABEL[combo[slider]]).join();
      if (shown.join() !== expectShown) problems.push(`${combo.name}: dialog shows ${shown.join(' / ')}`);
      const run = await create(combo.name);
      const bad = checkStops(combo.name, sbJson(['plan', 'settings', '--run', run.id]), sbJson(['plan', 'testing', '--run', run.id]), combo);
      if (bad) problems.push(bad);
      seen.push(`${combo.name} ${shown.join('/')}`);
    }
    // Custom via Advanced: Testing at Normal, then the plan's default stage level set to Full by hand.
    await openNewPlan();
    for (const [slider, stop] of [['testing', 'normal'], ['autonomy', 'brief-me'], ['size', 'balanced'], ['parallel', '2']]) await tick(slider, stop);
    await page.click('.pd-dialog .pd-adv > summary');
    await page.selectOption('.pd-dialog .pd-adv [id$="-adv-testing-test_level"]', 'full');
    const testingPosition = await page.getAttribute('.pd-dialog .pd-row[data-slider="testing"] .pd-range', 'aria-valuetext');
    const run = await create('Stops custom');
    const info = sbJson(['plan', 'testing', '--run', run.id]);
    const customOk = testingPosition === 'Custom' && sameJson(info.testing, { test_level: 'full' })
      && info.effective.test_level.value === 'full' && info.effective.test_level.source === 'plan' && info.effective.min_test_level.source !== 'plan';
    if (!customOk) problems.push(`custom: position ${testingPosition}; plan testing ${JSON.stringify(info.testing)}; effective test_level ${JSON.stringify(info.effective.test_level)}`);
    const bad = checkStops('Stops custom', sbJson(['plan', 'settings', '--run', run.id]), info, { autonomy: 'brief-me', size: 'balanced', parallel: 2 });
    if (bad) problems.push(bad);
    record('stops-table', problems.length === 0, problems.join(' | ') || `${seen.join('; ')}; Stops custom reads ${testingPosition} with test_level full (plan)`);
  });

  // Claude Code's permission mode per Autonomy stop: the plan's setting, and the argv of the
  // plan's (fake) Claude orchestrator, which selecting the new plan starts.
  await step('permission-mode-argv', async () => {
    const problems = [];
    const seen = [];
    const line = () => page.textContent('.pd-dialog .pd-row[data-slider="autonomy"] .pd-line');
    const autonomyPosition = () => page.getAttribute('.pd-dialog .pd-row[data-slider="autonomy"] .pd-range', 'aria-valuetext');
    const modeSelect = '.pd-dialog .pd-adv [id$="-adv-claude_permission_mode"]';
    const NOTE = 'Claude Code asks before running commands (default permission mode), even with auto mode on.';
    for (const stop of ['ask-first', 'ask-on-changes', 'brief-me', 'full-auto']) {
      const asks = stop === 'ask-first' || stop === 'ask-on-changes';
      await openNewPlan();
      await tick('autonomy', stop);
      const shownLine = await line();
      if (shownLine.includes(NOTE) !== asks) problems.push(`${stop}: line "${shownLine}"`);
      if (stop === 'ask-first') await shot('permission-autonomy-line-1440');
      await page.click('.pd-dialog .pd-adv > summary');
      await page.selectOption('.pd-dialog .pd-adv [id$="-adv-agent_cli"]', 'claude');
      const control = await page.inputValue(modeSelect);
      if (control !== (asks ? 'default' : 'follow')) problems.push(`${stop}: Advanced permission mode ${control}`);
      if (stop === 'ask-first') {
        // Claude's own default under Advanced: Autonomy reads Custom; Always ask snaps it back.
        await page.selectOption(modeSelect, 'follow');
        const custom = await autonomyPosition();
        await page.locator('.pd-dialog .pd-adv-sec[data-section="autonomy"]').scrollIntoViewIfNeeded();
        await shot('permission-advanced-custom-1440');
        await page.selectOption(modeSelect, 'default');
        const back = await autonomyPosition();
        await shot('permission-advanced-1440');
        if (custom !== 'Custom' || back !== 'Ask first') problems.push(`Advanced: follow reads ${custom}, Always ask reads ${back}`);
      }
      const name = `Permission ${stop}`;
      const run = await create(name, (r) => r.settings?.agent_cli === 'claude');
      const info = sbJson(['plan', 'settings', '--run', run.id]);
      if ((info.settings.claude_permission_mode ?? null) !== (asks ? 'default' : null)) problems.push(`${stop}: plan settings claude_permission_mode ${JSON.stringify(info.settings.claude_permission_mode)}`);
      const bad = checkStops(name, info, null, { autonomy: stop });
      if (bad) problems.push(bad);
      const orchestrator = await waitFor(`${stop} orchestrator`, async () => (await snap()).agents.find((agent) => agent.run_id === run.id && /orchestrator/i.test(agent.profile))?.id, 30_000);
      const argvFile = path.join(ARGV_DIR, `${orchestrator}.txt`);
      const argv = (await waitFor(`${stop} orchestrator argv`, () => existsSync(argvFile) && readFileSync(argvFile, 'utf8'), 30_000)).split('\n');
      const s = await snap();
      const paneId = s.agents.find((agent) => agent.id === orchestrator)?.pane_id;
      const profile = s.panes.find((pane) => pane.id === paneId)?.restart?.profile ?? {};
      const at = argv.indexOf('--permission-mode');
      const pinned = at >= 0 && argv[at + 1] === 'default';
      const skips = argv.includes('--dangerously-skip-permissions');
      if (pinned !== asks) problems.push(`${stop}: argv ${asks ? 'lacks' : 'has'} --permission-mode default (${argv.filter((a) => a.startsWith('--')).join(' ')})`);
      if (skips !== (stop === 'full-auto')) problems.push(`${stop}: argv ${skips ? 'has' : 'lacks'} --dangerously-skip-permissions`);
      if (argv.filter((a) => a === '--permission-mode').length > 1) problems.push(`${stop}: --permission-mode twice`);
      if ((profile.permission_mode ?? null) !== (asks ? 'default' : null)) problems.push(`${stop}: pane ${paneId} profile permission_mode ${JSON.stringify(profile.permission_mode)}`);
      seen.push(`${stop}: ${[pinned && '--permission-mode default', skips && '--dangerously-skip-permissions'].filter(Boolean).join(' ') || 'no flag'} (profile ${profile.permission_mode ?? 'none'})`);
    }
    record('permission-mode-argv', problems.length === 0, problems.join(' | ') || seen.join('; '));
  });

  await step('defaults-saved', async () => {
    await openNewPlan();
    await tick('testing', 'release');
    await tick('parallel', '1');
    await page.check('.pd-dialog .pd-save-default input');
    await create('Defaults plan');
    const ws = await waitFor('slider defaults', async () => (await snap()).workspace_settings?.find((w) => w.plan_slider_defaults)?.plan_slider_defaults);
    await openNewPlan();
    const next = await positions();
    await page.keyboard.press('Escape');
    record('defaults-saved', ws.testing === 'release' && ws.parallel === 1 && next.join() === 'Release,Brief me,Balanced,One at a time',
      `stored ${JSON.stringify(ws)}; next dialog ${next.join(' / ')}`);
  });

  await step('custom-and-warnings', async () => {
    await openNewPlan();
    await tick('testing', 'hotfix');
    await tick('autonomy', 'brief-me');
    await tick('size', 'broad');
    await tick('parallel', '4');
    const warnings = await page.$$eval('.pd-dialog .pd-warn b', (els) => els.map((el) => el.textContent));
    await shot('create-warnings-1440');
    await tick('testing', 'normal');
    await tick('size', 'balanced');
    await page.click('.pd-dialog .pd-adv > summary');
    await page.selectOption('.pd-dialog .pd-adv [id$="-adv-worktree_policy"]', 'main');
    const parallel = await page.getAttribute('.pd-dialog .pd-row[data-slider="parallel"] .pd-range', 'aria-valuetext');
    await shot('create-advanced-1440');
    const run = await create('Custom plan', (r) => r.settings?.max_workers === 4);
    record('custom-and-warnings', warnings.join() === 'Nobody checks this plan,Broad steps in parallel tend to collide' && parallel === 'Custom'
      && run.settings.max_workers === 4 && run.settings.worktree_policy === 'main',
      `warnings ${warnings.join(' | ')}; parallel ${parallel}; settings ${JSON.stringify(run.settings)}`);
  });

  await step('subplan-same-as-parent', async () => {
    const parent = await planNamed('Sliders plan');
    // The row's buttons show on hover only.
    await page.locator(`.side button[aria-label="New subplan of Sliders plan"]`).first().evaluate((el) => el.click());
    await page.waitForSelector('.pd-dialog .pd-inherit');
    const line = await page.textContent('.pd-dialog .pd-inherit');
    await shot('create-subplan-1440');
    // A new plan's defaults already say worktree_policy main: wait for the parent's max_workers.
    const run = await create('Sliders subplan', (r) => r.settings?.max_workers === 3);
    const s = run.settings;
    record('subplan-same-as-parent', /Same as Sliders plan/.test(line) && /Testing Careful · Autonomy Ask first · Step size Focused · Parallel Up to 3/.test(line)
      && run.parent === parent.id && s.max_workers === 3 && s.granularity === 'focused' && s.start_policy === 'manual' && s.testing?.min_test_level === 'affected',
      `line "${line}"; settings ${JSON.stringify(s)}`);
  });

  await step('plan-header', async () => {
    const run = await planNamed('Sliders plan');
    await page.locator('.side .plan-item').filter({ hasText: /^Sliders plan/ }).first().click();
    await page.waitForSelector('.orch-head .pd-strip', { timeout: 10_000 });
    await sleep(600);
    const chips = () => page.$$eval('.orch-head .pd-chip b', (els) => els.map((el) => el.textContent));
    const start = await chips();
    const summary = await page.textContent('.orch-settings-summary');
    await shot('header-1440');
    // Open Step size in place, move it to Balanced, then Esc closes it.
    await page.click('.pd-chip[data-slider="size"]');
    await page.waitForSelector('.pd-pop .pd-range');
    const foot = await page.textContent('.pd-pop .pd-pop-foot');
    await shot('header-size-popover-1440');
    await page.click('.pd-pop .pd-tick[data-stop="balanced"]');
    const moved = await waitFor('granularity balanced', async () => ((await planNamed('Sliders plan')).settings.granularity === 'balanced' ? true : null), 10_000);
    await page.keyboard.press('Escape');
    const closed = (await page.locator('.pd-pop').count()) === 0;
    // An orchestrator suggestion: the plan's own (fake) orchestrator suggests Parallel -> 1.
    const orchestrator = await waitFor('orchestrator agent', async () => (await snap()).agents.find((agent) => agent.run_id === run.id && /orchestrator/i.test(agent.profile))?.id, 30_000);
    sb(['plan', 'suggest', '--run', run.id, '--slider', 'parallel', '--to', '1', '--reason', 'Steps 2 and 3 edit `src/app.ts`.'], { SAMBL_AGENT_ID: orchestrator });
    await page.waitForSelector('.pd-suggest', { timeout: 10_000 });
    const banner = await page.textContent('.pd-suggest');
    const marked = await page.$eval('.pd-chip[data-slider="parallel"]', (el) => el.classList.contains('suggested'));
    await shot('header-suggestion-1440');
    await page.click('.pd-suggest button:has-text("Keep")');
    await page.waitForSelector('.pd-suggest', { state: 'detached', timeout: 10_000 });
    const kept = (await planNamed('Sliders plan')).settings.max_workers;
    sb(['plan', 'suggest', '--run', run.id, '--slider', 'parallel', '--to', '1', '--reason', 'Steps 2 and 3 edit `src/app.ts`.'], { SAMBL_AGENT_ID: orchestrator });
    await page.waitForSelector('.pd-suggest', { timeout: 10_000 });
    await page.click('.pd-suggest button:has-text("Use One at a time")');
    const applied = await waitFor('max_workers 1', async () => { const s = (await planNamed('Sliders plan')).settings; return s.max_workers === 1 && s.worktree_policy === 'auto-when-busy' ? s : null; }, 10_000);
    await page.waitForSelector('.pd-suggest', { state: 'detached', timeout: 10_000 });
    const after = await chips();
    record('plan-header', start.join() === 'Careful,Ask first,Focused,Up to 3' && /^(Claude Code|OMP) · Fresh workers · Close finished$/.test(summary ?? '')
      && foot === 'Applies to steps that haven’t started. The orchestrator is told.' && moved && closed
      && /^Orchestrator suggests Parallel → One at a time\. Steps 2 and 3 edit src\/app\.ts\./.test(banner ?? '') && marked
      && kept === 3 && applied && after.join() === 'Careful,Ask first,Balanced,One at a time',
      `chips ${start.join(' / ')} -> ${after.join(' / ')}; summary "${summary}"; foot "${foot}"; esc closed ${closed}; banner "${banner}"; accent ${marked}; kept max ${kept}`);
  });

  // v4: the slider strip sits in the plan header above the split; under 900 px the plan panel is a drawer
  // over the terminals. A slider popover open over the drawer: the first Esc closes the popover, the next the drawer.
  await step('plan-header-drawer', async () => {
    await page.setViewportSize({ width: 800, height: 900 });
    await sleep(500);
    try {
      await page.click('.orch-plan-toggle');
      await page.waitForSelector('.plan-panel.is-drawer', { timeout: 10_000 });
      await page.waitForSelector('.orch-head .pd-strip', { timeout: 10_000 });
      await page.click('.orch-head .pd-chip[data-slider="testing"]');
      await page.waitForSelector('.orch-head .pd-pop');
      await shot('header-drawer-800');
      await page.keyboard.press('Escape');
      const popClosed = (await page.locator('.pd-pop').count()) === 0;
      const drawerOpen = (await page.locator('.plan-panel.is-drawer').count()) === 1;
      await page.focus('.plan-panel.is-drawer .plan-collapse');
      await page.keyboard.press('Escape');
      const drawerClosed = await page.locator('.plan-panel.is-drawer').waitFor({ state: 'detached', timeout: 5_000 }).then(() => true, () => false);
      record('plan-header-drawer', popClosed && drawerOpen && drawerClosed, `first Esc closed the slider ${popClosed}, drawer still open ${drawerOpen}; second Esc closed the drawer ${drawerClosed}`);
    } finally {
      await page.setViewportSize({ width: 1440, height: 900 });
      await sleep(400);
    }
  });

  // Parallel = Up to 2 on a plan with a three-member parallel group: never more than two workers,
  // and the stage after the group starts only once all three merged. Workers are the fake agent;
  // "finishing" one commits a file in its checkout and sends worker-done.
  let parallelRun = null;
  await step('max-workers', async () => {
    await openNewPlan();
    for (const [slider, stop] of [['testing', 'hotfix'], ['autonomy', 'ask-on-changes'], ['size', 'balanced'], ['parallel', '2']]) await tick(slider, stop);
    const run = await create('Parallel plan');
    parallelRun = run;
    let maxLive = 0;
    let sampling = true;
    const timeline = [];
    const sampler = (async () => {
      while (sampling) {
        try {
          const s = await snap();
          const live = liveAttempts(s, run.id).map((a) => s.stages.find((x) => x.id === a.stage_id)?.title).sort();
          maxLive = Math.max(maxLive, live.length);
          const line = live.join('+') || '-';
          if (timeline.at(-1) !== line) timeline.push(line);
        } catch { /* daemon busy */ }
        await sleep(200);
      }
    })();
    for (const [title, group] of [['Member A', 'trio'], ['Member B', 'trio'], ['Member C', 'trio'], ['After', null]]) {
      sb(['plan', 'add', '--run', run.id, '--kind', 'implementor', '--title', title, '--spec', `${title}: write a file.`, ...(group ? ['--parallel-group', group] : [])]);
    }
    const running = async (count) => waitFor(`${count} workers`, async () => {
      const live = liveAttempts(await snap(), run.id);
      return live.length === count && live.every((a) => a.agent_id && a.worktree?.path) ? live : null;
    }, 60_000);
    const finish = async (title) => {
      const s = await snap();
      const stage = stageOf(s, run.id, title);
      const attempt = liveAttempts(s, run.id).find((a) => a.stage_id === stage.id);
      if (!attempt) throw new Error(`${title} has no live attempt`);
      const cwd = attempt.worktree.path;
      const file = `${title.toLowerCase().replace(/\W+/g, '-')}.txt`;
      writeFileSync(path.join(cwd, file), `${title}\n`);
      execFileSync('git', ['add', '-A'], { cwd });
      execFileSync('git', ['-c', 'user.name=sliders-e2e', '-c', 'user.email=sliders-e2e@example.invalid', 'commit', '-qm', title], { cwd });
      await cmd({ kind: 'worker-done', run_id: run.id, attempt_id: attempt.id, agent_id: attempt.agent_id, outcome: 'succeeded', summary: `wrote ${file}` });
      await waitFor(`${title} merged`, async () => stageOf(await snap(), run.id, title)?.status === 'done', 30_000);
    };
    const status = async (title) => stageOf(await snap(), run.id, title)?.status;
    const notes = [];
    const first = await running(2);
    await sleep(3000);
    const held = await status('Member C');
    notes.push(`first two ${first.map((a) => a.stage_id).join(',')}; Member C ${held}`);
    const order = ['Member A', 'Member B', 'Member C'];
    // Finish whichever of A/B started, then the rest.
    const liveTitles = async () => { const s = await snap(); return liveAttempts(s, run.id).map((a) => s.stages.find((x) => x.id === a.stage_id)?.title); };
    const done = [];
    for (let i = 0; i < 3; i++) {
      const titles = (await liveTitles()).filter((t) => order.includes(t)).sort();
      await finish(titles[0]);
      done.push(titles[0]);
      if (i < 2) {
        await sleep(2500);
        notes.push(`after ${done.join('+')} merged: live ${(await liveTitles()).sort().join('+')}; After ${await status('After')}`);
      }
    }
    const after = await waitFor('After running', async () => {
      const s = await snap();
      const stage = stageOf(s, run.id, 'After');
      const attempt = liveAttempts(s, run.id).find((a) => a.stage_id === stage.id);
      return attempt?.worktree?.path ? attempt : null;
    }, 60_000);
    const inAfter = order.map((t) => `${t.toLowerCase().replace(/\W+/g, '-')}.txt`).filter((f) => existsSync(path.join(after.worktree.path, f)));
    sampling = false;
    await sampler;
    const afterEarly = timeline.some((line) => line.includes('After') && line.split('+').some((t) => order.includes(t)));
    const heldOk = notes.slice(1).every((line) => /After queued/.test(line));
    record('max-workers', maxLive === 2 && held === 'queued' && heldOk && !afterEarly && inAfter.length === 3,
      `max live workers ${maxLive}; ${notes.join('; ')}; After started with ${inAfter.join(', ')}; timeline ${timeline.join(' > ')}`);
  });

  // A header slider moved mid-run (the After step is running): the settings change, the plan's
  // orchestrator gets only the existing plan-settings notice (Step size), workers get nothing.
  await step('midrun-notice', async () => {
    if (!parallelRun) throw new Error('needs the max-workers plan');
    const run = parallelRun;
    await page.locator('.side .plan-item').filter({ hasText: /^Parallel plan/ }).first().click();
    await page.waitForSelector('.orch-head .pd-strip', { timeout: 10_000 });
    const orchestrator = await waitFor('orchestrator agent', async () => (await snap()).agents.find((agent) => agent.run_id === run.id && /orchestrator/i.test(agent.profile))?.id, 30_000);
    await waitFor('orchestrator ready', async () => /fake agent ready/.test(await paneText(orchestrator)), 30_000);
    const worker = liveAttempts(await snap(), run.id)[0]?.agent_id;
    // The last worker_done of the max-workers step (Member C) is still on its way to the orchestrator: let it land first.
    await waitFor('Member C worker_done typed', async () => ((await typedLines(orchestrator)).some((line) => /Member C/.test(line)) ? true : null), 30_000).catch(() => null);
    await sleep(4000);
    const before = { orch: await typedLines(orchestrator), worker: worker ? await typedLines(worker) : [] };
    const move = async (slider, stop, check) => {
      await page.click(`.orch-head .pd-chip[data-slider="${slider}"]`);
      await page.waitForSelector('.pd-pop .pd-range');
      await page.click(`.pd-pop .pd-tick[data-stop="${stop}"]`);
      await waitFor(`${slider} -> ${stop}`, async () => (check((await planNamed('Parallel plan')).settings) ? true : null), 10_000);
      await page.keyboard.press('Escape');
    };
    await move('size', 'focused', (s) => s.granularity === 'focused');
    await sleep(3000);
    const afterSize = await typedLines(orchestrator);
    const sizeTyped = afterSize.slice(before.orch.length);
    await move('parallel', '3', (s) => s.max_workers === 3);
    await move('testing', 'careful', (s) => s.testing?.min_test_level === 'affected');
    await move('autonomy', 'brief-me', (s) => s.auto_accept_stages === true);
    await sleep(3000);
    const otherTyped = (await typedLines(orchestrator)).slice(afterSize.length);
    const workerTyped = worker ? (await typedLines(worker)).slice(before.worker.length) : [];
    const settings = (await planNamed('Parallel plan')).settings;
    const chips = await page.$$eval('.orch-head .pd-chip b', (els) => els.map((el) => el.textContent));
    await shot('midrun-header-1440');
    record('midrun-notice', sizeTyped.length === 1 && /^Plan settings changed for run run-\d+\. For the next plan draft:/.test(sizeTyped[0])
      && otherTyped.length === 0 && workerTyped.length === 0 && chips.join() === 'Careful,Brief me,Focused,Up to 3' && settings.max_workers === 3,
      `Step size typed ${JSON.stringify(sizeTyped)}; Parallel/Testing/Autonomy typed ${JSON.stringify(otherTyped)}; worker ${worker} typed ${JSON.stringify(workerTyped)}; chips ${chips.join(' / ')}`);
  });

  // Screenshots at the mockup's sizes, then side by side with the mockup's own (from the local
  // branch mockup/plan-sliders; written to the scratch folder only, never committed).
  await step('screenshots', async () => {
    const taken = [];
    const plain = await planNamed('Stops normal');
    for (const [width, height] of [[1440, 900], [1024, 768], [600, 900]]) {
      await page.setViewportSize({ width, height });
      await sleep(500);
      const button = page.locator('.side button[aria-label^="New plan in "]').first();
      // Below 700 px the app shows its phone layout (tabs, no sidebar): no New plan, no plan header.
      if (!(await button.count())) {
        await shot(`phone-${width}`);
        taken.push(`phone-${width}`);
        continue;
      }
      if (plain) {
        await page.locator('.side .plan-item').filter({ hasText: /^Stops normal/ }).first().click();
        await page.waitForSelector('.orch-head .pd-strip', { timeout: 10_000 });
        await sleep(800);
        await shot(`plan-${width}`);
        taken.push(`plan-${width}`);
      }
      await button.evaluate((el) => el.click());
      await page.waitForSelector('.pd-dialog');
      await page.fill('.pd-dialog .pd-field input', 'Admin search');
      await shot(`create-${width}`);
      taken.push(`create-${width}`);
      await page.keyboard.press('Escape');
    }
    await page.setViewportSize({ width: 1440, height: 900 });
    const pairs = [['create-1440', 'create-1440'], ['create-1024', 'create-1024'], ['phone-600', 'create-600'], ['phone-600', 'plan-drawer-600'],
      ['plan-1440', 'plan-new-1440'], ['plan-1024', 'plan-new-1024'], ['header-size-popover-1440', 'plan-size-popover-1440'], ['header-suggestion-1440', 'plan-suggestion-1440'],
      ['create-warnings-1440', 'create-warnings-1440'], ['create-advanced-1440', 'create-advanced-1440'], ['create-subplan-1440', 'create-subplan-1440']];
    const compareDir = process.env.VERIFY_COMPARE_OUT ?? path.join(SCRATCH, 'compare');
    mkdirSync(compareDir, { recursive: true });
    const made = [];
    const cmp = await context.newPage();
    // The branch is local to the original repo (the public export has no superapp/ and no such branch).
    let haveMock = true;
    try { execFileSync('git', ['rev-parse', '--verify', '--quiet', 'mockup/plan-sliders^{commit}'], { cwd: root, stdio: 'ignore' }); } catch { haveMock = false; }
    if (!haveMock) console.log('screenshots: no local branch mockup/plan-sliders: no side-by-side sheets with the mockup');
    for (const [ours, theirs] of haveMock ? pairs : []) {
      const mine = path.join(outDir, `${ours}.png`);
      let mock;
      try { mock = execFileSync('git', ['show', `mockup/plan-sliders:superapp/design/plan-sliders-shots/${theirs}.png`], { cwd: root, maxBuffer: 64 << 20 }); } catch { continue; }
      if (!existsSync(mine)) continue;
      const img = (buf) => `data:image/png;base64,${buf.toString('base64')}`;
      await cmp.setViewportSize({ width: 1600, height: 600 });
      await cmp.setContent(`<body style="margin:0;background:#222;color:#ddd;font:14px sans-serif;display:flex;gap:16px;padding:12px;align-items:flex-start">
        <figure style="margin:0;flex:1"><figcaption>mockup ${theirs}</figcaption><img style="width:100%" src="${img(mock)}"></figure>
        <figure style="margin:0;flex:1"><figcaption>app ${ours}</figcaption><img style="width:100%" src="${img(readFileSync(mine))}"></figure></body>`);
      await cmp.waitForFunction(() => [...document.images].every((i) => i.complete));
      await cmp.screenshot({ path: path.join(compareDir, `${theirs}--vs--${ours}.png`), fullPage: true });
      made.push(`${theirs} vs ${ours}`);
    }
    await cmp.close();
    record('screenshots', taken.includes('create-1440') && taken.includes('create-1024') && taken.includes('plan-1440'),
      `taken ${taken.join(', ')}; side by side in ${compareDir}: ${made.join(', ')}`);
  });
} catch (error) {
  record('plan-sliders-scenario', false, error instanceof Error ? error.stack ?? error.message : String(error));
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
