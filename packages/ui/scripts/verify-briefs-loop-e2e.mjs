// End-to-end check of the Briefs loop (plan run-18001) on desktop and phone, against an isolated
// daemon with fake agents (never :4499) and a real browser: the desktop UI at 1440x900 on the
// loopback listener, the phone app in Playwright mobile emulation (Pixel 7) on the remote
// listener, paired through a real pairing link. No real phone and no real Claude Code: the
// real-phone and real-Claude checks are listed in docs/verification/briefs-loop/REPORT.md.
// Run after `cargo build -p sambl-daemon -p sambl-cli` and `pnpm --filter sambl-ui build`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-briefs-loop-e2e.mjs
// Its daemon listens on SAMBL_E2E_PORT (default 4721) and its remote listener on PORT+1;
// scratch lives in %TEMP%/sambl-briefs-loop-e2e. About 8 minutes (one live 1-minute escalation).
// SAMBL_E2E_ONLY=s1,s9 runs only those scenarios (setup always runs).
//
// Scenarios (ids in results.json; the REPORT maps them to the stage's list):
//   s1  worker choice brief -> orchestrator (injected commands) -> escalate -> push decided for a
//       backgrounded device -> answered on the phone -> waiting CLI gets it; second brief answered on
//       the phone is typed into the worker's session; desktop surfaces clear; the worker finishes.
//   s1b auto-escalation after brief_escalation_minutes (1) with no orchestrator action.
//   s2  a worker brief the orchestrator answers never reaches the user (phone, desktop, push).
//   s3  timeout with default resolves (answered_by timeout, CLI proceeds); no default keeps waiting.
//   s3b a paused plan holds a timeout; resuming lets it fall due.
//   s4  permission brief (sambl brief permission, the hook's own CLI) answered on the phone with
//       Allow once / Always allow / Deny + note, and from the desktop pane banner; a timeout prints
//       nothing (the terminal prompt takes over); skip-permissions on registers no hook.
//   s5  orchestrator proposes stages -> "Accept N proposed stages?" accepted on the phone -> it runs;
//       with auto-accept on no proposal brief is raised.
//   s6  worker done -> fyi done brief -> "Propose follow-up" on the phone -> orchestrator message.
//   s7  mermaid brief renders and answers on the phone; sandboxed html brief answers through its
//       postMessage bridge and cannot fetch the daemon (loopback or remote).
//   s8  phone terminal viewer: read-only for a phone-role device; with terminal input, a typed line
//       and Ctrl+C reach the agent.
//   s9  security: unpaired, revoked and wrong-host requests refused; phone role cannot type raw input,
//       launch agents or start sessions.
//   s10 one brief answered on two devices at once: one wins; the other card says so and leaves, its History
//       row says "already answered elsewhere".
//   s11 brief from a plan-less session goes straight to the user; its answer is typed into the session.
//   s12 an answer to a sleeping agent (a session's: a running worker's pane cannot sleep) wakes its
//       pane and is delivered.
//   s13 base-branch brief (a repo on a detached HEAD, with main and develop) resolved from the phone.
//   s14 land the plan from the phone (LandDialog preview + confirm); the base branch gets the commit.
//   s15 answered and dismissed cards leave the phone and the open desktop drawer after ~1.5 s; Dismiss -> History -> Restore.
// Output: docs/verification/briefs-loop/ (VERIFY_OUT=<dir> writes elsewhere): results.json,
// screenshots (desktop-*.png, phone-*.png) and the commands it ran.
import { chromium, devices } from 'playwright-core';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, openSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer, request as httpRequest } from 'node:http';
import { createECDH, randomBytes } from 'node:crypto';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch, authHeaders, freePort, uiQuery } from './lib/daemon-auth.mjs';
import { markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const DIST = path.resolve(root, 'dist');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/briefs-loop');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4721);
const REMOTE_PORT = PORT + 1;
if (PORT === 4499 || REMOTE_PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const REMOTE = `http://127.0.0.1:${REMOTE_PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const TEMP = process.env.TEMP ?? process.env.TMP;
const SCRATCH = path.join(TEMP, 'sambl-briefs-loop-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const ARGV = path.join(SCRATCH, 'argv');
const CLAUDE_CFG = path.join(SCRATCH, 'claude-config');
const REPO = path.join(SCRATCH, 'shop');
const REPO2 = path.join(SCRATCH, 'billing');
const DATA = path.join(SCRATCH, 'data');
const WT_ROOT = path.join(SCRATCH, 'wt');
const DAEMON_LOG = path.join(SCRATCH, 'daemon.log');
// The desktop page's static server port is picked up front: the daemon must list its origin in
// SAMBL_ALLOWED_ORIGINS. The phone app is served by the remote listener itself (same origin, device auth).
const UI_ORIGIN = `http://127.0.0.1:${await freePort()}`;
const ONLY = new Set((process.env.SAMBL_E2E_ONLY ?? '').split(',').map((s) => s.trim()).filter(Boolean));
const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
mkdirSync(outDir, { recursive: true });
if (!existsSync(path.join(DIST, 'index.html'))) throw new Error(`no UI build at ${DIST}: run pnpm --filter sambl-ui build first`);

const results = [];
const record = (id, pass, detail) => {
  results.push({ id, pass: !!pass, detail });
  console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (line) => console.log(`[${new Date().toISOString().slice(11, 19)}] ${line}`);
const wanted = (id) => !ONLY.size || ONLY.has(id);

// ---------------------------------------------------------------- processes
const psJson = (script) => {
  const out = execFileSync('powershell', ['-NoProfile', '-Command', `${script} | ConvertTo-Json -Compress`], { encoding: 'utf8' }).trim();
  if (!out) return [];
  const value = JSON.parse(out);
  return Array.isArray(value) ? value : [value];
};
const daemonPids = () => psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${PORT}*' } | Select-Object ProcessId`).map((p) => p.ProcessId);
const fakeAgents = () => psJson(`Get-CimInstance Win32_Process | Where-Object { ($_.Name -eq 'claude.exe' -or $_.Name -eq 'omp.exe') -and $_.ExecutablePath -like '*sambl-briefs-loop-e2e*' } | Select-Object ProcessId`);
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* already gone */ } };
const stopDaemon = () => { for (const pid of daemonPids()) killTree(pid); for (const p of fakeAgents()) killTree(p.ProcessId); };
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_') && !key.startsWith('CLAUDE_CODE') && key !== 'CLAUDECODE'));

/**
 * A fake Claude Code / omp: records argv and Sambl ids in E2E_ARGV_DIR (fields split by U+001E),
 * prints "got: <line>" for every typed line, keeps a transcript under CLAUDE_CONFIG_DIR once it
 * has one so the daemon can resume it (--resume), and dies on Ctrl+C like a console program.
 * After its ready line and after each echo it prints an idle, empty input box: the daemon types
 * messages, notices and non-raw session-send lines only into a pane that shows one.
 */
const FAKE_AGENT = `use std::io::{BufRead, Write};
/// The input box the daemon types into: Claude Code's ruled box with
/// its prompt marker (omp's "claude" composer looks the same).
const SAMBL_BOX: &str = "\\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\r\\n\\u{276F} \\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}";
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Ok(dir) = std::env::var("E2E_ARGV_DIR") {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let mut text = String::new();
        for key in ["SAMBL_RUN_ID", "SAMBL_AGENT_ID", "SAMBL_ATTEMPT_ID"] {
            text.push_str(&format!("{}={}\\u{1e}", key, std::env::var(key).unwrap_or_default()));
        }
        for arg in &args { text.push_str(arg); text.push('\\u{1e}'); }
        let _ = std::fs::write(format!("{}/{}-{}.txt", dir, nanos, std::process::id()), text);
    }
    let find = |flag: &str| args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone());
    let (mode, sid) = match (find("--resume"), find("--session-id")) {
        (Some(id), _) => ("resume", Some(id)),
        (None, Some(id)) => ("fresh", Some(id)),
        _ => ("none", None),
    };
    let transcript = sid.as_ref().and_then(|id| std::env::var("CLAUDE_CONFIG_DIR").ok().map(|dir| std::path::Path::new(&dir).join("projects").join("fake-e2e").join(format!("{id}.jsonl"))));
    let mut out = std::io::stdout();
    let _ = write!(out, "fake agent ready mode={}\\r\\n{SAMBL_BOX}", mode);
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim().to_string();
        if line.is_empty() { continue; }
        if let Some(t) = &transcript {
            let _ = std::fs::create_dir_all(t.parent().unwrap());
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(t) { let _ = writeln!(f, "{}", line); }
        }
        let mut shown: String = line.chars().take(200).collect();
        if line.chars().count() > 200 { shown.push_str("..."); }
        let _ = write!(out, "got: {}\\r\\n{SAMBL_BOX}", shown);
        let _ = out.flush();
    }
    loop { std::thread::park(); }
}
`;
function launches() {
  if (!existsSync(ARGV)) return [];
  return readdirSync(ARGV).sort().map((file) => {
    const parts = readFileSync(path.join(ARGV, file), 'utf8').split('\u001e');
    const env = Object.fromEntries(parts.slice(0, 3).map((kv) => [kv.slice(0, kv.indexOf('=')), kv.slice(kv.indexOf('=') + 1)]));
    const args = parts.slice(3, -1);
    return { file, run: env.SAMBL_RUN_ID, agent: env.SAMBL_AGENT_ID, attempt: env.SAMBL_ATTEMPT_ID, args, text: args.join('\n') };
  });
}

function startDaemon() {
  const env = cleanEnv();
  const pathKey = Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH';
  env[pathKey] = `${FAKEBIN};C:\\Windows\\System32;${env[pathKey]}`;
  Object.assign(env, {
    SAMBL_DATA_DIR: DATA, SAMBL_ALLOWED_ORIGINS: UI_ORIGIN, SAMBL_CLAUDE_BIN: path.join(FAKEBIN, 'claude.exe'), SAMBL_WORKTREE_ROOT: WT_ROOT,
    SAMBL_UI_DIR: DIST, E2E_ARGV_DIR: ARGV, CLAUDE_CONFIG_DIR: CLAUDE_CFG,
    // Fake agents: the machine's free memory must not hold dispatch (memory-aware dispatch).
    SAMBL_TEST_FREE_MEMORY_MB: '262144',
  });
  const out = openSync(DAEMON_LOG, 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { cwd: REPO, env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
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
const settle = (promise) => promise.then((value) => value, () => null);

/**
 * JSON-RPC to the loopback daemon (its daemon-token), or to the remote listener with a device
 * token. The remote listener never gets the loopback token: without `token` it is sent no auth.
 */
async function rpc(params, { base = DAEMON, token } = {}) {
  let headers = { 'content-type': 'application/json' };
  if (token) headers.authorization = `Bearer ${token}`;
  else if (base === DAEMON) headers = authHeaders(DATA, headers);
  const res = await fetch(`${base}/cmd`, { method: 'POST', headers, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const text = await res.text();
  let body = null;
  try { body = JSON.parse(text); } catch { /* not json */ }
  if (res.status !== 200 || !body) return { ok: false, status: res.status, error: text };
  return body.error ? { ok: false, status: res.status, error: JSON.stringify(body.error) } : { ok: true, status: res.status, result: body.result };
}
const must = async (params, opts) => {
  const r = await rpc(params, opts);
  if (!r.ok) throw new Error(`${params.kind}: ${r.error}`);
  return r.result;
};
const snap = async () => (await authFetch(DATA)(`${DAEMON}/snapshot?full=1`)).json();
const briefOf = async (id) => (await snap()).briefs.find((brief) => brief.id === id);
const tailOf = async (agentId) => {
  const r = await must({ kind: 'session-tail', agent_id: agentId, max_bytes: 65_536 });
  return { alive: r.alive, text: String(r.tail ?? '').replace(/\x1b\[(\d*)C/g, (_, n) => ' '.repeat(Number(n || 1))).replace(/\x1b\[[0-9;?]*[ -/]*[@-~]/g, '').replace(/\x1b\][^\x07]*\x07/g, '') };
};
const daemonLog = () => (existsSync(DAEMON_LOG) ? readFileSync(DAEMON_LOG, 'utf8') : '');

const commands = [];
/** The CLI against the test daemon, optionally as an agent (SAMBL_* ids); SAMBL_DATA_DIR lets it find the daemon's token. */
function sb(args, env = {}, input) {
  commands.push(`${Object.entries(env).map(([k, v]) => `${k}=${v}`).join(' ')} sambl ${args.join(' ')}`.trim());
  try {
    const out = execFileSync(path.join(BIN, 'sambl.exe'), args, { env: { ...cleanEnv(), SAMBL_DAEMON_URL: DAEMON, SAMBL_DATA_DIR: DATA, ...env }, encoding: 'utf8', input, stdio: [input == null ? 'ignore' : 'pipe', 'pipe', 'pipe'] });
    return { ok: true, out: out.trim() };
  } catch (error) {
    return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() };
  }
}
/** The CLI in the background (a waiting `brief ask --wait`, a permission hook). */
function sbAsync(args, env = {}, input) {
  commands.push(`(background) ${Object.entries(env).map(([k, v]) => `${k}=${v}`).join(' ')} sambl ${args.join(' ')}`.trim());
  const child = spawn(path.join(BIN, 'sambl.exe'), args, { env: { ...cleanEnv(), SAMBL_DAEMON_URL: DAEMON, SAMBL_DATA_DIR: DATA, ...env }, windowsHide: true });
  let stdout = '';
  let stderr = '';
  child.stdout.on('data', (d) => { stdout += d; });
  child.stderr.on('data', (d) => { stderr += d; });
  if (input != null) child.stdin.end(input); else child.stdin.end();
  const done = new Promise((resolve) => child.on('close', (code) => resolve({ code, stdout: stdout.trim(), stderr: stderr.trim() })));
  return { child, done, stderr: () => stderr, briefId: () => (stderr.match(/brief (brief-[\w-]+)/) ?? [])[1] };
}
const git = (cwd, ...args) => execFileSync('git', ['--no-optional-locks', ...args], { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
function initRepo(dir, branches = []) {
  mkdirSync(dir, { recursive: true });
  git(dir, 'init', '-q', '-b', 'main');
  git(dir, 'config', 'user.name', 'briefs-e2e');
  git(dir, 'config', 'user.email', 'briefs-e2e@example.invalid');
  git(dir, 'config', 'core.autocrlf', 'false');
  writeFileSync(path.join(dir, 'README.md'), `# ${path.basename(dir)}\n`);
  git(dir, 'add', '.');
  git(dir, 'commit', '-q', '-m', 'init');
  for (const branch of branches) git(dir, 'branch', branch);
}

// ---------------------------------------------------------------- static UI for the desktop page
const MIME = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml', '.png': 'image/png', '.webmanifest': 'application/manifest+json', '.json': 'application/json' };
const server = createServer(async (req, res) => {
  let p = decodeURIComponent(new URL(req.url, 'http://x').pathname);
  if (p === '/' || !path.extname(p)) p = '/index.html'; // SPA fallback: /brief/<id>
  try {
    const data = await readFile(path.join(DIST, p.slice(1)));
    res.writeHead(200, { 'content-type': MIME[path.extname(p)] ?? 'application/octet-stream' });
    res.end(data);
  } catch { res.writeHead(404); res.end(); }
});
await new Promise((r) => server.listen(Number(new URL(UI_ORIGIN).port), '127.0.0.1', r));
const STATIC = UI_ORIGIN;

// ---------------------------------------------------------------- setup
log(`scratch ${SCRATCH}, daemon ${DAEMON}, remote ${REMOTE}, binaries from ${BIN_SRC}`);
stopDaemon();
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, ARGV, WT_ROOT, CLAUDE_CFG]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'claude.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'claude.exe'), path.join(FAKEBIN, 'omp.exe'));
initRepo(REPO);
initRepo(REPO2, ['develop', 'release/1.0']);
startDaemon();
await waitFor('daemon', async () => (await snap()).cursor !== undefined, 30_000);

const browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
const pageErrors = [];
// s7's html brief probes the daemon from its sandboxed frame on purpose; the frame's CSP blocking
// those fetches is the expected result, reported under s7-html-csp-blocks rather than as page errors.
const PROBE_URLS = [`${DAEMON}/snapshot`, `${REMOTE}/snapshot`];
const cspBlocks = [];
const expectedCspBlock = (text) => /Content Security Policy/.test(text) && PROBE_URLS.some((url) => text.includes(url));
const watch = (page, name) => {
  page.on('pageerror', (error) => pageErrors.push(`${name}: ${error.message}`));
  page.on('console', (msg) => {
    if (msg.type() !== 'error' || /Failed to load resource|ERR_|net::/.test(msg.text())) return;
    if (expectedCspBlock(msg.text())) cspBlocks.push(`${name}: ${msg.text()}`); else pageErrors.push(`${name} console: ${msg.text()}`);
  });
};
const shot = async (page, name) => { try { await page.screenshot({ path: path.join(outDir, `${name}.png`) }); } catch (error) { log(`screenshot ${name} failed: ${error.message}`); } };

const SETTINGS = { granularity: 'balanced', worker_assignment: 'fresh', start_policy: 'auto', worktree_policy: 'isolated', keep_completed_workers: false, agent_cli: 'claude' };
const setGlobal = async (patch) => must({ kind: 'settings-set', settings: { ...(await snap()).settings, ...patch } });
async function createPlan(title, rootDir = REPO, extra = []) {
  const made = sb(['plan', 'create', '--title', title, '--root', rootDir, ...extra]);
  const id = made.ok ? (made.out.match(/\b(run-\d+)\b/) ?? [])[1] : null;
  if (!id) throw new Error(`plan create ${title}: ${made.out}`);
  await must({ kind: 'run-set-settings', run_id: id, settings: SETTINGS });
  return id;
}
/** The orchestrator pane the desktop UI would start (a fake claude). */
async function spawnOrchestrator(runId) {
  const paneId = `pane-orch-${runId}`;
  await must({ kind: 'agent-spawn', run_id: runId, pane_id: paneId, profile: { name: 'orchestrator · claude', binary: 'claude', args: [], profile: '' } });
  return waitFor(`orchestrator of ${runId}`, async () => (await snap()).agents.find((agent) => agent.pane_id === paneId), 20_000);
}
async function addStage(runId, title, extra = {}) {
  await must({ kind: 'plan-add-stage', run_id: runId, stage_kind: 'implementor', title, spec: `${title} (briefs e2e)`, after: null, as_proposed: false, parallel_group: null, repos: [], ...extra });
  return waitFor(`stage ${title}`, async () => {
    const s = await snap();
    const run = s.runs.find((r) => r.id === runId);
    return s.stages.find((stage) => stage.title === title && run.pipeline.stages.includes(stage.id));
  });
}
const attemptOf = async (runId, stageId) => waitFor(`running attempt of ${stageId}`, async () => (await snap()).attempts.find((a) => a.run_id === runId && a.stage_id === stageId && a.status === 'running' && a.agent_id), 60_000, 500);
const workerEnv = (attempt) => ({ SAMBL_RUN_ID: attempt.run_id, SAMBL_AGENT_ID: attempt.agent_id, SAMBL_ATTEMPT_ID: attempt.id });
const agentEnv = (agent) => ({ SAMBL_RUN_ID: agent.run_id, SAMBL_AGENT_ID: agent.id });
const finishWorker = (attempt, summary, outcome = 'succeeded') => must({ kind: 'worker-done', run_id: attempt.run_id, attempt_id: attempt.id, agent_id: attempt.agent_id, outcome, summary });
const userBriefOpen = (brief) => brief && brief.status === 'open' && brief.to === 'user';

// Remote listener + devices.
async function pairCode() { return (await must({ kind: 'remote-pair-start' })).code; }
async function pairApi(name) {
  const code = await pairCode();
  const res = await fetch(`${REMOTE}/pair`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ code, name }) });
  const body = await res.json();
  if (!body.token) throw new Error(`pair ${name}: ${JSON.stringify(body)}`);
  return body;
}
/** A phone page in mobile emulation, paired through the ?pair= link like a scanned QR code. */
async function openPhone(name) {
  const context = await browser.newContext({ ...devices['Pixel 7'] });
  const page = await context.newPage();
  watch(page, name);
  const code = await pairCode();
  await page.goto(`${REMOTE}/?pair=${code}`);
  await page.locator('.ph-tabs').waitFor({ timeout: 30_000 });
  const who = await page.evaluate(async () => (await fetch('/remote/whoami')).json());
  return { context, page, deviceId: who.device_id };
}
async function phoneTab(page, tab) { await page.locator(`.ph-tabs [data-tab="${tab}"]`).click(); }
/** The phone's Briefs tab (v4) sorts cards under a Needs you / Updates segment: FYIs and replies sit under Updates. */
async function phoneSeg(page, seg) {
  const tab = page.locator('.ph-seg [role="tab"]', { hasText: seg === 'updates' ? /^Updates/ : /^Needs you/ });
  if (await tab.count() && (await tab.getAttribute('aria-selected')) !== 'true') await tab.click();
}
/** The card of `briefId` on the phone, switching the segment when it sits under the other one. */
async function cardOnPhone(page, briefId, timeout = 20_000) {
  const card = page.locator(`.brief-card[data-brief="${briefId}"]`).first();
  const until = Date.now() + timeout;
  while (!(await card.count()) && Date.now() < until) {
    const seg = await page.locator('.ph-inbox').getAttribute('data-seg').catch(() => null);
    if (seg) await phoneSeg(page, seg === 'needs' ? 'updates' : 'needs');
    await page.waitForTimeout(400);
  }
  return card;
}
/** v4 compact cards keep attachments (images, diagrams, html) behind Details: open it. */
async function expandCard(card) {
  const more = card.locator('.brief-expand[aria-expanded="false"]');
  if (await more.count()) { await more.first().click(); await card.locator('.brief-details').waitFor({ timeout: 5_000 }).catch(() => null); }
}
/** Answer a brief card on a page: optional text, a choice or action label, then Send if it composes. */
async function answerCard(page, briefId, { choice, action, text, check } = {}) {
  const card = await cardOnPhone(page, briefId, 30_000);
  await card.waitFor({ timeout: 30_000 });
  await card.scrollIntoViewIfNeeded();
  if (text != null) await card.locator('.brief-text textarea, .brief-text input, textarea, input[type="text"]').first().fill(text);
  if (check) for (const [label, on] of Object.entries(check)) await card.locator('.brief-check', { hasText: label }).locator('input').setChecked(on);
  if (choice) await card.locator(`[data-option="${choice}"]`).first().click();
  if (action) await card.locator('.brief-btn', { hasText: action }).first().click();
  const send = card.locator('.brief-btn', { hasText: /^Send$/ });
  if (await send.count() && await send.isEnabled()) await send.click();
}
const pushFailures = (deviceId) => (daemonLog().match(new RegExp(`sambld: push to ${deviceId} failed[^\\n]*`, 'g')) ?? []);
/** Notifications shown for one brief: the daemon logs each attempt's kind and brief ids, "(Show brief-8,brief-9)". */
const pushesShowing = (deviceId, briefId) => pushFailures(deviceId).filter((line) => new RegExp(`\\(Show [^)]*\\b${briefId}(?![-\\w])`).test(line)).length;
/** A Web Push subscription the daemon accepts (a real P-256 key) at an https endpoint nobody serves. */
function fakeSubscription(tag) {
  const ecdh = createECDH('prime256v1');
  ecdh.generateKeys();
  return { endpoint: `https://127.0.0.1:9/e2e-push/${tag}`, p256dh: ecdh.getPublicKey().toString('base64url'), auth: randomBytes(16).toString('base64url') };
}

let desktop;
let phone;
let pocket; // a paired device with push on and the app in the background
const ctx = {};
try {
  // Settings: triage on (1 minute so the live auto-escalation fits), permission hook on.
  await setGlobal({ brief_escalation_minutes: 1, claude_permission_minutes: 1, claude_skip_permissions: false, auto_accept_stages: false });
  // Pairing needs a public URL a phone could open; the test talks to the listener on loopback, which the Host check accepts too.
  await must({ kind: 'remote-set-settings', settings: { enabled: true, listen: `127.0.0.1:${REMOTE_PORT}`, public_url: 'https://e2e-desk.tail0000.ts.net' } });
  await waitFor('remote listener', async () => (await must({ kind: 'remote-status' })).listening, 15_000);

  ctx.plan = await createPlan('Checkout');
  ctx.orch = await spawnOrchestrator(ctx.plan);
  ctx.stage = await addStage(ctx.plan, 'Cache layer');
  ctx.attempt = await attemptOf(ctx.plan, ctx.stage.id);
  log(`plan ${ctx.plan}, orchestrator ${ctx.orch.id}, worker ${ctx.attempt.agent_id} (${ctx.attempt.id})`);

  pocket = await pairApi('Pocket phone');
  await must({ kind: 'push-subscribe', subscription: fakeSubscription('pocket'), tz_offset_minutes: 0 }, { base: REMOTE, token: pocket.token });
  await must({ kind: 'push-presence', foreground: false }, { base: REMOTE, token: pocket.token });

  desktop = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(desktop, 'desktop');
  await desktop.goto(`${STATIC}/?daemon=${encodeURIComponent(DAEMON)}&${uiQuery(DATA)}`);
  await desktop.locator('[role=tab]').first().waitFor({ timeout: 30_000 });
  phone = await openPhone('phone');
  await shot(phone.page, 'phone-00-paired-briefs');
  record('setup', true, `plan ${ctx.plan}; phone device ${phone.deviceId} paired through ?pair=; pocket device ${pocket.device_id} subscribed (endpoint https://127.0.0.1:9, delivery attempts show in daemon.log)`);
} catch (error) {
  record('setup', false, error.stack ?? String(error));
}

async function scenario(id, fn) {
  if (!wanted(id) || !results.find((r) => r.id === 'setup')?.pass) return;
  log(`---- ${id}`);
  try { await fn(); } catch (error) {
    record(id, false, error.stack ?? String(error));
    if (phone) await shot(phone.page, `phone-${id}-failure`);
    if (desktop) await shot(desktop, `desktop-${id}-failure`);
  }
}

// ---------------------------------------------------------------- s1: choice brief -> escalate -> phone -> worker
await scenario('s1', async () => {
  const env = workerEnv(ctx.attempt);
  const asking = sbAsync(['brief', 'ask', '--title', 'Which cache for sessions?', '--body', 'Sessions need a cache. Redis adds a service; memory loses sessions on restart.',
    '--choice', 'redis', '--choice', 'memory', '--recommend', 'redis', '--wait', '--wait-max', '5m'], env);
  const id = await waitFor('brief id from the waiting CLI', () => asking.briefId(), 15_000);
  const routed = await briefOf(id);
  const toOrch = await waitFor('brief message to the orchestrator', async () => (await snap()).messages.find((m) => m.run_id === ctx.plan && m.to === 'orchestrator' && m.body.includes(id)), 20_000).catch(() => null);
  const commandsIn = !!toOrch && toOrch.body.includes(`sambl brief answer ${id}`) && toOrch.body.includes(`sambl brief escalate ${id}`);
  const inPane = await waitFor('orchestrator pane got it', async () => (await tailOf(ctx.orch.id)).text.includes(id), 20_000).then(() => true, () => false);
  const stageBlocked = (await snap()).stages.find((s) => s.id === ctx.stage.id)?.status;
  await sleep(4000);
  const onPhoneEarly = await phone.page.locator(`.brief-card[data-brief="${id}"]`).count();
  const pushesWithOrch = pushesShowing(pocket.device_id, id);
  record('s1-routed-to-orchestrator', routed?.to === 'orchestrator' && commandsIn && inPane && onPhoneEarly === 0 && pushesWithOrch === 0,
    `brief ${id} to ${routed?.to}; message to the orchestrator carries the exact answer/escalate commands: ${commandsIn}, typed into its pane: ${inPane}; stage status ${stageBlocked}; on the phone before escalation: ${onPhoneEarly}; push attempts while with the orchestrator: ${pushesWithOrch}`);

  const esc = sb(['brief', 'escalate', id, '--note', 'Redis is my pick, but it adds a service: your call.'], agentEnv(ctx.orch));
  const escalated = await waitFor('escalated', async () => { const b = await briefOf(id); return b?.to === 'user' ? b : null; }, 10_000);
  await phoneTab(phone.page, 'briefs');
  await phone.page.locator(`.brief-card[data-brief="${id}"]`).waitFor({ timeout: 20_000 });
  const note = await phone.page.locator(`.brief-card[data-brief="${id}"] .brief-escalation`).textContent().catch(() => '');
  const pushed = await waitFor('push attempt for the pocket device', async () => pushesShowing(pocket.device_id, id) > 0, 20_000).then(() => true, () => false);
  await shot(phone.page, 'phone-s1-escalated-brief');
  await desktop.locator('.hc-need-pill, [class*=need-pill]').first().waitFor({ timeout: 10_000 }).catch(() => null);
  const pillBefore = (await desktop.locator('.hc-need-pill, [class*=need-pill]').first().textContent().catch(() => '')).trim();
  await shot(desktop, 'desktop-s1-before-answer');
  record('s1-escalated-and-pushed', esc.ok && escalated.escalated_by === ctx.orch.id && /your call/.test(note ?? '') && pushed,
    `escalate: ${esc.out}; escalated_by ${escalated.escalated_by}; phone shows the note "${(note ?? '').trim()}"; push decided for the backgrounded device (daemon.log: ${pushFailures(pocket.device_id).slice(-1)[0] ?? 'none'}); desktop pill "${pillBefore}"`);

  await answerCard(phone.page, id, { choice: 'memory' });
  const got = await Promise.race([asking.done, sleep(30_000).then(() => null)]);
  const answered = await briefOf(id);
  await shot(phone.page, 'phone-s1-answered');
  record('s1-phone-answer-reaches-waiting-cli', got?.code === 0 && /memory/.test(got.stdout) && answered.answered_by === 'device' && answered.answered_by_id === phone.deviceId && answered.delivered_via === 'wait',
    `CLI exit ${got?.code}, printed "${got?.stdout}"; answered_by ${answered.answered_by} (${answered.answered_by_id}); delivered_via ${answered.delivered_via}`);

  const desktopOpen = await waitFor('desktop cleared', async () => (await desktop.locator(`.brief-card[data-brief="${id}"][data-status="open"]`).count()) === 0, 10_000).then(() => true, () => false);
  const pillAfter = (await desktop.locator('.hc-need-pill, [class*=need-pill]').first().textContent().catch(() => '')).trim();
  await shot(desktop, 'desktop-s1-after-answer');
  record('s1-desktop-clears', desktopOpen, `no open card for ${id} on the desktop; pill "${pillBefore}" -> "${pillAfter || 'hidden'}"`);

  // Session injection: no waiting CLI, so the answer is typed into the worker's session.
  const asked = sb(['brief', 'ask', '--title', 'Name the cache key prefix', '--text', '--to', 'user', '--urgency', 'soon'], env);
  const id2 = (asked.out.match(/brief (brief-[\w-]+)/) ?? [])[1];
  await answerCard(phone.page, id2, { text: 'sess:v2' });
  const typed = await waitFor('answer typed into the worker', async () => { const t = (await tailOf(ctx.attempt.agent_id)).text; return /Answer to your brief[^\n]*sess:v2|sess:v2/.test(t) ? t : null; }, 20_000).then(() => true, () => false);
  const b2 = await briefOf(id2);
  record('s1-session-injection', typed && b2?.delivered_via === 'session', `brief ${id2} answered on the phone; worker pane shows the answer: ${typed}; delivered_via ${b2?.delivered_via}`);
  const stageNow = (await snap()).stages.find((s) => s.id === ctx.stage.id)?.status;
  record('s1-worker-continues', stageNow === 'running', `stage back to ${stageNow} once no brief holds it (it was ${stageBlocked} while the blocking brief was open)`);
});

// ---------------------------------------------------------------- s2: the orchestrator answers itself
await scenario('s2', async () => {
  const asking = sbAsync(['brief', 'ask', '--title', 'Use the existing logger?', '--choice', 'yes', '--choice', 'no', '--wait', '--wait-max', '2m'], workerEnv(ctx.attempt));
  const id = await waitFor('brief id', () => asking.briefId(), 15_000);
  let seen = 0;
  const watcher = setInterval(async () => { seen += await phone.page.locator(`.brief-card[data-brief="${id}"]`).count().catch(() => 0); seen += await desktop.locator(`.brief-card[data-brief="${id}"]`).count().catch(() => 0); }, 300);
  await sleep(1500);
  const answered = sb(['brief', 'answer', id, '--choice', 'yes'], agentEnv(ctx.orch));
  const got = await Promise.race([asking.done, sleep(20_000).then(() => null)]);
  await sleep(5000);
  clearInterval(watcher);
  const brief = await briefOf(id);
  // Only notifications for this brief count: closing an earlier scenario's notification is fine.
  const pushes = pushesShowing(pocket.device_id, id);
  record('s2-orchestrator-answers-itself', answered.ok && brief.answered_by === 'orchestrator' && brief.to === 'orchestrator' && /yes/i.test(got?.stdout ?? '') && seen === 0 && pushes === 0,
    `answered_by ${brief.answered_by}, to ${brief.to}; worker CLI printed "${got?.stdout}"; cards seen on phone/desktop: ${seen}; push attempts: ${pushes}`);
});

// ---------------------------------------------------------------- s3: timeouts
await scenario('s3', async () => {
  const env = workerEnv(ctx.attempt);
  const withDefault = sbAsync(['brief', 'ask', '--title', 'Retry count?', '--choice', '3', '--choice', '5', '--to', 'user', '--timeout', '8s', '--default', '3', '--wait', '--wait-max', '2m'], env);
  const noDefault = sb(['brief', 'ask', '--title', 'Ship on Friday?', '--choice', 'yes', '--choice', 'no', '--to', 'user', '--timeout', '8s'], env);
  const idNo = (noDefault.out.match(/brief (brief-[\w-]+)/) ?? [])[1];
  const got = await Promise.race([withDefault.done, sleep(45_000).then(() => null)]);
  const idYes = withDefault.briefId();
  const yes = await briefOf(idYes);
  record('s3-timeout-default', got?.code === 0 && yes?.answered_by === 'timeout' && yes?.answer?.choice === '3',
    `brief ${idYes}: ${yes?.status}, answered_by ${yes?.answered_by}, answer ${JSON.stringify(yes?.answer)}; CLI printed "${got?.stdout}"`);
  await sleep(10_000);
  const no = await briefOf(idNo);
  await phoneTab(phone.page, 'briefs');
  const onPhone = await phone.page.locator(`.brief-card[data-brief="${idNo}"][data-status="open"]`).count();
  record('s3-timeout-no-default-waits', no?.status === 'open' && onPhone === 1, `brief ${idNo} still ${no?.status} 10 s past its timeout; open on the phone: ${onPhone === 1}`);
  sb(['brief', 'withdraw', idNo, '--reason', 'e2e cleanup'], env);
});

await scenario('s3b', async () => {
  const env = workerEnv(ctx.attempt);
  const paused = sb(['plan', 'pause', '--run', ctx.plan]);
  const asked = sb(['brief', 'ask', '--title', 'Paused countdown', '--choice', 'a', '--choice', 'b', '--to', 'user', '--timeout', '6s', '--default', 'a'], env);
  const id = (asked.out.match(/brief (brief-[\w-]+)/) ?? [])[1];
  await sleep(16_000);
  const held = await briefOf(id);
  const resumed = sb(['plan', 'resume', '--run', ctx.plan]);
  const fell = await waitFor('falls due after resume', async () => { const b = await briefOf(id); return b?.status === 'answered' ? b : null; }, 30_000).catch(() => null);
  record('s3b-paused-plan-holds-timeout', paused.ok && resumed.ok && held?.status === 'open' && fell?.answered_by === 'timeout',
    `paused: ${paused.out}; 16 s after a 6 s timeout the brief is ${held?.status}; after resume: ${fell?.status ?? 'still open'} (${fell?.answered_by ?? '-'})`);
});

// ---------------------------------------------------------------- s1b: live auto-escalation
await scenario('s1b', async () => {
  const asked = sb(['brief', 'ask', '--title', 'Auto-escalation check', '--choice', 'a', '--choice', 'b'], workerEnv(ctx.attempt));
  const id = (asked.out.match(/brief (brief-[\w-]+)/) ?? [])[1];
  const first = await briefOf(id);
  const t0 = Date.now();
  const up = await waitFor('daemon escalates', async () => { const b = await briefOf(id); return b?.to === 'user' ? b : null; }, 100_000, 2000).catch(() => null);
  record('s1b-auto-escalation', first?.to === 'orchestrator' && up?.escalated_by === 'daemon', `to ${first?.to} at first; escalated by ${up?.escalated_by ?? 'nobody'} after ${Math.round((Date.now() - t0) / 1000)} s (setting: 1 minute)`);
  if (id) await answerCard(phone.page, id, { choice: 'a' }).catch(() => null);
});

// ---------------------------------------------------------------- s4: permission briefs
const hookInput = (command) => JSON.stringify({
  session_id: 's', transcript_path: 't', cwd: REPO, permission_mode: 'default', hook_event_name: 'PermissionRequest', tool_name: 'Bash',
  tool_input: { command, description: 'briefs e2e' },
  permission_suggestions: [{ type: 'addRules', rules: [{ toolName: 'Bash', ruleContent: `${command.split(' ')[0]}:*` }], behavior: 'allow', destination: 'localSettings' }],
});
await scenario('s4', async () => {
  const env = workerEnv(ctx.attempt);
  const ask = async (command, timeout = '2m') => {
    const hook = sbAsync(['brief', 'permission', '--timeout', timeout], env, hookInput(command));
    const brief = await waitFor(`permission brief for ${command}`, async () => (await snap()).briefs.find((b) => b.kind === 'permission' && b.status === 'open' && b.title.includes(command)), 15_000);
    return { hook, brief };
  };
  // Allow once on the phone.
  const a = await ask('npm test');
  await phoneTab(phone.page, 'briefs');
  await shot(phone.page, 'phone-s4-permission-brief');
  await answerCard(phone.page, a.brief.id, { choice: 'allow' });
  const ra = await Promise.race([a.hook.done, sleep(20_000).then(() => null)]);
  record('s4-allow-once-phone', /"behavior":"allow"/.test(ra?.stdout ?? '') && !/updatedPermissions/.test(ra?.stdout ?? ''), `hook printed ${ra?.stdout || '(nothing)'}`);
  // Always allow: a device without "Allow terminal input" is not offered it (dfa8447); with it,
  // answering Always on the phone grows the pane allowlist.
  const b = await ask('cargo check');
  const bCard = phone.page.locator(`.brief-card[data-brief="${b.brief.id}"]`).first();
  await bCard.waitFor({ timeout: 30_000 });
  const withheldNote = await bCard.locator('[data-always-withheld]').count();
  const alwaysWithout = await bCard.locator('[data-option="always"]').count();
  await shot(phone.page, 'phone-s4-always-withheld');
  const reopenPhone = async () => { await phone.page.reload(); await phone.page.locator('.ph-tabs').waitFor({ timeout: 30_000 }); await phoneTab(phone.page, 'briefs'); };
  await must({ kind: 'remote-device-set', device_id: phone.deviceId, allow_terminal_input: true });
  await reopenPhone();
  await answerCard(phone.page, b.brief.id, { choice: 'always' });
  const rb = await Promise.race([b.hook.done, sleep(20_000).then(() => null)]);
  await must({ kind: 'remote-device-set', device_id: phone.deviceId, allow_terminal_input: false });
  await reopenPhone();
  const workerPane = (await snap()).agents.find((x) => x.id === ctx.attempt.agent_id)?.pane_id;
  const pane = (await snap()).panes.find((p) => p.id === workerPane);
  const allowed = pane?.restart?.profile?.allowed_tools ?? [];
  record('s4-always-withheld-without-terminal-input', withheldNote === 1 && alwaysWithout === 0, `without terminal input: Always offered ${alwaysWithout}, withheld note shown: ${withheldNote === 1}`);
  record('s4-always-phone', /"behavior":"allow"/.test(rb?.stdout ?? '') && allowed.some((rule) => /cargo/.test(rule)), `with terminal input: hook printed ${rb?.stdout || '(nothing)'}; pane allowed_tools ${JSON.stringify(allowed)}`);
  // Deny with a note on the phone.
  const c = await ask('rm -rf build');
  await answerCard(phone.page, c.brief.id, { choice: 'deny', text: 'not the build folder' });
  const rc = await Promise.race([c.hook.done, sleep(20_000).then(() => null)]);
  record('s4-deny-phone', /"behavior":"deny"/.test(rc?.stdout ?? '') && /not the build folder/.test(rc?.stdout ?? ''), `hook printed ${rc?.stdout || '(nothing)'}`);
  // From the desktop pane banner (Terminals view of the plan).
  const d = await ask('npm run lint');
  await desktop.goto(`${STATIC}/brief/${d.brief.id}?daemon=${encodeURIComponent(DAEMON)}&${uiQuery(DATA)}`);
  await desktop.locator('[role=tab]').first().waitFor({ timeout: 30_000 });
  await sleep(1500);
  await desktop.keyboard.press('Escape');
  // The plan's own Terminals tab (Board tiles carry the banner), not the Overview's.
  if (await desktop.locator('.hc-home[data-open]').count()) await desktop.keyboard.press('Control+Shift+D');
  await sleep(600);
  await desktop.keyboard.press('Control+2');
  const banner = desktop.locator('.pane-brief', { hasText: 'npm run lint' }).first();
  const bannerShown = await banner.waitFor({ timeout: 15_000 }).then(() => true, () => false);
  await shot(desktop, 'desktop-s4-pane-banner');
  if (bannerShown) await banner.locator('[data-option="allow"]').click();
  const rd = await Promise.race([d.hook.done, sleep(20_000).then(() => null)]);
  record('s4-desktop-pane-banner', bannerShown && /"behavior":"allow"/.test(rd?.stdout ?? ''), `banner shown: ${bannerShown}; hook printed ${rd?.stdout || '(nothing)'}`);
  if (!bannerShown) await must({ kind: 'brief-answer', brief_id: d.brief.id, answer: { choice: 'deny' } }).catch(() => null);
  // Timeout: nothing printed, the terminal prompt takes over.
  const e = await ask('git push', '5s');
  const re = await Promise.race([e.hook.done, sleep(60_000).then(() => null)]);
  const expired = await briefOf(e.brief.id);
  record('s4-timeout-terminal', re?.code === 0 && re.stdout === '' && expired?.status === 'expired', `hook exit ${re?.code}, stdout "${re?.stdout}", stderr "${re?.stderr?.split('\n').pop()}"; brief ${expired?.status} (${expired?.reason ?? ''})`);
});

await scenario('s4b', async () => {
  // Skip-permissions on: a new Claude session gets no PermissionRequest hook, so no permission brief can arise.
  const before = launches().length;
  await setGlobal({ claude_skip_permissions: true });
  const made = sb(['session', 'new', '--root', REPO, '--agent', 'claude', '--title', 'Skip permissions', '--json']);
  const launch = await waitFor('skip-permissions launch', async () => launches().slice(before).find((l) => /--dangerously-skip-permissions/.test(l.text)), 30_000).catch(() => null);
  await setGlobal({ claude_skip_permissions: false });
  const withHook = launches().find((l) => l.attempt === ctx.attempt.id);
  record('s4b-skip-permissions-no-hook', made.ok && launch && !/PermissionRequest/.test(launch.text) && /PermissionRequest/.test(withHook?.text ?? ''),
    `skip-permissions launch has the hook: ${/PermissionRequest/.test(launch?.text ?? '')}; the worker launched with skip-permissions off has it: ${/PermissionRequest/.test(withHook?.text ?? '')}`);
  const sid = made.ok ? JSON.parse(made.out.slice(made.out.indexOf('{'))).id : null;
  if (sid) sb(['session', 'discard', '--session', sid]);
});

// ---------------------------------------------------------------- s5: proposed stages accepted on the phone
await scenario('s5', async () => {
  const proposed = sb(['plan', 'add', '--run', ctx.plan, '--kind', 'implementor', '--title', 'Cache metrics', '--spec', 'Count hits and misses', '--proposed'], agentEnv(ctx.orch));
  const brief = await waitFor('proposal brief', async () => (await snap()).briefs.find((b) => b.kind === 'proposed-stages' && b.status === 'open' && b.run_id === ctx.plan), 60_000, 1000);
  await phoneTab(phone.page, 'briefs');
  await shot(phone.page, 'phone-s5-proposal-brief');
  await answerCard(phone.page, brief.id, { choice: 'accept-all' });
  const stage = await waitFor('stage accepted', async () => (await snap()).stages.find((s) => s.title === 'Cache metrics' && s.accepted), 20_000).catch(() => null);
  record('s5-proposal-accepted-on-phone', proposed.ok && !!stage, `orchestrator proposed (${proposed.out}); brief "${brief.title}" answered Accept all on the phone; stage ${stage?.id ?? '-'} accepted: ${!!stage} (status ${stage?.status})`);
  // It runs once Cache layer is done (stages run in order); s6 finishes Cache layer.
  ctx.metricsStage = stage;
});

await scenario('s5b', async () => {
  sb(['plan', 'settings', '--run', ctx.plan, '--auto-accept-stages', 'on']);
  sb(['plan', 'add', '--run', ctx.plan, '--kind', 'implementor', '--title', 'Cache docs', '--spec', 'Document the cache', '--proposed'], agentEnv(ctx.orch));
  await sleep(25_000);
  const s = await snap();
  const brief = s.briefs.find((b) => b.kind === 'proposed-stages' && b.status === 'open' && b.run_id === ctx.plan);
  const stage = s.stages.find((x) => x.title === 'Cache docs');
  sb(['plan', 'settings', '--run', ctx.plan, '--auto-accept-stages', 'inherit']);
  record('s5b-auto-accept-no-proposal-brief', !brief && stage?.accepted, `open proposal brief after 25 s: ${brief ? brief.title : 'none'}; stage accepted at once: ${stage?.accepted}`);
  if (stage) sb(['plan', 'remove', '--run', ctx.plan, '--stage', stage.id]);
});

// ---------------------------------------------------------------- s12: an answer wakes a sleeping agent
// A running worker's pane cannot sleep (the daemon says to pause the plan instead), so the asker is a
// plan-less session's agent.
await scenario('s12', async () => {
  const made = sb(['session', 'new', '--root', REPO, '--agent', 'claude', '--title', 'Sleeper', '--json']);
  const sid = JSON.parse(made.out.slice(made.out.indexOf('{'))).id;
  const agent = await waitFor('session agent', async () => (await snap()).agents.find((a) => a.run_id === sid), 20_000);
  const pane = agent.pane_id;
  sb(['session', 'send', '--agent', agent.id, '--text', 'first line so the fake keeps a transcript']);
  await waitFor('first line reached the agent', async () => /got: first line/.test((await tailOf(agent.id)).text), 15_000);
  const asked = sb(['brief', 'ask', '--title', 'Answer while asleep', '--text', '--to', 'user', '--urgency', 'soon'], agentEnv(agent));
  const id = (asked.out.match(/brief (brief-[\w-]+)/) ?? [])[1];
  const slept = sb(['pane', 'sleep', '--pane', pane]);
  if (!slept.ok) throw new Error(`pane sleep ${pane}: ${slept.out}`);
  await waitFor('pane asleep', async () => (await snap()).panes.find((p) => p.id === pane)?.sleeping, 20_000);
  await phoneTab(phone.page, 'briefs');
  await answerCard(phone.page, id, { text: 'wake-up-answer' });
  const woke = await waitFor('pane awake', async () => !(await snap()).panes.find((p) => p.id === pane)?.sleeping, 30_000).then(() => true, () => false);
  const agentNow = (await snap()).agents.filter((a) => a.pane_id === pane).pop();
  const shown = await waitFor('answer delivered', async () => /wake-up-answer/.test((await tailOf(agentNow.id)).text), 30_000).then(() => true, () => false);
  const resumed = launches().filter((l) => l.run === sid).some((l) => /--resume/.test(l.text));
  record('s12-answer-wakes-sleeping-agent', woke && shown, `session ${sid}, pane ${pane} slept (${slept.out}); woke on the answer: ${woke}; resumed with --resume: ${resumed}; answer in the resumed session: ${shown}`);
  sb(['session', 'discard', '--session', sid]);
});

// ---------------------------------------------------------------- s6: done brief -> Propose follow-up
await scenario('s6', async () => {
  // The worker's commit, which s14 lands (StageAttempt.worktree is { path, branch, ... }).
  const path_ = ctx.attempt.worktree?.path;
  if (!path_ || !existsSync(path_)) throw new Error(`attempt ${ctx.attempt.id} has no worktree on disk: ${JSON.stringify(ctx.attempt.worktree)}`);
  writeFileSync(path.join(path_, 'cache.txt'), 'memory cache\n');
  git(path_, 'add', '-A');
  git(path_, '-c', 'user.name=briefs-e2e', '-c', 'user.email=briefs-e2e@example.invalid', 'commit', '-q', '-m', 'Add the cache');
  await finishWorker(ctx.attempt, 'Added an in-memory session cache. Deferred: metrics.');
  const brief = await waitFor('done brief', async () => (await snap()).briefs.find((b) => b.kind === 'done-report' && b.status === 'open' && b.stage_id === ctx.stage.id), 20_000);
  await phoneTab(phone.page, 'briefs');
  await shot(phone.page, 'phone-s6-done-brief');
  await answerCard(phone.page, brief.id, { text: 'metrics next', action: 'Propose follow-up' });
  const message = await waitFor('follow-up message', async () => (await snap()).messages.find((m) => m.run_id === ctx.plan && m.to === 'orchestrator' && /Propose a follow-up/.test(m.subject)), 15_000).catch(() => null);
  const inPane = await waitFor('orchestrator pane shows it', async () => /follow-up/i.test((await tailOf(ctx.orch.id)).text), 15_000).then(() => true, () => false);
  record('s6-done-brief-follow-up', brief.urgency === 'fyi' && !!message && /metrics next/.test(message?.body ?? '') && inPane,
    `done brief "${brief.title}" (${brief.urgency}); message to the orchestrator "${message?.subject}" with the note: ${/metrics next/.test(message?.body ?? '')}; typed into its pane: ${inPane}`);
  // s5's accepted stage starts now.
  if (ctx.metricsStage) {
    const next = await attemptOf(ctx.plan, ctx.metricsStage.id).catch(() => null);
    record('s5-accepted-stage-runs', !!next, `Cache metrics dispatched after Cache layer finished: ${next ? next.id : 'no attempt'}`);
    if (next) ctx.metricsAttempt = next;
  }
});

// ---------------------------------------------------------------- s7: mermaid and sandboxed html
await scenario('s7', async () => {
  const agent = ctx.metricsAttempt ? workerEnv(ctx.metricsAttempt) : agentEnv(ctx.orch);
  const mermaidFile = path.join(SCRATCH, 'flow.mmd');
  writeFileSync(mermaidFile, 'flowchart LR\n  A[Request] --> B{Cached?}\n  B -- yes --> C[Serve]\n  B -- no --> D[Load] --> C\n');
  const m = sb(['brief', 'ask', '--title', 'Does this flow look right?', '--mermaid', mermaidFile, '--choice', 'yes', '--choice', 'no', '--to', 'user', '--urgency', 'soon'], agent);
  const mid = (m.out.match(/brief (brief-[\w-]+)/) ?? [])[1];
  await phoneTab(phone.page, 'briefs');
  await expandCard(await cardOnPhone(phone.page, mid));
  const fig = phone.page.locator(`.brief-card[data-brief="${mid}"] .brief-mermaid`);
  const ready = await fig.and(phone.page.locator('[data-state="ready"]')).waitFor({ timeout: 20_000 }).then(() => true, () => false);
  const svg = await phone.page.locator(`.brief-card[data-brief="${mid}"] .brief-mermaid svg`).count();
  await phone.page.locator(`.brief-card[data-brief="${mid}"]`).scrollIntoViewIfNeeded().catch(() => null);
  await shot(phone.page, 'phone-s7-mermaid');
  await answerCard(phone.page, mid, { choice: 'yes' });
  const mb = await waitFor('mermaid answered', async () => { const b = await briefOf(mid); return b?.status === 'answered' ? b : null; }, 15_000).catch(() => null);
  record('s7-mermaid-on-phone', ready && svg > 0 && mb?.answer?.choice === 'yes', `diagram state ready: ${ready}, svg elements: ${svg}; answered ${JSON.stringify(mb?.answer)}`);

  const html = `<p>Pick a layout</p><button id="go">Use grid</button><pre id="out"></pre><script>
    async function probe(url){try{const r=await fetch(url,{credentials:'include'});return url+' -> '+r.status}catch(e){return url+' -> blocked'}}
    document.getElementById('go').onclick=async()=>{const lines=[await probe('${DAEMON}/snapshot'),await probe('${REMOTE}/snapshot'),await probe('/snapshot')];
      let storage='no';try{localStorage.setItem('x','1');storage='yes'}catch(e){};let cookie='';try{cookie=document.cookie}catch(e){cookie='blocked'};
      sambl.answer({text:lines.join('; ')+'; storage '+storage+'; cookie '+(cookie||'none')})};
    parent.postMessage({type:'not-an-answer',payload:1},'*');</script>`;
  const file = path.join(SCRATCH, 'html-brief.json');
  writeFileSync(file, JSON.stringify({ blocks: [{ type: 'html', html }], answer_spec: 'text' }));
  const h = sb(['brief', 'ask', '--title', 'Pick a layout (html)', '--file', file, '--to', 'user', '--urgency', 'soon'], agent);
  const hid = (h.out.match(/brief (brief-[\w-]+)/) ?? [])[1];
  const card = await cardOnPhone(phone.page, hid);
  await expandCard(card);
  await card.waitFor({ timeout: 20_000 });
  await card.scrollIntoViewIfNeeded();
  const sandbox = await card.locator('iframe').getAttribute('sandbox');
  // The card leaves ~1.5 s after the answer, so read its ignored-message note first.
  const ignoredNote = await card.locator('.brief-note').first().textContent({ timeout: 5_000 }).catch(() => '');
  await phone.page.frameLocator(`.brief-card[data-brief="${hid}"] iframe`).locator('#go').click();
  const hb = await waitFor('html answered', async () => { const b = await briefOf(hid); return b?.status === 'answered' ? b : null; }, 20_000).catch(() => null);
  await shot(phone.page, 'phone-s7-html');
  const text = hb?.answer?.text ?? '';
  record('s7-html-sandboxed-on-phone', sandbox === 'allow-scripts' && !!hb && !/-> \d/.test(text) && /storage no/.test(text),
    `iframe sandbox="${sandbox}"; answer through the bridge: "${text}"; ignored-message note: "${(ignoredNote ?? '').trim()}"`);
  const blocked = PROBE_URLS.filter((url) => cspBlocks.some((line) => line.includes(url)));
  record('s7-html-csp-blocks', blocked.length === PROBE_URLS.length, `the frame's CSP refused ${blocked.join(', ') || 'nothing'} (${cspBlocks.length} console reports, expected, left out of no-page-errors)`);
});

// ---------------------------------------------------------------- s8: phone terminal viewer
await scenario('s8', async () => {
  const made = sb(['session', 'new', '--root', REPO, '--agent', 'claude', '--title', 'Phone terminal', '--json']);
  const sid = JSON.parse(made.out.slice(made.out.indexOf('{'))).id;
  ctx.session = sid;
  const agent = await waitFor('session agent', async () => (await snap()).agents.find((a) => a.run_id === sid), 20_000);
  ctx.sessionAgent = agent;
  sb(['session', 'send', '--agent', agent.id, '--text', 'hello from the desktop']);
  await phoneTab(phone.page, 'agents');
  await phone.page.locator(`.ph-card[data-agent="${agent.id}"]`).click();
  await phone.page.locator('.ph-terminal .xterm').waitFor({ timeout: 20_000 });
  const readOnly = await phone.page.locator('[data-readonly]').count();
  const screenText = await waitFor('terminal shows output', async () => { const t = await phone.page.locator('.ph-terminal .xterm-rows').innerText(); return /fake agent ready|hello from the desktop/.test(t) ? t : null; }, 15_000).catch(() => '');
  await shot(phone.page, 'phone-s8-terminal-read-only');
  record('s8-read-only-viewer', readOnly === 1 && !!screenText && (await phone.page.locator('.ph-input').count()) === 0, `read-only notice: ${readOnly === 1}; terminal shows the session output: ${!!screenText}`);

  await must({ kind: 'remote-device-set', device_id: phone.deviceId, allow_terminal_input: true });
  await phone.page.locator('.ph-back[aria-label="All agents"]').click();
  await phone.page.locator(`.ph-card[data-agent="${agent.id}"]`).click();
  const input = phone.page.locator('.ph-input input[aria-label="Type into the terminal"]');
  const hasInput = await input.waitFor({ timeout: 15_000 }).then(() => true, () => false);
  if (hasInput) {
    await input.fill('typed on the phone');
    await phone.page.locator('.ph-input button[type="submit"]').click();
  }
  const typed = await waitFor('typed line reached the agent', async () => /got: typed on the phone/.test((await tailOf(agent.id)).text), 15_000).then(() => true, () => false);
  await shot(phone.page, 'phone-s8-terminal-input');
  if (hasInput) await phone.page.locator('.ph-keys button[aria-label="Ctrl+C"]').click();
  const stopped = await waitFor('Ctrl+C ended the fake agent', async () => !(await tailOf(agent.id)).alive, 15_000).then(() => true, () => false);
  record('s8-terminal-input-and-ctrl-c', hasInput && typed && stopped, `input bar after "Allow terminal input": ${hasInput}; typed line reached the agent: ${typed}; Ctrl+C stopped it: ${stopped}`);
  await must({ kind: 'remote-device-set', device_id: phone.deviceId, allow_terminal_input: false });
  await phone.page.locator('.ph-back[aria-label="All agents"]').click().catch(() => null);
});

// ---------------------------------------------------------------- s9: security
await scenario('s9', async () => {
  const unpaired = await fetch(`${REMOTE}/snapshot`);
  const unpairedCmd = await rpc({ kind: 'snapshot' }, { base: REMOTE, token: 'not-a-token' });
  const wrongHost = await new Promise((resolve) => {
    const req = httpRequest({ host: '127.0.0.1', port: REMOTE_PORT, path: '/snapshot', headers: { host: 'evil.example' } }, (res) => { res.resume(); resolve({ status: res.statusCode }); });
    req.on('error', () => resolve(null));
    req.end();
  });
  const shutdown = await fetch(`${REMOTE}/shutdown`, { method: 'POST' });
  record('s9-unpaired-rejected', unpaired.status === 401 && unpairedCmd.status === 401 && wrongHost?.status === 403 && shutdown.status === 403,
    `GET /snapshot without a token ${unpaired.status}; /cmd with a made-up token ${unpairedCmd.status}; wrong Host ${wrongHost?.status ?? 'no answer'}; POST /shutdown ${shutdown.status}`);

  const role = await pairApi('Phone role');
  const agentId = ctx.orch.id;
  const raw = await rpc({ kind: 'session-send', agent_id: agentId, text: 'x', raw: true, trace_id: 'e2e' }, { base: REMOTE, token: role.token });
  const spawned = await rpc({ kind: 'agent-spawn', run_id: ctx.plan, pane_id: 'pane-evil', profile: { name: 'x', binary: 'claude', args: [], profile: '' } }, { base: REMOTE, token: role.token });
  const session = await rpc({ kind: 'session-create', root: REPO, title: 'evil', agent_cli: 'claude' }, { base: REMOTE, token: role.token });
  const settings = await rpc({ kind: 'settings-set', settings: (await snap()).settings }, { base: REMOTE, token: role.token });
  const pair = await rpc({ kind: 'remote-pair-start' }, { base: REMOTE, token: role.token });
  const reads = await rpc({ kind: 'snapshot' }, { base: REMOTE, token: role.token });
  record('s9-phone-role-scoped', reads.ok && !raw.ok && !spawned.ok && !session.ok && !settings.ok && !pair.ok,
    `snapshot ok: ${reads.ok}; raw input refused: ${!raw.ok} (${(raw.error ?? '').slice(0, 120)}); agent-spawn refused: ${!spawned.ok}; session-new refused: ${!session.ok}; settings-set refused: ${!settings.ok}; remote-pair-start refused: ${!pair.ok}`);

  const audit = (await snap()).cursor;
  await must({ kind: 'remote-device-revoke', device_id: role.device_id });
  const revoked = await rpc({ kind: 'snapshot' }, { base: REMOTE, token: role.token });
  const revokedSnap = await fetch(`${REMOTE}/snapshot`, { headers: { authorization: `Bearer ${role.token}` } });
  record('s9-revoked-rejected', revoked.status === 401 && revokedSnap.status === 401, `after revoke: /cmd ${revoked.status}, /snapshot ${revokedSnap.status} (cursor ${audit})`);

  // The phone UI of a revoked device goes back to pairing.
  const victim = await openPhone('phone-revoked');
  await must({ kind: 'remote-device-revoke', device_id: victim.deviceId });
  await victim.page.reload();
  const gate = await victim.page.getByText(/no longer paired|Pair/i).first().waitFor({ timeout: 20_000 }).then(() => true, () => false);
  await shot(victim.page, 'phone-s9-revoked-gate');
  record('s9-revoked-phone-ui', gate, `revoked phone shows the pairing gate: ${gate}`);
  await victim.context.close();
});

// ---------------------------------------------------------------- s10: two devices at once
await scenario('s10', async () => {
  const second = await openPhone('phone-2');
  const asked = sb(['brief', 'ask', '--title', 'Race: which port?', '--choice', '8080', '--choice', '9090', '--to', 'user'], agentEnv(ctx.orch));
  const id = (asked.out.match(/brief (brief-[\w-]+)/) ?? [])[1];
  for (const p of [phone.page, second.page]) { await phoneTab(p, 'briefs'); await p.locator(`.brief-card[data-brief="${id}"]`).waitFor({ timeout: 20_000 }); }
  await Promise.all([
    phone.page.locator(`.brief-card[data-brief="${id}"] [data-option="8080"]`).click(),
    second.page.locator(`.brief-card[data-brief="${id}"] [data-option="9090"]`).click(),
  ]);
  const brief = await waitFor('race answered', async () => { const b = await briefOf(id); return b?.status === 'answered' ? b : null; }, 15_000);
  const loser = brief.answered_by_id === phone.deviceId ? second.page : phone.page;
  // The loser's card says it went elsewhere for ~1.5 s, then leaves; its History row says the tap was not sent.
  const loserCard = loser.locator(`.brief-card[data-brief="${id}"]`);
  const departed = await loserCard.locator('.brief-departed-note').first().textContent({ timeout: 10_000 }).catch(() => '');
  await shot(loser, 'phone-s10-loser');
  const loserGone = await waitFor('loser card left', async () => (await loserCard.count()) === 0, 10_000, 200).then(() => true, () => false);
  const loserRow = loser.locator(`[data-history="${id}"]`);
  const rowText = await loserRow.textContent({ timeout: 5_000 }).catch(() => '');
  const note = /on another device|elsewhere/i.test(departed ?? '') && loserGone && /already answered elsewhere/i.test(rowText ?? '');
  // The API race too: two answers in flight, exactly one accepted.
  const asked2 = sb(['brief', 'ask', '--title', 'Race over the API', '--choice', 'a', '--choice', 'b', '--to', 'user'], agentEnv(ctx.orch));
  const id2 = (asked2.out.match(/brief (brief-[\w-]+)/) ?? [])[1];
  const second2 = await pairApi('Race API');
  const both = await Promise.all([
    rpc({ kind: 'brief-answer', brief_id: id2, answer: { choice: 'a' } }, { base: REMOTE, token: second2.token }),
    rpc({ kind: 'brief-answer', brief_id: id2, answer: { choice: 'b' } }),
  ]);
  const okCount = both.filter((r) => r.ok).length;
  const refusal = both.find((r) => !r.ok)?.error ?? '';
  record('s10-two-devices-one-wins', note && okCount === 1 && /already answered/i.test(refusal),
    `UI race won by ${brief.answered_by_id} (${brief.answer?.choice}); the other device's card said "${(departed ?? '').trim()}", left: ${loserGone}, History: "${(rowText ?? '').trim()}"; API race accepted ${okCount}, refusal "${refusal.slice(0, 140)}"`);
  await second.context.close();
});

// ---------------------------------------------------------------- s11: a plan-less session's brief
await scenario('s11', async () => {
  const made = sb(['session', 'new', '--root', REPO, '--agent', 'claude', '--title', 'Plan-less', '--json']);
  const sid = JSON.parse(made.out.slice(made.out.indexOf('{'))).id;
  const agent = await waitFor('session agent', async () => (await snap()).agents.find((a) => a.run_id === sid), 20_000);
  const asked = sb(['brief', 'ask', '--title', 'Session asks: tabs or spaces?', '--choice', 'tabs', '--choice', 'spaces'], agentEnv(agent));
  const id = (asked.out.match(/brief (brief-[\w-]+)/) ?? [])[1];
  const brief = await briefOf(id);
  await phoneTab(phone.page, 'briefs');
  await shot(phone.page, 'phone-s11-session-brief');
  await answerCard(phone.page, id, { choice: 'spaces' });
  const typed = await waitFor('typed into the session', async () => /spaces/.test((await tailOf(agent.id)).text), 20_000).then(() => true, () => false);
  record('s11-session-brief', brief?.to === 'user' && brief?.session_id === sid && typed, `brief to ${brief?.to}, session_id ${brief?.session_id}; answer typed into the session: ${typed}`);
  sb(['session', 'discard', '--session', sid]);
});

// ---------------------------------------------------------------- s15: cards leave; Dismiss -> History -> Restore
// Answered and dismissed cards say what happened for ~1.5 s (LEAVE_NOTE_MS), collapse and go, on
// every surface, instead of staying until the drawer closes. A dismissed brief can be put back from History.
await scenario('s15', async () => {
  const env = agentEnv(ctx.orch);
  const ask = (title) => { const r = sb(['brief', 'ask', '--title', title, '--choice', 'yes', '--choice', 'no', '--to', 'user', '--urgency', 'soon'], env); return (r.out.match(/brief (brief-[\w-]+)/) ?? [])[1]; };
  const phoneCard = (id) => phone.page.locator(`.brief-card[data-brief="${id}"]`);
  // The v4 desktop drawer is a two-pane inbox: 28 px rows (.ib-row[data-brief]) and the selected row's card.
  // A brief is "on the desktop" while its row or card is there; its card (and departure note) shows once its row is picked.
  const deskAny = (id) => desktop.locator(`.needs-drawer [data-brief="${id}"]`);
  const deskCard = (id) => desktop.locator(`.needs-drawer .brief-card[data-brief="${id}"]`);
  const deskSelect = async (id) => {
    const row = desktop.locator(`.needs-drawer .ib-row[data-brief="${id}"]`);
    if (!(await deskCard(id).count()) && (await row.count())) await row.first().click();
    await deskCard(id).waitFor({ timeout: 5_000 }).catch(() => null);
  };
  const gone = (loc) => waitFor('card left', async () => (await loc.count()) === 0, 10_000, 100).then(() => true, () => false);
  const answeredId = ask('Leave check: keep the old cache?');
  const dismissedId = ask('Dismiss check: rename the cache?');
  await phoneTab(phone.page, 'briefs');
  await phoneCard(answeredId).waitFor({ timeout: 20_000 });
  // The desktop's needs drawer, open the whole time.
  await desktop.keyboard.press('Escape');
  await desktop.locator('.need-pill:visible, button[aria-label="Briefs"]:visible').first().click({ timeout: 10_000 });
  const deskListed = await deskAny(answeredId).first().waitFor({ timeout: 15_000 }).then(() => true, () => false);
  await deskSelect(answeredId);
  const deskShown = deskListed && (await deskCard(answeredId).count()) > 0;

  // Answered on the phone: "Answered ✓" here, "Answered on your phone" on the desktop, then gone from both.
  const t0 = Date.now();
  await answerCard(phone.page, answeredId, { choice: 'no' });
  const phoneNote = await phoneCard(answeredId).locator('.brief-departed-note').textContent({ timeout: 5_000 }).catch(() => '');
  const deskNote = await deskCard(answeredId).locator('.brief-departed-note').textContent({ timeout: 5_000 }).catch(() => '');
  await shot(desktop, 'desktop-s15-after-answer');
  const phoneGone = await gone(phoneCard(answeredId));
  const phoneMs = Date.now() - t0;
  const deskGone = await gone(deskAny(answeredId));
  const deskMs = Date.now() - t0;
  const inHistory = await phone.page.locator(`[data-history="${answeredId}"]`).count();
  record('s15-answered-card-leaves', deskShown && /Answered/.test(phoneNote ?? '') && /on your phone/.test(deskNote ?? '') && phoneGone && deskGone && phoneMs >= 1_000 && deskMs < 8_000 && inHistory === 1,
    `phone note "${(phoneNote ?? '').trim()}", gone after ${phoneMs} ms: ${phoneGone}; desktop drawer (open throughout) note "${(deskNote ?? '').trim()}", gone after ${deskMs} ms: ${deskGone}; in the phone's History: ${inHistory === 1}`);

  // Dismiss on the phone -> leaves both -> History -> Restore -> open again on both.
  await phoneCard(dismissedId).waitFor({ timeout: 20_000 });
  await phoneCard(dismissedId).scrollIntoViewIfNeeded();
  await phoneCard(dismissedId).locator('.brief-dismiss').click();
  const dNote = await phoneCard(dismissedId).locator('.brief-departed-note').textContent({ timeout: 5_000 }).catch(() => '');
  const dPhoneGone = await gone(phoneCard(dismissedId));
  const dDeskGone = await gone(deskAny(dismissedId));
  const dismissed = await briefOf(dismissedId);
  const history = phone.page.locator('.brief-history');
  await history.locator('summary').click();
  const row = phone.page.locator(`[data-history="${dismissedId}"]`);
  const rowStatus = await row.getAttribute('data-status', { timeout: 5_000 }).catch(() => null);
  await shot(phone.page, 'phone-s15-dismissed-history');
  await row.locator('.brief-restore').click({ timeout: 5_000 }).catch(() => null);
  const restored = await waitFor('restored', async () => { const b = await briefOf(dismissedId); return b?.status === 'open' ? b : null; }, 10_000).catch(() => null);
  const backOnPhone = await phoneCard(dismissedId).and(phone.page.locator('[data-status="open"]')).waitFor({ timeout: 10_000 }).then(() => true, () => false);
  const backOnDesk = await deskAny(dismissedId).first().waitFor({ timeout: 10_000 }).then(() => true, () => false);
  const rowAfter = await row.count();
  await shot(phone.page, 'phone-s15-restored');
  record('s15-dismiss-history-restore',
    /Dismissed/.test(dNote ?? '') && dPhoneGone && dDeskGone && dismissed?.status === 'dismissed' && dismissed?.dismissed_by === 'device' && dismissed?.dismissed_by_id === phone.deviceId
      && rowStatus === 'dismissed' && !!restored && backOnPhone && backOnDesk && rowAfter === 0,
    `dismissed on the phone: note "${(dNote ?? '').trim()}", left the phone ${dPhoneGone} and the desktop ${dDeskGone}; brief ${dismissed?.status} by ${dismissed?.dismissed_by} (${dismissed?.dismissed_by_id}); History row ${rowStatus}; Restore -> ${restored?.status ?? 'not open'}; back on the phone ${backOnPhone}, on the desktop ${backOnDesk}; History row left: ${rowAfter === 0}`);
  sb(['brief', 'withdraw', dismissedId, '--reason', 'e2e cleanup'], env);
  await desktop.keyboard.press('Escape');
});

// ---------------------------------------------------------------- s13: base-branch brief from the phone
await scenario('s13', async () => {
  // A checked-out main is a safe base the daemon takes without asking; a detached HEAD makes it ask.
  git(REPO2, 'checkout', '-q', '--detach');
  const made = await must({ kind: 'run-create', name: 'Billing', root: REPO2 });
  const run = await waitFor('billing run', async () => (await snap()).runs.find((r) => r.root === REPO2 || r.title === 'Billing'), 15_000);
  await must({ kind: 'run-set-settings', run_id: run.id, settings: SETTINGS });
  await must({ kind: 'plan-add-stage', run_id: run.id, stage_kind: 'implementor', title: 'Invoices', spec: 'Invoices', after: null, as_proposed: false, parallel_group: null, repos: [] });
  const brief = await waitFor('base-branch brief', async () => (await snap()).briefs.find((b) => b.kind === 'base-branch' && b.run_id === run.id && b.status === 'open'), 30_000);
  await phoneTab(phone.page, 'briefs');
  await shot(phone.page, 'phone-s13-base-branch');
  await answerCard(phone.page, brief.id, { action: 'develop' });
  const base = await waitFor('plan base set', async () => (await snap()).runs.find((r) => r.id === run.id)?.base_branches?.find((b) => b.base_branch === 'develop'), 20_000).catch(() => null);
  record('s13-base-branch-from-phone', !!base, `base-branch brief "${brief.title}" (${made ? 'run created' : ''}); actions ${brief.actions.map((a) => a.label).join('/')}; plan base now ${JSON.stringify((await snap()).runs.find((r) => r.id === run.id)?.base_branches)}`);
  sb(['plan', 'archive', '--run', run.id]);
});

// ---------------------------------------------------------------- s14: land from the phone
await scenario('s14', async () => {
  if (ctx.metricsAttempt) await finishWorker(ctx.metricsAttempt, 'Metrics: nothing to change in this check.');
  const s = await snap();
  for (const stage of s.stages.filter((x) => s.runs.find((r) => r.id === ctx.plan).pipeline.stages.includes(x.id) && !['done', 'failed'].includes(x.status) && x.accepted)) {
    const a = s.attempts.find((x) => x.stage_id === stage.id && x.status === 'running');
    if (a) await finishWorker(a, 'done for the land check');
  }
  const landBrief = await waitFor('land brief', async () => (await snap()).briefs.find((b) => b.kind === 'land' && b.run_id === ctx.plan && b.status === 'open'), 60_000, 1000).catch(() => null);
  await phoneTab(phone.page, 'plans');
  await phone.page.getByText('Checkout', { exact: false }).first().click();
  const landBtn = phone.page.locator('.land-btn').first();
  await landBtn.waitFor({ timeout: 15_000 });
  await waitFor('land button enabled', async () => landBtn.isEnabled(), 30_000, 500).catch(() => null);
  await landBtn.click();
  const dialog = phone.page.locator('.land-dialog');
  await dialog.waitFor({ timeout: 15_000 });
  await waitFor('preview loaded', async () => !(await dialog.getAttribute('aria-busy')), 20_000, 500).catch(() => null);
  await shot(phone.page, 'phone-s14-land-preview');
  await dialog.locator('.launch-actions .btn.p').click();
  const landed = await waitFor('main has the commit', async () => /Add the cache/.test(git(REPO, 'log', '--oneline', 'main')), 30_000, 1000).then(() => true, () => false);
  await shot(phone.page, 'phone-s14-landed');
  const after = await briefOf(landBrief?.id);
  record('s14-land-from-phone', landed, `land brief raised: ${landBrief ? landBrief.title : 'no'} (then ${after?.status ?? '-'}); landed through the phone LandDialog: ${landed}; main: ${git(REPO, 'log', '--oneline', '-3', 'main').replace(/\n/g, ' | ')}`);
});

// ---------------------------------------------------------------- wrap up
record('no-page-errors', pageErrors.length === 0, pageErrors.length ? pageErrors.slice(0, 8).join(' | ') : 'none');
try { await browser.close(); } catch { /* closed */ }
server.close();
stopDaemon();
writeFileSync(path.join(outDir, 'results.json'), JSON.stringify(results, null, 2));
writeFileSync(path.join(outDir, 'commands.txt'), `${commands.join('\n')}\n`);
try { copyFileSync(DAEMON_LOG, path.join(outDir, 'daemon.log')); } catch { /* none */ }
const failed = results.filter((r) => !r.pass);
console.log(`${results.length - failed.length}/${results.length} passed; output in ${outDir}`);
process.exit(failed.length ? 1 : 0);
