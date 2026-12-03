// Demo-mode screenshots of the v6 Plan view (plan run-185781, docs/mockups/v6/02-plan.html): the top bar with
// Plan | Terminals, agents as letter glyphs, Pause, settings and Land; the quiet header line; the flat graph;
// the Step tab's facts grid, check line and attempts; at 1440 and 1100 wide (the mockup's shots/02-plan.png and
// -1100.png), plus a compact parallel group, a slider popover, the branch popover and the Briefs tab.
// Needs the Vite dev server on :5781 (`npx vite --port 5781 --strictPort` in packages/ui) and SHOTS=<dir>.
// Prints what it found and fails on page errors or a missing piece of the layout.
import { chromium } from 'playwright-core';
import { mkdirSync } from 'node:fs';
import { closeOverview } from './lib/ui-e2e.mjs';

const out = process.env.SHOTS;
if (!out) throw new Error('set SHOTS');
mkdirSync(out, { recursive: true });
const base = process.env.UI_URL ?? 'http://localhost:5781';
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
const problems = [];
page.on('pageerror', (error) => problems.push(`pageerror ${error.message}`));
await page.goto(`${base}/?demo=1`, { waitUntil: 'networkidle' });
await page.waitForSelector('.hc-home[data-open], .orch-head', { timeout: 90_000 });
await page.waitForTimeout(1200);
await closeOverview(page);
await page.waitForSelector('.orch-split .plan-graph .gnode');
const settle = (ms = 350) => page.waitForTimeout(ms);
// The mouse leaves the graph first, so no terminal peek covers the shot.
const shot = async (name, park = true) => {
  if (park) { await page.mouse.move(2, 890); await page.evaluate(() => document.activeElement?.blur?.()); }
  await settle(300); await page.screenshot({ path: `${out}/${name}.png` }); };

// The running step: its worker's terminal tab and the Step tab.
await page.click('.gnode[data-step="st-impl"]');
await settle(600);
// The step view opens over the lower area on click; Esc goes back to the split.
if (await page.$('.wide-sheet.step-view')) { await page.keyboard.press('Escape'); await settle(400); }

const summary = await page.evaluate(() => {
  const rect = (el) => el && el.getBoundingClientRect();
  const top = document.querySelector('.main > .top');
  return {
    crumb: top?.querySelector('.crumb')?.textContent,
    tabs: [...(top?.querySelectorAll('.view-tabs [role="tab"]') ?? [])].map((tab) => `${tab.textContent}${tab.getAttribute('aria-selected') === 'true' ? '*' : ''}`),
    agents: [...(top?.querySelectorAll('.hc-agents-pill .ag') ?? [])].map((el) => el.textContent).join(''),
    planControls: [...(top?.querySelectorAll('.top-plan button') ?? [])].map((el) => el.getAttribute('aria-label') ?? el.textContent),
    landPrimary: top ? getComputedStyle(top.querySelector('.top-plan .land-btn') ?? top).backgroundColor : null,
    title: document.querySelector('.orch-head h2')?.textContent,
    meta: [...document.querySelectorAll('.orch-head .orch-meta > *')].map((el) => el.textContent).filter(Boolean),
    boxedChips: [...document.querySelectorAll('.orch-head .orch-meta *')].filter((el) => { const st = getComputedStyle(el); return st.boxShadow !== 'none' || parseFloat(st.borderTopWidth) > 0; }).map((el) => el.className),
    selected: (() => { const el = document.querySelector('.gnode.sel'); if (!el) return null; const st = getComputedStyle(el); const edge = getComputedStyle(el, '::before'); return { step: el.dataset.step, bg: st.backgroundColor, edge: edge.backgroundColor, width: edge.width }; })(),
    nodeHeight: Math.round(rect(document.querySelector('.gnode:not(.compact):not(.gadd)'))?.height ?? 0),
    panelTabs: [...document.querySelectorAll('.plan-tabs [role="tab"]')].map((tab) => `${tab.textContent}${tab.getAttribute('aria-selected') === 'true' ? '*' : ''}`),
    facts: [...document.querySelectorAll('.step-panel .sp-facts dt')].map((dt) => `${dt.textContent}: ${dt.nextElementSibling?.textContent}`),
    checkLine: document.querySelector('.step-panel .sp-checks')?.textContent ?? null,
    actions: [...document.querySelectorAll('.step-panel .sp-act-row button')].map((b) => b.textContent),
    attempts: [...document.querySelectorAll('.step-panel .sp-attempts li')].map((li) => li.textContent),
    terminalTabs: [...document.querySelectorAll('.orch-tabs [role="tab"]')].map((tab) => `${tab.textContent}${tab.getAttribute('aria-selected') === 'true' ? '*' : ''}`),
    termHeadHeight: Math.round(rect(document.querySelector('.orch-agent-heading'))?.height ?? 0),
  };
});
console.log(JSON.stringify(summary, null, 1));
if (!summary.planControls.some((label) => /^Pause|Resume/.test(label ?? ''))) problems.push('no Pause in the top bar');
if (!summary.planControls.includes('Plan settings')) problems.push('no plan settings in the top bar');
if (!summary.planControls.some((label) => /^Land/.test(label ?? ''))) problems.push('no Land in the top bar');
if (!summary.agents) problems.push('no agent glyphs in the top bar');
if (summary.boxedChips.length) problems.push(`boxed chips in the header line: ${summary.boxedChips.join(', ')}`);
if (!summary.selected) problems.push('no selected graph node');
if (!summary.facts.length) problems.push('no facts grid in the Step tab');
if (summary.termHeadHeight !== 38) problems.push(`terminal header is ${summary.termHeadHeight} px, not 38`);
await shot('02-plan');

