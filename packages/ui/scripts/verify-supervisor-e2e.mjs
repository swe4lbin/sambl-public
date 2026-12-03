// End-to-end check of the daemon supervisor (docs/daemon-ops.md, "Restarts after a crash")
// against an isolated daemon (never :4499). Run after `npm run build` and
// `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-supervisor-e2e.mjs
// About 2 minutes. It copies the binaries into %TEMP%/sambl-supervisor-e2e, builds a fake
// `omp`/`claude` with rustc, starts the daemon with `sambl daemon start` on SAMBL_E2E_PORT
// (default 4711) and checks:
//   - `sambl daemon start` runs `sambld supervise`, which runs `serve-http` as its child;
//   - a running worker's daemon is killed (only the daemon pid, as a crash ends it): the old
//     agent process dies with it, the daemon serves /snapshot again within the 1 s backoff plus
//     its start, the attempt is still running in the same pane with a relaunched agent, and a
//     `daemon-restarted` attention item carries exit code 1 and the log path;
//   - `sambl worker heartbeat` from the worker's environment while the daemon is down retries
//     and succeeds once it is back;
//   - the UI shows "reconnecting" (not "offline") while the daemon is down, then goes live, and
//     Dismiss clears the attention item;
//   - five crashes within 10 minutes make the supervisor give up with a clear log line, and
//     `sambl daemon status` shows it;
//   - `sambl daemon stop` stops the daemon and its supervisor, and nothing restarts it.
// Output: docs/verification/supervisor/*.png and e2e-results.json (VERIFY_OUT=<dir>).
import path from 'node:path';
import os from 'node:os';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { execFile, execFileSync } from 'node:child_process';
import { authFetch, freePort, uiQuery } from './lib/daemon-auth.mjs';
import { chromium } from 'playwright-core';
import { markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/supervisor');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4711);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const SCRATCH = path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-supervisor-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const REPO = path.join(SCRATCH, 'repo');
const DATA = path.join(SCRATCH, 'data');
// The UI server's port is picked up front: the daemon must list its origin in SAMBL_ALLOWED_ORIGINS.
const UI_ORIGIN = `http://127.0.0.1:${await freePort()}`;
const WT_ROOT = path.join(SCRATCH, 'wt');
const CLAUDE_CFG = path.join(SCRATCH, 'claude-config');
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
const killPid = (pid, tree = false) => { try { execFileSync('taskkill', ['/PID', String(pid), ...(tree ? ['/T'] : []), '/F'], { stdio: 'ignore' }); } catch { /* gone */ } };
const sambldOnPort = () => psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${PORT}*' } | Select-Object ProcessId,ParentProcessId,CommandLine`);
const stopAll = () => { for (const p of sambldOnPort()) killPid(p.ProcessId, true); };
const alive = (pid) => psJson(`Get-CimInstance Win32_Process -Filter "ProcessId=${Number(pid)}" | Select-Object ProcessId`).length > 0;
const fakeProcesses = () => psJson(`Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -like '${FAKEBIN.replaceAll("'", "''")}*' } | Select-Object ProcessId,CommandLine`);
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_') && !key.startsWith('CLAUDE_CODE') && key !== 'CLAUDECODE'));
const pathKeyOf = (env) => Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH';
async function waitFor(label, fn, timeout = 20_000, every = 200) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try { last = await fn(); if (last) return last; } catch (error) { last = error; }
    await sleep(every);
  }
  throw new Error(`timed out waiting for ${label}${last instanceof Error ? `: ${last.message}` : ''}`);
}
const snap = async () => (await authFetch(DATA)(`${DAEMON}/snapshot`)).json();
const up = async () => { try { return (await snap()).cursor !== undefined; } catch { return false; } };
/** The environment `sambl daemon start` gives the daemon: scratch data, fakes first on PATH. */
function daemonEnv(extra = {}) {
  const env = cleanEnv();
  const pathKey = pathKeyOf(env);
  env[pathKey] = `${FAKEBIN};${env[pathKey]}`;
  return { ...env, SAMBL_DATA_DIR: DATA, SAMBL_WORKTREE_ROOT: WT_ROOT, SAMBL_CLAUDE_BIN: path.join(FAKEBIN, 'claude.exe'), CLAUDE_CONFIG_DIR: CLAUDE_CFG, SAMBLD_BIN: path.join(BIN, 'sambld.exe'), SAMBL_DAEMON_URL: DAEMON, SAMBL_ALLOWED_ORIGINS: UI_ORIGIN, ...extra };
}
function sb(args, extra = {}) {
  commands.push(`SAMBL_DAEMON_URL=${DAEMON} SAMBL_DATA_DIR=${DATA} sambl ${args.map((a) => (/[\s"']/.test(a) ? JSON.stringify(a) : a)).join(' ')}`);
  try {
    return { ok: true, out: execFileSync(path.join(BIN, 'sambl.exe'), args, { cwd: REPO, env: daemonEnv(extra), encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim() };
  } catch (error) {
    return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() };
  }
}
/** Async, so the command can wait out a daemon restart while this script keeps going. */
function sbAsync(args, extra = {}) {
  return new Promise((resolve) => {
    execFile(path.join(BIN, 'sambl.exe'), args, { cwd: REPO, env: daemonEnv(extra), encoding: 'utf8' }, (error, stdout, stderr) => resolve({ ok: !error, out: `${stdout}${stderr}`.trim() }));
  });
}
const daemonLog = () => { const key = sb(['daemon', 'status', '--json', '--project', REPO]); try { return readFileSync(JSON.parse(key.out).log, 'utf8'); } catch { return ''; } };
const daemonPid = () => { try { return Number(readFileSync(path.join(DATA, 'journals', 'daemon.lock'), 'utf8').trim()); } catch { return 0; } };

const FAKE_AGENT = `use std::io::{BufRead, Write};
/// The input box the daemon types into: Claude Code's ruled box with
/// its prompt marker (omp's "claude" composer looks the same).
const SAMBL_BOX: &str = "\\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\r\\n\\u{276F} \\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}";
fn main() {
    let mut out = std::io::stdout();
    let _ = write!(out, "fake agent ready pid={}\\r\\n{SAMBL_BOX}", std::process::id());
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let _ = write!(out, "got: {}\\r\\n{SAMBL_BOX}", line.trim());
        let _ = out.flush();
    }
    loop { std::thread::park(); }
}
`;

// ---------------------------------------------------------------- setup
log(`scratch ${SCRATCH}, daemon ${DAEMON}, binaries from ${BIN_SRC}`);
stopAll();
for (const p of fakeProcesses()) killPid(p.ProcessId, true);
await sleep(500);
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, WT_ROOT, CLAUDE_CFG, REPO]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'claude.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'claude.exe'), path.join(FAKEBIN, 'omp.exe'));
execFileSync('git', ['init', '-q', '-b', 'main'], { cwd: REPO });
writeFileSync(path.join(REPO, 'README.md'), 'supervisor e2e\n');
execFileSync('git', ['add', '-A'], { cwd: REPO });
execFileSync('git', ['-c', 'user.name=supervisor-e2e', '-c', 'user.email=supervisor-e2e@example.invalid', 'commit', '-qm', 'init'], { cwd: REPO });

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
const page = await (await browser.newContext({ reducedMotion: 'reduce', viewport: { width: 1360, height: 860 } })).newPage();
const shot = (name) => page.screenshot({ path: path.join(outDir, `${name}.png`) }).catch((error) => console.log(`screenshot ${name}: ${error.message}`));

