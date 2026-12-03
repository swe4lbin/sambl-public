// Demo-mode screenshots of the v4 terminal peek (stage 169481): from a sidebar agent row, an Overview step
// segment and Now cell, the pipeline graph, via the keyboard (Overview J/L and a focused graph node), the
// asleep and queued states and a brief card's step link. Prints what each peek said.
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
await page.waitForSelector('.hc-home[data-open], .orch-head', { timeout: 90_000 });
await page.waitForTimeout(600);
const shot = (name) => page.screenshot({ path: `${out}/${name}.png` });
const settle = (ms = 350) => page.waitForTimeout(ms);
const said = async (name) => {
  const text = await page.$eval('.peek.on', (el) => ({
    state: el.dataset.state, pane: el.dataset.pane, step: el.dataset.step, side: el.dataset.side, kb: el.dataset.kb,
    head: el.querySelector('.pk-h')?.textContent, status: el.querySelector('.pk-s')?.textContent, foot: el.querySelector('.pk-f')?.textContent,
    lines: (el.querySelector('.pk-text, .pk-note')?.textContent ?? '').split('\n').length,
  })).catch(() => null);
  console.log(name, JSON.stringify(text));
  if (!text) throw new Error(`${name}: no open peek`);
  return text;
};
const peekGone = () => page.waitForSelector('.peek.on', { state: 'detached', timeout: 3000 }).catch(() => page.waitForFunction(() => !document.querySelector('.peek.on')));
const leave = async () => { await page.mouse.move(720, 880); await page.keyboard.press('Escape'); await peekGone(); await settle(200); };

// --- Overview: a step segment, the Now cell, the keyboard cursor ---
await page.waitForSelector('.hc-home[data-open] .ov-row[data-plan="run-214"]');
await page.hover('.ov-row[data-plan="run-214"] .ms[data-step="st-impl"]');
await page.waitForSelector('.peek.on');
await settle(400);
await shot('peek-overview-segment');
await said('overview segment');
await leave();

await page.hover('.ov-row[data-plan="run-214"] .ov-now');
await page.waitForSelector('.peek.on');
await settle(400);
await shot('peek-overview-now');
await said('overview now');
await leave();

// A queued step from the Overview: no worker yet.
await page.hover('.ov-row[data-plan="run-214"] .ms[data-step="st-rev"]');
await page.waitForSelector('.peek.on');
await settle(400);
await shot('peek-overview-queued');
const queued = await said('overview queued');
if (queued.state !== 'queued') throw new Error('expected a queued peek');
await leave();

// Keyboard: J selects the first row, L moves along its steps; the peek follows without taking focus.
await page.mouse.move(1400, 880);
await page.keyboard.press('j');
await settle(200);
await page.keyboard.press('l');
await page.keyboard.press('l');
await page.waitForSelector('.peek.on[data-kb]');
await settle(400);
await shot('peek-overview-keyboard');
const kb = await said('overview keyboard');
console.log('focused step', await page.$eval('.ov-row.sel .kf', (el) => el.dataset.step), 'active element', await page.evaluate(() => document.activeElement?.className));
await page.keyboard.press('Escape');
await peekGone();
console.log('overview still open after Escape:', !!(await page.$('.hc-home[data-open]')));

// --- Plan view: pipeline graph nodes, sidebar agent rows, a focused node ---
await page.keyboard.press('Escape');
await settle(500);
await page.waitForSelector('.orch-split .plan-graph .gnode');
await page.hover('.gnode[data-step="st-impl"]');
await page.waitForSelector('.peek.on');
await settle(400);
await shot('peek-graph');
await said('graph running');
await leave();

await page.hover('.gnode[data-step="st-arch"]');
await page.waitForSelector('.peek.on');
await settle(400);
await shot('peek-graph-done');
await said('graph done');
await leave();

await page.hover('.gnode[data-step="st-rev"]');
await page.waitForSelector('.peek.on');
await settle(400);
await shot('peek-graph-queued');
await said('graph queued');
await leave();

await page.focus('.gnode[data-step="st-impl"]');
await page.waitForSelector('.peek.on[data-kb]');
await settle(400);
await shot('peek-graph-keyboard');
await said('graph keyboard');
console.log('active element after keyboard peek:', await page.evaluate(() => document.activeElement?.dataset.step));
await page.keyboard.press('Escape');
await peekGone();

await page.waitForSelector('.side .agent-row[data-pane="pane-2"]');
await page.hover('.side .agent-row[data-pane="pane-2"]');
await page.waitForSelector('.peek.on');
await settle(400);
await shot('peek-sidebar');
await said('sidebar worker');
await leave();

// --- Asleep: the demo flips the orchestrator pane to sleep from the Terminals tab; its sidebar row then peeks the saved screen. ---
await page.click('.top .seg [role="tab"]:nth-child(2)');
await page.waitForSelector('.board[data-v="work"] .tile');
await page.hover('.tile[data-pane="pane-1"] .th');
await page.click('.tile[data-pane="pane-1"] .pane-sleep');
await page.waitForSelector('.tile[data-pane="pane-1"] .sleep-card');
await page.click('.top .seg [role="tab"]:nth-child(1)');
await settle(400);
await page.hover('.side .agent-row[data-pane="pane-1"]');
await page.waitForSelector('.peek.on');
await settle(400);
await shot('peek-asleep');
const asleep = await said('sidebar asleep');
if (asleep.state !== 'asleep') throw new Error('expected an asleep peek');
await leave();

// --- A brief card's step link in the Briefs drawer ---
await page.click('.sfoot-ib[aria-label="Briefs"]');
await page.waitForSelector('.needs-drawer [data-brief]');
const link = await page.$('.needs-drawer .brief-card .bc-link[data-peek]') ?? await (async () => {
  await page.click('.needs-drawer .ib-row[data-brief="brief-demo-retry"]');
  await settle(400);
  return page.$('.needs-drawer .brief-card .bc-link[data-peek]');
})();
if (!link) throw new Error('no brief step link');
await link.hover();
await page.waitForSelector('.peek.on');
await settle(400);
await shot('peek-brief');
await said('brief step link');
await leave();

await browser.close();
console.log('ok');