// A plan with a wide parallel group: the compact hairline-indented list.
const parallel = await page.$('.side .plan-item .t:text-is("Checkout redesign")');
if (parallel) {
  await parallel.click();
  await settle(700);
  await closeOverview(page);
  await shot('02b-plan-parallel');
  console.log('group', await page.$$eval('.gcol.group', (groups) => groups.map((group) => `${group.querySelector('.ghead')?.textContent} [${[...group.querySelectorAll('.gnode')].length}]`)));
}
const wf = await page.$('.side .plan-item .t:text-is("WF Migration · retry")');
if (wf) { await wf.click(); await settle(700); await closeOverview(page); }

// A slider opens under the header line; the branch chip keeps its popover.
await page.click('.orch-head .pd-chip[data-slider="testing"]');
await shot('02c-plan-slider', false);
await page.keyboard.press('Escape');
const branch = await page.$('.orch-head .orch-branch');
if (branch) { await branch.click(); await shot('02d-plan-branch', false); await page.keyboard.press('Escape'); }
else console.log('no branch chip in this demo plan');

// The Briefs tab from the header's tinted count.
const briefs = await page.$('.orch-head .orch-briefs');
if (briefs) { await briefs.click(); await shot('02e-plan-briefs'); await page.click('#plan-tab-step'); }

// A done plan: Land is the one solid button.
const done = await page.$('.side .plan-item .t:text-is("Billing CSV export")');
if (done) {
  await done.click();
  await settle(700);
  await closeOverview(page);
  const land = await page.$eval('.top-plan .land-btn', (el) => ({ disabled: el.getAttribute('aria-disabled'), bg: getComputedStyle(el).backgroundColor })).catch(() => null);
  console.log('land on a done plan', JSON.stringify(land));
  // Demo mode has no daemon to land with, so Land stays unavailable; show its enabled look for the shot.
  await page.$eval('.top-plan .land-btn', (el) => { el.removeAttribute('aria-disabled'); el.parentElement?.querySelector('.land-why')?.remove(); });
  await shot('02f-plan-done-land');
  await page.$eval('.top-plan .land-btn', (el) => el.setAttribute('aria-disabled', 'true'));
  if (wf) { await page.click('.side .plan-item .t:text-is("WF Migration · retry")'); await settle(700); await closeOverview(page); }
}

// Narrower window (the mockup's -1100 shot).
await page.setViewportSize({ width: 1100, height: 760 });
await settle(500);
await shot('02-plan-1100');

await browser.close();
if (problems.length) {
  console.error(problems.join('\n'));
  process.exit(1);
}
console.log('ok');
