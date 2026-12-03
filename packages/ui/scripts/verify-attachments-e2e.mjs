// Live check that files dropped or pasted on an agent pane reach the agent as paths, against a real,
// isolated daemon with a fake omp agent. Serves dist/; run after `pnpm build`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-attachments-e2e.mjs
// It copies the binaries into %TEMP%/sambl-attach-e2e, makes a scratch Git repo and starts its own
// daemon on SAMBL_E2E_PORT (default 4627, never 4499). The fake agent (built with rustc) prints
// every line it reads as `LINE:<line>`, so a typed path shows once Enter follows it.
// Checks:
//   - POST /panes/<pane>/attachments saves into the pane's scratch attachments/ folder (under the
//     test's own worktree root), de-duplicates names, refuses path tricks, unknown panes, no token,
//     and files over attachment_max_mb;
//   - an HTML5 drop of two files on the pane highlights it ("Drop to attach to ..."), uploads them
//     and types both saved paths into the agent's input, quoted, without Enter;
//   - Ctrl+V with an image-only clipboard in the omp pane uploads a PNG and types its path;
//   - a file over the cap shows an inline error and types nothing.
// Output: docs/verification/attachments/*.png and results.json (VERIFY_OUT=<dir> writes elsewhere).
import { chromium } from 'playwright-core';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, openSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch, authHeaders, freePort, uiQuery } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch, within } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/attachments');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4627);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const TEMP = process.env.TEMP ?? process.env.TMP;
const SCRATCH = path.join(TEMP, 'sambl-attach-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const REPO = path.join(SCRATCH, 'repo');
const DATA = path.join(SCRATCH, 'data');
const WORKTREES = path.join(SCRATCH, 'worktrees');
const UI_ORIGIN = `http://127.0.0.1:${await freePort()}`;
mkdirSync(outDir, { recursive: true });

const results = [];
const record = (id, pass, detail) => {
  results.push({ id, pass: pass === null ? null : !!pass, detail });
  console.log(`${pass === null ? 'NOTE' : pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (line) => console.log(`[${new Date().toISOString().slice(11, 19)}] ${line}`);

const psJson = (script) => {
  const out = execFileSync('powershell', ['-NoProfile', '-Command', `${script} | ConvertTo-Json -Compress`], { encoding: 'utf8' }).trim();
  if (!out) return [];
  const value = JSON.parse(out);
  return Array.isArray(value) ? value : [value];
};
const daemonPids = () => psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${PORT}*' } | Select-Object ProcessId`).map((p) => p.ProcessId);
const fakeAgents = () => psJson(`Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -like '*sambl-attach-e2e*fakebin*' } | Select-Object ProcessId`).map((p) => p.ProcessId);
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* already gone */ } };
const stopAll = () => { for (const pid of [...daemonPids(), ...fakeAgents()]) killTree(pid); };

