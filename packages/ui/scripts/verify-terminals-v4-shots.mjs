// Demo-mode screenshots of the v4 Terminals view and app chrome (stage 169479): the pane grid with awake
// and asleep panes, the daemon health popover, the command palette (open and filtered) and the
// daemon-restarted inbox item. Needs the Vite dev server on :5781 (`npx vite --port 5781 --strictPort`)
// and SHOTS=<dir>; runs from packages/ui so playwright-core resolves.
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

// The Overview opens first; Esc leaves it for the Plan view, the Terminals tab shows the plan's panes.
await page.keyboard.press('Escape');
await page.waitForTimeout(300);
await page.click('.top .seg [role="tab"]:nth-child(2)');
await page.waitForSelector('.board[data-v="work"] .tile');
await page.click('.work-filter-options button:nth-child(3)');
await page.waitForTimeout(500);
await shot('terminals-awake');
// Sleep the orchestrator pane (demo flips it locally): the sleep card says it wakes on message.
await page.hover('.tile[data-pane="pane-1"] .th');
await page.click('.tile[data-pane="pane-1"] .pane-sleep');
await page.waitForSelector('.tile[data-pane="pane-1"] .sleep-card');
await page.waitForTimeout(300);
await shot('terminals-asleep');
console.log('sleep card:', await page.$eval('.sleep-card-text', (el) => el.textContent));
// Arrows select panes, Enter zooms, Enter again restores. A click inside a pane would hand the keyboard
// to its terminal (then the arrows are its), so the keyboard is taken back by clicking the filter label.
await page.click('.work-filter-label');
await page.keyboard.press('ArrowLeft');
await page.keyboard.press('ArrowRight');
await page.waitForTimeout(200);
console.log('focused after ArrowRight:', await page.$eval('.tile.focus', (el) => el.dataset.pane));
await page.keyboard.press('Enter');
await page.waitForTimeout(300);
console.log('zoomed:', await page.$eval('.tile.focus', (el) => el.className.includes('max')), 'hidden tiles:', (await page.$$('.tile.pane-hidden')).length);
await shot('terminals-zoomed');
await page.keyboard.press('Enter');
await page.waitForTimeout(300);

// The daemon's health popover.
await page.click('.sb-daemon');
await page.waitForSelector('.hpop');
await page.waitForTimeout(250);
await shot('health-popover');
await page.keyboard.press('Escape');

// The palette: Ctrl+K, then a filter.
await page.keyboard.press('Control+k');
await page.waitForSelector('.pal');
await page.waitForTimeout(250);
await shot('palette');
await page.keyboard.type('plan');
await page.waitForTimeout(250);
await shot('palette-filtered');
console.log('palette results:', await page.$eval('.pal-count', (el) => el.textContent));
await page.keyboard.press('Escape');
await page.waitForTimeout(200);

// The daemon-restarted item in the inbox: Wake previous panes (n) and Dismiss.
await page.click('.top .need-pill');
await page.waitForSelector('.needs-drawer .ib-row');
await page.click('.ib-row[data-attention="daemon-restarted-demo"]');
await page.waitForTimeout(350);
await shot('inbox-daemon-restarted');
console.log('restart actions:', await page.$$eval('.needs-drawer .ib-detail .need-actions button', (nodes) => nodes.map((node) => node.textContent)));
await page.keyboard.press('Escape');
await page.waitForTimeout(300);
// The Plan view's terminal tabs use the same pane frame: a regression check.
await page.click('.top .seg [role="tab"]:nth-child(1)');
await page.waitForTimeout(600);
await shot('plan-view-terminal');
await browser.close();
