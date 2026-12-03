// Live check that the terminal, question and worktree follow-ups work together, against two real,
// isolated daemons with a fake agent. Serves dist/; run after `pnpm build` and
// `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-followups-e2e.mjs
// It copies the binaries into %TEMP%/sambl-followups-e2e, makes one scratch Git repo and starts
// daemon A on SAMBL_E2E_PORT (default 4631) and daemon B on the next port (never 4499), each with
// its own data dir. The fake agent (built with rustc) stands in for claude/omp: it parks, answers
// `echo <text>` and prints <prefix>-1..<prefix>-<n> for `seq <n> <prefix>`.
// Checks:
//   1. the orchestrator's lines 1..120 stay across 5 Terminals -> Home -> Plan trips, each view at
//      a different window size, in the same xterm element and without a daemon replay;
//   2. a worker's `sambl worker ask` shows in Needs you on Home and in the Plan view (strip,
//      header count, sidebar badge), clears live on a reply by message, and on text typed into the
//      worker's terminal in the UI (focusing the terminal alone does not clear it);
//   3. two windows at different sizes show the same terminals without corrupting each other: new
//      output lands intact in both, a claim on one pane's size does not resize another pane;
//   4. daemon B on the same repository numbers its plan run-1/attempt-1 like daemon A, but its
//      worktree folder and branch are namespaced apart; both merge; the :4499 daemon's worktrees
//      are untouched.
// Output: docs/verification/followups/*.png and results.json (VERIFY_OUT=<dir> writes elsewhere).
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
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/followups');
const PORT_A = Number(process.env.SAMBL_E2E_PORT ?? 4631);
const PORT_B = PORT_A + 1;
if ([PORT_A, PORT_B].includes(4499)) throw new Error('refusing to use the :4499 daemon port');
const DAEMON_A = `http://127.0.0.1:${PORT_A}`;
const DAEMON_B = `http://127.0.0.1:${PORT_B}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const TEMP = process.env.TEMP ?? process.env.TMP;
const SCRATCH = path.join(TEMP, 'sambl-followups-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const REPO = path.join(SCRATCH, 'repo');
const DATA_A = path.join(SCRATCH, 'data-a');
const DATA_B = path.join(SCRATCH, 'data-b');
/** Each daemon's data dir, which holds its API token. */
const dataOf = (daemon) => (daemon === DAEMON_B ? DATA_B : DATA_A);
// The UI server's port is picked up front: the daemon must list its origin in SAMBL_ALLOWED_ORIGINS.
const UI_ORIGIN = `http://127.0.0.1:${await freePort()}`;
// Both daemons share a worktree root of the script's own, never the live one (lib/e2e-isolation.mjs).
const WORKTREE_ROOT = path.join(SCRATCH, 'worktrees');
const WORKTREES = path.join(WORKTREE_ROOT, 'sambl-worktrees');
const GIT_ID = ['-c', 'user.name=followups-e2e', '-c', 'user.email=followups-e2e@example.invalid'];
const LINES = 120;
const BOTH = 60;
// [Terminals size, Home size, Plan size] per round trip.
const TRIPS = [
  [[1100, 800], [1440, 900], [1280, 720]],
  [[1600, 1000], [1024, 768], [1440, 900]],
  [[1366, 768], [1920, 1080], [1000, 760]],
  [[1200, 700], [800, 600], [1920, 1080]],
  [[1440, 900], [1280, 800], [1024, 768]],
];
mkdirSync(outDir, { recursive: true });

const results = [];
/** pass === null records a note: reported, not counted. */
const record = (id, pass, detail) => {
  results.push({ id, pass: pass === null ? null : !!pass, detail });
  console.log(`${pass === null ? 'NOTE' : pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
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
const daemonPids = (port) => psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${port}*' } | Select-Object ProcessId`).map((p) => p.ProcessId);
const fakeAgents = () => psJson(`Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -like '*sambl-followups-e2e*fakebin*' } | Select-Object ProcessId`).map((p) => p.ProcessId);
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* already gone */ } };
const stopAll = () => { for (const pid of [...daemonPids(PORT_A), ...daemonPids(PORT_B), ...fakeAgents()]) killTree(pid); };

