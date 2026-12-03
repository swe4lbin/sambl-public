// Browser check for the split bundle: Home, Plan (orchestrator terminal) and Terminals load, the
// terminals chunk (xterm, PaneView, Board) and the Settings/Brief chunks load on demand.
// Serves dist/; run after `pnpm build`:
//   node scripts/verify-bundle-split.mjs demo
//   node scripts/verify-bundle-split.mjs live http://127.0.0.1:<port>   (an isolated daemon, never :4499)
// Live mode expects at least one plan; the UI starts its orchestrator. It takes the daemon's token from
// SAMBL_E2E_DATA (the daemon's data dir) and serves the UI on 127.0.0.1:<SAMBL_E2E_UI_PORT, default
// daemon port + 100>; the daemon must list that origin in SAMBL_ALLOWED_ORIGINS (seed-redesign-3-live.mjs does).
// Checks, per mode:
//   - Home paints without the terminals chunk, also while that chunk is held back 1.5 s;
//   - a fast load never shows the loading note, a slow one shows it on Terminals, then the board;
//   - Plan shows the orchestrator slot, Terminals the board (live: real xterms, and the orchestrator
//     keeps the same xterm node from Plan to Terminals and back);
//   - SettingsModal and BriefDrawer chunks are fetched only when opened;
//   - no console or page errors.
// Output: results.json in VERIFY_OUT (default docs/verification/bundle-split).
import { chromium } from 'playwright-core';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { existsSync, mkdirSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { uiQuery } from './lib/daemon-auth.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const MODE = process.argv[2] === 'live' ? 'live' : 'demo';
const LIVE = MODE === 'live';
const DAEMON = process.argv[3] ?? '';
if (LIVE && !DAEMON) throw new Error('live mode needs a daemon URL');
if (LIVE && /:4499\b/.test(DAEMON)) throw new Error('refusing to drive the :4499 daemon');
if (LIVE && !process.env.SAMBL_E2E_DATA) throw new Error("live mode needs SAMBL_E2E_DATA=<the daemon's data dir> for its token");
const UI_PORT = LIVE ? Number(process.env.SAMBL_E2E_UI_PORT ?? Number(new URL(DAEMON).port) + 100) : 0;
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/bundle-split');
mkdirSync(outDir, { recursive: true });

let terminalsDelayMs = 0;
const MIME = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml' };
const server = createServer(async (req, res) => {
  try {
    let p = decodeURIComponent(new URL(req.url, 'http://x').pathname);
    if (p === '/') p = '/index.html';
    const data = await readFile(path.join(root, 'dist', p.slice(1)));
    if (/\/terminals-[^/]+\.js$/.test(p) && terminalsDelayMs) await new Promise((r) => setTimeout(r, terminalsDelayMs));
    res.writeHead(200, { 'content-type': MIME[path.extname(p)] ?? 'application/octet-stream' });
    res.end(data);
  } catch { res.writeHead(404); res.end(); }
});
await new Promise((r) => server.listen(UI_PORT, '127.0.0.1', r));
const url = `http://127.0.0.1:${server.address().port}/` + (LIVE ? `?daemon=${DAEMON}&${uiQuery(process.env.SAMBL_E2E_DATA)}` : '?demo=1');

const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
const results = [];
const record = (id, pass, detail) => {
  results.push({ id, pass: !!pass, detail });
  console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const mod = process.platform === 'darwin' ? 'Meta' : 'Control';

async function openPage() {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 }, reducedMotion: 'reduce' });
  const errors = [];
  const requests = [];
  page.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()); });
  page.on('pageerror', (e) => errors.push(String(e)));
  page.on('request', (r) => requests.push({ at: Date.now(), url: new URL(r.url()).pathname }));
  // Remember whether a loading note ever rendered, however briefly.
  await page.addInitScript(() => {
    window.__termLoadingSeen = false;
    new MutationObserver(() => {
      if (document.querySelector('.term-loading')) window.__termLoadingSeen = true;
    }).observe(document, { childList: true, subtree: true });
  });
  return { page, errors, requests };
}
const fetched = (requests, name) => requests.some((r) => new RegExp(`/assets/${name}-[^/]+\\.js$`).test(r.url));

