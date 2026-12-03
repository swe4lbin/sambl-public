// End-to-end check of the terminal-first Coordinator page (ADR-008 amendment of 2026-11-15, plan run-297866)
// against an isolated daemon (never :4499) with rustc-built fake agents. Serves dist/; run after `pnpm build`
// and `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-coordinator-terminal-e2e.mjs
// It copies the binaries into %TEMP%/sambl-coord-term-e2e, makes a scratch repo and starts its own daemon
// on SAMBL_E2E_PORT (default 4783) with its own data dir and worktree root, its token (lib/daemon-auth.mjs)
// and SAMBL_ALLOWED_ORIGINS set to the UI server's origin. The fake `claude`/`omp` draws Claude Code's
// input box, echoes each typed line ("got: <line>") and exits on "exit". About 2-3 minutes. Checks:
//   - the Coordinator pane is up after the daemon starts (kept awake: RoleWoke reason started);
//   - opening its role page from the sidebar shows its live terminal as the main area, the details
//     drawer closed, the terminal focused;
//   - a line typed on the page reaches the fake agent (its echo on the screen and in session-tail);
//   - after the fake agent exits, the page shows Starting the Coordinator… and then the terminal again
//     (restarted-after-exit, a new agent);
//   - on a 390 px phone the Chat tab offers the Coordinator first; a message sent there goes to
//     role:coordinator in the role's run and is typed into its live pane (no new conversation), and a
//     reply it sends --to user shows in the same feed (plan run-311959 part 1).
// Output: docs/verification/coordinator-terminal/*.png and results.json (VERIFY_OUT=<dir> writes elsewhere).
import { chromium } from 'playwright-core';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, openSync, rmSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch, freePort, uiQuery } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';
import { closeOverview } from './lib/ui-e2e.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/coordinator-terminal');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4783);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const SCRATCH = path.join(process.env.TEMP ?? process.env.TMP, 'sambl-coord-term-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const REPO = path.join(SCRATCH, 'repo');
const DATA = path.join(SCRATCH, 'data');
const CLAUDE_CFG = path.join(SCRATCH, 'claude-config');
const COORDINATOR = 'role:coordinator';
// The UI server's port is picked up front: the daemon must list its origin in SAMBL_ALLOWED_ORIGINS.
const UI_ORIGIN = `http://127.0.0.1:${await freePort()}`;
mkdirSync(outDir, { recursive: true });

const results = [];
const record = (id, pass, detail) => { results.push({ id, pass: !!pass, detail }); console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (line) => console.log(`[${new Date().toISOString().slice(11, 19)}] ${line}`);

// ---------------------------------------------------------------- processes
const psJson = (script) => {
  const out = execFileSync('powershell', ['-NoProfile', '-Command', `${script} | ConvertTo-Json -Compress`], { encoding: 'utf8' }).trim();
  if (!out) return [];
  const value = JSON.parse(out);
  return Array.isArray(value) ? value : [value];
};
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* gone */ } };
const daemonPids = () => psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${PORT}*' } | Select-Object ProcessId`).map((p) => p.ProcessId);
const fakeAgents = () => psJson(`Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -like '${FAKEBIN.replaceAll("'", "''")}*' } | Select-Object ProcessId`).map((p) => p.ProcessId);
const stopAll = () => { for (const pid of [...daemonPids(), ...fakeAgents()]) killTree(pid); };
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_') && !key.startsWith('CLAUDE_CODE') && key !== 'CLAUDECODE' && key !== 'CLAUDE_CONFIG_DIR'));
const git = (cwd, ...args) => execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
async function waitFor(label, fn, timeout = 20_000, every = 500) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try { last = await fn(); if (last) return last; } catch (error) { last = error; }
    await sleep(every);
  }
  throw new Error(`timed out waiting for ${label}${last instanceof Error ? `: ${last.message}` : ''}`);
}
const snap = async () => (await authFetch(DATA)(`${DAEMON}/snapshot`)).json();
async function rpc(params) {
  const res = await authFetch(DATA)(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json();
  return body.error ? { ok: false, out: JSON.stringify(body.error) } : { ok: true, result: body.result, out: JSON.stringify(body.result) };
}
const clean = (text) => text.replace(/\x1b\[(\d*)C/g, (_, n) => ' '.repeat(Number(n || 1))).replace(/\x1b\[[0-9;?]*[ -\/]*[@-~]/g, '').replace(/\x1b\][^\x07]*\x07/g, '');
const screenOf = async (agentId) => {
  const res = await rpc({ kind: 'session-tail', agent_id: agentId, max_bytes: 65_536 });
  return res.ok ? clean(String(res.result?.tail ?? '')) : '';
};
const coordinatorOf = (s) => s.roles?.find((role) => role.id === COORDINATOR);
const coordinatorPane = (s) => { const role = coordinatorOf(s); return role?.run_id ? `pane-${role.run_id}` : null; };
const coordinatorAgent = (s) => { const pane = coordinatorPane(s); return pane ? s.agents.find((agent) => agent.pane_id === pane) : undefined; };

/** Stand-in for `claude`/`omp`: Claude Code's ruled input box, echoes typed lines, exits on "exit". */
const FAKE_AGENT = `use std::io::{BufRead, Write};
const SAMBL_BOX: &str = "\\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\r\\n\\u{276F} \\r\\n\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}\\u{2500}";
fn main() {
    let mut out = std::io::stdout();
    let role = std::env::var("SAMBL_ROLE_ID").unwrap_or_default();
    let _ = write!(out, "fake agent ready (role {role}); it echoes each line it got\\r\\n{SAMBL_BOX}");
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim().to_string();
        if line.is_empty() { continue; }
        if line == "exit" { let _ = write!(out, "bye\\r\\n"); let _ = out.flush(); std::process::exit(0); }
        let _ = write!(out, "got: {}\\r\\n{SAMBL_BOX}", line);
        let _ = out.flush();
    }
    loop { std::thread::park(); }
}
`;

// ---------------------------------------------------------------- setup
log(`scratch ${SCRATCH}, daemon ${DAEMON}, UI ${UI_ORIGIN}, binaries from ${BIN_SRC}`);
if (!existsSync(path.join(root, 'dist', 'index.html'))) throw new Error('no dist/: run pnpm build first');
stopAll();
await sleep(500);
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, REPO, CLAUDE_CFG]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'claude.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'claude.exe'), path.join(FAKEBIN, 'omp.exe'));
git(REPO, 'init', '-q', '-b', 'main');
git(REPO, '-c', 'user.name=coord-e2e', '-c', 'user.email=coord-e2e@example.invalid', 'commit', '-q', '--allow-empty', '-m', 'init');
{
  const env = cleanEnv();
  const pathKey = Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH';
  env[pathKey] = `${FAKEBIN};${env[pathKey]}`;
  env.SAMBL_DATA_DIR = DATA;
  // Never the live worktree root or data folder (lib/e2e-isolation.mjs).
  env.SAMBL_WORKTREE_ROOT = path.join(SCRATCH, 'worktrees');
  assertIsolatedDaemonEnv(env);
  env.SAMBL_ALLOWED_ORIGINS = UI_ORIGIN;
  env.SAMBL_CLAUDE_BIN = path.join(FAKEBIN, 'claude.exe');
  env.CLAUDE_CONFIG_DIR = CLAUDE_CFG;
  const out = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { cwd: REPO, env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
}
await waitFor('daemon', async () => (await snap()).cursor !== undefined, 30_000);

// ---------------------------------------------------------------- UI server and browser
const MIME = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml', '.webmanifest': 'application/manifest+json', '.png': 'image/png' };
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
const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
const errors = [];
page.on('pageerror', (error) => errors.push(`pageerror: ${error.message}`));
page.on('crash', () => errors.push('renderer crashed'));
const shot = (name) => page.screenshot({ path: path.join(outDir, `${name}.png`) });
const termText = () => page.evaluate(() => document.querySelector('.rl-stage .rl-term .xterm-rows')?.textContent ?? '');
const layoutOf = () => page.getAttribute('.rl-page', 'data-layout').catch(() => null);

try {
  // ------------------------------------------------------------ 1. the Coordinator is up once the daemon serves
  const created = await rpc({ kind: 'run-create', name: 'Coordinator terminal plan', root: REPO });
  if (!created.ok) throw new Error(`run-create: ${created.out}`);
  const up = await waitFor('Coordinator started', async () => {
    const s = await snap();
    const agent = coordinatorAgent(s);
    const role = coordinatorOf(s);
    return agent && role?.last_wake?.reason === 'started' ? { agent, role } : null;
  }, 60_000);
  const startedAt = Date.now();
  record('coordinator-up', !!up && (up.role.keep_awake ?? true) !== false,
    `${COORDINATOR} live as ${up.agent.id} in ${up.agent.pane_id} (last wake ${up.role.last_wake.reason}, keep_awake ${up.role.keep_awake})`);

  // ------------------------------------------------------------ 2. its role page shows its terminal
  await page.goto(`${UI_ORIGIN}/?daemon=${DAEMON}&${uiQuery(DATA)}`);
  await page.waitForSelector('.hc-home, .side', { timeout: 30_000 });
  await closeOverview(page);
  const item = page.locator(`.side .role-item[data-role="${COORDINATOR}"]`).first();
  await item.waitFor({ timeout: 20_000 });
  await item.click();
  await page.waitForSelector('.rl-page[data-layout="live"] .rl-stage .rl-term .xterm', { timeout: 30_000 });
  await page.waitForFunction(() => document.querySelector('.rl-stage .rl-term .xterm-rows')?.textContent?.includes('fake agent ready'), null, { timeout: 30_000 });
  await page.waitForTimeout(600);
  const view = await page.evaluate(() => {
    const box = (selector) => { const r = document.querySelector(selector)?.getBoundingClientRect(); return r ? { w: Math.round(r.width), h: Math.round(r.height) } : null; };
    return {
      main: box('.main'), term: box('.rl-stage .rl-term'),
      drawer: !!document.querySelector('.rl-drawer'),
      focused: !!document.activeElement?.closest('.rl-stage .rl-term .xterm'),
      state: document.querySelector('.rl-head .rl-state')?.textContent ?? '',
    };
  });
  await shot('01-coordinator-terminal');
  record('role-page-shows-terminal', view.term && view.main && view.term.w >= view.main.w * 0.9 && view.term.h >= view.main.h * 0.75 && !view.drawer && view.state.includes('Awake'),
    `terminal ${JSON.stringify(view.term)} of main ${JSON.stringify(view.main)}, drawer ${view.drawer ? 'open' : 'closed'}, state "${view.state}"`);
  record('terminal-focused-on-open', view.focused, `keyboard focus in the role terminal: ${view.focused}`);

  // ------------------------------------------------------------ 3. typing reaches the fake agent
  const line = `hello-from-the-role-page-${Date.now() % 100_000}`;
  if (!view.focused) await page.click('.rl-stage .rl-term .xterm-screen');
  await page.keyboard.type(line, { delay: 10 });
  await page.keyboard.press('Enter');
  await page.waitForFunction((text) => document.querySelector('.rl-stage .rl-term .xterm-rows')?.textContent?.includes(`got: ${text}`), line, { timeout: 20_000 }).catch(() => {});
  const onPage = (await termText()).includes(`got: ${line}`);
  const onScreen = (await screenOf(up.agent.id)).includes(`got: ${line}`);
  await shot('02-typed-line-echoed');
  record('typing-reaches-agent', onPage && onScreen, `typed "${line}": echo on the page ${onPage}, in session-tail of ${up.agent.id} ${onScreen}`);

  // ------------------------------------------------------------ 4. the agent exits: Starting, then the terminal again
  // An exit within a minute of the start counts as a failed start (60 s backoff instead of 10 s).
  const wait = 61_000 - (Date.now() - startedAt);
  if (wait > 0) { log(`waiting ${Math.round(wait / 1000)} s so the exit is no failed start`); await sleep(wait); }
  await page.click('.rl-stage .rl-term .xterm-screen');
  await page.keyboard.type('exit', { delay: 10 });
  await page.keyboard.press('Enter');
  const starting = await waitFor('Starting on the page', async () => ((await layoutOf()) === 'starting' ? true : null), 30_000, 200).catch(() => false);
  const placeholder = starting ? await page.textContent('.rl-idle').catch(() => '') : '';
  await shot('03-starting');
  record('starting-after-exit', starting && placeholder.includes('Starting the Coordinator'), `after "exit" the page shows ${starting ? `"${placeholder.trim().split('\n')[0]}"` : `layout ${await layoutOf()}`}`);
  const restarted = await waitFor('Coordinator restarted', async () => {
    const s = await snap();
    const agent = coordinatorAgent(s);
    const role = coordinatorOf(s);
    return agent && agent.id !== up.agent.id && role?.last_wake?.reason === 'restarted-after-exit' ? { agent, role } : null;
  }, 150_000, 1_000).catch(() => null);
  const liveAgain = restarted
    ? await page.waitForSelector('.rl-page[data-layout="live"] .rl-stage .rl-term .xterm', { timeout: 30_000 }).then(() => true, () => false)
    : false;
  if (liveAgain) await page.waitForFunction(() => (document.querySelector('.rl-stage .rl-term .xterm-rows')?.textContent?.match(/fake agent ready/g)?.length ?? 0) >= 1, null, { timeout: 20_000 }).catch(() => {});
  await page.waitForTimeout(800);
  await shot('04-terminal-again');
  record('terminal-again-after-restart', !!restarted && liveAgain,
    restarted ? `restarted as ${restarted.agent.id} (${restarted.role.last_wake.reason}); the page shows its terminal again: ${liveAgain}` : 'not restarted within 150 s');

  // ------------------------------------------------------------ 5. phone Chat: the Coordinator first, typed into its live pane, its reply in the feed
  const live = restarted ?? up;
  const roleRun = live.role.run_id;
  const phone = await browser.newPage({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
  phone.on('pageerror', (error) => errors.push(`phone pageerror: ${error.message}`));
  await phone.goto(`${UI_ORIGIN}/?daemon=${DAEMON}&${uiQuery(DATA)}`);
  await phone.waitForSelector('.ph-tabs', { timeout: 30_000 });
  await phone.click('.ph-tabs [role="tab"]:has-text("Chat")');
  await phone.waitForSelector('select[aria-label="Conversation"]', { timeout: 20_000 });
  const first = await phone.evaluate(() => {
    const select = document.querySelector('select[aria-label="Conversation"]');
    const option = select?.options[0];
    return { value: select?.value, kind: option?.dataset.kind, label: option?.textContent ?? '' };
  });
  record('phone-chat-coordinator-first', first.kind === 'role' && first.value === roleRun && first.label.startsWith('Coordinator'),
    `first conversation "${first.label}" (${first.kind}), selected ${first.value}, role run ${roleRun}`);
  const ask = `phone-chat-to-the-coordinator-${Date.now() % 100_000}`;
  await phone.fill('.ph-compose textarea', ask);
  await phone.click('.ph-compose button[type="submit"]');
  const sent = await waitFor('the phone message', async () => (await snap()).messages.find((m) => m.body === ask), 20_000).catch(() => null);
  const typed = await waitFor('the message typed into the live pane', async () => {
    const s = await snap();
    const message = s.messages.find((m) => m.id === sent?.id);
    return message?.delivered_at && (await screenOf(live.agent.id)).includes(ask) ? message : null;
  }, 60_000, 1_000).catch(() => null);
  const same = coordinatorAgent(await snap())?.id === live.agent.id;
  record('phone-chat-reaches-live-pane', !!sent && sent.run_id === roleRun && sent.from === 'user' && sent.to === COORDINATOR && !!typed && same,
    sent ? `${sent.id} (${sent.run_id}, ${sent.from} -> ${sent.to}) delivered ${typed?.delivered_at ?? 'never'}, on ${live.agent.id}'s screen ${!!typed}, same conversation ${same}` : 'not sent');
  // Its reply, as `sambl message send --to user` from its pane would send it.
  const answer = `Noted from the pane ${Date.now() % 100_000}`;
  const replied = await rpc({ kind: 'message-send', run_id: roleRun, from: live.agent.id, to: 'user', message_type: 'message', subject: 'Noted', body: answer });
  const shown = await phone.waitForFunction((text) => [...document.querySelectorAll('.ph-feed .ph-msg.agent')].some((el) => el.textContent?.includes(text)), answer, { timeout: 20_000 }).then(() => true, () => false);
  const by = shown ? await phone.evaluate((text) => [...document.querySelectorAll('.ph-feed .ph-msg.agent')].find((el) => el.textContent?.includes(text))?.querySelector('small')?.textContent ?? '', answer) : '';
  await phone.screenshot({ path: path.join(outDir, '05-phone-chat.png') });
  record('phone-chat-reply-in-feed', replied.ok && shown && by.startsWith('Coordinator'), `reply ${replied.ok ? 'sent' : replied.out}; in the phone feed ${shown} (by "${by}")`);
  await phone.close();
} catch (error) {
  record('script', false, `threw: ${error.stack ?? error.message}`);
  await shot('zz-failure').catch(() => {});
} finally {
  record('no-page-errors', errors.length === 0, errors.join(' | ') || 'none');
  writeFileSync(path.join(outDir, 'results.json'), `${JSON.stringify({ at: new Date().toISOString(), daemon: DAEMON, results }, null, 2)}\n`);
  await browser.close();
  server.close();
  if (!process.env.SAMBL_E2E_KEEP) stopAll();
}
const failed = results.filter((r) => !r.pass);
console.log(`\n${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
