// Final verification of plan run-77619's UI stability work (stage-77623) against a real, isolated
// daemon with fake agents only. Serves dist/; run after `pnpm build`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-final-ui-e2e.mjs
// It copies the binaries into %TEMP%/sambl-final-ui-e2e, makes a scratch Git repo and starts its own
// daemon on SAMBL_E2E_PORT (default 4771, never 4499). The page talks to the daemon through a TCP
// proxy on a port of its own, so the script can drop the window's /stream without touching the
// daemon and count the bytes each stream carries. The fake agent (built with rustc) stands in for
// omp/claude: `seq <n> <prefix>` prints <prefix>-1..<prefix>-<n>, `mark <text>` prints <text>, both
// as launch arguments or as typed lines.
// Checks:
//   (a) a stream drop and a daemon restart keep a pane's scrollback (no reset, no 256 KB replay),
//       the pane resumes from its cursor, and a reconnecting strip shows meanwhile;
//   (b) a restarted daemon whose cursor is lower than the UI's (an older copy of its journal) is
//       accepted and the UI goes live;
//   (c) a refused pane-close leaves the tile and shows the error; a PaneClosed from the CLI prunes
//       the tile and disposes its terminal;
//   (d) closing a tile with a live fake agent asks inline first, a plain shell closes at once;
//   (e) more than 12 terminals: parked ones are disposed (least recently shown first) and replay
//       when shown again;
//   (f) a forced render error (a snapshot with a pane title that is not text) shows an error
//       boundary with Retry, the rest of the window stays, and Retry recovers.
// Output: docs/verification/final-run-77619/ui/*.png and results.json (VERIFY_OUT=<dir> writes elsewhere).
import { chromium } from 'playwright-core';
import path from 'node:path';
import net from 'node:net';
import { fileURLToPath } from 'node:url';
import { copyFileSync, cpSync, existsSync, mkdirSync, openSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch, freePort, uiQuery } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/final-run-77619/ui');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4771);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const TEMP = process.env.TEMP ?? process.env.TMP;
const SCRATCH = path.join(TEMP, 'sambl-final-ui-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const REPO = path.join(SCRATCH, 'uifinal');
const DATA = path.join(SCRATCH, 'data');
const DATA_OLD = path.join(SCRATCH, 'data-old');
const DATA_NEWER = path.join(SCRATCH, 'data-newer');
const UI_ORIGIN = `http://127.0.0.1:${await freePort()}`;
const PROXY_PORT = await freePort();
const PROXIED = `http://127.0.0.1:${PROXY_PORT}`;
const SCROLL_LINES = 600;
mkdirSync(outDir, { recursive: true });

const results = [];
/** pass === null records a note: reported, not counted. */
const record = (id, pass, detail) => {
  results.push({ id, pass: pass === null ? null : !!pass, detail });
  console.log(`${pass === null ? 'NOTE' : pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (line) => console.log(`[${new Date().toISOString().slice(11, 19)}] ${line}`);
const started = Date.now();

// ---------------------------------------------------------------- processes
const psJson = (script) => {
  const out = execFileSync('powershell', ['-NoProfile', '-Command', `${script} | ConvertTo-Json -Compress`], { encoding: 'utf8' }).trim();
  if (!out) return [];
  const value = JSON.parse(out);
  return Array.isArray(value) ? value : [value];
};
const daemonPids = () => psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${PORT}*' } | Select-Object ProcessId`).map((p) => p.ProcessId);
const fakeAgents = () => psJson(`Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -like '*sambl-final-ui-e2e*fakebin*' } | Select-Object ProcessId`).map((p) => p.ProcessId);
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* already gone */ } };
const killOnly = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/F'], { stdio: 'ignore' }); } catch { /* already gone */ } };
const stopAll = () => { for (const pid of [...daemonPids(), ...fakeAgents()]) killTree(pid); };

