// End-to-end check of knowledge hygiene (duplicate hints, lint, the size warning) against a real,
// isolated daemon with fake agents, driven through the CLI and a real browser (Chrome via playwright-core).
// Run after `cargo build -p sambl-daemon -p sambl-cli` and `pnpm build`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-knowledge-hygiene-e2e.mjs
// Its own daemon listens on SAMBL_E2E_PORT (default 4751, never 4499); scratch lives in %TEMP%/sambl-knowledge-hygiene-e2e.
// Checks: the user writes 26 entries (kn-77741 of the booking export and 25 short notes) and the
// knowledge-size item appears (CLI snapshot and the needs-you card with Open knowledge / Dismiss);
// with auto-accept knowledge on, a worker's proposal of kn-77723 (the same type_cards home) is held
// pending with possible_duplicates and the CLI tells it to --replace; show --pending and the UI
// proposal card name the candidate; knowledge lint groups the two and lists the long bodies;
// accepting prints the duplicate note; an unrelated proposal (kn-77908) is still auto-accepted;
// Dismiss hides the size item while the counts change; retiring back under 25 entries clears it.
// Output: docs/verification/knowledge-hygiene-e2e/ (VERIFY_OUT=<dir> writes elsewhere).
import { chromium } from 'playwright-core';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, openSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { execFileSync, spawn } from 'node:child_process';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/knowledge-hygiene-e2e');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4751);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const TEMP = process.env.TEMP ?? process.env.TMP;
const SCRATCH = path.join(TEMP, 'sambl-knowledge-hygiene-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const REPO = path.join(SCRATCH, 'booking');
const DATA = path.join(SCRATCH, 'data');
const WT_ROOT = path.join(SCRATCH, 'wt');
mkdirSync(outDir, { recursive: true });

// The booking export the daemon tests use (read-only here).
const FIXTURE = JSON.parse(readFileSync(path.resolve(root, '../daemon/src/knowledge_booking.fixture.json'), 'utf8'));
const fixture = (id) => FIXTURE.find((entry) => entry.id === id);

const results = [];
const record = (id, pass, detail) => {
  results.push({ id, pass: !!pass, detail });
  console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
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
const daemonPids = () => psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${PORT}*' } | Select-Object ProcessId`).map((p) => p.ProcessId);
const fakeAgents = () => psJson(`Get-CimInstance Win32_Process | Where-Object { ($_.Name -eq 'claude.exe' -or $_.Name -eq 'omp.exe') -and $_.ExecutablePath -like '*sambl-knowledge-hygiene-e2e*' } | Select-Object ProcessId`);
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* already gone */ } };
const stopDaemon = () => { for (const pid of daemonPids()) killTree(pid); for (const p of fakeAgents()) killTree(p.ProcessId); };

/** A session that never exits on its own and does nothing: workers exist for their ids. */
const FAKE_AGENT = `use std::io::{BufRead, Write};
fn main() {
    let mut out = std::io::stdout();
    let _ = write!(out, "fake agent ready\\r\\n");
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        if line.is_err() { break; }
    }
    loop { std::thread::park(); }
}
`;
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_')));
function startDaemon() {
  const env = cleanEnv();
  const pathKey = Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH';
  env[pathKey] = `${FAKEBIN};C:\\Windows\\System32;${env[pathKey]}`;
  env.SAMBL_DATA_DIR = DATA;
  env.SAMBL_CLAUDE_BIN = path.join(FAKEBIN, 'claude.exe');
  env.SAMBL_WORKTREE_ROOT = WT_ROOT;
  const out = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
}
const snap = async () => (await fetch(`${DAEMON}/snapshot?full=1`)).json();
async function waitFor(label, fn, timeout = 20_000, every = 250) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try { last = await fn(); if (last) return last; } catch (error) { last = error; }
    await sleep(every);
  }
  throw new Error(`timed out waiting for ${label}${last instanceof Error ? `: ${last.message}` : ''}`);
}

