// Screenshots and layout checks for the quiet Plan view (v4: docs/mockups/v4/02-plan.html).
// Serves dist/ in demo mode; run after `pnpm build`:
//   node scripts/verify-plan-view.mjs
// Output: docs/verification/ui-redesign-2/plan-*.png and plan-results.json, or VERIFY_OUT=<absolute dir>.
//
// v4 facts checked: the plan header (16 px / 600 title, status chip, segmented progress with a mono count)
// sits above the pipeline graph, which sits above the terminals + plan panel split; the plan panel has
// Steps / Step / Checks / Briefs tabs; every step row carries its next move as a flat button and a dimmed
// "..." menu that brightens on hover; monospace only for numbers, ids, times and terminal output (.mono);
// chromatic text only where v4 means it (needs-you, failed); 28 px list rows; parallel groups bracketed in
// the list and stacked in one graph column; the row menu opens by keyboard; the Messages tab keeps the
// orchestrator terminal mounted.
import { chromium } from 'playwright-core';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { existsSync, mkdirSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { closeOverview } from './lib/ui-e2e.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = process.env.VERIFY_OUT ? path.resolve(process.env.VERIFY_OUT) : path.resolve(root, '../../docs/verification/ui-redesign-2');
mkdirSync(outDir, { recursive: true });

const MIME = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml', '.woff2': 'font/woff2', '.json': 'application/json' };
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

// Loads the demo, closes the Overview (it covers the UI on load), picks the plan in the sidebar and lands on
// the plan panel's Steps tab.
async function openPlan(width, title, height = 900) {
  const page = await browser.newPage({ viewport: { width, height }, reducedMotion: 'reduce' });
  page.on('pageerror', (e) => errors.push(`page: ${e.message}`));
  page.on('console', (m) => { if (m.type() === 'error') errors.push(`console: ${m.text()}`); });
  await page.goto(base);
  await page.waitForSelector('.hc-home, .side', { timeout: 15000 });
  await closeOverview(page);
  await page.waitForSelector('.side .plan-item', { timeout: 15000 });
  for (const ws of await page.$$('.ws-group .ws[aria-expanded="false"]')) await ws.click();
  await page.locator('.side .plan-item', { has: page.locator('.t', { hasText: title }) }).first().click();
  await page.waitForSelector('.orch-head h2');
  await page.waitForFunction((t) => document.querySelector('.orch-head h2')?.textContent === t, title);
  await page.click('#plan-tab-steps');
  await page.waitForSelector('.plan-panel .pipeline .pstep');
  await page.mouse.move(width - 1, height - 1);
  await page.waitForTimeout(250);
  return page;
}

// Style facts the v4 spec asks for, measured in the browser.
const facts = (page) => page.evaluate(() => {
  const orch = document.querySelector('.orch');
  const h2 = getComputedStyle(document.querySelector('.orch-head h2'));
  const box = (sel) => document.querySelector(sel)?.getBoundingClientRect();
  const head = box('.orch-head.plan-head');
  const graph = box('.plan-graph');
  const lower = box('.orch-lower');
  const agent = box('.orch-agent');
  const panel = box('.plan-panel');
  const stageRows = document.querySelectorAll('.pipeline .pstep').length;
  const nodes = [...document.querySelectorAll('.plan-graph .gnode')];
  const progress = document.querySelector('.orch-meta .orch-prog[role="progressbar"]');
  const count = progress?.querySelector('.prog-n');
  const isMono = (el) => /mono|consolas|menlo/i.test(getComputedStyle(el).fontFamily);
  // Monospace anywhere in the Plan view outside terminal output: v4 allows it only for numbers, ids, times
  // and marks (.mono, .prog-n counts, .kbd key hints, the branch ref, a brief's urgency mark) and the small
  // eyebrow label of a slider chip (.pd-chip span, plan-view.css).
  const monoAll = [...orch.querySelectorAll('*')].filter((el) => {
    if (el.closest('.term, .xterm, pre, .tphold')) return false;
    if (!el.childNodes.length || ![...el.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim())) return false;
    return isMono(el);
  });
  const monoStray = monoAll.filter((el) => !el.closest('.mono, .prog-n, .kbd, .orch-branch, .pd-chip, .brief-urgency, .need-mark')).map((el) => `${el.className || el.tagName}:${el.textContent.trim().slice(0, 24)}`);
  const monoExpected = {
    graphIndex: nodes.length > 0 && nodes.every((n) => isMono(n.querySelector('.n'))),
    graphTitle: nodes.length > 0 && nodes.every((n) => !isMono(n.querySelector('.stt'))),
    progressCount: !!count && isMono(count),
    title: !isMono(document.querySelector('.orch-head h2')),
  };
  // Chromatic text/background colors on visible header, graph and terminal-heading elements (not status dots).
  const chroma = new Set();
  const isChromatic = (c) => {
    const m = c.match(/rgba?\(([^)]+)\)/);
    if (!m) return false;
    const [r, g, b, a = 1] = m[1].split(/[\s,\/]+/).map(Number);
    return a > 0.2 && Math.max(r, g, b) - Math.min(r, g, b) > 40;
  };
  for (const el of orch.querySelectorAll('.orch-head *, .plan-graph *, .orch-agent-heading *')) {
    const cs = getComputedStyle(el);
    const b = el.getBoundingClientRect();
    if (!b.width || !b.height) continue;
    if (el.matches('.sdot, .pstate i, .orch-status i, .dot, .tk, .p-command-error, .prog-segs, .prog-segs *, .gn-bar, .gn-bar *')) continue;
    for (const c of [cs.color, cs.backgroundColor]) if (isChromatic(c) && el.textContent.trim()) chroma.add(`${el.className || el.tagName}=${c}`);
  }
  // The next move of every step, as a flat button on its row; the "..." trigger dimmed, not hidden.
  const nextButtons = [...document.querySelectorAll('.pipeline .pstep')].map((row) => [...row.querySelectorAll('.pnext .pnext-btn')].filter((b) => b.getBoundingClientRect().width).map((b) => b.textContent.trim()).join('+'));
  const otherRowButtons = [...document.querySelectorAll('.pipeline .pline .btn')].filter((b) => b.getBoundingClientRect().width).map((b) => b.textContent.trim());
  const triggers = [...document.querySelectorAll('.pipeline .pmenu-trigger')].map((b) => getComputedStyle(b).opacity);
  // A done row has no actions, so no menu; every other row (running: Mark done; queued: Start, Edit, Remove;
  // proposed: Approve, ...) has one.
  const unlockedRows = document.querySelectorAll('.pipeline .pstep:not(.done)').length;
  const menusOnUnlocked = [...document.querySelectorAll('.pipeline .pstep:not(.done)')].every((row) => row.querySelector('.pmenu-trigger')) && !document.querySelector('.pipeline .pstep.done .pmenu-trigger');
  const panelTabs = [...document.querySelectorAll('.plan-tabs [role="tab"]')].map((t) => t.childNodes[0]?.textContent?.trim());
  const near = (a, b, tol = 1) => Math.abs(a - b) <= tol;
  return {
    titleSize: h2.fontSize, titleWeight: h2.fontWeight,
    headerAboveGraph: !!head && !!graph && head.bottom <= graph.top + 1 && graph.bottom <= lower.top + 1,
    graphNodes: nodes.length, stageRows,
    progress: !!progress && !!progress.querySelector('.plan-segs, .prog-segs') && !!count && /^\d+\/\d+$/.test(count.textContent.trim()),
    removed: ['.eyebrow', '.orch-stats', '.orch-hero', '.orch-side', '.pcard', '.orch-progress-bar', '.orch-flow'].filter((s) => orch.querySelector(s)),
    monoStray, monoExpected, chroma: [...chroma],
    nextButtons, otherRowButtons, triggers, unlockedRows, menusOnUnlocked,
    split: !!agent && !!panel && !!lower && near(agent.left, lower.left) && near(agent.right, panel.left) && near(panel.right, lower.right) && near(agent.top, lower.top) && near(panel.top, lower.top),
    panelTabs,
  };
});

