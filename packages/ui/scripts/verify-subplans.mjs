// Screenshots and checks for subplans in the UI: the sidebar tree, Home's parent card, the
// Plan header of a waiting subplan, and the Plan settings parent / wait-for fields.
// Serves dist/ in demo mode ("Acme Admin" with three subplans, "Admin UI" waiting for
// "Admin API"); run after `pnpm build`:
//   node scripts/verify-subplans.mjs
// Output: docs/verification/subplans/*.png and results.json (VERIFY_OUT=<dir> writes elsewhere).
import { chromium } from 'playwright-core';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { existsSync, mkdirSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/subplans');
mkdirSync(outDir, { recursive: true });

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
const base = `http://127.0.0.1:${server.address().port}/?demo=1`;

const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
const results = [];
const errors = [];
const record = (id, pass, detail) => {
  results.push({ id, pass, detail });
  console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
};

const page = await browser.newPage({ viewport: { width: 1360, height: 860 }, reducedMotion: 'reduce' });
page.on('pageerror', (e) => errors.push(`page: ${e.message}`));
page.on('console', (m) => { if (m.type() === 'error') errors.push(`console: ${m.text()}`); });
await page.goto(base);
await page.waitForSelector('.home .home-date', { timeout: 15000 });
const shot = (file, clip) => page.screenshot({ path: path.join(outDir, file), ...(clip ? { clip } : {}) });
const sidebarClip = async () => {
  const box = await page.locator('#sidebar').boundingBox();
  return { x: box.x, y: box.y, width: box.width, height: Math.min(box.height, 620) };
};

// Home: one card for the parent with its combined progress and subplans; flat plans unchanged.
{
  const card = page.locator('.plan-card[data-plan="run-220"]');
  await card.waitFor();
  const count = await card.locator('.plan-card-count').textContent();
  const group = await card.locator('.plan-card-group').textContent();
  const subs = await card.locator('.plan-card-sub').evaluateAll((items) => items.map((item) => `${item.querySelector('.plan-card-sub-t').textContent}: ${item.querySelector('.plan-card-sub-s').textContent}`));
  const childCards = await page.locator('.plan-card[data-plan="run-221"], .plan-card[data-plan="run-222"], .plan-card[data-plan="run-223"]').count();
  record('home-parent-card', count === '2/7 · 29%' && group === '3 subplans · 1 running · 1 waiting · 1 ready' && childCards === 0,
    `count ${count}; ${group}; ${subs.join(', ')}; separate child cards ${childCards}`);
  record('home-waiting-child', subs.includes('Admin UI: Waiting for Admin API'), subs.join(', '));
  const flat = await page.locator('.plan-card[data-plan="run-213"] .plan-card-group, .plan-card[data-plan="run-213"] .plan-card-subs').count();
  record('home-flat-unchanged', flat === 0, `flat card family elements: ${flat}`);
  await card.scrollIntoViewIfNeeded();
  const box = await card.boundingBox();
  await shot('home-parent-card.png', { x: box.x - 8, y: box.y - 8, width: box.width + 16, height: box.height + 16 });
  await shot('home.png');
}

// Sidebar: the parent with its three subplans nested, one waiting.
{
  await page.click('.ws:has-text("acme")');
  await page.waitForSelector('[role="group"][aria-label="Subplans of Acme Admin"]');
  const titles = await page.locator('.plans').last().locator('.plan-item .t').allTextContents();
  const parentCount = await page.locator('[data-plan="run-220"] .plan-count').textContent();
  const waitNote = await page.locator('.plan-wait-note').allTextContents();
  const waitIcon = await page.locator('[data-plan="run-222"] .plan-wait-icon').getAttribute('aria-label');
  record('sidebar-tree', titles.join('|') === 'Acme Admin|Admin API|Admin UI|Admin docs' && parentCount === '2/7',
    `${titles.join(' > ')}; parent ${parentCount}`);
  record('sidebar-waiting', waitNote.join('|') === 'Waiting for Admin API' && waitIcon === 'Waiting for Admin API. Its steps start when "Admin API" finishes.',
    `${waitNote.join('|')}; icon "${waitIcon}"`);
  const flatSlots = await page.locator('.plan-slot:has([data-plan="run-214"])').evaluate((slot) => ({ cls: slot.className, family: slot.querySelectorAll('.plan-caret, .plan-children, .plan-wait-note').length }));
  record('sidebar-flat-unchanged', flatSlots.cls === 'plan-slot' && flatSlots.family === 0, JSON.stringify(flatSlots));
  await shot('sidebar-tree.png', await sidebarClip());
}

// Plan view of the waiting subplan: the crumb, the family line, and its settings.
{
  await page.click('[data-plan="run-222"] .plan-item');
  await page.waitForSelector('.orch-family');
  const family = await page.locator('.orch-family').textContent();
  const status = await page.locator('.orch-meta .orch-status').textContent();
  const crumb = await page.locator('.crumb').textContent();
  record('plan-waiting-header', family.includes('Subplan of Acme Admin') && family.includes('Waiting for Admin API') && status === 'Waiting' && crumb.includes('Acme Admin›Admin UI'),
    `crumb "${crumb}"; status ${status}; ${family}`);
  await shot('plan-waiting-subplan.png');

  await page.click('.orch-settings-summary');
  await page.waitForSelector('.plan-settings [data-field$="-waits"]');
  const parentValue = await page.locator('.plan-settings [data-field$="-parent"] select').inputValue();
  const checked = await page.locator('.plan-settings .ps-check').evaluateAll((items) => items.map((item) => `${item.textContent}:${item.querySelector('input').checked}`));
  record('settings-family', parentValue === 'run-220' && checked.join('|') === 'Admin API:true|Admin docs:false', `parent ${parentValue}; ${checked.join(', ')}`);
  // The parent and wait-for fields, scrolled into view.
  await page.locator('.plan-settings [data-field$="-waits"]').scrollIntoViewIfNeeded();
  const top = await page.locator('.plan-settings [data-field$="-parent"]').boundingBox();
  const bottom = await page.locator('.plan-settings [data-field$="-waits"]').boundingBox();
  await shot('plan-settings-wait-for.png', { x: top.x - 16, y: top.y - 12, width: top.width + 32, height: bottom.y + bottom.height - top.y + 24 });

  // Clear the wait (demo mode applies it locally): the plan reads ready, the sidebar note goes.
  await page.click('.plan-settings button:has-text("Clear wait")');
  await page.waitForFunction(() => !document.querySelector('.plan-wait-note'));
  const after = await page.locator('.orch-meta .orch-status').textContent();
  record('settings-clear-wait', after === 'Ready', `status after clearing: ${after}`);

  // Wait for "Admin docs" again, until landed.
  await page.click('.plan-settings .ps-check:has-text("Admin docs") input');
  await page.waitForSelector('.plan-wait-note');
  await page.click('.plan-settings [data-field$="-waits"] button:has-text("Landed")');
  const note = await page.locator('.orch-family-wait').textContent();
  record('settings-set-wait', note === 'Waiting for Admin docs. Its steps start when "Admin docs" lands.', note);
  await page.keyboard.press('Escape');
}

// Collapsed parent in the sidebar.
{
  await page.click('[aria-label="Hide subplans of Acme Admin"]');
  const titles = await page.locator('.plans').last().locator('.plan-item .t').allTextContents();
  record('sidebar-collapse', titles.join('|') === 'Acme Admin', titles.join('|'));
  await page.click('[aria-label="Show subplans of Acme Admin"]');
}

record('no-errors', errors.length === 0, errors.join('; ') || 'no page or console errors');
writeFileSync(path.join(outDir, 'results.json'), JSON.stringify({ results, errors }, null, 2));
await browser.close();
server.close();
process.exit(results.every((r) => r.pass) ? 0 : 1);
