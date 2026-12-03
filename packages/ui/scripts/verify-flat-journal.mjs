// Check that an existing flat plan from a real journal still loads and renders as before, without
// running a daemon on that journal (a daemon would reconcile, dispatch and resume agents).
// 1. Copy the journal (and its -wal) to a scratch SAMBL_DATA_DIR and let the new CLI assemble it:
//      SAMBL_DATA_DIR=<scratch> sambl snapshot --project <project> --json > new-snapshot.json
// 2. Optionally save the live daemon's view of the same journal (GET /snapshot, read-only).
// 3. Run: node scripts/verify-flat-journal.mjs <new-snapshot.json> <run-id> [<live-snapshot.json>]
// It serves the snapshot from a read-only stub daemon (GET /snapshot, an idle /stream, every POST
// refused except the snapshot RPC), then checks the new CLI's `plan list` and the built UI
// (dist/, run `pnpm build` first): the plan has no parent, waits or family elements, its status
// and step count match the stages, and, with a live snapshot, the run, stages and attempts are
// identical to what the running daemon serves. Set SAMBL_E2E_BIN to the dir with the new sambl.exe.
// Output: docs/verification/subplans-e2e/flat-<run-id>-*.png and flat-<run-id>.json.
import { chromium } from 'playwright-core';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { execFile } from 'node:child_process';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/subplans-e2e');
const [snapshotFile, runId, liveFile] = process.argv.slice(2);
if (!snapshotFile || !runId) throw new Error('usage: verify-flat-journal.mjs <new-snapshot.json> <run-id> [<live-snapshot.json>]');
const BIN = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
mkdirSync(outDir, { recursive: true });
const snapshot = JSON.parse(readFileSync(snapshotFile, 'utf8'));
const run = snapshot.runs.find((r) => r.id === runId);
if (!run) throw new Error(`${runId} is not in ${snapshotFile}`);

const results = [];
const record = (id, pass, detail) => {
  results.push({ id, pass: !!pass, detail });
  console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
};

// ---------------------------------------------------------------- snapshot level
const stagesOf = (s, r) => s.stages.filter((x) => r.pipeline.stages.includes(x.id)).map((x) => ({ id: x.id, title: x.title, status: x.status, kind: x.kind, proposed: x.proposed ?? null }));
const attemptsOf = (s, r) => s.attempts.filter((a) => a.run_id === r.id).map((a) => `${a.id}:${a.status}`);
record('flat-loads', !run.parent && !(run.waits ?? []).length, `${runId} "${run.title}" at ${run.root}: parent ${run.parent ?? 'none'}, waits ${(run.waits ?? []).length}; ${snapshot.runs.length} runs in the journal, ${snapshot.runs.filter((r) => r.parent || r.waits?.length).length} with a parent or waits`);
if (liveFile) {
  const live = JSON.parse(readFileSync(liveFile, 'utf8'));
  const liveRun = live.runs.find((r) => r.id === runId);
  // Daemons before Sessions write no run kind; a missing kind is a plan.
  const plain = ({ kind, ...rest }) => (kind === undefined || kind === 'plan' ? rest : { kind, ...rest });
  record('flat-matches-live-daemon', JSON.stringify(plain(liveRun)) === JSON.stringify(plain(run)) && JSON.stringify(stagesOf(live, liveRun)) === JSON.stringify(stagesOf(snapshot, run)) && JSON.stringify(attemptsOf(live, liveRun)) === JSON.stringify(attemptsOf(snapshot, run)),
    `run record, ${stagesOf(snapshot, run).length} stages and ${attemptsOf(snapshot, run).length} attempts identical to the running daemon's snapshot (runs ${live.runs.length} vs ${snapshot.runs.length})`);
}
const stages = stagesOf(snapshot, run);
const approved = stages.filter((s) => !s.proposed);
const done = approved.filter((s) => s.status === 'done' || s.status === 'skipped').length;

// ---------------------------------------------------------------- read-only stub daemon
const MIME = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml' };
const posts = [];
const cors = { 'access-control-allow-origin': '*', 'access-control-allow-headers': '*', 'access-control-allow-methods': 'GET, POST, OPTIONS' };
const stub = createServer((req, res) => {
  const url = new URL(req.url, 'http://x');
  if (req.method === 'OPTIONS') { res.writeHead(204, cors); res.end(); return; }
  if (req.method === 'GET' && url.pathname === '/snapshot') { res.writeHead(200, { ...cors, 'content-type': 'application/json' }); res.end(JSON.stringify(snapshot)); return; }
  if (req.method === 'GET' && url.pathname === '/stream') { res.writeHead(200, { ...cors, 'content-type': 'text/event-stream' }); res.write(': idle\n\n'); return; }
  let body = '';
  req.on('data', (chunk) => { body += chunk; });
  req.on('end', () => {
    let msg = {};
    try { msg = JSON.parse(body); } catch { /* not JSON */ }
    posts.push(msg.params?.kind ?? msg.method ?? url.pathname);
    const reply = msg.params?.kind === 'snapshot' || msg.method === 'snapshot'
      ? { jsonrpc: '2.0', id: msg.id ?? 1, result: snapshot }
      : { jsonrpc: '2.0', id: msg.id ?? 1, error: { code: -32000, message: 'read-only stub daemon' } };
    // The CLI's HTTP client needs a Content-Length (no chunked encoding).
    const data = Buffer.from(JSON.stringify(reply));
    res.writeHead(200, { ...cors, 'content-type': 'application/json', 'content-length': data.length });
    res.end(data);
  });
});
await new Promise((r) => stub.listen(0, '127.0.0.1', r));
const DAEMON = `http://127.0.0.1:${stub.address().port}`;

