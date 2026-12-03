// Demo-mode screenshots of the v6 Overview (plan run-185781, docs/mockups/v6/01-overview.html): the header bar
// with its quiet tabs, the needs-you list, the plan rows, the workspace headers and the done fold, at 1440 and
// 1100 wide (the mockup's shots/01-overview.png and -1100.png), plus the keyboard row, an open brief, Display and
// the Done tab. Needs the Vite dev server on :5781 (`npx vite --port 5781 --strictPort` in packages/ui) and
// SHOTS=<dir>. Prints what it found and fails on page errors or a missing piece of the layout.
import { chromium } from 'playwright-core';
import { mkdirSync } from 'node:fs';

const out = process.env.SHOTS;
if (!out) throw new Error('set SHOTS');
mkdirSync(out, { recursive: true });
const base = process.env.UI_URL ?? 'http://localhost:5781';
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
const problems = [];
page.on('pageerror', (error) => problems.push(`pageerror ${error.message}`));
await page.goto(`${base}/?demo=1`, { waitUntil: 'networkidle' });
await page.waitForSelector('.hc-home[data-open] .ov-plans', { timeout: 90_000 });
// The Overview fades in; under a cold Vite compile the first paint can lag, so give it a moment.
await page.waitForTimeout(1500);
const shot = async (name) => { await page.waitForTimeout(300); await page.screenshot({ path: `${out}/${name}.png` }); };

const summary = await page.evaluate(() => {
  const rect = (el) => el && el.getBoundingClientRect();
  const row = document.querySelector('.ov-row .ov-main');
  return {
    title: document.querySelector('.hc-head h1')?.textContent,
    tabs: [...document.querySelectorAll('.hc-head [role="tab"]')].map((tab) => `${tab.textContent}${tab.getAttribute('aria-selected') === 'true' ? '*' : ''}`),
    actions: [...document.querySelectorAll('.hc-head .ov-head-actions button')].map((button) => button.textContent),
    sidebarBeside: Math.round(rect(document.querySelector('.hc-home')).left) >= Math.round(rect(document.querySelector('.side')).right) - 1,
    needs: [...document.querySelectorAll('.ov-need')].map((need) => `${need.dataset.card}:${need.querySelector('.ov-need-kind')?.textContent}:${need.querySelector('.ov-need-acts')?.textContent}`),
    more: document.querySelector('.ov-nc-more')?.textContent ?? null,
    workspaces: [...document.querySelectorAll('.ov-ws-h')].map((head) => head.textContent),
    rowHeight: row ? Math.round(rect(row).height) : null,
    rows: [...document.querySelectorAll('.ov-row')].map((el) => `${el.dataset.plan ?? el.dataset.session}${el.classList.contains('sub') ? ' (sub)' : ''}`),
    folds: [...document.querySelectorAll('.ov-fold')].map((fold) => fold.textContent),
  };
});
console.log(JSON.stringify(summary, null, 1));
if (summary.title !== 'Overview') problems.push('no Overview title');
if (!summary.sidebarBeside) problems.push('the Overview covers the sidebar at 1440');
if (!summary.needs.length) problems.push('no needs-you rows in the demo');
if (summary.rowHeight !== 38) problems.push(`plan rows are ${summary.rowHeight} px, not 38`);
if (!summary.actions.some((text) => text.includes('New plan'))) problems.push('no New plan in the header');
await shot('01-overview');

// Keyboard: J moves to the next row, L onto its first step.
await page.keyboard.press('j');
await page.keyboard.press('l');
await shot('01c-overview-keyboard');
await page.keyboard.press('k');

// Answer opens a brief under its row (if the demo has one in the list).
const answer = page.locator('.ov-need-acts button', { hasText: 'Answer' }).first();
if (await answer.count()) {
  await answer.click();
  await shot('01d-overview-brief-open');
  if (!(await page.locator('.ov-need.open .brief-card').count())) problems.push('Answer did not open the brief under its row');
}

// Display: the order menu.
await page.click('.ov-display-btn');
await shot('01e-overview-display');
await page.keyboard.press('Escape');

// The Done tab: the plans behind the fold.
await page.click('.hc-head [data-filter="done"]');
await shot('01f-overview-done');
await page.click('.hc-head [data-filter="all"]');

// Narrower window (the mockup's -1100 shot): the Agents column goes.
await page.setViewportSize({ width: 1100, height: 900 });
await page.waitForTimeout(400);
await page.evaluate(() => document.querySelector('.hc-scroll')?.scrollTo(0, 0));
await shot('01-overview-1100');

// The hamburger layout: the Overview takes the whole window, its header the compact Overview button and the counters.
await page.setViewportSize({ width: 900, height: 800 });
await page.waitForTimeout(400);
if (!(await page.locator('.hc-head .hc-ov-compact').isVisible())) problems.push('no compact Overview button at 900');
await shot('01g-overview-900');

await browser.close();
if (problems.length) {
  console.error(problems.join('\n'));
  process.exit(1);
}
console.log('ok');
