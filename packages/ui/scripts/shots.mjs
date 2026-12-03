// Visual proof: serve the production build, screenshot every view,
// fail on console errors. Run: `pnpm shots` (builds first via pre-shots).
import { chromium } from 'playwright-core';
import { spawn } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { closeOverview } from './lib/ui-e2e.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(here, '../shots');
const { mkdirSync } = await import('node:fs');
mkdirSync(outDir, { recursive: true });

// Static server for dist/ (no framework, no extra deps).
const { createServer } = await import('node:http');
const { readFile } = await import('node:fs/promises');
const MIME = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml' };
const server = createServer(async (req, res) => {
  try {
    let p = decodeURIComponent(new URL(req.url, 'http://x').pathname);
    if (p === '/') p = '/index.html';
    const data = await readFile(path.join(root, 'dist', p.slice(1)));
    res.writeHead(200, { 'content-type': MIME[path.extname(p)] ?? 'application/octet-stream' });
    res.end(data);
  } catch {
    res.writeHead(404);
    res.end();
  }
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const base = `http://127.0.0.1:${server.address().port}`;

const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
const errors = [];
page.on('pageerror', (e) => errors.push(`page: ${e.message}`));
page.on('console', (m) => {
  if (m.type() === 'error') errors.push(`console: ${m.text()}`);
});

// Clicking leaves the control :focus-visible, which reveals hover-only chrome
// (row actions) and a focus ring. Captures must show resting state.
const rest = async () => {
  await page.evaluate(() => {
    const el = document.activeElement;
    if (el instanceof HTMLElement) el.blur();
  });
  await page.mouse.move(1439, 899);
};

const shot = async (name) => {
  await rest();
  await page.waitForTimeout(400);
  await page.screenshot({ path: path.join(outDir, `${name}.png`) });
  console.log(`shot ${name}.png`);
};

await page.goto(base + (process.env.SAMBL_SHOTS_QUERY ?? '?demo=1'), { waitUntil: 'networkidle' });
// The UI opens on the Overview; Esc shows the Plan view behind it. Clicks,
// not shortcuts: those differ on macOS.
const overview = page.locator('.hc-home[data-open="true"]');
await overview.waitFor({ timeout: 10000 });
await shot('overview');

await closeOverview(page);
await page.waitForSelector('.orch', { timeout: 10000 });
await shot('orch');

await page.locator('.side .hc-ov').click();
await page.locator('.hc-head [data-tab="terminals"]').click();
await page.locator('.hc-terms').waitFor({ timeout: 10000 });
await shot('work');

// The needs-you inbox.
await page.locator('.sfoot-ib[aria-label="Briefs"]:visible').first().click();
await page.locator('.ib-row[data-brief]').first().waitFor({ timeout: 10000 });
await shot('brief');

await browser.close();
server.close();

if (errors.length) {
  console.error('console errors:\n' + errors.join('\n'));
  process.exit(1);
}
console.log('shots clean, no console errors');
