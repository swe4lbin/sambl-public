import { chromium } from 'playwright-core';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { mkdirSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
mkdirSync(path.join(root, 'shots'), { recursive: true });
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
const base = `http://127.0.0.1:${server.address().port}`;
const browser = await chromium.launch({ executablePath: 'C:/Program Files/Google/Chrome/Application/chrome.exe' });
const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
const errors = [];
page.on('pageerror', (e) => errors.push(`page: ${e.message}`));
page.on('console', (m) => { if (m.type() === 'error') errors.push(`console: ${m.text()}`); });
await page.goto(base + '?demo=1', { waitUntil: 'networkidle' });
await page.waitForSelector('.side, .board', { timeout: 10000 });
for (const [i, view] of ['orch', 'work'].entries()) {
  await page.locator('.top .seg button').nth(i).click();
  await page.waitForTimeout(500);
  await page.screenshot({ path: path.join(root, 'shots', `local-${view}.png`) });
  console.log(`shot local-${view}.png`);
}
await page.keyboard.press('Control+k');
await page.waitForTimeout(400);
await page.screenshot({ path: path.join(root, 'shots', 'local-pal.png') });
console.log('shot local-pal.png');
console.log(errors.length ? `ERRORS:\n${errors.join('\n')}` : 'NO-CONSOLE-ERRORS');
await browser.close();
server.close();