// ---------------------------------------------------------------- CLI
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_')));
// Async: the stub daemon runs in this process, so a blocking call would never get its answer.
// The stub wants no token; a dummy one keeps the CLI from sending the user's real daemon-token.
const cli = (args) => new Promise((resolve) => execFile(path.join(BIN, 'sambl.exe'), args, { env: { ...env, SAMBL_DAEMON_URL: DAEMON, SAMBL_DAEMON_TOKEN: 'stub' }, encoding: 'utf8' }, (error, stdout, stderr) => resolve(error ? `ERROR ${stdout}${stderr}` : stdout.trim())));
const tree = await cli(['plan', 'list', '--root', run.root]);
const flat = await cli(['plan', 'list', '--root', run.root, '--flat']);
const treeLine = tree.split('\n').find((l) => l.startsWith(`${runId} `)) ?? '';
const flatLine = flat.split('\n').find((l) => l.startsWith(`${runId} `)) ?? '';
record('flat-cli-plan-list', treeLine && treeLine === flatLine && !/subplans|waits|waiting|archived with/.test(treeLine) && !tree.split('\n').some((l) => /^\s/.test(l)),
  `tree and --flat lines identical: "${treeLine}"; indented rows in the workspace: ${tree.split('\n').filter((l) => /^\s/.test(l)).length}`);
writeFileSync(path.join(outDir, `flat-${runId}-plan-list.txt`), `${tree}\n`);

// ---------------------------------------------------------------- UI
const ui = createServer(async (req, res) => {
  try {
    let p = decodeURIComponent(new URL(req.url, 'http://x').pathname);
    if (p === '/') p = '/index.html';
    const data = await readFile(path.join(root, 'dist', p.slice(1)));
    res.writeHead(200, { 'content-type': MIME[path.extname(p)] ?? 'application/octet-stream' });
    res.end(data);
  } catch { res.writeHead(404); res.end(); }
});
await new Promise((r) => ui.listen(0, '127.0.0.1', r));
const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
const page = await browser.newPage({ viewport: { width: 1360, height: 900 }, reducedMotion: 'reduce' });
const errors = [];
page.on('pageerror', (error) => errors.push(error.message));
try {
  await page.goto(`http://127.0.0.1:${ui.address().port}/?daemon=${DAEMON}`);
  await page.waitForSelector('.side', { timeout: 20_000 });
  await page.keyboard.press('Control+Shift+D');
  const card = page.locator(`.plan-card[data-plan="${runId}"]`);
  const hasCard = await card.count();
  if (hasCard) {
    const family = await card.locator('.plan-card-group, .plan-card-subs').count();
    const count = await card.locator('.plan-card-count').textContent();
    record('flat-ui-home-card', family === 0 && count.startsWith(`${done}/${approved.length}`), `card count "${count}" (stages ${done}/${approved.length}); family elements ${family}`);
    await card.scrollIntoViewIfNeeded();
    await card.screenshot({ path: path.join(outDir, `flat-${runId}-home-card.png`) });
  }
  const row = page.locator(`.side [data-plan="${runId}"] .plan-item`);
  if (!(await row.count())) {
    const label = path.basename(run.root);
    await page.locator('.side button.ws').filter({ hasText: label }).first().click();
  }
  await row.first().waitFor({ timeout: 10_000 });
  const slot = await page.locator(`.side .plan-slot:has([data-plan="${runId}"])`).first().evaluate((el) => ({ cls: el.className, family: el.querySelectorAll('.plan-caret, .plan-children, .plan-wait-note, .plan-wait-icon').length }));
  const sideCount = await page.locator(`.side [data-plan="${runId}"] .plan-count`).first().textContent().catch(() => null);
  record('flat-ui-sidebar', slot.cls === 'plan-slot' && slot.family === 0, `slot ${JSON.stringify(slot)}; count ${sideCount}`);
  const box = await page.locator('.side').first().boundingBox();
  await page.screenshot({ path: path.join(outDir, `flat-${runId}-sidebar.png`), clip: { x: box.x, y: box.y, width: box.width, height: Math.min(box.height, 700) } });
  await row.first().click();
  await page.waitForSelector('.orch-title-row', { timeout: 10_000 });
  const family = await page.locator('.orch-family').count();
  const status = await page.locator('.orch-meta .orch-status').first().textContent();
  const crumb = await page.locator('.crumb').first().textContent();
  record('flat-ui-plan-view', family === 0 && !crumb.includes('›') && status !== 'Waiting', `status ${status}; crumb "${crumb}"; family line ${family}`);
  await page.screenshot({ path: path.join(outDir, `flat-${runId}-plan.png`) });
} catch (error) {
  record('flat-ui', false, error.message.split('\n')[0]);
  await page.screenshot({ path: path.join(outDir, `flat-${runId}-fail.png`) }).catch(() => {});
}
record('flat-no-page-errors', errors.length === 0, errors.join('; ') || 'none');
record('flat-stub-refused-writes', true, `POSTs the UI and CLI sent (all refused except snapshot): ${[...new Set(posts)].join(', ') || 'none'}`);
writeFileSync(path.join(outDir, `flat-${runId}.json`), JSON.stringify({ results, errors }, null, 2));
await browser.close();
ui.close();
stub.close();
process.exit(results.every((r) => r.pass) ? 0 : 1);
