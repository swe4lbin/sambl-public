// Demo-mode screenshots of the Overview (v4 stage 169477, selectors updated for v6): the needs-you list, the plan table,
// folded and unfolded done plans, the keyboard focus on a row and a step, the filters.
// Run with a Vite dev server on :5781 (npx vite --port 5781 --strictPort) and SHOTS=<dir>.
import { chromium } from 'playwright-core';
import { mkdirSync } from 'node:fs';

const out = process.env.SHOTS;
if (!out) throw new Error('set SHOTS');
mkdirSync(out, { recursive: true });
const base = process.env.UI_URL ?? 'http://localhost:5781';
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
page.on('pageerror', (error) => console.log('pageerror', error.message));
await page.goto(`${base}/?demo=1`, { waitUntil: 'networkidle' });
await page.waitForSelector('.hc-home[data-open] .ov-plans', { timeout: 60_000 });
// The Overview fades in; under a cold Vite compile the first paint can lag, so give it a moment.
await page.waitForTimeout(1500);
const shot = (name) => page.screenshot({ path: `${out}/${name}.png` });

const summary = await page.evaluate(() => ({
  cards: [...document.querySelectorAll('.ov-needs .ov-need')].map((card) => `${card.dataset.card}:${card.dataset.reason}:${card.dataset.urgency ?? ''}:${card.querySelector('.brief-card') ? 'brief' : 'need'}`),
  more: document.querySelector('.ov-nc-more')?.textContent ?? null,
  rows: [...document.querySelectorAll('.ov-row')].map((row) => `${row.dataset.plan ?? row.dataset.session}:${row.dataset.status ?? row.dataset.state}:${row.querySelector('.ov-now')?.textContent}`),
  folds: [...document.querySelectorAll('.ov-fold')].map((fold) => fold.textContent),
  filters: [...document.querySelectorAll('.hc-head [data-filter]')].map((button) => button.textContent),
  panes: [...document.querySelectorAll('.ov-now[data-pane], .ms[data-pane]')].length,
}));
console.log(JSON.stringify(summary, null, 1));
await shot('overview');

// Keyboard: J moves to the next row, L onto its first step.
await page.keyboard.press('j');
await page.waitForTimeout(150);
await page.keyboard.press('l');
await page.waitForTimeout(250);
await shot('overview-keyboard');
console.log('selected', await page.evaluate(() => `${document.querySelector('.ov-row.sel')?.dataset.plan} step ${document.querySelector('.ov-row.sel .ms.kf')?.dataset.step}`));

// The done fold opens on click (Z does the same for the focused row's workspace).
await page.click('.ov-fold');
await page.waitForTimeout(250);
await shot('overview-done-unfolded');
await page.click('.ov-fold');

// The Needs-you filter.
await page.click('.hc-head [data-filter="needs"]');
await page.waitForTimeout(250);
await shot('overview-filter-needs');
await page.click('.hc-head [data-filter="all"]');

// Recent sort.
await page.click('.ov-display-btn');
await page.click('.ov-display-pop [data-sort="recent"]');
await page.waitForTimeout(250);
await shot('overview-recent');
await page.click('.ov-display-btn');
await page.click('.ov-display-pop [data-sort="tree"]');

// A brief answered in place: Answer opens it under its row, then pick its first choice.
const answerButton = page.locator('.ov-need-acts button', { hasText: 'Answer' }).first();
if (await answerButton.count()) await answerButton.click();
const answered = await page.evaluate(() => {
  const card = document.querySelector('.ov-needs .ov-need .brief-card .brief-choice');
  if (!card) return null;
  card.click();
  return card.closest('.ov-need')?.dataset.card ?? null;
});
await page.waitForTimeout(600);
console.log('answered card', answered);
await shot('overview-after-answer');

// Narrower window: the Agents column goes, three cards.
await page.setViewportSize({ width: 1100, height: 900 });
await page.waitForTimeout(400);
await shot('overview-1100');
await browser.close();
