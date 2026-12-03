// Live check of the sessions findings F1, F2, F4 and the trust hint (docs/verification/sessions)
// against the real Claude Code on an isolated daemon (never :4499). Run after `pnpm build` and
// `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-session-fixes-e2e.mjs
// It copies the binaries into %TEMP%/sambl-session-fixes-e2e and starts its own daemon on
// SAMBL_E2E_PORT (default 4696) with the user's own Claude login, then:
//   - turns auto-accept of Claude's folder trust off, opens a Claude worktree session; while
//     Claude asks whether to trust the new folder, the session view shows the hint (the harness
//     answers it; with auto-accept off the daemon does not);
//   - F1: `sambl session send` and `sambl message send` to the Claude pane are submitted and
//     answered with no extra Enter; when Claude shows a dialog of its own ("Teach auto mode about
//     your environment?"), or the /model picker the harness opens, a message waits (claude-dialog
//     item) until the harness presses Esc, then reaches Claude once;
//   - F4: the session's agent pane is badged Session;
//   - F2: after Claude commits in the session worktree, Land enables within seconds;
//   - a plain terminal session still runs a line sent with `sambl session send`.
// Output: docs/verification/sessions/fixes-*.png, fixes-*.txt and fixes-results.json.
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import os from 'node:os';
import { copyFileSync, existsSync, mkdirSync, openSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch, freePort, uiQuery } from './lib/daemon-auth.mjs';
import { chromium } from 'playwright-core';
import { markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/sessions');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4696);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const SCRATCH = path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-session-fixes-e2e');
const BIN = path.join(SCRATCH, 'bin');
// A fresh repo path each run: Claude remembers trust per repository (worktrees included), so only a new one asks.
const REPO = path.join(SCRATCH, `repo-${Date.now().toString(36)}`);
const WT_ROOT = path.join(SCRATCH, 'wt');
const DATA = path.join(SCRATCH, 'data');
// The UI server's port is picked up front: the daemon must list its origin in SAMBL_ALLOWED_ORIGINS.
const UI_ORIGIN = `http://127.0.0.1:${await freePort()}`;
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
const stopDaemon = () => { for (const p of psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${PORT}*' } | Select-Object ProcessId`)) killTree(p.ProcessId); };
const claudeWith = (sid) => psJson(`Get-CimInstance Win32_Process -Filter "Name='claude.exe'" | Where-Object { $_.CommandLine -like '*${sid}*' } | Select-Object ProcessId`);
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_') && !key.startsWith('CLAUDE_CODE') && key !== 'CLAUDECODE'));
async function waitFor(label, fn, timeout = 20_000, every = 250) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try { last = await fn(); if (last) return last; } catch (error) { last = error; }
    await sleep(every);
  }
  throw new Error(`timed out waiting for ${label}${last instanceof Error ? `: ${last.message}` : ''}`);
}
async function rpc(params) {
  const res = await authFetch(DATA)(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json();
  if (body.error) throw new Error(JSON.stringify(body.error));
  return body.result;
}
const snap = async () => (await authFetch(DATA)(`${DAEMON}/snapshot`)).json();
const rawSend = (agentId, text) => rpc({ kind: 'session-send', agent_id: agentId, text, raw: true, trace_id: 'e2e' });
const tailOf = async (agentId, bytes = 32_768) => String((await rpc({ kind: 'session-tail', agent_id: agentId, max_bytes: bytes })).tail ?? '');
// Claude Code draws spaces as cursor-forward (ESC[nC); keep them as spaces.
const clean = (text) => text.replace(/\x1b\[(\d*)C/g, (_, n) => ' '.repeat(Number(n || 1))).replace(/\x1b\[[0-9;?]*[ -\/]*[@-~]/g, '').replace(/\x1b\][^\x07]*\x07/g, '');
const screenOf = async (agentId) => clean(await tailOf(agentId)).replace(/[^\S\n]+\n/g, '\n').replace(/\n{3,}/g, '\n\n');
function sb(args) {
  commands.push(`SAMBL_DAEMON_URL=${DAEMON} sambl ${args.map((a) => (/[\s"']/.test(a) ? JSON.stringify(a) : a)).join(' ')}`);
  try {
    return { ok: true, out: execFileSync(path.join(BIN, 'sambl.exe'), args, { env: { ...cleanEnv(), SAMBL_DAEMON_URL: DAEMON, SAMBL_DATA_DIR: DATA }, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim() };
  } catch (error) {
    return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() };
  }
}
const jsonOf = (out) => JSON.parse(out.slice(out.indexOf('{')));
const git = (cwd, ...args) => execFileSync('git', ['--no-optional-locks', ...args], { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
const agentOf = async (runId) => (await snap()).agents.find((agent) => agent.run_id === runId);

// ---------------------------------------------------------------- setup
log(`scratch ${SCRATCH}, daemon ${DAEMON}, binaries from ${BIN_SRC}`);
stopDaemon();
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, REPO, WT_ROOT]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
execFileSync('git', ['init', '-q', '-b', 'main'], { cwd: REPO });
writeFileSync(path.join(REPO, 'README.md'), 'session fixes e2e\n');
execFileSync('git', ['add', '-A'], { cwd: REPO });
execFileSync('git', ['-c', 'user.name=fixes-e2e', '-c', 'user.email=fixes-e2e@example.invalid', 'commit', '-qm', 'init'], { cwd: REPO });
const env = { ...cleanEnv(), SAMBL_DATA_DIR: DATA, SAMBL_WORKTREE_ROOT: WT_ROOT, SAMBL_ALLOWED_ORIGINS: UI_ORIGIN };
const daemonLog = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { cwd: REPO, env, detached: true, stdio: ['ignore', daemonLog, daemonLog], windowsHide: true }).unref();
commands.push(`SAMBL_DATA_DIR=${env.SAMBL_DATA_DIR} SAMBL_WORKTREE_ROOT=${WT_ROOT} (cwd ${REPO}) sambld serve-http --project ${REPO} --port ${PORT}`);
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
const context = await browser.newContext({ reducedMotion: 'reduce', viewport: { width: 1360, height: 880 } });
const page = await context.newPage();
const errors = [];
page.on('pageerror', (error) => errors.push(error.message));
const shot = (name) => page.screenshot({ path: path.join(outDir, `${name}.png`) });
async function openSession(runId) {
  await page.goto(`${UI_ORIGIN}/?daemon=${DAEMON}&${uiQuery(DATA)}`);
  await page.locator(`.side [data-session="${runId}"] button`).first().click({ timeout: 20_000 });
  await page.waitForSelector('.xterm-rows', { timeout: 20_000 });
}

let sid = null;
let rid = null;
try {
  // ---------------------------------------------------------------- Claude session + trust hint
  // The hint is what a session shows with auto-accept off (docs/c4.md, "Claude Code folder trust");
  // with it on, the daemon answers the prompt itself (verify-claude-trust-e2e.mjs checks that).
  await rpc({ kind: 'settings-set', settings: { ...(await snap()).settings, auto_accept_claude_trust: false } });
  const created = sb(['session', 'new', '--root', REPO, '--agent', 'claude', '--title', 'Fixes check', '--json']);
  if (!created.ok) throw new Error(`session new: ${created.out}`);
  rid = jsonOf(created.out).id;
  const agent = await waitFor('claude agent', () => agentOf(rid), 30_000);
  sid = (await snap()).panes.find((pane) => pane.id === agent.pane_id)?.restart?.profile?.native_session?.value ?? null;
  const cwd = (await snap()).runs.find((run) => run.id === rid).session.cwd;
  const branch = `sambl/${rid}`;
  log(`session ${rid} agent ${agent.id} in ${cwd}`);
  await openSession(rid);
  const first = await waitFor('claude started', async () => { const t = await screenOf(agent.id); return /trust this folder|for shortcuts|shift\+tab/i.test(t) ? t : false; }, 90_000, 1000);
  if (/trust this folder/i.test(first)) {
    const hint = await page.locator('.session-trust').first().textContent({ timeout: 10_000 }).catch(() => null);
    await shot('fixes-01-trust-hint');
    writeFileSync(path.join(outDir, 'fixes-trust-prompt.txt'), first);
    record('trust-hint', /No, exit/.test(hint ?? ''), `Claude asked to trust the new session worktree; with auto-accept off the session view showed: ${JSON.stringify(hint)} (fixes-01). The daemon sent nothing; the harness answers Down+Enter.`);
    await rawSend(agent.id, '\x1b[B');
    await sleep(500);
    await rawSend(agent.id, '\r');
    await waitFor('claude prompt', async () => /for shortcuts|shift\+tab/i.test((await screenOf(agent.id)).split(/trust this folder/i).pop()), 60_000, 1000);
    const gone = await page.locator('.session-trust').count().then((n) => n === 0).catch(() => false);
    record('trust-hint-clears', await waitFor('hint gone', async () => (await page.locator('.session-trust').count()) === 0, 15_000, 500).catch(() => gone), 'the hint left once Claude was trusted and showed its prompt');
  } else {
    record('trust-hint', true, 'no trust prompt: Claude already trusted this path (it remembers per folder), so there was nothing to hint');
  }
  await sleep(2000);

  // ---------------------------------------------------------------- F4 badge
  const role = await page.locator('.tile .pane-role').first().textContent({ timeout: 10_000 }).catch(() => null);
  record('f4-session-badge', role === 'Session', `session agent pane badge: ${JSON.stringify(role)}`);

  // ---------------------------------------------------------------- F1: session send
  const before1 = (await screenOf(agent.id)).split('ANANAB').length;
  const sent1 = sb(['session', 'send', '--agent', agent.id, '--text', 'Reply with the word banana spelled backwards in capital letters and nothing else. Do not use any tools.']);
  const t1 = Date.now();
  const answered1 = await waitFor('answer to session send', async () => (await screenOf(agent.id)).split('ANANAB').length > before1, 60_000, 500).then(() => Date.now() - t1).catch(() => null);
  await shot('fixes-02-session-send-answered');
  writeFileSync(path.join(outDir, 'fixes-session-send-screen.txt'), await screenOf(agent.id));
  record('f1-session-send', sent1.ok && answered1 !== null, `sambl session send (no --raw, no extra Enter) -> ${sent1.ok ? 'sent' : sent1.out}; Claude answered ANANAB ${answered1 === null ? 'never (60 s)' : `after ${(answered1 / 1000).toFixed(1)} s`} (fixes-02, fixes-session-send-screen.txt)`);

  // ---------------------------------------------------------------- F1: message delivery (submit_prompt)
  // While a Claude Code dialog is up the daemon types nothing into the pane (docs/c4.md, "Claude Code
  // dialogs"): a message waits, a claude-dialog item shows the dialog, and once the user answers it
  // (here the harness presses Esc) the message follows, typed once. Claude Code 2.1.283 may open
  // "Teach auto mode about your environment?" after the first turn; the message goes out regardless.
  const transcriptTurns = (subject) => {
    const projects = path.join(os.homedir(), '.claude', 'projects');
    return (existsSync(projects) ? readdirSync(projects) : []).filter((d) => /sambl-session-fixes-e2e/i.test(d))
      .flatMap((d) => readdirSync(path.join(projects, d)).filter((f) => f.endsWith('.jsonl')).map((f) => path.join(projects, d, f)))
      .flatMap((file) => readFileSync(file, 'utf8').split('\n'))
      .filter((line) => line.includes('"type":"user"') && line.includes(subject)).length;
  };
  const messageOf = async (subject) => (await snap()).messages.find((m) => m.subject === subject && m.to === agent.id);
  const dialogOf = async () => (await snap()).attention.find((item) => item.kind === 'claude-dialog' && item.agent_id === agent.id);
  // With `item` up: the message sent stays queued for 5 s, then Esc closes the dialog and the item.
  async function heldWhileOpen(id, item, subject, shotName) {
    await sleep(5000);
    const message = await messageOf(subject);
    const held = !!message?.queued_for && !message?.delivered_at && !!(await dialogOf()) && transcriptTurns(subject) === 0;
    await shot(shotName);
    writeFileSync(path.join(outDir, `${shotName}.txt`), await screenOf(agent.id));
    record(id, held, `Claude showed a dialog (${JSON.stringify((item.screen_lines ?? []).join(' | '))}); the daemon raised "${item.label}" and kept the message queued, typing nothing for 5 s (${shotName}). The harness pressed Esc as the user.`);
    await rawSend(agent.id, '\x1b');
    const cleared = await waitFor('dialog item cleared', async () => !(await dialogOf()), 20_000, 500).then(() => true).catch(() => false);
    if (!cleared) record(`${id}-cleared`, false, 'the claude-dialog item stayed after Esc');
  }
  async function typedOnce(id, subject) {
    const delivered = await waitFor('delivery journaled', async () => (await messageOf(subject))?.delivered_at, 20_000, 500).catch(() => null);
    await sleep(3000);
    const turns = transcriptTurns(subject);
    record(id, turns === 1 && !!delivered, `after the dialog closed the held message was delivered (${delivered ? 'journaled' : 'not journaled'}) and reached Claude's transcript ${turns} time(s)`);
  }

  await sleep(3000);
  const before2 = (await screenOf(agent.id)).split('EGNARO').length;
  const sent2 = sb(['message', 'send', '--run', rid, '--from', 'e2e-tester', '--to', agent.id, '--subject', 'submit check', '--body', 'Reply with the word orange spelled backwards in capital letters and nothing else. Do not use any tools and do not reply with sambl.']);
  await sleep(1500);
  const natural = await dialogOf();
  if (natural) await heldWhileOpen('dialog-held', natural, 'submit check', 'fixes-03a-dialog-held');
  else console.log('NOTE claude-dialog: no Claude Code dialog was up when the message was sent');
  const t2 = Date.now();
  const answered2 = await waitFor('answer to message', async () => (await screenOf(agent.id)).split('EGNARO').length > before2, 60_000, 500).then(() => Date.now() - t2).catch(() => null);
  await shot('fixes-03-message-answered');
  writeFileSync(path.join(outDir, 'fixes-message-screen.txt'), await screenOf(agent.id));
  if (natural) await typedOnce('dialog-typed-once', 'submit check');
  record('f1-message-send', sent2.ok && answered2 !== null, `sambl message send to the Claude pane -> ${sent2.ok ? 'sent' : sent2.out}; the multi-line notice was submitted and answered EGNARO ${answered2 === null ? 'never (60 s)' : `after ${(answered2 / 1000).toFixed(1)} s`} (fixes-03)`);

  // ---------------------------------------------------------------- a dialog on demand: /model
  // Claude's own dialogs come and go by version, so open one the way a user would (the /model
  // picker) and send a message while it is up.
  await sleep(2000);
  await rawSend(agent.id, '/model');
  await sleep(1500);
  await rawSend(agent.id, '\r');
  const picker = await waitFor('claude-dialog item for /model', dialogOf, 20_000, 500).catch(() => null);
  writeFileSync(path.join(outDir, 'fixes-03b-model-dialog.txt'), await screenOf(agent.id));
  record('dialog-detected', !!picker, picker ? `/model opened a picker; the daemon raised "${picker.label}" with ${picker.screen_lines?.length ?? 0} lines` : 'no claude-dialog item within 20 s of opening /model (fixes-03b-model-dialog.txt)');
  if (picker) {
    const before3 = (await screenOf(agent.id)).split('NOMEL').length;
    const sent3 = sb(['message', 'send', '--run', rid, '--from', 'e2e-tester', '--to', agent.id, '--subject', 'dialog check', '--body', 'Reply with the word lemon spelled backwards in capital letters and nothing else. Do not use any tools and do not reply with sambl.']);
    await heldWhileOpen('dialog-held-model', picker, 'dialog check', 'fixes-03b-dialog-held');
    const answered3 = await waitFor('answer after the dialog', async () => (await screenOf(agent.id)).split('NOMEL').length > before3, 60_000, 500).then(() => true).catch(() => false);
    await shot('fixes-03c-dialog-message-answered');
    await typedOnce('dialog-typed-once-model', 'dialog check');
    record('dialog-message-answered', sent3.ok && answered3, `the message held during /model was answered NOMEL after Esc: ${answered3}`);
  } else {
    // The raw output, to replay through the daemon's screen model (screen.rs) and see why.
    writeFileSync(path.join(outDir, 'fixes-03b-model-dialog.raw'), await tailOf(agent.id, 262_144));
    await rawSend(agent.id, '\x1b');
    await sleep(1500);
  }

  // ---------------------------------------------------------------- F2: Land enables soon after a commit
  const land = page.locator(`button[aria-label="Land Fixes check"]`).first();
  const disabledBefore = await land.getAttribute('aria-disabled');
  const tipBefore = git(cwd, 'rev-parse', branch);
  sb(['session', 'send', '--agent', agent.id, '--text', 'Create a file named hello.txt containing the single word hi, then commit it on the current branch with git (git add hello.txt, then git commit -m "Add hello"). Reply DONE when the commit exists.']);
  let tipAt = null;
  let fallback = false;
  try {
    await waitFor('claude commit', () => git(cwd, 'rev-parse', branch) !== tipBefore, 180_000, 200);
    tipAt = Date.now();
  } catch {
    // Claude may be denied git in this setup: commit for it, then make its pane print.
    fallback = true;
    writeFileSync(path.join(cwd, 'hello.txt'), 'hi\n');
    git(cwd, 'add', 'hello.txt');
    execFileSync('git', ['-c', 'user.name=fixes-e2e', '-c', 'user.email=fixes-e2e@example.invalid', 'commit', '-qm', 'Add hello'], { cwd });
    tipAt = Date.now();
    sb(['session', 'send', '--agent', agent.id, '--text', 'Reply OK.']);
  }
  const enabledAfter = await waitFor('Land enabled', async () => (await land.getAttribute('aria-disabled')) === null, 30_000, 100).then(() => Date.now() - tipAt).catch(() => null);
  await shot('fixes-04-land-enabled-after-commit');
  record('f2-land-enables', disabledBefore === 'true' && enabledAfter !== null && enabledAfter < 10_000,
    `Land was disabled before the commit (${disabledBefore}); ${fallback ? 'the harness committed (Claude did not within 180 s) and prompted Claude' : 'Claude committed in the session worktree'}; Land enabled ${enabledAfter === null ? 'not within 30 s' : `${(enabledAfter / 1000).toFixed(1)} s after the branch tip moved`} (fixes-04)`);

  // ---------------------------------------------------------------- plain shell still works
  const shell = sb(['session', 'new', '--root', REPO, '--mode', 'main', '--title', 'Shell check', '--json']);
  const shellRid = jsonOf(shell.out).id;
  const shellAgent = await waitFor('shell agent', () => agentOf(shellRid), 30_000);
  await sleep(1500);
  sb(['session', 'send', '--agent', shellAgent.id, '--text', 'echo shell-%USERNAME:~0,0%submit-ok']);
  const shellOk = await waitFor('shell output', async () => /(^|\n)shell-submit-ok/m.test(await screenOf(shellAgent.id)), 20_000, 250).catch(() => false);
  record('plain-shell-send', shellOk, `a plain terminal session ran the line sent with sambl session send (output "shell-submit-ok")`);
  sb(['session', 'discard', '--session', shellRid]);

  const discard = sb(['session', 'discard', '--session', rid]);
  record('cleanup', discard.ok, `session discard -> ${discard.ok ? 'ok' : discard.out}`);
} catch (error) {
  record('run', false, error instanceof Error ? error.stack ?? error.message : String(error));
} finally {
  record('no-page-errors', errors.length === 0, errors.length ? errors.join(' | ') : 'none');
  await browser.close();
  server.close();
  stopDaemon();
  if (sid) for (const p of claudeWith(sid)) killTree(p.ProcessId);
}

writeFileSync(path.join(outDir, 'fixes-results.json'), `${JSON.stringify({ port: PORT, claude: execFileSync('cmd.exe', ['/d', '/c', 'claude --version'], { encoding: 'utf8' }).trim(), results, commands }, null, 2)}\n`);
// This run's Claude transcripts live in the user's ~/.claude/projects; drop only ours.
const projects = path.join(os.homedir(), '.claude', 'projects');
for (const dir of (existsSync(projects) ? readdirSync(projects) : []).filter((d) => /sambl-session-fixes-e2e/i.test(d))) {
  rmSync(path.join(projects, dir), { recursive: true, force: true });
}
if (!process.env.SAMBL_E2E_KEEP) rmSync(SCRATCH, { recursive: true, force: true });
const failed = results.filter((r) => !r.pass);
console.log(`${results.length - failed.length}/${results.length} checks passed`);
process.exit(failed.length ? 1 : 0);
