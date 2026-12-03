// Pairing e2e for the iPhone app's web build (ADR-010 section 2): an isolated sambld (never :4499,
// no agents) with remote access on a free loopback port and a placeholder public URL, the Expo web
// export served from another free loopback port, and Playwright in an iPhone-sized viewport.
//
//   pnpm --dir apps/mobile web:export        (writes apps/mobile/dist-web)
//   SAMBL_E2E_BIN=<dir with sambld.exe> node apps/mobile/scripts/verify-mobile-web-e2e.mjs
//
// SAMBL_E2E_BIN defaults to <repo>/target/debug. Shots go to MOBILE_SHOTS_OUT, else VERIFY_OUT (a
// sambl check sets it to a folder it removes afterwards), else docs/mobile/shots.
// Scratch (data dir, worktree root, repo, daemon log) goes in a marked e2e folder under %TEMP%, never
// SAMBL_SCRATCH_DIR: that sits inside the live worktree root, which a test daemon must stay out of
// (assertIsolatedDaemonEnv). It is removed after a passing run and kept, path printed, after a failing one.
// Scenarios:
//   p1  no home: the app opens on pairing
//   p2  pairing link pasted, address set to the remote listener: paired, Inbox empty, whoami and
//       snapshot sent the device token as a Bearer header
//   p3  the four tabs show their empty states; the home pill names the home
//   p4  a second home (the same listener under localhost) pairs from the Homes sheet; switch,
//       rename and unpair it there
//   s1  a brief to the user (in a plan the script creates; test mode, no agents) shows in the
//       Inbox from the slim stream, without a reload
//   b1  that brief arrived while the app is open: the in-app banner shows its title over the
//       Inbox and a tap opens the brief (66-brief-banner.png); later arrivals' banners are closed
//   s2  a message sent through the outbox while live is journaled once
//   s3  the phone goes offline (Playwright setOffline): offline line, the message waits in the
//       outbox; back online the stream resumes, the outbox goes, a brief made meanwhile shows
//   s4  the daemon is killed and restarted: reconnecting line, the message waits, the app goes live
//       again by itself; every message sent so far is journaled exactly once; no reload
//   s5  cold start from the cache with the daemon down: the cached briefs show at once
//       (15-cold-start-cache.png), then the quiet reconnecting line; live again after a restart
//   c1  Chat with a fake agent: the plan's orchestrator (the test-fakes fake agent, built here with
//       rustc) starts; the Chat tab lists the plan; the filter button opens its sheet, picking the plan
//       keeps its row and picking All brings every row back; in its thread the user sends a line from the
//       composer, sees it delivered (✓✓, typed into the fake's input box), and the agent's reply (a
//       Stop-hook turn end) shows without a reload; a second reply while on the list shows as unread
//       (the row's count and the Chat tab's badge) and opening the thread clears it; the brief's
//       Chat link and the thread's Plan link jump
//       (16-chat-list.png, 17-chat-thread.png, 18-chat-plan.png)
//   c2  long-press on the agent's reply: the line menu offers Copy, Reply and Open in terminal; Reply
//       quotes the line in the composer; Open in terminal opens the orchestrator's pane
//       (19-chat-line-menu.png)
//   l1  Plans with a fake plan: an accepted step starts a fake worker, whose check fails on purpose
//       (cmd.exe echo and exit 1); two steps are proposed. The Plans tab lists the plan with its
//       needs-you count and "Now" line; the plan screen shows the steps, accepts one proposed step
//       and rejects the other (journaled once each, shown without a reload); the failed check shows
//       its failing lines; the step links its terminal; Agents lists the orchestrator and the worker
//       with terminal links, and its Checks segment the failed check
//       (32-plans-list.png, 33-plan.png, 34-plan-accepted.png, 35-step.png, 36-check-failed.png,
//       37-agents.png, 38-checks.png)
//   a1  find agents fast: the Agents search finds the worker by its step's title and both agents by
//       the plan's title, says when nothing matches; Recent terminals offers the orchestrator's pane
//       (opened in c2) in one tap; a sleeping worker's row says a chat message wakes it too
//       (60-agents-search.png, 61-agent-asleep.png)
//   n1  New plan from the phone (terminal input allowed): the sheet picks the newest workspace;
//       Create and start makes the plan and starts it with the request, the app opens the plan
//       with its orchestrator's chat on top, the fake orchestrator's reply shows; the plan screen
//       links its terminal. Create only keeps the request as the notes, the plan screen offers
//       Start, and Start launches its orchestrator
//       (62-new-plan.png, 63-new-plan-chat.png, 64-new-plan-screen.png, 65-plan-start.png)
//   o1  Settings, Notifications explains the free path and links to the home's web app
//       (67-settings-notifications.png); the web app's Open in the app link
//       (/brief/<id>?origin=<address>&web_device=<its device>) opens the brief on that home, links
//       that device, and the app's push-presence then names it; Settings says linked
//       (68-settings-linked.png)
//   p5  revoking the device on the computer sends the app back to "Pair again" for that home
//   p6  the design system screen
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
const SCRATCH = mkdtempSync(path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-mobile-e2e-'));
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
const REMOTE_LOCALHOST = `http://localhost:${REMOTE_PORT}`;
const STATIC = `http://127.0.0.1:${STATIC_PORT}`;
const PUBLIC_URL = 'https://e2e-desk.tail0000.ts.net';
const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';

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
async function waitFor(label, fn, timeout = 20_000, every = 250) {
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

// ---------------------------------------------------------------- the isolated daemon
const git = (dir, ...args) => execFileSync('git', ['-C', dir, ...args], { stdio: 'ignore' });
function initRepo(dir) {
  mkdirSync(dir, { recursive: true });
  git(dir, 'init', '-q', '-b', 'main');
  git(dir, 'config', 'user.name', 'mobile-e2e');
  git(dir, 'config', 'user.email', 'mobile-e2e@example.invalid');
  git(dir, 'config', 'core.autocrlf', 'false');
  writeFileSync(path.join(dir, 'README.md'), '# acme-web\n');
  git(dir, 'add', '.');
  git(dir, 'commit', '-q', '-m', 'init');
}
/** The test-fakes fake agent as omp, claude and codex: it draws an input box and prints what is typed into it. */
function buildFakeAgent() {
  mkdirSync(FAKEBIN, { recursive: true });
  const built = path.join(FAKEBIN, 'fake-agent.exe');
  execFileSync('rustc', ['--edition', '2021', '--crate-type', 'bin', '--crate-name', 'sambl_fake_agent', '-C', 'opt-level=1', '-C', 'debuginfo=0', '-o', built, FAKE_AGENT_SRC], { stdio: 'inherit' });
  for (const name of ['omp', 'claude', 'codex']) copyFileSync(built, path.join(FAKEBIN, `${name}.exe`));
}
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_') && !key.startsWith('CLAUDE_CODE') && key !== 'CLAUDECODE'));

let daemon = null;
function startDaemon() {
  // Test mode: the plan the sync scenarios create gets no keep-awake Coordinator, and any agent
  // launch would resolve to a fake, never a real CLI.
  // Agent launches (the orchestrator of c1) resolve to the fake in FAKEBIN.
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
    SAMBL_TEST_NAME: 'verify-mobile-web-e2e',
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
/** Starts the daemon again on the same data dir and ports; remote access comes back from its settings. */
async function restartDaemon() {
  startDaemon();
  await waitFor('daemon back', async () => (await fetch(`${DAEMON}/health`)).ok, 30_000);
  await waitFor('remote listener back', async () => (await must({ kind: 'remote-status' })).listening, 15_000);
}

/** JSON-RPC to the loopback listener with the daemon's own token. */
async function must(params) {
  const res = await fetch(`${DAEMON}/cmd`, { method: 'POST', headers: authHeaders(DATA, { 'content-type': 'application/json' }), body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json().catch(() => null);
  if (!res.ok || !body || body.error) throw new Error(`${params.kind}: ${res.status} ${JSON.stringify(body?.error ?? body)}`);
  return body.result;
}
const devices = async () => (await must({ kind: 'remote-status' })).devices ?? [];
const snap = async () => (await fetch(`${DAEMON}/snapshot?full=1`, { headers: authHeaders(DATA) })).json();
/** The journaled messages with this body: exactly one means none lost, none doubled. */
const copies = async (body) => ((await snap()).messages ?? []).filter((m) => m.body === body).length;
/** The plan's orchestrator: its agent that works no stage. */
function orchestratorId(snapshot, runId) {
  const workers = new Set((snapshot.attempts ?? []).map((a) => a.agent_id).filter(Boolean));
  return (snapshot.agents ?? []).find((a) => a.run_id === runId && !workers.has(a.id) && !String(a.pane_id).startsWith('pane-attempt-'))?.id ?? null;
}
async function addBrief(runId, title) {
  const made = await must({ kind: 'brief-create', run_id: runId, from: 'orchestrator', to: 'user', urgency: 'blocking', title });
  return made.brief_id;
}

// ---------------------------------------------------------------- the web build
const MIME = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml', '.png': 'image/png', '.ico': 'image/x-icon', '.json': 'application/json', '.ttf': 'font/ttf' };
const server = createServer(async (req, res) => {
  const p = decodeURIComponent(new URL(req.url, STATIC).pathname);
  const file = path.join(DIST, p);
  const inside = file.startsWith(DIST) && existsSync(file) && path.extname(file);
  try {
    // Client-side routes (no extension) get index.html, as output: 'single' expects.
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
const deviceRequests = [];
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

  browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
  const context = await browser.newContext({ viewport: { width: 393, height: 852 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, colorScheme: 'dark' });
  const page = await context.newPage();
  page.on('pageerror', (error) => pageErrors.push(error.message));
  page.on('console', (msg) => {
    if (msg.type() === 'error' && !/Failed to load resource|ERR_|net::|401/.test(msg.text())) pageErrors.push(`console: ${msg.text()}`);
  });
  page.on('request', (req) => {
    const url = new URL(req.url());
    if (url.port === String(REMOTE_PORT)) deviceRequests.push({ method: req.method(), path: url.pathname, host: url.hostname, auth: req.headers().authorization ?? null, protocol: req.headers()['x-sambl-protocol'] ?? null, body: url.pathname === '/cmd' ? (req.postData() ?? null) : null });
  });
  const shot = (name) => page.screenshot({ path: path.join(outDir, `${name}.png`) });
  // Only what is on screen: screens under a modal or an earlier stack entry stay mounted, hidden.
  const byTest = (id) => page.getByTestId(id).filter({ visible: true }).first();
  const shown = (id, timeout = 20_000) => byTest(id).waitFor({ state: 'visible', timeout }).then(() => true, () => false);
  // A brief that arrives while the app is open brings the banner (b1); close it so it covers nothing.
  const closeBanner = async () => {
    if (await shown('brief-banner', 3_000)) await byTest('brief-banner-close').click();
  };

  // p1: a fresh install opens on pairing.
  await page.goto(`${STATIC}/`);
  const pairFirst = await shown('screen-pair');
  await shot('01-pair-empty');
  record('p1-opens-on-pairing', pairFirst, `pair screen shown: ${pairFirst}`);

  // p2: paste the link `sambl remote pair` prints; the address comes from it and is then pointed
  // at the test listener (the placeholder public URL is not reachable).
  const first = await must({ kind: 'remote-pair-start' });
  await byTest('pair-link').fill(first.url);
  const filledAddress = await byTest('pair-address').inputValue();
  await byTest('pair-address').fill(REMOTE);
  await byTest('pair-device-name').fill('E2E phone');
  await shot('02-pair-filled');
  await byTest('pair-submit').click();
  const inbox = await shown('empty-inbox');
  await shot('03-inbox-empty');
  const paired = (await devices()).find((d) => d.name === 'E2E phone');
  await waitFor('the stream', () => deviceRequests.some((r) => r.path === '/stream'), 10_000).catch(() => false);
  const authed = deviceRequests.filter((r) => r.path.startsWith('/app/') || r.path === '/stream' || (r.path === '/remote/whoami' && r.auth));
  const bearerOk = authed.length >= 5 && authed.every((r) => (r.auth ?? '').startsWith('Bearer sd_') && r.protocol === '2');
  const noSnapshot = !deviceRequests.some((r) => r.path === '/snapshot');
  record('p2-paired', inbox && !!paired && filledAddress === PUBLIC_URL && bearerOk && noSnapshot,
    `address from link ${filledAddress}; inbox empty state ${inbox}; device listed ${!!paired}; ${authed.length} token requests (/app/ reads, /stream, whoami) all Bearer with protocol 2: ${bearerOk}; no /snapshot: ${noSnapshot}`);

  // p3: the four tabs and the header.
  const pill = (await byTest('home-pill').textContent()) ?? '';
  const tabs = {};
  for (const [tab, empty, name] of [['tab-chat', 'empty-chat', '04-chat-empty'], ['tab-plans', 'empty-plans', '05-plans-empty'], ['tab-agents', 'empty-agents', '06-agents-empty']]) {
    await byTest(tab).click();
    tabs[tab] = await shown(empty);
    await shot(name);
  }
  await byTest('agents-checks').click();
  tabs.checks = await shown('empty-checks');
  await byTest('tab-inbox').click();
  tabs.inbox = await shown('empty-inbox');
  record('p3-empty-tabs', Object.values(tabs).every(Boolean) && pill.includes('127.0.0.1'), `tabs ${JSON.stringify(tabs)}; home pill "${pill}"`);

  // p4: a second home from the Homes sheet; switch, rename, unpair.
  await byTest('home-pill').click();
  await shown('screen-homes');
  await byTest('homes-pair-another').click();
  await shown('screen-pair');
  const second = await must({ kind: 'remote-pair-start' });
  await byTest('pair-link').fill(second.code);
  await byTest('pair-address').fill(REMOTE_LOCALHOST);
  await byTest('pair-device-name').fill('E2E phone 2');
  await byTest('pair-submit').click();
  const secondInbox = await shown('empty-inbox');
  const pill2 = (await byTest('home-pill').textContent()) ?? '';
  await byTest('home-pill').click();
  await shown('screen-homes');
  const rows = await page.locator('[data-testid^="home-row-"]').filter({ visible: true }).count();
  await shot('07-homes-two');
  await byTest('home-edit-Localhost').click();
  await shown('home-sheet');
  await byTest('home-name').fill('Mac mini');
  await shot('08-home-rename');
  await byTest('home-save').click();
  const renamed = await shown('home-row-Mac mini');
  await byTest('home-row-127.0.0.1').click();
  await shown('empty-inbox');
  const pill3 = (await byTest('home-pill').textContent()) ?? '';
  await byTest('home-pill').click();
  await shown('screen-homes');
  await byTest('home-edit-Mac mini').click();
  await byTest('home-unpair').click();
  await byTest('home-unpair-confirm').click();
  const gone = await byTest('home-row-Mac mini').waitFor({ state: 'detached', timeout: 10_000 }).then(() => true, () => false);
  const left = await page.locator('[data-testid^="home-row-"]').filter({ visible: true }).count();
  record('p4-homes', secondInbox && pill2.includes('Localhost') && rows === 2 && renamed && pill3.includes('127.0.0.1') && gone && left === 1,
    `second home paired ${secondInbox} (pill "${pill2}"); ${rows} rows; renamed ${renamed}; switched back (pill "${pill3}"); unpaired ${gone}, ${left} left`);
  await page.goBack();
  await shown('empty-inbox');

  // s1-s5: the sync engine against this daemon. A marker on window proves the page never reloads
  // until s5's cold start does it on purpose.
  await page.evaluate(() => {
    window.__e2eMarker = 'no reload';
  });
  const notReloaded = () => page.evaluate(() => window.__e2eMarker === 'no reload');
  const engine = (fn, arg) => page.evaluate(([body, a]) => new Function('sync', 'arg', body)(window.__samblSync.all()[0], a), [fn, arg]);
  const send = (runId, text) => engine("return sync.sendMessage({ runId: arg.runId, to: 'orchestrator', text: arg.text }).clientId", { runId, text });
  const outboxState = (clientId) => engine('return sync.getState().outbox.find((i) => i.clientId === arg)?.state ?? null', clientId);
  const status = () => engine('return sync.getState().status');
  const sentOk = (state) => state === 'sent' || state === 'delivered';

  // s1: a brief to the user shows up in the Inbox from the stream, without a reload.
  await must({ kind: 'run-create', name: 'Billing export', root: REPO });
  const runId = (await snap()).runs.find((r) => r.title === 'Billing export')?.id;
  const briefA = await addBrief(runId, 'Ship the export tonight?');
  const rowA = await shown(`brief-row-${briefA}`, 15_000);
  const resumed = deviceRequests.filter((r) => r.path === '/stream').length;

  // b1: it arrived while the app is open, so the in-app banner shows it; a tap opens the brief.
  const bannerShown = await shown('brief-banner', 10_000);
  const bannerLine = bannerShown ? ((await byTest('brief-banner').textContent()) ?? '') : '';
  await shot('66-brief-banner');
  if (bannerShown) await byTest('brief-banner').click();
  const bannerOpened = await shown(`screen-brief-${briefA}`, 10_000);
  if (bannerOpened) await page.goBack();
  const bannerBack = await shown(`brief-row-${briefA}`, 10_000);
  const bannerGone = (await page.getByTestId('brief-banner').filter({ visible: true }).count()) === 0;
  record('b1-brief-banner', bannerShown && bannerLine.includes('Ship the export tonight?') && bannerOpened && bannerBack && bannerGone,
    `banner shown ${bannerShown} ("${bannerLine}"); tap opened the brief ${bannerOpened}; back on the Inbox ${bannerBack}; banner gone ${bannerGone}`);
  await shot('12-inbox-live');
  record('s1-live-stream', !!runId && rowA && (await status()) === 'live' && resumed >= 1, `plan ${runId}; brief row shown live ${rowA}; ${resumed} stream opens`);

  // s2: a message sent while live is journaled once.
  const liveText = 'e2e: sent while live';
  const liveId = await send(runId, liveText);
  const liveSent = await waitFor('live message sent', async () => sentOk(await outboxState(liveId)), 15_000).then(() => true, () => false);
  record('s2-send-live', liveSent && (await copies(liveText)) === 1, `outbox ${await outboxState(liveId)}; journaled ${await copies(liveText)}x`);

  // s3: the phone loses its network. Offline line, the message waits in the outbox; back online
  // the stream resumes from its cursor, the outbox goes, and the brief made meanwhile shows up.
  await context.setOffline(true);
  const offlineLine = await shown('banner-offline', 10_000);
  const offlineText = 'e2e: sent while offline';
  const offlineId = await send(runId, offlineText);
  await sleep(500);
  const queuedOffline = (await outboxState(offlineId)) === 'queued';
  const briefB = await addBrief(runId, 'Keep the v1 retry cap?');
  await shot('13-offline');
  await context.setOffline(false);
  const backB = await shown(`brief-row-${briefB}`, 20_000);
  await closeBanner();
  const offlineSent = await waitFor('offline message sent', async () => sentOk(await outboxState(offlineId)), 20_000).then(() => true, () => false);
  record('s3-cut-connection', offlineLine && queuedOffline && backB && offlineSent && (await copies(offlineText)) === 1 && (await notReloaded()),
    `offline line ${offlineLine}; queued while offline ${queuedOffline}; brief made offline shown ${backB}; sent after ${offlineSent}, journaled ${await copies(offlineText)}x; no reload ${await notReloaded()}`);

  // s4: the daemon dies and comes back. The app says it is reconnecting (after its 2 s quiet), keeps
  // the message in the outbox, and recovers by itself: no reload, nothing lost, nothing doubled.
  stopDaemon();
  const downLine = await shown('banner-reconnecting', 15_000);
  const downText = 'e2e: sent while the daemon is down';
  const downId = await send(runId, downText);
  await sleep(500);
  const queuedDown = (await outboxState(downId)) === 'queued';
  await shot('14-reconnecting');
  await restartDaemon();
  const backLive = await waitFor('live again', async () => (await status()) === 'live', 45_000).then(() => true, () => false);
  const downSent = await waitFor('down message sent', async () => sentOk(await outboxState(downId)), 20_000).then(() => true, () => false);
  const briefC = await addBrief(runId, 'Land Billing export?');
  const rowC = await shown(`brief-row-${briefC}`, 15_000);
  await closeBanner();
  const counts = await Promise.all([liveText, offlineText, downText].map(copies));
  record('s4-daemon-restart', downLine && queuedDown && backLive && downSent && rowC && counts.every((n) => n === 1) && (await notReloaded()),
    `reconnecting line ${downLine}; queued while down ${queuedDown}; live again ${backLive}; sent after ${downSent}; new brief shown ${rowC}; journaled ${counts.join('/')}x; no reload ${await notReloaded()}`);

  // s5: cold start from the cache with the daemon down: the last state shows at once, then the
  // quiet reconnecting line; the daemon comes back and the app goes live without another reload.
  await sleep(1_500); // the cache is written 0.5 s after the last change
  stopDaemon();
  const coldStart = Date.now();
  await page.reload();
  const cachedRows = await Promise.all([briefA, briefB, briefC].map((id) => shown(`brief-row-${id}`, 5_000)));
  const firstRowMs = Date.now() - coldStart;
  const coldLine = await shown('banner-reconnecting', 10_000);
  await shot('15-cold-start-cache');
  await restartDaemon();
  const coldLive = await waitFor('live after the cold start', async () => (await status()) === 'live', 45_000).then(() => true, () => false);
  const lineGone = await byTest('banner-reconnecting').waitFor({ state: 'detached', timeout: 10_000 }).then(() => true, () => false);
  record('s5-cold-start-cache', cachedRows.every(Boolean) && coldLine && coldLive && lineGone,
    `cached briefs shown with the daemon down ${cachedRows.join('/')} (${firstRowMs} ms after reload); reconnecting line ${coldLine}; live after restart ${coldLive}, line gone ${lineGone}`);

  // A failure here is recorded with a shot in the scratch folder; p5 and p6 still run.
  try {
    // c1: Chat with a fake agent. The plan's orchestrator starts as the test-fakes fake (it draws an
    // input box the daemon types into); its turn end is what Claude Code's Stop hook would report.
    // s5 reloaded on purpose: c1 must get through without another reload.
    await page.evaluate(() => {
      window.__e2eMarker = 'no reload';
    });
    await must({ kind: 'run-start', run_id: runId, request: 'Mobile e2e chat' });
    const orchestrator = await waitFor('the orchestrator', async () => ((await snap()).agents ?? []).findLast((a) => a.run_id === runId), 30_000).catch(() => null);
    const turnEnd = (message) => must({ kind: 'agent-waiting', run_id: runId, agent_id: orchestrator.id, event: 'stop', message });
    await byTest('tab-chat').click();
    const listed = await shown(`conversation-row-${runId}`, 15_000);
    await byTest(`conversation-row-${runId}`).click();
    const thread = await shown('screen-chat-thread');
    const chatText = 'e2e: how far is the export?';
    await byTest('composer-input').fill(chatText);
    await byTest('composer-send').click();
    const chatId = await waitFor('the chat line in the outbox', () => engine('return sync.getState().outbox.find((i) => i.text === arg)?.clientId ?? null', chatText), 5_000).catch(() => null);
    const meta = () => byTest(`chat-line-${chatId}-meta`).textContent().catch(() => '');
    const delivered = await waitFor('delivered (✓✓)', async () => /✓✓/.test(await meta()), 60_000).then(() => true, () => false);
    const deliveredMeta = await meta();
    const replyText = 'The export is done: 3 files in out/.';
    if (orchestrator) await turnEnd(replyText);
    const replied = await shown(`chat-line-${chatId}`) && (await page.getByText(replyText).filter({ visible: true }).first().waitFor({ timeout: 15_000 }).then(() => true, () => false));
    await shot('17-chat-thread');
    // A reply while the user is on the list: unread there and on the tab, cleared by opening the thread.
    await page.goBack();
    await shown('screen-chat');
    const secondReply = 'Also: the retry cap stays at 3.';
    if (orchestrator) await turnEnd(secondReply);
    const unreadShown = await shown(`conversation-unread-${runId}`, 15_000);
    const unreadText = unreadShown ? ((await byTest(`conversation-unread-${runId}`).textContent()) ?? '') : '';
    const preview = (await byTest(`conversation-preview-${runId}`).textContent().catch(() => '')) ?? '';
    const badge = await shown('tab-chat-badge', 5_000);
    const badgeText = badge ? ((await byTest('tab-chat-badge').textContent()) ?? '') : '';
    await shot('16-chat-list');
    // The plan filter: a button opens a sheet; picking the plan's row keeps its conversation and
    // names the plan on the button; All (picked in the sheet the same way) brings every conversation back.
    const pickFilter = async (id) => {
      await byTest('chat-filter').click();
      const row = await shown(id, 5_000);
      if (row) await byTest(id).click();
      const closed = row && (await byTest('chat-filter-sheet').waitFor({ state: 'hidden', timeout: 5_000 }).then(() => true, () => false));
      return { row, closed, label: (await byTest('chat-filter-label').textContent().catch(() => '')) ?? '' };
    };
    const planFilterButton = await shown('chat-filter', 5_000);
    const picked = planFilterButton ? await pickFilter(`chat-filter-${runId}`) : { row: false, closed: false, label: '' };
    const chip = picked.row && picked.closed;
    const filtered = chip && (await shown(`conversation-row-${runId}`, 5_000)) && (await shown('chat-filter-clear', 5_000)) && picked.label !== 'All chats';
    const all = chip ? await pickFilter('chat-filter-all') : { row: false, closed: false, label: '' };
    const allBack = all.row && all.closed && all.label === 'All chats' && !(await byTest('chat-filter-clear').isVisible().catch(() => false));
    await byTest(`conversation-row-${runId}`).click();
    await shown('screen-chat-thread');
    await page.getByText(secondReply).filter({ visible: true }).first().waitFor({ timeout: 10_000 }).catch(() => {});
    await page.goBack();
    await shown('screen-chat');
    const cleared = await byTest(`conversation-unread-${runId}`).waitFor({ state: 'detached', timeout: 10_000 }).then(() => true, () => false);
    // Jumps: the brief's Chat link opens its conversation; the thread's Plan link opens the plan.
    await byTest('tab-inbox').click();
    await byTest(`brief-chat-${briefC}`).click();
    const fromBrief = await shown('screen-chat-thread');
    await byTest('chat-open-plan').click();
    const toPlan = await shown('screen-plan');
    const planOk = toPlan && ((await byTest('plan-status').textContent().catch(() => '')) ?? '').length > 0;
    await shot('18-chat-plan');
    const journaled = await copies(chatText);
    record('c1-chat-fake-agent', !!orchestrator && listed && filtered && allBack && thread && !!chatId && delivered && replied && journaled === 1 && unreadShown && unreadText === '1' && preview.includes('Also') && badgeText === '1' && cleared && fromBrief && planOk && (await notReloaded()),
      `orchestrator ${orchestrator?.id}; listed ${listed}; thread ${thread}; sent ${chatId}, delivered (✓✓) ${delivered} ("${deliveredMeta}"), journaled ${journaled}x; reply shown ${replied}; plan filter button ${planFilterButton}, sheet row picked ${picked.row} (sheet closed ${picked.closed}, button "${picked.label}"), row kept ${filtered}, All picked ${all.row} (button "${all.label}") ${allBack}; unread "${unreadText}" with preview "${preview}", tab badge "${badgeText}", cleared ${cleared}; brief → chat ${fromBrief}; chat → plan ${planOk}; no reload ${await notReloaded()}`);
  } catch (error) {
    record('c1-chat-fake-agent', false, error instanceof Error ? error.message : String(error));
    await page.screenshot({ path: path.join(SCRATCH, 'c1-failure.png') }).catch(() => {});
  }

  // c2: long-press on the agent's reply (c1's plan thread): Copy, Reply quotes it in the composer,
  // Open in terminal opens the orchestrator's pane; the working row links there too.
  try {
    await page.goBack();
    await shown('screen-chat-thread');
    const reply = page.getByText('The export is done: 3 files in out/.').filter({ visible: true }).first();
    const box = await reply.boundingBox();
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await page.mouse.down();
    await sleep(900);
    await page.mouse.up();
    const menu = await shown('chat-line-menu', 5_000);
    const terminalOffered = await shown('chat-menu-terminal', 2_000);
    await shot('19-chat-line-menu');
    await byTest('chat-menu-reply').click();
    await byTest('chat-line-menu').waitFor({ state: 'detached', timeout: 5_000 }).catch(() => {});
    const quoted = (await byTest('composer-input').inputValue().catch(() => '')) ?? '';
    await byTest('composer-input').fill('');
    // The quote grew the composer and moved the list: measure the line again.
    await sleep(300);
    const again = (await reply.boundingBox()) ?? box;
    await page.mouse.move(again.x + again.width / 2, again.y + again.height / 2);
    await page.mouse.down();
    await sleep(900);
    await page.mouse.up();
    await shown('chat-line-menu', 5_000);
    await byTest('chat-menu-terminal').click();
    const terminal = await shown('screen-terminal', 10_000);
    await page.goBack();
    await shown('screen-chat-thread');
    record('c2-chat-long-press', menu && terminalOffered && quoted.startsWith('> The export is done') && terminal,
      `menu ${menu}; Open in terminal offered ${terminalOffered}; Reply put "${quoted.replace(/\n/g, '⏎')}" in the composer; terminal opened ${terminal}`);
  } catch (error) {
    record('c2-chat-long-press', false, error instanceof Error ? error.message : String(error));
    await page.screenshot({ path: path.join(SCRATCH, 'c2-failure.png') }).catch(() => {});
  }

  // l1: Plans, steps, agents and checks with a fake plan (the c1 plan, its fake orchestrator running).
  try {
    const stageIds = async () => new Set(((await snap()).stages ?? []).map((st) => st.id));
    const addStage = async (title, extra = {}) => {
      const made = await must({ kind: 'plan-add-stage', run_id: runId, stage_kind: 'implementor', title, spec: `${title}: e2e step.`, after: null, ...extra });
      return made.stage_id;
    };
    const worked = await addStage('Export the ledger');
    // The accepted step starts a worker: the fake agent, in the plan's checkout.
    const work = await waitFor('the worker attempt', async () => ((await snap()).attempts ?? []).find((a) => a.stage_id === worked && a.agent_id && a.status === 'running'), 60_000).catch(() => null);
    let checkId = null;
    if (work) {
      // A worker's own check, failing on purpose with test-runner-like output.
      const started = await must({
        kind: 'check-start', run_id: runId, attempt_id: work.id, agent_id: work.agent_id,
        commands: ['echo running 14 tests& echo test retry::backoff_caps ... ok& echo test retry::cap_holds ... FAILED& echo error: test failed, to rerun pass -p handlers& exit /b 1'],
      });
      checkId = started.check_id;
      await waitFor('the check to fail', async () => ((await snap()).checks ?? []).find((c) => c.id === checkId && c.status !== 'running'), 60_000).catch(() => null);
    }
    const smoke = await addStage('Browser smoke', { as_proposed: true, stage_kind: 'browser-test' });
    const docs = await addStage('Docs pass', { as_proposed: true });
    await page.evaluate(() => {
      window.__e2eMarker = 'no reload';
    });

    // c1 ended on the plan screen (outside the tabs): back to the tab bar.
    for (let i = 0; i < 4 && !(await byTest('tab-plans').isVisible().catch(() => false)); i += 1) {
      await page.goBack();
      await sleep(400);
    }
    await byTest('tab-plans').click();
    const listed = await shown(`plan-row-${runId}`, 15_000);
    const needs = listed ? ((await byTest(`plan-needs-${runId}`).textContent().catch(() => '')) ?? '') : '';
    const nowText = listed ? ((await byTest(`plan-row-${runId}-line`).textContent().catch(() => '')) ?? '') : '';
    await shot('32-plans-list');

    await byTest(`plan-row-${runId}`).click();
    const planShown = await shown(`step-row-${smoke}`, 15_000);
    const proposedWord = (await byTest(`step-status-${smoke}`).textContent().catch(() => '')) ?? '';
    await shot('33-plan');
    await byTest(`step-accept-${smoke}`).click();
    const accepted = await waitFor('accepted', async () => ((await snap()).stages ?? []).find((st) => st.id === smoke)?.accepted, 15_000).then(() => true, () => false);
    const acceptedShown = await byTest(`step-accept-${smoke}`).waitFor({ state: 'detached', timeout: 15_000 }).then(() => true, () => false);
    await byTest(`step-reject-${docs}`).click();
    const rejected = await waitFor('rejected', async () => !(await stageIds()).has(docs), 15_000).then(() => true, () => false);
    const rejectedShown = await byTest(`step-row-${docs}`).waitFor({ state: 'detached', timeout: 15_000 }).then(() => true, () => false);
    await shot('34-plan-accepted');

    // The step: status, worker, its terminal.
    await byTest(`step-row-${worked}`).click();
    const step = await shown('screen-step');
    const terminalLink = await shown('step-open-terminal', 10_000);
    await shot('35-step');
    await page.goBack();
    await shown('screen-plan');

    // The failed check: the failing lines on top.
    let checkOk = !checkId;
    if (checkId) {
      await byTest(`check-row-${checkId}`).click();
      const failing = await shown('check-failing', 10_000);
      const failingText = failing ? ((await byTest('check-failing').textContent()) ?? '') : '';
      checkOk = failing && failingText.includes('retry::cap_holds ... FAILED');
      await shot('36-check-failed');
      await page.goBack();
      await shown('screen-plan');
    }

    // Agents: the orchestrator and the worker, each with its terminal; Checks: the failed check.
    await page.goBack();
    await byTest('tab-agents').click();
    const orchestratorRow = orchestratorId(await snap(), runId);
    const agentsOk = (await shown(`agent-row-${orchestratorRow}`, 15_000)) && (!work || (await shown(`agent-row-${work.agent_id}`, 15_000))) && (await shown(`agent-terminal-${orchestratorRow}`, 5_000));
    await shot('37-agents');
    await byTest('agents-checks').click();
    const checksOk = !checkId || (await shown(`check-row-${checkId}`, 15_000));
    await shot('38-checks');
    await byTest('agents-agents').click();

    record('l1-plans-fake-plan', listed && needs.includes('●') && nowText.length > 0 && planShown && proposedWord === 'Proposed' && accepted && acceptedShown && rejected && rejectedShown && step && terminalLink && !!work && !!checkId && checkOk && agentsOk && checksOk && (await notReloaded()),
      `listed ${listed} (needs "${needs}", now "${nowText}"); plan shown ${planShown} ("${proposedWord}"); accepted ${accepted}/${acceptedShown}; rejected ${rejected}/${rejectedShown}; worker ${work?.agent_id ?? 'none'}; step ${step}, terminal link ${terminalLink}; check ${checkId} failing lines ${checkOk}; agents ${agentsOk}; checks ${checksOk}; no reload ${await notReloaded()}`);
  } catch (error) {
    record('l1-plans-fake-plan', false, error instanceof Error ? error.message : String(error));
    await page.screenshot({ path: path.join(SCRATCH, 'l1-failure.png') }).catch(() => {});
  }

  // a1: find agents fast (after l1, on the Agents tab): the search finds the worker by its step's
  // title and both agents by the plan's title; Recent terminals offers the orchestrator's pane,
  // opened in c2; the orchestrator put to sleep stays listed, says how to wake it, and Wake wakes
  // it (a worker's pane cannot sleep: the daemon asks to pause the plan instead).
  try {
    for (let i = 0; i < 4 && !(await byTest('tab-agents').isVisible().catch(() => false)); i += 1) {
      await page.goBack();
      await sleep(400);
    }
    // Terminal input is on from here; the Agents tab asks whoami again each time it shows.
    await must({ kind: 'remote-device-set', device_id: (await devices()).find((d) => d.name === 'E2E phone').id, allow_terminal_input: true });
    await byTest('tab-plans').click();
    await byTest('tab-agents').click();
    await shown('screen-agents');
    const s = await snap();
    const orchestratorRow = orchestratorId(s, runId);
    const orchestratorPane = (s.agents ?? []).find((a) => a.id === orchestratorRow)?.pane_id;
    const worker = (s.agents ?? []).find((a) => a.run_id === runId && a.id !== orchestratorRow);
    const recent = await shown(`recent-terminal-${orchestratorPane}`, 10_000);
    await byTest('agents-search').fill('ledger');
    const byStep = !!worker && (await shown(`agent-row-${worker.id}`, 5_000)) && !(await byTest(`agent-row-${orchestratorRow}`).isVisible().catch(() => false));
    await shot('60-agents-search');
    await byTest('agents-search').fill('billing');
    const byPlan = (await shown(`agent-row-${orchestratorRow}`, 5_000)) && (!worker || (await shown(`agent-row-${worker.id}`, 5_000)));
    await byTest('agents-search').fill('nothing like this');
    const none = await shown('agents-no-match', 5_000);
    await byTest('agents-search').fill('');
    await byTest(`recent-terminal-${orchestratorPane}`).click();
    const opened = await shown('screen-terminal', 10_000);
    await page.goBack();
    await shown('screen-agents');
    // The orchestrator sleeps: its row says how to wake it, with Wake.
    await must({ kind: 'pane-sleep', pane_id: orchestratorPane });
    // A sleeping pane's card carries the pane id as its agent id.
    const asleep = await waitFor('the sleeping line', async () => {
      const line = (await byTest(`agent-row-${orchestratorPane}-line`).textContent().catch(() => '')) ?? '';
      return /chat message/.test(line) ? line : null;
    }, 15_000).catch(() => '');
    const stillRecent = await shown(`recent-terminal-${orchestratorPane}`, 5_000);
    await shot('61-agent-asleep');
    await byTest(`agent-wake-${orchestratorPane}`).click();
    // The fake records no session, so the daemon refuses to resume it: the row offers a new
    // conversation in the pane instead (a real agent resumes on Wake).
    if (await shown(`agent-wake-fresh-${orchestratorPane}`, 10_000)) await byTest(`agent-wake-fresh-${orchestratorPane}`).click();
    const woken = await waitFor('woken', async () => ((await snap()).agents ?? []).some((a) => a.pane_id === orchestratorPane), 30_000).then(() => true, () => false);
    const awakeRow = woken && (await shown(`agent-row-${orchestratorId(await snap(), runId)}`, 15_000));
    record('a1-find-agents', recent && byStep && byPlan && none && !!asleep && stillRecent && opened && woken && awakeRow,
      `recent terminal ${recent} (opened ${opened}); "ledger" finds the worker only ${byStep}; "billing" finds both ${byPlan}; no match shown ${none}; sleeping line "${asleep}", still in Recent ${stillRecent}; Wake woke it ${woken}, its live row back ${awakeRow}`);
  } catch (error) {
    record('a1-find-agents', false, error instanceof Error ? error.message : String(error));
    await page.screenshot({ path: path.join(SCRATCH, 'a1-failure.png') }).catch(() => {});
  }

  // n1: New plan from the phone (terminal input on since a1): the sheet picks the home's newest
  // workspace, Create and start sends run-create then run-start with the request; the app opens
  // the new plan with its orchestrator's chat on top, and the fake orchestrator's reply shows there.
  // Then Create only keeps the request as the plan notes, and Start on its plan screen starts it.
  try {
    await page.evaluate(() => {
      window.__e2eMarker = 'no reload';
    });
    await byTest('tab-plans').click();
    await byTest('plans-new').click();
    const sheet = await shown('screen-new-plan', 10_000);
    const title = 'Invoice reminders';
    const request = 'Send a reminder a week before each invoice is due.\nKeep the wording short.';
    await byTest('new-plan-title').fill(title);
    await byTest('new-plan-request').fill(request);
    await shot('62-new-plan');
    await byTest('new-plan-create').click();
    const newRun = await waitFor('the new plan', async () => (await snap()).runs.find((r) => r.title === title), 15_000).catch(() => null);
    // The picked workspace is the only one here: the plan is in its folder.
    const workspace = newRun?.root === REPO;
    const chatOpen = await shown('screen-chat-thread', 15_000);
    const orchestrator = newRun ? await waitFor('its orchestrator', async () => orchestratorId(await snap(), newRun.id), 30_000).catch(() => null) : null;
    const started = newRun ? ((await snap()).messages ?? []).some((m) => m.run_id === newRun.id && m.body.includes('Request:') && m.body.includes('Keep the wording short.')) : false;
    const roleShown = await waitFor('the orchestrator chat', async () => /Orchestrator/.test((await byTest('chat-thread-role').textContent().catch(() => '')) ?? ''), 20_000).then(() => true, () => false);
    const reply = 'Planning the invoice reminders: 3 steps.';
    if (orchestrator) await must({ kind: 'agent-waiting', run_id: newRun.id, agent_id: orchestrator, event: 'stop', message: reply });
    const replied = await page.getByText(reply).filter({ visible: true }).first().waitFor({ timeout: 15_000 }).then(() => true, () => false);
    await shot('63-new-plan-chat');
    await page.goBack();
    const planShown = (await shown('screen-plan', 10_000)) && (await page.getByText(title).filter({ visible: true }).first().isVisible().catch(() => false));
    const terminalLink = await shown('plan-open-terminal', 15_000);
    await shot('64-new-plan-screen');

    // Create only, then Start from the plan screen.
    for (let i = 0; i < 4 && !(await byTest('tab-plans').isVisible().catch(() => false)); i += 1) {
      await page.goBack();
      await sleep(400);
    }
    await byTest('plans-new').click();
    await shown('screen-new-plan', 10_000);
    const later = 'Dunning letters';
    await byTest('new-plan-title').fill(later);
    await byTest('new-plan-request').fill('Draft the second reminder letter.');
    await byTest('new-plan-create-only').click();
    await byTest('new-plan-create').click();
    const laterRun = await waitFor('the created plan', async () => (await snap()).runs.find((r) => r.title === later), 15_000).catch(() => null);
    // The notes follow run-create as a second command: the run can show up before they do.
    const notes = laterRun ? await waitFor('the plan notes', async () => (await snap()).runs.find((r) => r.id === laterRun.id)?.notes || null, 15_000).catch(() => '') : '';
    const startShown = await shown('plan-start', 15_000);
    const noChat = !(await byTest('screen-chat-thread').isVisible().catch(() => false));
    await shot('65-plan-start');
    await byTest('plan-start').click();
    const laterOrchestrator = laterRun ? await waitFor('its orchestrator', async () => orchestratorId(await snap(), laterRun.id), 30_000).catch(() => null) : null;
    const startGone = await byTest('plan-start').waitFor({ state: 'detached', timeout: 15_000 }).then(() => true, () => false);
    record('n1-new-plan', sheet && workspace && !!newRun && chatOpen && !!orchestrator && started && roleShown && replied && planShown && terminalLink && !!laterRun && notes === 'Draft the second reminder letter.' && startShown && noChat && !!laterOrchestrator && startGone && (await notReloaded()),
      `sheet ${sheet} (newest workspace picked ${workspace}); plan ${newRun?.id ?? 'none'}; chat opened ${chatOpen}, orchestrator ${orchestrator}, start notice with the request ${started}, role line ${roleShown}, reply shown ${replied}; plan screen ${planShown}, terminal link ${terminalLink}; create only ${laterRun?.id ?? 'none'} notes "${notes}", Start shown ${startShown} (no chat ${noChat}), started ${laterOrchestrator}, Start gone ${startGone}; no reload ${await notReloaded()}`);
  } catch (error) {
    record('n1-new-plan', false, error instanceof Error ? error.message : String(error));
    await page.screenshot({ path: path.join(SCRATCH, 'n1-failure.png') }).catch(() => {});
  }

  // o1: Settings explains notifications on the free path; the web app's Open in the app link opens
  // the brief on its home and links that web app's device, which the app's presence then names.
  try {
    await page.goto(`${STATIC}/settings`);
    const settings = await shown('screen-settings');
    const explains = await page.getByText(/no push notifications/).filter({ visible: true }).count() > 0;
    const unlinked = await page.getByText('Not linked yet').filter({ visible: true }).count() > 0;
    const openButton = await shown('notify-open-127.0.0.1', 5_000);
    await shot('67-settings-notifications');
    // Another paired device stands in for the Sambl web app on this phone.
    const code = (await must({ kind: 'remote-pair-start' })).code;
    const webApp = await (await fetch(`${REMOTE}/pair`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ code, name: 'E2E web app' }) })).json();
    const before = deviceRequests.length;
    await page.goto(`${STATIC}/brief/${encodeURIComponent(briefA)}?origin=${encodeURIComponent(REMOTE)}&web_device=${encodeURIComponent(webApp.device_id)}`);
    const linkOpened = await shown(`screen-brief-${briefA}`, 15_000);
    const presence = await waitFor('push-presence naming the web app', async () => deviceRequests.slice(before)
      .some((r) => r.body?.includes('"push-presence"') && r.body.includes(`"web_device_id":"${webApp.device_id}"`) && r.body.includes('"foreground":true')), 15_000).then(() => true, () => false);
    await page.goto(`${STATIC}/settings`);
    const linked = await page.getByText('Linked', { exact: true }).filter({ visible: true }).first().waitFor({ timeout: 10_000 }).then(() => true, () => false);
    await shot('68-settings-linked');
    record('o1-notifications-free-path', settings && explains && unlinked && openButton && !!webApp.device_id && linkOpened && presence && linked,
      `settings ${settings}, explains ${explains}, not linked ${unlinked}, open button ${openButton}; web app device ${webApp.device_id}; link opened the brief ${linkOpened}; presence names it ${presence}; linked ${linked}`);
  } catch (error) {
    record('o1-notifications-free-path', false, error instanceof Error ? error.message : String(error));
    await page.screenshot({ path: path.join(SCRATCH, 'o1-failure.png') }).catch(() => {});
  }

  // p5: the computer revokes the phone; the next connect (a reload here) gets 401.
  const mine = (await devices()).find((d) => d.name === 'E2E phone');
  await must({ kind: 'remote-device-revoke', device_id: mine.id });
  await page.goto(`${STATIC}/`);
  const again = await shown('banner-refused');
  await shot('09-pair-again');
  const text = again ? ((await byTest('banner-refused').textContent()) ?? '') : '';
  record('p5-401-pair-again', again && /unpaired this phone/.test(text), `pair-again banner: "${text}"`);

  // p6: the design system screen.
  await page.goto(`${STATIC}/design`);
  const design = await shown('screen-design');
  await shot('10-design-system');
  await page.evaluate(() => window.scrollTo(0, document.body.scrollHeight));
  await byTest('design-open-sheet').click();
  const sheet = await shown('design-sheet');
  await shot('11-design-sheet');
  record('p6-design-system', design && sheet, `design screen ${design}; sheet ${sheet}`);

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
  // Best effort: a handle the killed daemon tree held can outlive it for a while (EPERM). The folder
  // is marked as e2e scratch, so the user's daemon removes it later anyway.
  try {
    rmSync(SCRATCH, { recursive: true, force: true, maxRetries: 5, retryDelay: 500 });
  } catch (error) {
    console.log(`scratch ${SCRATCH} left for the daemon's sweep: ${error instanceof Error ? error.message : error}`);
  }
}
process.exit(failed.length ? 1 : 0);