const FAKE_AGENT = `use std::io::{BufRead, Write};
/// The input box the daemon types into: Claude Code's ruled box with
/// its prompt marker (omp's "claude" composer looks the same).
const SAMBL_BOX: &str = "\\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\r\\n\\u{276F} \\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}";
fn main() {
    let mut out = std::io::stdout();
    let _ = write!(out, "fake agent ready\\r\\n{SAMBL_BOX}");
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim().to_string();
        if let Some(rest) = line.strip_prefix("seq ") {
            let mut parts = rest.split_whitespace();
            let n: u32 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            let prefix = parts.next().unwrap_or("line");
            for i in 1..=n { let _ = write!(out, "{prefix}-{i}\\r\\n"); }
        } else if let Some(rest) = line.strip_prefix("echo ") {
            let _ = write!(out, "{rest}\\r\\n{SAMBL_BOX}");
        }
        let _ = out.flush();
    }
    loop { std::thread::park(); }
}
`;
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_')));
function startDaemon(port, data) {
  const env = cleanEnv();
  const pathKey = Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH';
  env[pathKey] = `${FAKEBIN};${env[pathKey]}`;
  env.SAMBL_DATA_DIR = data;
  env.SAMBL_WORKTREE_ROOT = WORKTREE_ROOT;
  assertIsolatedDaemonEnv(env);
  env.SAMBL_ALLOWED_ORIGINS = UI_ORIGIN;
  env.SAMBL_CLAUDE_BIN = path.join(FAKEBIN, 'claude.exe');
  const out = openSync(path.join(SCRATCH, `daemon-${port}.log`), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(port)], { env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
}
const snapOf = async (daemon) => (await authFetch(dataOf(daemon))(`${daemon}/snapshot`)).json();
const snap = () => snapOf(DAEMON_A);
async function waitFor(label, fn, timeout = 20_000, every = 250) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try { last = await fn(); if (last) return last; } catch (error) { last = error; }
    await sleep(every);
  }
  throw new Error(`timed out waiting for ${label}${last instanceof Error ? `: ${last.message}` : ''}`);
}
function sb(args, daemon = DAEMON_A) {
  try {
    const out = execFileSync(path.join(BIN, 'sambl.exe'), args, { env: { ...cleanEnv(), SAMBL_DAEMON_URL: daemon, SAMBL_DATA_DIR: dataOf(daemon) }, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
    return { ok: true, out: out.trim() };
  } catch (error) {
    return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() };
  }
}
const cmd = (params, daemon) => sb(['cmd', JSON.stringify(params)], daemon);
const git = (cwd, ...args) => execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
const tail = (agent, daemon = DAEMON_A) => {
  const out = sb(['session', 'tail', '--agent', agent, '--bytes', '60000'], daemon).out;
  try { return JSON.parse(out).tail.replace(/\x1b\[[0-9;?]*[A-Za-z]|\x1b\][^\x07]*\x07/g, ''); } catch { return out; }
};
/** Folders directly in sambl-worktrees and one level down that belong to another repository. */
function foreignWorktrees() {
  if (!existsSync(WORKTREES)) return [];
  const repoKey = REPO.toLowerCase().replaceAll('\\', '/');
  const list = [];
  const visit = (dir, depth) => {
    const dotGit = path.join(dir, '.git');
    if (existsSync(dotGit)) {
      try { if (!readFileSync(dotGit, 'utf8').toLowerCase().replaceAll('\\', '/').includes(repoKey)) list.push(path.relative(WORKTREES, dir)); } catch { /* a folder */ }
      return;
    }
    if (depth > 0) try { for (const child of readdirSync(dir)) visit(path.join(dir, child), depth - 1); } catch { /* not a folder */ }
  };
  for (const name of readdirSync(WORKTREES)) visit(path.join(WORKTREES, name), 1);
  return list.sort();
}
function removeOurWorktrees() {
  if (!existsSync(WORKTREES)) return;
  const repoKey = REPO.toLowerCase().replaceAll('\\', '/');
  const ours = (dir) => {
    const dotGit = path.join(dir, '.git');
    try { return existsSync(dotGit) && readFileSync(dotGit, 'utf8').toLowerCase().replaceAll('\\', '/').includes(repoKey); } catch { return false; }
  };
  for (const name of readdirSync(WORKTREES)) {
    const dir = path.join(WORKTREES, name);
    if (ours(dir)) { rmSync(dir, { recursive: true, force: true }); continue; }
    if (existsSync(path.join(dir, '.git'))) continue;
    try { for (const child of readdirSync(dir)) if (ours(path.join(dir, child))) rmSync(path.join(dir, child), { recursive: true, force: true }); } catch { /* not a folder */ }
  }
}

// ---------------------------------------------------------------- setup
log(`scratch ${SCRATCH}, daemons ${DAEMON_A} and ${DAEMON_B}, binaries from ${BIN_SRC}`);
stopAll();
removeOurWorktrees();
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, REPO]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'claude.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'claude.exe'), path.join(FAKEBIN, 'omp.exe'));
git(REPO, 'init', '-q', '-b', 'main');
git(REPO, 'config', 'user.name', 'followups-e2e');
git(REPO, 'config', 'user.email', 'followups-e2e@example.invalid');
writeFileSync(path.join(REPO, 'README.md'), '# followups e2e\n');
git(REPO, 'add', '.');
git(REPO, 'commit', '-q', '-m', 'init');
const liveWorktreesBefore = foreignWorktrees();
startDaemon(PORT_A, DATA_A);
await waitFor('daemon A', async () => (await snap()).cursor !== undefined);
const RUN = sb(['plan', 'create', '--title', 'Followups E2E', '--root', REPO]).out.split(/\s+/)[0];
const settings = { granularity: 'balanced', worker_assignment: 'fresh', start_policy: 'auto', worktree_policy: 'isolated', keep_completed_workers: false, agent_cli: 'claude' };
const set = cmd({ kind: 'run-set-settings', run_id: RUN, settings });
if (!set.ok) throw new Error(`settings: ${set.out}`);
log(`plan ${RUN} on daemon A`);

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
const base = `${UI_ORIGIN}/?daemon=${DAEMON_A}&${uiQuery(DATA_A)}`;
const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
const context = await browser.newContext({ reducedMotion: 'reduce' });
const errors = [];