// Draws an idle input box after each answer (the daemon types only into one, kn-80802).
const FAKE_AGENT = `use std::io::{BufRead, Write};
fn main() {
    let mut out = std::io::stdout();
    let rule = "\\u{2500}".repeat(40);
    let _ = write!(out, "fake agent ready\\r\\n{rule}\\r\\n\\u{276F} \\r\\n{rule}\\r\\n");
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let _ = write!(out, "LINE:{}\\r\\n{rule}\\r\\n\\u{276F} \\r\\n{rule}\\r\\n", line.trim());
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
  env.SAMBL_WORKTREE_ROOT = WORKTREES;
  assertIsolatedDaemonEnv(env);
  env.SAMBL_ALLOWED_ORIGINS = UI_ORIGIN;
  env.SAMBL_CLAUDE_BIN = path.join(FAKEBIN, 'claude.exe');
  const out = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
}
const api = authFetch(DATA);
const snap = async () => (await api(`${DAEMON}/snapshot`)).json();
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
const upload = (pane, name, body, headers = {}) => fetch(`${DAEMON}/panes/${encodeURIComponent(pane)}/attachments`, {
  method: 'POST',
  headers: { 'X-Sambl-File-Name': encodeURIComponent(name), 'Content-Type': 'application/octet-stream', ...headers },
  body,
}).then(async (res) => ({ status: res.status, json: await res.json().catch(() => ({})) }), (error) => ({ status: 0, json: { error: String(error) } }));
const cmd = async (params) => (await api(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) })).json();

// ---------------------------------------------------------------- setup
log(`scratch ${SCRATCH}, daemon ${DAEMON}, binaries from ${BIN_SRC}`);
stopAll();
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, REPO]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'omp.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'omp.exe'), path.join(FAKEBIN, 'claude.exe'));
git(REPO, 'init', '-q', '-b', 'main');
git(REPO, '-c', 'user.name=attach-e2e', '-c', 'user.email=attach-e2e@example.invalid', 'commit', '-q', '--allow-empty', '-m', 'init');
startDaemon();
await waitFor('daemon', async () => (await snap()).cursor !== undefined);
const RUN = sb(['plan', 'create', '--title', 'Attachments E2E', '--root', REPO]).out.split(/\s+/)[0];
log(`plan ${RUN}`);
// `plan create` starts no agent: spawn the plan's orchestrator (the fake omp) like the UI would.
const spawned = await cmd({ kind: 'agent-spawn', run_id: RUN, pane_id: 'orch-attach', profile: { name: 'orchestrator · omp', binary: 'omp', args: [], profile: '' } });
if (spawned.error) throw new Error(`agent-spawn: ${JSON.stringify(spawned.error)}`);
const agent = await waitFor('orchestrator agent', async () => (await snap()).agents.find((a) => a.run_id === RUN), 30_000);
const PANE = agent.pane_id;

// ---------------------------------------------------------------- endpoint
try {
  const bearer = authHeaders(DATA);
  const first = await upload(PANE, 'shot.png', 'png-1', bearer);
  const savedPath = first.json.path ?? '';
  const inScratch = savedPath && within(savedPath, WORKTREES) && /\\sambl-scratch\\.*\\attachments\\shot\.png$/.test(savedPath);
  record('upload-saves-in-pane-scratch', first.status === 200 && inScratch && readFileSync(savedPath, 'utf8') === 'png-1', `${first.status} ${savedPath}`);
  const second = await upload(PANE, 'shot.png', 'png-2', bearer);
  record('upload-dedupes-names', second.json.name === 'shot (1).png' && readFileSync(savedPath, 'utf8') === 'png-1', `${second.status} ${second.json.name}`);
  const trick = await upload(PANE, '..\\..\\evil.png', 'x', bearer);
  record('upload-refuses-path-tricks', trick.status === 400, `${trick.status} ${trick.json.error}`);
  const unknown = await upload('pane-nope', 'a.png', 'x', bearer);
  record('upload-refuses-unknown-pane', unknown.status === 404, `${unknown.status} ${unknown.json.error}`);
  const anonymous = await upload(PANE, 'a.png', 'x');
  record('upload-needs-token', anonymous.status === 401, `${anonymous.status}`);
  const settings = (await snap()).settings ?? {};
  await cmd({ kind: 'settings-set', settings: { ...settings, attachment_max_mb: 1 } });
  const big = await upload(PANE, 'big.bin', new Uint8Array(2 * (1 << 20)), bearer);
  record('upload-refuses-over-cap', big.status === 413 || big.status === 0, `${big.status} ${big.json.error}`);
} catch (error) {
  record('endpoint', false, `threw: ${error.stack ?? error.message}`);
}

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
const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
const context = await browser.newContext({ reducedMotion: 'reduce', permissions: ['clipboard-read', 'clipboard-write'] });
const errors = [];
const page = await context.newPage();
page.on('pageerror', (error) => errors.push(error.message));
await page.setViewportSize({ width: 1440, height: 900 });
const shot = (name) => page.screenshot({ path: path.join(outDir, `${name}.png`) });
const rows = () => page.evaluate(() => document.querySelector('.orch-agent-terminal .xterm-rows')?.textContent ?? '');
const pressEnterAndRead = async (needle) => {
  await page.locator('.orch-agent-terminal .xterm-helper-textarea').first().focus();
  await page.keyboard.press('Enter');
  return waitFor(`echo of ${needle}`, async () => ((await rows()).includes(needle) ? await rows() : null), 15_000).catch(() => rows());
};
try {
  // Back to the default cap for the browser part.
  const settings = (await snap()).settings ?? {};
  await cmd({ kind: 'settings-set', settings: { ...settings, attachment_max_mb: null } });
  await page.goto(`${UI_ORIGIN}/?daemon=${DAEMON}&${uiQuery(DATA)}`);
  await page.waitForSelector('[role=tab]');
  // The UI opens on the Overview (Plans/Terminals tabs): Esc closes it to the Plan view.
  await page.waitForTimeout(300);
  if (await page.locator('.hc-home[data-open="true"]').count()) {
    await page.keyboard.press('Escape');
    await page.waitForSelector('.hc-home[data-open="true"]', { state: 'detached', timeout: 10_000 });
  }
  if (await page.getByRole('tab', { name: 'Plan', exact: true }).count()) await page.getByRole('tab', { name: 'Plan', exact: true }).first().click();
  await page.waitForFunction(() => document.querySelector('.orch-agent-terminal .xterm-rows')?.textContent.includes('fake agent ready'), null, { timeout: 20_000 });

  // Drag two files over the pane, then drop them.
  const dropped = await page.evaluate(async () => {
    const host = document.querySelector('.orch-agent-terminal .term-host');
    const dt = new DataTransfer();
    dt.items.add(new File(['png'], 'drop shot.png', { type: 'image/png' }));
    dt.items.add(new File(['%PDF-1.4'], 'notes.pdf', { type: 'application/pdf' }));
    host.dispatchEvent(new DragEvent('dragenter', { bubbles: true, cancelable: true, dataTransfer: dt }));
    host.dispatchEvent(new DragEvent('dragover', { bubbles: true, cancelable: true, dataTransfer: dt }));
    await new Promise((r) => setTimeout(r, 100));
    const banner = document.querySelector('[data-drop-target]')?.textContent ?? null;
    host.dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer: dt }));
    return banner;
  });
  record('drag-highlights-pane', /^Drop to attach to /.test(dropped ?? ''), dropped ?? 'no highlight');
  await shot('01-dropped');
  const afterDrop = await pressEnterAndRead('notes.pdf');
  const line = afterDrop.split('LINE:').at(-1) ?? '';
  record('drop-types-quoted-paths', /"[^"]*attachments\\drop shot\.png"/.test(line) && /attachments\\notes\.pdf/.test(line), line.slice(0, 300));

  // Ctrl+V with an image-only clipboard in the omp pane.
  await page.evaluate(async () => {
    const canvas = document.createElement('canvas');
    canvas.width = 4; canvas.height = 4;
    const blob = await new Promise((r) => canvas.toBlob(r, 'image/png'));
    await navigator.clipboard.write([new ClipboardItem({ 'image/png': blob })]);
  });
  await page.locator('.orch-agent-terminal .xterm-helper-textarea').first().focus();
  await page.keyboard.press('Control+V');
  await page.waitForTimeout(1500);
  const afterPaste = await pressEnterAndRead('pasted-image-');
  const pasteLine = afterPaste.split('LINE:').at(-1) ?? '';
  record('image-paste-types-uploaded-path', /attachments\\pasted-image-\d{8}-\d{6}\.png/.test(pasteLine), pasteLine.slice(0, 300));

  // Over the cap: an inline error, nothing typed.
  await cmd({ kind: 'settings-set', settings: { ...(await snap()).settings, attachment_max_mb: 1 } });
  await page.waitForTimeout(1000);
  const before = await rows();
  const error = await page.evaluate(async () => {
    const host = document.querySelector('.orch-agent-terminal .term-host');
    const dt = new DataTransfer();
    dt.items.add(new File([new Uint8Array(2 * 1024 * 1024)], 'huge.bin'));
    host.dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer: dt }));
    await new Promise((r) => setTimeout(r, 800));
    return document.querySelector('[data-attach-error]')?.textContent ?? null;
  });
  await shot('02-too-big');
  const afterError = await pressEnterAndRead('LINE:\r');
  record('too-big-shows-error-types-nothing', /too big to attach/.test(error ?? '') && !afterError.slice(before.length).includes('huge.bin'), error ?? 'no error shown');
} catch (error) {
  record('script', false, `threw: ${error.stack ?? error.message}`);
  await shot('zz-failure').catch(() => {});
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
