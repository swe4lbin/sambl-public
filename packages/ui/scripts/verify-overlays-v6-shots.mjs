// Demo-mode screenshots of the v6 Terminals view and overlays (plan run-185781, docs/mockups/v6/03-terminals.html,
// 04-brief.html, 05-palette.html): the seamless tile grid with the shared tile header and the status bar, a zoomed
// tile, the brief reading sheet (a choice chosen, a long brief), the command palette (open and filtered) and the
// terminal peek, at 1440 and 1100 wide where the mockup has both (its shots/0n-*.png and -1100.png).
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
const problems = [];
const check = (ok, what) => { if (!ok) problems.push(what); };

async function open(width) {
  const page = await browser.newPage({ viewport: { width, height: 900 } });
  page.on('pageerror', (error) => problems.push(`pageerror ${error.message}`));
  await page.goto(`${base}/?demo=1`, { waitUntil: 'networkidle' });
  await page.waitForSelector('.hc-home[data-open], .orch-head', { timeout: 90_000 });
  await page.waitForTimeout(1000);
  await closeOverview(page);
  await page.waitForSelector('.orch-split .plan-graph .gnode');
  return page;
}
const settle = (page, ms = 350) => page.waitForTimeout(ms);
const shot = async (page, name) => { await settle(page, 300); await page.screenshot({ path: `${out}/${name}.png` }); };

