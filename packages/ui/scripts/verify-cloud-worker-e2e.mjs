// End-to-end check of cloud workers (docs/adr/009-cloud-workers.md, build stage 6) against an
// isolated daemon in test mode (never :4499) and the fake `claude --cloud` (packages/test-fakes,
// fake_cloud.rs): no real cloud session, nothing leaves the machine. "GitHub" is a local bare repo
// carrying the fake origin marker; the script plays the cloud session itself by writing its status
// and result commits straight into that bare repo, as the daemon tests do (cloud_tests.rs).
// Run after `cargo build -p sambl-daemon -p sambl-cli -p sambl-test-fakes` and
// `pnpm --filter sambl-ui build`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> VERIFY_OUT=<dir> node scripts/verify-cloud-worker-e2e.mjs
// The fake agents come from the newest target/debug/build/sambl-test-fakes-*/out/fakebin (or
// SAMBL_E2E_FAKEBIN). Daemon on SAMBL_E2E_PORT (default 4791), scratch in a marked
// %TEMP%\sambl-cloud-worker-e2e (removed after a passing run). About 2 minutes. Checks:
//   - cloud workers on (CLI), the step composer offers the Local/Cloud chip and adds a cloud step;
//   - the push approval brief, answered Allow by the user, pushes sambl/cloud/<run>/<attempt> into
//     the fake origin and starts the fake session once, without SAMBL_/CLAUDE/ANTHROPIC variables;
//   - the step view shows the cloud attempt card: state, session link, branches, last status note;
//   - started/progress/ask status commits: progress reaches the step, the ask becomes a question
//     brief, and its answer reaches the session as a follow-up (the fake's inbox);
//   - a result commit and a done event: the result lands on the plan branch without .sambl-cloud/,
//     the intake passes, the step is Done and the card says done; nothing deleted the branches.
// Output: <VERIFY_OUT>/e2e-results.json, screenshots, daemon.log on failure.
import path from 'node:path';
import os from 'node:os';
import { fileURLToPath } from 'node:url';
import { copyFileSync, cpSync, existsSync, mkdirSync, openSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { execFileSync, spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { chromium } from 'playwright-core';
import { authFetch, freePort, uiQuery } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';
import { gotoClosed, closeOverview } from './lib/ui-e2e.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const repoRoot = path.resolve(root, '../..');
const DIST = path.resolve(root, 'dist');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/cloud-worker');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4791);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.join(repoRoot, 'target', 'debug'));
const SCRATCH = path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-cloud-worker-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const DATA = path.join(SCRATCH, 'data');
const WT_ROOT = path.join(SCRATCH, 'wt');
const REPO = path.join(SCRATCH, 'repo');
const ORIGIN = path.join(SCRATCH, 'origin.git');
const FREE_FILE = path.join(SCRATCH, 'free-bytes.txt');
const DAEMON_LOG = path.join(SCRATCH, 'daemon.log');
const UI_ORIGIN = `http://127.0.0.1:${await freePort()}`;
const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
// cloud_push::FAKE_ORIGIN_FILE / FAKE_ORIGIN_MARKER and cloud_push::EMPTY_TREE.
const FAKE_ORIGIN_FILE = 'sambl-fake-origin';
const FAKE_ORIGIN_MARKER = 'sambl-test-fake-origin-marker:1';
const EMPTY_TREE = '4b825dc642cb6eb9a060e54bf8d69288fbee4904';
mkdirSync(outDir, { recursive: true });
if (!existsSync(path.join(DIST, 'index.html'))) throw new Error(`no UI build at ${DIST}: run pnpm --filter sambl-ui build first`);

const results = [];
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
const fakeProcesses = () => psJson(`Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -like '${FAKEBIN.replaceAll("'", "''")}*' } | Select-Object ProcessId`);
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_') && !key.startsWith('CLAUDE_CODE') && key !== 'CLAUDECODE'));
async function waitFor(label, fn, timeout = 30_000, every = 500) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try { last = await fn(); if (last) return last; } catch (error) { last = error; }
    await sleep(every);
  }
  throw new Error(`timed out waiting for ${label}${last instanceof Error ? `: ${last.message}` : ''}`);
}
const snap = async () => (await authFetch(DATA)(`${DAEMON}/snapshot?full=1`)).json();
async function rpc(params) {
  const res = await authFetch(DATA)(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json();
  return body.error ? { ok: false, out: JSON.stringify(body.error) } : { ok: true, result: body.result, out: JSON.stringify(body.result) };
}
async function must(params) {
  const res = await rpc(params);
  if (!res.ok) throw new Error(`${params.kind}: ${res.out}`);
  return res.result;
}
function sb(args) {
  try {
    return { ok: true, out: execFileSync(path.join(BIN, 'sambl.exe'), args, { env: { ...cleanEnv(), SAMBL_DAEMON_URL: DAEMON, SAMBL_DATA_DIR: DATA }, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim() };
  } catch (error) {
    return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() };
  }
}
const mustSb = (args) => { const r = sb(args); if (!r.ok) throw new Error(`sambl ${args.join(' ')}: ${r.out}`); return r.out; };
const SESSION_ENV = { GIT_AUTHOR_NAME: 'cloud', GIT_AUTHOR_EMAIL: 'cloud@example.invalid', GIT_COMMITTER_NAME: 'cloud', GIT_COMMITTER_EMAIL: 'cloud@example.invalid' };
function git(dir, args, { env = {}, input } = {}) {
  return execFileSync('git', ['-C', dir, ...args], { encoding: 'utf8', env: { ...cleanEnv(), ...env }, input, stdio: ['pipe', 'pipe', 'pipe'] }).trim();
}
const tryGit = (dir, args) => { try { return git(dir, args); } catch { return ''; } };

/** The newest fake-agent folder a `cargo build -p sambl-test-fakes` made (claude.exe knows --cloud). */
function newestFakebin() {
  if (process.env.SAMBL_E2E_FAKEBIN) return process.env.SAMBL_E2E_FAKEBIN;
  const build = path.join(BIN_SRC, 'build');
  const found = readdirSync(build)
    .filter((dir) => dir.startsWith('sambl-test-fakes-'))
    .map((dir) => path.join(build, dir, 'out', 'fakebin'))
    .filter((dir) => existsSync(path.join(dir, 'claude.exe')))
    .sort((a, b) => statSync(path.join(b, 'claude.exe')).mtimeMs - statSync(path.join(a, 'claude.exe')).mtimeMs)[0];
  if (!found) throw new Error(`no fake agents under ${build}: run cargo build -p sambl-test-fakes`);
  return found;
}

// ---------------------------------------------------------------- the cloud session, played here
/** One status event: an empty-tree commit on top of the status branch, straight into the origin. */
function pushStatus(statusBranch, message) {
  const ref = `refs/heads/${statusBranch}`;
  const parent = tryGit(ORIGIN, ['rev-parse', '-q', '--verify', ref]);
  const commit = git(ORIGIN, ['commit-tree', EMPTY_TREE, ...(parent ? ['-p', parent] : []), '-F', '-'], { env: SESSION_ENV, input: message });
  git(ORIGIN, ['update-ref', ref, commit]);
  return commit;
}
/** A result commit on top of `parent` with `files` written, as the `-result` branch. */
function pushResult(resultBranch, parent, files) {
  const index = path.join(SCRATCH, 'result.index');
  rmSync(index, { force: true });
  const env = { ...SESSION_ENV, GIT_INDEX_FILE: index };
  git(ORIGIN, ['read-tree', parent], { env });
  for (const [file, text] of Object.entries(files)) {
    const blob = git(ORIGIN, ['hash-object', '-w', '--stdin'], { env, input: text });
    git(ORIGIN, ['update-index', '--add', '--cacheinfo', `100644,${blob},${file}`], { env });
  }
  const tree = git(ORIGIN, ['write-tree'], { env });
  const commit = git(ORIGIN, ['commit-tree', tree, '-p', parent, '-m', 'cloud work: add the greeting'], { env });
  git(ORIGIN, ['update-ref', `refs/heads/${resultBranch}`, commit]);
  return commit;
}
const inbox = () => (existsSync(path.join(ORIGIN, 'sambl-fake-cloud-inbox.txt')) ? readFileSync(path.join(ORIGIN, 'sambl-fake-cloud-inbox.txt'), 'utf8') : '');
const starts = () => (existsSync(path.join(ORIGIN, 'sambl-fake-cloud-starts.txt')) ? readFileSync(path.join(ORIGIN, 'sambl-fake-cloud-starts.txt'), 'utf8').split('\n').filter(Boolean) : []);

// ---------------------------------------------------------------- static UI
const MIME = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml', '.png': 'image/png', '.webmanifest': 'application/manifest+json', '.json': 'application/json' };
const server = createServer(async (req, res) => {
  let p = decodeURIComponent(new URL(req.url, 'http://x').pathname);
  if (p === '/' || !path.extname(p)) p = '/index.html';
  try {
    const data = await readFile(path.join(DIST, p.slice(1)));
    res.writeHead(200, { 'content-type': MIME[path.extname(p)] ?? 'application/octet-stream' });
    res.end(data);
  } catch { res.writeHead(404); res.end(); }
});
await new Promise((r) => server.listen(Number(new URL(UI_ORIGIN).port), '127.0.0.1', r));

// ---------------------------------------------------------------- setup
log(`scratch ${SCRATCH}, daemon ${DAEMON}, ui ${UI_ORIGIN}, binaries from ${BIN_SRC}`);
stopDaemon();
for (const p of existsSync(FAKEBIN) ? fakeProcesses() : []) killTree(p.ProcessId);
await sleep(300);
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, WT_ROOT]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
const fakeSrc = newestFakebin();
cpSync(fakeSrc, FAKEBIN, { recursive: true });
// Plenty of room for the plan checkout the landing makes, whatever C: has free.
writeFileSync(FREE_FILE, String(500 * 2 ** 30));

// The fake GitHub: a bare repo with the marker, and the workspace repo with it as origin.
execFileSync('git', ['init', '-q', '--bare', '-b', 'main', ORIGIN]);
writeFileSync(path.join(ORIGIN, FAKE_ORIGIN_FILE), FAKE_ORIGIN_MARKER);
mkdirSync(REPO, { recursive: true });
git(REPO, ['init', '-q', '-b', 'main']);
writeFileSync(path.join(REPO, 'README.md'), '# cloud worker e2e\n');
git(REPO, ['add', '-A']);
git(REPO, ['-c', 'user.name=e2e', '-c', 'user.email=e2e@example.invalid', 'commit', '-qm', 'init']);
git(REPO, ['remote', 'add', 'origin', ORIGIN]);
git(REPO, ['push', '-q', 'origin', 'main']);
git(REPO, ['fetch', '-q', 'origin']);

{
  const env = cleanEnv();
  const pathKey = Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH';
  env[pathKey] = `${FAKEBIN};C:\\Windows\\System32;${env[pathKey]}`;
  Object.assign(env, {
    SAMBL_DATA_DIR: DATA, SAMBL_WORKTREE_ROOT: WT_ROOT, SAMBL_ALLOWED_ORIGINS: UI_ORIGIN,
    // Test mode: agent CLIs by bare name launch the fakes (the cloud launcher too); only a fake
    // origin is pushed to or started from.
    SAMBL_TEST_MODE: '1', SAMBL_TEST_FAKE_DIR: FAKEBIN, SAMBL_TEST_NAME: 'verify-cloud-worker-e2e',
    SAMBL_TEST_FREE_BYTES_FILE: FREE_FILE,
  });
  assertIsolatedDaemonEnv(env);
  const out = openSync(DAEMON_LOG, 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { cwd: REPO, env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
}
await waitFor('daemon', async () => (await snap()).cursor !== undefined, 30_000);

const browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
const pageErrors = [];
page.on('pageerror', (error) => pageErrors.push(String(error)));
const shot = (name) => page.screenshot({ path: path.join(outDir, `${name}.png`) });
const uiUrl = `${UI_ORIGIN}/?daemon=${encodeURIComponent(DAEMON)}&${uiQuery(DATA)}`;

async function selectPlan(runId) {
  await closeOverview(page);
  const row = page.locator(`.side [data-plan="${runId}"]`);
  if (!(await row.count())) {
    await page.locator('.side button.ws').filter({ has: page.locator(`.t:text-is("${path.basename(REPO)}")`) }).first().click();
    await row.first().waitFor({ timeout: 10_000 });
  }
  // Its hover-only row actions may sit over the row: click the row itself.
  await page.locator(`.side [data-plan="${runId}"] .plan-item`).first().evaluate((el) => el.click());
  await page.waitForSelector('.orch-title-row', { timeout: 10_000 });
}
async function openStep(stageId) {
  const card = page.locator('section.sv-cloud-card');
  if (await card.count()) return card;
  await page.locator(`.gnode[data-step="${stageId}"]`).first().click();
  await card.first().waitFor({ timeout: 15_000 });
  return card;
}

let run;
let stage;
let attempt;
let cloud;
let failedOnce = false;
async function scenario(id, fn) {
  if (failedOnce) { record(id, false, 'skipped: an earlier scenario failed'); return; }
  log(`---- ${id}`);
  try { await fn(); } catch (error) {
    failedOnce = true;
    record(id, false, error.stack ?? String(error));
    try { await shot(`fail-${id}`); } catch { /* browser gone */ }
  }
}
const attemptNow = async () => (await snap()).attempts.find((a) => a.id === attempt.id);

try {
  await scenario('setup', async () => {
    mustSb(['settings', '--cloud-workers', 'on', '--cloud-poll-seconds', '10', '--auto-accept-claude-trust', 'on']);
    const settings = (await snap()).settings;
    await must({ kind: 'run-create', name: 'Cloud plan', root: REPO });
    run = (await snap()).runs.find((r) => r.title === 'Cloud plan');
    mustSb(['plan', 'settings', '--run', run.id, '--start-policy', 'auto', '--worktree-policy', 'isolated']);
    const s = await snap();
    record('setup', settings.cloud_workers?.enabled && settings.cloud_workers.poll_seconds === 10 && s.runs.find((r) => r.id === run.id)?.settings.worktree_policy === 'isolated',
      `cloud workers on (poll ${settings.cloud_workers?.poll_seconds} s), plan ${run.id} isolated with auto start; fakes from ${fakeSrc}`);
  });

  await scenario('ui-adds-a-cloud-step', async () => {
    await gotoClosed(page, uiUrl);
    await selectPlan(run.id);
    // An empty plan offers Add the first step; one with steps, the graph's Add step node.
    await page.locator('.gnode.gadd, button:has-text("Add the first step")').first().click();
    const form = page.locator('form[aria-label="New step"]');
    await form.waitFor({ timeout: 10_000 });
    const chip = form.locator('button[data-runs-on-picker]');
    await chip.waitFor({ timeout: 5_000 });
    const before = await chip.getAttribute('data-runs-on');
    await form.locator('input[aria-label="Step title"]').fill('Add a greeting');
    await chip.click();
    const after = await chip.getAttribute('data-runs-on');
    await form.locator('textarea[aria-label="Step specification"]').fill('Add greeting.txt saying hello.');
    await shot('01-composer-cloud-chip');
    await form.locator('button[type=submit]').click();
    stage = await waitFor('the new step', async () => {
      const s = await snap();
      const ids = s.runs.find((r) => r.id === run.id)?.pipeline?.stages ?? [];
      return s.stages.find((st) => ids.includes(st.id) && st.title === 'Add a greeting');
    }, 15_000);
    record('ui-adds-a-cloud-step', before === 'local' && after === 'cloud' && stage.runs_on === 'cloud',
      `the composer's chip went ${before} -> ${after}; step ${stage.id} runs_on=${stage.runs_on}`);
  });

  await scenario('approval-pushes-and-starts', async () => {
    const brief = await waitFor('the push approval brief', async () => (await snap()).briefs.find((b) => b.kind === 'approval' && b.from === 'daemon' && b.status === 'open'), 30_000);
    const waiting = (await snap()).attempts.find((a) => a.run_id === run.id && a.stage_id === stage.id);
    await must({ kind: 'brief-answer', brief_id: brief.id, answer: { action: 'allow' } });
    attempt = await waitFor('the cloud attempt running', async () => (await snap()).attempts.find((a) => a.run_id === run.id && a.stage_id === stage.id && a.status === 'running' && a.cloud?.session), 60_000);
    cloud = attempt.cloud;
    const pushed = tryGit(ORIGIN, ['rev-parse', `refs/heads/${cloud.branch}`]);
    const brief0 = tryGit(ORIGIN, ['show', `${cloud.branch}:.sambl-cloud/brief.md`]);
    const started = starts();
    record('approval-pushes-and-starts',
      waiting?.exit_reason?.startsWith('Waiting for cloud: waiting for your approval') && pushed === cloud.brief_commit && brief0.includes(cloud.status_branch)
        && started.length === 1 && started[0].split('\t')[2] === '-' && cloud.session.startsWith('session_fake') && cloud.url === `https://claude.ai/code/${cloud.session}`,
      `held "${waiting?.exit_reason?.slice(0, 90)}..."; Allow pushed ${cloud.branch} at ${pushed.slice(0, 8)} (brief commit), one start (${started.length}) with leaked vars "${started[0]?.split('\t')[2]}", session ${cloud.session}`);
  });

  await scenario('card-shows-the-session', async () => {
    const card = await openStep(stage.id);
    await page.locator('section.sv-cloud-card[data-cloud-state="running"]').waitFor({ timeout: 15_000 });
    const link = await card.locator('a[data-cloud-session-link]').getAttribute('href');
    const branches = await card.locator('li[data-cloud-branch]').evaluateAll((items) => items.map((li) => li.getAttribute('data-cloud-branch')));
    await shot('02-card-running');
    record('card-shows-the-session', link === cloud.url && [cloud.branch, cloud.result_branch, cloud.status_branch].every((b) => branches.includes(b)),
      `state running, link ${link}, branches ${branches.join(', ')}`);
  });

  await scenario('status-events-and-ask', async () => {
    pushStatus(cloud.status_branch, `started\n\nSambl-Event: started\nSambl-Session: ${cloud.session}\n`);
    pushStatus(cloud.status_branch, 'progress\n\nSambl-Event: progress\nSambl-Progress: 0.4\n');
    const progressed = await waitFor('progress applied', async () => {
      const s = await snap();
      const st = s.stages.find((x) => x.id === stage.id);
      return st && Math.abs(st.progress - 0.4) < 0.01 && s.attempts.find((a) => a.id === attempt.id)?.cloud?.status_note === 'progress 40%' ? st : null;
    }, 60_000);
    await page.locator('[data-cloud-note]').filter({ hasText: 'progress 40%' }).first().waitFor({ timeout: 15_000 });
    pushStatus(cloud.status_branch, 'Which greeting?\n\nThe spec says hello; the README is formal.\n\nSambl-Event: ask\nSambl-Choice: hello\nSambl-Choice: good day\n');
    const question = await waitFor('the question brief', async () => (await snap()).briefs.find((b) => b.attempt_id === attempt.id && b.kind === 'question' && b.status === 'open'), 60_000);
    await page.locator('section.sv-cloud-card[data-cloud-state="asking"]').waitFor({ timeout: 15_000 }).catch(() => {});
    const cardState = await page.locator('section.sv-cloud-card').first().getAttribute('data-cloud-state');
    await shot('03-card-asking');
    const choices = (question.blocks ?? []).find((b) => b.type === 'choice' || b.kind === 'choice' || b.options)?.options ?? [];
    record('status-events-and-ask', progressed && question.title === 'Which greeting?' && question.to === 'orchestrator' && choices.map((o) => o.label).join('|') === 'hello|good day',
      `progress 0.4 and note "progress 40%" shown; ask -> brief ${question.id} "${question.title}" to ${question.to} with choices ${choices.map((o) => o.label).join(', ')}; card state ${cardState}`);
    const good = choices.find((o) => o.label === 'good day');
    await must({ kind: 'brief-answer', brief_id: question.id, answer: { choice: good?.id ?? '2' } });
    const got = await waitFor('the answer in the session inbox', async () => inbox().split('\n').find((line) => line.startsWith(`${cloud.session}\t`) && line.includes('good day')), 60_000);
    record('answer-reaches-the-session', got.includes('good day'), `follow-up to ${cloud.session}: ${got.slice(0, 200)}`);
  });

  await scenario('result-lands-and-step-done', async () => {
    pushResult(cloud.result_branch, cloud.brief_commit, { 'greeting.txt': 'good day\n' });
    pushStatus(cloud.status_branch, 'Added greeting.txt\n\nAdded greeting.txt with the chosen greeting. Ran nothing else.\n\nSambl-Event: done\nSambl-Outcome: succeeded\n');
    const done = await waitFor('the step done', async () => {
      const s = await snap();
      const st = s.stages.find((x) => x.id === stage.id);
      return st?.status === 'done' ? s : null;
    }, 120_000, 1_000);
    const finished = done.attempts.find((a) => a.id === attempt.id);
    const planBranch = done.runs.find((r) => r.id === run.id)?.branches?.[0]?.plan_branch;
    const greeting = tryGit(REPO, ['show', `${planBranch}:greeting.txt`]);
    const files = tryGit(REPO, ['ls-tree', '-r', '--name-only', planBranch]).split('\n');
    const remote = tryGit(ORIGIN, ['for-each-ref', '--format=%(refname)', 'refs/heads/sambl/cloud/']).split('\n');
    const report = done.messages.filter((m) => m.run_id === run.id && m.message_type === 'worker_done').pop();
    record('result-lands-and-step-done',
      finished?.status === 'succeeded' && greeting === 'good day' && !files.some((f) => f.startsWith('.sambl-cloud/')) && [cloud.branch, cloud.result_branch, cloud.status_branch].every((b) => remote.includes(`refs/heads/${b}`))
        && report?.body.includes(`Landed on ${planBranch}`),
      `attempt ${finished?.status}; ${planBranch} has greeting.txt="${greeting}", files ${files.join(', ')}; remote branches kept: ${remote.join(', ')}; report: ${report?.body.split('\n').slice(-1)[0]?.slice(0, 200)}`);
    await page.locator('section.sv-cloud-card[data-cloud-state="done"]').waitFor({ timeout: 20_000 });
    const note = await page.locator('[data-cloud-note]').first().textContent();
    await shot('04-card-done');
    record('card-says-done', /done: Added greeting\.txt/.test(note ?? ''), `card state done, note "${note?.trim()}"`);
  });

  record('no-page-errors', pageErrors.length === 0, pageErrors.length ? pageErrors.join(' | ').slice(0, 500) : 'none');
} finally {
  await browser.close().catch(() => {});
  server.close();
  stopDaemon();
  for (const p of fakeProcesses()) killTree(p.ProcessId);
}

const failed = results.filter((r) => !r.pass);
writeFileSync(path.join(outDir, 'e2e-results.json'), `${JSON.stringify({ at: new Date().toISOString(), results }, null, 2)}\n`);
if (failed.length) {
  try { copyFileSync(DAEMON_LOG, path.join(outDir, 'daemon.log')); } catch { /* none */ }
  log(`scratch kept for a look: ${SCRATCH}`);
} else {
  await sleep(500);
  rmSync(SCRATCH, { recursive: true, force: true });
}
console.log(`${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
