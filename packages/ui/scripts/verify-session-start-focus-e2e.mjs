// Live check that a new session shows at once and that every page with a terminal takes the keyboard.
// Run after `pnpm build` and `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-session-start-focus-e2e.mjs
// It runs its own daemon on SAMBL_E2E_PORT (default 4741, never :4499) against a scratch repo of
// 1,200 files in %TEMP%/sambl-start-focus-e2e, with a rustc-built fake `claude`/`omp` that echoes
// what it is typed. Scenarios, each typing WITHOUT clicking the terminal first:
//   (1) New session: the sidebar shows it while the daemon still creates it, then its pane takes focus;
//   (2) a plan picked in the sidebar: its orchestrator terminal takes focus;
//   (3) a session picked in the sidebar; (4) Plan -> Terminals (Ctrl+2); (5) the Overview opened and closed.
// Output: docs/verification/session-start-focus/*.png and e2e-results.json (VERIFY_OUT=<dir> writes elsewhere).
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, openSync, rmSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { execFileSync, spawn } from 'node:child_process';
import { chromium } from 'playwright-core';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/session-start-focus');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4741);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const SCRATCH = path.join(process.env.TEMP ?? process.env.TMP, 'sambl-start-focus-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const REPO = path.join(SCRATCH, 'repo');
const WT_ROOT = path.join(SCRATCH, 'wt');
mkdirSync(outDir, { recursive: true });

const results = [];
const record = (id, pass, detail) => {
  results.push({ id, pass: !!pass, detail });
  console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (line) => console.log(`[${new Date().toISOString().slice(11, 19)}] ${line}`);

const psJson = (script) => {
  const out = execFileSync('powershell', ['-NoProfile', '-Command', `${script} | ConvertTo-Json -Compress`], { encoding: 'utf8' }).trim();
  if (!out) return [];
  const value = JSON.parse(out);
  return Array.isArray(value) ? value : [value];
};
const daemonPids = () => psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${PORT}*' } | Select-Object ProcessId`).map((p) => p.ProcessId);
const fakeAgents = () => psJson(`Get-CimInstance Win32_Process -Filter "Name='claude.exe' OR Name='omp.exe'" | Where-Object { $_.ExecutablePath -like '*sambl-start-focus-e2e*' } | Select-Object ProcessId`);
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* already gone */ } };
const stopAll = () => { for (const pid of daemonPids()) killTree(pid); for (const p of fakeAgents()) killTree(p.ProcessId); };