/** Run the CLI against the test daemon. Returns { ok, out }. */
function sb(args, extraEnv = {}, input) {
  try {
    const out = execFileSync(path.join(BIN, 'sambl.exe'), args, { cwd: REPO, env: { ...cleanEnv(), SAMBL_DAEMON_URL: DAEMON, ...extraEnv }, encoding: 'utf8', input, stdio: [input == null ? 'ignore' : 'pipe', 'pipe', 'pipe'] });
    return { ok: true, out: out.trim() };
  } catch (error) {
    return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() };
  }
}
async function rpc(params) {
  const res = await fetch(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json();
  return body.error ? { ok: false, out: JSON.stringify(body.error) } : { ok: true, out: JSON.stringify(body.result) };
}
const git = (cwd, ...args) => execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();

function initRepo(dir, files) {
  mkdirSync(dir, { recursive: true });
  git(dir, 'init', '-q', '-b', 'main');
  git(dir, 'config', 'user.name', 'knowledge-hygiene-e2e');
  git(dir, 'config', 'user.email', 'knowledge-hygiene-e2e@example.invalid');
  git(dir, 'config', 'core.autocrlf', 'false');
  for (const [file, body] of Object.entries(files)) {
    mkdirSync(path.dirname(path.join(dir, file)), { recursive: true });
    writeFileSync(path.join(dir, file), body);
  }
  git(dir, 'add', '.');
  git(dir, 'commit', '-q', '-m', 'init');
}

// ---------------------------------------------------------------- setup
log(`scratch ${SCRATCH}, daemon ${DAEMON}, binaries from ${BIN_SRC}`);
stopDaemon();
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, WT_ROOT]) mkdirSync(dir, { recursive: true });
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'claude.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'claude.exe'), path.join(FAKEBIN, 'omp.exe'));
initRepo(REPO, { 'README.md': '# booking\n', 'verify/shots.cjs': '// screenshots\n' });

startDaemon();
await waitFor('daemon', async () => (await snap()).cursor !== undefined, 30_000);

const SETTINGS = { granularity: 'balanced', worker_assignment: 'fresh', start_policy: 'auto', worktree_policy: 'isolated', keep_completed_workers: false, agent_cli: 'claude', auto_accept_knowledge: true };
const made = sb(['plan', 'create', '--title', 'Booking home', '--root', REPO]);
const RUN = (made.out.match(/\b(run-\d+)\b/) ?? [])[1];
if (!RUN) throw new Error(`plan create: ${made.out}`);
for (const step of [
  { kind: 'run-set-settings', run_id: RUN, settings: SETTINGS },
  { kind: 'plan-add-stage', run_id: RUN, stage_kind: 'implementor', title: 'Type cards screenshots', spec: 'Screenshot the type_cards booking home.', after: null, as_proposed: false, parallel_group: null, repos: [] },
]) {
  const done = await rpc(step);
  if (!done.ok) throw new Error(`${step.kind}: ${done.out}`);
}
const worker = await waitFor('worker dispatched', async () => (await snap()).attempts.find((a) => a.run_id === RUN && a.status === 'running' && a.agent_id), 40_000);
const workerEnv = { SAMBL_RUN_ID: RUN, SAMBL_AGENT_ID: worker.agent_id, SAMBL_ATTEMPT_ID: worker.id };
// Notes share at most two words ("note", "remember"): not duplicates of each other.
const WORDS = ['alpha', 'bravo', 'charlie', 'delta', 'echo', 'foxtrot', 'golf', 'hotel', 'india', 'juliett', 'kilo', 'lima', 'mike',
  'november', 'oscar', 'papa', 'quebec', 'romeo', 'sierra', 'tango', 'uniform', 'victor', 'whiskey', 'xray', 'yankee', 'zulu', 'amber'];
