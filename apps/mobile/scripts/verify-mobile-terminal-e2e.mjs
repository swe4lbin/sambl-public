// Live terminal e2e for the iPhone app's web build (app-design, "Terminal"; ADR-010 section 6): an
// isolated sambld (never :4499) in test mode with the test-fakes fake agent as the plan's
// orchestrator (built here with rustc; the marker sambl-fake-keys.txt in its folder makes it name the
// keys it gets and print `burst <n>` lines fast), the Expo web export, and Playwright in an
// iPhone-sized viewport. The terminal page runs in an iframe there: the same page as the WebView.
//
//   pnpm --dir apps/mobile web:export        (writes apps/mobile/dist-web)
//   SAMBL_E2E_BIN=<dir with sambld.exe> node apps/mobile/scripts/verify-mobile-terminal-e2e.mjs
//
// SAMBL_E2E_BIN defaults to <repo>/target/debug. Shots (50- to 56-) go to MOBILE_SHOTS_OUT, else
// VERIFY_OUT (a sambl check removes it afterwards), else docs/mobile/shots. Scratch goes in a marked
// e2e folder under %TEMP% (never SAMBL_SCRATCH_DIR, inside the live worktree root); removed after a
// passing run. Frame times of the burst go to the console and to <scratch>/results.json.
// Scenarios:
//   t0  from an agent row on the Agents tab and from the plan screen's Agents fold (the Plans
//       stage's links)
//   t1  from the chat thread's Terminal link: the pane at the PTY's own size (cols×rows in the
//       header), the fake's output from the tail, read only without "Allow terminal input"
//   t2  terminal input allowed on the computer: the input bar types a line, the fake prints it
//   t2b Copy puts the lines in view on the clipboard ("Copied the n lines in view")
//   t3  the key row: arrows, Esc, Tab reach the fake as keys; Ctrl+C asks first, then goes; y, n
//       and Enter submit "yn"
//   t4  a burst of 5000 coloured lines: Follow keeps the newest line in view, frame times measured
//   t5  scrolled up: Follow turns off, new output leaves the view where it is, "↓ end" returns
//   t6  the phone loses its network while the agent writes: back online the terminal gets what it
//       missed from its cursor, without a redraw (no new tail, no reset)
//   t7  the app in the background (the engine paused) while the agent writes: same on resume
//   t8  pinch zoom (two-finger touch events in the page) scales the pane up from fit-to-width
//   t9  the phone never resized the PTY: its size is unchanged and no session-resize went out
import { execFileSync, spawn } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, openSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';

