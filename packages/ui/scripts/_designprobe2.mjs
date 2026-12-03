// One-shot verification probe: tab label/badge geometry on hover, sidebar row
// borders, single wordmark. Deleted after use.
import { chromium } from 'playwright-core';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createServer } from 'node:http';
import { readFile } from 'node:fs/promises';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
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
page.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()); });
await page.goto(base + '?demo=1', { waitUntil: 'networkidle' });
await page.waitForSelector('.seg', { timeout: 10000 });

const seg = await page.evaluate(() => {
  const s = document.querySelector('.seg');
  return {
    segWidth: Math.round(s.getBoundingClientRect().width),
    widths: [...s.querySelectorAll('button')].map((b) => Math.round(b.getBoundingClientRect().width * 10) / 10),
  };
});

const hover = [];
const count = await page.locator('.seg button').count();
for (let i = 0; i < count; i += 1) {
  const tab = page.locator('.seg button').nth(i);
  await tab.hover();
  hover.push(await tab.evaluate((b) => {
    const label = b.querySelector('.sl');
    const kbd = b.querySelector('.kbd');
    const lb = label.getBoundingClientRect();
    const kb = kbd.getBoundingClientRect();
    const bb = b.getBoundingClientRect();
    return {
      text: label.textContent,
      kbd: kbd.textContent,
      kbdOpacity: getComputedStyle(kbd).opacity,
      gapLabelToBadge: Math.round((kb.left - lb.right) * 10) / 10,
      overlapsLabel: !(kb.left >= lb.right - 0.5 || kb.right <= lb.left + 0.5),
      kbdInsideTab: kb.left >= bb.left - 0.5 && kb.right <= bb.right + 0.5,
      labelClipped: label.scrollWidth > label.clientWidth + 1,
    };
  }));
}

const chrome = await page.evaluate(() => {
  const bw = (el) => getComputedStyle(el).borderTopWidth;
  return {
    wsBorders: [...document.querySelectorAll('.ws')].map(bw),
    subBorders: [...document.querySelectorAll('.sub button')].map(bw),
    addBorder: getComputedStyle(document.querySelector('.add')).border,
    wordmarks: [...document.querySelectorAll('.tbrand, .brand')].map((el) => el.className),
    topBarReflow: document.querySelector('.seg').getBoundingClientRect().width,
  };
});

// Switching views must not reflow the fixed 4-up bar.
await page.locator('.seg button').nth(2).click();
await page.waitForTimeout(120);
const afterSwitch = await page.evaluate(() => Math.round(document.querySelector('.seg').getBoundingClientRect().width));

console.log(JSON.stringify({ seg, hover, chrome, afterSwitch, consoleErrors: errors }, null, 2));
await page.close();
await browser.close();
server.close();
process.exit(0);
