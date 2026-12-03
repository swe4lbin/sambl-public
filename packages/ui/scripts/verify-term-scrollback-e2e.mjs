// Live check that terminals keep their scrollback across views and that only the focused window
// resizes a PTY, against a real, isolated daemon with a fake agent.
// Serves dist/; run after `pnpm build`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-term-scrollback-e2e.mjs
// It copies the binaries into %TEMP%/sambl-term-e2e, makes a scratch Git repo and starts its own
// daemon on SAMBL_E2E_PORT (default 4624, never 4499). The fake agent (built with rustc) stands in
// for the orchestrator CLI: `seq <n> <prefix>` prints <prefix>-1..<prefix>-<n>.
// Checks:
//   - lines 1..120 of the orchestrator stay after 5 Plan <-> Terminals round trips, each view at a
//     different window size, in the same xterm element and without a daemon replay;
//   - a background window (document.hasFocus() false) showing the same orchestrator sends no
//     session-resize, and claims the size once it takes focus.
// Output: docs/verification/terminal-scrollback/*.png and results.json (VERIFY_OUT=<dir> writes elsewhere).
import { chromium } from 'playwright-core';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, openSync, rmSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch, freePort, uiQuery } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/terminal-scrollback');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4624);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const TEMP = process.env.TEMP ?? process.env.TMP;
const SCRATCH = path.join(TEMP, 'sambl-term-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const REPO = path.join(SCRATCH, 'repo');
const DATA = path.join(SCRATCH, 'data');
// The UI server's port is picked up front: the daemon must list its origin in SAMBL_ALLOWED_ORIGINS.
const UI_ORIGIN = `http://127.0.0.1:${await freePort()}`;
const LINES = 120;
// [Plan view size, Terminals size] per round trip.
const TRIPS = [
  [[1440, 900], [1100, 800]],
  [[1280, 720], [1600, 1000]],
  [[1000, 760], [1366, 768]],
  [[1920, 1080], [1200, 700]],
  [[1024, 768], [1440, 900]],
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
const daemonPids = () => psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${PORT}*' } | Select-Object ProcessId`).map((p) => p.ProcessId);
const fakeAgents = () => psJson(`Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -like '*sambl-term-e2e*fakebin*' } | Select-Object ProcessId`).map((p) => p.ProcessId);
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* already gone */ } };
const stopAll = () => { for (const pid of [...daemonPids(), ...fakeAgents()]) killTree(pid); };

