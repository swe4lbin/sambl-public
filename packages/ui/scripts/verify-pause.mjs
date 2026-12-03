// Screenshots and checks for plan pause/resume in the UI (Plan header, notice, steps, Home, sidebar, palette).
// Serves dist/ in demo mode; run after `pnpm build`:
//   node scripts/verify-pause.mjs
// Output: docs/verification/pause/*.png and results.json (VERIFY_OUT=<dir> writes elsewhere).
import { chromium } from 'playwright-core';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { existsSync, mkdirSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/pause');
mkdirSync(outDir, { recursive: true });

const MIME = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml' };
const server = createServer(async (req, res) => {
  try {
    let p = decodeURIComponent(new URL(req.url, 'http://x').pathname);
    if (p === '/') p = '/index.html';
    const data = await readFile(path.join(root, 'dist', p.slice(1)));
    res.writeHead(200, { 'content-type': MIME[path.extname(p)] ?? 'application/octet-stream' });
    res.end(data);
  } catch { res.writeHead(404); res.end(); }
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const base = `http://127.0.0.1:${server.address().port}/?demo=1`;

const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
const results = [];
const errors = [];
const record = (id, pass, detail) => {
  results.push({ id, pass, detail });
  console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
};

async function open(width, height = 860, reducedMotion = 'reduce') {
  const page = await browser.newPage({ viewport: { width, height }, reducedMotion });
  page.on('pageerror', (e) => errors.push(`${width}: page: ${e.message}`));
  page.on('console', (m) => { if (m.type() === 'error') errors.push(`${width}: console: ${m.text()}`); });
  await page.goto(base);
  await page.waitForSelector('.home .home-date', { timeout: 15000 });
  return page;
}
const shot = (page, file, clip) => page.screenshot({ path: path.join(outDir, file), ...(clip ? { clip } : {}) });
async function openPlan(page, title) {
  await page.click(`.plan-item:has-text("${title}")`);
  await page.waitForSelector('.top-plan .pause-btn');
  await page.waitForTimeout(150);
}
const text = (page, selector) => page.locator(selector).first().textContent();
const panelClip = async (page) => {
  const box = await page.locator('.plan-panel').boundingBox();
  return { x: box.x, y: box.y, width: box.width, height: Math.min(box.height, 560) };
};

// Home: pause one plan from its card; the summary counts it, the card reads Paused.
{
  const page = await open(1280, 1000);
  const summaryBefore = await text(page, '.home-summary');
  await page.click('.plan-card[data-plan="run-213"] .plan-card-pause');
  await page.waitForSelector('.plan-card[data-plan="run-213"] .plan-card-pause:has-text("Resume")');
  const summary = await text(page, '.home-summary');
  record('home-summary', /1 paused/.test(summary) && !/1 paused/.test(summaryBefore), `before "${summaryBefore}", after "${summary}"`);
  const status = await page.locator('.plan-card[data-plan="run-213"]').getAttribute('data-status');
  const labels = await page.locator('.plan-card[data-plan="run-213"] .home-status').allTextContents();
  record('home-card-paused', labels.includes('Paused'), `card status ${status}, labels ${JSON.stringify(labels)}`);
  record('home-view-kept', await page.locator('.home').count() === 1, 'pausing from a card stays on Home');
  await shot(page, 'home-paused.png');

  // Sidebar: the paused row shows the pause glyph; its hover actions offer Resume.
  const row = page.locator('.plan-row[data-plan="run-213"]');
  record('sidebar-glyph', await row.locator('.plan-paused-icon').count() === 1 && await row.locator('.plan-dot').count() === 0, 'pause glyph replaces the status dot');
  await row.hover();
  await page.waitForTimeout(200);
  const resume = row.locator('button[aria-label="Resume plan Endpoint sweep"]');
  record('sidebar-resume', await resume.isVisible(), 'row hover shows Resume');
  const side = await page.locator('#sidebar').boundingBox();
  await shot(page, 'sidebar-paused-row.png', { x: side.x, y: side.y, width: side.width, height: Math.min(side.height, 460) });
  // Keyboard: the row action is reachable and shows focus.
  await resume.focus();
  await page.keyboard.press('Shift+Tab');
  await page.keyboard.press('Tab');
  const focusRing = await resume.evaluate((el) => el === document.activeElement && getComputedStyle(el).outlineStyle !== 'none');
  record('sidebar-focus', focusRing, 'Resume row action takes visible keyboard focus');
  await resume.press('Enter');
  await page.waitForSelector('.plan-row[data-plan="run-213"] .plan-dot');
  record('sidebar-resumed', true, 'Enter on the row action resumes the plan');
  await page.close();
}

// Plan view: button, dropdown, confirmation, stopped notice, interrupted step, disabled Start.
for (const width of [1440, 1280]) {
  const page = await open(width);
  await openPlan(page, 'WF Migration');
  const button = page.locator('.top-plan .pause-btn');
  record(`plan-button-${width}`, (await button.textContent()) === 'Pause', 'header shows Pause beside the gear');
  if (width === 1280) await shot(page, 'plan-header-pause.png', await panelClip(page));
  await page.locator('.top-plan .pause-more').focus();
  await page.keyboard.press('ArrowDown');
  const item = page.locator('.pause-menu [role="menuitem"]');
  record(`plan-menu-${width}`, (await item.textContent()) === 'Pause now (stop running workers)' && await item.evaluate((el) => el === document.activeElement), 'ArrowDown opens the menu with focus on its item');
  if (width === 1280) await shot(page, 'plan-pause-menu.png', await panelClip(page));
  await page.keyboard.press('Enter');
  const confirm = page.locator('.pause-confirm');
  const question = await confirm.textContent();
  record(`plan-confirm-${width}`, /Stop 1 running worker\?/.test(question), question);
  if (width === 1280) await shot(page, 'plan-pause-confirm.png', await panelClip(page));
  const overflow = await page.evaluate(() => {
    const menu = document.querySelector('.pause-confirm').getBoundingClientRect();
    return menu.left < 0 || menu.right > window.innerWidth;
  });
  record(`plan-confirm-inside-${width}`, !overflow, 'confirmation stays inside the window');
  await confirm.locator('button:has-text("Stop 1 running worker")').click();
  await page.waitForSelector('.plan-paused-notice');
  const notice = await text(page, '.plan-paused-notice');
  record(`plan-notice-stopped-${width}`, notice.includes('Paused, workers stopped.'), notice);
  const interrupted = await text(page, '.pstep[data-stage="st-impl"] .pstate');
  record(`plan-interrupted-${width}`, interrupted === 'Interrupted, will resume', `step row reads "${interrupted}"`);
  const start = page.locator('.pstep[data-stage="st-rev"] .pnext-btn:has-text("Start")');
  const disabled = await start.getAttribute('aria-disabled');
  const tip = await start.getAttribute('title');
  record(`plan-start-disabled-${width}`, disabled === 'true' && /paused/.test(tip ?? ''), `aria-disabled=${disabled}, title "${tip}"`);
  const status = await page.locator('.plan-panel .orch-status').getAttribute('data-status');
  record(`plan-status-${width}`, status === 'needs-approval', `status stays ${status}: a proposed step still needs approval`);
  if (width === 1280) {
    await start.focus();
    await shot(page, 'plan-paused-workers-stopped.png', await panelClip(page));
  }
  // The notice is text only: Resume lives in the header.
  const resumes = await page.evaluate(() => [...document.querySelectorAll('.plan-panel button')].filter((b) => b.textContent.trim() === 'Resume').length);
  const noticeButtons = await page.locator('.plan-paused-notice button').count();
  record(`plan-single-resume-${width}`, resumes === 1 && noticeButtons === 0, `${resumes} Resume button(s) in the plan panel, ${noticeButtons} in the notice`);
  await button.click();
  await page.waitForSelector('.plan-paused-notice', { state: 'detached' });
  record(`plan-resumed-${width}`, (await button.textContent()) === 'Pause', 'header Resume clears the notice');
  await page.close();
}

// Gentle pause on a plan with nothing to approve: the status reads Paused.
{
  const page = await open(1280);
  await openPlan(page, 'Checkout redesign');
  await page.click('.top-plan .pause-btn');
  await page.waitForSelector('.plan-paused-notice');
  const notice = await text(page, '.plan-paused-notice');
  record('plan-notice-gentle', notice.includes('Paused. Running steps finish, nothing new starts.'), notice);
  const clipped = await page.evaluate(() => {
    const el = document.querySelector('.plan-paused-text');
    return { clipped: el.scrollWidth > el.clientWidth, style: getComputedStyle(el).textOverflow };
  });
  record('plan-notice-wraps', !clipped.clipped && clipped.style !== 'ellipsis', JSON.stringify(clipped));
  const status = await text(page, '.plan-panel .orch-status');
  record('plan-status-paused', status === 'Paused', `status "${status}"`);
  record('plan-resume-label', (await text(page, '.top-plan .pause-btn')) === 'Resume', 'header button reads Resume');
  await shot(page, 'plan-paused-gentle.png', await panelClip(page));
  await shot(page, 'plan-paused-gentle-full.png');

  // Palette: Resume plan for the current plan.
  await page.keyboard.press('Control+k');
  await page.fill('.pal > input', 'plan');
  const rows = await page.locator('.pal-list .row .t').allTextContents();
  record('palette-resume', rows.includes('Resume plan') && !rows.includes('Pause plan'), JSON.stringify(rows.slice(0, 8)));
  await shot(page, 'palette-resume.png');
  await page.fill('.pal > input', 'Resume plan');
  await page.keyboard.press('Enter');
  await page.waitForSelector('.plan-paused-notice', { state: 'detached' });
  record('palette-resumed', (await text(page, '.top-plan .pause-btn')) === 'Pause', 'palette Resume plan resumes it');
  await page.close();
}

// Narrow windows: the header and notice fit the drawer.
for (const width of [480, 900]) {
  const page = await open(width);
  // The sidebar is a drawer here: select the plan through the DOM, then open the plan drawer.
  await page.evaluate(() => {
    const item = [...document.querySelectorAll('.plan-item')].find((el) => el.textContent.includes('Checkout'));
    item?.click();
  });
  await page.waitForSelector('.orch-plan-toggle', { timeout: 5000 }).catch(() => {});
  await page.locator('.orch-plan-toggle').click({ timeout: 2000 }).catch(() => {});
  await page.waitForSelector('.top-plan .pause-btn', { timeout: 5000 });
  await page.click('.top-plan .pause-btn');
  await page.waitForSelector('.plan-paused-notice');
  const fits = await page.evaluate(() => {
    const panel = document.querySelector('.plan-panel').getBoundingClientRect();
    const parts = ['.orch-title-row', '.pause-control', '.plan-paused-notice', '.orch-settings-gear'].map((s) => document.querySelector(s).getBoundingClientRect());
    return parts.every((r) => r.left >= panel.left - 1 && r.right <= panel.right + 1);
  });
  record(`narrow-fit-${width}`, fits, 'title row, pause control and notice stay inside the plan drawer');
  await shot(page, `plan-paused-${width}.png`);
  await page.close();
}

// Reduced motion: the confirmation pops in without animation.
{
  const page = await open(1280, 860, 'reduce');
  await openPlan(page, 'WF Migration');
  await page.click('.top-plan .pause-more');
  await page.click('.pause-menu [role="menuitem"]');
  const animation = await page.locator('.pause-confirm').evaluate((el) => getComputedStyle(el).animationName);
  record('reduced-motion', animation === 'none', `pause-confirm animation-name: ${animation}`);
  await page.keyboard.press('Escape');
  const closed = await page.locator('.pause-confirm').count() === 0;
  const refocused = await page.locator('.top-plan .pause-more').evaluate((el) => el === document.activeElement);
  record('confirm-escape', closed && refocused, 'Escape closes the confirmation and returns focus to the menu button');
  await page.close();
}

record('no-errors', errors.length === 0, errors.length ? errors.join(' | ') : 'no page or console errors');
writeFileSync(path.join(outDir, 'results.json'), JSON.stringify({ results, errors }, null, 2));
await browser.close();
server.close();
const failed = results.filter((r) => !r.pass);
console.log(`${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