/** Session commands each page sends, in order. */
function watchCommands(page, name) {
  const sent = [];
  page.on('pageerror', (error) => errors.push(`${name}: ${error.message}`));
  page.on('crash', () => errors.push(`${name}: renderer crashed`));
  page.on('console', (message) => { if (message.type() === 'error') errors.push(`${name} console: ${message.text()}`); });
  page.on('request', (request) => {
    if (request.method() !== 'POST' || !new URL(request.url()).pathname.endsWith('/cmd')) return;
    try {
      const params = JSON.parse(request.postData() ?? '{}').params ?? {};
      if (['session-resize', 'session-tail', 'lease-release', 'session-send'].includes(params.kind)) sent.push({ ...params, at: Date.now() });
    } catch { /* not JSON */ }
  });
  return sent;
}
const tab = (page, name) => page.getByRole('tab', { name, exact: true }).first().click();
// The sidebar (and its Home button) folds into a drawer on narrow windows; the shortcut works everywhere.
const goHome = async (page) => { await page.keyboard.press('Control+Shift+D'); await page.waitForSelector('main.home'); };
const shot = (page, name, selector) => (selector ? page.locator(selector).first() : page).screenshot({ path: path.join(outDir, `${name}.png`) });
const text = async (page, selector) => ((await page.locator(selector).count()) ? (await page.locator(selector).first().textContent())?.trim() : null);
const ORCH = '.xterm[data-verify-marker="o"]';
/**
 * Scroll an xterm from the top to the bottom and collect the rows it shows. Returns the numbers
 * seen per prefix, and rows that carry a prefix but are not exactly `<prefix>-<n>` (corruption).
 */
async function sweep(page, selector, prefixes) {
  const xterm = page.locator(selector);
  if ((await xterm.count()) !== 1) return null;
  // A window that is not in front gets no animation frames, so xterm would never render the scroll.
  await page.bringToFront();
  const until = Date.now() + 60_000;
  const rows = () => xterm.locator('.xterm-rows').evaluate((r) => [...r.children].map((row) => row.textContent.trim()));
  const box = await xterm.locator('.xterm-screen').boundingBox();
  if (!box) return null;
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  // Up until the first row stops changing: the top of the scrollback.
  const firstRows = [];
  for (let i = 0; i < 120 && Date.now() < until; i++) {
    await page.mouse.wheel(0, -500);
    await page.waitForTimeout(40);
    firstRows.push((await rows())[0]);
    if (i > 4 && firstRows.at(-1) === firstRows.at(-4)) break;
  }
  await page.waitForTimeout(400);
  const seen = new Set(await rows());
  let last = [];
  for (let i = 0; i < 200 && Date.now() < until; i++) {
    await page.mouse.wheel(0, 40);
    await page.waitForTimeout(50);
    const shown = await rows();
    for (const row of shown) seen.add(row);
    const key = shown.join('\n');
    last.push(key);
    if (last.length > 4 && last.at(-1) === last.at(-4)) break;
  }
  const out = { corrupt: [] };
  for (const [prefix, n] of Object.entries(prefixes)) {
    const nums = new Set();
    for (const row of seen) {
      const match = row.match(new RegExp(`^${prefix}-(\\d+)$`));
      if (match) nums.add(+match[1]);
      else if (row.includes(`${prefix}-`) && !row.startsWith('seq ')) out.corrupt.push(row);
    }
    const missing = Array.from({ length: n }, (_, i) => i + 1).filter((k) => !nums.has(k));
    out[prefix] = { top: nums.size ? Math.min(...nums) : null, bottom: nums.size ? Math.max(...nums) : null, missing };
  }
  return out;
}
const intact = (r, prefix, n) => r?.[prefix]?.top === 1 && r[prefix].bottom === n && r[prefix].missing.length === 0;
const describe = (r, prefix) => (r?.[prefix] ? `${prefix} ${r[prefix].top}..${r[prefix].bottom}, ${r[prefix].missing.length ? `${r[prefix].missing.length} missing (${r[prefix].missing.slice(0, 6).join(',')})` : 'none missing'}` : `${prefix}: no xterm`);
const ownerOf = (page) => page.locator(ORCH).evaluate((x) => (x.closest('.orch-agent-terminal') ? 'plan' : x.closest('.board .tile') ? 'tile' : x.isConnected ? 'parked' : 'detached')).catch(() => 'missing');