const FAKE_AGENT = `use std::io::{BufRead, Write};
fn main() {
    let mut out = std::io::stdout();
    let _ = write!(out, "fake agent ready\\r\\n");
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
            let _ = write!(out, "{rest}\\r\\n");
        }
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
  // Never the live worktree root (lib/e2e-isolation.mjs).
  env.SAMBL_WORKTREE_ROOT = path.join(SCRATCH, 'worktrees');
  assertIsolatedDaemonEnv(env);
  env.SAMBL_ALLOWED_ORIGINS = UI_ORIGIN;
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
function sb(args) {
  try {
    const out = execFileSync(path.join(BIN, 'sambl.exe'), args, { env: { ...cleanEnv(), SAMBL_DAEMON_URL: DAEMON, SAMBL_DATA_DIR: DATA }, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
    return { ok: true, out: out.trim() };
  } catch (error) {
    return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() };
  }
}
const git = (cwd, ...args) => execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();

// ---------------------------------------------------------------- setup
log(`scratch ${SCRATCH}, daemon ${DAEMON}, binaries from ${BIN_SRC}`);
stopAll();
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, REPO]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'claude.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'claude.exe'), path.join(FAKEBIN, 'omp.exe'));
git(REPO, 'init', '-q', '-b', 'main');
git(REPO, '-c', 'user.name=term-e2e', '-c', 'user.email=term-e2e@example.invalid', 'commit', '-q', '--allow-empty', '-m', 'init');
startDaemon();
await waitFor('daemon', async () => (await snap()).cursor !== undefined);
const RUN = sb(['plan', 'create', '--title', 'Scrollback E2E', '--root', REPO]).out.split(/\s+/)[0];
log(`plan ${RUN}`);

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
      if (params.kind === 'session-resize' || params.kind === 'session-tail') sent.push({ ...params, at: Date.now() });
    } catch { /* not JSON */ }
  });
  return sent;
}
const tab = (page, name) => page.getByRole('tab', { name, exact: true }).first().click();
const shot = (page, name) => page.screenshot({ path: path.join(outDir, `${name}.png`) });
const marked = (page) => page.locator('.xterm[data-verify-marker="o"]');
/** Scroll the marked xterm from the top to the bottom: the line numbers it shows on the way. */
async function readScrollback(page) {
  const xterm = marked(page);
  if ((await xterm.count()) !== 1) return null;
  const nums = () => xterm.locator('.xterm-rows').evaluate((r) => [...r.textContent.matchAll(/scrollback-line-(\d+)/g)].map((m) => +m[1]));
  const box = await xterm.locator('.xterm-screen').boundingBox();
  if (!box) return null;
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  for (let i = 0; i < 40; i++) { await page.mouse.wheel(0, -500); await page.waitForTimeout(20); }
  await page.waitForTimeout(400);
  const seen = new Set(await nums());
  const top = seen.size ? Math.min(...seen) : null;
  const steps = [];
  for (let i = 0; i < 150; i++) {
    await page.mouse.wheel(0, 40);
    await page.waitForTimeout(60);
    const shown = await nums();
    for (const n of shown) seen.add(n);
    if (shown.length) steps.push(`${Math.min(...shown)}-${Math.max(...shown)}`);
    if (seen.has(LINES) && i > 5 && steps.at(-1) === steps.at(-4)) break;
  }
  if (process.env.VERIFY_DEBUG) console.log('sweep', [...new Set(steps)].join(' '));
  const bottom = seen.size ? Math.max(...seen) : null;
  const missing = Array.from({ length: LINES }, (_, i) => i + 1).filter((n) => !seen.has(n));
  return { top, bottom, missing: missing.length ? `${missing.length} missing (${missing.slice(0, 8).join(',')})` : 'none missing' };
}
const ownerOf = (page) => marked(page).evaluate((x) => (x.closest('.orch-agent-terminal') ? 'plan' : x.closest('.board .tile') ? 'tile' : 'other'));
const cols = (page) => page.evaluate(() => {
  const x = document.querySelector('.xterm[data-verify-marker="o"]');
  const row = x?.querySelector('.xterm-rows > div');
  return x ? { w: Math.round(x.getBoundingClientRect().width), rowsShown: x.querySelectorAll('.xterm-rows > div').length, rowText: row?.textContent?.length ?? 0 } : null;
});

const page = await context.newPage();
await page.setViewportSize({ width: 1440, height: 900 });
const sentA = watchCommands(page, 'A');
let pageB;
try {
  await page.goto(base);
  await page.waitForSelector('[role=tab]');
  await tab(page, 'Plan');
  const orchestrator = await waitFor('orchestrator agent', async () => (await snap()).agents.find((a) => a.run_id === RUN)?.id, 30_000);
  const helper = page.locator('.orch-agent-terminal .xterm-helper-textarea').first();
  await helper.waitFor({ state: 'attached', timeout: 20_000 });
  await page.waitForFunction(() => document.querySelector('.orch-agent-terminal .xterm-rows')?.textContent.includes('fake agent ready'), null, { timeout: 20_000 });
  await page.evaluate(() => document.querySelector('.orch-agent-terminal .xterm')?.setAttribute('data-verify-marker', 'o'));
  await helper.focus();
  await page.keyboard.type(`seq ${LINES} scrollback-line`, { delay: 5 });
  await page.keyboard.press('Enter');
  await page.waitForFunction((n) => document.querySelector('.orch-agent-terminal .xterm-rows')?.textContent.includes(`scrollback-line-${n}`), LINES, { timeout: 20_000 });
  await page.waitForTimeout(500);
  const before = await readScrollback(page);
  record('fill', before?.top === 1 && before?.bottom === LINES && before?.missing === 'none missing', `orchestrator ${orchestrator}: lines ${before?.top}..${before?.bottom} (${before?.missing}) before the round trips`);
  await shot(page, '01-plan-before');

  // ---------------------------------------------------------- 5 round trips
  const replaysOf = (sent) => sent.filter((c) => c.kind === 'session-tail' && c.agent_id === orchestrator && c.after === undefined).length;
  const replaysBefore = replaysOf(sentA);
  const resizesBefore = sentA.filter((c) => c.kind === 'session-resize').length;
  const trail = [];
  let sameElement = true;
  for (const [i, [planSize, termsSize]] of TRIPS.entries()) {
    await page.setViewportSize({ width: termsSize[0], height: termsSize[1] });
    await tab(page, 'Terminals');
    await page.waitForTimeout(600);
    const inTile = await ownerOf(page).catch(() => 'missing');
    const tileCols = await cols(page);
    await page.setViewportSize({ width: planSize[0], height: planSize[1] });
    await tab(page, 'Plan');
    await page.waitForTimeout(600);
    const inPlan = await ownerOf(page).catch(() => 'missing');
    const planCols = await cols(page);
    if (process.env.VERIFY_DEBUG) console.log(`trip ${i + 1}`, JSON.stringify(await readScrollback(page)), JSON.stringify(planCols));
    sameElement &&= inTile === 'tile' && inPlan === 'plan';
    trail.push(`#${i + 1} Terminals ${termsSize.join('x')} (${inTile}, ${tileCols?.w}px) -> Plan ${planSize.join('x')} (${inPlan}, ${planCols?.w}px)`);
  }
  await shot(page, '02-plan-after-5-trips');
  const after = await readScrollback(page);
  const replays = replaysOf(sentA) - replaysBefore;
  const resizes = sentA.filter((c) => c.kind === 'session-resize').slice(resizesBefore).map((c) => `${c.cols}x${c.rows}`);
  record('scrollback-after-5-round-trips', after?.top === 1 && after?.bottom === LINES && after?.missing === 'none missing',
    `lines ${after?.top}..${after?.bottom} (${after?.missing}) after: ${trail.join('; ')}`);
  record('same-xterm-element', sameElement && (await marked(page).count()) === 1, 'the marked .xterm moved between the Plan view and its Terminals tile every time');
  record('no-replay-on-owner-change', replays === 0, `${replays} full replays (session-tail without a cursor) during the round trips`);
  record('resizes-follow-real-size-changes', resizes.length > 0, `focused window sent ${resizes.length} session-resize: ${resizes.join(', ')}`);

  // ---------------------------------------------------------- background window
  const planSize = page.viewportSize();
  pageB = await context.newPage();
  await pageB.addInitScript(() => { Document.prototype.hasFocus = () => false; });
  await pageB.setViewportSize({ width: 820, height: 620 });
  const sentB = watchCommands(pageB, 'B');
  await pageB.goto(base);
  await pageB.waitForSelector('[role=tab]');
  await tab(pageB, 'Plan');
  await pageB.waitForFunction((n) => document.querySelector('.orch-agent-terminal .xterm-rows')?.textContent.includes(`scrollback-line-${n}`), LINES, { timeout: 20_000 });
  await tab(pageB, 'Terminals');
  await pageB.waitForTimeout(600);
  await pageB.setViewportSize({ width: 700, height: 560 });
  await pageB.waitForTimeout(600);
  await tab(pageB, 'Plan');
  await pageB.waitForTimeout(1000);
  await shot(pageB, '03-background-window');
  const bResizes = sentB.filter((c) => c.kind === 'session-resize');
  record('background-window-never-resizes', bResizes.length === 0, `background window at 820x620 then 700x560 across Plan/Terminals sent ${bResizes.length} session-resize`);
  const stillA = await readScrollback(page);
  record('focused-window-unaffected', stillA?.top === 1 && stillA?.bottom === LINES && stillA?.missing === 'none missing', `window A (${planSize.width}x${planSize.height}) still shows lines ${stillA?.top}..${stillA?.bottom} (${stillA?.missing})`);

  // Focusing window B alone does not take the PTY from A, which holds the claim.
  const resizesOf = (sent) => sent.filter((c) => c.kind === 'session-resize').map((c) => `${c.cols}x${c.rows}`);
  await pageB.evaluate(() => { Document.prototype.hasFocus = () => true; window.dispatchEvent(new Event('focus')); });
  await pageB.waitForTimeout(800);
  const bOnFocus = resizesOf(sentB);
  // Clicking the orchestrator's pane in B takes the claim and sends B's size.
  await pageB.click('.orch-agent-terminal .xterm-screen');
  await pageB.waitForTimeout(800);
  const bOnClick = resizesOf(sentB).slice(bOnFocus.length);
  await pageB.evaluate(() => { Document.prototype.hasFocus = () => false; });
  // Back in A: focusing the window sends nothing, clicking the pane takes the claim back.
  const aStart = resizesOf(sentA).length;
  await page.bringToFront();
  // Headless Chrome may still report B's click as the focus; a real click in A focuses A.
  const aHadFocus = await page.evaluate(() => document.hasFocus());
  if (!aHadFocus) log('window A reports no focus after B; emulating it');
  await page.evaluate(() => { if (!document.hasFocus()) Document.prototype.hasFocus = () => true; window.dispatchEvent(new Event('focus')); });
  await page.waitForTimeout(800);
  const aOnFocus = resizesOf(sentA).slice(aStart);
  await page.click('.orch-agent-terminal .xterm-screen');
  await page.waitForTimeout(800);
  const aOnClick = resizesOf(sentA).slice(aStart + aOnFocus.length);
  record('window-focus-alone-keeps-claim', bOnFocus.length === 0 && aOnFocus.length === 0, `B on window focus sent ${bOnFocus.join(', ') || 'nothing'}; A on window focus sent ${aOnFocus.join(', ') || 'nothing'}`);
  record('pane-click-claims-size', bOnClick.length === 1 && aOnClick.length === 1 && bOnClick[0] !== aOnClick[0], `B on pane click sent ${bOnClick.join(', ') || 'nothing'}; A on pane click sent ${aOnClick.join(', ') || 'nothing'}`);
  // ConPTY repaints every window that shows the session, so a real handoff to a
  // shorter window can overwrite rows on A's screen. Reported, not required.
  const finalA = await readScrollback(page);
  record('scrollback-after-window-handoff', null, `window A lines ${finalA?.top}..${finalA?.bottom} (${finalA?.missing}) after B held the PTY at ${bOnClick.join(', ') || 'its size'}`);
  await shot(page, '04-plan-final');
} catch (error) {
  record('script', false, `threw: ${error.stack ?? error.message}`);
  await shot(page, 'zz-failure').catch(() => {});
} finally {
  record('no-page-errors', errors.length === 0, errors.join(' | ') || 'none');
  writeFileSync(path.join(outDir, 'results.json'), JSON.stringify({ daemon: DAEMON, run: RUN, results }, null, 2));
  await browser.close();
  server.close();
  if (!process.env.SAMBL_E2E_KEEP) stopAll();
}
const counted = results.filter((r) => r.pass !== null);
const failures = counted.filter((r) => !r.pass);
console.log(`\n${counted.length - failures.length}/${counted.length} passed`);
process.exit(failures.length ? 1 : 0);
