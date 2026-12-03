// End-to-end check of plan pause/resume against a real, isolated daemon with fake agents.
// Serves dist/; run after `pnpm build` and `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-pause-e2e.mjs
// It copies the binaries into a scratch folder (%TEMP%/sambl-pause-e2e), makes a scratch Git repo,
// starts its own daemon on SAMBL_E2E_PORT (default 4611, never 4499) with a tiny fake agent (built
// with rustc; it ignores its arguments, stays alive and answers `echo <text>`) standing in for
// `claude`, and drives a 6-step plan with a parallel group through gentle pause, resume, pause now,
// a daemon restart while paused and a final resume, through both the CLI and the UI.
// Workers are finished by hand: commit in the worker's worktree, then `worker-done`.
// The gentle pause is held past where the old attempt deadline was (5 min after the start; attempts
// have had no deadline since stalled-worker detection) to show nothing expires while paused;
// SAMBL_E2E_HOLD_MS caps the hold.
// Output: docs/verification/pause/e2e-*.png and e2e-results.json (VERIFY_OUT=<dir> writes elsewhere).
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
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/pause');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4611);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const TEMP = process.env.TEMP ?? process.env.TMP;
const SCRATCH = path.join(TEMP, 'sambl-pause-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const REPO = path.join(SCRATCH, 'repo');
const DATA = path.join(SCRATCH, 'data');
// The UI server's port is picked up front: the daemon must list its origin in SAMBL_ALLOWED_ORIGINS.
const UI_ORIGIN = `http://127.0.0.1:${await freePort()}`;
// Worker worktrees go to a scratch root (the default root is %LOCALAPPDATA%\Sambl\worktrees, not %TEMP%).
const WT_ROOT = path.join(SCRATCH, 'wt');
const WORKTREES = path.join(WT_ROOT, 'sambl-worktrees');
const HOLD_MS = Number(process.env.SAMBL_E2E_HOLD_MS ?? 6 * 60_000);
const GIT_ID = ['-c', 'user.name=pause-e2e', '-c', 'user.email=pause-e2e@example.invalid'];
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
const fakeAgents = () => psJson(`Get-CimInstance Win32_Process -Filter "Name='claude.exe'" | Where-Object { $_.ExecutablePath -like '*sambl-pause-e2e*' } | Select-Object ProcessId,CommandLine`);
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* already gone */ } };
const stopDaemon = () => { for (const pid of daemonPids()) killTree(pid); };

/** A session that never exits on its own: it ignores its arguments, prints "got: <line>" for every line and answers `echo <text>` lines. */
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
        // Every submitted line gets "got: <line>" and a fresh, empty box: the daemon delivers the next
        // message only once the previous submit shows on screen (kn-80802); "echo <text>" prints <text> too.
        let line = line.trim().to_string();
        if line.is_empty() { continue; }
        if let Some(rest) = line.strip_prefix("echo ") {
            let _ = write!(out, "{rest}\\r\\n");
        }
        let mut shown: String = line.chars().take(200).collect();
        if line.chars().count() > 200 { shown.push_str("..."); }
        let _ = write!(out, "got: {}\\r\\n{SAMBL_BOX}", shown);
        let _ = out.flush();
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
  env.SAMBL_ALLOWED_ORIGINS = UI_ORIGIN;
  env.SAMBL_WORKTREE_ROOT = WT_ROOT;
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
const git = (cwd, ...args) => execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
const lastLine = (out) => out.trim().split('\n').pop();