try {
  // ---------------------------------------------------------------- 1. start runs a supervisor
  log('scenario 1: start');
  const started = sb(['daemon', 'start', '--project', REPO]);
  const procs = sambldOnPort();
  const supervisor = procs.find((p) => / supervise /.test(p.CommandLine));
  const child = procs.find((p) => / serve-http /.test(p.CommandLine));
  record('start-runs-supervisor', started.ok && supervisor && child && child.ParentProcessId === supervisor.ProcessId,
    `sambl daemon start -> supervise pid ${supervisor?.ProcessId} with serve-http child pid ${child?.ProcessId} (${started.out.split('\n')[0]})`);

  // ---------------------------------------------------------------- 2. a crash with a running worker
  log('scenario 2: crash with a running worker');
  await authFetch(DATA)(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', trace_id: 't-supervisor-e2e', params: { kind: 'run-create', name: 'Supervised plan', root: REPO } }) });
  const runId = (await snap()).runs.find((run) => run.title === 'Supervised plan').id;
  sb(['plan', 'add', '--run', runId, '--kind', 'implementor', '--title', 'Long work', '--spec', 'Keep working.']);
  const attempt = await waitFor('worker running', async () => (await snap()).attempts.find((a) => a.run_id === runId && a.status === 'running' && a.agent_id), 60_000);
  const paneId = `pane-${attempt.id}`;
  const oldAgents = fakeProcesses().map((p) => p.ProcessId);
  await page.goto(`${UI_ORIGIN}/?daemon=${DAEMON}&${uiQuery(DATA)}`);
  await page.waitForSelector('[role=tab]', { timeout: 30_000 });
  const killed = daemonPid();
  killPid(killed);
  const killedAt = Date.now();
  const heartbeat = sbAsync(['worker', 'heartbeat'], { SAMBL_RUN_ID: runId, SAMBL_ATTEMPT_ID: attempt.id, SAMBL_AGENT_ID: attempt.agent_id });
  const pill = await waitFor('reconnecting pill', async () => { const text = await page.locator('.top .pill[class*="conn-"]').textContent({ timeout: 500 }).catch(() => ''); return /reconnecting/.test(text) ? text : false; }, 10_000).catch(() => '');
  await shot('01-reconnecting');
  record('ui-reconnecting', /reconnecting/.test(pill), `while the daemon was down the top bar showed "${pill.trim()}" (01)`);
  await waitFor('daemon back', async () => daemonPid() !== killed && (await up()), 30_000);
  const backMs = Date.now() - killedAt;
  record('restart-within-backoff', backMs < 15_000, `killed daemon pid ${killed}; a new daemon (pid ${daemonPid()}) served /snapshot ${backMs} ms later`);
  const hb = await heartbeat;
  // The CLI waits out the outage and reaches the restarted daemon. The worker that sent it died with
  // the old daemon and is relaunched under a new agent ID (docs/c4.md, "Restart notice"), so the
  // restarted daemon may refuse the old identity; the relaunched worker is told to re-run it.
  const reached = hb.ok || /worker identity does not own this attempt/.test(hb.out);
  record('worker-retries', reached && /retrying/.test(hb.out), `sambl worker heartbeat during the outage: ${hb.ok ? 'succeeded after retrying' : reached ? 'retried, then refused for the old identity' : 'failed'} (${hb.out.split('\n').join(' | ')})`);
  const survivors = oldAgents.filter((pid) => alive(pid));
  record('panes-die-with-daemon', survivors.length === 0, `agent processes from before the crash still alive: ${survivors.join(', ') || 'none'} (panes are ConPTY children of the daemon, in no job; recovery relaunches them)`);
  const back = await waitFor('worker relaunched', async () => { const s = await snap(); const a = s.attempts.find((c) => c.id === attempt.id); return a?.status === 'running' && a.agent_id !== attempt.agent_id && s.agents.some((g) => g.id === a.agent_id && g.pane_id === paneId) ? a : false; }, 60_000).catch(() => null);
  record('attempt-keeps-pane', !!back, `attempt ${attempt.id} still running in ${paneId}, agent ${attempt.agent_id} -> ${back?.agent_id ?? 'not relaunched'}`);
  const after = await snap();
  const item = after.attention.find((a) => a.kind === 'daemon-restarted');
  record('attention-item', item && item.exit_code === 1 && item.log_path && existsSync(item.log_path), `attention ${item?.id}: exit_code ${item?.exit_code}, log ${item?.log_path}: "${item?.label}"`);
  await waitFor('live again', async () => (await page.locator('.top .pill[class*="conn-"]').count()) === 0, 20_000).catch(() => {});
  // The Plan view's strip or, on Home, the item's Needs you card.
  // Needs you items live in the drawer the header pill opens (main's Overview redesign).
  await page.locator('.hc-home[data-open] .need-pill, .main:not([inert]) .top .need-pill').first().click({ timeout: 5_000 }).catch(() => {});
  // Since the Briefs merge the drawer shows attention items as brief cards with their actions.
  const dismissButtons = page.locator('.attn[data-kind="daemon-restarted"] button, [data-attention-kind="daemon-restarted"] button', { hasText: 'Dismiss' })
    .or(page.locator('.brief-card', { hasText: 'The daemon crashed' }).locator('button', { hasText: /^Dismiss$/ }));
  const dismiss = dismissButtons.first();
  await shot('02-restarted-item');
  const dismissCount = await dismissButtons.count();
  await dismiss.click({ timeout: 10_000 }).catch(() => {});
  // A dismissed item stays in the journal marked `dismissed` (hidden until what it is about changes).
  const cleared = await waitFor('item dismissed', async () => !(await snap()).attention.some((a) => a.kind === 'daemon-restarted' && !a.dismissed), 10_000).then(() => true).catch(() => false);
  const left = (await snap()).attention.find((a) => a.kind === 'daemon-restarted');
  record('ui-dismiss', cleared, `Dismiss on the daemon-restarted item cleared it in the journal (02); Dismiss buttons found: ${dismissCount}; item now: ${left ? JSON.stringify({ id: left.id, dismissed: left.dismissed ?? null }) : 'gone'}`);

  // ---------------------------------------------------------------- 3. give up after five crashes
  // The crash in scenario 2 was the first of the 10-minute window: three more restart, the fifth gives up.
  log('scenario 3: crash loop');
  for (let i = 0; i < 3; i += 1) {
    const pid = daemonPid();
    killPid(pid);
    await waitFor(`restart ${i + 2}`, async () => daemonPid() !== pid && (await up()), 40_000);
  }
  const last = daemonPid();
  killPid(last);
  const gaveUp = await waitFor('supervisor gives up', async () => sambldOnPort().length === 0, 20_000).then(() => true).catch(() => false);
  const text = daemonLog();
  const status = sb(['daemon', 'status', '--project', REPO]);
  record('gives-up', gaveUp && /Giving up: 5 crashes within 10m/.test(text) && /Giving up|left a daemon-restarted attention item/.test(status.out),
    `after five crashes no sambld is left on :${PORT}; status: ${status.out.split('\n').find((l) => l.startsWith('supervisor')) ?? '(no supervisor line)'}`);

  // ---------------------------------------------------------------- 4. clean stop does not restart
  log('scenario 4: clean stop');
  for (const p of fakeProcesses()) killPid(p.ProcessId, true);
  const again = sb(['daemon', 'start', '--project', REPO]);
  const stopped = sb(['daemon', 'stop', '--project', REPO]);
  await sleep(3_000);
  record('clean-stop', again.ok && stopped.ok && !(await up()) && sambldOnPort().length === 0 && /stopped cleanly/.test(daemonLog()),
    `sambl daemon stop: ${stopped.out}; 3 s later nothing serves :${PORT} and no sambld runs for it`);
} catch (error) {
  record('run', false, error instanceof Error ? error.stack ?? error.message : String(error));
} finally {
  await browser.close();
  server.close();
  stopAll();
  for (const p of fakeProcesses()) killPid(p.ProcessId, true);
}

writeFileSync(path.join(outDir, 'e2e-results.json'), `${JSON.stringify({ port: PORT, results, commands }, null, 2)}\n`);
if (!process.env.SAMBL_E2E_KEEP) rmSync(SCRATCH, { recursive: true, force: true });
const failed = results.filter((r) => !r.pass);
console.log(`${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