/** Stand-in for `claude` and `omp`: says it is ready, then echoes every line it is typed. */
const FAKE_AGENT = `use std::io::{BufRead, Write};
fn main() {
    let mut out = std::io::stdout();
    let _ = write!(out, "fake agent ready\\r\\n");
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let _ = write!(out, "got: {}\\r\\n", line.trim());
        let _ = out.flush();
    }
    loop { std::thread::park(); }
}
`;
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_') && !key.startsWith('CLAUDE_CODE') && key !== 'CLAUDECODE'));
function startDaemon() {
  const env = cleanEnv();
  const pathKey = Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH';
  env[pathKey] = `${FAKEBIN};${env[pathKey]}`;
  env.SAMBL_DATA_DIR = path.join(SCRATCH, 'data');
  env.SAMBL_WORKTREE_ROOT = WT_ROOT;
  env.SAMBL_CLAUDE_BIN = path.join(FAKEBIN, 'claude.exe');
  env.CLAUDE_CONFIG_DIR = path.join(SCRATCH, 'claude-config');
  const out = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { cwd: REPO, env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
}
const snap = async () => (await fetch(`${DAEMON}/snapshot`)).json();
async function waitFor(label, fn, timeout = 20_000, every = 100) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try { last = await fn(); if (last) return last; } catch (error) { last = error; }
    await sleep(every);
  }
  throw new Error(`timed out waiting for ${label}${last instanceof Error ? `: ${last.message}` : ''}`);
}
async function rpc(params) {
  const res = await fetch(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json();
  if (body.error) throw new Error(`${params.kind}: ${JSON.stringify(body.error)}`);
  return body.result;
}
async function tailOf(agentId) {
  const result = await rpc({ kind: 'session-tail', agent_id: agentId, max_bytes: 16_384 }).catch(() => null);
  return String(result?.tail ?? '').replace(/\x1b\[(\d*)C/g, (_, n) => ' '.repeat(Number(n || 1))).replace(/\x1b\[[0-9;?]*[ -\/]*[@-~]/g, '');
}
const git = (cwd, ...args) => execFileSync('git', ['--no-optional-locks', ...args], { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();

// ---------------------------------------------------------------- setup
log(`scratch ${SCRATCH}, daemon ${DAEMON}, binaries from ${BIN_SRC}`);
stopAll();
await sleep(500);
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, REPO, WT_ROOT]) mkdirSync(dir, { recursive: true });
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'claude.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'claude.exe'), path.join(FAKEBIN, 'omp.exe'));
git(REPO, 'init', '-q', '-b', 'main');
git(REPO, 'config', 'user.name', 'focus-e2e');
git(REPO, 'config', 'user.email', 'focus-e2e@example.invalid');
// About as many files as this repo, so the worktree checkout costs what it does for real.
for (let dir = 0; dir < 40; dir += 1) {
  mkdirSync(path.join(REPO, `src${dir}`), { recursive: true });
  for (let file = 0; file < 30; file += 1) writeFileSync(path.join(REPO, `src${dir}`, `f${file}.ts`), `export const v${file} = ${dir * 100 + file};\n`.repeat(20));
}
git(REPO, 'add', '.');
git(REPO, 'commit', '-q', '-m', 'init');

startDaemon();
await waitFor('daemon', async () => (await snap()).cursor !== undefined, 30_000, 250);
await rpc({ kind: 'run-create', name: 'Focus plan', root: REPO });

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
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const base = `http://127.0.0.1:${server.address().port}/?daemon=${DAEMON}`;
const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
const context = await browser.newContext({ reducedMotion: 'reduce', viewport: { width: 1360, height: 880 } });
const page = await context.newPage();
const errors = [];
page.on('pageerror', (error) => errors.push(error.message));
const shot = (name) => page.screenshot({ path: path.join(outDir, `${name}.png`) });

/** The terminal holding the keyboard: its aria-label, or what has focus instead. */
const focusedTerminal = () => page.evaluate(() => {
  const active = document.activeElement;
  const term = active?.closest('.term');
  if (term && active.classList.contains('xterm-helper-textarea')) return { term: term.getAttribute('aria-label') };
  return { term: null, other: active ? `${active.tagName.toLowerCase()}${active.className ? `.${String(active.className).split(' ').join('.')}` : ''}` : 'none' };
});
/** Type a line with the keyboard only, then wait for the agent to echo it. */
async function typeAndEcho(agentId, text) {
  await page.keyboard.type(text, { delay: 5 });
  await page.keyboard.press('Enter');
  return waitFor(`echo of ${text}`, async () => (await tailOf(agentId)).includes(`got: ${text}`), 8_000, 200).catch(() => false);
}
async function checkFocus(id, label, agentId, word) {
  // Let the view settle the way a user would see it.
  await page.waitForTimeout(400);
  const focus = await focusedTerminal();
  const echoed = await typeAndEcho(agentId, word);
  record(id, !!focus.term && echoed, `${label}: keyboard in ${focus.term ? `"${focus.term}"` : `${focus.other} (not a terminal)`}; typed "${word}" without clicking: ${echoed ? 'the agent got it' : 'the agent never got it'}`);
}

try {
  await page.goto(base);
  await page.waitForSelector('.side');
  await page.waitForFunction(() => !!document.querySelector('button[aria-label="New session"]:not([disabled])'), null, { timeout: 20_000, polling: 100 });
  // The app opens on the Overview, which lies over the sidebar.
  if (await page.locator('.hc-home[data-open="true"]').count()) {
    await page.keyboard.press('Control+Shift+D');
    await page.waitForSelector('.hc-home[data-open="true"]', { state: 'detached', timeout: 5_000 }).catch(() => {});
  }

  // ------------------------------------------------------------ 1. new session
  log('scenario 1: new session');
  const known = new Set((await snap()).runs.map((run) => run.id));
  await page.locator('button[aria-label="New session"]').first().click();
  await page.waitForSelector('.launch-dialog');
  const field = (label) => page.locator('.launch-dialog label', { has: page.locator(`span:text-is("${label}")`) });
  await field('Agent').locator('.choice-trigger').click();
  await page.getByRole('menuitem', { name: 'Claude Code', exact: true }).click();
  if (await page.locator('input[aria-label="Workspace folder"]').count()) await page.locator('input[aria-label="Workspace folder"]').fill(REPO);
  const sessionRows = () => page.locator('.side .sessions .session-row').count();
  const rowsBefore = await sessionRows();
  const t0 = Date.now();
  await page.locator('.launch-dialog button[type="submit"]').click();
  // Whatever row appears first (a starting placeholder or the session itself).
  await page.waitForFunction((n) => document.querySelectorAll('.side .sessions .session-row').length > n, rowsBefore, { timeout: 30_000, polling: 'raf' });
  const rowMs = Date.now() - t0;
  const starting = await page.locator('.side .sessions [data-starting]').count();
  if (starting) await shot('01-session-starting');
  const run = await waitFor('new session', async () => (await snap()).runs.find((r) => r.kind === 'session' && !known.has(r.id)), 30_000);
  await page.waitForSelector(`.session-head[data-session="${run.id}"]`, { timeout: 30_000 });
  const headMs = Date.now() - t0;
  await page.waitForSelector('.board .xterm', { timeout: 30_000 });
  const termMs = Date.now() - t0;
  const agentId = await waitFor('session agent', async () => (await snap()).agents.find((a) => a.run_id === run.id)?.id, 20_000);
  await waitFor('agent ready', async () => (await tailOf(agentId)).includes('fake agent ready'), 20_000, 200);
  record('s1-sidebar-at-once', rowMs < 300, `sidebar row ${rowMs} ms after submit${starting ? ' (a starting placeholder)' : ' (only once created)'}; session header ${headMs} ms; terminal ${termMs} ms`);
  await shot('02-session-open');
  await checkFocus('s1-new-session-focused', 'new session', agentId, 'typed-into-new-session');

  // ------------------------------------------------------------ 2. plan picked in the sidebar
  log('scenario 2: plan from the sidebar');
  const planRow = page.locator('.side [data-plan] .plan-item').first();
  if (!(await planRow.isVisible().catch(() => false))) await page.locator('.side button.ws').first().click();
  await planRow.click();
  const plan = (await snap()).runs.find((r) => r.kind !== 'session');
  const orchAgent = await waitFor('orchestrator agent', async () => (await snap()).agents.find((a) => a.run_id === plan.id)?.id, 30_000);
  await waitFor('orchestrator ready', async () => (await tailOf(orchAgent)).includes('fake agent ready'), 20_000, 200);
  await page.waitForSelector('.orch-slot .xterm', { timeout: 20_000 });
  // The orchestrator was just spawned: pick the session and the plan again, as a user switching back would.
  await page.locator(`.side [data-session="${run.id}"] button`).first().click();
  await page.waitForTimeout(300);
  await planRow.click();
  await shot('03-plan-view');
  await checkFocus('s2-plan-orchestrator-focused', 'plan picked in the sidebar', orchAgent, 'typed-into-plan');

  // ------------------------------------------------------------ 3. session picked in the sidebar
  log('scenario 3: session from the sidebar');
  await page.locator(`.side [data-session="${run.id}"] button`).first().click();
  await page.waitForSelector(`.session-head[data-session="${run.id}"]`);
  await checkFocus('s3-session-row-focused', 'session picked in the sidebar', agentId, 'typed-after-session-row');

  // ------------------------------------------------------------ 4. Plan -> Terminals
  log('scenario 4: Terminals tab');
  await planRow.click();
  await page.waitForTimeout(300);
  await page.locator('body').click({ position: { x: 700, y: 20 } }).catch(() => {});
  await page.keyboard.press('Control+2');
  await checkFocus('s4-terminals-focused', 'plan Terminals (Ctrl+2) after clicking the page', orchAgent, 'typed-into-terminals');

  // ------------------------------------------------------------ 5. Overview open and closed
  log('scenario 5: Overview');
  await page.locator(`.side [data-session="${run.id}"] button`).first().click();
  await page.waitForSelector(`.session-head[data-session="${run.id}"]`);
  await page.keyboard.press('Control+Shift+D');
  await page.waitForTimeout(400);
  await page.keyboard.press('Control+Shift+D');
  await checkFocus('s5-overview-closed-focused', 'Overview opened and closed over the session', agentId, 'typed-after-overview');
  await shot('04-after-overview');

  // ------------------------------------------------------------ 6. a session opened from the Overview
  log('scenario 6: session from the Overview');
  await planRow.click();
  await page.waitForTimeout(300);
  await page.keyboard.press('Control+Shift+D');
  const ovSession = page.locator(`.hc-home[data-open="true"] .ov-session[data-session="${run.id}"] .ov-main`).first();
  await ovSession.waitFor({ timeout: 10_000 });
  await ovSession.click();
  await page.waitForSelector(`.session-head[data-session="${run.id}"]`);
  await checkFocus('s6-overview-session-focused', 'session opened from the Overview', agentId, 'typed-from-overview');

  record('no-page-errors', errors.length === 0, errors.length ? errors.join(' | ') : 'no page errors');
} catch (error) {
  record('run', false, error instanceof Error ? error.stack ?? error.message : String(error));
  await shot('99-failure').catch(() => {});
} finally {
  await browser.close().catch(() => {});
  server.close();
  stopAll();
  writeFileSync(path.join(outDir, 'e2e-results.json'), `${JSON.stringify({ at: new Date().toISOString(), daemon: DAEMON, results }, null, 2)}\n`);
  const failed = results.filter((r) => !r.pass);
  console.log(`${results.length - failed.length}/${results.length} passed`);
  process.exitCode = failed.length ? 1 : 0;
}