// ---------------------------------------------------------------- setup
log(`scratch ${SCRATCH}, daemon ${DAEMON}, binaries from ${BIN_SRC}`);
stopDaemon();
for (const pid of fakeAgents().map((p) => p.ProcessId)) killTree(pid);
// Worktrees left by an earlier run of this script: sambl-worktrees/<journal id>/<run>-<attempt>, or
// sambl-worktrees/<run>-<attempt> from daemons built before worktrees were namespaced per journal.
if (existsSync(WORKTREES)) {
  const repoKey = REPO.toLowerCase().replaceAll('\\', '/');
  const ours = (dir) => {
    const dotGit = path.join(dir, '.git');
    return existsSync(dotGit) && readFileSync(dotGit, 'utf8').toLowerCase().replaceAll('\\', '/').includes(repoKey);
  };
  for (const name of readdirSync(WORKTREES)) {
    const dir = path.join(WORKTREES, name);
    if (ours(dir)) { rmSync(dir, { recursive: true, force: true }); continue; }
    if (existsSync(path.join(dir, '.git'))) continue;
    try {
      for (const child of readdirSync(dir)) if (ours(path.join(dir, child))) rmSync(path.join(dir, child), { recursive: true, force: true });
    } catch { /* not a folder */ }
  }
}
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, REPO]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
// cmd.exe is no stand-in: it reads the `/r` in a brief's branch name (sambl/run-1/...) as its /R switch and exits.
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'claude.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'claude.exe'), path.join(FAKEBIN, 'omp.exe'));
git(REPO, 'init', '-q', '-b', 'main');
git(REPO, 'config', 'user.name', 'pause-e2e');
git(REPO, 'config', 'user.email', 'pause-e2e@example.invalid');
writeFileSync(path.join(REPO, 'README.md'), '# pause e2e\n');
git(REPO, 'add', '.');
git(REPO, 'commit', '-q', '-m', 'init');
startDaemon();
await waitFor('daemon', async () => (await snap()).cursor !== undefined);

