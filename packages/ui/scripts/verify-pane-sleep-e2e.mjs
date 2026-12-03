// End-to-end check of sleeping and waking agent panes (docs/c4.md, "Sleeping panes") against
// isolated daemons (never :4499). Run after `npm run build` and
// `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-pane-sleep-e2e.mjs
// It copies the binaries into %TEMP%/sambl-pane-sleep-e2e and runs:
//   - SAMBL_E2E_PORT (default 4701): a rustc-built fake `claude`/`omp` with CLAUDE_CONFIG_DIR,
//     SAMBL_DATA_DIR and SAMBL_WORKTREE_ROOT in the scratch folder. The fake logs each launch
//     (time, argv mode, session), keeps a transcript once it gets input, and on `--resume` prints
//     its earlier lines. Scenarios: Sleep from the Plan view and wake on a worker_done message
//     (delivered once, after the resumed agent is ready); archive sleeps the orchestrator; a pane
//     with no transcript wakes fresh (f4c72d8: a new conversation in the same pane, from the CLI and
//     from the Plan view's Wake); a daemon restart brings
//     every agent pane back asleep and wakes only the running worker and the orchestrator with a
//     queued message, paced; the saved screen and Wake after the restart; idle sleep (1 minute
//     plan override).
//   - SAMBL_E2E_REAL_PORT (default 4702): the real Claude Code (the user's login). An orchestrator
//     is told a code word, put to sleep, then sent a worker_done message: it wakes with its earlier
//     conversation on screen and answers the message with the code word. Skipped with
//     SAMBL_E2E_REAL_CLAUDE=0 or when `claude` is not on PATH.
// Output: docs/verification/pane-sleep/*.png, *.txt and e2e-results.json (VERIFY_OUT=<dir>).
import path from 'node:path';
import os from 'node:os';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, openSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch, freePort, uiQuery } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';
import { chromium } from 'playwright-core';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/pane-sleep');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4701);
const REAL_PORT = Number(process.env.SAMBL_E2E_REAL_PORT ?? 4702);
if (PORT === 4499 || REAL_PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const REAL = `http://127.0.0.1:${REAL_PORT}`;
// Each daemon's data dir by URL: its API token lives there (lib/daemon-auth.mjs).
const daemonData = {};
const dataOf = (url) => daemonData[url];
// The UI server's port is picked up front: the daemons must list its origin in SAMBL_ALLOWED_ORIGINS.
const UI_ORIGIN = `http://127.0.0.1:${await freePort()}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const SCRATCH = path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-pane-sleep-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const REPO = path.join(SCRATCH, 'repo');
// A new path per run: Claude keys folder trust per repository.
const REAL_REPO = path.join(SCRATCH, `real-${Date.now().toString(36)}`);
const WT_ROOT = path.join(SCRATCH, 'wt');
const CLAUDE_CFG = path.join(SCRATCH, 'claude-config');
const AGENT_LOG = path.join(SCRATCH, 'fake-agent.log');
mkdirSync(outDir, { recursive: true });

const results = [];
const commands = [];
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
const stopDaemon = (port) => { for (const p of psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${port}*' } | Select-Object ProcessId`)) killTree(p.ProcessId); };
const killDaemonOnly = (port) => { for (const p of psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${port}*' } | Select-Object ProcessId`)) { try { execFileSync('taskkill', ['/PID', String(p.ProcessId), '/F'], { stdio: 'ignore' }); } catch { /* gone */ } } };
const fakeProcesses = () => psJson(`Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -like '${FAKEBIN.replaceAll("'", "''")}*' } | Select-Object ProcessId`);
const claudeWith = (sid) => psJson(`Get-CimInstance Win32_Process -Filter "Name='claude.exe'" | Where-Object { $_.CommandLine -like '*${sid}*' } | Select-Object ProcessId,CommandLine`);
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_') && !key.startsWith('CLAUDE_CODE') && key !== 'CLAUDECODE'));
const pathKeyOf = (env) => Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH';
async function waitFor(label, fn, timeout = 20_000, every = 250) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try { last = await fn(); if (last) return last; } catch (error) { last = error; }
    await sleep(every);
  }
  throw new Error(`timed out waiting for ${label}${last instanceof Error ? `: ${last.message}` : ''}`);
}
const snapAt = async (url) => (await authFetch(dataOf(url))(`${url}/snapshot`)).json();
const snap = () => snapAt(DAEMON);
async function rpcAt(url, params) {
  const res = await authFetch(dataOf(url))(`${url}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json();
  return body.error ? { ok: false, out: JSON.stringify(body.error) } : { ok: true, result: body.result, out: JSON.stringify(body.result) };
}
function sbAt(url, args) {
  commands.push(`SAMBL_DAEMON_URL=${url} sambl ${args.map((a) => (/[\s"']/.test(a) ? JSON.stringify(a) : a)).join(' ')}`);
  try {
    return { ok: true, out: execFileSync(path.join(BIN, 'sambl.exe'), args, { env: { ...cleanEnv(), SAMBL_DAEMON_URL: url, SAMBL_DATA_DIR: dataOf(url) }, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim() };
  } catch (error) {
    return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() };
  }
}
const sb = (args) => sbAt(DAEMON, args);
async function tailOf(agentId, url = DAEMON, bytes = 32_768) {
  const res = await rpcAt(url, { kind: 'session-tail', agent_id: agentId, max_bytes: bytes });
  return res.ok ? String(res.result?.tail ?? '') : '';
}
// Claude Code draws spaces as cursor-forward (ESC[nC); keep them as spaces.
const clean = (text) => text.replace(/\x1b\[(\d*)C/g, (_, n) => ' '.repeat(Number(n || 1))).replace(/\x1b\[[0-9;?]*[ -\/]*[@-~]/g, '').replace(/\x1b\][^\x07]*\x07/g, '');
const screenOf = async (agentId, url = DAEMON) => clean(await tailOf(agentId, url)).replace(/[^\S\n]+\n/g, '\n').replace(/\n{3,}/g, '\n\n');
const paneOf = async (paneId, url = DAEMON) => (await snapAt(url)).panes.find((pane) => pane.id === paneId);
const agentIn = async (paneId, url = DAEMON) => (await snapAt(url)).agents.find((agent) => agent.pane_id === paneId);
const runByTitle = async (title, url = DAEMON) => (await snapAt(url)).runs.find((run) => run.title === title);
const paneLine = (paneId, url = DAEMON) => (sbAt(url, ['snapshot']).out.split('\n').find((line) => line.startsWith(`pane ${paneId} `)) ?? '').trim();
const agentLog = () => (existsSync(AGENT_LOG) ? readFileSync(AGENT_LOG, 'utf8').split('\n').filter(Boolean) : []);
const listDir = (dir) => { try { return readdirSync(dir).sort(); } catch { return []; } };

/** Stand-in for `claude`/`omp`: logs launches, keeps a transcript once it gets input, shows it on --resume. */
const FAKE_AGENT = `use std::io::{BufRead, Write};
/// The input box the daemon types into: Claude Code's ruled box with
/// its prompt marker (omp's "claude" composer looks the same).
const SAMBL_BOX: &str = "\\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\r\\n\\u{276F} \\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}";
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let find = |flag: &str| args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone());
    let (mode, sid) = match (find("--resume"), find("--session-id")) {
        (Some(id), _) => ("resume", Some(id)),
        (None, Some(id)) => ("fresh", Some(id)),
        _ => ("none", None),
    };
    let env = |key: &str| std::env::var(key).unwrap_or_default();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    if let Ok(path) = std::env::var("FAKE_AGENT_LOG") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{} {} mode={} sid={} run={} role={} attempt={}", now, std::process::id(), mode, sid.clone().unwrap_or_default(), env("SAMBL_RUN_ID"), env("SAMBL_ROLE"), env("SAMBL_ATTEMPT_ID"));
        }
    }
    let transcript = sid.as_ref().and_then(|id| std::env::var("CLAUDE_CONFIG_DIR").ok().map(|dir| std::path::Path::new(&dir).join("projects").join("fake-e2e").join(format!("{id}.jsonl"))));
    let mut out = std::io::stdout();
    let _ = write!(out, "fake agent ready mode={} sid={} role={}\\r\\n{SAMBL_BOX}", mode, sid.clone().unwrap_or_default(), env("SAMBL_ROLE"));
    if mode == "resume" {
        let lines: Vec<String> = transcript.as_ref().and_then(|t| std::fs::read_to_string(t).ok()).map(|s| s.lines().map(String::from).collect()).unwrap_or_default();
        let _ = write!(out, "resumed conversation with {} earlier lines:\\r\\n{SAMBL_BOX}", lines.len());
        for line in lines.iter().rev().take(12).rev() {
            let shown: String = line.chars().take(120).collect();
            let _ = write!(out, "earlier> {}\\r\\n{SAMBL_BOX}", shown);
        }
    }
    let _ = write!(out, "{SAMBL_BOX}");
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim().to_string();
        if line.is_empty() { continue; }
        if let Some(t) = &transcript {
            let _ = std::fs::create_dir_all(t.parent().unwrap());
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(t) { let _ = writeln!(f, "{}", line); }
        }
        let mut shown: String = line.chars().take(160).collect();
        if line.chars().count() > 160 { shown.push_str("..."); }
        let _ = write!(out, "got: {}\\r\\n{SAMBL_BOX}", shown);
        let _ = out.flush();
    }
    loop { std::thread::park(); }
}
`;

function startDaemon({ port, repo, data, real = false, logName }) {
  const env = cleanEnv();
  const pathKey = pathKeyOf(env);
  env.SAMBL_DATA_DIR = data;
  env.SAMBL_ALLOWED_ORIGINS = UI_ORIGIN;
  daemonData[`http://127.0.0.1:${port}`] = data;
  env.SAMBL_WORKTREE_ROOT = WT_ROOT;
  assertIsolatedDaemonEnv(env);
  if (!real) {
    env[pathKey] = `${FAKEBIN};${env[pathKey]}`;
    env.SAMBL_CLAUDE_BIN = path.join(FAKEBIN, 'claude.exe');
    env.CLAUDE_CONFIG_DIR = CLAUDE_CFG;
    env.FAKE_AGENT_LOG = AGENT_LOG;
  }
  const out = openSync(path.join(SCRATCH, logName), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', repo, '--port', String(port)], { cwd: repo, env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
  commands.push(`${real ? '' : `PATH=${FAKEBIN};$PATH SAMBL_CLAUDE_BIN=${path.join(FAKEBIN, 'claude.exe')} CLAUDE_CONFIG_DIR=${CLAUDE_CFG} `}SAMBL_DATA_DIR=${data} SAMBL_WORKTREE_ROOT=${WT_ROOT} (cwd ${repo}) sambld serve-http --project ${repo} --port ${port}`);
}
function gitInit(dir, name) {
  mkdirSync(dir, { recursive: true });
  execFileSync('git', ['init', '-q', '-b', 'main'], { cwd: dir });
  writeFileSync(path.join(dir, 'README.md'), `${name}\n`);
  execFileSync('git', ['add', '-A'], { cwd: dir });
  execFileSync('git', ['-c', 'user.name=sleep-e2e', '-c', 'user.email=sleep-e2e@example.invalid', 'commit', '-qm', 'init'], { cwd: dir });
}
async function createPlan(url, title, rootDir) {
  const res = await rpcAt(url, { kind: 'run-create', name: title, root: rootDir });
  if (!res.ok) throw new Error(`run-create ${title}: ${res.out}`);
  return (await runByTitle(title, url)).id;
}
/** An orchestrator pane as the UI starts one (`agent-spawn`, titled "orchestrator · claude"). */
async function spawnOrchestrator(url, runId) {
  const paneId = `pane-orch-${runId}`;
  const res = await rpcAt(url, { kind: 'agent-spawn', run_id: runId, pane_id: paneId, profile: { name: 'orchestrator · claude', binary: 'claude', args: [], profile: '' } });
  if (!res.ok) throw new Error(`agent-spawn ${runId}: ${res.out}`);
  return paneId;
}
const messageTo = (url, runId, body, subject = 'stage finished') => sbAt(url, ['message', 'send', '--run', runId, '--from', 'agent-worker-e2e', '--to', 'orchestrator', '--type', 'worker_done', '--subject', subject, '--body', body]);

// ---------------------------------------------------------------- setup
log(`scratch ${SCRATCH}, daemons ${DAEMON} and ${REAL}, binaries from ${BIN_SRC}`);
stopDaemon(PORT);
stopDaemon(REAL_PORT);
for (const p of fakeProcesses()) killTree(p.ProcessId);
await sleep(500);
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, WT_ROOT, CLAUDE_CFG]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'claude.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'claude.exe'), path.join(FAKEBIN, 'omp.exe'));
gitInit(REPO, 'pane sleep e2e');
const DATA = path.join(SCRATCH, 'data');
startDaemon({ port: PORT, repo: REPO, data: DATA, logName: 'daemon.log' });
await waitFor('daemon', async () => (await snap()).cursor !== undefined, 30_000);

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
const context = await browser.newContext({ reducedMotion: 'reduce', viewport: { width: 1360, height: 860 } });
const page = await context.newPage();
const pageErrors = [];
// Every (re)open of the output stream names the panes it carries (pane=<key>.<cursor>.<agent>): the
// terminal peek subscribes its pane while open and the stream drops it after the peek closes.
const streamUrls = [];
page.on('request', (request) => { if (request.url().includes('/stream?')) streamUrls.push(decodeURIComponent(request.url())); });
const streamPaneCount = (agentId) => (streamUrls.at(-1) ?? '').split('&').filter((part) => part.startsWith('pane=') && part.endsWith(`.${agentId}`)).length;
page.on('pageerror', (error) => pageErrors.push(error.message));
const shot = (name, target = page) => target.screenshot({ path: path.join(outDir, `${name}.png`) }).catch((error) => console.log(`screenshot ${name}: ${error.message}`));
/** The Plan view of `runId` (its workspace group expanded), against `url`. */
async function openPlan(runId, url = DAEMON, target = page) {
  await target.goto(`${UI_ORIGIN}/?daemon=${url}&${uiQuery(dataOf(url))}`);
  await target.waitForSelector('[role=tab]', { timeout: 30_000 });
  // The UI opens on the Overview, which covers the sidebar: Esc closes it.
  await target.waitForTimeout(300);
  if (await target.locator('.hc-home[data-open="true"]').count()) {
    await target.keyboard.press('Escape');
    await target.waitForSelector('.hc-home[data-open="true"]', { state: 'detached', timeout: 10_000 });
  }
  const item = target.locator(`[data-plan="${runId}"] .plan-item`).first();
  if (!(await item.isVisible().catch(() => false))) {
    await target.locator('.ws-row .ws, .ws-head, .ws').first().click({ timeout: 5_000 }).catch(() => {});
  }
  await item.click({ timeout: 20_000 });
  await target.waitForSelector('.orch-agent', { timeout: 20_000 });
}

try {
  // ---------------------------------------------------------------- 1. Sleep from the Plan view, wake on a message
  log('scenario 1: sleep from the Plan view, wake on worker_done');
  const planA = await createPlan(DAEMON, 'Alpha plan', REPO);
  const paneA = await spawnOrchestrator(DAEMON, planA);
  const agentA = await waitFor('orchestrator A live', () => agentIn(paneA), 20_000);
  sb(['session', 'send', '--agent', agentA.id, '--text', 'remember the code word PELICAN-42']);
  await waitFor('input echoed', async () => (await screenOf(agentA.id)).includes('got: remember the code word PELICAN-42'), 15_000);
  await openPlan(planA);
  await page.waitForSelector('.orch-agent .xterm-rows', { timeout: 20_000 });

  // The terminal peek on a live pane (v4): hovering the orchestrator's sidebar row opens a small read-only
  // xterm bound to the pane's stream, scaled to the peek's width, showing the pane's last rows; closing it
  // drops the stream subscription (the Plan view's own terminal keeps one, so the count goes 2 -> 1).
  const peekRow = page.locator(`.side .agent-row[data-peek][data-pane="${paneA}"]`).first();
  await peekRow.waitFor({ timeout: 10_000 });
  const streamsBeforePeek = streamUrls.length;
  await peekRow.hover();
  const peek = page.locator(`.peek.on[data-pane="${paneA}"]`);
  const peekOpened = await peek.waitFor({ timeout: 5_000 }).then(() => true, () => false);
  const peekLiveText = await waitFor('peek shows the pane screen', async () => {
    const text = await page.locator('.peek .pk-live .xterm-rows').innerText().catch(() => '');
    return text.includes('PELICAN-42') ? text : null;
  }, 15_000).catch(() => '');
  const peekGeometry = await page.evaluate(() => {
    const frame = document.querySelector('.peek .pk-live');
    const term = document.querySelector('.peek .pk-xterm');
    const screen = document.querySelector('.peek .pk-xterm .xterm-screen');
    if (!frame || !term || !screen) return null;
    const scale = Number(/scale\(([\d.]+)\)/.exec(term.style.transform)?.[1] ?? 1);
    const f = frame.getBoundingClientRect();
    const t = term.getBoundingClientRect();
    // The last row with text must be inside the frame (a short screen leaves the PTY's lower rows blank).
    const rows = [...document.querySelectorAll('.peek .pk-xterm .xterm-rows > div')];
    const lastText = rows.filter((row) => row.textContent.trim() !== '').at(-1)?.getBoundingClientRect() ?? null;
    const lastRowInFrame = !!lastText && lastText.top >= f.top - 1 && lastText.bottom <= f.bottom + 1;
    return { scale, frameWidth: Math.round(f.width), termWidth: Math.round(t.width), unscaledWidth: screen.offsetWidth, state: document.querySelector('.peek')?.dataset.state, lift: Number(term.dataset.lift ?? 0), lastRowInFrame };
  });
  const peekScaled = !!peekGeometry && peekGeometry.scale > 0 && peekGeometry.scale <= 1 && peekGeometry.termWidth > 0 && peekGeometry.termWidth <= peekGeometry.frameWidth + 1
    && Math.abs(peekGeometry.unscaledWidth * peekGeometry.scale - peekGeometry.termWidth) <= 2 && peekGeometry.lastRowInFrame;
  const subscribed = await waitFor('peek subscribed the pane', async () => (streamUrls.length > streamsBeforePeek && streamPaneCount(agentA.id) >= 2 ? streamPaneCount(agentA.id) : null), 10_000).catch(() => 0);
  await shot('00-peek-live-pane');
  await page.mouse.move(5, 5);
  const peekClosed = await page.locator('.peek.on').waitFor({ state: 'detached', timeout: 5_000 }).then(() => true, () => false);
  const peekLiveGone = await waitFor('peek xterm disposed', async () => ((await page.locator('.peek .pk-live').count()) === 0 ? true : null), 5_000).then(() => true, () => false);
  const dropped = await waitFor('stream dropped the peek subscription', async () => (streamPaneCount(agentA.id) === 1 ? 1 : null), 15_000).catch(() => streamPaneCount(agentA.id));
  record('peek-live-pane', peekOpened && !!peekLiveText && peekScaled && ["running", "idle"].includes(peekGeometry?.state) && subscribed >= 2 && peekClosed && peekLiveGone && dropped === 1,
    `hovering the orchestrator row opened the peek: ${peekOpened} (state ${peekGeometry?.state}); its live xterm shows the typed code word: ${!!peekLiveText}; scaled ${peekGeometry?.unscaledWidth}px -> ${peekGeometry?.termWidth}px inside a ${peekGeometry?.frameWidth}px frame (scale ${peekGeometry?.scale}), last text row inside the frame: ${peekGeometry?.lastRowInFrame} (blank rows lifted out: ${peekGeometry?.lift}px): ${peekScaled}; stream subscriptions of ${agentA.id} while open: ${subscribed}, after close: ${dropped} (the Plan view's terminal keeps one); closed on leave: ${peekClosed}, xterm disposed: ${peekLiveGone} (00-peek-live-pane.png)`);

  await page.getByRole('button', { name: 'Sleep the orchestrator' }).click({ timeout: 10_000 });
  await page.waitForSelector('.orch-agent .pane-sleeping', { timeout: 20_000 });
  const sleepingText = await page.locator('.orch-agent .pane-sleeping').innerText();
  await shot('01-orchestrator-sleeping');
  // The peek on the sleeping pane: the saved screen as text, no live xterm.
  await peekRow.hover();
  const asleepPeek = await page.locator(`.peek.on[data-pane="${paneA}"][data-state="asleep"]`).waitFor({ timeout: 5_000 }).then(() => true, () => false);
  const asleepText = await page.locator('.peek').innerText().catch(() => '');
  const asleepLive = await page.locator('.peek .pk-live').count();
  await shot('01b-peek-asleep-pane');
  await page.mouse.move(5, 5);
  await page.locator('.peek.on').waitFor({ state: 'detached', timeout: 5_000 }).catch(() => null);
  record('peek-asleep-pane', asleepPeek && asleepText.includes('PELICAN-42') && asleepLive === 0,
    `the peek on the sleeping pane shows state asleep (${asleepPeek}) with the saved screen (code word shown: ${asleepText.includes('PELICAN-42')}) and no live xterm (${asleepLive}) (01b-peek-asleep-pane.png)`);
  const slept = await paneOf(paneA);
  const aliveAfterSleep = (await snap()).agents.some((agent) => agent.pane_id === paneA);
  record('sleep-from-plan-view', slept?.sleeping?.reason === 'requested' && !aliveAfterSleep && /Sleeping/.test(sleepingText) && sleepingText.includes('PELICAN-42') && /Wake/.test(sleepingText),
    `Sleep in the orchestrator header -> pane ${paneA} sleeping (reason ${slept?.sleeping?.reason}), no live agent (${!aliveAfterSleep}); the Plan view shows Sleeping, when and why, Wake and the saved last screen with the earlier input (01-orchestrator-sleeping.png)`);
  record('snapshot-shows-sleeping', /sleeping \(requested at \d+\)/.test(paneLine(paneA)) && paneLine(paneA).includes(planA), `sambl snapshot: "${paneLine(paneA)}"`);

  const beforeWake = agentLog().length;
  const sent = messageTo(DAEMON, planA, 'worker_done: stage one finished, summary in the plan');
  const queued = (await snap()).messages.find((message) => message.body.includes('stage one finished'));
  const woken = await waitFor('orchestrator A woken', () => agentIn(paneA), 20_000).catch(() => null);
  const delivered = await waitFor('message delivered', async () => (await snap()).messages.find((message) => message.id === queued?.id && message.delivered_at), 30_000).catch(() => null);
  await sleep(3000);
  const wokenScreen = woken ? await screenOf(woken.id) : '';
  writeFileSync(path.join(outDir, 'fake-woken-screen.txt'), wokenScreen);
  const header = `[Sambl message ${queued?.id}]`;
  const launches = agentLog().slice(beforeWake);
  await page.waitForSelector('.orch-agent .xterm-rows', { timeout: 20_000 }).catch(() => {});
  await sleep(1500);
  await shot('02-orchestrator-woken-by-message');
  record('wake-on-message', sent.ok && queued?.queued_for === paneA && !!woken && woken.id !== agentA.id && launches.some((line) => line.includes(' mode=resume ')),
    `worker_done to --to orchestrator while asleep -> queued for ${queued?.queued_for}; the daemon relaunched the pane as ${woken?.id} with --resume (${launches.map((line) => line.split(' ').slice(2, 4).join(' ')).join('; ')})`);
  record('woken-keeps-conversation', /resumed conversation/.test(wokenScreen) && wokenScreen.includes('earlier> remember the code word PELICAN-42') && /role=orchestrator/.test(wokenScreen),
    `the resumed agent shows its earlier input and runs as SAMBL_ROLE=orchestrator (fake-woken-screen.txt, 02-orchestrator-woken-by-message.png)`);
  // ConPTY echoes typed input; the fake answers each line it read with `got: <line>`.
  const deliveredCount = wokenScreen.split(`got: ${header}`).length - 1;
  const readyFirst = wokenScreen.indexOf('resumed conversation') < wokenScreen.indexOf(header);
  record('queued-message-once-after-ready', !!delivered && deliveredCount === 1 && readyFirst,
    `${header} typed ${deliveredCount} time(s), after the resumed agent printed its history (${readyFirst}); MessageDelivered at ${delivered?.delivered_at}`);
  const again = sb(['pane', 'wake', '--pane', paneA]);
  record('wake-awake-is-noop', again.ok && (await snap()).agents.filter((agent) => agent.pane_id === paneA).length === 1, `sambl pane wake on an awake pane -> ${again.ok ? 'ok, nothing relaunched' : again.out}`);

  // ---------------------------------------------------------------- 2. Archive puts the orchestrator to sleep
  log('scenario 2: archive');
  const archived = sb(['plan', 'archive', '--run', planA]);
  const archivedPane = await waitFor('archived pane asleep', async () => (await paneOf(paneA))?.sleeping, 10_000).catch(() => null);
  record('archive-sleeps-orchestrator', archived.ok && archivedPane?.reason === 'archived' && !(await agentIn(paneA)),
    `sambl plan archive -> ${archived.ok ? 'ok' : archived.out}; orchestrator asleep with reason ${archivedPane?.reason}, screen kept (${(archivedPane?.screen ?? '').split('\n').length} lines); "${paneLine(paneA)}"`);

  // ---------------------------------------------------------------- 3. No transcript -> wakes fresh (CLI and Plan view)
  // Since f4c72d8 a Claude pane that never took a prompt has nothing to resume, so a wake starts a new
  // conversation in the same pane instead of refusing (its queued messages used to wait forever).
  log('scenario 3: no transcript, wakes fresh');
  const planB = await createPlan(DAEMON, 'Beta plan', REPO);
  const paneB = await spawnOrchestrator(DAEMON, planB);
  const firstB = await waitFor('orchestrator B live', () => agentIn(paneB), 20_000);
  const sleepB = sb(['pane', 'sleep', '--pane', paneB]);
  const bSleep = (await paneOf(paneB))?.sleeping;
  const launchesBeforeWake = agentLog().length;
  const wokeB = sb(['pane', 'wake', '--pane', paneB]);
  const freshCli = await waitFor('orchestrator B woken fresh', () => agentIn(paneB), 20_000).catch(() => null);
  const cliLaunch = agentLog().slice(launchesBeforeWake).at(-1) ?? '';
  record('no-transcript-wakes-fresh', sleepB.ok && !bSleep?.cannot_resume && wokeB.ok && !!freshCli && freshCli.id !== firstB.id && / mode=fresh /.test(cliLaunch) && !(await paneOf(paneB))?.sleeping,
    `an orchestrator that never got input has no transcript: asleep without a cannot-resume reason (${JSON.stringify(bSleep?.cannot_resume ?? null)}); sambl pane wake -> ${wokeB.ok ? 'ok' : wokeB.out.split('\n')[0]}; a new conversation started in the same pane (${cliLaunch.split(' ').slice(2, 4).join(' ')}); "${paneLine(paneB)}"`);
  // The same from the Plan view: its sleep card's Wake.
  sb(['pane', 'sleep', '--pane', paneB]);
  await waitFor('B asleep again', async () => (await paneOf(paneB))?.sleeping, 10_000);
  await openPlan(planB);
  await page.waitForSelector('.orch-agent .pane-sleeping', { timeout: 20_000 });
  const cannotShown = await page.locator('.orch-agent .sleep-cannot').count();
  await shot('03-no-transcript-sleeping');
  const wakeBtn = page.locator('.orch-agent .pane-sleeping button', { hasText: /^Wake/ }).first();
  const offered = await wakeBtn.isVisible();
  const launchesBeforeUi = agentLog().length;
  await wakeBtn.click();
  const fresh = await waitFor('new orchestrator', async () => { const agent = await agentIn(paneB); return agent && agent.id !== freshCli?.id ? agent : null; }, 20_000).catch(() => null);
  await page.waitForSelector('.orch-agent .xterm-rows', { timeout: 20_000 }).catch(() => {});
  await sleep(1500);
  await shot('04-new-orchestrator-started');
  const bPane = await paneOf(paneB);
  const uiLaunch = agentLog().slice(launchesBeforeUi).at(-1) ?? '';
  record('wake-fresh-from-plan-view', offered && cannotShown === 0 && !!fresh && !bPane?.sleeping && bPane?.title === 'orchestrator · claude' && / mode=fresh /.test(uiLaunch),
    `the Plan view showed the sleep card with Wake and no Cannot resume (03); Wake started a fresh conversation in the same pane ${paneB} with the same title (${uiLaunch.split(' ').slice(2, 4).join(' ')}) (04)`);

  // ---------------------------------------------------------------- 4. Restart: everything asleep, only what is needed wakes
  log('scenario 4: restart');
  sb(['session', 'send', '--agent', fresh.id, '--text', 'note for beta: BETA-7']);
  const planC = await createPlan(DAEMON, 'Gamma plan', REPO);
  const add = sb(['plan', 'add', '--run', planC, '--kind', 'implementor', '--title', 'Long work', '--spec', 'Keep working.']);
  const attempt = await waitFor('worker running', async () => (await snap()).attempts.find((candidate) => candidate.run_id === planC && candidate.status === 'running' && candidate.agent_id), 60_000).catch(() => null);
  const workerPane = attempt ? `pane-${attempt.id}` : null;
  const planD = await createPlan(DAEMON, 'Delta plan', REPO);
  const paneD = await spawnOrchestrator(DAEMON, planD);
  const agentD = await waitFor('orchestrator D live', () => agentIn(paneD), 20_000);
  sb(['session', 'send', '--agent', agentD.id, '--text', 'delta remembers OSPREY-9']);
  await waitFor('D echoed', async () => (await screenOf(agentD.id)).includes('got: delta remembers OSPREY-9'), 15_000);
  // Beta's orchestrator sleeps with a report queued for it when the daemon goes down.
  await waitFor('B echoed', async () => (await screenOf(fresh.id)).includes('BETA-7'), 15_000);
  // Live screens are saved every 30 s: wait for one save of D.
  const screensDir = path.join(DATA, 'journals');
  await sleep(31_000);
  sb(['pane', 'sleep', '--pane', paneB]);
  const pendingSend = messageTo(DAEMON, planB, 'worker_done: beta stage finished');
  // The daemon dies first, as in a crash. Killing its tree could end the worker a moment
  // earlier, and a daemon still alive then records that exit as a failed attempt.
  killDaemonOnly(PORT);
  const restartedAt = Date.now();
  await waitFor('daemon down', async () => { try { await snap(); return false; } catch { return true; } }, 10_000);
  for (const p of fakeProcesses()) killTree(p.ProcessId);
  startDaemon({ port: PORT, repo: REPO, data: DATA, logName: 'daemon.log' });
  await waitFor('daemon back', async () => (await snap()).cursor !== undefined, 30_000);
  const atOpen = await snap();
  const agentPanes = atOpen.panes.filter((pane) => pane.restart && /claude|omp/.test(pane.restart.profile.binary));
  // The queued wakes (the running worker, then Beta) may already have started when this is read.
  const expectedWakes = [workerPane, paneB];
  record('restart-all-asleep', agentPanes.length >= 4 && agentPanes.every((pane) => pane.sleeping || expectedWakes.includes(pane.id)) && atOpen.agents.every((agent) => expectedWakes.includes(agent.pane_id)),
    `after the restart every agent pane was asleep, or being woken from the queue, at first sight: ${agentPanes.map((pane) => `${pane.id}=${pane.sleeping ? pane.sleeping.reason : 'awake'}`).join(', ')} (add ${add.ok ? 'ok' : add.out}; pending send ${pendingSend.ok ? 'ok' : pendingSend.out})`);
  const workerBack = workerPane ? await waitFor('worker relaunched', async () => { const s = await snap(); const a = s.attempts.find((candidate) => candidate.id === attempt.id); return a?.status === 'running' && s.agents.some((agent) => agent.id === a.agent_id) ? a : false; }, 60_000).catch(() => null) : null;
  const betaDelivered = await waitFor('queued report delivered', async () => (await snap()).messages.find((message) => message.body === 'worker_done: beta stage finished' && message.delivered_at), 60_000).catch(() => null);
  await sleep(8_000);
  const after = await snap();
  const betaAgent = after.agents.find((agent) => agent.pane_id === paneB);
  const betaScreen = betaAgent ? await screenOf(betaAgent.id) : '';
  const launchesAfter = agentLog().map((line) => line.split(' ')).filter(([at]) => Number(at) >= restartedAt);
  const gaps = launchesAfter.slice(1).map(([at], i) => Number(at) - Number(launchesAfter[i][0]));
  record('restart-wakes-running-worker', !!workerBack && workerBack.id === attempt.id && after.agents.some((agent) => agent.pane_id === workerPane),
    `the worker of running ${attempt?.id} was relaunched into the same attempt (${workerBack ? `agent ${workerBack.agent_id}` : 'not relaunched'})`);
  record('restart-wakes-orchestrator-with-message', !!betaDelivered && !!betaAgent && betaScreen.includes('earlier> note for beta: BETA-7') && betaScreen.split(`got: [Sambl message ${betaDelivered.id}]`).length === 2,
    `Beta's orchestrator had a worker_done queued: woken with its conversation, the report typed once (${betaDelivered?.delivered_at ? 'delivered' : 'not delivered'})`);
  const stillAsleep = [paneA, paneD].map((id) => after.panes.find((pane) => pane.id === id)).filter((pane) => pane?.sleeping);
  record('restart-leaves-the-rest-asleep', stillAsleep.length === 2 && launchesAfter.length === 2,
    `archived Alpha and idle Delta stayed asleep (${stillAsleep.map((pane) => `${pane.id}: ${pane.sleeping.reason}`).join(', ')}); ${launchesAfter.length} agents launched after the restart (${launchesAfter.map((f) => `${f[3]} ${f[5]}`).join('; ')}), ${gaps.length ? `${gaps.join(' ms, ')} ms apart` : 'one'}`);
  record('restart-paced', gaps.every((gap) => gap >= 1_500), `wakes after a restart start at least the 2 s stagger apart (launch gaps: ${gaps.join(', ') || 'n/a'} ms)`);

  // Delta after the restart: its saved screen, then Wake.
  await openPlan(planD);
  await page.waitForSelector('.orch-agent .pane-sleeping', { timeout: 20_000 });
  const dText = await page.locator('.orch-agent .pane-sleeping').innerText();
  await shot('05-asleep-after-restart');
  record('saved-screen-after-restart', /the daemon restarted/.test(dText) && dText.includes('OSPREY-9'),
    `Delta's orchestrator shows Sleeping because the daemon restarted, with the screen saved before the restart (05); saved screens in ${screensDir}: ${listDir(screensDir).filter((name) => name.endsWith('.screens')).join(', ')}`);
  await page.getByRole('button', { name: 'Wake' }).click();
  const dAgent = await waitFor('Delta woken', () => agentIn(paneD), 20_000).catch(() => null);
  await page.waitForSelector('.orch-agent .xterm-rows', { timeout: 20_000 }).catch(() => {});
  const dScreen = dAgent ? await waitFor('Delta resumed', async () => { const t = await screenOf(dAgent.id); return t.includes('earlier> delta remembers OSPREY-9') ? t : false; }, 15_000).catch(() => '') : '';
  await sleep(1500);
  await shot('06-woken-from-plan-view');
  record('wake-from-plan-view', !!dAgent && !!dScreen, `Wake in the Plan view resumed Delta's conversation in the same pane (06)`);

  // ---------------------------------------------------------------- 5. Idle sleep (1 minute plan override)
  log('scenario 5: idle sleep');
  const deltaRun = (await snap()).runs.find((run) => run.id === planD);
  const set = await rpcAt(DAEMON, { kind: 'run-set-settings', run_id: planD, settings: { ...deltaRun.settings, orchestrator_idle_sleep_minutes: 1 } });
  const idleStart = Date.now();
  const idle = await waitFor('idle sleep', async () => { const p = await paneOf(paneD); return p?.sleeping?.reason === 'idle' ? p.sleeping : false; }, 200_000, 2_000).catch(() => null);
  record('idle-sleep', set.ok && !!idle && !(await agentIn(paneD)),
    `with the plan's orchestrator idle sleep set to 1 minute, Delta's woken orchestrator went to sleep ${idle ? `after ${Math.round((Date.now() - idleStart) / 1000)} s` : 'never (200 s)'} with reason ${idle?.reason}`);
  await page.waitForSelector('.orch-agent .pane-sleeping', { timeout: 20_000 }).catch(() => {});
  await shot('07-idle-asleep');
  record('no-page-errors', pageErrors.length === 0, pageErrors.length ? pageErrors.join(' | ') : 'none');
} catch (error) {
  record('fake-agent-scenarios', false, error instanceof Error ? error.stack ?? error.message : String(error));
} finally {
  stopDaemon(PORT);
  for (const p of fakeProcesses()) killTree(p.ProcessId);
}

// ---------------------------------------------------------------- real Claude Code
const realClaude = process.env.SAMBL_E2E_REAL_CLAUDE !== '0' && (() => { try { execFileSync('where', ['claude'], { stdio: 'ignore' }); return true; } catch { return false; } })();
let realSid = null;
if (!realClaude) {
  record('real-claude', true, 'skipped: SAMBL_E2E_REAL_CLAUDE=0 or no claude on PATH');
} else {
  log('scenario 6: real Claude Code');
  const realPage = await context.newPage();
  try {
    gitInit(REAL_REPO, 'real claude sleep e2e');
    startDaemon({ port: REAL_PORT, repo: REAL_REPO, data: path.join(SCRATCH, 'data-real'), real: true, logName: 'daemon-real.log' });
    await waitFor('real daemon', async () => (await snapAt(REAL)).cursor !== undefined, 30_000);
    const plan = await createPlan(REAL, 'Real sleep plan', REAL_REPO);
    const pane = await spawnOrchestrator(REAL, plan);
    const agent = await waitFor('real orchestrator', () => agentIn(pane, REAL), 30_000);
    realSid = (await paneOf(pane, REAL)).restart.profile.native_session.value;
    const ready = /shift\+tab|for shortcuts|\? for/i;
    const first = await waitFor('claude started', async () => { const t = await screenOf(agent.id, REAL); return /trust this folder|for shortcuts|shift\+tab/i.test(t) ? t : false; }, 90_000, 1000);
    if (/trust this folder/i.test(first)) {
      // The daemon answers the trust prompt in workspace folders (docs/c4.md, "Claude Code folder
      // trust"); press the keys only if it has not after 20 s.
      const promptUp = async () => ready.test((await screenOf(agent.id, REAL)).split(/trust this folder/i).pop());
      const answered = await waitFor('daemon answers the trust prompt', promptUp, 20_000, 1000).then(() => true, () => false);
      if (!answered) {
        await rpcAt(REAL, { kind: 'session-send', agent_id: agent.id, text: '\x1b[B', raw: true, trace_id: 'e2e' });
        await sleep(500);
        await rpcAt(REAL, { kind: 'session-send', agent_id: agent.id, text: '\r', raw: true, trace_id: 'e2e' });
        await waitFor('claude prompt', promptUp, 60_000, 1000);
      }
    }
    await sleep(2000);
    sbAt(REAL, ['session', 'send', '--agent', agent.id, '--text', 'Remember this code word for later: PELICAN-42. Reply with just OK. Do not run any tools or sambl commands.']);
    // Claude marks its replies with a bullet; the prompt itself says OK too.
    await waitFor('claude OK', async () => /●\s*OK\b/.test(await screenOf(agent.id, REAL)), 120_000, 2000);
    await waitFor('transcript', () => listDir(path.join(os.homedir(), '.claude', 'projects')).some((d) => existsSync(path.join(os.homedir(), '.claude', 'projects', d, `${realSid}.jsonl`))), 30_000, 1000);
    await sleep(3000);
    const sleepCmd = sbAt(REAL, ['pane', 'sleep', '--pane', pane]);
    const gone = await waitFor('claude stopped', () => claudeWith(realSid).length === 0, 20_000, 1000).catch(() => false);
    const asleep = (await paneOf(pane, REAL))?.sleeping;
    writeFileSync(path.join(outDir, 'real-claude-sleeping-screen.txt'), asleep?.screen ?? '');
    await openPlan(plan, REAL, realPage);
    await realPage.waitForSelector('.orch-agent .pane-sleeping', { timeout: 20_000 }).catch(() => {});
    await shot('08-real-claude-sleeping', realPage);
    record('real-claude-sleeps', sleepCmd.ok && gone && asleep?.reason === 'requested' && !asleep?.cannot_resume && (asleep?.screen ?? '').includes('PELICAN-42'),
      `sambl pane sleep stopped Claude (${gone ? 'no claude process left' : 'still running'}); the pane keeps session ${realSid} and its last screen shows the earlier exchange (08, real-claude-sleeping-screen.txt)`);

    const sent = messageTo(REAL, plan, 'worker_done: the build stage finished. To acknowledge, reply here in this conversation with only the code word I asked you to remember earlier. Do not run any tools or sambl commands.');
    const resumed = await waitFor('claude --resume', () => claudeWith(realSid).find((p) => /--resume/.test(p.CommandLine)), 60_000, 1000).catch(() => null);
    const woken = await waitFor('real orchestrator woken', () => agentIn(pane, REAL), 60_000).catch(() => null);
    const message = await waitFor('delivered', async () => (await snapAt(REAL)).messages.find((m) => m.message_type === 'worker_done' && m.delivered_at), 120_000, 1000).catch(() => null);
    const header = message ? `[Sambl message ${message.id}]` : '[Sambl message';
    const answered = woken ? await waitFor('code word answer', async () => { const t = await screenOf(woken.id, REAL); const at = t.lastIndexOf(header); return at >= 0 && /PELICAN-42/.test(t.slice(at + header.length)) ? t : false; }, 180_000, 2000).catch(() => '') : '';
    const screen = woken ? await screenOf(woken.id, REAL) : '';
    writeFileSync(path.join(outDir, 'real-claude-woken-screen.txt'), screen);
    await realPage.waitForSelector('.orch-agent .xterm-rows', { timeout: 20_000 }).catch(() => {});
    await sleep(2000);
    await shot('09-real-claude-woken-answers', realPage);
    const earlier = screen.indexOf('Remember this code word');
    record('real-claude-wakes-with-conversation', sent.ok && !!resumed && earlier >= 0 && earlier < screen.indexOf(header),
      `worker_done to the sleeping orchestrator -> relaunched with "${(resumed?.CommandLine.match(/--resume \S+/) ?? ['(none)'])[0]}"; the woken screen shows the earlier conversation above the delivered message (09, real-claude-woken-screen.txt)`);
    // Claude's TUI repaints, so the screen may show a line more than once; the journal counts deliveries.
    const deliveries = (await snapAt(REAL)).messages.filter((m) => m.message_type === 'worker_done' && m.delivered_at).length;
    record('real-claude-gets-queued-message', !!message && !!answered && deliveries === 1,
      `the queued worker_done was typed in once after Claude was ready (${message?.delivered_at ? 'MessageDelivered' : 'never delivered'}) and Claude answered it with the code word from before it slept (${answered ? 'PELICAN-42' : 'no answer in 180 s'})`);
  } catch (error) {
    record('real-claude', false, error instanceof Error ? error.stack ?? error.message : String(error));
  } finally {
    await realPage.close().catch(() => {});
    stopDaemon(REAL_PORT);
    if (realSid) for (const p of claudeWith(realSid)) killTree(p.ProcessId);
  }
}

await browser.close();
server.close();
writeFileSync(path.join(outDir, 'e2e-results.json'), `${JSON.stringify({ ports: [PORT, REAL_PORT], results, commands }, null, 2)}\n`);
// Real-claude transcripts of this scratch run live in the user's ~/.claude/projects; drop only ours.
for (const dir of listDir(path.join(os.homedir(), '.claude', 'projects')).filter((d) => /sambl-pane-sleep-e2e/i.test(d))) {
  rmSync(path.join(os.homedir(), '.claude', 'projects', dir), { recursive: true, force: true });
}
if (!process.env.SAMBL_E2E_KEEP) rmSync(SCRATCH, { recursive: true, force: true });
const failed = results.filter((r) => !r.pass);
console.log(`${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
