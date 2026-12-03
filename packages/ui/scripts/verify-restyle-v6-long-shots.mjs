// Demo-mode stress shots for the v6 restyle (plan run-185781): the mockup shows idealized data, so this script
// gives every plan and step a long real-world title, adds steps until the open plan has 19 and adds agents until
// it has 12, then takes the Overview, the Plan view, Terminals and the palette at 1440x900 and 1100 wide and
// checks that long titles truncate on one line (ellipsis, no wrap), nothing overflows its row or the window, and
// the row heights stay what v6 sets. With COMPARE=1 it also writes compare-*.png sheets: the app (APP_SHOTS, default
// SHOTS) on the left, the v6 mockup (docs/mockups/v6/shots) on the right, for the five mockup screens.
// Needs the Vite dev server on :5781 (`npx vite --port 5781 --strictPort` in packages/ui) and SHOTS=<dir>.
import { chromium } from 'playwright-core';
import { existsSync, mkdirSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { closeOverview } from './lib/ui-e2e.mjs';

const out = process.env.SHOTS;
if (!out) throw new Error('set SHOTS');
mkdirSync(out, { recursive: true });
const base = process.env.UI_URL ?? 'http://localhost:5781';
const browser = await chromium.launch();
const problems = [];
const check = (ok, what) => { if (!ok) problems.push(what); };
const LONG = ': migrate every retry literal in the case-notes handlers to the shared backoff helper and prove parity on staging';

async function open(width) {
  const page = await browser.newPage({ viewport: { width, height: 900 } });
  page.on('pageerror', (error) => problems.push(`${width}: pageerror ${error.message}`));
  await page.goto(`${base}/?demo=1`, { waitUntil: 'networkidle' });
  await page.waitForSelector('.hc-home[data-open] .ov-plans', { timeout: 90_000 });
  await page.waitForTimeout(1000);
  // The demo store is the module the page already runs: Vite serves it once per URL.
  await page.evaluate(async (long) => {
    const { usePool } = await import('/src/store.ts');
    const s = usePool.getState();
    const runId = s.runId;
    const stages = s.runStages[runId] ?? [];
    const extra = Array.from({ length: 14 }, (_, i) => ({ ...stages[stages.length - 1], id: `st-long-${i}`, title: `Long step ${i + 6}${long}`, status: 'queued', done: 0, total: 0 }));
    const agent = s.agents.find((a) => a.run_id === runId) ?? s.agents[0];
    const more = agent ? Array.from({ length: 10 }, (_, i) => ({ ...agent, id: `agent-long-${i}`, pane_id: undefined, stage_id: undefined })) : [];
    const runStages = Object.fromEntries(Object.entries(s.runStages).map(([id, list]) => [id, [...list.map((stage) => ({ ...stage, title: stage.title + long })), ...(id === runId ? extra : [])]]));
    // `stages` is the open plan's list, the one the Plan view draws.
    usePool.setState({ runs: s.runs.map((run) => ({ ...run, title: run.title + long })), runStages, stages: runStages[runId], agents: [...s.agents, ...more] });
  }, LONG);
  await page.waitForTimeout(500);
  return page;
}
const settle = (page, ms = 350) => page.waitForTimeout(ms);
// The mouse leaves and focus drops first, so no terminal peek covers the shot (not in the palette: it needs its focus).
const shot = async (page, name, blur = true) => { await page.mouse.move(2, 890); if (blur) await page.evaluate(() => document.activeElement?.blur?.()); await settle(page, 800); await page.screenshot({ path: `${out}/${name}.png` }); };

/** Elements whose text should truncate: on one line, ellipsis, inside the window. */
async function layout(page, selectors) {
  return page.evaluate((selectors) => {
    const width = document.documentElement.clientWidth;
    const found = [];
    for (const selector of selectors) {
      for (const el of [...document.querySelectorAll(selector)].slice(0, 30)) {
        const cs = getComputedStyle(el);
        // An inline title (palette rows) runs on under its clipping parent: measure the parent.
        const rect = (cs.display === 'inline' ? el.parentElement : el).getBoundingClientRect();
        if (!rect.width) continue;
        const lineHeight = parseFloat(cs.lineHeight) || parseFloat(cs.fontSize) * 1.45;
        const wraps = rect.height > lineHeight * 1.6;
        const clipped = el.scrollWidth > el.clientWidth + 1;
        // Past the window's edge, unless a scroller of its own (the graph's step strip) clips it on purpose.
        let scroller = el.parentElement;
        while (scroller && !(['auto', 'scroll'].includes(getComputedStyle(scroller).overflowX) && scroller.scrollWidth > scroller.clientWidth)) scroller = scroller.parentElement;
        const outside = rect.right > width + 0.5 && !scroller;
        if (wraps || outside || (clipped && cs.textOverflow !== 'ellipsis')) found.push(`${selector} "${el.textContent.slice(0, 40)}" ${wraps ? 'wraps ' : ''}${outside ? 'outside the window ' : ''}${clipped && cs.textOverflow !== 'ellipsis' ? 'clipped without ellipsis' : ''}`);
      }
    }
    const scroller = document.scrollingElement;
    return { found, pageScrolls: scroller.scrollWidth > scroller.clientWidth, mainScrolls: [...document.querySelectorAll('.main, .hc-home')].some((el) => el.scrollWidth > el.clientWidth + 1) };
  }, selectors);
}

for (const width of [1440, 1100]) {
  const suffix = width === 1440 ? '' : `-${width}`;
  const page = await open(width);

  // Overview: plan rows and the needs-you list.
  const ov = await layout(page, ['.ov-row .ov-name .t', '.ov-row .ov-now', '.ov-need .ov-need-t', '.side .plan-item .t', '.side .ws .t', '.side .plan-fork-note .fork-link']);
  const rowHeights = await page.$$eval('.ov-row .ov-main', (rows) => [...new Set(rows.map((row) => Math.round(row.getBoundingClientRect().height)))]);
  const sideRows = await page.$$eval('.side .plans:not(.sessions) .plan-item', (rows) => [...new Set(rows.map((row) => Math.round(row.getBoundingClientRect().height)))]);
  console.log(width, 'overview', JSON.stringify({ ...ov, rowHeights, sideRows }));
  check(!ov.found.length, `${width} overview: ${ov.found.join('; ')}`);
  check(!ov.pageScrolls && !ov.mainScrolls, `${width} overview scrolls sideways`);
  check(rowHeights.length === 1 && rowHeights[0] === 38, `${width} overview rows are ${rowHeights} px, not 38`);
  check(sideRows.length === 1 && sideRows[0] === 28, `${width} sidebar plan rows are ${sideRows} px, not 28`);
  await shot(page, `long-01-overview${suffix}`);

  // Plan view: header, top bar, 19 steps in the graph, a selected step and its panel.
  await closeOverview(page);
  await page.waitForSelector('.orch-split .plan-graph .gnode');
  await page.click('.gnode[data-step="st-impl"]');
  await settle(page, 500);
  if (await page.$('.wide-sheet.step-view')) { await page.keyboard.press('Escape'); await settle(page, 400); }
  const plan = await layout(page, ['.orch-head h2', '.main > .top .crumb b', '.main > .top .crumb-ws', '.gnode .stt', '.orch-tabs .orch-tab-label', '.side .agent-row .t']);
  const graph = await page.evaluate(() => {
    const area = document.querySelector('.plan-graph');
    return { nodes: document.querySelectorAll('.plan-graph .gnode').length, scrollsInside: area ? area.scrollWidth > area.clientWidth : null, height: area ? Math.round(area.getBoundingClientRect().height) : null };
  });
  const topBar = await page.evaluate(() => { const top = document.querySelector('.main > .top'); return { height: Math.round(top.getBoundingClientRect().height), scrolls: top.scrollWidth > top.clientWidth + 1, glyphs: top.querySelectorAll('.hc-agents-pill .ag').length }; });
  console.log(width, 'plan', JSON.stringify({ ...plan, graph, topBar }));
  check(!plan.found.length, `${width} plan: ${plan.found.join('; ')}`);
  check(!plan.pageScrolls && !plan.mainScrolls, `${width} plan view scrolls sideways`);
  check(graph.nodes >= 19, `${width}: the graph shows ${graph.nodes} of 19 steps`);
  check(topBar.height <= 48 && !topBar.scrolls, `${width}: the top bar grows or overflows with 12 agents (${JSON.stringify(topBar)})`);
  await shot(page, `long-02-plan${suffix}`);

  // Terminals: every pane of the plan.
  await page.keyboard.press('Control+2');
  await page.waitForSelector('.board[data-v="work"] .tile');
  await page.click('.work-filter-options button:nth-child(3)');
  await settle(page, 600);
  const terms = await layout(page, ['.tile .th .who', '.tile .th .nm', '.tile .th .tp-step, .tile .th .tp-plan', '.term-status > span']);
  console.log(width, 'terminals', JSON.stringify(terms));
  check(!terms.found.length, `${width} terminals: ${terms.found.join('; ')}`);
  await shot(page, `long-03-terminals${suffix}`);

  // Palette rows with long plan titles.
  await page.keyboard.press('Control+k');
  await page.waitForSelector('.pal');
  await page.keyboard.type('migrate');
  // Past the palette's pop-in, so the rows are measured where they rest.
  await settle(page, 700);
  const pal = await layout(page, ['.pal-i .t', '.pal-i .tag']);
  console.log(width, 'palette', JSON.stringify(pal));
  check(!pal.found.length, `${width} palette: ${pal.found.join('; ')}`);
  await shot(page, `long-05-palette${suffix}`, false);
  await page.keyboard.press('Escape');
  await page.close();
}

const mockups = new URL('../../../docs/mockups/v6/shots/', import.meta.url);
if (process.env.COMPARE && !existsSync(mockups)) {
  console.log('COMPARE: docs/mockups/v6/shots is not in this checkout (the public export leaves it out): no compare sheets');
} else if (process.env.COMPARE) {
  const app = process.env.APP_SHOTS ?? out;
  const sheet = await browser.newPage({ viewport: { width: 2904, height: 940 } });
  const img = (file) => `data:image/png;base64,${readFileSync(file).toString('base64')}`;
  for (const name of ['01-overview', '02-plan', '03-terminals', '04-brief', '05-palette'].flatMap((n) => [n, `${n}-1100`])) {
    const mine = `${app}/${name}.png`;
    const theirs = fileURLToPath(new URL(`${name}.png`, mockups));
    if (!existsSync(mine) || !existsSync(theirs)) { console.log('no pair for', name); continue; }
    const cell = (label, src) => `<figure><figcaption>${label}</figcaption><img src="${src}"></figure>`;
    await sheet.setContent(`<style>body{margin:0;display:flex;gap:24px;background:#000;font:13px system-ui;color:#999}figure{margin:0}figcaption{height:28px;line-height:28px;padding-left:4px}img{display:block}</style>`
      + cell(`app (demo) · ${name}`, img(mine)) + cell(`v6 mockup · ${name}`, img(theirs)));
    await sheet.screenshot({ path: `${out}/compare-${name}.png`, fullPage: true });
  }
}

await browser.close();
if (problems.length) {
  console.log('PROBLEMS\n' + problems.join('\n'));
  process.exit(1);
}
console.log('ok');
