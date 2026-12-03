// Demo-mode screenshots of the v4 Plan view (stage 169478): header, pipeline graph, a step terminal tab,
// the Step tab with a brief answered in it, the Briefs tab and a plan with a failed step.
// Needs the Vite dev server on :5781 (`npx vite --port 5781 --strictPort` in packages/ui) and SHOTS=<dir>.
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
const settle = (ms = 350) => page.waitForTimeout(ms);

// The demo opens on the Overview; Esc closes it to the Plan view of run-214 (done, running, queued and proposed steps).
if (await page.$('.hc-home[data-open]')) { await page.keyboard.press('Escape'); await settle(500); }
await page.waitForSelector('.orch-split .plan-graph .gnode');
await shot('plan');
console.log(JSON.stringify(await page.$$eval('.gnode', (nodes) => nodes.map((node) => ({ step: node.dataset.step, tone: node.dataset.tone, pane: node.dataset.pane, ticks: [...node.querySelectorAll('.tk')].map((t) => t.dataset.tick), briefs: node.querySelector('.bmk')?.dataset.briefs }))), null, 1));

// Click the running step: its worker terminal tab opens and the Step tab shows it.
await page.click('.gnode[data-step="st-impl"]');
await settle(600);
await shot('plan-step-terminal');
console.log('terminal tabs', JSON.stringify(await page.$$eval('.orch-tabs [role="tab"]', (tabs) => tabs.map((tab) => `${tab.textContent}${tab.getAttribute('aria-selected') === 'true' ? '*' : ''}`))));

// The step's brief, answered inside the Step tab.
await page.waitForSelector('.step-panel .need-inline-brief');
await shot('plan-step-brief');
const choice = await page.$('.step-panel .need-inline-brief button:has-text("Drop the cap")');
if (choice) { await choice.click(); await settle(700); await shot('plan-step-brief-answered'); }
else console.log('no choice button in the step brief');

// The Briefs tab: every open brief of the plan, then the answered ones.
await page.click('#plan-tab-briefs');
await settle(400);
await shot('plan-briefs');

// The Checks tab keeps the lanes from the Checks stage.
await page.click('#plan-tab-checks');
await settle(400);
await shot('plan-checks');

// Keyboard: L moves the selection along the graph.
await page.click('#plan-tab-steps');
await page.focus('.gnode[data-step="st-arch"]');
await page.keyboard.press('l');
await settle(300);
await shot('plan-key-l');

// A plan with a parallel group (demo run-215, "Checkout redesign": two steps run side by side).
const parallel = await page.$('.side .plan-item .t:text-is("Checkout redesign")');
if (parallel) { await parallel.click(); await settle(700); await shot('plan-parallel-group'); }

// A plan with a failed step (demo run-212, "Fix loop") from the sidebar.
const failed = await page.$('.side .plan-item .t:text-is("Fix loop")');
if (failed) { await failed.click(); await settle(700); await shot('plan-failed-step'); }
else console.log('no Fix loop row in the sidebar');

// Narrow window: the plan panel becomes a drawer, the graph scrolls.
await page.setViewportSize({ width: 820, height: 820 });
await settle(500);
await shot('plan-narrow');
await browser.close();