import { authHeaders, freePort } from '../../../packages/ui/scripts/lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from '../../../packages/ui/scripts/lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const app = path.resolve(here, '..');
const repoRoot = path.resolve(app, '../..');
const DIST = path.join(app, 'dist-web');
const outDir = path.resolve(process.env.MOBILE_SHOTS_OUT ?? process.env.VERIFY_OUT ?? path.join(repoRoot, 'docs/mobile/shots'));
const BIN = path.resolve(process.env.SAMBL_E2E_BIN ?? path.join(repoRoot, 'target/debug'));
const SCRATCH = mkdtempSync(path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-mobile-terminal-e2e-'));
const DATA = path.join(SCRATCH, 'data');
const WT_ROOT = path.join(SCRATCH, 'wt');
const REPO = path.join(SCRATCH, 'acme-web');
const UI_DIR = path.join(SCRATCH, 'no-ui');
const DAEMON_LOG = path.join(SCRATCH, 'daemon.log');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const FAKE_AGENT_SRC = path.join(repoRoot, 'packages/test-fakes/src/fake_agent.rs');
const PORT = await freePort();
const REMOTE_PORT = await freePort();
const STATIC_PORT = await freePort();
if ([PORT, REMOTE_PORT, STATIC_PORT].includes(4499)) throw new Error('refusing to use the live daemon port 4499');
const DAEMON = `http://127.0.0.1:${PORT}`;
const REMOTE = `http://127.0.0.1:${REMOTE_PORT}`;
const STATIC = `http://127.0.0.1:${STATIC_PORT}`;
const PUBLIC_URL = 'https://e2e-desk.tail0000.ts.net';
const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const BURST = 5000;
/** A frame over this at the 95th percentile is visible stutter on a phone (three missed frames). */
const P95_BUDGET_MS = 50;

for (const exe of ['sambld.exe']) {
  if (!existsSync(path.join(BIN, exe))) throw new Error(`no ${exe} in ${BIN}: cargo build -p sambl-daemon, or set SAMBL_E2E_BIN`);
}
if (!existsSync(path.join(DIST, 'index.html'))) throw new Error(`no web build at ${DIST}: run pnpm --dir apps/mobile web:export first`);
mkdirSync(outDir, { recursive: true });

const results = [];
const record = (id, pass, detail) => {
  results.push({ id, pass: !!pass, detail });
  console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (line) => console.log(`[${new Date().toISOString().slice(11, 19)}] ${line}`);
async function waitFor(label, fn, timeout = 20_000, every = 200) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try {
      last = await fn();
      if (last) return last;
    } catch (error) {
      last = error;
    }
    await sleep(every);
  }
  throw new Error(`timed out waiting for ${label}${last instanceof Error ? `: ${last.message}` : ''}`);
}
const ok = (promise) => promise.then(() => true, () => false);

// ---------------------------------------------------------------- the isolated daemon
const git = (dir, ...args) => execFileSync('git', ['-C', dir, ...args], { stdio: 'ignore' });
function initRepo(dir) {
  mkdirSync(dir, { recursive: true });
  git(dir, 'init', '-q', '-b', 'main');
  git(dir, 'config', 'user.name', 'mobile-e2e');
  git(dir, 'config', 'user.email', 'mobile-e2e@example.invalid');
  git(dir, 'config', 'core.autocrlf', 'false');
  writeFileSync(path.join(dir, 'README.md'), '# acme-web\n');
  // The fake names the keys it gets and knows `burst <n>` (committed, so any checkout of it has it).
  writeFileSync(path.join(dir, 'sambl-fake-keys.txt'), 'keys\n');
  git(dir, 'add', '.');
  git(dir, 'commit', '-q', '-m', 'init');
}
function buildFakeAgent() {
  mkdirSync(FAKEBIN, { recursive: true });
  const built = path.join(FAKEBIN, 'fake-agent.exe');
  execFileSync('rustc', ['--edition', '2021', '--crate-type', 'bin', '--crate-name', 'sambl_fake_agent', '-C', 'opt-level=1', '-C', 'debuginfo=0', '-o', built, FAKE_AGENT_SRC], { stdio: 'inherit' });
  for (const name of ['omp', 'claude', 'codex']) copyFileSync(built, path.join(FAKEBIN, `${name}.exe`));
}
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_') && !key.startsWith('CLAUDE_CODE') && key !== 'CLAUDECODE'));