const CHROMA_OK = /^(orch-need|chip need[\w -]*|bmk|sp-checks failed|orch-tabs|.*orch-tab-label.*|.*\[data-state="needs"\].*)=/;

for (const width of [1440, 1024]) {
  const page = await openPlan(width, 'WF Migration · retry');
  const f = await facts(page);
  // v4 title: `.plan-head h2 { font: 600 16px/1.3 }` (plan-view.css).
  record(`title-${width}`, f.titleSize === '16px' && f.titleWeight === '600', `title ${f.titleSize}/${f.titleWeight} (v4: 16px/600)`);
  record(`header-${width}`, f.headerAboveGraph && f.progress && !f.removed.length,
    `header above graph above split: ${f.headerAboveGraph}, segmented progress with mono count: ${f.progress}, removed leftovers: ${f.removed.join(',') || 'none'}`);
  record(`graph-${width}`, f.graphNodes === 5 && f.stageRows === 5, `${f.graphNodes} graph nodes for ${f.stageRows} step rows`);
  record(`panel-tabs-${width}`, f.panelTabs.join(',') === 'Steps,Step,Checks,Briefs', `plan panel tabs: ${f.panelTabs.join(', ')}`);
  // run-214: done, running, queued, queued, proposed → nothing, Mark done, Start, Start, Approve.
  record(`buttons-${width}`, f.nextButtons.join(',') === ',Mark done,Start,Start,Approve' && f.otherRowButtons.length === 0 && f.menusOnUnlocked && f.triggers.length === f.unlockedRows && f.triggers.every((o) => Number(o) > 0.3 && Number(o) < 0.8),
    `next moves per row: [${f.nextButtons.join(' | ')}]; other row buttons: ${f.otherRowButtons.join(',') || 'none'}; ${f.triggers.length} "..." menus on ${f.unlockedRows} rows with actions (none on the done row), opacity without hover: ${[...new Set(f.triggers)].join(',')}`);
  record(`mono-${width}`, f.monoStray.length === 0 && Object.values(f.monoExpected).every(Boolean),
    (f.monoStray.length ? `monospace outside .mono: ${f.monoStray.join(', ')}; ` : 'monospace only under .mono and in terminal output; ') + `expected mono: ${JSON.stringify(f.monoExpected)}`);
  record(`accent-${width}`, f.chroma.every((c) => CHROMA_OK.test(c)), f.chroma.join(' | ') || 'no chromatic text');
  record(`split-${width}`, f.split, 'terminals and plan panel fill the split under the graph');
  // Hover a queued row: its "..." menu brightens.
  await page.hover('.pstep[data-stage="st-rev"] .pline');
  await page.waitForTimeout(200);
  const hovered = await page.$eval('.pstep[data-stage="st-rev"] .pmenu-trigger', (b) => getComputedStyle(b).opacity);
  record(`menu-hover-${width}`, hovered === '1', `"..." opacity on hover: ${hovered}`);
  await page.screenshot({ path: path.join(outDir, `plan-view-${width}.png`) });
  // The Checks tab lists this plan's checks in 28 px rows.
  await page.click('#plan-tab-checks');
  await page.waitForSelector('#plan-panel-body[data-tab="checks"]');
  await page.waitForTimeout(200);
  const rows = await page.$$eval('#plan-panel-body .lrow', (els) => els.filter((el) => el.getBoundingClientRect().width).map((el) => Math.round(el.getBoundingClientRect().height)));
  record(`rows-${width}`, rows.length > 0 && rows.every((h) => h === 28), `${rows.length} check rows, heights ${[...new Set(rows)].join(',')}`);
  await page.screenshot({ path: path.join(outDir, `plan-checks-${width}.png`) });
  await page.close();
}

