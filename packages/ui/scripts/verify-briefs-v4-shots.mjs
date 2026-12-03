// Demo-mode screenshots of the v4 brief cards and the Needs-you inbox (stage 169528). Copied in only while it runs.
import { chromium } from 'playwright-core';
import { mkdirSync } from 'node:fs';

const out = process.env.SHOTS;
if (!out) throw new Error('set SHOTS');
mkdirSync(out, { recursive: true });
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
page.on('pageerror', (error) => console.log('pageerror', error.message));
await page.goto('http://localhost:5781/?demo=1', { waitUntil: 'networkidle' });
await page.waitForSelector('.hc-home[data-open], .orch-head', { timeout: 60_000 });
await page.waitForTimeout(600);
const shot = (name) => page.screenshot({ path: `${out}/${name}.png` });

// The sidebar stays beside the Overview: its Briefs button opens the inbox (the header's pill shows only in the hamburger layout).
await page.click('.side .sfoot-ib[aria-label="Briefs"]');
await page.waitForSelector('.needs-drawer .ib-row');
await page.waitForTimeout(400);
await shot('inbox');

const rows = await page.$$eval('.needs-drawer .ib-row', (nodes) => nodes.map((node) => ({ brief: node.dataset.brief, attention: node.dataset.attention, kind: node.dataset.kind, text: node.textContent })));
console.log(JSON.stringify(rows, null, 1));
const open = async (selector, name) => {
  const row = await page.$(selector);
  if (!row) { console.log('no row', selector); return; }
  await row.click();
  await page.waitForTimeout(350);
  const card = await page.$('.needs-drawer .ib-detail');
  await card.screenshot({ path: `${out}/${name}.png` });
};
await open('.ib-row[data-brief="brief-demo-retry"]', 'card-choice-diff');
await open('.ib-row[data-brief="brief-demo-deploy"]', 'card-approval');
await open('.ib-row[data-brief="brief-demo-permission"]', 'card-permission');
await open('.ib-row[data-brief="brief-demo-shot"]', 'card-image-trail');
await open('.ib-row[data-brief="brief-demo-layout"]', 'card-text-html');
await open('.ib-row[data-attention="worker-stalled-att-demo-contract"]', 'card-stalled');
await open('.ib-row[data-attention="messages-waiting-pane-2"]', 'card-messages-waiting');
await open('.ib-row[data-attention="daemon-restarted-demo"]', 'card-daemon-restarted');
await open('.ib-row[data-brief="brief-demo-done"]', 'card-done-report');
// The lightbox and the keyboard: J moves, 1 picks.
await open('.ib-row[data-brief="brief-demo-shot"]', 'card-image-again');
await page.click('.needs-drawer .ib-detail .brief-image');
await page.waitForTimeout(300);
await shot('lightbox');
await page.keyboard.press('Escape');
await page.waitForTimeout(200);
await page.click('.ib-row[data-brief="brief-demo-layout"]');
await page.keyboard.press('j');
await page.waitForTimeout(250);
await shot('inbox-after-j');
// Expand the diff on the first card.
await page.click('.ib-row[data-brief="brief-demo-retry"]');
await page.click('.needs-drawer .ib-detail .brief-diff summary');
await page.waitForTimeout(250);
await (await page.$('.needs-drawer .ib-detail')).screenshot({ path: `${out}/card-diff-open.png` });
await browser.close();
