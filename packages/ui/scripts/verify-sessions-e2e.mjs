// End-to-end check of plan-less Sessions against real, isolated daemons.
// Run after `pnpm build` and `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-sessions-e2e.mjs
// It copies the binaries into %TEMP%/sambl-sessions-e2e and runs its own daemons (never :4499):
//   - SAMBL_E2E_PORT (default 4661): a rustc-built fake `claude` (and `omp`), with CLAUDE_CONFIG_DIR,
//     SAMBL_DATA_DIR and SAMBL_WORKTREE_ROOT inside the scratch folder. The fake logs its argv and
//     cwd, keeps a fake transcript under CLAUDE_CONFIG_DIR/projects once it gets input (as Claude
//     does), and understands `echo <t>`, `write <file> <text>`, `commit <msg>`, `run <cmd line>`.
//   - SAMBL_E2E_REAL_PORT (default 4662): the real Claude Code, for the restart/--resume check.
//     Skipped with SAMBL_E2E_REAL_CLAUDE=0 or when `claude` is not on PATH.
// Daemons run with the scratch repo (the workspace root) as their working directory, so anything
// written relative to the cwd shows up in the stray-file check.
// Scenarios: (1) a worktree session from the UI with no plan, an edit typed into its pane, Land;
// (2) Discard; (3) daemon restart resumes the Claude pane's native session (fake, then real);
// (4) parallel isolated workers while a main-mode session leaves the checkout dirty: the landing is
// held with session-dirty-checkout until the checkout is cleaned or the session ends;
// (5) Promote to plan from the UI and a stage dispatched by the promoted agent itself.
// Output: docs/verification/sessions/*.png and e2e-results.json (VERIFY_OUT=<dir> writes elsewhere).
import path from 'node:path';
import os from 'node:os';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, openSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch, freePort, uiQuery } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';
import { chromium } from 'playwright-core';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/sessions');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4661);
const REAL_PORT = Number(process.env.SAMBL_E2E_REAL_PORT ?? 4662);
if (PORT === 4499 || REAL_PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
// Each daemon's data dir by URL: its API token lives there (lib/daemon-auth.mjs).
const daemonData = {};
const dataOf = (url) => daemonData[url];
// The UI server's port is picked up front: the daemons must list its origin in SAMBL_ALLOWED_ORIGINS.
const UI_ORIGIN = `http://127.0.0.1:${await freePort()}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const TEMP = process.env.TEMP ?? process.env.TMP;
const SCRATCH = path.join(TEMP, 'sambl-sessions-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const REPO = path.join(SCRATCH, 'repo');
const REAL_REPO = path.join(SCRATCH, 'real-repo');
const WT_ROOT = path.join(SCRATCH, 'wt');
const CLAUDE_CFG = path.join(SCRATCH, 'claude-config');
const AGENT_LOG = path.join(SCRATCH, 'fake-agent.log');
const GIT_ID = ['-c', 'user.name=sessions-e2e', '-c', 'user.email=sessions-e2e@example.invalid'];
mkdirSync(outDir, { recursive: true });

const results = [];
const commands = [];
const record = (id, pass, detail) => {
  results.push({ id, pass: !!pass, detail });
  console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
};
const note = (id, detail) => {
  results.push({ id, pass: true, note: true, detail });
  console.log(`NOTE ${id}: ${detail}`);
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
const fakeAgents = () => psJson(`Get-CimInstance Win32_Process -Filter "Name='claude.exe' OR Name='omp.exe'" | Where-Object { $_.ExecutablePath -like '*sambl-sessions-e2e*' } | Select-Object ProcessId`);
/** Real claude.exe processes whose command line names `sid`. */
const claudeWith = (sid) => psJson(`Get-CimInstance Win32_Process -Filter "Name='claude.exe'" | Where-Object { $_.CommandLine -like '*${sid}*' } | Select-Object ProcessId,CommandLine`);
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* already gone */ } };
const stopDaemon = (port) => { for (const pid of daemonPids(port)) killTree(pid); };
const stopAll = () => { stopDaemon(PORT); stopDaemon(REAL_PORT); for (const p of fakeAgents()) killTree(p.ProcessId); };

/** Stand-in for `claude`: logs how it was launched, keeps a transcript once it gets input. */
const FAKE_AGENT = `use std::io::{BufRead, Write};
use std::os::windows::process::CommandExt;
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
    let cwd = std::env::current_dir().map(|d| d.display().to_string()).unwrap_or_default();
    let env = |key: &str| std::env::var(key).unwrap_or_default();
    if let Ok(path) = std::env::var("FAKE_AGENT_LOG") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{} mode={} sid={} run={} session={} cwd={}", std::process::id(), mode, sid.clone().unwrap_or_default(), env("SAMBL_RUN_ID"), env("SAMBL_SESSION_ID"), cwd);
        }
    }
    let transcript = sid.as_ref().and_then(|id| std::env::var("CLAUDE_CONFIG_DIR").ok().map(|dir| std::path::Path::new(&dir).join("projects").join("fake-e2e").join(format!("{id}.jsonl"))));
    let mut out = std::io::stdout();
    let _ = write!(out, "fake agent ready mode={} sid={}\\r\\ncwd={}\\r\\n{SAMBL_BOX}", mode, sid.clone().unwrap_or_default(), cwd);
    if mode == "resume" {
        let lines: Vec<String> = transcript.as_ref().and_then(|t| std::fs::read_to_string(t).ok()).map(|s| s.lines().map(String::from).collect()).unwrap_or_default();
        let _ = write!(out, "resumed conversation: {} earlier lines, last: {}\\r\\n{SAMBL_BOX}", lines.len(), lines.last().cloned().unwrap_or_default());
    }
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim().to_string();
        if line.is_empty() { continue; }
        if let Some(t) = &transcript {
            let _ = std::fs::create_dir_all(t.parent().unwrap());
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(t) { let _ = writeln!(f, "{}", line); }
        }
        let reply = if let Some(rest) = line.strip_prefix("echo ") {
            rest.to_string()
        } else if let Some(rest) = line.strip_prefix("write ") {
            let (file, text) = rest.split_once(' ').unwrap_or((rest, ""));
            match std::fs::write(file, format!("{text}\\n")) { Ok(_) => format!("wrote {file}"), Err(e) => format!("write failed: {e}") }
        } else if let Some(msg) = line.strip_prefix("commit ") {
            let add = std::process::Command::new("git").args(["add", "-A"]).output();
            let commit = std::process::Command::new("git").args(["-c", "user.name=sessions-e2e", "-c", "user.email=sessions-e2e@example.invalid", "commit", "-q", "-m", msg]).output();
            match (add, commit) { (Ok(_), Ok(o)) if o.status.success() => format!("committed {msg}"), (_, Ok(o)) => format!("commit failed: {}", String::from_utf8_lossy(&o.stderr).trim()), _ => "commit failed".into() }
        } else if let Some(cmdline) = line.strip_prefix("run ") {
            match std::process::Command::new("cmd").raw_arg(format!("/C {cmdline}")).output() {
                Ok(o) => format!("run exit={} out={} err={}", o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).trim(), String::from_utf8_lossy(&o.stderr).trim()),
                Err(e) => format!("run failed: {e}"),
            }
        } else {
            let mut shown: String = line.chars().take(160).collect();
            if line.chars().count() > 160 { shown.push_str("..."); }
            format!("got: {shown}")
        };
        let _ = write!(out, "{}\\r\\n{SAMBL_BOX}", reply.replace('\\n', "\\r\\n"));
        let _ = out.flush();
    }
    loop { std::thread::park(); }
}
`;
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_') && !key.startsWith('CLAUDE_CODE') && key !== 'CLAUDECODE'));
const pathKeyOf = (env) => Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH';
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
  // cwd = the workspace root: a stray relative write would land there and fail the stray check.
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', repo, '--port', String(port)], { cwd: repo, env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
  commands.push(`${real ? '' : `PATH=${FAKEBIN};$PATH SAMBL_CLAUDE_BIN=${path.join(FAKEBIN, 'claude.exe')} CLAUDE_CONFIG_DIR=${CLAUDE_CFG} `}SAMBL_DATA_DIR=${data} SAMBL_WORKTREE_ROOT=${WT_ROOT} (cwd ${repo}) sambld serve-http --project ${repo} --port ${port}`);
}
const snapAt = async (url) => (await authFetch(dataOf(url))(`${url}/snapshot`)).json();
const snap = () => snapAt(DAEMON);
async function waitFor(label, fn, timeout = 20_000, every = 250) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try { last = await fn(); if (last) return last; } catch (error) { last = error; }
    await sleep(every);
  }
  throw new Error(`timed out waiting for ${label}${last instanceof Error ? `: ${last.message}` : ''}`);
}
async function rpcAt(url, params) {
  const res = await authFetch(dataOf(url))(`${url}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json();
  return body.error ? { ok: false, out: JSON.stringify(body.error) } : { ok: true, result: body.result, out: JSON.stringify(body.result) };
}
const rpc = (params) => rpcAt(DAEMON, params);
/** Type `text` into an agent's pane through the daemon (`session-send`), as `sambl session send` does. */
async function sendAt(url, agentId, text, raw = false) {
  const res = await rpcAt(url, { kind: 'session-send', agent_id: agentId, text, raw, trace_id: '' });
  if (!res.ok) throw new Error(`session-send to ${agentId}: ${res.out}`);
  return res;
}
const send = (agentId, text) => sendAt(DAEMON, agentId, text);
/** The CLI against a test daemon. Returns { ok, out }. */
function sbAt(url, args) {
  commands.push(`SAMBL_DAEMON_URL=${url} sambl ${args.map((a) => (/[\s"]/.test(a) ? JSON.stringify(a) : a)).join(' ')}`);
  try {
    const out = execFileSync(path.join(BIN, 'sambl.exe'), args, { env: { ...cleanEnv(), SAMBL_DAEMON_URL: url, SAMBL_DATA_DIR: dataOf(url) }, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
    return { ok: true, out: out.trim() };
  } catch (error) {
    return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() };
  }
}
const sb = (args) => sbAt(DAEMON, args);
const jsonOf = (out) => JSON.parse(out.slice(Math.min(...['{', '['].map((c) => out.indexOf(c)).filter((i) => i >= 0))));
// The harness polls `git status` in checkouts the sessions' own shells use; without
// --no-optional-locks each poll may take index.lock and fail the session's git commands.
const git = (cwd, ...args) => execFileSync('git', ['--no-optional-locks', ...args], { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
const gitOk = (cwd, ...args) => { try { return { ok: true, out: git(cwd, ...args) }; } catch (error) { return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() }; } };
const same = (a, b) => path.resolve(a).toLowerCase() === path.resolve(b).toLowerCase();
const branchExists = (repo, branch) => gitOk(repo, 'rev-parse', '--verify', '--quiet', `refs/heads/${branch}`).ok;
const worktreeList = (repo) => git(repo, 'worktree', 'list', '--porcelain').split('\n').filter((l) => l.startsWith('worktree ')).map((l) => l.slice(9));
const listDir = (dir) => { try { return readdirSync(dir).sort(); } catch { return []; } };
const agentLog = () => (existsSync(AGENT_LOG) ? readFileSync(AGENT_LOG, 'utf8').split('\n').filter(Boolean) : []);
const sessionsIn = (s) => s.runs.filter((run) => run.kind === 'session');
const runOf = async (id, url = DAEMON) => (await snapAt(url)).runs.find((run) => run.id === id);
const agentsOf = async (runId, url = DAEMON) => (await snapAt(url)).agents.filter((agent) => agent.run_id === runId);
async function tailOf(agentId, url = DAEMON, bytes = 16_384) {
  const res = await rpcAt(url, { kind: 'session-tail', agent_id: agentId, max_bytes: bytes });
  return res.ok ? String(res.result?.tail ?? '') : '';
}
// Claude Code draws spaces as cursor-forward (ESC[nC); keep them as spaces.
const clean = (text) => text.replace(/\x1b\[(\d*)C/g, (_, n) => ' '.repeat(Number(n || 1))).replace(/\x1b\[[0-9;?]*[ -\/]*[@-~]/g, '').replace(/\x1b\][^\x07]*\x07/g, '');

// ---------------------------------------------------------------- stray-folder baseline
const LOCAL_WT = path.join(process.env.LOCALAPPDATA ?? path.join(os.homedir(), 'AppData', 'Local'), 'Sambl', 'worktrees');
const MAIN_CHECKOUT = path.resolve(root, '../..');
const strayWatch = {
  [`workspace root ${REPO}`]: () => listDir(REPO),
  [`real-claude workspace root ${REAL_REPO}`]: () => listDir(REAL_REPO),
  [`this checkout ${MAIN_CHECKOUT}`]: () => listDir(MAIN_CHECKOUT),
  [`default worktree root ${LOCAL_WT}`]: () => listDir(LOCAL_WT).concat(listDir(path.join(LOCAL_WT, 'sambl-plans')).map((d) => `sambl-plans/${d}`)),
  [`%TEMP%/sambl-plans`]: () => listDir(path.join(TEMP, 'sambl-plans')),
  [`%TEMP%/sambl-worktrees`]: () => listDir(path.join(TEMP, 'sambl-worktrees')),
  [`${path.basename(MAIN_CHECKOUT)} packages/ui`]: () => listDir(root),
};

// ---------------------------------------------------------------- setup
log(`scratch ${SCRATCH}, daemon ${DAEMON}, binaries from ${BIN_SRC}`);
stopAll();
await sleep(500);
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, REPO, REAL_REPO, WT_ROOT, CLAUDE_CFG]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'claude.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'claude.exe'), path.join(FAKEBIN, 'omp.exe'));
for (const repo of [REPO, REAL_REPO]) {
  git(repo, 'init', '-q', '-b', 'main');
  git(repo, 'config', 'user.name', 'sessions-e2e');
  git(repo, 'config', 'user.email', 'sessions-e2e@example.invalid');
  git(repo, 'config', 'core.autocrlf', 'false');
  writeFileSync(path.join(repo, 'README.md'), '# sessions e2e\n');
  git(repo, 'add', '.');
  git(repo, 'commit', '-q', '-m', 'init');
}
const INITIAL = git(REPO, 'rev-parse', 'main');
const strayBefore = Object.fromEntries(Object.entries(strayWatch).map(([key, fn]) => [key, fn()]));

startDaemon({ port: PORT, repo: REPO, data: path.join(SCRATCH, 'data'), logName: 'daemon.log' });
await waitFor('daemon', async () => (await snap()).cursor !== undefined);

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
const base = `${UI_ORIGIN}/?daemon=${DAEMON}&${uiQuery(dataOf(DAEMON))}`;
const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
const context = await browser.newContext({ reducedMotion: 'reduce', viewport: { width: 1360, height: 880 } });
const page = await context.newPage();
const errors = [];
const sentCmds = [];
page.on('pageerror', (error) => errors.push(error.message));
page.on('console', (message) => { if (message.type() === 'error' && !/Failed to load resource|ERR_CONNECTION_REFUSED|stream/i.test(message.text())) errors.push(`console: ${message.text()}`); });
page.on('request', (request) => {
  if (request.method() !== 'POST' || !new URL(request.url()).pathname.endsWith('/cmd')) return;
  try { sentCmds.push(JSON.parse(request.postData() ?? '{}').params ?? {}); } catch { /* not JSON */ }
});
const shot = (name, selector) => (selector ? page.locator(selector).first() : page).screenshot({ path: path.join(outDir, `${name}.png`) });

/** Open New session from the sidebar and start a session. Returns the new session's run. */
async function uiNewSession({ kind = 'agent', agent, mode, folder, shotName }) {
  const known = new Set(sessionsIn(await snap()).map((run) => run.id));
  await page.locator('button[aria-label="New session"]').first().click();
  await page.waitForSelector('.launch-dialog');
  if (kind === 'terminal') await page.locator('.launch-kind button', { hasText: 'Terminal' }).click();
  const field = (label) => page.locator('.launch-dialog label', { has: page.locator(`span:text-is("${label}")`) });
  if (agent) {
    await field('Agent').locator('.choice-trigger').click();
    await page.getByRole('menuitem', { name: agent, exact: true }).click();
  }
  // The folder field shows when no workspace is known yet (or "Other folder…" is picked).
  if (await page.locator('input[aria-label="Workspace folder"]').count()) await page.locator('input[aria-label="Workspace folder"]').fill(folder ?? REPO);
  if (mode) {
    await field('Where it works').locator('.choice-trigger').click();
    await page.getByRole('menuitem', { name: mode, exact: true }).click();
  }
  if (shotName) await shot(shotName, '.launch-dialog');
  const dialogText = await page.locator('.launch-dialog').innerText();
  await page.locator('.launch-dialog button[type="submit"]').click();
  const run = await waitFor('new session', async () => sessionsIn(await snap()).find((r) => !known.has(r.id)), 30_000);
  const agentId = await waitFor(`agent of ${run.id}`, async () => (await agentsOf(run.id))[0]?.id, 20_000);
  return { run, agentId, dialogText };
}
/** Type a line into the session's first terminal through xterm, as a user would. */
async function typeInPane(line) {
  const helper = page.locator('.xterm-helper-textarea').first();
  await helper.waitFor({ timeout: 15_000 });
  await page.locator('.xterm').first().click();
  await page.keyboard.type(line, { delay: 5 });
  await page.keyboard.press('Enter');
}
async function waitTail(agentId, pattern, label, timeout = 20_000, url = DAEMON) {
  return waitFor(label, async () => { const t = clean(await tailOf(agentId, url)); return pattern.test(t) ? t : false; }, timeout, 400);
}
async function openSessionInUi(id) {
  const row = page.locator(`.side [data-session="${id}"] button`).first();
  await row.waitFor({ timeout: 15_000 });
  await row.click();
  await page.waitForSelector(`.session-head[data-session="${id}"]`, { timeout: 15_000 });
}
async function selectPlan(runId) {
  const row = page.locator(`.side [data-plan="${runId}"] .plan-item`);
  if (!(await row.count())) await page.locator('.side button.ws').first().click();
  await row.first().click();
}

const SETTINGS = { granularity: 'balanced', worker_assignment: 'fresh', start_policy: 'auto', worktree_policy: 'isolated', keep_completed_workers: false, agent_cli: 'claude' };
const attemptsFor = async (runId) => (await snap()).attempts.filter((a) => a.run_id === runId);
async function finishWorker(runId, attempt, files, summary) {
  for (const [file, body] of Object.entries(files)) writeFileSync(path.join(attempt.worktree.path, file), body);
  git(attempt.worktree.path, 'add', '-A');
  git(attempt.worktree.path, ...GIT_ID, 'commit', '-q', '-m', summary);
  return rpc({ kind: 'worker-done', run_id: runId, attempt_id: attempt.id, agent_id: attempt.agent_id, outcome: 'succeeded', summary });
}
function previewOf(runId) {
  const out = sb(['plan', 'preview', '--run', runId, '--json']);
  if (!out.ok) throw new Error(`preview ${runId}: ${out.out}`);
  return jsonOf(out.out);
}
const landPlan = (runId, repo) => sb(['plan', 'land', '--run', runId, '--base-sha', repo.base_sha, '--plan-sha', repo.plan_sha]);
const stagesOf = async (runId) => { const s = await snap(); const ids = s.runs.find((r) => r.id === runId)?.pipeline?.stages ?? []; return ids.map((id) => s.stages.find((st) => st.id === id)).filter(Boolean); };
const heldItems = async () => (await snap()).attention.filter((item) => item.kind === 'session-dirty-checkout');

try {
  await page.goto(base);
  await page.waitForSelector('.side');
  await page.waitForFunction(() => !!document.querySelector('button[aria-label="New session"]:not([disabled])'), null, { timeout: 15_000, polling: 250 });
  const start = await snap();
  record('isolated-daemon', start.runs.length === 0 && start.cursor !== undefined, `fresh daemon on ${DAEMON} (not :4499), ${start.runs.length} runs, no plan selected`);
  await shot('00-home-no-plan');

  // ------------------------------------------------------------ 1. worktree session from the UI, edit, land
  log('scenario 1: new worktree session from the UI, edit, land');
  const s1 = await uiNewSession({ agent: 'Claude Code', folder: REPO, shotName: '01-new-session-dialog' });
  const createCmd = sentCmds.find((c) => c.kind === 'session-create');
  const r1 = s1.run;
  const b1 = r1.branches?.[0];
  record('s1-created-from-ui', createCmd && createCmd.mode === 'worktree' && createCmd.agent_cli === 'claude' && same(createCmd.root, REPO) && r1.session?.mode === 'worktree' && b1?.plan_branch === `sambl/${r1.id}` && b1?.base_branch === 'main' && (await snap()).runs.filter((r) => r.kind !== 'session').length === 0,
    `UI sent ${JSON.stringify(createCmd)}; ${r1.id}: mode ${r1.session?.mode}, branch ${b1?.plan_branch} from ${b1?.base_branch}@${b1?.forked_from?.slice(0, 8)}, cwd ${r1.session?.cwd}; plans in the daemon: 0`);
  const wt1 = r1.session.cwd;
  record('s1-worktree', existsSync(wt1) && same(wt1, b1.worktree) && wt1.toLowerCase().startsWith(WT_ROOT.toLowerCase()) && worktreeList(REPO).some((p) => same(p, wt1)) && git(wt1, 'symbolic-ref', '--short', 'HEAD') === b1.plan_branch,
    `worktree ${wt1} exists on ${git(wt1, 'symbolic-ref', '--short', 'HEAD')}, under SAMBL_WORKTREE_ROOT`);
  await waitTail(s1.agentId, /fake agent ready/, 's1 agent ready');
  await page.waitForSelector(`.session-head[data-session="${r1.id}"]`, { timeout: 15_000 });
  await typeInPane('write feature.txt hello from a session');
  await waitTail(s1.agentId, /wrote feature\.txt/, 's1 write');
  await typeInPane('commit Add feature.txt from the session');
  const t1 = await waitTail(s1.agentId, /committed Add feature\.txt/, 's1 commit');
  const s1Tip = git(REPO, 'rev-parse', b1.plan_branch);
  record('s1-edit-typed-in-pane', /cwd=.*session/i.test(t1) && git(REPO, 'log', '-1', '--format=%s', b1.plan_branch) === 'Add feature.txt from the session' && git(REPO, 'rev-parse', 'main') === INITIAL,
    `typed "write feature.txt ..." and "commit ..." into the pane's xterm; ${b1.plan_branch} tip ${s1Tip.slice(0, 8)} "${git(REPO, 'log', '-1', '--format=%s', b1.plan_branch)}"; main still ${INITIAL.slice(0, 8)}`);
  await sleep(800);
  await shot('02-session-view-after-edit');
  // The header's preview was read before the commit; it refreshes every 30 s.
  const committedAt = Date.now();
  const landSel = `.session-head[data-session="${r1.id}"] .land-btn`;
  const whyAfterCommit = (await page.locator(`.session-head[data-session="${r1.id}"] .land-why`).textContent().catch(() => null)) ?? null;
  await page.waitForFunction((sel) => document.querySelector(sel)?.getAttribute('aria-disabled') !== 'true', landSel, { timeout: 60_000, polling: 250 });
  const landEnabledMs = Date.now() - committedAt;
  // The header re-reads the preview when the session branch tip moves (F2, docs/verification/sessions): seconds, not the 30 s refresh.
  const landEnabledAfterCommit = Date.now() - committedAt;
  record('s1-land-enabled-after-commit', landEnabledAfterCommit < 10_000, whyAfterCommit
    ? `Land was disabled with "${whyAfterCommit}" right after the commit and enabled ${(landEnabledAfterCommit / 1000).toFixed(1)} s after it`
    : 'Land enabled right after the commit');
  await shot('02b-session-view-land-ready');
  await page.getByRole('button', { name: `Land ${r1.title}` }).click();
  await page.waitForSelector('.land-dialog');
  const landBtn = page.locator('.land-dialog .launch-actions .btn.p');
  await page.waitForFunction(() => /Land 1 commit/.test(document.querySelector('.land-dialog .launch-actions .btn.p')?.textContent ?? ''), null, { timeout: 15_000, polling: 250 });
  await shot('03-land-dialog', '.land-dialog');
  await landBtn.click();
  const landed1 = await waitFor('s1 landed', async () => { const r = await runOf(r1.id); return r?.session?.state === 'landed' && r; }, 30_000);
  const main1 = git(REPO, 'rev-parse', 'main');
  const wtGone1 = await waitFor('s1 worktree removed', () => !existsSync(wt1), 20_000, 250).catch(() => false);
  const branchGone1 = await waitFor('s1 branch swept', () => !branchExists(REPO, b1.plan_branch), 20_000, 500).catch(() => false);
  record('s1-landed', sentCmds.some((c) => c.kind === 'session-land' && c.run_id === r1.id) && gitOk(REPO, 'merge-base', '--is-ancestor', s1Tip, 'main').ok && git(REPO, 'show', 'main:feature.txt') === 'hello from a session' && readFileSync(path.join(REPO, 'feature.txt'), 'utf8').trim() === 'hello from a session' && landed1.archived,
    `UI sent session-land; main ${INITIAL.slice(0, 8)} -> ${main1.slice(0, 8)} contains ${s1Tip.slice(0, 8)}; main:feature.txt = "${git(REPO, 'show', 'main:feature.txt')}"; the root checkout has it too; session state ${landed1.session.state}, archived ${landed1.archived}`);
  record('s1-worktree-removed', wtGone1 && !worktreeList(REPO).some((p) => same(p, wt1)) && (await agentsOf(r1.id)).length === 0,
    `worktree folder ${existsSync(wt1) ? 'still exists' : 'removed'}; git worktree list: ${worktreeList(REPO).join(', ')}; live agents of ${r1.id}: ${(await agentsOf(r1.id)).length}; branch ${b1.plan_branch} ${branchGone1 ? 'deleted by the archive sweep' : 'still exists'}`);
  await page.waitForTimeout(600);
  await shot('04-after-land-home');

  // ------------------------------------------------------------ 2. discard
  log('scenario 2: discard');
  const s2 = await uiNewSession({ agent: 'Claude Code' });
  const r2 = s2.run;
  const b2 = r2.branches[0];
  const wt2 = r2.session.cwd;
  await waitTail(s2.agentId, /fake agent ready/, 's2 ready');
  await send(s2.agentId, 'write committed.txt kept on the branch');
  await waitTail(s2.agentId, /wrote committed\.txt/, 's2 write 1');
  await send(s2.agentId, 'commit Work to throw away');
  await waitTail(s2.agentId, /committed Work to throw away/, 's2 commit');
  await send(s2.agentId, 'write uncommitted.txt dirty worktree');
  await waitTail(s2.agentId, /wrote uncommitted\.txt/, 's2 write 2');
  const s2Tip = git(REPO, 'rev-parse', b2.plan_branch);
  const mainBefore2 = git(REPO, 'rev-parse', 'main');
  record('s2-work-before-discard', branchExists(REPO, b2.plan_branch) && existsSync(path.join(wt2, 'uncommitted.txt')) && s2Tip !== mainBefore2,
    `${r2.id} on ${b2.plan_branch} at ${s2Tip.slice(0, 8)} (1 commit ahead) with uncommitted.txt untracked in ${wt2}`);
  await openSessionInUi(r2.id);
  await page.locator('.session-head button.danger', { hasText: 'Discard' }).click();
  await page.waitForSelector('[role="alertdialog"]');
  const discardText = await page.locator('[role="alertdialog"]').innerText();
  await shot('05-discard-confirm', '[role="alertdialog"]');
  await page.getByRole('button', { name: 'Discard session' }).click();
  const discarded = await waitFor('s2 discarded', async () => { const r = await runOf(r2.id); return r?.session?.state === 'discarded' && r; }, 30_000);
  const wtGone2 = await waitFor('s2 worktree removed', () => !existsSync(wt2), 20_000, 250).catch(() => false);
  record('s2-discarded', sentCmds.some((c) => c.kind === 'session-discard' && c.run_id === r2.id) && /sambl\/session/.test(discardText) && discarded.archived && !branchExists(REPO, b2.plan_branch) && wtGone2 && !worktreeList(REPO).some((p) => same(p, wt2)) && git(REPO, 'rev-parse', 'main') === mainBefore2 && gitOk(REPO, 'cat-file', '-e', s2Tip).ok,
    `confirm said "${discardText.replace(/\s+/g, ' ').trim()}"; after Discard session: state ${discarded.session.state}, archived ${discarded.archived}; branch ${b2.plan_branch} ${branchExists(REPO, b2.plan_branch) ? 'EXISTS' : 'deleted'}; worktree ${existsSync(wt2) ? 'EXISTS' : 'removed'}; git worktree list ${worktreeList(REPO).length} entry; main unchanged at ${mainBefore2.slice(0, 8)}`);
  await page.waitForTimeout(500);
  await shot('06-after-discard');

  // ------------------------------------------------------------ 3. daemon restart resumes the claude pane (fake claude)
  log('scenario 3: restart resumes the native session (fake claude)');
  const s3New = sb(['session', 'new', '--root', REPO, '--agent', 'claude', '--title', 'Restart check', '--json']);
  const r3Id = s3New.ok ? jsonOf(s3New.out).id : null;
  if (!r3Id) throw new Error(`session new: ${s3New.out}`);
  const agent3 = await waitFor('s3 agent', async () => (await agentsOf(r3Id))[0], 20_000);
  await waitTail(agent3.id, /fake agent ready mode=fresh/, 's3 ready');
  const pane3 = (await snap()).panes.find((p) => p.id === agent3.pane_id);
  const sid3 = pane3?.restart?.profile?.native_session?.value;
  sb(['session', 'send', '--agent', agent3.id, '--text', 'echo remember the codeword heron']);
  await waitTail(agent3.id, /^remember the codeword heron/m, 's3 exchange');
  const transcript3 = path.join(CLAUDE_CFG, 'projects', 'fake-e2e', `${sid3}.jsonl`);
  record('s3-fresh-launch', !!sid3 && pane3.restart.profile.native_session.provider === 'claude' && agentLog().some((l) => l.includes(`mode=fresh sid=${sid3}`) && l.includes(`session=${r3Id}`)) && existsSync(transcript3),
    `pane ${pane3?.id} launched with --session-id ${sid3} (journaled NativeSessionRef provider ${pane3?.restart?.profile?.native_session?.provider}); SAMBL_SESSION_ID=${r3Id} in its env; after one exchange its transcript exists at ${path.relative(SCRATCH, transcript3)}`);
  const pid3 = agentLog().filter((l) => l.includes(`sid=${sid3}`)).pop()?.split(' ')[0];
  await openSessionInUi(r3Id);
  await shot('07-before-restart');
  stopDaemon(PORT);
  for (const p of fakeAgents()) killTree(p.ProcessId);
  await waitFor('daemon down', async () => { try { await snap(); return false; } catch { return true; } }, 10_000);
  log('daemon stopped; restarting');
  startDaemon({ port: PORT, repo: REPO, data: path.join(SCRATCH, 'data'), logName: 'daemon.log' });
  await waitFor('daemon back', async () => (await snap()).cursor !== undefined, 30_000);
  // A restart brings the session's pane back asleep (docs/c4.md, "Sleeping panes"); Wake resumes it.
  const asleep3 = await waitFor('s3 pane asleep', async () => (await snap()).panes.find((p) => p.id === pane3.id)?.sleeping, 20_000, 500).catch(() => null);
  if (asleep3) await rpc({ kind: 'pane-wake', pane_id: pane3.id });
  const resumedLine = await waitFor('s3 resumed launch', () => agentLog().find((l) => l.includes(`mode=resume sid=${sid3}`)), 30_000, 500).catch(() => null);
  const agent3b = await waitFor('s3 agent after restart', async () => (await agentsOf(r3Id))[0], 20_000).catch(() => null);
  const tail3 = agent3b ? await waitTail(agent3b.id, /resumed conversation/, 's3 resumed tail', 20_000).catch(() => clean('')) : '';
  const pane3b = (await snap()).panes.find((p) => p.id === pane3.id);
  record('s3-restart-resumes', !!resumedLine && resumedLine.split(' ')[0] !== pid3 && /resumed conversation: 1 earlier lines, last: echo remember the codeword heron/.test(tail3) && pane3b?.restart?.profile?.native_session?.value === sid3 && agent3b?.pane_id === pane3.id,
    `after killing daemon ${PORT} and its panes and restarting it: pane ${pane3.id} relaunched (pid ${pid3} -> ${resumedLine?.split(' ')[0]}) with --resume ${sid3}; its screen: "${(tail3.match(/resumed conversation[^\r\n]*/) ?? [''])[0]}"; journaled session id unchanged`);
  await page.waitForTimeout(1500);
  await openSessionInUi(r3Id).catch(() => {});
  await page.waitForFunction(() => /resumed conversation/.test(document.querySelector('.xterm-rows')?.textContent ?? ''), null, { timeout: 15_000, polling: 250 }).catch(() => null);
  await shot('08-after-restart-resumed');
  sb(['session', 'discard', '--session', r3Id]);

  // ------------------------------------------------------------ 4. held landing while a main-mode session dirties the checkout
  log('scenario 4: parallel isolated workers vs a dirty main-mode session');
  const s4 = await uiNewSession({ kind: 'terminal', shotName: '09-new-terminal-session-main' });
  const r4 = s4.run;
  record('s4-main-session', r4.session?.mode === 'main' && same(r4.session.cwd, REPO) && (r4.branches ?? []).length === 0 && /shares the checkout|main checkout/i.test(s4.dialogText),
    `terminal from New session defaulted to ${r4.session?.mode} mode in ${r4.session?.cwd} with no branch; dialog warned: "${(s4.dialogText.match(/[^\n]*checkout[^\n]*/gi) ?? []).slice(-1)[0] ?? ''}"`);
  const planA = sb(['plan', 'create', '--title', 'Parallel plan', '--root', REPO]).out.split(/\s+/)[0];
  const setA = sb(['cmd', JSON.stringify({ kind: 'run-set-settings', run_id: planA, settings: SETTINGS })]);
  if (!setA.ok) throw new Error(`settings: ${setA.out}`);
  for (const [title, spec] of [['P1: left', 'Write left.txt'], ['P2: right', 'Write right.txt']]) {
    const added = await rpc({ kind: 'plan-add-stage', run_id: planA, stage_kind: 'implementor', title, spec, after: null, as_proposed: false, parallel_group: 'pair', repos: [] });
    if (!added.ok) throw new Error(`plan add ${title}: ${added.out}`);
  }
  commands.push(`(cmd) plan-add-stage x2 with parallel_group "pair" into ${planA}`);
  const [p1, p2] = await waitFor('both workers running', async () => {
    const running = (await attemptsFor(planA)).filter((a) => a.status === 'running' && a.worktree && a.agent_id);
    return running.length === 2 && running;
  }, 40_000);
  // The main-mode session's shell dirties the root checkout.
  await send(s4.agentId, 'echo session wip>> README.md');
  await waitFor('README dirty', () => /README\.md/.test(git(REPO, 'status', '--porcelain')), 10_000);
  record('s4-parallel-isolated', !same(p1.worktree.path, REPO) && !same(p2.worktree.path, REPO) && !same(p1.worktree.path, p2.worktree.path) && git(REPO, 'status', '--porcelain') === 'M README.md',
    `${p1.id} in ${p1.worktree.path} and ${p2.id} in ${p2.worktree.path} run at once (plan branch ${p1.worktree.plan_branch}); the session's shell ran "echo session wip>> README.md" in the root: status "${git(REPO, 'status', '--porcelain')}"`);
  const done1 = await finishWorker(planA, p1, { 'left.txt': 'left\n' }, 'P1 done');
  const done2 = await finishWorker(planA, p2, { 'right.txt': 'right\n' }, 'P2 done');
  const stagesA = async () => (await stagesOf(planA)).map((s) => `${s.title}=${s.status}`).join(', ');
  record('s4-worker-done', done1.ok && done2.ok, `worker-done P1 -> ${done1.ok ? 'ok' : done1.out}; P2 -> ${done2.ok ? 'ok' : done2.out}; stages ${await stagesA()}`);
  await waitFor('both stages done', async () => (await stagesOf(planA)).filter((s) => s.status === 'done').length === 2, 30_000)
    .catch(async (error) => { throw new Error(`${error.message}; stages ${await stagesA()}; attempts ${(await attemptsFor(planA)).map((a) => `${a.id}=${a.status}`).join(', ')}`); });
  const planBranchA = (await runOf(planA)).branches[0].plan_branch;
  const heldAtWorkers = await heldItems();
  note('s4-worker-merges', `worker-done ${done1.ok ? 'ok' : done1.out} / ${done2.ok ? 'ok' : done2.out}: plan-mode workers merge into ${planBranchA} in the plan worktree, not the root checkout, so the dirty session does not hold them (held items now: ${heldAtWorkers.length}); the hold applies to the landing into the root checkout`);
  const pvHeld = previewOf(planA).repos[0];
  const landHeld = landPlan(planA, pvHeld);
  const held = (await heldItems()).find((item) => item.run_id === planA);
  const attemptStates = (await attemptsFor(planA)).map((a) => a.status).join('/');
  record('s4-landing-held', !landHeld.ok && held?.id === `session-dirty-checkout-${planA}` && held.label.includes(r4.id) && git(REPO, 'rev-parse', 'main') === main1 && git(REPO, 'status', '--porcelain') === 'M README.md' && pvHeld.blocking.some((b) => /session|held/i.test(b)),
    `preview blocking: ${JSON.stringify(pvHeld.blocking)}; plan land -> ${landHeld.out.split('\n').pop()}; attention ${held?.id} (kind ${held?.kind}): "${held?.label}"; main unchanged, README.md still the session's edit`);
  await selectPlan(planA);
  await page.waitForSelector('.attn button:text-is("Open session")', { timeout: 15_000 });
  await shot('10-held-attention-plan');
  await page.locator('.attn button:text-is("Open session")').first().click();
  await page.waitForSelector(`.session-head[data-session="${r4.id}"]`, { timeout: 10_000 });
  await shot('11-open-session-from-attention');
  // Clean the checkout from the session's shell; the retried landing goes through and clears the item.
  await send(s4.agentId, 'git checkout -- README.md');
  await waitFor('README clean', () => git(REPO, 'status', '--porcelain') === '', 10_000);
  const pvClean = previewOf(planA).repos[0];
  const landClean = landPlan(planA, pvClean);
  const heldAfterA = (await heldItems()).filter((item) => item.run_id === planA);
  record('s4-lands-after-clean', landClean.ok && heldAfterA.length === 0 && git(REPO, 'show', 'main:left.txt') === 'left' && git(REPO, 'show', 'main:right.txt') === 'right' && (await runOf(r4.id)).session.state === 'open',
    `session shell ran "git checkout -- README.md"; session still open; plan land -> ${landClean.ok ? 'ok' : landClean.out}; main now has left.txt and right.txt; held items for ${planA}: ${heldAfterA.length}`);

  // Second round: the session ends instead (Discard), leaving an untracked file behind.
  const planB = sb(['plan', 'create', '--title', 'Plan after discard', '--root', REPO]).out.split(/\s+/)[0];
  sb(['cmd', JSON.stringify({ kind: 'run-set-settings', run_id: planB, settings: SETTINGS })]);
  for (const [title, spec] of [['Q1: up', 'Write up.txt'], ['Q2: down', 'Write down.txt']]) {
    const added = await rpc({ kind: 'plan-add-stage', run_id: planB, stage_kind: 'implementor', title, spec, after: null, as_proposed: false, parallel_group: 'pair', repos: [] });
    if (!added.ok) throw new Error(`plan add ${title}: ${added.out}`);
  }
  const [q1, q2] = await waitFor('plan B workers', async () => { const r = (await attemptsFor(planB)).filter((a) => a.status === 'running' && a.worktree && a.agent_id); return r.length === 2 && r; }, 40_000);
  await send(s4.agentId, 'echo notes>> session-notes.txt');
  await waitFor('untracked notes', () => /session-notes\.txt/.test(git(REPO, 'status', '--porcelain')), 10_000);
  await finishWorker(planB, q1, { 'up.txt': 'up\n' }, 'Q1 done');
  await finishWorker(planB, q2, { 'down.txt': 'down\n' }, 'Q2 done');
  await waitFor('plan B stages done', async () => (await stagesOf(planB)).filter((s) => s.status === 'done').length === 2, 30_000);
  const landHeldB = landPlan(planB, previewOf(planB).repos[0]);
  const heldB = (await heldItems()).find((item) => item.run_id === planB);
  const discardS4 = sb(['session', 'discard', '--session', r4.id]);
  const heldAfterDiscard = (await heldItems()).filter((item) => item.run_id === planB);
  const landB = landPlan(planB, previewOf(planB).repos[0]);
  record('s4-released-by-discard', !landHeldB.ok && heldB && discardS4.ok && heldAfterDiscard.length === 0 && landB.ok && git(REPO, 'show', 'main:up.txt') === 'up' && existsSync(path.join(REPO, 'session-notes.txt')),
    `with only an untracked session-notes.txt: land -> held (${heldB?.id}); session discard -> ${discardS4.ok ? 'ok' : discardS4.out}; held items left ${heldAfterDiscard.length}; land again -> ${landB.ok ? 'ok' : landB.out}; the main-mode checkout was left as it is (session-notes.txt kept)`);
  rmSync(path.join(REPO, 'session-notes.txt'), { force: true });

  // ------------------------------------------------------------ 5. promote to plan, dispatch one stage from it
  log('scenario 5: promote a session and dispatch a stage from it');
  const s5 = await uiNewSession({ agent: 'Claude Code' });
  const r5 = s5.run;
  const b5 = r5.branches[0];
  await waitTail(s5.agentId, /fake agent ready/, 's5 ready');
  await send(s5.agentId, 'write design.md promote me');
  await waitTail(s5.agentId, /wrote design\.md/, 's5 write');
  await openSessionInUi(r5.id);
  await page.getByRole('button', { name: 'Promote to plan' }).click();
  await page.waitForSelector('.session-promote');
  await page.locator('.session-promote input').fill('Promoted plan');
  await shot('12-promote-dialog', '.session-promote');
  await page.locator('.session-promote button[type="submit"]').click();
  const promoted = await waitFor('promoted', async () => { const r = await runOf(r5.id); return r?.kind === 'plan' && r; }, 30_000);
  const promoteCommit = git(REPO, 'rev-parse', b5.plan_branch);
  const orchPaneId = (await agentsOf(r5.id))[0]?.pane_id;
  const orchPane = (await snap()).panes.find((p) => p.id === orchPaneId);
  const tail5 = await waitTail(s5.agentId, /promoted this session to the plan/, 's5 notice', 15_000).catch(() => clean(''));
  record('s5-promoted', sentCmds.some((c) => c.kind === 'session-promote' && c.run_id === r5.id) && promoted.id === r5.id && promoted.title === 'Promoted plan' && promoted.session?.state === 'promoted' && promoted.settings?.worktree_policy === 'isolated' && git(REPO, 'show', `${b5.plan_branch}:design.md`) === 'promote me' && /^orchestrator/.test(orchPane?.title ?? '') && /promoted this session to the plan/.test(tail5),
    `UI sent session-promote; ${r5.id} is now kind ${promoted.kind} "${promoted.title}" (session state ${promoted.session?.state}), worktree_policy ${promoted.settings?.worktree_policy}; uncommitted design.md committed to ${b5.plan_branch} as ${promoteCommit.slice(0, 8)}; pane retitled "${orchPane?.title}"; the agent got the notice in place`);
  await page.waitForTimeout(800);
  await shot('13-promoted-plan-view');
  // The promoted agent dispatches a stage itself, with the SAMBL_RUN_ID and CLI its pane already has.
  await send(s5.agentId, 'run sambl plan add --run %SAMBL_RUN_ID% --kind implementor --title "Stage from the promoted session" --spec "Write stage.txt"');
  commands.push(`(typed into the promoted agent's pane) run sambl plan add --run %SAMBL_RUN_ID% --kind implementor --title "Stage from the promoted session" --spec "Write stage.txt"`);
  const addTail = await waitTail(s5.agentId, /run exit=/, 's5 plan add', 30_000).catch(() => clean(''));
  let stage5 = await waitFor('stage 5', async () => (await stagesOf(r5.id))[0], 20_000).catch(() => null);
  if (stage5?.status === 'proposed') {
    note('s5-stage-proposed', `the stage was added as proposed; accepting it with plan accept`);
    sb(['plan', 'accept', '--run', r5.id, '--stage', stage5.id]);
  }
  note('s5-plan-settings', `promoted plan settings: ${JSON.stringify((await runOf(r5.id))?.settings)}`);
  const w5 = await waitFor('s5 worker', async () => (await attemptsFor(r5.id)).find((a) => a.status === 'running' && a.worktree && a.agent_id), 40_000).catch(() => null);
  record('s5-stage-dispatched', !!w5 && w5.worktree.plan_branch === b5.plan_branch && w5.worktree.forked_from === promoteCommit && !same(w5.worktree.path, r5.session.cwd) && existsSync(path.join(w5.worktree.path, 'design.md')),
    `agent pane ran \`sambl plan add\`: "${(addTail.match(/run exit=[^\r\n]*/) ?? [''])[0].slice(0, 200)}"; stage ${stage5?.id} "${stage5?.title}" dispatched as ${w5?.id} in ${w5?.worktree?.path} on ${w5?.worktree?.branch}, forked from ${w5?.worktree?.forked_from?.slice(0, 8)} of ${w5?.worktree?.plan_branch} (has design.md)`);
  if (w5) {
    const done5 = await finishWorker(r5.id, w5, { 'stage.txt': 'stage\n' }, 'Stage from the promoted session');
    await waitFor('s5 stage done', async () => (await snap()).stages.find((s) => s.id === stage5.id)?.status === 'done', 30_000).catch(() => null);
    const pv5 = previewOf(r5.id).repos[0];
    const land5 = landPlan(r5.id, pv5);
    record('s5-merged-and-landed', done5.ok && git(REPO, 'show', `${b5.plan_branch}:stage.txt`) === 'stage' && land5.ok && git(REPO, 'show', 'main:design.md') === 'promote me' && git(REPO, 'show', 'main:stage.txt') === 'stage',
      `worker-done -> ${done5.ok ? 'ok' : done5.out}; ${b5.plan_branch} has stage.txt; plan land into ${pv5.base_branch} -> ${land5.ok ? 'ok' : land5.out}; main has design.md and stage.txt`);
    note('s5-plan-worktree-after-land', `after landing, the promoted plan's checkout ${r5.session.cwd} ${existsSync(r5.session.cwd) ? 'still exists (its orchestrator pane, the former session agent, still runs there)' : 'was removed'}; ${b5.plan_branch} ${branchExists(REPO, b5.plan_branch) ? 'kept' : 'deleted'}`);
  }
  await page.waitForTimeout(500);
  await shot('14-after-promoted-stage');
  record('no-page-errors', errors.length === 0, errors.length ? errors.slice(0, 5).join(' | ') : 'none');
} catch (error) {
  record('run', false, error instanceof Error ? error.stack ?? error.message : String(error));
  await shot('failure').catch(() => {});
}
stopDaemon(PORT);
for (const p of fakeAgents()) killTree(p.ProcessId);

// ---------------------------------------------------------------- 3b. real Claude Code: restart resumes the conversation
const REAL = `http://127.0.0.1:${REAL_PORT}`;
/** Screenshot a real-daemon session in the UI (a fresh page, so it picks up restarts). */
async function realShot(sessionId, name) {
  const realPage = await context.newPage();
  try {
    await realPage.goto(`${UI_ORIGIN}/?daemon=${REAL}&${uiQuery(dataOf(REAL))}`);
    await realPage.locator(`.side [data-session="${sessionId}"] button`).first().click({ timeout: 15_000 });
    await realPage.waitForSelector('.xterm-rows', { timeout: 15_000 });
    await realPage.waitForTimeout(2500);
    await realPage.screenshot({ path: path.join(outDir, `${name}.png`) });
  } catch (error) {
    console.log(`screenshot ${name} failed: ${error.message}`);
  } finally {
    await realPage.close();
  }
}
const realClaude = process.env.SAMBL_E2E_REAL_CLAUDE !== '0' && (() => { try { execFileSync('where', ['claude'], { stdio: 'ignore' }); return true; } catch { return false; } })();
let realSid = null;
if (!realClaude) {
  note('real-claude', 'skipped: SAMBL_E2E_REAL_CLAUDE=0 or no claude on PATH');
} else {
  log('scenario 3b: real claude restart');
  try {
    const realData = path.join(SCRATCH, 'data-real');
    startDaemon({ port: REAL_PORT, repo: REAL_REPO, data: realData, real: true, logName: 'daemon-real.log' });
    await waitFor('real daemon', async () => (await snapAt(REAL)).cursor !== undefined);
    const created = sbAt(REAL, ['session', 'new', '--root', REAL_REPO, '--agent', 'claude', '--title', 'Real claude restart', '--json']);
    const rid = jsonOf(created.out).id;
    const ragent = await waitFor('real agent', async () => (await agentsOf(rid, REAL))[0], 30_000);
    const rpane = (await snapAt(REAL)).panes.find((p) => p.id === ragent.pane_id);
    realSid = rpane.restart.profile.native_session.value;
    // Each worktree session is a folder Claude has never seen, so it asks whether to trust it, and
    // its highlighted default is "No, exit": Enter alone ends the session. The daemon answers it
    // (auto-accept, docs/c4.md); only if the prompt is still up 20 s later does the harness pick
    // "Yes" itself (Down, Enter).
    const ready = /shift\+tab|for shortcuts|Claude Code v/i;
    const first = await waitFor('claude started', async () => { const t = clean(await tailOf(ragent.id, REAL)); return /trust|for shortcuts|shift\+tab/i.test(t) ? t : false; }, 60_000, 1000);
    const trustAsked = /trust this folder/i.test(first);
    if (trustAsked) {
      writeFileSync(path.join(outDir, 'real-claude-trust-prompt.txt'), first.replace(/[^\S\n]+\n/g, '\n'));
      const accepted = await waitFor('daemon trust accept', async () => (await snapAt(REAL)).panes.find((p) => p.id === ragent.pane_id)?.trust_accepted, 20_000, 1000).catch(() => null);
      if (!accepted) {
        await sendAt(REAL, ragent.id, '\x1b[B', true);
        await sleep(500);
        await sendAt(REAL, ragent.id, '\r', true);
      }
      await waitFor('claude prompt', async () => ready.test(clean(await tailOf(ragent.id, REAL)).split(/trust this folder/i).pop()), 60_000, 1000);
    }
    // Claude keeps the answer per repository, so only the first session in a repo it has not seen asks.
    note('real-claude-trust-prompt', trustAsked
      ? `Claude asked "Is this a project you created or one you trust?" for the session worktree, with "No, exit" preselected: pressing Enter ends the session. Answered Down+Enter (text in real-claude-trust-prompt.txt)`
      : 'no trust prompt (this scratch repo was trusted by an earlier run; Claude remembers the answer per repository)');
    await sleep(2000);
    // `sambl session send` goes through submit_prompt for Claude panes: the text, then CR alone 150 ms later (F1).
    sbAt(REAL, ['session', 'send', '--agent', ragent.id, '--text', 'Reply with the word banana spelled backwards in capital letters and nothing else. Do not use any tools.']);
    const answerSeen = async () => /ANANAB/.test(clean(await tailOf(ragent.id, REAL, 32_768)));
    const submitted = await waitFor('claude answer', answerSeen, 45_000, 2000).catch(() => false);
    await realShot(rid, '15-real-claude-after-session-send');
    record('real-claude-session-send-submits', submitted, submitted
      ? 'sambl session send submitted the prompt'
      : 'sambl session send typed the prompt into Claude\'s input box, but the CR sent 150 ms later became a newline there (Claude read it as part of the paste): nothing was submitted in 45 s (screenshot 15). A second, separate CR submits it; sending one now');
    if (!submitted) await sendAt(REAL, ragent.id, '\r', true);
    const answered = submitted || await waitFor('claude answer', answerSeen, 180_000, 2000).catch(() => false);
    await realShot(rid, '16-real-claude-answered');
    const transcript = await waitFor('real transcript', () => listDir(path.join(os.homedir(), '.claude', 'projects')).map((d) => path.join(os.homedir(), '.claude', 'projects', d, `${realSid}.jsonl`)).find((f) => existsSync(f)), 30_000, 1000).catch(() => null);
    const firstProc = claudeWith(realSid);
    record('real-claude-fresh', answered && !!transcript && firstProc.some((p) => /--session-id/.test(p.CommandLine)),
      `real Claude Code ${execFileSync('cmd.exe', ['/d', '/c', 'claude --version'], { encoding: 'utf8' }).trim()} in ${rid} launched with --session-id ${realSid}; answered "ANANAB" ${answered}; transcript ${transcript ? 'written' : 'missing'}`);
    stopDaemon(REAL_PORT);
    for (const p of claudeWith(realSid)) killTree(p.ProcessId);
    await waitFor('real daemon down', async () => { try { await snapAt(REAL); return false; } catch { return true; } }, 10_000);
    startDaemon({ port: REAL_PORT, repo: REAL_REPO, data: realData, real: true, logName: 'daemon-real.log' });
    await waitFor('real daemon back', async () => (await snapAt(REAL)).cursor !== undefined, 30_000);
    // A restart brings the session's pane back asleep (docs/c4.md, "Sleeping panes"); Wake resumes it.
    const asleep = await waitFor('session pane asleep', async () => (await snapAt(REAL)).panes.find((p) => p.id === rpane.id)?.sleeping, 20_000, 500).catch(() => null);
    if (asleep) await rpcAt(REAL, { kind: 'pane-wake', pane_id: rpane.id });
    const resumedProc = await waitFor('claude --resume', () => claudeWith(realSid).find((p) => /--resume/.test(p.CommandLine)), 60_000, 1000).catch(() => null);
    const ragent2 = await waitFor('real agent after restart', async () => (await agentsOf(rid, REAL))[0], 30_000).catch(() => null);
    const history = ragent2 ? await waitFor('resumed history', async () => /ANANAB/.test(clean(await tailOf(ragent2.id, REAL, 32_768))), 60_000, 1000).catch(() => false) : false;
    const rtail = ragent2 ? clean(await tailOf(ragent2.id, REAL, 32_768)) : '';
    writeFileSync(path.join(outDir, 'real-claude-resumed-tail.txt'), rtail.replace(/[^\S\n]+\n/g, '\n').replace(/\n{3,}/g, '\n\n'));
    await realShot(rid, '17-real-claude-resumed-after-restart');
    record('real-claude-resumes', !!resumedProc && history && (await snapAt(REAL)).panes.find((p) => p.id === rpane.id)?.restart?.profile?.native_session?.value === realSid,
      `after killing daemon ${REAL_PORT} with its claude and restarting: claude relaunched with "${(resumedProc?.CommandLine.match(/--resume \S+/) ?? ['(none)'])[0]}"; the resumed screen shows the earlier answer ANANAB (${history}); tail saved to real-claude-resumed-tail.txt`);
    const discardReal = sbAt(REAL, ['session', 'discard', '--session', rid]);
    record('real-claude-discard', discardReal.ok && !branchExists(REAL_REPO, `sambl/${rid}`) && worktreeList(REAL_REPO).length === 1, `session discard -> ${discardReal.ok ? 'ok' : discardReal.out}; branch and worktree gone`);
  } catch (error) {
    record('real-claude', false, error instanceof Error ? error.stack ?? error.message : String(error));
  } finally {
    stopDaemon(REAL_PORT);
    if (realSid) for (const p of claudeWith(realSid)) killTree(p.ProcessId);
  }
}

await browser.close();
server.close();

// ---------------------------------------------------------------- stray folders and logs
await sleep(1000);
const strayAfter = Object.fromEntries(Object.entries(strayWatch).map(([key, fn]) => [key, fn()]));
const EXPECTED_NEW = { [`workspace root ${REPO}`]: ['feature.txt', 'left.txt', 'right.txt', 'up.txt', 'down.txt', 'design.md', 'stage.txt'] };
const strays = [];
for (const [key, before] of Object.entries(strayBefore)) {
  const added = strayAfter[key].filter((name) => !before.includes(name) && !(EXPECTED_NEW[key] ?? []).includes(name));
  if (added.length) strays.push(`${key}: ${added.join(', ')}`);
}
const oddNames = Object.values(strayAfter).flat().filter((name) => /^Users.*AppData|\.log$/i.test(name));
const strayStatus = git(REPO, 'status', '--porcelain', '--ignored');
record('no-stray-folders', strays.length === 0 && strayStatus === '',
  `new entries beyond the landed files: ${strays.length ? strays.join(' | ') : 'none'}; workspace root git status --ignored: ${JSON.stringify(strayStatus)}; Users*AppData* or *.log names in watched folders (pre-existing included): ${oddNames.length ? oddNames.join(', ') : 'none'}; scratch worktree root now holds ${listDir(path.join(WT_ROOT, 'sambl-plans')).map((d) => `${d}/[${listDir(path.join(WT_ROOT, 'sambl-plans', d)).join(', ')}]`).join(' ')}`);

stopAll();
writeFileSync(path.join(outDir, 'e2e-results.json'), `${JSON.stringify({ ports: [PORT, REAL_PORT], results, commands }, null, 2)}\n`);
// Real-claude transcripts of this scratch run live in the user's ~/.claude/projects; drop only ours.
for (const dir of listDir(path.join(os.homedir(), '.claude', 'projects')).filter((d) => /sambl-sessions-e2e/i.test(d))) {
  rmSync(path.join(os.homedir(), '.claude', 'projects', dir), { recursive: true, force: true });
}
if (!process.env.SAMBL_E2E_KEEP) rmSync(SCRATCH, { recursive: true, force: true });
const failed = results.filter((r) => !r.pass);
console.log(`${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