// Parallel group: bracketed in the list, one column in the graph; an expanded row and an open "..." menu,
// opened by keyboard.
for (const width of [1440, 1024]) {
  const page = await openPlan(width, 'Checkout redesign');
  await page.click('.pstep[data-stage="st-summary"] .pnode');
  await page.waitForSelector('.pstep[data-stage="st-summary"].expanded #step-details-st-summary');
  await page.focus('.pstep[data-stage="st-events"] .pmenu-trigger');
  await page.keyboard.press('ArrowDown');
  await page.waitForSelector('[role="menu"]');
  const menu = await page.evaluate(() => ({
    items: [...document.querySelectorAll('[role="menuitem"]')].map((b) => b.textContent),
    focused: document.activeElement?.textContent,
    bracket: [...document.querySelectorAll('.pstep.grouped')].map((r) => r.dataset.stage + ':' + [...r.classList].find((c) => c.startsWith('group-'))),
    column: [...document.querySelectorAll('.plan-graph .gcol.group')].map((c) => `${c.dataset.group}:${[...c.querySelectorAll('.gnode')].map((n) => n.dataset.step).join('+')}`),
    expanded: !!document.querySelector('.pstep[data-stage="st-summary"].expanded .pdetails'),
  }));
  record(`menu-keyboard-${width}`, menu.items.join(',') === 'Start,Edit,Remove' && menu.focused === 'Start', `items ${menu.items.join(',')}, focused ${menu.focused}`);
  record(`bracket-${width}`, menu.bracket.join(',') === 'st-summary:group-start,st-payment:group-end' && menu.column.join(',') === 'cart-ui:st-summary+st-payment' && menu.expanded,
    `list ${menu.bracket.join(', ')}; graph column ${menu.column.join(', ')}; st-summary expanded ${menu.expanded}`);
  await page.screenshot({ path: path.join(outDir, `plan-steps-${width}.png`) });
  await page.keyboard.press('Escape');

  // Messages tab over the still-mounted orchestrator terminal.
  await page.click('#orch-tab-messages');
  await page.waitForSelector('#orch-panel-messages');
  const tabs = await page.evaluate(() => ({
    labels: [...document.querySelectorAll('.orch-tabs [role="tab"]')].map((t) => t.querySelector('.orch-tab-label')?.textContent ?? t.textContent),
    selected: document.querySelector('.orch-tabs [role="tab"][aria-selected="true"]')?.id,
    sameLine: new Set([...document.querySelectorAll('.orch-agent-heading > *')].filter((el) => el.getBoundingClientRect().height).map((el) => Math.round(el.getBoundingClientRect().top + el.getBoundingClientRect().height / 2))).size <= 2,
    terminalMounted: !!document.querySelector('#orch-panel-terminal > *'),
  }));
  record(`tabs-${width}`, tabs.terminalMounted && tabs.sameLine && tabs.selected === 'orch-tab-messages' && tabs.labels[0] === 'Orchestrator' && tabs.labels.slice(-2).join(',') === 'Messages,Terminals',
    `${tabs.labels.join(' | ')}; selected ${tabs.selected}; same line ${tabs.sameLine}; terminal mounted ${tabs.terminalMounted}`);
  await page.screenshot({ path: path.join(outDir, `plan-messages-${width}.png`) });
  await page.close();
}

record('console', errors.length === 0, errors.length ? errors.join(' | ') : 'no page or console errors');
writeFileSync(path.join(outDir, 'plan-results.json'), JSON.stringify(results, null, 2));
await browser.close();
server.close();
if (results.some((r) => !r.pass)) process.exitCode = 1;
