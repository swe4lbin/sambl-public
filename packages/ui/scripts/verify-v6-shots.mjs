// Demo-mode shots of the Overview, the Plan view and Terminals for the v6 restyle (run-185781), to put next to
// docs/mockups/v6/shots. Needs the Vite dev server on :5781 (`npx vite --port 5781 --strictPort` in packages/ui)
// and SHOTS=<dir>; with COMPARE=1 it also writes compare-*.png: the app on the left, the v6 mockup on the right.
import { chromium } from 'playwright-core';
import { existsSync, mkdirSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
const out = process.env.SHOTS;
if (!out) throw new Error('set SHOTS');
mkdirSync(out, { recursive: true });
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
page.on('pageerror', (e) => console.log('pageerror', e.message));
await page.goto('http://localhost:5781/?demo=1', { waitUntil: 'networkidle' });
await page.waitForSelector('.hc-home[data-open], .orch-head', { timeout: 90_000 });
await page.waitForTimeout(900);
await page.screenshot({ path: `${out}/01-overview.png` });
if (await page.$('.hc-home[data-open]')) { await page.keyboard.press('Escape'); await page.waitForTimeout(600); }
await page.waitForSelector('.orch-head');
await page.waitForTimeout(400);
await page.screenshot({ path: `${out}/02-plan.png` });
await page.keyboard.press('Control+2');
await page.waitForTimeout(900);
await page.screenshot({ path: `${out}/03-terminals.png` });

const mockups = new URL('../../../docs/mockups/v6/shots/', import.meta.url);
if (process.env.COMPARE && !existsSync(mockups)) {
  console.log('COMPARE: docs/mockups/v6/shots is not in this checkout (the public export leaves it out): no compare sheets');
} else if (process.env.COMPARE) {
  const sheet = await browser.newPage({ viewport: { width: 2904, height: 940 } });
  for (const name of ['01-overview', '02-plan', '03-terminals']) {
    const img = (file) => `data:image/png;base64,${readFileSync(file).toString('base64')}`;
    const cell = (label, src) => `<figure><figcaption>${label}</figcaption><img src="${src}"></figure>`;
    await sheet.setContent(`<style>body{margin:0;display:flex;gap:24px;background:#000;font:13px system-ui;color:#999}figure{margin:0}figcaption{height:28px;line-height:28px;padding-left:4px}img{display:block;width:1440px}</style>`
      + cell(`app (demo) · ${name}`, img(`${out}/${name}.png`)) + cell(`v6 mockup · ${name}`, img(fileURLToPath(new URL(`${name}.png`, mockups)))));
    await sheet.screenshot({ path: `${out}/compare-${name}.png`, fullPage: true });
  }
}
await browser.close();