// A plan of A, then B1 + B2 in parallel, then C and D; E is added while paused.
const RUN = sb(['plan', 'create', '--title', 'Pause E2E', '--root', REPO]).out.split(/\s+/)[0];
const set = cmd({ kind: 'run-set-settings', run_id: RUN, settings: { granularity: 'balanced', worker_assignment: 'fresh', start_policy: 'auto', worktree_policy: 'isolated', keep_completed_workers: false, agent_cli: 'claude' } });
if (!set.ok) throw new Error(`settings: ${set.out}`);
const STEPS = [
  { key: 'a', title: 'A: scaffold' },
  { key: 'b1', title: 'B1: api checks', group: 'checks' },
  { key: 'b2', title: 'B2: ui checks', group: 'checks' },
  { key: 'c', title: 'C: integrate' },
  { key: 'd', title: 'D: release notes' },
];
for (const step of STEPS) {
  const args = ['plan', 'add', '--run', RUN, '--kind', 'implementor', '--title', step.title, '--spec', `Write ${step.key}.txt`];
  if (step.group) args.push('--parallel-group', step.group);
  const added = sb(args);
  if (!added.ok) throw new Error(`plan add ${step.title}: ${added.out}`);
}
const run = async () => (await snap()).runs.find((r) => r.id === RUN);
const stage = async (title) => (await snap()).stages.find((s) => s.title === title);
const attemptsOf = async (title) => {
  const s = await snap();
  const id = s.stages.find((x) => x.title === title)?.id;
  return s.attempts.filter((a) => a.run_id === RUN && a.stage_id === id).sort((a, b) => a.number - b.number);
};
const liveAttempt = async (title) => (await attemptsOf(title)).find((a) => a.status === 'running' && a.agent_id);
/** An attempt's checkout: sambl-worktrees/<journal id>/<run>-<attempt> on sambl/<journal id>/<run>/<attempt>. The journal id is read off the branch. */
const worktreeOf = (attemptId) => {
  const suffix = `/${RUN}/${attemptId}`;
  const branch = git(REPO, 'for-each-ref', '--format=%(refname:short)', 'refs/heads/sambl/').split('\n').find((name) => name.endsWith(suffix)) ?? `sambl${suffix}`;
  return { path: path.join(WORKTREES, branch.slice('sambl/'.length, -suffix.length), `${RUN}-${attemptId}`), branch };
};
/** Where an attempt works as the daemon recorded it (a recycled checkout keeps an earlier attempt's folder), else the computed layout. */
const checkoutOf = async (attemptId) => {
  const recorded = (await snap()).attempts.find((a) => a.id === attemptId)?.worktree;
  return recorded?.path ? { path: recorded.path, branch: recorded.branch } : worktreeOf(attemptId);
};
/** Worker results merge into the plan branch (sambl/plan/<journal>/<run>), not the user's checkout, until the plan lands. */
const planBranch = async () => (await run()).branches?.[0]?.plan_branch;
const onPlanBranch = async (file) => {
  const branch = await planBranch();
  if (!branch) return false;
  try { git(REPO, 'cat-file', '-e', `${branch}:${file}`); return true; } catch { return false; }
};
const branchExists = (branch) => { try { git(REPO, 'rev-parse', '--verify', '--quiet', `refs/heads/${branch}`); return true; } catch { return false; } };
async function finishWorker(title, file) {
  const attempt = await waitFor(`${title} running`, () => liveAttempt(title));
  const tree = (await checkoutOf(attempt.id)).path;
  writeFileSync(path.join(tree, file), `${title}\n`);
  git(tree, 'add', file);
  git(tree, ...GIT_ID, 'commit', '-q', '-m', title);
  const done = cmd({ kind: 'worker-done', run_id: RUN, attempt_id: attempt.id, agent_id: attempt.agent_id, outcome: 'succeeded', summary: `${title} done` });
  if (!done.ok) throw new Error(`worker-done ${title}: ${done.out}`);
  await waitFor(`${title} done`, async () => (await stage(title))?.status === 'done');
  return attempt;
}
const messages = async (type) => (await snap()).messages.filter((m) => m.run_id === RUN && (!type || m.message_type === type));
const startPolicy = async () => (await run()).settings.start_policy;
const orchestratorOf = async (exclude) => {
  const s = await snap();
  const workers = new Set(s.attempts.map((a) => a.agent_id).filter(Boolean));
  return s.agents.filter((agent) => agent.run_id === RUN && !workers.has(agent.id) && agent.id !== exclude).at(-1)?.id;
};
/** The agent's terminal output, without escape sequences. */
const tail = (agent) => {
  const out = sb(['session', 'tail', '--agent', agent, '--bytes', '60000']).out;
  try { return JSON.parse(out).tail.replace(/\x1b\[[0-9;?]*[A-Za-z]|\x1b\][^\x07]*\x07/g, ''); } catch { return out; }
};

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
const errors = [];
async function open(label) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 }, reducedMotion: 'reduce' });
  page.on('pageerror', (e) => errors.push(`${label}: page: ${e.message}`));
  await page.goto(base);
  // The SSE stream never goes idle; wait for the Overview. It covers the sidebar and the Plan view:
  // the plan page closes it (Esc), the home page keeps it and watches the plan's Overview row.
  await page.waitForSelector('.hc-home[data-open="true"]', { timeout: 15000 });
  if (label === 'home') await page.waitForSelector(`.ov-row[data-plan="${RUN}"]`, { timeout: 15000 });
  else {
    await closeOverview(page);
    await page.waitForSelector('.side .plan-item', { timeout: 15000 });
  }
  return page;
}
const shot = async (page, name, selector) => {
  const file = path.join(outDir, `e2e-${name}.png`);
  if (selector) await page.locator(selector).first().screenshot({ path: file });
  else await page.screenshot({ path: file });
  log(`shot e2e-${name}.png`);
};
const text = async (page, selector) => (await page.locator(selector).first().textContent())?.trim();
/** Live UI changes: the page is never reloaded, the SSE stream must bring them. */
const uiWait = (page, selector, state = 'visible', timeout = 8000) => page.waitForSelector(selector, { state, timeout });
async function openPlan(page) {
  await page.click('.side .plan-item:has-text("Pause E2E")');
  await page.waitForSelector('.top-plan .pause-btn');
}
const stepState = (page, stageId) => text(page, `.pstep[data-stage="${stageId}"] .pstate`);
const planStatus = (page) => text(page, '.orch-head .orch-status');
// The Overview row carries the status (data-status) and says it in its Now cell ("Paused" or "Paused, finishing <step>").
const homeStatus = async (page) => {
  const row = page.locator(`.ov-row[data-plan="${RUN}"]`).first();
  const status = await row.getAttribute('data-status');
  const doing = (await row.locator('.ov-now .ov-doing').first().textContent().catch(() => ''))?.trim() ?? '';
  return status === 'paused' && /^Paused/.test(doing) ? 'Paused' : `${status}: ${doing}`;
};
const sideRow = '.side .plan-item:has-text("Pause E2E")';

