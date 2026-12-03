// Demo-mode screenshots of the Plan view following the current step (stage 'Plan view: follow the current
// step; compact overview for done plans'): a long plan in progress (demo run-217) scrolled to its focus step
// with the folded "N done" node, the Current step button after a scroll away, the fold unfolded, the Steps
// tab following, and a done plan (demo run-218) with its overview, compact Steps rows and the Full graph toggle.
// Needs the Vite dev server on :5781 (`npx vite --port 5781 --strictPort` in packages/ui) and SHOTS=<dir>.
import { chromium } from 'playwright-core';
import { mkdirSync } from 'node:fs';

const out = process.env.SHOTS;
if (!out) throw new Error('set SHOTS');
mkdirSync(out, { recursive: true });
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1280, height: 860 } });
const errors = [];
page.on('pageerror', (error) => { errors.push(error.message); console.log('pageerror', error.message); });
await page.goto('http://localhost:5781/?demo=1', { waitUntil: 'networkidle' });
await page.waitForSelector('.hc-home[data-open], .orch-head', { timeout: 60_000 });
await page.waitForTimeout(600);
const shot = (name) => page.screenshot({ path: `${out}/${name}.png` });
const settle = (ms = 350) => page.waitForTimeout(ms);
const check = (ok, what) => { console.log(`${ok ? 'ok  ' : 'FAIL'} ${what}`); if (!ok) process.exitCode = 1; };
const graphState = () => page.evaluate(() => {
  const scroller = document.querySelector('.plan-graph-scroll');
  const nodes = [...document.querySelectorAll('.plan-graph .gnode')].map((node) => node.dataset.fold ? `fold:${node.dataset.fold}` : node.dataset.step);
  return { mode: document.querySelector('.plan-graph')?.dataset.mode, left: scroller?.scrollLeft ?? 0, max: scroller ? scroller.scrollWidth - scroller.clientWidth : 0, nodes, button: !!document.querySelector('.plan-follow-btn') };
});
const inView = (selector) => page.evaluate((sel) => {
  const scroller = document.querySelector('.plan-graph-scroll');
  const el = document.querySelector(sel);
  if (!scroller || !el) return false;
  const a = scroller.getBoundingClientRect();
  const b = el.getBoundingClientRect();
  return b.left >= a.left - 1 && b.right <= a.right + 1;
}, selector);
const openPlan = async (title) => {
  await page.evaluate(() => document.querySelector('.plan-graph-scroll')?.dispatchEvent(new PointerEvent('pointerleave')));
  const row = page.locator('.side .plan-item .t', { hasText: title }).first();
  if (await row.count()) await row.click();
  else {
    // Folded away in the sidebar: the palette finds every plan.
    await page.keyboard.press('Control+k');
    await page.keyboard.type(title);
    await settle(300);
    await page.keyboard.press('Enter');
  }
  await settle(800);
};

if (await page.$('.hc-home[data-open]')) { await page.keyboard.press('Escape'); await settle(500); }
await page.waitForSelector('.orch-split .plan-graph');

// 1. A long plan in progress: the eight done steps fold before the focus step, which is in view.
await openPlan('Search index rewrite');
await page.mouse.move(640, 840);
let state = await graphState();
console.log(JSON.stringify(state));
check(state.nodes[0]?.startsWith('fold:'), 'finished steps fold into one "N done" node');
check(await inView('.gnode[data-step="st-sr-ui-box"]'), 'the focus step (Search box, running) is in view');
await shot('follow-1-in-progress-focus');

// 2. Narrow the window so the graph scrolls, scroll away: the Current step button shows; the period key comes back.
await page.setViewportSize({ width: 980, height: 860 });
await settle(400);
await page.evaluate(() => { const el = document.querySelector('.plan-graph-scroll'); el.scrollLeft = el.scrollWidth; });
await settle(300);
state = await graphState();
check(state.button, 'Current step button shows when the focus step is off screen');
await shot('follow-2-current-step-button');
await page.mouse.move(640, 840);
await page.focus('#plan-tab-step');
await page.keyboard.press('.');
await settle(400);
check(await inView('.gnode[data-step="st-sr-ui-box"]'), 'the period key scrolls the focus step back into view');
check(!(await graphState()).button, 'the button goes once the step is in view');
await shot('follow-3-after-period-key');

// 3. The fold unfolds in place on click.
await page.click('.gnode.gfold');
await settle(400);
state = await graphState();
check(!state.nodes.some((node) => node.startsWith('fold:')) && state.nodes.includes('st-sr-audit'), 'clicking the fold unfolds every step');
await shot('follow-4-unfolded');

// 4. The Steps tab follows the focus step.
await page.setViewportSize({ width: 1280, height: 620 });
await page.click('#plan-tab-steps');
await settle(500);
await shot('follow-5-steps-tab');

// 5. A done plan: summary line and tile map; hover a tile; compact Steps rows.
await page.setViewportSize({ width: 1280, height: 860 });
await openPlan('Billing CSV export');
state = await graphState();
console.log(JSON.stringify(state));
check(state.mode === 'overview', 'a done plan shows the overview');
console.log('summary:', await page.textContent('.gdone-sum'));
console.log('tiles:', JSON.stringify(await page.$$eval('.gtile', (tiles) => tiles.map((tile) => `${tile.textContent}:${tile.dataset.mark}`))));
await page.click('#plan-tab-steps');
await settle(300);
await page.hover('.gtile[data-step="st-bx-writer"]');
await settle(700);
await shot('follow-6-done-overview');
await page.click('.pipeline .pstep-c[data-stage="st-bx-writer"] .pstep-c-row');
await settle(300);
await shot('follow-7-done-steps-expanded');

// 6. Full graph, remembered; Overview goes back.
await page.mouse.move(640, 840);
await page.click('.gdone-full');
await settle(400);
state = await graphState();
check(state.mode === 'graph' && state.nodes.length === 10, 'Full graph shows every node');
await shot('follow-8-done-full-graph');
await page.reload({ waitUntil: 'networkidle' });
await settle(800);
if (await page.$('.hc-home[data-open]')) { await page.keyboard.press('Escape'); await settle(500); }
await openPlan('Billing CSV export');
check((await graphState()).mode === 'graph', 'the Full graph choice is remembered after a reload');
await page.click('.plan-graph-mode');
await settle(300);
check((await graphState()).mode === 'overview', 'Overview brings the compact view back');

check(!errors.length, 'no page errors');
await browser.close();