const page = await context.newPage();
await page.setViewportSize({ width: 1440, height: 900 });
const sentA = watchCommands(page, 'A');
let pageB;
let workerAttempt;
let journalA;
try {
  await page.goto(base);
  await page.waitForSelector('[role=tab]');
  await page.click(`.side .plan-item:has-text("Followups E2E")`);
  await tab(page, 'Plan');
  const orchestrator = await waitFor('orchestrator agent', async () => (await snap()).agents.find((a) => a.run_id === RUN)?.id, 30_000);
  const helper = page.locator('.orch-agent-terminal .xterm-helper-textarea').first();
  await helper.waitFor({ state: 'attached', timeout: 20_000 });
  await page.waitForFunction(() => document.querySelector('.orch-agent-terminal .xterm-rows')?.textContent.includes('fake agent ready'), null, { timeout: 20_000, polling: 250 });
  await page.evaluate(() => document.querySelector('.orch-agent-terminal .xterm')?.setAttribute('data-verify-marker', 'o'));
  await helper.focus();
  await page.keyboard.type(`seq ${LINES} scrollback-line`, { delay: 5 });
  await page.keyboard.press('Enter');
  await page.waitForFunction((n) => document.querySelector('.orch-agent-terminal .xterm-rows')?.textContent.includes(`scrollback-line-${n}`), LINES, { timeout: 20_000, polling: 250 });
  await page.waitForTimeout(500);
  const before = await sweep(page, ORCH, { 'scrollback-line': LINES });
  record('1-fill', intact(before, 'scrollback-line', LINES), `orchestrator ${orchestrator}: ${describe(before, 'scrollback-line')} before the trips`);
  await shot(page, '01-plan-filled');

  // ------------------------------------------------------------ 1. Terminals -> Home -> Plan trips
  const replaysOf = (sent) => sent.filter((c) => c.kind === 'session-tail' && c.agent_id === orchestrator && c.after === undefined).length;
  const replaysBefore = replaysOf(sentA);
  const resizesBefore = sentA.filter((c) => c.kind === 'session-resize').length;
  const trail = [];
  let owners = true;
  for (const [i, [termsSize, homeSize, planSize]] of TRIPS.entries()) {
    await page.setViewportSize({ width: termsSize[0], height: termsSize[1] });
    await tab(page, 'Terminals');
    await page.waitForTimeout(600);
    const inTile = await ownerOf(page);
    await page.setViewportSize({ width: homeSize[0], height: homeSize[1] });
    await goHome(page);
    await page.waitForTimeout(600);
    const onHome = await ownerOf(page);
    if (i === 1) await shot(page, '02-home-mid-trip');
    await page.setViewportSize({ width: planSize[0], height: planSize[1] });
    await tab(page, 'Plan');
    await page.waitForTimeout(600);
    const inPlan = await ownerOf(page);
    owners &&= inTile === 'tile' && inPlan === 'plan' && onHome !== 'missing' && onHome !== 'detached';
    trail.push(`#${i + 1} Terminals ${termsSize.join('x')} (${inTile}) -> Home ${homeSize.join('x')} (${onHome}) -> Plan ${planSize.join('x')} (${inPlan})`);
  }
  await shot(page, '03-plan-after-5-trips');
  const after = await sweep(page, ORCH, { 'scrollback-line': LINES });
  const replays = replaysOf(sentA) - replaysBefore;
  const resizes = sentA.filter((c) => c.kind === 'session-resize').slice(resizesBefore).map((c) => `${c.cols}x${c.rows}`);
  record('1-scrollback-after-home-trips', intact(after, 'scrollback-line', LINES) && after.corrupt.length === 0, `${describe(after, 'scrollback-line')}, ${after?.corrupt.length} corrupt rows after: ${trail.join('; ')}`);
  record('1-same-xterm-element', owners && (await page.locator(ORCH).count()) === 1, 'the marked orchestrator .xterm moved Terminals tile -> kept mounted on Home -> Plan view on every trip');
  record('1-no-replay', replays === 0, `${replays} full replays (session-tail without a cursor) during the trips`);
  record('1-resizes-follow-size', resizes.length > 0, `${resizes.length} session-resize from the focused window: ${resizes.join(', ')}`);
  await page.setViewportSize({ width: 1440, height: 900 });

  // ------------------------------------------------------------ 2. a worker question
  const added = sb(['plan', 'add', '--run', RUN, '--kind', 'implementor', '--title', 'Q: pick a port', '--spec', 'Write port.txt']);
  if (!added.ok) throw new Error(`plan add: ${added.out}`);
  workerAttempt = await waitFor('worker running', async () => (await snap()).attempts.find((a) => a.run_id === RUN && a.status === 'running' && a.agent_id), 30_000);
  const worker = workerAttempt.agent_id;
  log(`worker ${worker} on ${workerAttempt.id}`);
  const ask = (question) => sb(['worker', 'ask', '--run', RUN, '--attempt', workerAttempt.id, '--agent', worker, '--question', question]);
  const questionItem = async () => (await snap()).attention.find((a) => a.kind === 'question' && a.attempt_id === workerAttempt.id);
  const homeCard = `.need-card.question[data-plan="${RUN}"]`;
  const sideBadge = `.side .plan-item:has-text("Followups E2E") .badge.need`;

  const q1 = ask('Which port should the API listen on?');
  const item1 = await waitFor('question attention item', questionItem, 10_000).catch(() => null);
  const msg1 = (await snap()).messages.find((m) => m.message_type === 'question' && m.attempt_id === workerAttempt.id);
  record('2-ask-opens-item', q1.ok && item1?.id === `question-${workerAttempt.id}` && msg1?.attention_id === item1?.id, `worker ask ok=${q1.ok}; attention ${item1?.id} "${item1?.label}"; message ${msg1?.id} attention_id ${msg1?.attention_id}`);
  // Plan view: the needs-you strip, header count and sidebar badge, live.
  const strip = await page.waitForSelector('.attnq .attn:has-text("Which port")', { timeout: 8000 }).then(() => true, () => false);
  await page.waitForTimeout(500);
  const subtitle = await page.locator('.top').first().textContent().catch(() => '');
  const badge = await text(page, sideBadge);
  const stripButtons = await page.locator('.attnq .attn:has-text("Which port") button').allTextContents();
  record('2-plan-view-shows-question', strip && /1 needs you/.test(subtitle) && badge === '1', `no reload: strip entry ${strip}, header "${subtitle.match(/\d+ needs? you|Nothing needs you/)?.[0]}", sidebar badge ${badge}; strip buttons ${JSON.stringify(stripButtons)}`);
  record('2-plan-strip-offers-reply', stripButtons.includes('Reply') && !stripButtons.includes('Resolve'), `question entry in the Plan view's strip offers ${JSON.stringify(stripButtons)} (Resolve would send lease-release for a question)`);
  // What the strip's Resolve sends (store.resolveAttention): the daemon's lease-release wants agent_id and path.
  const resolveProbe = await authFetch(DATA_A)(`${DAEMON_A}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params: { kind: 'lease-release', lease_id: item1?.id } }) })
    .then(async (res) => `HTTP ${res.status} ${(await res.text()).slice(0, 200)}`, (error) => error.message);
  record('2-resolve-payload-probe', null, `{kind:"lease-release", lease_id:"${item1?.id}"} -> ${resolveProbe}; question still open ${!!(await questionItem())}`);
  await shot(page, '04-question-plan-view');
  await goHome(page);
  const onHome = await page.waitForSelector(`${homeCard}:has-text("Which port")`, { timeout: 8000 }).then(() => true, () => false);
  const cardText = onHome ? (await text(page, homeCard)).replace(/\s+/g, ' ') : null;
  record('2-home-shows-question', onHome && /Question/.test(cardText) && /Q: pick a port/.test(cardText), `Home Needs you card: "${cardText}"`);
  await shot(page, '05-question-home');
  await shot(page, '05b-question-home-card', homeCard);

  // Reply by message: Home drops the card live, then the Plan view shows nothing.
  const reply = sb(['message', 'send', '--run', RUN, '--from', 'user', '--to', worker, '--body', 'echo use-port-8080']);
  const cleared1 = await waitFor('item cleared by message', async () => !(await questionItem()), 10_000).then(() => true, () => false);
  const homeGone = await page.waitForSelector(homeCard, { state: 'detached', timeout: 8000 }).then(() => true, () => false);
  const delivered = await waitFor('reply in the worker terminal', () => tail(worker).includes('use-port-8080'), 10_000).then(() => true, () => false);
  await shot(page, '06-home-after-message-reply');
  await tab(page, 'Plan').catch(() => page.click(`.side .plan-item:has-text("Followups E2E")`));
  await page.waitForTimeout(800);
  const stripAfter = await page.locator('.attnq .attn:has-text("Which port")').count();
  const badgeAfter = await text(page, sideBadge);
  record('2-reply-by-message-clears', reply.ok && cleared1 && homeGone && stripAfter === 0 && !badgeAfter, `message send ok=${reply.ok}; attention cleared ${cleared1}; Home card gone live ${homeGone}; Plan strip entries ${stripAfter}; sidebar badge ${badgeAfter ?? 'none'}; delivered to the worker terminal ${delivered}`);

  // Reply by typing in the worker's terminal (Terminals view).
  const q2 = ask('Should the port be configurable?');
  await waitFor('second question', questionItem, 10_000);
  await tab(page, 'Terminals');
  const workerTile = page.locator('.board .tile:has(.pane-role-worker)').first();
  await workerTile.waitFor({ timeout: 10_000 });
  await page.waitForTimeout(800);
  await workerTile.locator('.xterm-screen').click();
  await page.waitForTimeout(1500);
  const stillOpen = !!(await questionItem());
  await page.keyboard.type('echo yes-make-it-configurable', { delay: 10 });
  await page.keyboard.press('Enter');
  const cleared2 = await waitFor('item cleared by typing', async () => !(await questionItem()), 10_000).then(() => true, () => false);
  const echoed = await page.waitForFunction(() => [...document.querySelectorAll('.board .tile')].some((t) => t.querySelector('.pane-role-worker') && t.querySelector('.xterm-rows')?.textContent.includes('yes-make-it-configurable')), null, { timeout: 8000, polling: 250 }).then(() => true, () => false);
  const stripAfterTyping = await page.locator('.attnq .attn').count();
  await shot(page, '07-terminals-after-typed-reply');
  await goHome(page);
  await page.waitForTimeout(800);
  const homeAfterTyping = await page.locator(homeCard).count();
  record('2-focus-alone-keeps-question', q2.ok && stillOpen, 'clicking into the worker terminal (focus reports only) left the question open');
  record('2-reply-by-typing-clears', cleared2 && echoed && stripAfterTyping === 0 && homeAfterTyping === 0, `typed "echo yes-make-it-configurable" in the worker tile: attention cleared ${cleared2}; worker answered in its tile ${echoed}; strip entries ${stripAfterTyping}; Home cards ${homeAfterTyping}`);
  await shot(page, '08-home-after-typed-reply');
  await tab(page, 'Plan');
  await page.waitForTimeout(600);
  const afterQuestions = await sweep(page, ORCH, { 'scrollback-line': LINES });
  record('2-orchestrator-scrollback-kept', intact(afterQuestions, 'scrollback-line', LINES) && afterQuestions.corrupt.length === 0, `after the question round trips through Home, Plan and Terminals: ${describe(afterQuestions, 'scrollback-line')}, ${afterQuestions?.corrupt.length} corrupt rows`);

  // ------------------------------------------------------------ 3. two windows at different sizes
  await tab(page, 'Plan');
  await page.waitForTimeout(600);
  pageB = await context.newPage();
  await pageB.setViewportSize({ width: 900, height: 640 });
  const sentB = watchCommands(pageB, 'B');
  await pageB.goto(base);
  await pageB.waitForSelector('[role=tab]');
  log('window B open at 900x640');
  await tab(pageB, 'Plan');
  await pageB.waitForFunction((n) => document.querySelector('.orch-agent-terminal .xterm-rows')?.textContent.includes(`scrollback-line-${n}`) || document.querySelector('.orch-agent-terminal .xterm') !== null, LINES, { timeout: 20_000, polling: 250 });
  await pageB.evaluate(() => document.querySelector('.orch-agent-terminal .xterm')?.setAttribute('data-verify-marker', 'o'));
  await pageB.waitForTimeout(1500);
  // New output typed in A lands intact in both windows.
  await page.locator('.orch-agent-terminal .xterm-screen').click();
  await page.keyboard.type(`seq ${BOTH} both-windows`, { delay: 5 });
  await page.keyboard.press('Enter');
  for (const p of [page, pageB]) await p.waitForFunction((n) => document.querySelector('.orch-agent-terminal .xterm-rows')?.textContent.includes(`both-windows-${n}`), BOTH, { timeout: 20_000, polling: 250 });
  await page.waitForTimeout(800);
  const expect = { 'scrollback-line': LINES, 'both-windows': BOTH };
  log('both windows show the new output; sweeping');
  const inA = await sweep(page, ORCH, expect);
  const inB = await sweep(pageB, ORCH, expect);
  await shot(page, '09-window-a-1440');
  await shot(pageB, '10-window-b-900');
  record('3-window-a-intact', intact(inA, 'scrollback-line', LINES) && intact(inA, 'both-windows', BOTH) && inA.corrupt.length === 0, `window A 1440x900: ${describe(inA, 'scrollback-line')}; ${describe(inA, 'both-windows')}; corrupt rows ${JSON.stringify(inA?.corrupt.slice(0, 4))}`);
  record('3-window-b-intact', intact(inB, 'both-windows', BOTH) && inB.corrupt.length === 0, `window B 900x640: ${describe(inB, 'scrollback-line')}; ${describe(inB, 'both-windows')}; corrupt rows ${JSON.stringify(inB?.corrupt.slice(0, 4))}`);
  // B claims the worker's PTY at its size; that must not resize the orchestrator A shows.
  log('window B types into the worker');
  const bOrchResizes = () => sentB.filter((c) => c.kind === 'session-resize' && c.agent_id === orchestrator).length;
  const bOrchBefore = bOrchResizes();
  await tab(pageB, 'Terminals');
  const bWorker = pageB.locator('.board .tile:has(.pane-role-worker)').first();
  await bWorker.waitFor({ timeout: 10_000 });
  await bWorker.locator('.xterm-screen').click();
  await pageB.keyboard.type('echo typed-in-window-b', { delay: 10 });
  await pageB.keyboard.press('Enter');
  await pageB.waitForTimeout(1200);
  const bWorkerResizes = sentB.filter((c) => c.kind === 'session-resize' && c.agent_id === worker).map((c) => `${c.cols}x${c.rows}`);
  await tab(page, 'Terminals');
  const aSeesB = await page.waitForFunction(() => [...document.querySelectorAll('.board .tile')].some((t) => t.querySelector('.pane-role-worker') && t.querySelector('.xterm-rows')?.textContent.includes('typed-in-window-b')), null, { timeout: 8000, polling: 250 }).then(() => true, () => false);
  await shot(page, '11-window-a-terminals');
  await shot(pageB, '12-window-b-terminals');
  await tab(page, 'Plan');
  await page.waitForTimeout(800);
  const aAfterB = await sweep(page, ORCH, expect);
  record('3-claims-are-per-pane', bOrchResizes() === bOrchBefore && aSeesB && intact(aAfterB, 'scrollback-line', LINES) && intact(aAfterB, 'both-windows', BOTH) && aAfterB.corrupt.length === 0,
    `B's worker click sent ${bWorkerResizes.join(', ') || 'no resize'} for the worker and ${bOrchResizes() - bOrchBefore} for the orchestrator; A shows B's worker input ${aSeesB}; A's orchestrator still ${describe(aAfterB, 'scrollback-line')}, ${describe(aAfterB, 'both-windows')}, ${aAfterB?.corrupt.length} corrupt rows`);
  const bOrchTotal = sentB.filter((c) => c.kind === 'session-resize' && c.agent_id === orchestrator).map((c) => `${c.cols}x${c.rows}`);
  const bLeases = sentB.filter((c) => c.kind === 'lease-release').length + sentA.filter((c) => c.kind === 'lease-release').length;
  record('3-b-never-resized-orchestrator', bOrchTotal.length === 0 && bLeases === 0, `window B sent ${bOrchTotal.length} orchestrator session-resize (${bOrchTotal.join(', ') || 'none'}); lease-release sent by either window: ${bLeases}`);
  await shot(page, '13-window-a-plan-final');

  log('starting daemon B');
  // ------------------------------------------------------------ 4. a second daemon on the same repository
  const branchesA = git(REPO, 'for-each-ref', '--format=%(refname:short)', 'refs/heads/sambl/').split('\n').filter(Boolean);
  const branchA = branchesA.find((b) => b.endsWith(`/${RUN}/${workerAttempt.id}`));
  journalA = branchA?.split('/')[1];
  const treeA = journalA && path.join(WORKTREES, journalA, `${RUN}-${workerAttempt.id}`);
  startDaemon(PORT_B, DATA_B);
  await waitFor('daemon B', async () => (await snapOf(DAEMON_B)).cursor !== undefined);
  const RUN_B = sb(['plan', 'create', '--title', 'Second daemon', '--root', REPO], DAEMON_B).out.split(/\s+/)[0];
  cmd({ kind: 'run-set-settings', run_id: RUN_B, settings }, DAEMON_B);
  sb(['plan', 'add', '--run', RUN_B, '--kind', 'implementor', '--title', 'B: second daemon step', '--spec', 'Write second.txt'], DAEMON_B);
  const attemptB = await waitFor('daemon B worker', async () => (await snapOf(DAEMON_B)).attempts.find((a) => a.run_id === RUN_B && a.status === 'running' && a.agent_id), 30_000)
    .catch(async (error) => {
      const b = await snapOf(DAEMON_B);
      throw new Error(`${error.message}; daemon B attempts ${JSON.stringify(b.attempts?.map((a) => [a.id, a.status, a.exit_reason]))}, attention ${JSON.stringify(b.attention?.map((a) => a.label))}`);
    });
  const branchB = git(REPO, 'for-each-ref', '--format=%(refname:short)', 'refs/heads/sambl/').split('\n').find((b) => b.endsWith(`/${RUN_B}/${attemptB.id}`) && b !== branchA);
  const journalB = branchB?.split('/')[1];
  const treeB = journalB && path.join(WORKTREES, journalB, `${RUN_B}-${attemptB.id}`);
  // Attempt ids come from a daemon-wide counter; the run ids are what both daemons number alike.
  record('4-same-run-id-both-daemons', RUN_B === RUN, `daemon A ${RUN}/${workerAttempt.id}, daemon B ${RUN_B}/${attemptB.id}: without namespacing both would use sambl-worktrees/${RUN}-attempt-N and sambl/${RUN}/attempt-N`);
  record('4-namespaced-apart', !!(journalA && journalB && journalA !== journalB && existsSync(treeA) && existsSync(treeB)),
    `A: ${branchA} at ${treeA && path.relative(WORKTREES, treeA)} (exists ${treeA && existsSync(treeA)}); B: ${branchB} at ${treeB && path.relative(WORKTREES, treeB)} (exists ${treeB && existsSync(treeB)})`);
  // B finishes and merges first; A's worktree and branch stay; then A merges.
  const finish = async (daemon, runId, attempt, tree, file) => {
    writeFileSync(path.join(tree, file), `${file}\n`);
    git(tree, 'add', file);
    git(tree, ...GIT_ID, 'commit', '-q', '-m', file);
    const done = cmd({ kind: 'worker-done', run_id: runId, attempt_id: attempt.id, agent_id: attempt.agent_id, outcome: 'succeeded', summary: `${file} done` }, daemon);
    if (!done.ok) throw new Error(`worker-done ${file}: ${done.out}`);
    return waitFor(`${file} merged`, async () => (await snapOf(daemon)).stages.find((s) => s.id === attempt.stage_id)?.status === 'done', 30_000).then(() => true, () => false);
  };
  const doneB = await finish(DAEMON_B, RUN_B, attemptB, treeB, 'second.txt');
  await sleep(1500);
  const aKept = existsSync(treeA) && git(REPO, 'branch', '--list', branchA).length > 0;
  const doneA = await finish(DAEMON_A, RUN, workerAttempt, treeA, 'port.txt');
  await sleep(1500);
  // Each daemon merges into its own plan branch, namespaced by its journal (sambl/plan/<journal>/run-N);
  // the user's checkout (main) gets neither until a plan lands.
  const planBranchOf = async (daemon, runId) => (await snapOf(daemon)).runs.find((r) => r.id === runId)?.branches?.[0]?.plan_branch;
  const planA = await planBranchOf(DAEMON_A, RUN);
  const planB = await planBranchOf(DAEMON_B, RUN_B);
  const onBranch = (branch, file) => { try { return !!branch && (git(REPO, 'cat-file', '-e', `${branch}:${file}`), true); } catch { return false; } };
  const merged = [[planB, 'second.txt'], [planA, 'port.txt']].filter(([branch, file]) => onBranch(branch, file)).map(([branch, file]) => `${file} on ${branch}`);
  const crossed = onBranch(planA, 'second.txt') || onBranch(planB, 'port.txt');
  const onMain = ['second.txt', 'port.txt'].filter((f) => existsSync(path.join(REPO, f)));
  record('4-plan-branches-namespaced', planA === `sambl/plan/${journalA}/${RUN}` && planB === `sambl/plan/${journalB}/${RUN_B}`,
    `daemon A plans on ${planA}, daemon B on ${planB}: both number the plan ${RUN}, and neither refused the other's plan branch`);
  record('4-both-merge-without-collision', doneB && aKept && doneA && merged.length === 2 && !crossed && onMain.length === 0,
    `B merged ${doneB}; A's worktree and branch kept after B's merge ${aKept}; A merged ${doneA}; ${merged.join(', ')}; crossed ${crossed}; on main: ${onMain.join(', ') || 'none'} (${git(REPO, 'log', '--oneline', '-1')})`);
  const liveWorktreesAfter = foreignWorktrees();
  const lost = liveWorktreesBefore.filter((d) => !liveWorktreesAfter.includes(d));
  record('4-live-daemon-worktrees-untouched', lost.length === 0, `${liveWorktreesBefore.length} worktrees of other repositories (the :4499 daemon's among them) before, ${lost.length} gone after${lost.length ? `: ${lost.join(', ')}` : ''}`);
  const layouts = [...new Set(liveWorktreesBefore.map((d) => (d.includes(path.sep) ? 'namespaced <id>/run-N-attempt-M' : 'shared run-N-attempt-M')))];
  record('4-live-daemon-layout', null, `worktrees of other repositories use: ${layouts.join(' and ') || 'none'}`);
} catch (error) {
  record('script', false, `threw: ${error.stack ?? error.message}`);
  await shot(page, 'zz-failure').catch(() => {});
} finally {
  record('no-page-errors', errors.length === 0, errors.join(' | ') || 'none');
  writeFileSync(path.join(outDir, 'results.json'), JSON.stringify({ daemons: [DAEMON_A, DAEMON_B], run: RUN, results }, null, 2));
  await browser.close();
  server.close();
  if (!process.env.SAMBL_E2E_KEEP) { stopAll(); await sleep(1000); removeOurWorktrees(); }
}
const counted = results.filter((r) => r.pass !== null);
const failures = counted.filter((r) => !r.pass);
console.log(`\n${counted.length - failures.length}/${counted.length} passed`);
process.exit(failures.length ? 1 : 0);
