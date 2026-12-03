// Inbox e2e for the iPhone app's web build: an isolated sambld (never :4499; test mode, fake agent
// CLIs only) raises briefs of every kind and the app answers them from its Inbox and brief screen.
//
//   cargo build -p sambl-daemon -j 2
//   pnpm --dir apps/mobile web:export        (writes apps/mobile/dist-web)
//   SAMBL_E2E_BIN=<dir with sambld.exe> node apps/mobile/scripts/verify-mobile-inbox-e2e.mjs
//
// SAMBL_E2E_BIN defaults to <repo>/target/debug. Needs rustc (the fake agent is compiled once).
// Shots go to MOBILE_SHOTS_OUT, else VERIFY_OUT, else docs/mobile/shots. Scratch goes in a marked
// e2e folder under %TEMP% (as verify-mobile-web-e2e.mjs: SAMBL_SCRATCH_DIR sits inside the live
// worktree root, which a test daemon must stay out of); removed after a passing run.
// Scenarios (every answer is checked in the daemon's journal: status, answer, answered_by device):
//   i1  pairing; the device gets "Allow terminal input" on the computer (the app reads it on load)
//   i2  briefs of several kinds and plans show live, blocking first, a plan's three briefs stacked
//       under its head, the Inbox tab badge counts them
//   i3  a choice brief's screen: markdown, an image fetched with the device token, mermaid source,
//       a diff, a table; answered from its card with the recommended option and a note
//   i4  free text and a checklist answered from their cards
//   i5  approval, merge and deploy approvals: approve asks for a second tap, decline goes at once
//   i6  a Claude Code permission prompt: "Always allow" offered while the device may type; the
//       computer turns terminal input off, the app's Always allow is refused ("Needs the
//       terminal"), the card comes back, Allow once goes
//   i7  refusals while the inbox is stale (its reads frozen): a withdrawn brief and one answered on
//       the computer meanwhile are refused with a clear message and leave; nothing is sent twice
//   i8  credentials: "Needs your computer", no answer controls; At my desk later marks it
//   i9  ack and fyi: OK answers; fyi sits under Updates with the briefs that left
//   i10 land: a plan whose one stage a fake worker finished raises the daemon's land brief; Review
//       and land shows the SHAs, a held confirm lands it (main has the commit)
//   i11 release: release-propose-sha against a local bare origin raises a release brief; Review push
//       shows the range, a held confirm pushes (origin main moves to the SHA)
//   i12 two homes: a second isolated daemon pairs from the Homes sheet; one Inbox lists both homes'
//       briefs in one order (blocking first), each card headed by its home's name, one badge; an
//       answer from a card is held for Undo, then goes to that card's home only
//   i13 Undo takes an answer back before it goes (nothing reaches the daemon); a swipe right is
//       Later (the card leaves this phone, the brief stays open); a swipe left is Dismiss
//       (brief-dismiss on the Mac's daemon)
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
const SCRATCH = mkdtempSync(path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-mobile-inbox-e2e-'));
const DATA = path.join(SCRATCH, 'data');
const WT_ROOT = path.join(SCRATCH, 'wt');
const REPO = path.join(SCRATCH, 'acme-web');
const ORIGIN = path.join(SCRATCH, 'acme-web-origin.git');
const UI_DIR = path.join(SCRATCH, 'no-ui');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const DAEMON_LOG = path.join(SCRATCH, 'daemon.log');
const IMAGE = path.join(SCRATCH, 'layout.png');
const PORT = await freePort();
const REMOTE_PORT = await freePort();
const STATIC_PORT = await freePort();
if ([PORT, REMOTE_PORT, STATIC_PORT].includes(4499)) throw new Error('refusing to use the live daemon port 4499');
const DAEMON = `http://127.0.0.1:${PORT}`;
const REMOTE = `http://127.0.0.1:${REMOTE_PORT}`;
const STATIC = `http://127.0.0.1:${STATIC_PORT}`;
// i12-i13: a second computer, its own isolated daemon, paired as a second home ("Localhost").
const DATA2 = path.join(SCRATCH, 'data2');
const WT_ROOT2 = path.join(SCRATCH, 'wt2');
const REPO2 = path.join(SCRATCH, 'acme-mac');
const DAEMON2_LOG = path.join(SCRATCH, 'daemon2.log');
const PORT2 = await freePort();
const REMOTE2_PORT = await freePort();
const DAEMON2 = `http://127.0.0.1:${PORT2}`;
const REMOTE2 = `http://localhost:${REMOTE2_PORT}`;
const PUBLIC_URL2 = 'https://e2e-mac.tail0000.ts.net';
const PUBLIC_URL = 'https://e2e-desk.tail0000.ts.net';
const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';

if (!existsSync(path.join(BIN, 'sambld.exe'))) throw new Error(`no sambld.exe in ${BIN}: cargo build -p sambl-daemon, or set SAMBL_E2E_BIN`);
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

// ---------------------------------------------------------------- repos, fake agent, daemon
const git = (dir, ...args) => execFileSync('git', ['-C', dir, ...args], { encoding: 'utf8' }).trim();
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

/**
 * A fake agent CLI (as packages/ui/scripts/verify-briefs-loop-e2e.mjs): prints a ready line and an
 * idle input box the daemon can type into, echoes typed lines, never calls a model. It carries the
 * test guard's marker, or test mode refuses to launch it (and the daemon panics).
 */
const FAKE_AGENT = `use std::io::{BufRead, Write};
/// The daemon's test guard launches only binaries carrying this marker (sambl_test_fakes::FAKE_AGENT_MARKER).
static FAKE_AGENT_MARKER: [u8; 30] = *b"sambl-test-fake-agent-marker:1";
fn main() {
    std::hint::black_box(&FAKE_AGENT_MARKER);
    let rule: String = std::iter::repeat('\\u{2500}').take(40).collect();
    let boxed = format!("\\r\\n{rule}\\r\\n\\u{276F} \\r\\n{rule}");
    let mut out = std::io::stdout();
    let _ = write!(out, "fake agent ready\\r\\n{boxed}");
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let shown: String = line.trim().chars().take(120).collect();
        let _ = write!(out, "got: {shown}\\r\\n{boxed}");
        let _ = out.flush();
    }
    loop { std::thread::park(); }
}
`;

const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_') && !key.startsWith('CLAUDE_CODE') && key !== 'CLAUDECODE'));
let daemon = null;
function startDaemon() {
  // Test mode: agent CLIs resolve to the fakes in FAKEBIN, never a real one; no keep-awake Coordinator.
  const env = assertIsolatedDaemonEnv({
    ...cleanEnv(),
    SAMBL_DATA_DIR: DATA,
    SAMBL_WORKTREE_ROOT: WT_ROOT,
    SAMBL_UI_DIR: UI_DIR,
    SAMBL_TEST_MODE: '1',
    SAMBL_TEST_FAKE_DIR: FAKEBIN,
    SAMBL_TEST_NAME: 'verify-mobile-inbox-e2e',
    SAMBL_TEST_FREE_MEMORY_MB: '262144',
  });
  const out = openSync(DAEMON_LOG, 'a');
  daemon = spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { cwd: REPO, env, stdio: ['ignore', out, out], windowsHide: true });
}
let daemon2 = null;
function startSecondDaemon() {
  mkdirSync(DATA2, { recursive: true });
  mkdirSync(WT_ROOT2, { recursive: true });
  initRepo(REPO2);
  const env = assertIsolatedDaemonEnv({
    ...cleanEnv(),
    SAMBL_DATA_DIR: DATA2,
    SAMBL_WORKTREE_ROOT: WT_ROOT2,
    SAMBL_UI_DIR: UI_DIR,
    SAMBL_TEST_MODE: '1',
    SAMBL_TEST_FAKE_DIR: FAKEBIN,
    SAMBL_TEST_NAME: 'verify-mobile-inbox-e2e-home2',
    SAMBL_TEST_FREE_MEMORY_MB: '262144',
  });
  const out = openSync(DAEMON2_LOG, 'a');
  daemon2 = spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO2, '--port', String(PORT2)], { cwd: REPO2, env, stdio: ['ignore', out, out], windowsHide: true });
}
function stopSecondDaemon() {
  if (!daemon2?.pid) return;
  try {
    execFileSync('taskkill', ['/PID', String(daemon2.pid), '/T', '/F'], { stdio: 'ignore' });
  } catch {
    // already gone
  }
  daemon2 = null;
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

/** JSON-RPC to the loopback listener with the daemon's own token (the computer). */
async function must(params) {
  const res = await fetch(`${DAEMON}/cmd`, { method: 'POST', headers: authHeaders(DATA, { 'content-type': 'application/json' }), body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json().catch(() => null);
  if (!res.ok || !body || body.error) throw new Error(`${params.kind}: ${res.status} ${JSON.stringify(body?.error ?? body)}`);
  return body.result;
}
const snap = async () => (await fetch(`${DAEMON}/snapshot?full=1`, { headers: authHeaders(DATA) })).json();
const briefOf = async (id) => (await snap()).briefs.find((b) => b.id === id) ?? null;
/** A brief to the user; `extra` adds blocks, kind (`brief_kind`), answer_spec, urgency. */
async function addBrief(runId, title, extra = {}) {
  const made = await must({ kind: 'brief-create', run_id: runId, from: 'orchestrator', to: 'user', urgency: 'soon', title, ...extra });
  return made.brief_id;
}
/** The same against the second home's daemon. */
async function must2(params) {
  const res = await fetch(`${DAEMON2}/cmd`, { method: 'POST', headers: authHeaders(DATA2, { 'content-type': 'application/json' }), body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json().catch(() => null);
  if (!res.ok || !body || body.error) throw new Error(`${params.kind} (home 2): ${res.status} ${JSON.stringify(body?.error ?? body)}`);
  return body.result;
}
const snap2 = async () => (await fetch(`${DAEMON2}/snapshot?full=1`, { headers: authHeaders(DATA2) })).json();
async function addBrief2(runId, title, extra = {}) {
  const made = await must2({ kind: 'brief-create', run_id: runId, from: 'orchestrator', to: 'user', urgency: 'soon', title, ...extra });
  return made.brief_id;
}
/** The journaled answer of a brief, once it is answered. */
const answered = (id, timeout = 15_000) => waitFor(`answer of ${id}`, async () => {
  const b = await briefOf(id);
  return b && b.status === 'answered' ? b : null;
}, timeout).catch(() => null);
const byDevice = (b) => !!b && b.answered_by === 'device' && !!b.answered_by_id;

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
const cmds = [];
try {
  log(`scratch ${SCRATCH}; daemon ${DAEMON}; remote ${REMOTE}; app ${STATIC}; shots ${outDir}; sambld from ${BIN}`);
  for (const dir of [DATA, WT_ROOT, UI_DIR, FAKEBIN]) mkdirSync(dir, { recursive: true });
  markE2eScratch(SCRATCH);
  writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
  execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'claude.exe')], { stdio: 'inherit' });
  copyFileSync(path.join(FAKEBIN, 'claude.exe'), path.join(FAKEBIN, 'omp.exe'));
  copyFileSync(path.join(app, 'assets', 'icon.png'), IMAGE);
  initRepo(REPO);
  execFileSync('git', ['init', '-q', '--bare', '-b', 'main', ORIGIN]);
  git(REPO, 'remote', 'add', 'origin', ORIGIN);
  git(REPO, 'push', '-q', 'origin', 'main');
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
    if ((url.port !== String(REMOTE_PORT) && url.port !== String(REMOTE2_PORT)) || req.method() !== 'POST' || url.pathname !== '/cmd') return;
    try {
      const body = JSON.parse(req.postData() ?? '{}');
      cmds.push({ kind: body.params?.kind, brief: body.params?.brief_id, answer: body.params?.answer, request: body.request_id });
    } catch {
      // not JSON
    }
  });
  const shot = (name) => page.screenshot({ path: path.join(outDir, `${name}.png`) });
  const byTest = (id) => page.getByTestId(id).filter({ visible: true }).first();
  const shown = (id, timeout = 20_000) => byTest(id).waitFor({ state: 'visible', timeout }).then(() => true, () => false);
  const gone = (id, timeout = 15_000) => page.getByTestId(id).filter({ visible: true }).first().waitFor({ state: 'detached', timeout }).then(() => true, () => false);
  const text = async (id) => ((await byTest(id).textContent().catch(() => '')) ?? '').trim();
  const click = (id) => byTest(id).click();
  const backToInbox = async () => {
    await page.goBack();
    await shown('screen-inbox', 10_000);
  };
  /** Touch and hold (the land and release confirm). */
  async function hold(id, ms = 1_000) {
    const box = await byTest(id).boundingBox();
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await page.mouse.down();
    await sleep(ms);
    await page.mouse.up();
  }
  const answersTo = (briefId) => cmds.filter((c) => c.kind === 'brief-answer' && c.brief === briefId);
  /** A one-finger sideways swipe on a row (touch events through CDP, as a phone's finger). */
  const cdp = await context.newCDPSession(page);
  async function swipe(id, dx) {
    const box = await byTest(id).boundingBox();
    const y = box.y + Math.min(24, box.height / 2);
    const x0 = box.x + box.width / 2 - dx / 2;
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: x0, y }] });
    for (let i = 1; i <= 8; i += 1) {
      await cdp.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x: x0 + (dx * i) / 8, y }] });
      await sleep(16);
    }
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
    await sleep(300);
  }

  // i1: pair, then the computer allows terminal input for this phone; a reload reads it.
  await page.goto(`${STATIC}/`);
  await shown('screen-pair');
  const pairing = await must({ kind: 'remote-pair-start' });
  await byTest('pair-link').fill(pairing.url);
  await byTest('pair-address').fill(REMOTE);
  await byTest('pair-device-name').fill('E2E phone');
  await byTest('pair-submit').click();
  const inboxEmpty = await shown('empty-inbox');
  const device = (await must({ kind: 'remote-status' })).devices.find((d) => d.name === 'E2E phone');
  await must({ kind: 'remote-device-set', device_id: device.id, allow_terminal_input: true });
  await page.reload();
  await shown('screen-inbox');
  record('i1-paired', inboxEmpty && !!device, `inbox empty ${inboxEmpty}; device ${device?.id}; terminal input allowed on the computer`);

  // i2: briefs of several kinds in two plans, live; blocking first; a plan's three stack; badge.
  await must({ kind: 'run-create', name: 'Billing export', root: REPO });
  await must({ kind: 'run-create', name: 'WF Migration', root: REPO });
  const s0 = await snap();
  const billing = s0.runs.find((r) => r.title === 'Billing export').id;
  const wf = s0.runs.find((r) => r.title === 'WF Migration').id;
  const ids = {};
  ids.choice = await addBrief(billing, 'Keep the v1 retry cap?', {
    urgency: 'blocking',
    blocks: [
      { type: 'markdown', text: 'Backoff **gives up** after 30 minutes. Two options:\n\n- keep the v1 cap of 3 retries\n- drop it and rely on backoff' },
      { type: 'image', artifact: `file:///${IMAGE.replace(/\\/g, '/')}`, alt: 'Retry curve' },
      { type: 'mermaid', source: 'flowchart LR\n  A[job] --> B{retry?}\n  B -->|yes| A' },
      { type: 'diff', path: 'src/retry.ts', text: '--- a/src/retry.ts\n+++ b/src/retry.ts\n@@ -1,3 +1,3 @@\n-const CAP = 3;\n+const CAP = Infinity;\n export const backoff = true;' },
      { type: 'table', columns: ['Option', 'Gives up'], rows: [['Keep the cap', 'after 3 tries'], ['Drop the cap', 'after 30 min']] },
      { type: 'choice', options: [{ id: 'keep', label: 'Keep the cap at 3', description: 'Same as v1; a few jobs fail early.' }, { id: 'drop', label: 'Drop the cap', description: 'Backoff gives up after 30 minutes.' }], recommended: 'drop' },
    ],
  });
  ids.text = await addBrief(wf, 'Which handler first?', { blocks: [{ type: 'text-input', label: 'Handler', multiline: true }] });
  ids.checklist = await addBrief(wf, 'Which repos get the fix?', { answer_spec: 'checklist', blocks: [{ type: 'checklist', items: [{ id: 'web', label: 'acme-web', checked: true }, { id: 'api', label: 'acme-api' }] }] });
  ids.ack = await addBrief(wf, 'Survey done: 14 retry literals', { answer_spec: 'ack', blocks: [{ type: 'markdown', text: 'Table in `docs/retry-survey.md`.' }] });
  const approve = [{ id: 'approve', label: 'Approve' }, { id: 'decline', label: 'Decline' }];
  ids.approval = await addBrief(billing, 'Approve the export schema?', { brief_kind: 'approval', urgency: 'blocking', blocks: [{ type: 'markdown', text: 'Adds `invoice_total` to the export.' }, { type: 'choice', options: approve, recommended: 'approve' }] });
  ids.merge = await addBrief(billing, 'Merge the hotfix branch?', { brief_kind: 'merge', blocks: [{ type: 'choice', options: approve }] });
  ids.deploy = await addBrief(billing, 'Deploy acme-web to staging?', { brief_kind: 'deploy', urgency: 'blocking', blocks: [{ type: 'markdown', text: 'Runs the staging workflow.' }, { type: 'choice', options: approve, recommended: 'approve' }] });
  ids.credentials = await addBrief(billing, 'Paste the staging API key', { brief_kind: 'credentials', blocks: [{ type: 'text-input', label: 'Key' }] });
  ids.fyi = await addBrief(billing, 'Nightly import finished', { urgency: 'fyi', answer_spec: 'ack' });
  const allRows = await Promise.all([ids.choice, ids.text, ids.approval, ids.deploy, ids.credentials].map((id) => shown(`brief-row-${id}`, 20_000)));
  const stack = await shown(`inbox-stack-${wf}`, 5_000);
  const stackText = await text(`inbox-group-${wf}`);
  const order = await page.locator('[data-testid^="brief-row-"]').filter({ visible: true }).evaluateAll((els) => els.map((e) => e.getAttribute('data-testid').slice('brief-row-'.length)));
  const firstBlocking = [ids.choice, ids.approval, ids.deploy].includes(order[0]) && [ids.choice, ids.approval, ids.deploy].includes(order[1]) && [ids.choice, ids.approval, ids.deploy].includes(order[2]);
  const tab = await text('tab-inbox');
  const fyiHidden = !(await byTest(`brief-row-${ids.fyi}`).isVisible().catch(() => false));
  await shot('20-inbox-briefs');
  record('i2-inbox-live', allRows.every(Boolean) && stack && /3 FROM WF MIGRATION/i.test(stackText) && firstBlocking && /8/.test(tab) && fyiHidden,
    `rows shown ${allRows.join('/')}; WF Migration stacked ${stack} ("${stackText}"); order ${order.join(', ')} (blocking first ${firstBlocking}); tab "${tab}"; fyi kept out ${fyiHidden}`);

  // i3: the choice brief's screen, then its card's answer.
  await click(`brief-open-${ids.choice}`);
  await shown(`screen-brief-${ids.choice}`);
  const imageOk = await waitFor('image loaded', () => page.evaluate(() => [...document.querySelectorAll('img')].some((img) => img.complete && img.naturalWidth > 0 && img.src.startsWith('blob:'))), 15_000).then(() => true, () => false);
  const mermaid = await text('brief-mermaid');
  const diff = await text('brief-diff');
  await shot('21-brief-choice');
  await backToInbox();
  await click(`brief-option-${ids.choice}-drop`);
  await click(`brief-add-note-${ids.choice}`);
  await byTest(`brief-note-${ids.choice}`).fill('Only for the admin jobs.');
  await click(`brief-send-${ids.choice}`);
  const leftAtOnce = await gone(`brief-row-${ids.choice}`, 2_000);
  const toast = await shown('answer-toast', 3_000);
  const toastText = await text('answer-toast');
  await shot('22-answered-toast');
  const choice = await answered(ids.choice);
  record('i3-choice-brief', imageOk && /flowchart LR/.test(mermaid) && /CAP = Infinity/.test(diff) && leftAtOnce && toast && /Sent: Drop the cap/.test(toastText) && choice?.answer?.choice === 'drop' && choice?.answer?.text === 'Only for the admin jobs.' && byDevice(choice),
    `image fetched with the token ${imageOk}; mermaid source ${/flowchart LR/.test(mermaid)}; diff ${/CAP = Infinity/.test(diff)}; card left at once ${leftAtOnce}; toast "${toastText}"; journal ${JSON.stringify(choice?.answer)} by ${choice?.answered_by} ${choice?.answered_by_id}`);

  // i4: free text and checklist from their cards.
  await byTest(`brief-text-${ids.text}`).fill('The billing handler.');
  await click(`brief-send-${ids.text}`);
  await click(`brief-check-${ids.checklist}-api`);
  await click(`brief-send-${ids.checklist}`);
  const [textB, checkB] = await Promise.all([answered(ids.text), answered(ids.checklist)]);
  record('i4-text-checklist', textB?.answer?.text === 'The billing handler.' && byDevice(textB) && JSON.stringify(checkB?.answer?.checked) === '["web","api"]' && byDevice(checkB),
    `text ${JSON.stringify(textB?.answer)}; checklist ${JSON.stringify(checkB?.answer)}`);

  // i5: approvals: a second tap approves; decline goes at once.
  await click(`brief-option-${ids.deploy}-approve`);
  const armed = await text(`brief-option-${ids.deploy}-approve`);
  await shot('23-approval-confirm');
  const notYet = (await briefOf(ids.deploy))?.status === 'open' && answersTo(ids.deploy).length === 0;
  await click(`brief-option-${ids.deploy}-approve`);
  await click(`brief-option-${ids.merge}-decline`);
  await click(`brief-option-${ids.approval}-approve`);
  await click(`brief-option-${ids.approval}-approve`);
  const [deployB, mergeB, approvalB] = await Promise.all([answered(ids.deploy), answered(ids.merge), answered(ids.approval)]);
  record('i5-approvals', /Approve deploy\?/.test(armed) && notYet && deployB?.answer?.choice === 'approve' && mergeB?.answer?.choice === 'decline' && approvalB?.answer?.choice === 'approve' && [deployB, mergeB, approvalB].every(byDevice),
    `armed "${armed}", nothing sent before the second tap ${notYet}; deploy ${deployB?.answer?.choice}, merge ${mergeB?.answer?.choice}, approval ${approvalB?.answer?.choice}`);

  // i6: a permission prompt. Its hook keeps it open (brief-wait); terminal input on, then off.
  ids.permission = await addBrief(billing, 'Allow Bash: npm test?', {
    brief_kind: 'permission',
    urgency: 'blocking',
    permission: { tool: 'Bash', rules: ['Bash(npm test:*)'] },
    blocks: [{ type: 'markdown', text: '```\nnpm test\n```' }, { type: 'choice', options: [{ id: 'allow', label: 'Allow once' }, { id: 'always', label: 'Always allow' }, { id: 'deny', label: 'Deny' }], recommended: 'allow' }],
  });
  let waiting = true;
  const hook = (async () => {
    while (waiting) await must({ kind: 'brief-wait', brief_id: ids.permission, timeout_ms: 3_000 }).catch(() => sleep(500));
  })();
  await shown(`brief-row-${ids.permission}`);
  await click(`brief-open-${ids.permission}`);
  await shown(`screen-brief-${ids.permission}`);
  const alwaysOffered = await shown(`brief-option-${ids.permission}-always`, 5_000);
  await shot('24-permission');
  await must({ kind: 'remote-device-set', device_id: device.id, allow_terminal_input: false });
  await click(`brief-option-${ids.permission}-always`);
  await shown('screen-inbox', 5_000);
  const refusedCard = await shown(`brief-refused-${ids.permission}`, 10_000);
  const refusedText = await text(`brief-refused-${ids.permission}`);
  await byTest(`brief-row-${ids.permission}`).scrollIntoViewIfNeeded();
  await shot('25-refused-needs-terminal');
  await click(`brief-option-${ids.permission}-allow`);
  const permB = await answered(ids.permission);
  waiting = false;
  await hook;
  record('i6-permission', alwaysOffered && refusedCard && /Needs the terminal/.test(refusedText) && permB?.answer?.choice === 'allow' && byDevice(permB),
    `Always allow offered with terminal input ${alwaysOffered}; refused after the computer turned it off: "${refusedText}"; then ${JSON.stringify(permB?.answer)} by ${permB?.answered_by}`);

  // i7: refusals while the inbox is stale. The inbox read is frozen (304), so the cards stay while
  // the computer withdraws one brief and answers the other; the app's answers are refused.
  ids.withdrawn = await addBrief(wf, 'Rename the retry table?', { blocks: [{ type: 'choice', options: [{ id: 'yes', label: 'Rename it' }, { id: 'no', label: 'Keep the name' }] }] });
  ids.elsewhere = await addBrief(wf, 'Keep the admin handlers?', { blocks: [{ type: 'text-input' }] });
  await shown(`brief-row-${ids.withdrawn}`);
  await shown(`brief-row-${ids.elsewhere}`);
  // The inbox as the phone reads it now (with the phone's own token, from the web build's session
  // storage), served for every inbox read until unfrozen.
  const token = await page.evaluate(() => Object.entries(sessionStorage).find(([k]) => /^home\..+\.token$/.test(k))?.[1] ?? null);
  const staleRes = await fetch(`${REMOTE}/app/inbox`, { headers: { authorization: `Bearer ${token}`, 'x-sambl-protocol': '2' } });
  const stale = { body: await staleRes.text(), etag: staleRes.headers.get('etag') ?? '"stale"' };
  const frozen = (url) => new URL(url).port === String(REMOTE_PORT) && new URL(url).pathname === '/app/inbox';
  await page.route(frozen, (route) =>
    route.fulfill({
      status: 200,
      body: stale.body,
      headers: { 'content-type': 'application/json', etag: stale.etag, 'x-sambl-protocol': '2', 'access-control-allow-origin': STATIC, 'access-control-expose-headers': 'X-Sambl-Protocol, ETag', vary: 'Origin' },
    }),
  );
  await must({ kind: 'brief-withdraw', brief_id: ids.withdrawn, reason: 'e2e: no longer needed' });
  await must({ kind: 'brief-answer', brief_id: ids.elsewhere, answer: { text: 'Yes, keep them.' } });
  await sleep(1_500);
  const stillShown = (await byTest(`brief-row-${ids.withdrawn}`).isVisible()) && (await byTest(`brief-row-${ids.elsewhere}`).isVisible());
  const staleStatus = await page.evaluate(() => window.__samblSync.all()[0].getState().status);
  await click(`brief-option-${ids.withdrawn}-yes`);
  await click(`brief-send-${ids.withdrawn}`);
  await byTest(`brief-text-${ids.elsewhere}`).fill('Drop them.');
  await click(`brief-send-${ids.elsewhere}`);
  const r1 = await shown(`brief-refused-${ids.withdrawn}`, 10_000);
  const r2 = await shown(`brief-refused-${ids.elsewhere}`, 10_000);
  const t1 = await text(`brief-refused-${ids.withdrawn}`);
  const t2 = await text(`brief-refused-${ids.elsewhere}`);
  await shot('26-refused-closed');
  await page.unroute(frozen);
  await click('inbox-needs'); // any tap; pull-to-refresh is not scriptable on web, Retry is:
  await page.evaluate(() => window.__samblSync.all()[0].retry());
  const leftW = await gone(`brief-row-${ids.withdrawn}`);
  const leftE = await gone(`brief-row-${ids.elsewhere}`);
  const noticeStays = await shown(`brief-refused-${ids.withdrawn}`, 3_000);
  await click(`brief-refused-ok-${ids.withdrawn}`);
  await click(`brief-refused-ok-${ids.elsewhere}`);
  const noticesGone = (await gone(`brief-refused-${ids.withdrawn}`, 5_000)) && (await gone(`brief-refused-${ids.elsewhere}`, 5_000));
  const wB = await briefOf(ids.withdrawn);
  const eB = await briefOf(ids.elsewhere);
  record('i7-refusals', stillShown && r1 && r2 && /Withdrawn/.test(t1) && /Already answered on the computer/.test(t2) && leftW && leftE && noticeStays && noticesGone && wB?.status === 'withdrawn' && eB?.answer?.text === 'Yes, keep them.' && answersTo(ids.withdrawn).length === 1 && answersTo(ids.elsewhere).length === 1,
    `stale cards shown ${stillShown} (${staleStatus}); withdrawn: "${t1}"; answered elsewhere: "${t2}"; left after refresh ${leftW}/${leftE}, notice kept ${noticeStays} then OK ${noticesGone}; journal ${wB?.status} / ${JSON.stringify(eB?.answer)}; app sent once each ${answersTo(ids.withdrawn).length}/${answersTo(ids.elsewhere).length}`);

  // i8: credentials: the phone does not answer them; At my desk later marks it.
  const deskLine = await text(`brief-permit-${ids.credentials}`);
  const noSend = !(await byTest(`brief-send-${ids.credentials}`).isVisible().catch(() => false));
  await click(`brief-open-${ids.credentials}`);
  await shown(`screen-brief-${ids.credentials}`);
  await click(`brief-needs-desk-${ids.credentials}`);
  const marked = await waitFor('needs desk', async () => (await briefOf(ids.credentials))?.needs_desk, 10_000).then(() => true, () => false);
  await shot('27-credentials-desk');
  await backToInbox();
  record('i8-credentials', /Needs your computer/.test(deskLine) && noSend && marked && (await briefOf(ids.credentials))?.status === 'open', `"${deskLine}"; no Send ${noSend}; marked for the desk ${marked}`);

  // i9: ack from its card; fyi and what left are under Updates.
  await click(`brief-ok-${ids.ack}`);
  const ackB = await answered(ids.ack);
  await click('inbox-updates');
  const fyiRow = await shown(`update-row-${ids.fyi}`);
  const leftRows = await Promise.all([ids.withdrawn, ids.elsewhere, ids.choice].map((id) => shown(`departed-row-${id}`, 5_000)));
  const leftText = await text(`departed-row-${ids.withdrawn}`);
  await shot('28-updates');
  await click('inbox-needs');
  record('i9-ack-updates', !!ackB && byDevice(ackB) && fyiRow && leftRows.every(Boolean) && /Withdrawn/.test(leftText), `ack ${ackB?.status} by ${ackB?.answered_by}; fyi under Updates ${fyiRow}; left rows ${leftRows.join('/')} ("${leftText}")`);

  // i10: land. A plan with one stage; the fake worker commits and reports done; the daemon raises
  // its land brief; the app reviews it and lands with a held confirm.
  await must({ kind: 'run-create', name: 'Checkout cache', root: REPO });
  const landRun = (await snap()).runs.find((r) => r.title === 'Checkout cache').id;
  const run = (await snap()).runs.find((r) => r.id === landRun);
  await must({ kind: 'run-set-settings', run_id: landRun, settings: { ...run.settings, start_policy: 'auto', worktree_policy: 'isolated', agent_cli: 'claude', worker_assignment: 'fresh', keep_completed_workers: false } });
  await must({ kind: 'plan-add-stage', run_id: landRun, stage_kind: 'implementor', title: 'Add the cache', spec: 'Add the cache (inbox e2e)', after: null, as_proposed: false, parallel_group: null, repos: [] });
  await must({ kind: 'run-start', run_id: landRun }).catch(() => null);
  const attempt = await waitFor('running attempt', async () => (await snap()).attempts.find((a) => a.run_id === landRun && a.status === 'running' && a.agent_id && a.worktree?.path), 90_000, 500);
  writeFileSync(path.join(attempt.worktree.path, 'cache.ts'), 'export const cache = new Map();\n');
  git(attempt.worktree.path, 'add', '.');
  git(attempt.worktree.path, '-c', 'user.name=mobile-e2e', '-c', 'user.email=mobile-e2e@example.invalid', 'commit', '-q', '-m', 'Add the cache');
  await must({ kind: 'worker-done', run_id: landRun, attempt_id: attempt.id, agent_id: attempt.agent_id, outcome: 'succeeded', summary: 'Added the cache.' });
  const landBrief = await waitFor('land brief', async () => (await snap()).briefs.find((b) => b.kind === 'land' && b.run_id === landRun && b.status === 'open'), 90_000, 1_000);
  await shown(`brief-row-${landBrief.id}`);
  const landSummary = await text(`brief-summary-${landBrief.id}`);
  await click(`brief-review-${landBrief.id}`);
  await shown(`screen-brief-${landBrief.id}`);
  await click(`brief-review-${landBrief.id}`);
  await shown(`brief-confirm-${landBrief.id}`);
  const shas = await text('land-preview');
  const expect = landBrief.actions.find((a) => a.id === 'land')?.command?.expect?.[0];
  await shot('29-land-preview');
  await click(`brief-confirm-${landBrief.id}`); // a tap only explains
  const notLanded = !/Add the cache/.test(git(REPO, 'log', '--oneline', 'main'));
  await hold(`brief-confirm-${landBrief.id}`);
  const landed = await waitFor('main has the commit', async () => /Add the cache/.test(git(REPO, 'log', '--oneline', 'main')), 30_000, 1_000).then(() => true, () => false);
  // The answer is journaled once the land it ran has finished.
  const landB = await waitFor('land brief closed', async () => {
    const b = await briefOf(landBrief.id);
    return b && b.status !== 'open' ? b : null;
  }, 30_000, 500).catch(() => null);
  const landSent = answersTo(landBrief.id).map((c) => c.answer?.action);
  record('i10-land', /1 repo/.test(landSummary) && !!expect && shas.includes(expect.base_sha.slice(0, 7)) && shas.includes(expect.plan_sha.slice(0, 7)) && notLanded && landed && landB?.answer?.action === 'land' && byDevice(landB) && landSent.join() === 'land',
    `card "${landSummary}"; preview shows ${expect?.base_sha?.slice(0, 7)} → ${expect?.plan_sha?.slice(0, 7)} ${!!expect && shas.includes(expect.plan_sha.slice(0, 7))}; a tap did not land ${notLanded}; held: landed ${landed}; brief ${landB?.status} ${JSON.stringify(landB?.answer)} by ${landB?.answered_by}; the app sent ${landSent.join(', ')}`);
  await shown('screen-inbox', 10_000);

  // i11: release by SHA to the local bare origin.
  const workspaceId = `root:${(run.root ?? REPO).trim().replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase()}`;
  await must({ kind: 'workspace-prod-set', workspace_id: workspaceId, repo: '', release_branch: 'main' });
  const sha = git(REPO, 'rev-parse', 'main');
  const before = git(ORIGIN, 'rev-parse', 'main');
  await must({ kind: 'release-propose-sha', workspace_id: workspaceId, pins: [{ repo: '', sha }] });
  const releaseBrief = await waitFor('release brief', async () => (await snap()).briefs.find((b) => b.kind === 'release' && b.status === 'open'), 30_000, 500);
  await shown(`brief-row-${releaseBrief.id}`);
  const relSummary = await text(`brief-summary-${releaseBrief.id}`);
  await click(`brief-review-${releaseBrief.id}`);
  await shown(`screen-brief-${releaseBrief.id}`);
  await click(`brief-review-${releaseBrief.id}`);
  const range = await text('release-range-0');
  await shot('30-release-preview');
  await hold(`brief-confirm-${releaseBrief.id}`);
  const pushed = await waitFor('origin moved', async () => git(ORIGIN, 'rev-parse', 'main') === sha, 30_000, 1_000).then(() => true, () => false);
  const relB = await briefOf(releaseBrief.id);
  await shown('screen-inbox', 10_000);
  await shot('31-inbox-after');
  record('i11-release', range.includes(sha.slice(0, 7)) && range.includes(before.slice(0, 7)) && pushed && relB?.answer?.action === 'push' && byDevice(relB),
    `card "${relSummary}"; preview "${range}"; origin main ${before.slice(0, 7)} → ${git(ORIGIN, 'rev-parse', 'main').slice(0, 7)} (pushed ${pushed}); brief ${relB?.status} ${JSON.stringify(relB?.answer)}`);

  // i12: a second computer (its own isolated daemon) pairs from the Homes sheet. One Inbox lists
  // both homes' briefs in one order, each card named after its home; an answer goes through the
  // card's home only; the badge counts both.
  await startSecondDaemon();
  await waitFor('second daemon', async () => (await fetch(`${DAEMON2}/health`)).ok && existsSync(path.join(DATA2, 'daemon-token')), 30_000);
  await must2({ kind: 'remote-set-settings', settings: { enabled: true, listen: `127.0.0.1:${REMOTE2_PORT}`, public_url: PUBLIC_URL2 } });
  await waitFor('second remote listener', async () => (await must2({ kind: 'remote-status' })).listening, 15_000);
  await byTest('home-pill').click();
  await shown('screen-homes');
  await click('homes-pair-another');
  await shown('screen-pair');
  const pairing2 = await must2({ kind: 'remote-pair-start' });
  await byTest('pair-link').fill(pairing2.url);
  await byTest('pair-address').fill(REMOTE2);
  await byTest('pair-device-name').fill('E2E phone');
  await byTest('pair-submit').click();
  await shown('screen-inbox');
  await must2({ kind: 'run-create', name: 'Mac build', root: REPO2 });
  const macRun = (await snap2()).runs.find((r) => r.title === 'Mac build').id;
  const macBlocking = await addBrief2(macRun, 'Sign with the Personal Team?', { urgency: 'blocking', blocks: [{ type: 'choice', options: [{ id: 'yes', label: 'Yes, sign it' }, { id: 'no', label: 'Not yet' }], recommended: 'yes' }] });
  const macLater = await addBrief2(macRun, 'Rename the scheme?', { blocks: [{ type: 'text-input', label: 'Scheme' }] });
  const macDismiss = await addBrief2(macRun, 'Clean the derived data?', { answer_spec: 'ack' });
  const deskOne = await addBrief(billing, 'Ship the export tonight?', { blocks: [{ type: 'text-input', label: 'Answer' }] });
  const bothShown = (await Promise.all([macBlocking, macLater, macDismiss, deskOne].map((id) => shown(`brief-row-${id}`, 20_000)))).every(Boolean);
  const order2 = await page.locator('[data-testid^="brief-row-"]').filter({ visible: true }).evaluateAll((els) => els.map((e) => e.getAttribute('data-testid').slice('brief-row-'.length)));
  const macMeta = await text(`brief-open-${macBlocking}`);
  const deskMeta = await text(`brief-open-${deskOne}`);
  const badge2 = Number((await page.getByTestId('tab-inbox').filter({ visible: true }).first().textContent().catch(() => '')).replace(/\D+/g, '') || 0);
  const openDesk = (await snap()).briefs.filter((b) => b.status === 'open' && b.to === 'user' && b.urgency !== 'fyi').length;
  const openMac = (await snap2()).briefs.filter((b) => b.status === 'open' && b.to === 'user' && b.urgency !== 'fyi').length;
  await shot('40-inbox-two-homes');
  // The Mac's blocking brief, answered from its card: held for Undo, then sent to the Mac only.
  await click(`brief-option-${macBlocking}-yes`);
  await click(`brief-send-${macBlocking}`);
  const undoShown = await shown('answer-undo', 2_000);
  const toast2 = await text('answer-toast');
  await shot('41-inbox-undo-toast');
  const macAnswer = await waitFor(`answer of ${macBlocking}`, async () => {
    const b = (await snap2()).briefs.find((x) => x.id === macBlocking);
    return b && b.status === 'answered' ? b : null;
  }, 15_000).catch(() => null);
  const deskUntouched = (await briefOf(deskOne))?.status === 'open';
  const headOf = (meta) => meta.split(' · ')[0];
  record('i12-two-homes', bothShown && order2.indexOf(macBlocking) < order2.indexOf(deskOne) && headOf(macMeta) === 'Localhost' && headOf(deskMeta) === '127.0.0.1'
    && badge2 === openDesk + openMac && undoShown && /Sent: Yes, sign it/.test(toast2) && macAnswer?.answer?.choice === 'yes' && byDevice(macAnswer) && deskUntouched,
    `both homes' briefs shown ${bothShown}; order ${order2.join(', ')}; card heads "${headOf(macMeta)}" / "${headOf(deskMeta)}"; badge ${badge2} (open: desk ${openDesk}, mac ${openMac}); Undo on the toast ${undoShown} ("${toast2}"); Mac journal ${JSON.stringify(macAnswer?.answer)} by ${macAnswer?.answered_by}; desk brief still open ${deskUntouched}`);

  // i13: Undo takes an answer back before it goes; swipe right is Later (this phone only), swipe
  // left is Dismiss (brief-dismiss on that brief's home).
  await byTest(`brief-text-${deskOne}`).fill('Yes, tonight');
  await click(`brief-send-${deskOne}`);
  await click('answer-undo');
  const backAfterUndo = await shown(`brief-row-${deskOne}`, 5_000);
  await sleep(4_000);
  const undoNothingSent = answersTo(deskOne).length === 0 && (await briefOf(deskOne))?.status === 'open';
  await swipe(`brief-row-${macLater}`, 160);
  const laterToast = await shown('later-toast', 3_000);
  await shot('42-inbox-later');
  const laterGone = await gone(`brief-row-${macLater}`, 5_000);
  const laterStillOpen = (await snap2()).briefs.find((b) => b.id === macLater)?.status === 'open';
  await swipe(`brief-row-${macDismiss}`, -160);
  const dismissedB = await waitFor(`dismiss of ${macDismiss}`, async () => {
    const b = (await snap2()).briefs.find((x) => x.id === macDismiss);
    return b && b.status !== 'open' ? b : null;
  }, 15_000).catch(() => null);
  const dismissSent = cmds.some((c) => c.kind === 'brief-dismiss' && c.brief === macDismiss);
  record('i13-undo-later-dismiss', backAfterUndo && undoNothingSent && laterToast && laterGone && laterStillOpen && !!dismissedB && dismissSent,
    `Undo brought the card back ${backAfterUndo}, nothing sent ${undoNothingSent}; Later toast ${laterToast}, card left ${laterGone}, still open on the Mac ${laterStillOpen}; Dismiss sent ${dismissSent}, Mac journal ${dismissedB?.status}`);

  // Every answer went once per user action (resends reuse the request id).
  const requests = cmds.filter((c) => c.kind === 'brief-answer').map((c) => c.request);
  record('answers-once', new Set(requests).size === requests.length, `${requests.length} brief answers sent, ${new Set(requests).size} request ids`);
  record('no-page-errors', pageErrors.length === 0, pageErrors.length ? pageErrors.slice(0, 5).join(' | ') : 'none');
} catch (error) {
  record('run', false, error instanceof Error ? error.stack ?? error.message : String(error));
} finally {
  await browser?.close().catch(() => {});
  server.close();
  stopDaemon();
  stopSecondDaemon();
}

const failed = results.filter((r) => !r.pass);
writeFileSync(path.join(SCRATCH, 'results.json'), JSON.stringify(results, null, 2));
console.log(`\n${results.length - failed.length}/${results.length} passed; shots in ${outDir}; daemon log ${DAEMON_LOG}`);
if (failed.length) {
  const tail = existsSync(DAEMON_LOG) ? readFileSync(DAEMON_LOG, 'utf8').split('\n').slice(-40).join('\n') : '';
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
