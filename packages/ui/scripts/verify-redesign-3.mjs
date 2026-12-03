// Screenshots and layout checks for the orchestrator-first Plan view.
// Serves dist/ in demo mode; run after `pnpm build`:
//   node scripts/verify-redesign-3.mjs
// Output: docs/verification/ui-redesign-3/*.png and results.json (VERIFY_OUT=<dir> writes elsewhere).
import { chromium } from 'playwright-core';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { existsSync, mkdirSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/ui-redesign-3');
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
const shot = (page, name) => page.screenshot({ path: path.join(outDir, name) });

async function selectPlan(page, title) {
  await page.waitForSelector('.side .plan-item', { timeout: 15000 });
  for (const ws of await page.$$('.ws-group .ws[aria-expanded="false"]')) await ws.click();
  await page.locator('.side .plan-item', { has: page.locator('.t', { hasText: title }) }).first().click();
  await page.waitForFunction((t) => document.querySelector('.orch-head h2')?.textContent === t
    || document.querySelector('.orch-agent-name') && !document.querySelector('.plan-panel'), title);
}

async function openPlan(context, width, title, height = 900) {
  const page = await context.newPage();
  await page.setViewportSize({ width, height });
  page.on('pageerror', (e) => errors.push(`page: ${e.message}`));
  page.on('console', (m) => { if (m.type() === 'error') errors.push(`console: ${m.text()}`); });
  await page.goto(base);
  await selectPlan(page, title);
  await page.mouse.move(width - 1, height - 1);
  await page.waitForTimeout(250);
  return page;
}

const rect = (page, selector) => page.evaluate((s) => {
  const r = document.querySelector(s)?.getBoundingClientRect();
  return r ? { x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height), right: Math.round(r.right), bottom: Math.round(r.bottom) } : null;
}, selector);
// Tag the terminal node so a remount (a new PTY binding) is detectable.
const tagTerminal = (page) => page.evaluate(() => { const el = document.querySelector('#orch-panel-terminal > *'); if (el) el.__verifyTag = 'kept'; return !!el; });
const terminalKept = (page) => page.evaluate(() => document.querySelector('#orch-panel-terminal > *')?.__verifyTag === 'kept');

const panelFacts = (page) => page.evaluate(() => {
  const panel = document.querySelector('.plan-panel');
  const mono = panel ? [...panel.querySelectorAll('*')].filter((el) => {
    if (!el.childNodes.length || ![...el.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim())) return false;
    return /mono|consolas|menlo/i.test(getComputedStyle(el).fontFamily);
  }).map((el) => el.className || el.tagName) : [];
  const next = Object.fromEntries([...document.querySelectorAll('.pstep')].map((row) => [row.dataset.stage,
    [...row.querySelectorAll('.pnext button')].filter((b) => b.getBoundingClientRect().width && getComputedStyle(b).visibility !== 'hidden').map((b) => b.textContent)]));
  const menus = [...document.querySelectorAll('.pmenu-trigger')];
  const scroll = document.querySelector('.plan-panel-scroll');
  return {
    mono, next,
    menusShown: menus.filter((b) => Number(getComputedStyle(b).opacity) >= 0.4).length, menus: menus.length,
    scrollY: scroll ? getComputedStyle(scroll).overflowY : null,
  };
});

// 1. Wide layouts: orchestrator left at full height, plan panel right.
for (const width of [1440, 1024]) {
  const context = await browser.newContext({ reducedMotion: 'reduce' });
  const page = await openPlan(context, width, 'WF Migration · retry');
  const agent = await rect(page, '.orch-agent');
  const panel = await rect(page, '.plan-panel');
  const main = await rect(page, 'main.orch');
  record(`split-${width}`, agent && panel && agent.right <= panel.x && panel.w === 380 && panel.right === main.right && main.bottom - agent.bottom <= 20 && agent.y - main.y <= 20,
    `orchestrator ${agent?.x}..${agent?.right} x ${agent?.y}..${agent?.bottom}; plan panel ${panel?.x}..${panel?.right} (${panel?.w}px); view ${main?.y}..${main?.bottom}`);
  const heading = await page.evaluate(() => {
    const kids = [...document.querySelectorAll('.orch-agent-heading > *')].map((el) => el.getBoundingClientRect()).filter((r) => r.width);
    const overlaps = kids.some((r, i) => i && r.left < kids[i - 1].right - 0.5);
    const name = document.querySelector('.orch-agent-name');
    return { overlaps, nameText: name.textContent, nameClipped: name.scrollWidth > name.clientWidth };
  });
  record(`orchestrator-header-${width}`, !heading.overlaps && !heading.nameClipped, `"${heading.nameText}" on one line; overlap ${heading.overlaps}; name clipped ${heading.nameClipped}`);
  const f = await panelFacts(page);
  record(`next-actions-${width}`, f.next['st-rev']?.join() === 'Start' && f.next['st-bt']?.join() === 'Approve' && f.next['st-impl']?.includes('Mark done') && f.next['st-arch']?.length === 0,
    Object.entries(f.next).map(([id, labels]) => `${id}: ${labels.join('+') || '-'}`).join(', '));
  record(`menus-visible-${width}`, f.menus > 0 && f.menusShown === f.menus, `${f.menusShown}/${f.menus} "..." triggers visible without hover`);
  record(`mono-${width}`, f.mono.length === 0, f.mono.length ? f.mono.join(', ') : 'no monospace in the plan panel');
  record(`own-scroll-${width}`, f.scrollY === 'auto', `plan panel scroll overflow-y: ${f.scrollY}`);
  await shot(page, `plan-${width}.png`);

  // Settings open over the plan panel; the terminal does not move.
  await tagTerminal(page);
  const before = await rect(page, '.orch-agent');
  await page.click('.plan-panel [aria-label="Plan settings"]');
  await page.waitForSelector('.plan-settings');
  const settings = await rect(page, '.plan-settings');
  const after = await rect(page, '.orch-agent');
  const panelNow = await rect(page, '.plan-panel');
  record(`settings-over-panel-${width}`, settings.x >= panelNow.x && settings.right <= panelNow.right && JSON.stringify(before) === JSON.stringify(after) && await terminalKept(page),
    `settings ${settings.x}..${settings.right} inside panel ${panelNow.x}..${panelNow.right}; orchestrator unchanged ${JSON.stringify(before) === JSON.stringify(after)}`);
  await page.mouse.move(width - 1, 899);
  await shot(page, `plan-settings-${width}.png`);
  await page.keyboard.press('Escape');
  await page.close();
  await context.close();
}