// ---------------------------------------------------------------- fast load
{
  terminalsDelayMs = 0;
  const { page, errors, requests } = await openPage();
  await page.goto(url);
  await page.locator('main.home').waitFor({ timeout: 15_000 });
  record('home', true, 'Home rendered');
  await page.waitForFunction(() => !!document.querySelector('.board'), null, { timeout: 15_000 });
  record('terminals-chunk-prefetched', fetched(requests, 'terminals'), 'terminals chunk fetched in the background after Home painted');

  await page.keyboard.press(`${mod}+1`);
  await page.locator('.orch-slot:not([hidden])').waitFor({ timeout: 10_000 });
  const orch = page.locator('.orch-agent-terminal');
  if (LIVE) {
    await page.locator('.orch-agent-terminal .xterm').waitFor({ timeout: 30_000 });
    await page.evaluate(() => { document.querySelector('.orch-agent-terminal .term-host').dataset.probe = 'orch'; });
    record('plan', true, 'Plan shows the orchestrator xterm');
  } else {
    await orch.first().waitFor({ timeout: 10_000 }).catch(() => {});
    record('plan', await page.locator('.orch-slot:not([hidden]) .orch-agent-body').count() > 0, `Plan shows the orchestrator panel (${await orch.count()} terminal slot; demo has no xterm)`);
  }
  await page.screenshot({ path: path.join(outDir, `${MODE}-plan.png`) });

  await page.keyboard.press(`${mod}+2`);
  await page.locator('.board[data-v="work"]').waitFor({ timeout: 10_000 });
  const tiles = await page.locator('.board .tile').count();
  if (LIVE) {
    await page.locator('.board .tile .xterm').first().waitFor({ timeout: 30_000 });
    const sameNode = await page.evaluate(() => !!document.querySelector('.board .tile .term-host[data-probe="orch"]'));
    record('terminals', tiles > 0 && sameNode, `Terminals shows ${tiles} tile(s) with xterms; orchestrator xterm moved in as the same node: ${sameNode}`);
  } else {
    record('terminals', tiles > 0, `Terminals shows ${tiles} tile(s)`);
  }
  await page.screenshot({ path: path.join(outDir, `${MODE}-terminals.png`) });
  if (LIVE) {
    await page.keyboard.press(`${mod}+1`);
    await page.locator('.orch-agent-terminal .xterm').waitFor({ timeout: 10_000 });
    const back = await page.evaluate(() => !!document.querySelector('.orch-agent-terminal .term-host[data-probe="orch"]'));
    record('plan-again', back, `back in Plan, same orchestrator xterm node: ${back}`);
  }
  record('no-flash', !(await page.evaluate(() => window.__termLoadingSeen)), 'a fast load never rendered the loading note');

  const settingsBefore = fetched(requests, 'SettingsModal');
  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  await page.getByRole('dialog', { name: 'Settings' }).waitFor({ timeout: 10_000 });
  record('settings-on-demand', !settingsBefore && fetched(requests, 'SettingsModal'), `Settings chunk fetched only on open (before: ${settingsBefore})`);
  await page.keyboard.press('Escape');
  const briefBefore = fetched(requests, 'BriefDrawer');
  await page.getByRole('button', { name: 'Briefs' }).click();
  await page.locator('aside.drawer').waitFor({ timeout: 10_000 });
  record('brief-on-demand', !briefBefore && fetched(requests, 'BriefDrawer'), `Brief chunk fetched only on open (before: ${briefBefore})`);
  await page.keyboard.press('Escape');

  record('no-errors', errors.length === 0, errors.length ? errors.join(' | ') : 'no console or page errors');
  await page.close();
}

// ---------------------------------------------------------------- slow terminals chunk
{
  terminalsDelayMs = 1_500;
  const { page, errors, requests } = await openPage();
  const started = Date.now();
  await page.goto(url);
  await page.locator('main.home').waitFor({ timeout: 15_000 });
  const homeAt = Date.now() - started;
  const boardLoaded = await page.evaluate(() => !!document.querySelector('.board .tile, .board .board-empty:not(.term-loading)'));
  record('home-without-terminals', homeAt < terminalsDelayMs && !boardLoaded, `Home painted after ${homeAt} ms while the terminals chunk was still held back (board loaded: ${boardLoaded})`);
  await page.keyboard.press(`${mod}+2`);
  const note = await page.locator('.board .term-loading').waitFor({ timeout: 2_000 }).then(() => true, () => false);
  record('slow-load-note', note, 'Terminals shows "Loading terminals…" while the chunk is slow');
  await page.screenshot({ path: path.join(outDir, `${MODE}-terminals-loading.png`) });
  await page.locator('.board .tile').first().waitFor({ timeout: 15_000 });
  const gone = await page.locator('.term-loading').count() === 0;
  record('slow-load-done', gone && fetched(requests, 'terminals'), 'the board replaced the loading note once the chunk arrived');
  record('slow-no-errors', errors.length === 0, errors.length ? errors.join(' | ') : 'no console or page errors');
  await page.close();
}

await browser.close();
server.close();
writeFileSync(path.join(outDir, `${MODE}-results.json`), JSON.stringify(results, null, 2));
const failed = results.filter((r) => !r.pass);
console.log(`${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
