// Demo-mode screenshots of the v4 Checks lanes in the plan panel (stage 169476).
// From packages/ui with `npx vite --port 5781 --strictPort` running:
//   SHOTS=<dir> node scripts/verify-checks-v4-shots.mjs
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

// Open the demo plan that has checks (run-214): Esc leaves the Overview for its Plan view, the checks
// live under the plan panel's Checks tab.
const card = await page.$('.plan-card[data-plan="run-214"]');
if (card) await card.click(); else if (await page.$('.hc-home[data-open]')) await page.keyboard.press('Escape');
await page.waitForSelector('.orch-head', { timeout: 30_000 });
await page.click('#plan-tab-checks');
await page.waitForSelector('.checks .check-lane', { timeout: 30_000 });
await page.waitForTimeout(500);
const checks = await page.$('.checks');
await checks.scrollIntoViewIfNeeded();
await page.waitForTimeout(300);
await shot('plan-with-checks');
await checks.screenshot({ path: `${out}/checks-running-selected.png` });

const lanes = await page.$$eval('.check-lane', (nodes) => nodes.map((node) => ({
  place: node.dataset.place, host: node.dataset.host,
  head: node.querySelector('.check-lane-head')?.textContent,
  rows: [...node.querySelectorAll('.check-row-head')].map((row) => ({ id: row.dataset.check, selected: row.getAttribute('aria-selected'), text: row.textContent })),
})));
console.log(JSON.stringify(lanes, null, 1));

const select = async (id, name) => {
  await page.click(`.check-row-head[data-check="${id}"]`);
  await page.waitForTimeout(300);
  await (await page.$('.checks')).screenshot({ path: `${out}/${name}.png` });
  console.log(name, await page.$eval('.check-detail', (node) => node.getAttribute('aria-label')));
};
await select('check-demo-4', 'checks-queued-selected');
await select('check-demo-1', 'checks-failed-selected');
await select('check-demo-2', 'checks-done-selected');
// J/K from the done one: K twice lands on the queued one.
await page.focus('.checks-body');
await page.keyboard.press('k');
await page.keyboard.press('k');
await page.waitForTimeout(250);
console.log('after k k', await page.$eval('.check-row-head[aria-selected="true"]', (node) => node.dataset.check));
await browser.close();