// 2. Step actions: right-click menu, inline rename, selected step.
{
  const context = await browser.newContext({ reducedMotion: 'reduce' });
  const page = await openPlan(context, 1440, 'Checkout redesign');
  await page.click('.pstep[data-stage="st-events"] .pkind-label', { button: 'right' });
  await page.waitForSelector('[role="menu"]');
  const menu = await page.evaluate(() => ({
    items: [...document.querySelectorAll('[role="menuitem"]')].map((b) => b.textContent),
    focused: document.activeElement?.textContent,
  }));
  record('right-click-menu', menu.items.join(',') === 'Start,Edit,Remove' && menu.focused === 'Start', `items ${menu.items.join(',')}, focused ${menu.focused}`);
  await shot(page, 'plan-right-click-1440.png');
  await page.keyboard.press('Escape');

  await page.hover('.pstep[data-stage="st-events"] .ptitle');
  await page.waitForTimeout(200);
  const pencil = await page.evaluate(() => getComputedStyle(document.querySelector('.pstep[data-stage="st-events"] .ppencil')).opacity);
  record('pencil-on-hover', pencil === '1', `pencil opacity on hover: ${pencil}`);
  await page.click('.pstep[data-stage="st-events"] .ptitle');
  await page.waitForSelector('.ptitle-input');
  await page.keyboard.type('Wire analytics + consent events');
  await shot(page, 'plan-rename-1440.png');
  await page.keyboard.press('Enter');
  await page.waitForTimeout(150);
  const renamed = await page.evaluate(() => document.querySelector('.pstep[data-stage="st-events"] .ptitle-text')?.textContent);
  record('rename-enter-saves', renamed === 'Wire analytics + consent events', `title after Enter: ${renamed}`);
  await page.click('.pstep[data-stage="st-events"] .ptitle');
  await page.keyboard.type('throwaway');
  await page.keyboard.press('Escape');
  const kept = await page.evaluate(() => document.querySelector('.pstep[data-stage="st-events"] .ptitle-text')?.textContent);
  record('rename-esc-cancels', kept === 'Wire analytics + consent events', `title after Esc: ${kept}`);

  await page.click('.pstep[data-stage="st-summary"] .pstate');
  const detail = await page.evaluate(() => [...document.querySelectorAll('.pstep[data-stage="st-summary"] .pdetail-actions button')].map((b) => b.textContent));
  record('selected-step-actions', detail.includes('Mark done'), `selected step action row: ${detail.join(', ')}`);
  await page.mouse.move(1439, 899);
  await shot(page, 'plan-selected-1440.png');
  await page.close();
  await context.close();
}