let daemon = null;
function startDaemon() {
  const base = cleanEnv();
  const pathKey = Object.keys(base).find((k) => k.toLowerCase() === 'path') ?? 'PATH';
  const env = assertIsolatedDaemonEnv({
    ...base,
    [pathKey]: `${FAKEBIN};${base[pathKey] ?? ''}`,
    SAMBL_DATA_DIR: DATA,
    SAMBL_WORKTREE_ROOT: WT_ROOT,
    SAMBL_UI_DIR: UI_DIR,
    SAMBL_TEST_MODE: '1',
    SAMBL_TEST_FAKE_DIR: FAKEBIN,
    SAMBL_TEST_NAME: 'verify-mobile-terminal-e2e',
    CLAUDE_CONFIG_DIR: path.join(SCRATCH, 'claude-config'),
  });
  const out = openSync(DAEMON_LOG, 'a');
  daemon = spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { cwd: REPO, env, stdio: ['ignore', out, out], windowsHide: true });
}
function stopDaemon() {
  if (!daemon?.pid) return;
  try {
    execFileSync('taskkill', ['/PID', String(daemon.pid), '/T', '/F'], { stdio: 'ignore' });
  } catch {
    // already gone
  }
  daemon = null;
}
async function must(params) {
  const res = await fetch(`${DAEMON}/cmd`, { method: 'POST', headers: authHeaders(DATA, { 'content-type': 'application/json' }), body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json().catch(() => null);
  if (!res.ok || !body || body.error) throw new Error(`${params.kind}: ${res.status} ${JSON.stringify(body?.error ?? body)}`);
  return body.result;
}
const snap = async () => (await fetch(`${DAEMON}/snapshot?full=1`, { headers: authHeaders(DATA) })).json();
let traces = 0;
/** A line typed into the agent from the computer (as a message line would be). */
const typeFromDesk = (agentId, text) => must({ kind: 'session-send', agent_id: agentId, text, raw: false, trace_id: `e2e-${++traces}` });

// ---------------------------------------------------------------- the web build
const MIME = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml', '.png': 'image/png', '.ico': 'image/x-icon', '.json': 'application/json', '.ttf': 'font/ttf' };
const server = createServer(async (req, res) => {
  const p = decodeURIComponent(new URL(req.url, STATIC).pathname);
  const file = path.join(DIST, p);
  const inside = file.startsWith(DIST) && existsSync(file) && path.extname(file);
  try {
    const data = await readFile(inside ? file : path.join(DIST, 'index.html'));
    res.writeHead(200, { 'content-type': MIME[path.extname(inside ? file : 'x.html')] ?? 'application/octet-stream' });
    res.end(data);
  } catch {
    res.writeHead(404);
    res.end();
  }
});

// ---------------------------------------------------------------- run
let browser = null;
const pageErrors = [];
const commands = [];
try {
  log(`scratch ${SCRATCH}; daemon ${DAEMON}; remote ${REMOTE}; app ${STATIC}; shots ${outDir}; sambld from ${BIN}`);
  for (const dir of [DATA, WT_ROOT, UI_DIR]) mkdirSync(dir, { recursive: true });
  markE2eScratch(SCRATCH);
  initRepo(REPO);
  buildFakeAgent();
  startDaemon();
  await waitFor('daemon', async () => (await fetch(`${DAEMON}/health`)).ok && existsSync(path.join(DATA, 'daemon-token')), 30_000);
  await must({ kind: 'remote-set-settings', settings: { enabled: true, listen: `127.0.0.1:${REMOTE_PORT}`, public_url: PUBLIC_URL } });
  await waitFor('remote listener', async () => (await must({ kind: 'remote-status' })).listening, 15_000);
  await new Promise((r) => server.listen(STATIC_PORT, '127.0.0.1', r));

  // A plan whose orchestrator is the fake agent.
  await must({ kind: 'run-create', name: 'Retry policy', root: REPO });
  const runId = (await snap()).runs.find((r) => r.title === 'Retry policy')?.id;
  await must({ kind: 'run-start', run_id: runId, request: 'Mobile terminal e2e' });
  const orchestrator = await waitFor('the orchestrator', async () => ((await snap()).agents ?? []).findLast((a) => a.run_id === runId), 30_000);
  const paneOf = async () => ((await snap()).panes ?? []).find((p) => p.id === orchestrator.pane_id);
  const paneBefore = await paneOf();
  const sizeBefore = paneBefore?.restart ? `${paneBefore.restart.cols}×${paneBefore.restart.rows}` : 'unknown';
  log(`orchestrator ${orchestrator.id} in ${orchestrator.pane_id} (${sizeBefore}, cwd ${paneBefore?.restart?.cwd})`);

  browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
  const context = await browser.newContext({ viewport: { width: 393, height: 852 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, colorScheme: 'dark' });
  const page = await context.newPage();
  page.on('pageerror', (error) => pageErrors.push(error.message));
  page.on('console', (msg) => {
    if (msg.type() === 'error' && !/Failed to load resource|ERR_|net::|401/.test(msg.text())) pageErrors.push(`console: ${msg.text()}`);
  });
  page.on('request', (req) => {
    const url = new URL(req.url());
    if (url.port === String(REMOTE_PORT) && url.pathname === '/cmd') {
      try {
        commands.push(JSON.parse(req.postData() ?? '{}').params ?? {});
      } catch {
        // not JSON
      }
    }
  });
  const shot = (name) => page.screenshot({ path: path.join(outDir, `${name}.png`) });
  const byTest = (id) => page.getByTestId(id).filter({ visible: true }).first();
  const shown = (id, timeout = 20_000) => ok(byTest(id).waitFor({ state: 'visible', timeout }));
  // The terminal page inside the iframe (window.__samblTerm, page-runtime.ts).
  const term = async () => {
    const handle = await page.locator('iframe[title="Terminal"]').filter({ visible: true }).first().elementHandle();
    const frame = await handle?.contentFrame();
    if (!frame) throw new Error('no terminal frame');
    return frame;
  };
  const termEval = async (fn, arg) => (await term()).evaluate(fn, arg);
  const lines = (n = 80) => termEval((k) => window.__samblTerm?.lines(k) ?? [], n);
  const screenHas = (text, timeout = 20_000) => ok(waitFor(`"${text}" on the terminal`, async () => (await lines(200)).some((l) => l.includes(text)), timeout));
  const appFeed = () => page.evaluate(() => ({ ...window.__samblTerminal?.feed.stats, cursor: window.__samblTerminal?.feed.cursor }));
  const pageStats = () => termEval(() => window.__samblTerm.stats());
  const engine = (body) => page.evaluate((b) => new Function('sync', b)(window.__samblSync.all()[0]), body);

  // Pair (terminal input off, as a new device starts).
  await page.goto(`${STATIC}/`);
  await shown('screen-pair');
  const pairing = await must({ kind: 'remote-pair-start' });
  await byTest('pair-link').fill(pairing.url);
  await byTest('pair-address').fill(REMOTE);
  await byTest('pair-device-name').fill('E2E phone');
  await byTest('pair-submit').click();
  await shown('tab-chat');
  const device = (await must({ kind: 'remote-status' })).devices.find((d) => d.name === 'E2E phone');

  // t0: from an agent row (the Agents tab) and from the plan screen's Agents fold.
  await byTest('tab-agents').click();
  const fromAgents = (await shown(`agent-terminal-${orchestrator.id}`, 20_000)) && (await byTest(`agent-terminal-${orchestrator.id}`).click().then(() => shown('screen-terminal')));
  const agentsTail = fromAgents && (await screenHas('sambl fake '));
  await page.goBack();
  await byTest('tab-plans').click();
  await byTest(`plan-row-${runId}`).click().catch(() => {});
  const planShown = await shown('screen-plan', 10_000);
  await byTest('plan-agents-toggle').click().catch(() => {});
  const fromPlan = (await shown(`agent-terminal-${orchestrator.id}`, 10_000)) && (await byTest(`agent-terminal-${orchestrator.id}`).click().then(() => shown('screen-terminal')));
  await page.goBack();
  await page.goBack();
  record('t0-open-from-agent-and-plan', fromAgents && agentsTail && planShown && fromPlan,
    `Agents tab row → terminal ${fromAgents} (tail shown ${agentsTail}); plan screen ${planShown}, its Agents fold → terminal ${fromPlan}`);

  // t1: from the chat thread's Terminal link; read only.
  await byTest('tab-chat').click();
  await byTest(`conversation-row-${runId}`).click();
  await shown('screen-chat-thread');
  const link = await shown('chat-open-terminal', 20_000);
  await byTest('chat-open-terminal').click();
  const opened = await shown('screen-terminal');
  const fromTail = await screenHas('sambl fake ');
  // The daemon launches the orchestrator as omp or claude: the fake answers under that name.
  const FAKE = `fake ${((await lines(200)).join(' ').match(/sambl fake (\w+):/) ?? [])[1] ?? 'omp'}`;
  const subtitle = (await byTest('terminal-subtitle').textContent().catch(() => '')) ?? '';
  const readOnly = await shown('terminal-readonly', 5_000);
  await shot('50-terminal-readonly');
  record('t1-open-from-chat-read-only', link && opened && fromTail && subtitle.includes(sizeBefore) && readOnly,
    `chat link ${link}; screen ${opened}; tail shows the fake ${fromTail}; header "${subtitle}" (PTY ${sizeBefore}); read only ${readOnly}`);

  // t2: allow terminal input; the screen asks whoami again when it opens.
  await must({ kind: 'remote-device-set', device_id: device.id, allow_terminal_input: true });
  await page.goBack();
  await shown('screen-chat-thread');
  await byTest('chat-open-terminal').click();
  const inputShown = await shown('terminal-input', 15_000);
  await byTest('terminal-input').fill('hello from the phone');
  await byTest('terminal-input').press('Enter');
  const typed = await screenHas(`${FAKE} got: hello from the phone`, 30_000);
  const cleared = (await byTest('terminal-input').inputValue().catch(() => 'x')) === '';
  await shot('51-terminal-typed');
  record('t2-input-bar', inputShown && typed && cleared, `input bar ${inputShown}; line typed into the fake ${typed}; bar cleared ${cleared}`);

  // t2b: Copy takes the lines in view (no selection) to the clipboard.
  await context.grantPermissions(['clipboard-read', 'clipboard-write'], { origin: STATIC });
  await byTest('terminal-copy').click();
  const copiedNote = await shown('terminal-copied', 5_000) ? ((await byTest('terminal-copied').textContent().catch(() => '')) ?? '').trim() : '';
  const clip = await page.evaluate(() => navigator.clipboard.readText()).catch(() => '');
  record('t2b-copy', /^Copied the \d+ lines in view$/.test(copiedNote) && clip.includes('got: hello from the phone'), `note "${copiedNote}"; clipboard holds the typed line ${clip.includes('got: hello from the phone')} (${clip.length} chars)`);

  // t3: the key row.
  const named = {};
  for (const id of ['up', 'down', 'left', 'right', 'esc', 'tab']) {
    await byTest(`terminal-key-${id}`).click();
    named[id] = await screenHas(`${FAKE} key: ${id}`, 10_000);
  }
  await byTest('terminal-key-ctrl-c').click();
  const asked = await shown('terminal-interrupt-confirm', 5_000);
  await shot('52-terminal-interrupt-confirm');
  await byTest('terminal-interrupt-yes').click();
  named['ctrl-c'] = await screenHas(`${FAKE} key: ctrl-c`, 10_000);
  await byTest('terminal-key-ctrl-c').click();
  const noSecondAsk = !(await shown('terminal-interrupt-confirm', 1_000));
  for (const id of ['y', 'n', 'enter']) await byTest(`terminal-key-${id}`).click();
  const yn = await screenHas(`${FAKE} got: yn`, 10_000);
  await shot('53-terminal-keys');
  record('t3-key-row', Object.values(named).every(Boolean) && asked && noSecondAsk && yn,
    `keys named by the fake ${JSON.stringify(named)}; Ctrl+C asked first ${asked}, not again within the minute ${noSecondAsk}; y n Enter submitted "yn" ${yn}`);

  // t4: a burst; Follow keeps the newest line in view; frame times.
  await termEval(() => window.__samblTerm.clearStats());
  const burstStart = Date.now();
  await byTest('terminal-input').fill(`burst ${BURST}`);
  await byTest('terminal-send').click();
  const burstDone = await screenHas(`burst done ${BURST}`, 90_000);
  const burstMs = Date.now() - burstStart;
  await sleep(500);
  const frames = await pageStats();
  const view = await termEval(() => window.__samblTerm.view());
  const following = (await byTest('terminal-follow').getAttribute('aria-checked')) === 'true';
  await shot('54-terminal-burst');
  const smooth = frames.frames > 10 && frames.p95 <= P95_BUDGET_MS;
  record('t4-burst-follow-frames', burstDone && view.viewportY === view.baseY && following && smooth,
    `${BURST} lines in ${burstMs} ms; at the bottom ${view.viewportY === view.baseY} (viewport ${view.viewportY}/${view.baseY}); Follow on ${following}; frames ${frames.frames}, p50 ${frames.p50} ms, p95 ${frames.p95} ms (budget ${P95_BUDGET_MS}), max ${frames.max} ms, over 50 ms ${frames.long}; ${frames.writes} writes, ${frames.bytes} bytes`);

  // t5: scroll up: Follow off, new output leaves the view; "↓ end" returns.
  const box = await page.locator('iframe[title="Terminal"]').filter({ visible: true }).first().boundingBox();
  await page.mouse.move(box.x + box.width / 2, box.y + Math.min(box.height / 2, 150));
  for (let i = 0; i < 6; i += 1) {
    await page.mouse.wheel(0, -600);
    await sleep(60);
  }
  const followOff = await ok(waitFor('Follow off', async () => (await byTest('terminal-follow').getAttribute('aria-checked')) === 'false', 5_000));
  const jumpShown = await shown('terminal-jump-bottom', 5_000);
  const scrolled = await termEval(() => window.__samblTerm.view());
  await typeFromDesk(orchestrator.id, 'burst 50');
  await screenHas('burst done 50', 20_000);
  const stayed = await termEval(() => window.__samblTerm.view());
  await shot('55-terminal-scrolled');
  await byTest('terminal-jump-bottom').click();
  const back = await ok(waitFor('back at the bottom', async () => {
    const v = await termEval(() => window.__samblTerm.view());
    return v.viewportY === v.baseY;
  }, 5_000));
  const followOn = (await byTest('terminal-follow').getAttribute('aria-checked')) === 'true';
  record('t5-scroll-follow-jump', followOff && jumpShown && scrolled.viewportY < scrolled.baseY && stayed.viewportY === scrolled.viewportY && back && followOn,
    `Follow off after scrolling up ${followOff}; "↓ end" shown ${jumpShown}; view at ${scrolled.viewportY}/${scrolled.baseY}, after new output ${stayed.viewportY}/${stayed.baseY}; back at the bottom ${back}, Follow on ${followOn}`);

  // t6: the network drops while the agent writes; back online it resumes from the cursor.
  const before6 = { feed: await appFeed(), page: await pageStats() };
  await context.setOffline(true);
  await shown('banner-offline', 10_000);
  await typeFromDesk(orchestrator.id, 'written while the phone was offline');
  await sleep(2_000);
  await context.setOffline(false);
  const missed = await screenHas(`${FAKE} got: written while the phone was offline`, 30_000);
  const after6 = { feed: await appFeed(), page: await pageStats() };
  const noRedraw6 = after6.feed.tails === before6.feed.tails && after6.feed.resets === before6.feed.resets && after6.page.resets === before6.page.resets;
  record('t6-resume-after-drop', missed && noRedraw6,
    `missed line shown ${missed}; tails ${before6.feed.tails}→${after6.feed.tails}, feed resets ${before6.feed.resets}→${after6.feed.resets}, page resets ${before6.page.resets}→${after6.page.resets}; cursor ${before6.feed.cursor}→${after6.feed.cursor}`);

  // t7: the background (the engine pauses its stream, as on AppState background).
  await engine('sync.pause()');
  await typeFromDesk(orchestrator.id, 'written while the app slept');
  await sleep(1_500);
  const hiddenMeanwhile = !(await screenHas('written while the app slept', 500));
  await engine('sync.resume()');
  const resumed = await screenHas(`${FAKE} got: written while the app slept`, 30_000);
  const after7 = { feed: await appFeed(), page: await pageStats() };
  const noRedraw7 = after7.feed.tails === after6.feed.tails && after7.feed.resets === after6.feed.resets && after7.page.resets === after6.page.resets;
  record('t7-resume-after-background', hiddenMeanwhile && resumed && noRedraw7,
    `nothing while paused ${hiddenMeanwhile}; shown on resume ${resumed}; tails ${after7.feed.tails}, feed resets ${after7.feed.resets}, page resets ${after7.page.resets}`);

  // t8: pinch zoom with two fingers in the page.
  const widthOf = () => termEval(() => document.getElementById('sizer').getBoundingClientRect().width);
  const fitWidth = await widthOf();
  await termEval(() => {
    const view = document.getElementById('view');
    const touch = (id, x) => new Touch({ identifier: id, target: view, clientX: x, clientY: 200 });
    const fire = (type, touches) => view.dispatchEvent(new TouchEvent(type, { touches, targetTouches: touches, changedTouches: touches, bubbles: true, cancelable: true }));
    fire('touchstart', [touch(1, 150), touch(2, 200)]);
    fire('touchmove', [touch(1, 120), touch(2, 230)]);
    fire('touchmove', [touch(1, 100), touch(2, 250)]);
    fire('touchend', []);
  });
  const zoom = await termEval(() => window.__samblTerm.zoom());
  const zoomedWidth = await widthOf();
  await shot('56-terminal-zoomed');
  await termEval(() => document.getElementById('view').dispatchEvent(new MouseEvent('dblclick', { bubbles: true })));
  const refit = await widthOf();
  record('t8-pinch-zoom', zoom > 2.5 && zoomedWidth > fitWidth * 2.5 && Math.abs(refit - fitWidth) < 2,
    `fit width ${Math.round(fitWidth)} px (393 px screen); pinch zoom ${zoom.toFixed(2)}, width ${Math.round(zoomedWidth)} px; double tap back to ${Math.round(refit)} px`);

  // t9: the phone never resized the PTY.
  const paneAfter = await paneOf();
  const sizeAfter = paneAfter?.restart ? `${paneAfter.restart.cols}×${paneAfter.restart.rows}` : 'unknown';
  const resizes = commands.filter((c) => c.kind === 'session-resize').length;
  record('t9-pty-never-resized', sizeAfter === sizeBefore && resizes === 0, `PTY ${sizeBefore} → ${sizeAfter}; session-resize commands from the phone: ${resizes}; ${commands.length} commands in all`);

  record('no-page-errors', pageErrors.length === 0, pageErrors.length ? pageErrors.slice(0, 5).join(' | ') : 'none');
} catch (error) {
  record('run', false, error instanceof Error ? error.stack ?? error.message : String(error));
} finally {
  await browser?.close().catch(() => {});
  server.close();
  stopDaemon();
}

const failed = results.filter((r) => !r.pass);
writeFileSync(path.join(SCRATCH, 'results.json'), JSON.stringify(results, null, 2));
console.log(`\n${results.length - failed.length}/${results.length} passed; shots in ${outDir}; daemon log ${DAEMON_LOG}`);
if (failed.length) {
  const tail = existsSync(DAEMON_LOG) ? readFileSync(DAEMON_LOG, 'utf8').split('\n').slice(-30).join('\n') : '';
  console.log(`daemon log tail:\n${tail}`);
}
if (!failed.length) {
  try {
    rmSync(SCRATCH, { recursive: true, force: true, maxRetries: 5, retryDelay: 500 });
  } catch (error) {
    console.log(`scratch ${SCRATCH} left for the daemon's sweep: ${error instanceof Error ? error.message : error}`);
  }
}
process.exit(failed.length ? 1 : 0);