for (const width of [1440, 1100]) {
  const suffix = width === 1440 ? '' : `-${width}`;
  const page = await open(width);

  // --- Terminals: every pane of the plan, the orchestrator focused. ---
  await page.keyboard.press('Control+2');
  await page.waitForSelector('.board[data-v="work"] .tile');
  await page.click('.work-filter-options button:nth-child(3)');
  await settle(page, 600);
  await page.mouse.move(2, 890);
  const tiles = await page.evaluate(() => {
    const board = document.querySelector('.board[data-v="work"]');
    const list = [...board.querySelectorAll('.tile:not(.pane-hidden)')];
    const cs = getComputedStyle(board);
    return {
      gap: cs.columnGap, radius: getComputedStyle(list[0]).borderTopLeftRadius,
      heads: list.map((tile) => ({
        pane: tile.dataset.pane, glyph: tile.querySelector('.th .ag')?.textContent, role: tile.querySelector('.th .pane-role')?.textContent,
        state: tile.querySelector('.th .state')?.dataset.tileState, word: tile.querySelector('.th .state-word')?.textContent,
        focus: tile.classList.contains('focus'), line: getComputedStyle(tile, '::before').backgroundColor,
      })),
      status: document.querySelector('.term-status')?.textContent,
    };
  });
  console.log(width, 'terminals', JSON.stringify(tiles));
  check(tiles.gap === '1px' && tiles.radius === '0px', `${width}: tiles in one 1 px grid, no rounded boxes`);
  check(tiles.heads.every((head) => head.glyph && head.role && head.word), `${width}: every tile header has its glyph, who and state word`);
  check(tiles.heads.filter((head) => head.focus).length === 1, `${width}: one focused tile`);
  check(/panes · \d+ live/.test(tiles.status ?? ''), `${width}: the status bar counts panes`);
  await shot(page, `03-terminals${suffix}`);

  if (width === 1440) {
    // Arrows move the focus line; Enter zooms the focused tile, Enter again restores the grid.
    await page.click('.work-filter-label');
    await page.keyboard.press('ArrowRight');
    await settle(page, 200);
    const moved = await page.$eval('.tile.focus', (el) => el.dataset.pane);
    console.log('focus after ArrowRight:', moved);
    await page.keyboard.press('Enter');
    await settle(page, 400);
    // Zoomed: every other tile of the grid steps aside.
    check((await page.$$('.board[data-v="work"] .tile:not(.pane-hidden)')).length === 1, 'Enter zooms the focused tile');
    await shot(page, '03b-terminals-zoomed');
    await page.keyboard.press('Enter');
    await settle(page, 300);
  }

  // --- The brief reading sheet: from the plan panel's Briefs tab, Enter on a card. ---
  await page.keyboard.press('Control+1');
  await settle(page, 500);
  await page.click('#plan-tab-briefs');
  await settle(page, 400);
  const first = await page.$eval('.plan-panel .brief-card', (card) => { card.focus(); return card.dataset.brief; });
  await page.keyboard.press('Enter');
  await page.waitForSelector('.plan-brief-sheet');
  await settle(page, 900);
  await page.keyboard.press('1');
  await settle(page, 200);
  const sheet = await page.evaluate(() => {
    const node = document.querySelector('.plan-brief-sheet');
    const cs = getComputedStyle(node);
    const scrim = document.querySelector('.ws-scrim');
    return {
      brief: node.dataset.brief, float: node.classList.contains('ws-float'), bg: cs.backgroundColor, shadow: cs.boxShadow !== 'none', radius: cs.borderTopLeftRadius,
      scrim: scrim ? getComputedStyle(scrim).backgroundColor : null, blur: scrim ? getComputedStyle(scrim).backdropFilter : null,
      choices: [...node.querySelectorAll('.brief-choice')].map((choice) => ({ n: choice.querySelector('.brief-choice-n')?.textContent, pressed: choice.getAttribute('aria-pressed'), rec: choice.querySelector('.brief-rec-badge')?.textContent ?? null, boxed: getComputedStyle(choice).boxShadow !== 'none' })),
      note: node.querySelector('.brief-note-field textarea')?.placeholder,
      keys: node.querySelector('.bc-keys')?.textContent, buttons: [...node.querySelectorAll('.bc-f button')].map((button) => button.textContent.trim() || button.getAttribute('aria-label')),
      primary: node.querySelectorAll('.bc-f .btn.p').length,
    };
  });
  console.log(width, 'sheet', JSON.stringify(sheet));
  check(sheet.brief === first && sheet.float && sheet.shadow && sheet.bg === 'rgb(20, 20, 21)', `${width}: the sheet floats on bg-2 with the float shadow`);
  check(sheet.scrim === 'rgba(5, 5, 6, 0.78)' && (sheet.blur === 'none' || !sheet.blur), `${width}: a plain dark scrim without blur`);
  check(sheet.choices.length > 0 && sheet.choices.every((choice) => !choice.boxed) && sheet.choices[0].pressed === 'true', `${width}: numbered rows, 1 chooses`);
  check(sheet.choices.some((choice) => choice.rec === 'recommended'), `${width}: a muted "recommended" word`);
  check(!!sheet.note && sheet.buttons.includes('Dismiss') && sheet.buttons.includes('Send answer') && sheet.primary === 1, `${width}: note, Dismiss and one primary Send answer`);
  await shot(page, `04-brief${suffix}`);
  if (width === 1440) {
    // J: the next brief, a long one; its footer stays at the sheet's bottom.
    await page.keyboard.press('j');
    await settle(page, 900);
    await shot(page, '04b-brief-long');
  }
  await page.keyboard.press('Escape');
  await settle(page, 300);
  check(!(await page.$('.plan-brief-sheet')) && !(await page.$('.ws-scrim')), `${width}: Esc closes the sheet and its scrim`);

  // --- The palette: open, then filtered. ---
  await page.keyboard.press('Control+k');
  await page.waitForSelector('.pal');
  await settle(page, 300);
  if (width === 1440) await shot(page, '05b-palette-open');
  await page.keyboard.type('retry');
  await settle(page, 300);
  const pal = await page.evaluate(() => ({
    bg: getComputedStyle(document.querySelector('.pal')).backgroundColor,
    scrim: getComputedStyle(document.querySelector('.pal-scrim')).backgroundColor,
    rows: [...document.querySelectorAll('.pal-i')].map((row) => `${row.querySelector('.smark')?.dataset.mark ?? '-'} ${row.querySelector('.t')?.textContent} | ${row.querySelector('.tag')?.textContent}`),
    foot: document.querySelector('.pal-foot')?.textContent,
  }));
  console.log(width, 'palette', JSON.stringify(pal));
  check(pal.bg === 'rgb(20, 20, 21)' && pal.scrim === 'rgba(5, 5, 6, 0.78)', `${width}: the palette is the same overlay`);
  await shot(page, `05-palette${suffix}`);
  await page.keyboard.press('Escape');
  await settle(page, 300);

  // --- The terminal peek on a graph node. ---
  if (width === 1440) {
    await page.hover('.gnode[data-step="st-impl"]');
    await page.waitForSelector('.peek.on');
    await settle(page, 450);
    const peek = await page.$eval('.peek.on', (el) => ({ bg: getComputedStyle(el).backgroundColor, radius: getComputedStyle(el).borderTopLeftRadius, head: el.querySelector('.pk-h')?.textContent, status: el.querySelector('.pk-s')?.textContent }));
    console.log('peek', JSON.stringify(peek));
    check(peek.bg === 'rgb(20, 20, 21)' && peek.radius === '6px', 'the peek is the same overlay');
    await shot(page, '06-peek');
  }
  await page.close();
}

await browser.close();
if (problems.length) {
  console.log('PROBLEMS\n' + problems.join('\n'));
  process.exit(1);
}
console.log('ok');