// 3. Resize and collapse persist across reloads; the terminal never remounts.
{
  const context = await browser.newContext({ reducedMotion: 'reduce' });
  const page = await openPlan(context, 1440, 'WF Migration · retry');
  await tagTerminal(page);
  const agent0 = await rect(page, '.orch-agent');
  const handle = await rect(page, '.plan-resize');
  const y = handle.y + 300;
  await page.mouse.move(handle.x + 4, y);
  await page.mouse.down();
  await page.mouse.move(handle.x - 146, y, { steps: 6 });
  await page.mouse.up();
  await page.waitForTimeout(150);
  const panel1 = await rect(page, '.plan-panel');
  const agent1 = await rect(page, '.orch-agent');
  record('resize-drag', panel1.w === 530 && agent0.w - agent1.w === 150 && await terminalKept(page), `panel 380 -> ${panel1.w}px; orchestrator ${agent0.w} -> ${agent1.w}px; terminal kept ${await terminalKept(page)}`);
  const drag = async (toX) => {
    const edge = await rect(page, '.plan-resize');
    await page.mouse.move(edge.x + 4, y);
    await page.mouse.down();
    await page.mouse.move(toX, y, { steps: 4 });
    await page.mouse.up();
  };
  await drag(300);
  const clampMax = (await rect(page, '.plan-panel')).w;
  await drag(1400);
  const clampMin = (await rect(page, '.plan-panel')).w;
  record('resize-clamp', clampMax === 560 && clampMin === 300, `drag far left -> ${clampMax}px, far right -> ${clampMin}px`);
  await page.focus('.plan-resize');
  for (let i = 0; i < 3; i++) await page.keyboard.press('ArrowLeft');
  await page.reload();
  await selectPlan(page, 'WF Migration · retry');
  const stored = await page.evaluate(() => localStorage.getItem('sambl:plan-panel:width'));
  const panel2 = await rect(page, '.plan-panel');
  record('resize-persists', panel2.w === 360 && stored === '360', `after reload: ${panel2.w}px (localStorage ${stored})`);

  await tagTerminal(page);
  await page.click('[aria-label="Collapse plan panel"]');
  const rail = await rect(page, '.plan-rail');
  const agent3 = await rect(page, '.orch-agent');
  record('collapse-rail', rail && rail.w === 40 && !(await rect(page, '.plan-panel')) && await terminalKept(page),
    `rail ${rail?.w}px; orchestrator widened to ${agent3.w}px; terminal kept ${await terminalKept(page)}`);
  await page.mouse.move(1439, 899);
  await shot(page, 'plan-collapsed-1440.png');
  await page.reload();
  await selectPlan(page, 'WF Migration · retry');
  await page.waitForTimeout(300);
  const stillCollapsed = await page.evaluate(() => !!document.querySelector('.plan-rail') && !document.querySelector('.plan-panel'));
  record('collapse-persists', stillCollapsed, `after reload collapsed=${stillCollapsed} (localStorage ${await page.evaluate(() => localStorage.getItem('sambl:plan-panel:collapsed'))})`);
  await tagTerminal(page);
  await page.click('[aria-label="Expand plan panel"]');
  record('expand-keeps-terminal', await terminalKept(page) && (await rect(page, '.plan-panel')).w === 360, `expanded to ${(await rect(page, '.plan-panel')).w}px; terminal kept ${await terminalKept(page)}`);
  await page.close();
  await context.close();
}

// 4. 800px: the plan is a drawer over the full-width orchestrator.
{
  const context = await browser.newContext({ reducedMotion: 'reduce' });
  // The sidebar's plan list is off-canvas at 800px: pick the plan wide, then narrow the window.
  const page = await openPlan(context, 1440, 'WF Migration · retry');
  await page.setViewportSize({ width: 800, height: 900 });
  await page.waitForSelector('.orch-plan-toggle');
  await page.mouse.move(799, 899);
  await page.waitForTimeout(250);
  const main = await rect(page, 'main.orch');
  const agent = await rect(page, '.orch-agent');
  const hidden = !(await rect(page, '.plan-panel')) && !(await rect(page, '.plan-rail'));
  record('narrow-full-width', hidden && main.w - agent.w <= 24, `plan hidden ${hidden}; orchestrator ${agent.w}px of ${main.w}px`);
  await shot(page, 'plan-800.png');
  await tagTerminal(page);
  await page.click('.orch-plan-toggle');
  await page.waitForSelector('.plan-panel.is-drawer');
  const drawer = await rect(page, '.plan-panel');
  const agentAfter = await rect(page, '.orch-agent');
  const position = await page.evaluate(() => getComputedStyle(document.querySelector('.plan-panel')).position);
  record('narrow-drawer', position === 'absolute' && drawer.right === main.right && agentAfter.w === agent.w && await terminalKept(page),
    `drawer ${drawer.x}..${drawer.right} (${position}); orchestrator still ${agentAfter.w}px; terminal kept ${await terminalKept(page)}`);
  await page.mouse.move(10, 890);
  await shot(page, 'plan-800-drawer.png');
  await page.click('.plan-panel [aria-label="Plan settings"]');
  await page.waitForSelector('.plan-settings');
  const settings = await rect(page, '.plan-settings');
  record('narrow-settings-in-drawer', settings.x >= drawer.x && settings.right <= drawer.right, `settings ${settings.x}..${settings.right} in drawer ${drawer.x}..${drawer.right}`);
  await shot(page, 'plan-800-settings.png');
  await page.keyboard.press('Escape');
  await page.keyboard.press('Escape');
  await page.waitForTimeout(150);
  record('narrow-esc-closes', !(await rect(page, '.plan-panel')), 'Esc closes settings, then the drawer');
  await page.close();
  await context.close();
}

record('console', errors.length === 0, errors.length ? errors.join(' | ') : 'no page or console errors');
writeFileSync(path.join(outDir, 'results.json'), JSON.stringify(results, null, 2));
await browser.close();
server.close();
if (results.some((r) => !r.pass)) process.exitCode = 1;
