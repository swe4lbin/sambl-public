// Demo-mode shots of the one status-mark set (StatusMark, v6) on every surface that draws it: the Overview
// (needs-you strip and plan rows), the sidebar, the Plan view (graph nodes, Step tab, Checks tab), the step view,
// Terminals and a session. Needs the Vite dev server on :5781 (`npx vite --port 5781 --strictPort` in packages/ui)
// and SHOTS=<dir>. Also checks that every mark names its status (aria-label and title) and that no old dot is left.
import { chromium } from 'playwright-core';
import { mkdirSync } from 'node:fs';
const out = process.env.SHOTS;
if (!out) throw new Error('set SHOTS');
mkdirSync(out, { recursive: true });
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
const problems = [];
page.on('pageerror', (e) => problems.push(`pageerror ${e.message}`));

/** Every .smark on screen has words; none of the retired marks is drawn. */
async function audit(where) {
  const found = await page.evaluate(() => {
    const marks = [...document.querySelectorAll('.smark')];
    const unnamed = marks.filter((mark) => !mark.getAttribute('aria-label') || !mark.getAttribute('title') || mark.getAttribute('role') !== 'img').map((mark) => mark.outerHTML.slice(0, 120));
    const old = [...document.querySelectorAll('.plan-dot, .session-dot, .plan-paused-icon, .plan-wait-icon, .gn-done, .home-status > i, .orch-status > i, .th .sdot, .check-mark.sdot, .spinner.check-mark')].map((el) => el.className);
    const kinds = {};
    for (const mark of marks) kinds[mark.dataset.mark] = (kinds[mark.dataset.mark] ?? 0) + 1;
    return { count: marks.length, unnamed, old, kinds };
  });
  console.log(where, found.count, 'marks', JSON.stringify(found.kinds));
  if (found.unnamed.length) problems.push(`${where}: marks without words: ${found.unnamed.join(' | ')}`);
  if (found.old.length) problems.push(`${where}: old marks left: ${found.old.join(', ')}`);
}

async function shot(name, clip) {
  await page.waitForTimeout(1500);
  await page.screenshot({ path: `${out}/${name}.png`, clip });
}

await page.goto('http://localhost:5781/?demo=1', { waitUntil: 'networkidle' });
await page.waitForSelector('.hc-home[data-open], .orch-head', { timeout: 90_000 });
await page.waitForTimeout(2500);
await audit('overview');
await shot('01-overview');
await shot('01b-overview-rows', { x: 240, y: 0, width: 1200, height: 520 });

await page.keyboard.press('Escape');
await page.waitForSelector('.orch-head');
await audit('plan');
await shot('02-plan');
await shot('02b-sidebar', { x: 0, y: 0, width: 260, height: 900 });
await shot('02c-graph-and-step', { x: 240, y: 0, width: 1200, height: 560 });

const checksTab = await page.$('#plan-tab-checks');
if (checksTab) {
  await checksTab.click();
  await audit('checks tab');
  await shot('03-checks-tab');
}

await page.keyboard.press('Control+2');
await page.waitForTimeout(2500);
await audit('terminals');
await shot('04-terminals');
await shot('04b-tile-headers', { x: 240, y: 0, width: 1200, height: 200 });

const session = await page.$('.session-item');
if (session) {
  await session.click();
  await audit('session');
  await shot('05-session');
}

// A step in the wide step view: back to the plan, open a node's step view from the Step tab.
await page.keyboard.press('Control+1');
await page.waitForTimeout(600);
const node = await page.$('.gnode.running, .gnode.failed, .gnode');
if (node) {
  await node.dblclick();
  await page.waitForTimeout(700);
  await audit('step view');
  await shot('06-step-view');
}

await browser.close();
if (problems.length) {
  console.log(problems.join('\n'));
  process.exit(1);
}
console.log('ok');