const plan = await open('plan');
await openPlan(plan);
const home = await open('home');
const ids = Object.fromEntries((await snap()).stages.map((s) => [STEPS.find((x) => x.title === s.title)?.key ?? s.title, s.id]));
let cancelled = [];

try {
  // ------------------------------------------------------------ 1. gentle pause (CLI) while A runs
  const a1 = await waitFor('A running', () => liveAttempt('A: scaffold'));
  const orchestrator = await waitFor('orchestrator agent', () => orchestratorOf());
  log(`A running as ${a1.id} (${a1.agent_id}); orchestrator ${orchestrator}`);
  await plan.waitForTimeout(1000);
  await shot(plan, '01-running');

  const pause = sb(['plan', 'pause', '--run', RUN]);
  record('cli-pause', pause.ok, `sambl plan pause --run ${RUN} -> ${pause.ok ? 'ok' : pause.out}`);
  const paused = await run();
  record('gentle-paused-state', paused.paused && paused.paused_by === 'user' && paused.paused_at, `run.paused=${paused.paused}, paused_by=${paused.paused_by}, paused_at=${paused.paused_at}`);
  await uiWait(plan, '.plan-paused-notice');
  const notice = await text(plan, '.plan-paused-notice');
  record('ui-live-plan-paused', (await planStatus(plan)) === 'Paused' && /Running steps finish/.test(notice), `no reload: Plan view status "${await planStatus(plan)}", notice "${notice}"`);
  const resumes = await plan.evaluate(() => [...document.querySelectorAll('.orch button')].filter((b) => b.textContent.trim() === 'Resume').map((b) => b.className));
  const noticeButtons = await plan.locator('.plan-paused-notice button').count();
  record('ui-single-resume', resumes.length === 1 && resumes[0].includes('pause-btn') && noticeButtons === 0, `Resume buttons in the Plan view: ${JSON.stringify(resumes)}; buttons in the notice: ${noticeButtons}`);
  const clip = await plan.evaluate(() => { const el = document.querySelector('.plan-paused-text'); return { scrollWidth: el.scrollWidth, clientWidth: el.clientWidth, height: Math.round(el.getBoundingClientRect().height) }; });
  record('ui-notice-wraps', clip.scrollWidth <= clip.clientWidth, `notice text not clipped: ${JSON.stringify(clip)}`);
  await uiWait(plan, `${sideRow} .plan-paused-icon`);
  record('ui-live-sidebar-paused', true, `no reload: sidebar row shows the pause glyph "${await plan.locator(`${sideRow} .plan-paused-icon`).getAttribute('aria-label')}"`);
  await uiWait(home, `.ov-row[data-plan="${RUN}"][data-status="paused"]`);
  record('ui-live-home-paused', (await homeStatus(home)) === 'Paused', `no reload: Home card "${await homeStatus(home)}"`);
  record('gentle-a-still-running', (await attemptsOf('A: scaffold'))[0].status === 'running' && (await stage('A: scaffold')).status === 'running', 'the running step keeps running');
  await shot(plan, '02-gentle-pause-plan');
  await shot(plan, '03-gentle-pause-sidebar', '.side');
  await shot(home, '04-gentle-pause-home');

  const pauseMsg = (await messages('plan_paused'))[0];
  record('orch-pause-message', pauseMsg?.to === 'orchestrator', pauseMsg ? `${pauseMsg.subject}: ${pauseMsg.body}` : 'no plan_paused message');
  const delivered = await waitFor('pause notice in the orchestrator terminal', () => tail(orchestrator).includes('Plan paused'), 10_000).catch(() => false);
  record('orch-pause-delivered', delivered, 'the plan_paused notice was typed into the live orchestrator session');

  // Talk to the orchestrator and add a step while paused.
  const talk = sb(['message', 'send', '--run', RUN, '--from', 'user', '--to', 'orchestrator', '--body', 'still-there-while-paused']);
  const typed = sb(['session', 'send', '--agent', orchestrator, '--text', 'echo orchestrator-answers-while-paused']);
  const answered = await waitFor('orchestrator reply', () => { const t = tail(orchestrator); return t.includes('still-there-while-paused') && t.split('orchestrator-answers-while-paused').length > 2; }, 10_000).catch(() => false);
  record('orch-talk-while-paused', talk.ok && typed.ok && answered, `message send ok=${talk.ok}, session send ok=${typed.ok}; its terminal shows the message and answers the typed echo: ${answered}`);
  const add = sb(['plan', 'add', '--run', RUN, '--kind', 'verify', '--title', 'E: added while paused', '--spec', 'Write e.txt', '--proposed']);
  const e = await stage('E: added while paused');
  ids.e = e?.id;
  const accept = e ? sb(['plan', 'accept', '--run', RUN, '--stage', e.id]) : { ok: false, out: 'missing' };
  await sleep(1500);
  const eAfter = await stage('E: added while paused');
  record('orch-add-stage-while-paused', add.ok && accept.ok && eAfter?.accepted && eAfter.status === 'queued' && (await attemptsOf('E: added while paused')).length === 0, `plan add --proposed ok=${add.ok}, plan accept ok=${accept.ok}; E is ${eAfter?.status}, accepted=${eAfter?.accepted}, no attempt`);

  // Manual Start is refused while paused.
  const start = sb(['plan', 'update', '--run', RUN, '--stage', ids.b1, '--status', 'running']);
  record('manual-start-refused', !start.ok && /paused/.test(start.out), `plan update --status running -> ${lastLine(start.out)}`);
  const startBtn = plan.locator('.plan-panel .pnext-btn:text-is("Start")');
  const startTip = (await startBtn.count()) ? await startBtn.first().getAttribute('title') : null;
  record('ui-start-disabled', startTip === null || /paused/.test(startTip), startTip === null ? 'no Start offered in the Plan view while paused' : `Start disabled: "${startTip}"`);

  // Hold the pause past where the attempt's old 5-minute deadline was: nothing expires.
  const deadline = Number(a1.started_at) + 5 * 60_000;
  const holdUntil = Math.max(Date.now() + 2000, Math.min(deadline + 30_000, Date.now() + HOLD_MS));
  log(`holding the pause ${Math.round((holdUntil - Date.now()) / 1000)}s (old attempt deadline ${new Date(deadline).toISOString()})`);
  const beats = new Set();
  while (Date.now() < holdUntil) {
    await sleep(Math.min(20_000, holdUntil - Date.now()));
    beats.add((await attemptsOf('A: scaffold'))[0].heartbeat_at);
  }
  const held = (await attemptsOf('A: scaffold'))[0];
  const heldSnap = await snap();
  record('no-expiry-during-pause', held.status === 'running' && Date.now() > deadline && (await stage('A: scaffold')).status === 'running', `${Math.round((Date.now() - Number(a1.started_at)) / 1000)}s after start (the old 5-minute deadline passed ${Math.round((Date.now() - deadline) / 1000)}s ago) A is ${held.status}; heartbeat_at took ${beats.size} values; exit_reason ${held.exit_reason}`);
  record('no-attention-during-pause', heldSnap.attention.length === 0 && heldSnap.attempts.every((x) => x.status !== 'failed'), `attention items ${heldSnap.attention.length}, failed attempts ${heldSnap.attempts.filter((x) => x.status === 'failed').length}`);

  // A finishes and merges; nothing new starts.
  await finishWorker('A: scaffold', 'a.txt');
  await sleep(3000);
  const after = await snap();
  const others = after.attempts.filter((x) => x.run_id === RUN && x.stage_id !== ids.a);
  record('gentle-a-merged', (await onPlanBranch('a.txt')) && (await stage('A: scaffold')).status === 'done', `A done; a.txt on the plan branch (${git(REPO, 'log', '--oneline', '-1', await planBranch())})`);
  record('gentle-nothing-new', others.length === 0 && ['b1', 'b2', 'c', 'd', 'e'].every((k) => after.stages.find((s) => s.id === ids[k]).status === 'queued'), `attempts for later steps: ${others.length}; all later steps queued`);
  await plan.waitForTimeout(800);
  record('ui-still-paused-after-merge', (await planStatus(plan)) === 'Paused', `Plan view status "${await planStatus(plan)}", A row "${await stepState(plan, ids.a)}"`);
  await shot(plan, '05-gentle-merged-nothing-new');
  record('start-policy-after-pause', (await startPolicy()) === 'auto', `start_policy ${await startPolicy()}`);

  // ------------------------------------------------------------ 2. resume (UI header button)
  await plan.click('.top-plan .pause-btn');
  await uiWait(plan, '.plan-paused-notice', 'detached');
  const [b1, b2] = await waitFor('B1 and B2 running', async () => { const x = await liveAttempt('B1: api checks'); const y = await liveAttempt('B2: ui checks'); return x && y && [x, y]; });
  record('resume-next-steps-start', !(await run()).paused, `resumed from the UI; parallel B1 ${b1.id} and B2 ${b2.id} running`);
  const resumedMsg = (await messages('plan_resumed'))[0];
  record('orch-resume-message', !!resumedMsg, resumedMsg ? `${resumedMsg.subject}: ${resumedMsg.body}` : 'none');
  record('start-policy-after-resume', (await startPolicy()) === 'auto', `start_policy ${await startPolicy()}`);
  await uiWait(home, `.ov-row[data-plan="${RUN}"]:not([data-status="paused"])`);
  record('ui-live-home-resumed', true, `no reload: Home card "${await homeStatus(home)}"`);
  await plan.waitForTimeout(1000);
  await shot(plan, '06-resumed-parallel-running');

  // ------------------------------------------------------------ 3. pause now (UI) while B1 and B2 run
  const b1Tree = await checkoutOf(b1.id);
  writeFileSync(path.join(b1Tree.path, 'b1-partial.txt'), 'partial\n');
  git(b1Tree.path, 'add', 'b1-partial.txt');
  git(b1Tree.path, ...GIT_ID, 'commit', '-q', '-m', 'B1 partial');
  writeFileSync(path.join(b1Tree.path, 'b1-uncommitted.txt'), 'uncommitted\n');
  const workersBefore = fakeAgents().filter((p) => /You are Sambl worker/.test(p.CommandLine ?? '')).length;
  await plan.click('.top-plan .pause-more');
  await plan.click('.pause-menu [role="menuitem"]');
  const question = await text(plan, '.pause-confirm p');
  record('ui-pause-now-confirm', /Stop 2 running workers\?/.test(question), question);
  await shot(plan, '07-pause-now-confirm', '.plan-panel');
  await plan.click('.pause-confirm .danger-btn');
  await uiWait(plan, '.plan-paused-notice');
  cancelled = await waitFor('B attempts cancelled', async () => { const x = (await attemptsOf('B1: api checks'))[0]; const y = (await attemptsOf('B2: ui checks'))[0]; return x.status === 'cancelled' && y.status === 'cancelled' && [x, y]; });
  record('pause-now-cancelled', cancelled.every((x) => x.status === 'cancelled'), cancelled.map((x) => `${x.id} ${x.status}: ${x.exit_reason}`).join('; '));
  const bStages = [await stage('B1: api checks'), await stage('B2: ui checks')];
  record('pause-now-queued', bStages.every((s) => s.status === 'queued'), bStages.map((s) => `${s.title} ${s.status}`).join(', '));
  await sleep(1500);
  const workersAfter = fakeAgents().filter((p) => /You are Sambl worker/.test(p.CommandLine ?? '')).length;
  record('pause-now-workers-stopped', workersBefore === 2 && workersAfter === 0, `worker processes before ${workersBefore}, after ${workersAfter}`);
  const kept = cancelled.map((x) => ({ id: x.id, ...(x.worktree?.path ? { path: x.worktree.path, branch: x.worktree.branch } : worktreeOf(x.id)), recorded: x.worktree }));
  record('pause-now-kept', kept.every((k) => existsSync(k.path) && branchExists(k.branch) && k.recorded?.branch === k.branch) && existsSync(path.join(b1Tree.path, 'b1-uncommitted.txt')) && git(REPO, 'log', '--oneline', '-1', kept[0].branch).includes('B1 partial'), kept.map((k) => `${k.branch}: dir ${existsSync(k.path)}, branch ${branchExists(k.branch)}, recorded on attempt ${k.recorded?.branch === k.branch}`).join('; ') + '; B1 commit and uncommitted file kept');
  const stateB1 = await stepState(plan, ids.b1);
  const stateB2 = await stepState(plan, ids.b2);
  record('ui-interrupted-steps', stateB1 === 'Interrupted, will resume' && stateB2 === 'Interrupted, will resume', `no reload: B1 "${stateB1}", B2 "${stateB2}"`);
  const s3 = await snap();
  const statusAttr = await plan.locator('.orch-head .orch-status').getAttribute('data-status');
  const homeText = await text(home, '.hc-home');
  record('pause-now-not-failed-not-needs-you', statusAttr === 'paused' && (await homeStatus(home)) === 'Paused' && s3.attention.length === 0 && !/Failed/.test(homeText), `Plan view status ${statusAttr}, Home "${await homeStatus(home)}", attention ${s3.attention.length}, notice "${await text(plan, '.plan-paused-notice')}"`);
  const stopMsg = (await messages('plan_paused')).at(-1);
  record('orch-pause-now-message', stopMsg && kept.every((k) => stopMsg.body.includes(k.branch)), stopMsg?.body ?? 'none');
  const retry = sb(['plan', 'update', '--run', RUN, '--stage', ids.b1, '--status', 'running']);
  record('manual-retry-refused', !retry.ok && /paused/.test(retry.out), `plan update --status running on the interrupted step -> ${lastLine(retry.out)}`);
  await shot(plan, '08-pause-now-interrupted');
  await shot(plan, '08b-pause-now-panel', '.plan-panel');
  await shot(home, '09-pause-now-home');

  // ------------------------------------------------------------ 4. daemon restart while paused
  const attemptsBefore = (await snap()).attempts.length;
  stopDaemon();
  await sleep(1500);
  startDaemon();
  await waitFor('daemon back', async () => (await snap()).cursor !== undefined);
  await sleep(6000);
  const r = await run();
  const s4 = await snap();
  const newAttempts = s4.attempts.length - attemptsBefore;
  record('restart-paused', r.paused && newAttempts === 0 && r.settings.start_policy === 'auto', `after restart: paused=${r.paused}, paused_by=${r.paused_by}, new attempts ${newAttempts}, start_policy ${r.settings.start_policy}`);
  record('restart-cancelled-kept', ['B1: api checks', 'B2: ui checks'].every((t) => s4.stages.find((s) => s.title === t).status === 'queued') && s4.attempts.filter((x) => cancelled.some((c) => c.id === x.id)).every((x) => x.status === 'cancelled'), 'B1/B2 still queued, their attempts still cancelled');
  const reconnected = await plan.waitForSelector('.plan-paused-notice', { timeout: 15000 }).then(() => true, () => false);
  await plan.reload();
  await plan.waitForSelector('.hc-home[data-open="true"]', { timeout: 15000 });
  await closeOverview(plan);
  await plan.waitForSelector('.side .plan-item', { timeout: 15000 });
  await openPlan(plan);
  await uiWait(plan, '.plan-paused-notice');
  const orchestrator2 = await waitFor('orchestrator after restart', () => orchestratorOf(orchestrator), 20_000).catch(() => null);
  await plan.waitForTimeout(1000);
  record('ui-restart-paused', (await planStatus(plan)) === 'Paused' && (await stepState(plan, ids.b1)) === 'Interrupted, will resume', `Plan view "${await planStatus(plan)}" after the restart (still shown before reload: ${reconnected}); B1 "${await stepState(plan, ids.b1)}"`);
  await shot(plan, '10-after-restart-paused');
  await home.reload();
  await home.waitForSelector(`.ov-row[data-plan="${RUN}"][data-status="paused"]`, { timeout: 15000 });

  // ------------------------------------------------------------ 5. resume (CLI): new workers continue the interrupted attempts
  const resume = sb(['plan', 'resume', '--run', RUN]);
  record('cli-resume', resume.ok, `sambl plan resume --run ${RUN} -> ${resume.ok ? 'ok' : resume.out}`);
  await uiWait(plan, '.plan-paused-notice', 'detached');
  await uiWait(home, `.ov-row[data-plan="${RUN}"]:not([data-status="paused"])`);
  record('ui-live-cli-resume', true, 'no reload: Plan view and Home dropped Paused after the CLI resume');
  const [n1, n2] = await waitFor('new B attempts', async () => { const x = await liveAttempt('B1: api checks'); const y = await liveAttempt('B2: ui checks'); return x && y && [x, y]; });
  record('resume-new-attempts', n1.number === 2 && n2.number === 2, `B1 ${n1.id} (#${n1.number}), B2 ${n2.id} (#${n2.number})`);
  const procs = await waitFor('new worker processes', () => { const list = fakeAgents(); const x = list.find((p) => p.CommandLine?.includes(`worker ${n1.id} `)); const y = list.find((p) => p.CommandLine?.includes(`worker ${n2.id} `)); return x && y && [x, y]; });
  const briefs = procs.map((p, i) => {
    const line = (p.CommandLine.match(/The previous attempt [^\n]*/) ?? [''])[0];
    return { ok: line.includes(cancelled[i].id) && line.includes(cancelled[i].worktree?.branch ?? worktreeOf(cancelled[i].id).branch) && /interrupted when the plan was paused/.test(line), line };
  });
  record('resume-brief-mentions-interrupted', briefs.every((b) => b.ok), briefs.map((b) => b.line).join(' | '));
  writeFileSync(path.join(outDir, 'e2e-resumed-briefs.txt'), procs.map((p) => p.CommandLine).join('\n\n----\n\n'));
  record('start-policy-final', (await startPolicy()) === 'auto', `start_policy ${await startPolicy()}`);
  await plan.waitForTimeout(1000);
  await shot(plan, '11-resumed-after-restart');

  // ------------------------------------------------------------ 6. finish the plan
  for (const [title, file] of [['B1: api checks', 'b1.txt'], ['B2: ui checks', 'b2.txt'], ['C: integrate', 'c.txt'], ['D: release notes', 'd.txt'], ['E: added while paused', 'e.txt']]) {
    await finishWorker(title, file);
  }
  const files = [];
  for (const f of ['a', 'b1', 'b2', 'c', 'd', 'e'].map((k) => `${k}.txt`)) if (await onPlanBranch(f)) files.push(f);
  const final = await snap();
  const statuses = final.attempts.filter((x) => x.run_id === RUN).map((x) => `${x.id}:${x.status}`);
  record('plan-completes', files.length === 6 && !statuses.some((x) => x.endsWith(':failed')), `merged ${files.join(', ')}; attempts ${statuses.join(' ')}`);
  await plan.waitForTimeout(1000);
  await shot(plan, '12-plan-done');
  await shot(home, '13-home-done');
  if (orchestrator2) writeFileSync(path.join(outDir, 'e2e-orchestrator-tail.txt'), tail(orchestrator2));
} catch (error) {
  record('script', false, `threw: ${error.stack ?? error.message}`);
  await shot(plan, 'zz-failure').catch(() => {});
} finally {
  writeFileSync(path.join(outDir, 'e2e-results.json'), JSON.stringify({ daemon: DAEMON, run: RUN, results, errors }, null, 2));
  await browser.close();
  server.close();
  if (!process.env.SAMBL_E2E_KEEP) {
    stopDaemon();
    for (const pid of fakeAgents().map((p) => p.ProcessId)) killTree(pid);
  }
}
const failures = results.filter((r) => !r.pass);
console.log(`\n${results.length - failures.length}/${results.length} passed${errors.length ? `, ${errors.length} page errors` : ''}`);
process.exit(failures.length ? 1 : 0);
