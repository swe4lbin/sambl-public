// Demo-mode screenshots of the step view (stage "Step view: open a step big, details beside its terminal"):
// a running step with its terminal beside the details, a step brief answered in the view, a done step with its
// worker report, a failed step, the terminal over the whole width, and the narrow tabbed layout. Each state also
// prints what it checks (layout, the terminal's screen, focus); a failed check sets the exit code.
// Needs the Vite dev server on :5781 (`npx vite --port 5781 --strictPort` in packages/ui) and SHOTS=<dir>.
import { chromium } from 'playwright-core';
import { mkdirSync } from 'node:fs';
import { closeOverview } from './lib/ui-e2e.mjs';

const out = process.env.SHOTS;
if (!out) throw new Error('set SHOTS');
mkdirSync(out, { recursive: true });
let failures = 0;
const check = (ok, what) => { console.log(ok ? 'ok  ' : 'FAIL', what); if (!ok) failures += 1; };

const state = (page) => page.evaluate(() => {
  const view = document.querySelector('.step-view');
  if (!view) return null;
  const active = document.activeElement;
  return {
    step: view.dataset.step,
    layout: view.dataset.layout,
    pos: view.querySelector('.pbs-pos')?.textContent,
    screen: view.querySelector('.sv-term')?.dataset.screen ?? null,
    details: !!view.querySelector('.sv-details'),
    title: view.querySelector('.sv-title')?.textContent ?? null,
    reports: view.querySelectorAll('.sv-report').length,
    failure: !!view.querySelector('.sv-failure'),
    cards: [...view.querySelectorAll('.brief-card')].map((card) => card.dataset.brief),
    focusInView: !!active?.closest('.step-view'),
    active: active ? `${active.tagName}.${String(active.className).slice(0, 40)}` : null,
  };
});

const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
page.on('pageerror', (error) => { if (!/localStorage/.test(error.message)) console.log('pageerror', error.message); });
await page.goto('http://localhost:5781/?demo=1', { waitUntil: 'networkidle' });
await page.waitForSelector('.hc-home[data-open], .orch-head', { timeout: 60_000 });
await closeOverview(page);

// 1. Running step: a graph node click opens the view, its worker terminal (the demo's last screen) on the right.
await page.click('.gnode[data-step="st-impl"]');
await page.waitForSelector('.step-view');
await page.waitForTimeout(600);
let s = await state(page);
console.log('running', JSON.stringify(s));
check(s?.step === 'st-impl' && s.layout === 'split' && s.details, 'running: split with details');
check(s?.screen === 'text' || s?.screen === 'live', 'running: worker terminal shown');
check(s?.focusInView, 'running: focus in the view');
await page.screenshot({ path: `${out}/step-view-running.png` });

// 2. A step brief answered in the view: the first card, choice 1, Ctrl+Enter.
const brief = s?.cards[0];
check(!!brief, 'running: the step briefs show as cards');
if (brief) {
  await page.$eval(`.step-view .brief-card[data-brief="${brief}"]`, (card) => { card.scrollIntoView({ block: 'center' }); card.focus(); });
  await page.waitForTimeout(300);
  await page.screenshot({ path: `${out}/step-view-brief-open.png` });
  await page.keyboard.press('1');
  await page.waitForTimeout(200);
  await page.keyboard.press('Control+Enter');
  await page.waitForTimeout(120);
  await page.$eval(`.step-view .brief-card[data-brief="${brief}"]`, (card) => card.scrollIntoView({ block: 'center' })).catch(() => {});
  await page.screenshot({ path: `${out}/step-view-brief-answered.png` });
  await page.waitForTimeout(1500);
  const after = await state(page);
  console.log('answered', JSON.stringify(after));
  check(!after?.cards.includes(brief) || await page.$eval(`.step-view .brief-card[data-brief="${brief}"]`, (card) => card.textContent.includes('nswered') || card.closest('[data-phase]')?.dataset.phase !== 'live').catch(() => true), 'answered: the brief left or reads answered');
}

// 3. Done step with its worker report: H from step 2 goes to step 1.
await page.$eval('.step-view', (node) => node.focus());
await page.keyboard.press('h');
await page.waitForTimeout(400);
s = await state(page);
console.log('done', JSON.stringify(s));
check(s?.step === 'st-arch' && s.pos?.startsWith('1 of'), 'H: previous step');
check((s?.reports ?? 0) > 0, 'done: worker report shown');
await page.$eval('.step-view .sv-attempts', (node) => node.scrollIntoView({ block: 'start' }));
await page.waitForTimeout(200);
await page.screenshot({ path: `${out}/step-view-done-report.png` });
await page.keyboard.press('l');
await page.waitForTimeout(300);
check((await state(page))?.step === 'st-impl', 'L: next step');

// 4. The terminal over the whole width, then back.
await page.click('.sv-layout button:text-is("Terminal")');
await page.waitForTimeout(300);
s = await state(page);
check(s?.layout === 'terminal' && !s.details, 'toggle: terminal alone');
await page.screenshot({ path: `${out}/step-view-terminal-wide.png` });
await page.click('.sv-layout button:text-is("Terminal")');
await page.waitForTimeout(200);
check((await state(page))?.layout === 'split', 'toggle: back to the split');

// 5. Esc: back to the plan, focus on the step's graph node.
await page.keyboard.press('Escape');
await page.waitForTimeout(300);
const back = await page.evaluate(() => ({ open: !!document.querySelector('.step-view'), focus: document.activeElement?.getAttribute('data-step') }));
console.log('esc', JSON.stringify(back));
check(!back.open && back.focus === 'st-impl', 'Esc: closed, focus back on the step');

// 6. A failed step: the plan "Fix loop", step 2.
await page.click('.side .plan-item .t:text-is("Fix loop")').catch(() => console.log('no "Fix loop" in the sidebar'));
await page.waitForTimeout(600);
if (await page.$('.gnode[data-step="st-verify"], .gtile[data-step="st-verify"]')) {
  await page.click('.gnode[data-step="st-verify"], .gtile[data-step="st-verify"]');
  await page.waitForSelector('.step-view');
  await page.waitForTimeout(500);
  s = await state(page);
  console.log('failed', JSON.stringify(s));
  check(s?.failure, 'failed: failure text');
  await page.screenshot({ path: `${out}/step-view-failed.png` });
  await page.keyboard.press('Escape');
} else check(false, 'failed: step st-verify in the graph');

// 7. Narrow window (the sheet under 760 px): details and terminal as tabs.
await page.setViewportSize({ width: 1000, height: 900 });
await page.goto('http://localhost:5781/?demo=1', { waitUntil: 'networkidle' });
await page.waitForSelector('.hc-home[data-open], .orch-head', { timeout: 60_000 });
await closeOverview(page);
await page.click('.gnode[data-step="st-impl"]');
await page.waitForSelector('.step-view');
await page.waitForTimeout(500);
s = await state(page);
console.log('narrow', JSON.stringify(s));
check(s?.layout === 'tabs', 'narrow: tabs');
await page.screenshot({ path: `${out}/step-view-narrow-details.png` });
await page.click('#sv-tab-terminal');
await page.waitForTimeout(300);
await page.screenshot({ path: `${out}/step-view-narrow-terminal.png` });

await browser.close();
console.log(failures ? `${failures} failed` : 'all passed');
process.exit(failures ? 1 : 0);