const FAKE_AGENT = `use std::io::{BufRead, Write};
fn run(out: &mut std::io::Stdout, words: &[&str]) {
    match words {
        ["seq", n, prefix, ..] => {
            let n: u32 = n.parse().unwrap_or(0);
            for i in 1..=n { let _ = write!(out, "{prefix}-{i}\\r\\n"); }
        }
        ["mark", text, ..] => { let _ = write!(out, "{text}\\r\\n"); }
        ["echo", rest @ ..] => { let _ = write!(out, "{}\\r\\n", rest.join(" ")); }
        _ => {}
    }
    let _ = out.flush();
}
fn main() {
    let mut out = std::io::stdout();
    let _ = write!(out, "fake agent ready\\r\\n");
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    run(&mut out, &words);
    let _ = write!(out, "> \\r\\n");
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let words: Vec<&str> = line.split_whitespace().collect();
        run(&mut out, &words);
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
  env.SAMBL_WORKTREE_ROOT = path.join(SCRATCH, 'worktrees');
  assertIsolatedDaemonEnv(env);
  env.SAMBL_ALLOWED_ORIGINS = UI_ORIGIN;
  env.SAMBL_CLAUDE_BIN = path.join(FAKEBIN, 'claude.exe');
  const out = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
}
const api = () => authFetch(DATA);
const snap = async () => (await api()(`${DAEMON}/snapshot`)).json();
let rpcId = 0;
async function cmd(params) {
  const res = await api()(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: ++rpcId, method: 'cmd', params }) });
  const json = await res.json();
  if (json.error) throw new Error(`${params.kind}: ${json.error.message ?? JSON.stringify(json.error)}`);
  return json.result;
}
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
const agentOf = async (paneId) => (await snap()).agents.find((a) => a.pane_id === paneId)?.id;
async function spawnPane(runId, name, args = [], shell = false) {
  const paneId = `pane-e2e-${name}`;
  await cmd({ kind: 'agent-spawn', run_id: runId, pane_id: paneId, profile: { name, binary: shell ? '' : 'omp', args, profile: '' } });
  const agentId = await waitFor(`agent of ${paneId}`, () => agentOf(paneId));
  return { name, paneId, agentId };
}
async function restartDaemon() {
  for (const pid of daemonPids()) killOnly(pid);
  await waitFor('daemon gone', async () => daemonPids().length === 0, 15_000);
}

// ---------------------------------------------------------------- proxy between the page and the daemon
const proxy = { refuse: false, sockets: new Set(), streams: [] };
const proxyServer = net.createServer((client) => {
  if (proxy.refuse) { client.destroy(); return; }
  const upstream = net.connect(PORT, '127.0.0.1');
  const conn = { client, upstream, stream: null };
  proxy.sockets.add(conn);
  const end = () => { proxy.sockets.delete(conn); client.destroy(); upstream.destroy(); };
  client.on('data', (chunk) => {
    const text = chunk.toString('latin1');
    const match = /^GET (\/stream[^ ]*) HTTP/m.exec(text);
    if (match) {
      conn.stream = { url: match[1], at: Date.now(), bytes: 0, closedAt: null };
      proxy.streams.push(conn.stream);
    }
    upstream.write(chunk);
  });
  upstream.on('data', (chunk) => {
    if (conn.stream) conn.stream.bytes += chunk.length;
    client.write(chunk);
  });
  const close = () => { if (conn.stream && !conn.stream.closedAt) conn.stream.closedAt = Date.now(); end(); };
  client.on('error', close); upstream.on('error', close);
  client.on('close', close); upstream.on('close', close);
});
await new Promise((r) => proxyServer.listen(PROXY_PORT, '127.0.0.1', r));
/** Cut every open /stream connection (the daemon keeps running). */
function dropStreams() {
  let dropped = 0;
  for (const conn of [...proxy.sockets]) if (conn.stream) { conn.client.destroy(); conn.upstream.destroy(); dropped += 1; }
  return dropped;
}

// ---------------------------------------------------------------- setup
log(`scratch ${SCRATCH}, daemon ${DAEMON} (page via proxy ${PROXIED}), binaries from ${BIN_SRC}`);
stopAll();
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, REPO]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'omp.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'omp.exe'), path.join(FAKEBIN, 'claude.exe'));
git(REPO, 'init', '-q', '-b', 'main');
git(REPO, '-c', 'user.name=ui-e2e', '-c', 'user.email=ui-e2e@example.invalid', 'commit', '-q', '--allow-empty', '-m', 'init');
startDaemon();
await waitFor('daemon', async () => (await snap()).cursor !== undefined, 30_000);
const RUN_A = sb(['plan', 'create', '--title', 'UI final A', '--root', REPO]).out.split(/\s+/)[0];
const RUN_B = sb(['plan', 'create', '--title', 'UI final B', '--root', REPO]).out.split(/\s+/)[0];
log(`plans ${RUN_A}, ${RUN_B}`);
// The older journal for (b): a byte copy of the data dir taken while the daemon is stopped.
await restartDaemon();
cpSync(DATA, DATA_OLD, { recursive: true });
startDaemon();
await waitFor('daemon back', async () => (await snap()).cursor !== undefined, 30_000);
const oldCursor = (await snap()).cursor;
log(`old journal copy taken; cursor now ${oldCursor}`);

const A1 = await spawnPane(RUN_A, 'agent-a1', ['seq', String(SCROLL_LINES), 'scroll-a1']);
const SHELL1 = await spawnPane(RUN_A, 'shell-1', [], true);
const D1 = await spawnPane(RUN_A, 'agent-d1', ['mark', 'mark-d1']);
const C1 = await spawnPane(RUN_A, 'shell-c1', [], true);
const C2 = await spawnPane(RUN_A, 'agent-c2', ['mark', 'mark-c2']);
const A_PANES = [A1, SHELL1, D1, C1, C2];
const B_PANES = [];
for (let i = 1; i <= 10; i++) B_PANES.push(await spawnPane(RUN_B, `agent-b${i}`, ['mark', `mark-b${i}`]));
log(`spawned ${A_PANES.length} panes in ${RUN_A}, ${B_PANES.length} in ${RUN_B}`);

// ---------------------------------------------------------------- browser
const MIME = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml', '.webmanifest': 'application/manifest+json' };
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
const base = () => `${UI_ORIGIN}/?daemon=${PROXIED}&${uiQuery(DATA)}`;
const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
const context = await browser.newContext({ reducedMotion: 'reduce', viewport: { width: 1600, height: 1000 } });
// Service workers would answer some requests themselves; this check wants every request on the wire.
await context.route('**/sw.js', (route) => route.fulfill({ status: 404, body: '' }));
const page = await context.newPage();
const errors = [];
const tails = [];
const commands = [];
let uiCursor = 0;
page.on('pageerror', (error) => errors.push(`pageerror: ${error.message}`));
page.on('crash', () => errors.push('renderer crashed'));
page.on('request', (request) => {
  if (request.method() !== 'POST' || !new URL(request.url()).pathname.endsWith('/cmd')) return;
  try {
    const params = JSON.parse(request.postData() ?? '{}').params ?? {};
    const entry = { ...params, at: Date.now() };
    commands.push(entry);
    if (params.kind === 'session-tail') tails.push(entry);
  } catch { /* not JSON */ }
});
page.on('response', async (response) => {
  const url = new URL(response.url());
  try {
    if (url.pathname.endsWith('/snapshot') && response.ok()) {
      const body = await response.json();
      if (typeof body.cursor === 'number') uiCursor = body.cursor;
    } else if (url.pathname.endsWith('/cmd') && response.request().method() === 'POST') {
      const params = JSON.parse(response.request().postData() ?? '{}').params ?? {};
      if (params.kind !== 'session-tail') return;
      const body = await response.json();
      const entry = tails.find((t) => t.agent_id === params.agent_id && t.after === params.after && t.bytes === undefined);
      if (entry) { entry.bytes = body.result?.tail?.length ?? 0; entry.truncated = body.result?.truncated; }
    }
  } catch { /* body gone */ }
});
const shot = (name) => page.screenshot({ path: path.join(outDir, `${name}.png`) });
const tab = (name) => page.getByRole('tab', { name, exact: true }).first().click();
const connLabel = () => page.locator('.sfoot-conn').first().textContent().catch(() => '');
/** Full replays (session-tail without a cursor) of `agentId` since `since`. */
const replaysOf = (agentId, since) => tails.filter((t) => t.agent_id === agentId && t.after === undefined && t.at >= since);
const termSel = (name) => `[aria-label="${name} terminal"]`;
const rowsText = (name) => page.locator(`${termSel(name)} .xterm-rows`).first().textContent({ timeout: 5_000 }).catch(() => null);
/**
 * Wheel the pane's terminal to one end of its scrollback. xterm 6 moves about three lines per wheel
 * event whatever its delta, so wheel in batches, and the end is reached once a batch leaves the rows
 * as they were.
 */
async function wheelToEnd(name, deltaY) {
  let previous = await rowsText(name);
  for (let batch = 0; batch < 100; batch++) {
    for (let i = 0; i < 40; i++) await page.mouse.wheel(0, deltaY);
    await page.waitForTimeout(150);
    const shown = await rowsText(name);
    if (shown === previous) return;
    previous = shown;
  }
}
/** The first and last `<prefix>-<n>` line in the pane's scrollback (scrolls it to the top, then back to the bottom). */
async function scrollbackRange(name, prefix) {
  const screen = page.locator(`${termSel(name)} .xterm-screen`).first();
  await screen.scrollIntoViewIfNeeded({ timeout: 10_000 });
  const box = await screen.boundingBox();
  if (!box) return null;
  const nums = async () => [...((await rowsText(name)) ?? '').matchAll(new RegExp(`${prefix}-(\\d+)`, 'g'))].map((m) => +m[1]);
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await wheelToEnd(name, -2_000);
  const topNums = await nums();
  // Back at the bottom, so output that arrives next is in view.
  await wheelToEnd(name, 2_000);
  const bottomNums = await nums();
  return { top: topNums.length ? Math.min(...topNums) : null, bottom: bottomNums.length ? Math.max(...bottomNums) : null };
}
async function openWorkspace(runId) {
  const row = page.locator(`.side [data-plan="${runId}"]`);
  if (await row.count()) return;
  await page.locator('.side button.ws').filter({ has: page.locator(`.t:text-is("${path.basename(REPO)}")`) }).first().click();
  await row.first().waitFor({ timeout: 10_000 });
}
/** The Overview opens over the window at start; it covers the sidebar. */
async function closeOverview() {
  const open = page.locator('.hc-home[data-open="true"]');
  if (!(await open.count())) return;
  await page.keyboard.press('Control+Shift+D');
  await waitFor('Overview closed', async () => (await open.count()) === 0, 5_000);
}
async function selectPlan(runId) {
  await closeOverview();
  await openWorkspace(runId);
  await page.locator(`.side [data-plan="${runId}"] .plan-item`).first().click();
  await page.waitForSelector('.orch-title-row', { timeout: 10_000 });
}
/** Run one check group; a thrown error records a failure with a screenshot and continues. */
async function step(id, fn) {
  log(`-- ${id}`);
  try { await fn(); } catch (error) {
    record(id, false, `error: ${error.message.split('\n')[0]}`);
    try { await shot(`fail-${id}`); } catch { /* browser gone */ }
  }
}
const termHosts = () => page.evaluate(() => ({
  total: document.querySelectorAll('.term-host').length,
  parked: document.querySelector('[data-term-parking]')?.children.length ?? 0,
}));
const tagXterm = (name) => page.evaluate(([sel, tagValue]) => {
  const x = document.querySelector(`${sel} .xterm`);
  if (x) x.setAttribute('data-e2e-tag', tagValue);
  return !!x;
}, [termSel(name), name]);
const isTagged = (name) => page.evaluate((tagValue) => !!document.querySelector(`.xterm[data-e2e-tag="${tagValue}"]`), name);
const tile = (name) => page.locator('.board .tile').filter({ has: page.locator(`.nm b:text-is("${name}")`) });

try {
  await page.goto(base());
  await page.waitForSelector('[role=tab]', { timeout: 30_000 });
  await selectPlan(RUN_A);
  await tab('Terminals');
  await page.locator('.work-filter button').filter({ hasText: /^All/ }).first().click();
  await page.waitForSelector(termSel('agent-a1'), { timeout: 20_000 });
  await page.waitForFunction((sel) => document.querySelector(`${sel} .xterm-rows`)?.textContent.includes('>'), termSel('agent-a1'), { timeout: 30_000 });
  await page.waitForTimeout(1500);
  await shot('00-terminals-plan-a');

  // ------------------------------------------------------------ (a) stream drop
  await step('a-stream-drop', async () => {
    const before = await scrollbackRange('agent-a1', 'scroll-a1');
    await tagXterm('agent-a1');
    const since = Date.now();
    const streamsBefore = proxy.streams.length;
    proxy.refuse = true;
    const dropped = dropStreams();
    const strip = page.locator(`${termSel('agent-a1')} ~ .tpbanner[data-state="offline"]`);
    await strip.waitFor({ timeout: 10_000 });
    const stripText = (await strip.textContent())?.trim();
    const label = await connLabel();
    await shot('a1-stream-dropped-reconnecting');
    const during = await scrollbackRange('agent-a1', 'scroll-a1');
    await sleep(2_500);
    proxy.refuse = false;
    await waitFor('UI live again', async () => (await connLabel())?.includes('live'), 20_000);
    await waitFor('strip gone', async () => (await strip.count()) === 0, 10_000);
    // New output after the drop reaches the pane over the new stream.
    await cmd({ kind: 'session-send', agent_id: A1.agentId, text: 'seq 5 after-drop\r', raw: true, trace_id: `t-e2e-${Date.now()}` });
    await waitFor('after-drop output in agent-a1', async () => { await scrollbackRange('agent-a1', 'after-drop'); return ((await rowsText('agent-a1')) ?? '').includes('after-drop-5'); }, 30_000, 500);
    const after = await scrollbackRange('agent-a1', 'scroll-a1');
    const replays = replaysOf(A1.agentId, since);
    const newStreams = proxy.streams.slice(streamsBefore);
    const resumed = newStreams.map((s) => decodeURIComponent(s.url)).find((u) => u.includes(A1.agentId)) ?? '(no stream named the pane)';
    const paneCursor = /pane=\d+\.(\d+)\./.exec(resumed.split('&').find((p) => p.includes(A1.agentId)) ?? '')?.[1];
    const firstStreamBytes = newStreams[0]?.bytes ?? 0;
    await shot('a2-after-stream-drop');
    record('a-stream-drop-strip', /reconnecting/.test(stripText ?? '') && /reconnecting/.test(label ?? ''),
      `dropped ${dropped} stream connection(s); pane strip "${stripText}", sidebar "${label?.trim()}"; scrollback during the outage ${during?.top}..${during?.bottom}`);
    record('a-stream-drop-scrollback', before?.top === 1 && after?.top === 1 && after?.bottom === SCROLL_LINES && await isTagged('agent-a1'),
      `scroll-a1 lines ${before?.top}..${before?.bottom} before, ${after?.top}..${after?.bottom} after; same xterm element: ${await isTagged('agent-a1')}`);
    record('a-stream-drop-no-replay', replays.length === 0 && Number(paneCursor) > 0,
      `${replays.length} full replays of ${A1.agentId}; reconnect stream resumed the pane at byte cursor ${paneCursor}; ${newStreams.length} new stream(s), the first carried ${firstStreamBytes} bytes so far (pane holds about ${SCROLL_LINES * 16} bytes)`);
  });

  // ------------------------------------------------------------ (e) more than 12 terminals
  await step('e-term-cap', async () => {
    for (const p of A_PANES) await tagXterm(p.name);
    const atA = await termHosts();
    const since = Date.now();
    await selectPlan(RUN_B);
    await tab('Terminals');
    for (const p of B_PANES) await tile(p.name).scrollIntoViewIfNeeded({ timeout: 10_000 }).then(() => page.waitForFunction(([sel, mark]) => document.querySelector(`${sel} .xterm-rows`)?.textContent.includes(mark), [termSel(p.name), `mark-${p.name.slice(6)}`], { timeout: 30_000 }));
    await page.waitForTimeout(800);
    const atB = await termHosts();
    const aKept = [];
    for (const p of A_PANES) if (await isTagged(p.name)) aKept.push(p.name);
    await shot('e1-plan-b-terminals');
    for (const p of B_PANES) await tagXterm(p.name);
    const backSince = Date.now();
    await selectPlan(RUN_A);
    await tab('Terminals');
    for (const p of [D1, C2]) await tile(p.name).scrollIntoViewIfNeeded({ timeout: 10_000 }).then(() => page.waitForFunction(([sel, mark]) => document.querySelector(`${sel} .xterm-rows`)?.textContent.includes(mark), [termSel(p.name), `mark-${p.name.slice(6)}`], { timeout: 30_000 }));
    await tile('agent-a1').scrollIntoViewIfNeeded({ timeout: 10_000 });
    await page.waitForFunction((sel) => document.querySelector(`${sel} .xterm-rows`)?.textContent.includes('after-drop-5'), termSel('agent-a1'), { timeout: 30_000 });
    await page.waitForTimeout(800);
    const backAtA = await termHosts();
    const recreated = [];
    for (const p of A_PANES) if (!(await isTagged(p.name))) recreated.push(p.name);
    const replayed = A_PANES.filter((p) => replaysOf(p.agentId, backSince).length > 0).map((p) => p.name);
    const bKept = [];
    for (const p of B_PANES) if (await isTagged(p.name)) bKept.push(p.name);
    const a1Range = await scrollbackRange('agent-a1', 'scroll-a1');
    await shot('e2-back-to-plan-a');
    const aDisposed = A_PANES.length - aKept.length;
    record('e-parked-disposed', atB.total <= 12 && aDisposed > 0,
      `${atA.total} xterms at plan A; at plan B ${atB.total} xterms (${atB.parked} parked), ${aDisposed} of plan A's ${A_PANES.length} parked xterms disposed, kept: ${aKept.join(', ') || 'none'}`);
    record('e-replay-when-shown', recreated.length === aDisposed && recreated.every((n) => replayed.includes(n)) && !aKept.some((n) => replayed.includes(n)) && backAtA.total <= 12 && a1Range?.bottom === SCROLL_LINES,
      `back at plan A: recreated ${recreated.join(', ') || 'none'}, replayed ${replayed.join(', ') || 'none'} (kept ones not replayed); ${backAtA.total} xterms (${backAtA.parked} parked), plan B kept ${bKept.length} of ${B_PANES.length}; agent-a1 shows scroll-a1 ${a1Range?.top}..${a1Range?.bottom} and after-drop again`);
    void since;
  });

  // ------------------------------------------------------------ (c) refused close, close from the CLI
  await step('c-refused-close', async () => {
    await tile('shell-c1').scrollIntoViewIfNeeded({ timeout: 10_000 });
    let refusedSent = 0;
    await page.route('**/cmd*', async (route) => {
      const params = JSON.parse(route.request().postData() ?? '{}');
      if (params.params?.kind === 'pane-close' && params.params.pane_id === C1.paneId) {
        refusedSent += 1;
        await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ jsonrpc: '2.0', id: params.id, error: { code: -32000, message: 'e2e: the daemon refused to close this pane' } }) });
      } else await route.continue();
    });
    await tile('shell-c1').locator('button[aria-label="Close shell-c1"]').click();
    const error = page.locator('.command-error');
    await error.waitFor({ timeout: 10_000 });
    const text = (await error.textContent())?.trim();
    await page.waitForTimeout(1000);
    const stillThere = await tile('shell-c1').count();
    const stillListed = (await snap()).panes.some((p) => p.id === C1.paneId);
    await shot('c1-refused-close');
    await page.unroute('**/cmd*');
    record('c-refused-close', refusedSent === 1 && stillThere === 1 && stillListed && /Could not close shell-c1/.test(text ?? ''),
      `refused ${refusedSent} pane-close; tile still shown: ${stillThere === 1}; error "${text}"`);
  });
  await step('c-cli-close', async () => {
    await tagXterm('agent-c2');
    const hostsBefore = await termHosts();
    const out = sb(['cmd', JSON.stringify({ kind: 'pane-close', pane_id: C2.paneId })]);
    await waitFor('tile pruned', async () => (await tile('agent-c2').count()) === 0, 15_000);
    await page.waitForTimeout(500);
    const hostsAfter = await termHosts();
    const xtermGone = !(await isTagged('agent-c2'));
    await shot('c2-cli-close-pruned');
    record('c-cli-close', out.ok && xtermGone && hostsAfter.total < hostsBefore.total,
      `sambl cmd pane-close ${out.ok ? 'ok' : `failed: ${out.out}`}; tile pruned; its xterm left the DOM: ${xtermGone}; xterms ${hostsBefore.total} -> ${hostsAfter.total}`);
  });

  // ------------------------------------------------------------ (d) close asks first for a live agent only
  await step('d-close-agent-asks', async () => {
    const closesBefore = commands.filter((c) => c.kind === 'pane-close').length;
    await tile('agent-d1').locator('button[aria-label="Close agent-d1"]').click();
    const confirm = tile('agent-d1').locator('.close-confirm');
    await confirm.waitFor({ timeout: 5_000 });
    const text = (await confirm.textContent())?.trim();
    await page.waitForTimeout(500);
    const sentWhileAsking = commands.filter((c) => c.kind === 'pane-close').length - closesBefore;
    await shot('d1-close-agent-asks');
    await confirm.getByRole('button', { name: 'Cancel' }).click();
    const stillAfterCancel = await tile('agent-d1').count();
    await tile('agent-d1').locator('button[aria-label="Close agent-d1"]').click();
    await tile('agent-d1').locator('.close-confirm').getByRole('button', { name: 'Close' }).click();
    await waitFor('agent tile closed', async () => (await tile('agent-d1').count()) === 0, 15_000);
    const agentGone = await waitFor('agent exited', async () => !(await snap()).agents.some((a) => a.id === D1.agentId), 15_000).catch(() => false);
    record('d-close-agent-asks', /Stop the agent and close\?/.test(text ?? '') && sentWhileAsking === 0 && stillAfterCancel === 1 && agentGone,
      `inline "${text}"; pane-close sent while asking: ${sentWhileAsking}; Cancel kept the tile: ${stillAfterCancel === 1}; Close removed it and the daemon dropped its agent: ${!!agentGone}`);
  });
  await step('d-close-shell-at-once', async () => {
    const closesBefore = commands.filter((c) => c.kind === 'pane-close').length;
    await tile('shell-1').locator('button[aria-label="Close shell-1"]').click();
    const asked = await tile('shell-1').locator('.close-confirm').count();
    await waitFor('shell tile closed', async () => (await tile('shell-1').count()) === 0, 15_000);
    const sent = commands.filter((c) => c.kind === 'pane-close').slice(closesBefore).map((c) => c.pane_id);
    await shot('d2-shell-closed-at-once');
    record('d-close-shell-at-once', asked === 0 && sent.includes(SHELL1.paneId),
      `no confirmation (${asked} shown); pane-close sent for ${sent.join(', ')}`);
  });

  // ------------------------------------------------------------ (a) daemon restart
  await step('a-daemon-restart', async () => {
    const before = await scrollbackRange('agent-a1', 'scroll-a1');
    await tagXterm('agent-a1');
    const since = Date.now();
    await restartDaemon();
    const strip = page.locator(`${termSel('agent-a1')} ~ .tpbanner[data-state="offline"]`);
    await strip.waitFor({ timeout: 15_000 });
    const stripText = (await strip.textContent())?.trim();
    const label = await connLabel();
    const during = await scrollbackRange('agent-a1', 'scroll-a1');
    await shot('a3-daemon-down-reconnecting');
    const survivors = fakeAgents().length;
    startDaemon();
    await waitFor('daemon back', async () => (await snap()).cursor !== undefined, 30_000);
    await waitFor('UI live again', async () => (await connLabel())?.includes('live'), 30_000);
    await page.waitForTimeout(2_000);
    const s = await snap();
    const pane = s.panes.find((p) => p.id === A1.paneId);
    const agent = s.agents.find((a) => a.pane_id === A1.paneId);
    const sleeping = !!pane?.sleeping;
    const card = await tile('agent-a1').locator('.tbody').first().innerText().catch(() => '');
    const replays = replaysOf(A1.agentId, since);
    const bigTails = tails.filter((t) => t.at >= since && (t.bytes ?? 0) > 64 * 1024);
    const xtermKept = await isTagged('agent-a1');
    await shot('a4-after-daemon-restart');
    record('a-daemon-restart-strip', /reconnecting/.test(stripText ?? '') && /reconnecting/.test(label ?? '') && during?.top === before?.top && during?.bottom === before?.bottom,
      `daemon killed; pane strip "${stripText}", sidebar "${label?.trim()}"; scrollback during the outage ${during?.top}..${during?.bottom} (before ${before?.top}..${before?.bottom}); fake agents still running after the kill: ${survivors}`);
    record('a-daemon-restart-no-replay', replays.length === 0 && bigTails.length === 0 && xtermKept,
      `after the restart: pane ${sleeping ? 'asleep (restart brings non-worker panes back asleep)' : agent ? `bound to ${agent.id}` : 'without agent'}; full replays of the old agent ${replays.length}, tails over 64 KB ${bigTails.length}; xterm kept (not disposed): ${xtermKept}; tile shows: ${card.replace(/\s+/g, ' ').slice(0, 120)}`);
  });

  // ------------------------------------------------------------ (b) restarted daemon with a lower cursor
  await step('b-lower-cursor', async () => {
    const uiBefore = uiCursor;
    await restartDaemon();
    await waitFor('data dir free', async () => { try { renameSync(DATA, DATA_NEWER); return true; } catch { return false; } }, 15_000);
    cpSync(DATA_OLD, DATA, { recursive: true });
    startDaemon();
    await waitFor('daemon back (old journal)', async () => (await snap()).cursor !== undefined, 30_000);
    const restored = (await snap()).cursor;
    await waitFor('UI live again', async () => (await connLabel())?.includes('live'), 30_000);
    await page.waitForTimeout(1_500);
    // A plan made on the restored daemon must show up: the UI follows the lower cursor.
    const made = sb(['plan', 'create', '--title', 'After rollback', '--root', REPO]);
    const newRun = made.out.split(/\s+/)[0];
    const shown = await waitFor('new plan in the sidebar', async () => (await page.locator(`.side [data-plan="${newRun}"]`).count()) > 0, 20_000).catch(() => false);
    const prunedA1 = (await tile('agent-a1').count()) === 0;
    await shot('b1-lower-cursor-live');
    record('b-lower-cursor', restored < uiBefore && !!shown && (await connLabel())?.includes('live'),
      `UI cursor ${uiBefore}, restored daemon cursor ${restored} (old journal copy at ${oldCursor}); UI live; plan ${newRun} made after the restore shows in the sidebar: ${!!shown}; panes unknown to the old journal pruned (agent-a1 tile gone: ${prunedA1}); UI cursor now ${uiCursor}`);
  });

  // ------------------------------------------------------------ (f) forced render error
  await step('f-error-boundary', async () => {
    await selectPlan(RUN_A);
    await tab('Terminals');
    const F = await spawnPane(RUN_A, 'shell-f', [], true);
    await tile('shell-f').waitFor({ timeout: 20_000 });
    let poisoned = 0;
    await page.route('**/snapshot*', async (route) => {
      const response = await route.fetch();
      const body = await response.json();
      for (const pane of body.panes ?? []) if (pane.id === F.paneId) { pane.title = { not: 'text' }; poisoned += 1; }
      await route.fulfill({ response, json: body });
    });
    const notes = sb(['plan', 'notes', '--run', RUN_A, '--set', 'poison the next snapshot']);
    log(`notes: ${notes.ok} ${notes.out.slice(0, 120)}`);
    await waitFor('a poisoned snapshot', async () => poisoned > 0, 15_000).catch(() => log('no snapshot poisoned yet'));
    // The Plan view stays mounted, hidden, behind the Terminals tab and fails with it: look at the shown one.
    const boundary = page.locator('.error-boundary:visible').first();
    await boundary.waitFor({ timeout: 20_000 });
    const text = (await boundary.innerText()).replace(/\s+/g, ' ').trim();
    const hasRetry = await boundary.getByRole('button', { name: 'Retry' }).count();
    const tabs = await page.locator('[role=tab]').count();
    const sideShown = await page.locator('.side').first().isVisible().catch(() => false);
    const bodyText = (await page.locator('body').innerText()).length;
    await shot('f1-error-boundary');
    await page.unroute('**/snapshot*');
    sb(['plan', 'notes', '--run', RUN_A, '--set', 'clean snapshot again']);
    await page.waitForTimeout(1_500);
    await boundary.getByRole('button', { name: 'Retry' }).click();
    const recovered = await waitFor('boundary cleared', async () => (await page.locator('.error-boundary:visible').count()) === 0, 10_000).catch(() => false);
    const tileBack = await tile('shell-f').count();
    await shot('f2-after-retry');
    record('f-error-boundary', poisoned > 0 && hasRetry === 1 && tabs > 0 && sideShown && bodyText > 200,
      `poisoned ${poisoned} snapshot(s); boundary "${text.slice(0, 140)}" with Retry: ${hasRetry === 1}; rest of the window kept (tabs ${tabs}, sidebar ${sideShown}, ${bodyText} chars of text)`);
    record('f-retry-recovers', !!recovered && tileBack === 1, `after a clean snapshot Retry rendered the view again: ${!!recovered}; shell-f tile back: ${tileBack === 1}`);
  });
} catch (error) {
  record('script', false, `threw: ${error.stack ?? error.message}`);
  await shot('zz-failure').catch(() => {});
} finally {
  const serious = errors.filter((e) => !/failed to render|not valid as a React child|Minified React error/.test(e));
  record('no-page-errors', serious.length === 0, serious.join(' | ') || `none (besides the forced render error: ${errors.length - serious.length})`);
  record('run-time', null, `${Math.round((Date.now() - started) / 1000)} s`);
  writeFileSync(path.join(outDir, 'results.json'), `${JSON.stringify({ daemon: DAEMON, proxy: PROXIED, runs: [RUN_A, RUN_B], results }, null, 2)}\n`);
  await browser.close();
  server.close();
  proxyServer.close();
  for (const conn of proxy.sockets) { conn.client.destroy(); conn.upstream.destroy(); }
  if (!process.env.SAMBL_E2E_KEEP) {
    stopAll();
    await sleep(1_000);
    try { rmSync(SCRATCH, { recursive: true, force: true }); } catch (error) { log(`scratch left: ${error.message}`); }
  }
}
const counted = results.filter((r) => r.pass !== null);
const failures = counted.filter((r) => !r.pass);
console.log(`\n${counted.length - failures.length}/${counted.length} passed`);
process.exit(failures.length ? 1 : 0);