const addNote = (n) => kn(['add', '--section', 'other', '--title', `Note ${WORDS[n - 1]}`, '--body', `remember ${WORDS[n - 1]}`]);
const sizeItem = async () => (await snap()).attention.find((item) => item.kind === 'knowledge-size');
const kn = (args, input) => sb(['workspace', 'knowledge', ...args, '--root', REPO], {}, input);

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
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const base = `http://127.0.0.1:${server.address().port}/?daemon=${DAEMON}`;
const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
const context = await browser.newContext({ reducedMotion: 'reduce', viewport: { width: 1360, height: 900 } });
const page = await context.newPage();
const errors = [];
page.on('pageerror', (error) => errors.push(error.message));
page.on('console', (message) => { if (message.type() === 'error' && !/Failed to load resource|ERR_CONNECTION_REFUSED|net::ERR/.test(message.text())) errors.push(`console: ${message.text()}`); });
const shot = (name, selector) => (selector ? page.locator(selector).first() : page).screenshot({ path: path.join(outDir, `${name}.png`) });
/** Run one check group; a thrown error records a failure with a screenshot and continues. */
async function step(id, fn) {
  try { await fn(); } catch (error) {
    record(id, false, `error: ${error.message.split('\n')[0]}`);
    try { await shot(`fail-${id}`); } catch { /* browser gone */ }
  }
}
async function openNeeds() {
  if (!(await page.locator('.needs-drawer, [role="dialog"].needs').count())) await page.locator('.need-pill:visible').first().click();
}

