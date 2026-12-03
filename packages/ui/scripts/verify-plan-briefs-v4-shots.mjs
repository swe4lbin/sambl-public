// Demo-mode screenshots of the plan panel's briefs (stage "Plan briefs: scroll properly"): at a narrow (300 px),
// the default (380 px) and a short window (700 px high), the Step tab scrolled to the bottom of a long brief with
// its Details open, the Briefs tab scrolled to its bottom, a plan whose plan-level callout holds a tall brief, and
// the reading sheet (Enter on a focused card, then J). Each panel state also prints its vertical scrollers: the
// panel body must be the only one, and the last card's bottom must be reachable.
// Needs the Vite dev server on :5781 (`npx vite --port 5781 --strictPort` in packages/ui) and SHOTS=<dir>.
import { chromium } from 'playwright-core';
import { mkdirSync } from 'node:fs';
import { closeOverview } from './lib/ui-e2e.mjs';

const out = process.env.SHOTS;
if (!out) throw new Error('set SHOTS');
mkdirSync(out, { recursive: true });
const sizes = [
  { name: 'narrow', width: 1440, height: 900, panel: 300 },
  { name: 'default', width: 1440, height: 900, panel: 380 },
  { name: 'short', width: 1280, height: 700, panel: 380 },
];
let failures = 0;
const check = (ok, what) => { if (!ok) { failures += 1; console.log('FAIL', what); } };

/** Vertical scrollers in the panel, and whether the last card's bottom shows once the body is scrolled to its end. */
const scrollState = (page) => page.evaluate(() => {
  const panel = document.querySelector('.plan-panel');
  const body = panel.querySelector('.plan-panel-scroll');
  const scrollers = [panel, ...panel.querySelectorAll('*')].filter((el) => {
    const y = getComputedStyle(el).overflowY;
    return (y === 'auto' || y === 'scroll') && el.scrollHeight > el.clientHeight + 1;
  }).map((el) => el.className.toString());
  body.scrollTop = body.scrollHeight;
  const cards = body.querySelectorAll('.brief-card');
  const last = cards[cards.length - 1]?.getBoundingClientRect();
  const box = body.getBoundingClientRect();
  return { scrollers, panelScrolled: panel.scrollTop, lastCardVisible: !last || last.bottom <= box.bottom + 1, bodyHeight: body.clientHeight };
});

const browser = await chromium.launch();
for (const size of sizes) {
  const page = await browser.newPage({ viewport: { width: size.width, height: size.height } });
  page.on('pageerror', (error) => { if (!/localStorage/.test(error.message)) console.log('pageerror', error.message); });
  await page.addInitScript((width) => { try { localStorage.setItem('sambl:plan-panel:width', String(width)); } catch { /* sandboxed frames */ } }, size.panel);
  await page.goto('http://localhost:5781/?demo=1', { waitUntil: 'networkidle' });
  await page.waitForSelector('.hc-home[data-open], .orch-head', { timeout: 60_000 });
  await closeOverview(page);

  // Demo run-214 step 2 has a long review brief (markdown, wide diff, image, diagram, html, five choices); run-215
  // "Checkout redesign" has a tall plan-level deploy brief in the callout and three briefs at step 4.
  for (const [plan, stepId] of [[null, 'st-impl'], ['Checkout redesign', 'st-summary']]) {
    if (plan) { await page.click(`.side .plan-item .t:text-is("${plan}")`); await page.waitForTimeout(600); }
    await page.click(`.gnode[data-step="${stepId}"]`);
    await page.waitForTimeout(500);
    // A click opens the wide step view over the lower area; Esc goes back to the split with the plan panel.
    if (await page.$('.wide-sheet.step-view')) { await page.keyboard.press('Escape'); await page.waitForTimeout(400); }
    for (const tab of ['step', 'briefs']) {
      await page.click(`#plan-tab-${tab}`);
      await page.waitForTimeout(300);
      for (const toggle of await page.$$('.plan-panel .brief-expand[aria-expanded="false"]')) await toggle.click();
      for (const summary of await page.$$('.plan-panel details.brief-diff:not([open]) summary')) await summary.click();
      // Diagrams and images render late and grow the cards: let them, then go to the end.
      await page.waitForTimeout(2500);
      const state = await scrollState(page);
      console.log(size.name, stepId, tab, JSON.stringify(state));
      check(state.scrollers.length <= 1 && state.scrollers.every((name) => name.includes('plan-panel-scroll')), `${size.name} ${stepId} ${tab}: one scroller`);
      check(state.panelScrolled === 0, `${size.name} ${stepId} ${tab}: the panel itself never scrolls`);
      check(state.lastCardVisible, `${size.name} ${stepId} ${tab}: last card reachable`);
      await page.waitForTimeout(150);
      await page.screenshot({ path: `${out}/plan-briefs-${size.name}-${stepId}-${tab}-bottom.png` });
    }

    // The reading sheet: Enter on the focused first card of the Step tab, J to the next, Esc back to the card.
    await page.click('#plan-tab-step');
    await page.waitForTimeout(300);
    const first = await page.$eval('.plan-panel .step-panel .brief-card', (card) => { card.focus(); return card.dataset.brief; });
    await page.keyboard.press('Enter');
    await page.waitForSelector('.plan-brief-sheet');
    await page.waitForTimeout(1500);
    const sheet = await page.evaluate(() => {
      const node = document.querySelector('.plan-brief-sheet');
      const box = node.getBoundingClientRect();
      const panel = document.querySelector('.plan-panel').getBoundingClientRect();
      return { brief: node.dataset.brief, pos: node.querySelector('.pbs-pos').textContent, right: Math.round(box.right), panelLeft: Math.round(panel.left), full: !node.querySelector('.brief-card').classList.contains('compact'), focused: !!document.activeElement?.closest('.plan-brief-sheet') };
    });
    console.log(size.name, stepId, 'sheet', JSON.stringify(sheet));
    // v6: the sheet floats over the area left of the panel (a margin from it when there is room), never over the panel.
    check(sheet.brief === first && sheet.full && sheet.focused && sheet.right <= sheet.panelLeft + 1, `${size.name} ${stepId}: sheet opens left of the panel with the full card`);
    await page.screenshot({ path: `${out}/plan-briefs-${size.name}-${stepId}-sheet.png` });
    // J to the next open brief of the plan (K when this is the last), then back.
    const [at, of] = sheet.pos.split(' of ').map(Number);
    const [ahead, backKey] = at < of ? ['j', 'k'] : ['k', 'j'];
    await page.keyboard.press(ahead);
    await page.waitForTimeout(400);
    const moved = await page.$eval('.plan-brief-sheet', (node) => node.dataset.brief);
    check(moved !== first, `${size.name} ${stepId}: ${ahead.toUpperCase()} moves to another brief`);
    await page.screenshot({ path: `${out}/plan-briefs-${size.name}-${stepId}-sheet-${ahead}.png` });
    await page.keyboard.press(backKey);
    await page.waitForTimeout(200);
    await page.keyboard.press('Escape');
    await page.waitForTimeout(300);
    const back = await page.evaluate(() => ({ open: !!document.querySelector('.plan-brief-sheet'), brief: document.activeElement?.closest('.brief-card')?.dataset.brief, inPanel: !!document.activeElement?.closest('.plan-panel') }));
    check(!back.open && back.brief === first && back.inPanel, `${size.name} ${stepId}: Esc closes, focus back on the card`);
  }
  await page.close();
}
await browser.close();
console.log(failures ? `${failures} check(s) failed` : 'all checks passed');
process.exit(failures ? 1 : 0);