let home;
let held;
try {
  await page.goto(base);
  await page.waitForSelector('.side');

  // ------------------------------------------------------------ 1. size warning
  await step('size-warning', async () => {
    const homeEntry = fixture('kn-77741');
    const added = kn(['add', '--section', 'screenshots', '--title', homeEntry.title, '--body', '-'], homeEntry.body);
    if (!added.ok) throw new Error(`add kn-77741: ${added.out}`);
    for (let n = 1; n <= 24; n++) {
      const note = addNote(n);
      if (!note.ok) throw new Error(`add note ${n}: ${note.out}`);
    }
    const under = await sizeItem();
    const last = addNote(25);
    const item = await waitFor('knowledge-size item', sizeItem, 10_000);
    home = (await snap()).knowledge.find((entry) => entry.title === homeEntry.title);
    record('size-warning', !under && last.ok && /26 active entries/.test(item.label) && /a worker brief holds 6,000 characters/.test(item.label) && /knowledge lint/.test(item.label),
      `at 25 entries: ${under ? 'raised' : 'none'}; at 26: "${item.label}"`);
    await page.reload();
    await page.waitForSelector('.side');
    await openNeeds();
    const card = page.locator('.need-card[data-attention-kind="knowledge-size"]');
    await card.waitFor({ timeout: 10_000 });
    const buttons = (await card.locator('button').allTextContents()).map((text) => text.trim());
    await shot('01-size-warning-card', '.need-card[data-attention-kind="knowledge-size"]');
    record('size-warning-card', buttons.join(',') === 'Open knowledge,Dismiss' && /lint/.test(await card.textContent()), `buttons ${JSON.stringify(buttons)}`);
  });

  // ------------------------------------------------------------ 2. duplicate hint under auto-accept
  await step('duplicate-held', async () => {
    const twin = fixture('kn-77723');
    const proposed = sb(['workspace', 'knowledge', 'propose', '--section', 'screenshots', '--title', twin.title, '--body', '-', '--reason', 'Had to find the dev override; took the screenshots.', '--command', 'node verify/shots.cjs'], workerEnv, twin.body);
    writeFileSync(path.join(outDir, 'propose-duplicate.txt'), `${proposed.out}\n`);
    const s = await snap();
    held = (s.knowledge_proposals ?? []).find((p) => p.title === twin.title);
    record('duplicate-held', proposed.ok && held?.status === 'pending' && (held.possible_duplicates ?? []).includes(home?.id)
      && proposed.out.includes(`Possible duplicate of ${home?.id} "${home?.title}"`) && proposed.out.includes(`--replace ${home?.id}`)
      && proposed.out.includes('Not auto-accepted') && /The body is 1,084 characters/.test(proposed.out),
      `${held?.id} ${held?.status}, possible_duplicates ${JSON.stringify(held?.possible_duplicates)}; sambl printed: ${proposed.out.replace(/\n/g, ' | ')}`);
    const pending = kn(['show', '--pending']);
    record('show-pending', pending.out.includes(`possible duplicate of: ${home?.id} "${home?.title}"`), pending.out.split('\n').filter((line) => /possible duplicate/.test(line)).join(' | ') || pending.out);
    const crlf = fixture('kn-77908');
    const unrelated = sb(['workspace', 'knowledge', 'propose', '--section', 'other', '--title', crlf.title, '--body', '-', '--reason', 'git diff showed the whole file.'], workerEnv, crlf.body);
    record('unrelated-auto-accepted', unrelated.ok && /auto-accepted as kn-/.test(unrelated.out) && !/Possible duplicate/.test(unrelated.out), unrelated.out.replace(/\n/g, ' | '));
  });

  await step('ui-proposal-card', async () => {
    await page.keyboard.press('Escape');
    await page.locator('.side button.ws-knowledge').first().click();
    const card = page.locator(`.knowledge-dialog [data-proposal="${held.id}"]`);
    await card.waitFor({ timeout: 10_000 });
    const note = await card.locator('.kn-duplicates').textContent();
    await shot('02-proposal-possible-duplicate', `.knowledge-dialog [data-proposal="${held.id}"]`);
    record('ui-proposal-card', note.includes('Possible duplicate of') && note.includes(home.id) && note.includes(home.title), note.trim());
    await page.keyboard.press('Escape');
  });

  // ------------------------------------------------------------ 3. lint
  await step('lint', async () => {
    const text = kn(['lint']);
    writeFileSync(path.join(outDir, 'lint.txt'), `${text.out}\n`);
    const json = JSON.parse(kn(['lint', '--json']).out);
    record('lint', text.ok && /^Knowledge lint for booking: 27 active entries/.test(text.out) && json.active === 27 && json.open_plans === 1
      && json.long.some((item) => item.id === home.id) && json.duplicates.length === 0,
      `active ${json.active}, long ${json.long.map((i) => i.id)}, groups ${json.duplicates.length}, never_full ${json.never_full.length} of ${json.briefs} brief(s)`);
  });

  // ------------------------------------------------------------ 4. accept prints the note, lint groups them
  await step('accept-note', async () => {
    const accepted = kn(['accept', held.id]);
    const json = JSON.parse(kn(['lint', '--json']).out);
    const twin = (await snap()).knowledge.find((entry) => entry.title === held.title);
    const grouped = json.duplicates.some((group) => group.entries.map((e) => e.id).sort().join() === [home.id, twin?.id].sort().join());
    record('accept-note', accepted.ok && accepted.out.includes(`It may duplicate ${home.id} "${home.title}"`) && grouped,
      `accept printed: ${accepted.out.replace(/\n/g, ' | ')}; lint groups ${JSON.stringify(json.duplicates.map((g) => [g.similarity_pct, g.entries.map((e) => e.id)]))}`);
  });

  // ------------------------------------------------------------ 5. dismiss, then clear
  await step('dismiss-and-clear', async () => {
    await page.reload();
    await page.waitForSelector('.side');
    await openNeeds();
    const card = page.locator('.need-card[data-attention-kind="knowledge-size"]');
    await card.locator('button:has-text("Dismiss")').click();
    const dismissed = await waitFor('dismissed', async () => (await sizeItem())?.dismissed, 10_000);
    addNote(26);
    const still = await sizeItem();
    const ids = (await snap()).knowledge.filter((entry) => entry.status === 'active' && /^Note /.test(entry.title)).map((entry) => entry.id);
    for (const id of ids.slice(0, 5)) kn(['retire', id]);
    const cleared = await waitFor('cleared', async () => !(await sizeItem()), 10_000).catch(() => false);
    record('dismiss-and-clear', !!dismissed && /29 active entries/.test(still?.label ?? '') && !!still?.dismissed && cleared,
      `dismissed by ${dismissed?.by}; after one more entry: "${still?.label}" dismissed=${!!still?.dismissed}; after retiring 5: ${cleared ? 'cleared' : 'still up'}`);
  });
} catch (error) {
  record('script', false, error.stack ?? String(error));
} finally {
  record('no-page-errors', errors.length === 0, errors.join('; ') || 'no page or console errors');
  writeFileSync(path.join(outDir, 'results.json'), JSON.stringify({ port: PORT, results, errors }, null, 2));
  await browser.close().catch(() => {});
  server.close();
  stopDaemon();
}
const failed = results.filter((r) => !r.pass);
console.log(`${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
