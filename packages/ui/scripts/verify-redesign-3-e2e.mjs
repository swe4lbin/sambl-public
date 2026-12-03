// End-to-end check of the third redesign pass (Home page + split Plan view)
// in a real browser, in demo mode or against an isolated live daemon.
// Serves dist/; run after `pnpm build`:
//   node scripts/verify-redesign-3-e2e.mjs demo
//   node scripts/verify-redesign-3-e2e.mjs live http://127.0.0.1:4598
//   node scripts/verify-redesign-3-e2e.mjs empty http://127.0.0.1:4597   (Home empty states)
// Live and empty modes take the daemon's token from SAMBL_E2E_DATA (its data dir; default the one
// seed-redesign-3-live.mjs made for that port) and serve the UI on 127.0.0.1:<SAMBL_E2E_UI_PORT,
// default daemon port + 100>, the origin the seed script lets in.
// Never point it at the user's :4499 daemon: live mode approves, retries and renames steps.
// Live mode expects plans titled "Small fix" (3 steps), "Endpoint sweep" (10) and
// "Checkout redesign" (20) with a proposed, a failed and a blocked step and an open worker question.
// Output: <VERIFY_OUT>/<mode>-*.png and results-<mode>.json
// (default docs/verification/ui-redesign-3/verify). VERIFY_WIDTHS picks the overflow widths.
import { chromium } from 'playwright-core';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { existsSync, mkdirSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { authFetch, uiQuery } from './lib/daemon-auth.mjs';

const MODE = ['live', 'empty'].includes(process.argv[2]) ? process.argv[2] : 'demo';
const DAEMON = process.argv[3] ?? 'http://127.0.0.1:4598';
if (MODE !== 'demo' && /:4499\b/.test(DAEMON)) throw new Error('refusing to drive the :4499 daemon');
const LIVE = MODE !== 'demo';
const DAEMON_PORT = Number(new URL(DAEMON).port);
const DATA = path.resolve(process.env.SAMBL_E2E_DATA ?? path.join(process.env.TEMP ?? process.env.TMP, `sambl-redesign-3-${DAEMON_PORT}`, 'data'));
const UI_PORT = LIVE ? Number(process.env.SAMBL_E2E_UI_PORT ?? DAEMON_PORT + 100) : 0;
const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/ui-redesign-3/verify');
const WIDTHS = (process.env.VERIFY_WIDTHS ?? '1440,1024,600,480').split(',').map(Number);
mkdirSync(outDir, { recursive: true });

// Plans by size. Demo has no 10- or 20-step plan; its largest has 8.
const PLANS = MODE === 'live'
  ? [{ title: 'Small fix', steps: 3 }, { title: 'Endpoint sweep', steps: 10 }, { title: 'Checkout redesign', steps: 20 }]
  : [{ title: 'WF Migration · retry', steps: 5 }, { title: 'Endpoint sweep', steps: 3 }, { title: 'Checkout redesign', steps: 8 }];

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
await new Promise((r) => server.listen(UI_PORT, '127.0.0.1', r));
const base = `http://127.0.0.1:${server.address().port}/` + (LIVE ? `?daemon=${DAEMON}&${uiQuery(DATA)}` : '?demo=1');

const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
const results = [];
const errors = [];
const record = (id, pass, detail) => {
  results.push({ id, pass, detail });
  console.log(`${pass === null ? 'SKIP' : pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
};
const check = async (id, fn) => {
  try {
    const out = await fn();
    record(id, out.pass, out.detail);
  } catch (error) {
    record(id, false, `threw: ${error.message.split('\n')[0]}`);
  }
};
const shot = async (page, name) => {
  await page.screenshot({ path: path.join(outDir, `${MODE}-${name}.png`) });
  console.log(`shot ${MODE}-${name}.png`);
};
const snapshot = async () => LIVE ? (await authFetch(DATA)(`${DAEMON}/snapshot`)).json() : null;
const stageByTitle = (snap, title) => snap.stages.find((s) => s.title === title);

async function open(width = 1440, height = 900, context = browser) {
  const page = await context.newPage({ viewport: { width, height }, reducedMotion: 'reduce' });
  if (context !== browser) await page.setViewportSize({ width, height });
  page.on('pageerror', (e) => errors.push(`${width}: page: ${e.message}`));
  page.on('console', (m) => { if (m.type() === 'error') errors.push(`${width}: console: ${m.text()}`); });
  await page.goto(base);
  // The SSE stream never goes idle; wait for Home.
  await page.waitForSelector('main.home', { timeout: 15000 });
  if (MODE !== 'empty') await page.waitForSelector('.side .plan-item', { timeout: 15000 });
  await page.waitForTimeout(500);
  return page;
}
const rest = async (page) => {
  await page.evaluate(() => { if (document.activeElement instanceof HTMLElement) document.activeElement.blur(); });
  const vp = page.viewportSize();
  await page.mouse.move(vp.width - 1, vp.height - 1);
  await page.waitForTimeout(150);
};
const view = (page) => page.evaluate(() => document.querySelector('.main')?.getAttribute('data-v'));
const rect = (page, selector) => page.evaluate((s) => {
  const r = document.querySelector(s)?.getBoundingClientRect();
  return r ? { x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height), right: Math.round(r.right), bottom: Math.round(r.bottom) } : null;
}, selector);
async function selectPlan(page, title) {
  if (await page.locator('.top .menu').isVisible().catch(() => false)) { await page.click('.top .menu'); await page.waitForTimeout(250); }
  for (const ws of await page.$$('.ws-group .ws[aria-expanded="false"]')) await ws.click();
  await page.locator('.side .plan-item', { has: page.locator('.t', { hasText: title }) }).first().click();
  await page.waitForFunction((t) => document.querySelector('.orch-head h2')?.textContent === t
    || (document.querySelector('.orch-agent-name') && !document.querySelector('.plan-panel') && document.querySelector('.top .crumb b')?.textContent === t), title);
  await page.waitForTimeout(200);
}

// ---------------------------------------------------------------------------
// Empty daemon: Home's empty states only.
if (MODE === 'empty') {
  const page = await open();
  await check('empty-state', async () => {
    const facts = await page.evaluate(() => ({
      newWorkspace: [...document.querySelectorAll('.home-empty button')].map((b) => b.textContent),
      newPlan: [...document.querySelectorAll('.home-new-plan button, .home-empty.inline button')].map((b) => b.textContent),
      calm: [...document.querySelectorAll('.home-calm')].map((p) => p.textContent),
    }));
    await shot(page, facts.newWorkspace.includes('New workspace') ? 'home-no-workspaces' : 'home-no-active-plans');
    const pass = facts.newWorkspace.includes('New workspace') || (facts.newPlan.some((t) => t.startsWith('New plan in')) && facts.calm.includes('Nothing needs you.'));
    return { pass, detail: JSON.stringify(facts) };
  });
  await page.close();
  await finish();
}

// ---------------------------------------------------------------------------
// 1. Home is the start page; logo, home button and Mod+Shift+D go Home.
const page = await open();
await check('home-is-start-page', async () => {
  const v1 = await view(page);
  await page.reload();
  await page.waitForSelector('main.home');
  return { pass: v1 === 'home' && await view(page) === 'home', detail: `on load data-v=${v1}; after reload data-v=${await view(page)}` };
});
await rest(page);
await shot(page, 'home-1440');
await check('home-navigation', async () => {
  const out = [];
  for (const [how, go] of [
    ['logo', () => page.click('.side .brand-home')],
    ['home button (arrow)', () => page.click('.side .home-toggle')],
    ['Ctrl+Shift+D', () => page.keyboard.press('Control+Shift+D')],
  ]) {
    await selectPlan(page, PLANS[0].title);
    const away = await view(page);
    await go();
    await page.waitForTimeout(200);
    out.push({ how, away, back: await view(page) });
  }
  // The palette's "Go to Home" too.
  await selectPlan(page, PLANS[0].title);
  await page.keyboard.press('Control+K');
  await page.keyboard.type('Home');
  await page.waitForTimeout(150);
  await page.keyboard.press('Enter');
  await page.waitForTimeout(200);
  out.push({ how: 'palette', away: 'orch', back: await view(page) });
  return { pass: out.every((o) => o.away === 'orch' && o.back === 'home'), detail: out.map((o) => `${o.how}: ${o.away} -> ${o.back}`).join('; ') };
});

// 2. Status, colours and counts agree between Home, the sidebar and the Plan view.
await check('home-sidebar-planview-agree', async () => {
  const home = await page.evaluate(() => {
    const cards = [...document.querySelectorAll('.plan-card')].map((card) => ({
      id: card.getAttribute('data-plan'),
      title: card.querySelector('.plan-card-title button')?.textContent,
      status: card.getAttribute('data-status'),
      label: card.querySelector('.home-status')?.textContent,
      colour: getComputedStyle(card.querySelector('.home-status i')).backgroundColor,
      count: card.querySelector('.plan-card-count')?.textContent ?? '',
      // A parent's card shows the combined status and count of it and its subplans.
      parent: !!card.querySelector('.plan-card-subs'),
    }));
    const side = Object.fromEntries([...document.querySelectorAll('.side .plan-row[data-plan]')].map((row) => [row.getAttribute('data-plan'), {
      status: row.querySelector('.plan-dot')?.getAttribute('data-status'),
      colour: row.querySelector('.plan-dot') ? getComputedStyle(row.querySelector('.plan-dot')).backgroundColor : null,
      count: row.querySelector('.plan-count')?.textContent,
      need: Number(row.querySelector('.badge.need')?.textContent ?? 0),
    }]));
    return { cards, side, summary: document.querySelector('.home-summary')?.textContent ?? '', needCards: document.querySelectorAll('.need-card').length };
  });
  const bad = [];
  for (const c of home.cards) {
    const s = home.side[c.id];
    if (!s) { bad.push(`${c.title}: no sidebar row`); continue; }
    const [done, total] = (s.count ?? '').split('/');
    if (s.status !== c.status || s.colour !== c.colour) bad.push(`${c.title}: home ${c.status}/${c.colour} vs sidebar ${s.status}/${s.colour}`);
    if (!c.count.includes(`${done}/${total}`)) bad.push(`${c.title}: home count "${c.count}" vs sidebar ${s.count}`);
  }
  const sideNeed = Object.values(home.side).reduce((n, s) => n + s.need, 0);
  const summaryNeed = Number(home.summary.match(/(\d+) needs? you/)?.[1] ?? 0);
  if (sideNeed !== summaryNeed || summaryNeed !== home.needCards) bad.push(`needs-you: summary ${summaryNeed}, sidebar badges ${sideNeed}, cards ${home.needCards}`);
  // The Plan view reads the same status, label and counts.
  const planFacts = [];
  for (const c of home.cards) {
    await selectPlan(page, c.title);
    const f = await page.evaluate(() => ({
      status: document.querySelector('.plan-panel .orch-status')?.getAttribute('data-status'),
      label: document.querySelector('.plan-panel .orch-status')?.textContent,
      progress: document.querySelector('.plan-panel .orch-plan-progress')?.textContent,
      colour: (() => { const i = document.querySelector('.plan-panel .orch-status i'); return i ? getComputedStyle(i).backgroundColor : null; })(),
      topNeed: Number(document.querySelector('.top')?.textContent.match(/(\d+) needs? you/)?.[1] ?? 0),
      family: document.querySelector('.orch-family')?.textContent ?? '',
    }));
    const s = home.side[c.id];
    const [done, total] = (s?.count ?? '').split('/');
    if (c.parent) {
      // The Plan view shows the parent's own steps, and the combined count on its family line.
      if (!f.family.includes(`group ${done}/${total}`)) bad.push(`${c.title}: plan view family "${f.family}" vs ${s?.count}`);
    } else {
      if (f.status !== c.status || f.label !== c.label) bad.push(`${c.title}: plan view ${f.status} "${f.label}" vs home ${c.status} "${c.label}"`);
      if (!f.progress?.includes(`${done} of ${total}`)) bad.push(`${c.title}: plan view "${f.progress}" vs ${s?.count}`);
    }
    if (f.topNeed !== (s?.need ?? 0)) bad.push(`${c.title}: top bar ${f.topNeed} need you vs sidebar badge ${s?.need ?? 0}`);
    planFacts.push(`${c.title}: ${c.status} ${c.count.trim()} need ${s?.need ?? 0}`);
  }
  await page.keyboard.press('Control+Shift+D');
  return { pass: bad.length === 0, detail: bad.length ? bad.join('; ') : `${home.cards.length} plans agree (${planFacts.join('; ')}); "${home.summary}"` };
});

// 3. Activity feed is newest first; "Show more" pages.
await check('activity-order', async () => {
  const times = await page.evaluate(() => [...document.querySelectorAll('.activity time')].map((t) => Date.parse(t.getAttribute('datetime'))));
  const sorted = times.every((t, i) => !i || times[i - 1] >= t);
  const more = await page.locator('.home-section .home-more', { hasText: 'Show more' }).count();
  let after = times.length;
  if (more) { await page.locator('.home-more', { hasText: 'Show more' }).click(); after = await page.locator('.activity').count(); }
  return { pass: times.length > 0 && sorted && times.length <= 15 && (!more || after > times.length), detail: `${times.length} items newest first=${sorted}; Show more ${more ? `-> ${after}` : 'not needed'}` };
});

// 4. Agents: "See all agents" lists every pane.
await check('agents-see-all', async () => {
  const compact = await page.locator('.home-agents .agent-row').count();
  await page.click('.home-agents .home-more');
  await page.waitForSelector('.all-agents .agent-card');
  const cards = await page.locator('.all-agents .agent-card').count();
  // Panes of finished attempts are closed; the snapshot still lists them.
  const snap = await snapshot();
  const finished = new Set(snap?.attempts.filter((a) => !['created', 'running'].includes(a.status)).map((a) => `pane-${a.id}`) ?? []);
  const expected = snap ? snap.panes.filter((pane) => !finished.has(pane.id)).length : 6;
  await rest(page);
  await shot(page, 'home-all-agents');
  const firstPane = await page.locator('.all-agents .agent-card').first().evaluate((el) => el.getAttribute('data-pane') ?? el.textContent.slice(0, 30));
  await page.click('.home-agents .home-more');
  return { pass: cards === expected && compact > 0, detail: `${compact} live agents in the column; See all -> ${cards} cards (${expected} open panes${snap ? ` of ${snap.panes.length} listed` : ''}); first ${firstPane}` };
});

// 5. Plan cards open plans.
await check('plan-card-opens-plan', async () => {
  const opened = [];
  for (const title of await page.locator('.plan-card .plan-card-title button').allTextContents()) {
    await page.locator('.plan-card', { has: page.locator('.plan-card-title button', { hasText: title }) }).locator('.plan-card-progress, .plan-card-top').first().click();
    await page.waitForSelector('.main[data-v="orch"]');
    opened.push([title, await page.textContent('.top .crumb b')]);
    await page.keyboard.press('Control+Shift+D');
    await page.waitForSelector('main.home');
  }
  return { pass: opened.length > 0 && opened.every(([a, b]) => a === b), detail: opened.map(([a, b]) => `${a} -> ${b}`).join('; ') };
});

// 6. Needs-you cards: Approve, Retry, Reply, Open plan (the Open plan deep link expands its step).
const needCard = (kind) => page.locator(`.need-card[data-kind="${kind}"]`).first();
await check('needs-you-open-plan-expands-step', async () => {
  const card = needCard(await page.locator('.need-card[data-kind="blocked"]').count() ? 'blocked' : 'failed');
  const title = (await card.locator('.need-title').textContent()).trim();
  await card.locator('button', { hasText: 'Open plan' }).click();
  await page.waitForSelector('.main[data-v="orch"]');
  await page.waitForTimeout(300);
  const f = await page.evaluate(() => {
    const row = document.querySelector('.pstep.expanded');
    const scroll = document.querySelector('.plan-panel-scroll')?.getBoundingClientRect();
    const r = row?.getBoundingClientRect();
    return { expanded: row?.querySelector('.ptitle-text')?.textContent ?? null, inView: !!(r && scroll && r.top >= scroll.top - 1 && r.top < scroll.bottom) };
  });
  await rest(page);
  await shot(page, 'deep-link-step');
  await page.keyboard.press('Control+Shift+D');
  return { pass: !!f.expanded && title.includes(f.expanded) && f.inView, detail: `card "${title}" -> expanded step "${f.expanded}", scrolled into view=${f.inView}` };
});
await check('needs-you-reply', async () => {
  const card = needCard('question');
  if (!(await card.count())) return { pass: false, detail: 'no question card' };
  const plan = (await card.locator('.need-where').textContent()).split('·')[0].trim();
  await card.locator('button', { hasText: 'Reply' }).click();
  await page.waitForSelector('.main[data-v="orch"]');
  await page.waitForTimeout(600);
  const f = await page.evaluate(() => ({
    title: document.querySelector('.top .crumb b')?.textContent,
    tab: document.querySelector('[role=tab][aria-selected=true][id^=orch-tab]')?.textContent,
    focusInTerminal: !!document.activeElement?.closest('.orch-agent-terminal, #orch-panel-terminal'),
  }));
  await page.keyboard.press('Control+Shift+D');
  return { pass: f.title === plan && (f.focusInTerminal || MODE === 'demo'), detail: `Reply on "${plan}" -> ${f.title}, tab ${f.tab}, keyboard focus in orchestrator terminal=${f.focusInTerminal}${MODE === 'demo' ? ' (demo has no xterm)' : ''}` };
});
await check('needs-you-approve', async () => {
  const card = needCard('approval');
  if (!(await card.count())) return { pass: false, detail: 'no approval card' };
  const title = (await card.locator('.need-title').textContent()).trim();
  const t0 = Date.now();
  await card.locator('button', { hasText: 'Approve' }).click();
  let left = 1;
  while (left && Date.now() - t0 < 8000) { await page.waitForTimeout(50); left = await page.locator('.need-card[data-kind="approval"]', { hasText: title }).count(); }
  const ms = Date.now() - t0;
  const snap = await snapshot();
  const accepted = snap ? stageByTitle(snap, title)?.accepted : null;
  return { pass: left === 0 && ms < 1500 && (accepted ?? true), detail: `Approve "${title}": card gone=${left === 0} after ${ms}ms${snap ? `; daemon accepted=${accepted}` : ''}` };
});
await check('needs-you-retry', async () => {
  const card = needCard('failed');
  if (!(await card.count())) return { pass: false, detail: 'no failed card' };
  const title = (await card.locator('.need-title').textContent()).trim();
  const before = await snapshot();
  const t0 = Date.now();
  await card.locator('button', { hasText: 'Retry' }).click();
  let left = 1;
  while (left && Date.now() - t0 < 8000) { await page.waitForTimeout(50); left = await page.locator('.need-card[data-kind="failed"]', { hasText: title }).count(); }
  const ms = Date.now() - t0;
  await page.waitForTimeout(300);
  const snap = await snapshot();
  const stage = snap ? stageByTitle(snap, title) : null;
  const attempts = snap ? snap.attempts.filter((a) => a.stage_id === stage?.id).length - before.attempts.filter((a) => a.stage_id === stage?.id).length : null;
  return { pass: left === 0 && ms < 1500 && (!snap || stage?.status === 'running'), detail: `Retry "${title}": card gone=${left === 0} after ${ms}ms${snap ? `; daemon status=${stage?.status}, new attempts=${attempts}` : ''}` };
});
await rest(page);
await shot(page, 'home-after-actions');

// 7. Plan view per plan size: orchestrator full height, visible next actions and menus.
const heights = [];
for (const plan of PLANS) {
  await check(`plan-${plan.steps}-steps`, async () => {
    await selectPlan(page, plan.title);
    await rest(page);
    const f = await page.evaluate(() => {
      const main = document.querySelector('main.orch').getBoundingClientRect();
      const agent = document.querySelector('.orch-agent').getBoundingClientRect();
      const panel = document.querySelector('.plan-panel')?.getBoundingClientRect();
      const rows = [...document.querySelectorAll('.pstep')].map((row) => ({
        title: row.querySelector('.ptitle-text')?.textContent,
        tone: [...row.classList].find((c) => !['pstep', 'first', 'last', 'grouped', 'locked', 'expanded'].includes(c) && !c.startsWith('group-')),
        next: [...row.querySelectorAll('.pnext-btn')].filter((b) => b.getBoundingClientRect().width && getComputedStyle(b).visibility !== 'hidden' && Number(getComputedStyle(b).opacity) > 0.4).map((b) => b.textContent),
        menu: (() => { const m = row.querySelector('.pmenu-trigger'); return m ? Number(getComputedStyle(m).opacity) >= 0.4 && m.getBoundingClientRect().width > 0 : null; })(),
      }));
      const scroll = document.querySelector('.plan-panel-scroll');
      return {
        agent: { top: agent.top - main.top, bottom: main.bottom - agent.bottom, h: Math.round(agent.height), right: agent.right },
        panelX: panel?.left, rows, scrolls: scroll ? scroll.scrollHeight > scroll.clientHeight : false,
      };
    });
    heights.push(f.agent.h);
    const missing = f.rows.filter((r) => r.tone !== 'done' && r.next.length === 0);
    const hiddenMenus = f.rows.filter((r) => r.menu === false);
    await shot(page, `plan-${plan.steps}-steps`);
    const pass = f.rows.length === plan.steps && f.agent.top <= 20 && f.agent.bottom <= 20 && f.agent.right <= f.panelX && missing.length === 0 && hiddenMenus.length === 0;
    return {
      pass,
      detail: `${f.rows.length} steps; orchestrator ${f.agent.h}px tall (gaps ${Math.round(f.agent.top)}/${Math.round(f.agent.bottom)}px); panel scrolls=${f.scrolls}; `
        + `next actions: ${f.rows.map((r) => `${r.tone}:${r.next.join('+') || '-'}`).join(', ')}`
        + (missing.length ? `; NO next action: ${missing.map((r) => r.title).join(', ')}` : '')
        + (hiddenMenus.length ? `; hidden "...": ${hiddenMenus.map((r) => r.title).join(', ')}` : ''),
    };
  });
}
record('orchestrator-height-independent-of-steps', new Set(heights).size === 1, `orchestrator heights: ${heights.join(', ')}px`);

// 8. Menus, inline rename, settings panel on the largest plan.
const big = PLANS[2];
await selectPlan(page, big.title);
await check('step-menus', async () => {
  const row = page.locator('.pstep.queued, .pstep.idle').first();
  const title = await row.locator('.ptitle-text').textContent();
  await row.locator('.pmenu-trigger').click();
  await page.waitForSelector('[role="menu"]');
  const dots = await page.evaluate(() => ({ items: [...document.querySelectorAll('[role="menuitem"]')].map((b) => b.textContent), focused: document.activeElement?.getAttribute('role') }));
  await page.keyboard.press('Escape');
  await page.waitForTimeout(100);
  const closed = !(await page.locator('[role="menu"]').count());
  await row.locator('.pkind-label').click({ button: 'right' });
  await page.waitForSelector('[role="menu"]');
  const right = await page.evaluate(() => [...document.querySelectorAll('[role="menuitem"]')].map((b) => b.textContent));
  await shot(page, 'plan-right-click');
  await page.keyboard.press('Escape');
  return { pass: dots.items.length > 0 && dots.focused === 'menuitem' && closed && right.join() === dots.items.join(), detail: `"${title}": "..." -> [${dots.items}] focus on item=${dots.focused === 'menuitem'}, Esc closes=${closed}; right-click -> [${right}]` };
});
await check('inline-title-edit', async () => {
  const row = page.locator('.pstep:has(.ptitle.editable)').last();
  const id = await row.getAttribute('data-stage');
  const before = await row.locator('.ptitle-text').textContent();
  const renamed = `${before} (renamed)`;
  await row.locator('.ptitle.editable').click();
  await page.waitForSelector('.ptitle-input');
  await page.keyboard.press('End');
  await page.keyboard.type(' (renamed)');
  await page.keyboard.press('Enter');
  await page.waitForTimeout(800);
  const shown = await page.locator(`.pstep[data-stage="${id}"] .ptitle-text`).textContent();
  const snap = await snapshot();
  const stored = snap?.stages.find((s) => s.id === id)?.title;
  await page.locator(`.pstep[data-stage="${id}"] .ptitle.editable`).click();
  await page.keyboard.type('throwaway');
  await page.keyboard.press('Escape');
  const afterEsc = await page.locator(`.pstep[data-stage="${id}"] .ptitle-text`).textContent();
  // Put the title back.
  await page.locator(`.pstep[data-stage="${id}"] .ptitle.editable`).click();
  await page.fill('.ptitle-input', before);
  await page.keyboard.press('Enter');
  await page.waitForTimeout(500);
  return { pass: shown === renamed && (!snap || stored === renamed) && afterEsc === renamed, detail: `Enter saved "${shown}"${snap ? ` (daemon: "${stored}")` : ''}; Esc kept "${afterEsc}"; restored to "${before}"` };
});
await check('settings-over-plan-panel', async () => {
  const agentBefore = await rect(page, '.orch-agent');
  await page.click('.plan-panel [aria-label="Plan settings"]');
  await page.waitForSelector('.plan-settings');
  const panel = await rect(page, '.plan-panel');
  const settings = await rect(page, '.plan-settings');
  const agentAfter = await rect(page, '.orch-agent');
  await rest(page);
  await shot(page, 'plan-settings');
  await page.keyboard.press('Escape');
  await page.waitForTimeout(150);
  const closed = !(await page.locator('.plan-settings').count());
  return { pass: settings.x >= panel.x && settings.right <= panel.right && JSON.stringify(agentBefore) === JSON.stringify(agentAfter) && closed, detail: `settings ${settings.x}..${settings.right} in panel ${panel.x}..${panel.right}; orchestrator unmoved=${JSON.stringify(agentBefore) === JSON.stringify(agentAfter)}; Esc closes=${closed}` };
});

// 9. Resize, collapse and remember (fresh context so localStorage starts empty).
{
  const context = await browser.newContext({ reducedMotion: 'reduce' });
  const p = await open(1440, 900, context);
  await selectPlan(p, big.title);
  await check('panel-resize-collapse-remember', async () => {
    const w0 = (await rect(p, '.plan-panel')).w;
    const edge = await rect(p, '.plan-resize');
    await p.mouse.move(edge.x + 4, edge.y + 300);
    await p.mouse.down();
    await p.mouse.move(edge.x - 96, edge.y + 300, { steps: 6 });
    await p.mouse.up();
    await p.waitForTimeout(200);
    const w1 = (await rect(p, '.plan-panel')).w;
    await p.focus('.plan-resize');
    await p.keyboard.press('ArrowRight');
    await p.waitForTimeout(200);
    const w2 = (await rect(p, '.plan-panel')).w;
    await p.reload();
    await p.waitForSelector('main.home');
    await selectPlan(p, big.title);
    const w3 = (await rect(p, '.plan-panel')).w;
    await p.click('[aria-label="Collapse plan panel"]');
    const rail = await rect(p, '.plan-rail');
    await p.reload();
    await p.waitForSelector('main.home');
    await selectPlan(p, big.title);
    const stillRail = await rect(p, '.plan-rail');
    await p.click('[aria-label="Expand plan panel"]');
    const w4 = (await rect(p, '.plan-panel')).w;
    return {
      pass: w1 === w0 + 100 && w2 < w1 && w3 === w2 && rail?.w === 40 && !!stillRail && w4 === w2,
      detail: `default ${w0}px, drag +100 -> ${w1}px, ArrowRight -> ${w2}px, after reload ${w3}px; collapse -> ${rail?.w}px rail, after reload rail=${!!stillRail}; expand -> ${w4}px`,
    };
  });
  // Narrow drawer.
  await check('narrow-drawer', async () => {
    await p.setViewportSize({ width: 800, height: 900 });
    await p.waitForSelector('.orch-plan-toggle');
    const hidden = !(await rect(p, '.plan-panel'));
    await p.click('.orch-plan-toggle');
    await p.waitForSelector('.plan-panel.is-drawer');
    const drawer = await rect(p, '.plan-panel');
    await p.mouse.move(10, 890);
    await shot(p, 'plan-800-drawer');
    await p.keyboard.press('Escape');
    await p.waitForTimeout(150);
    const closed = !(await rect(p, '.plan-panel'));
    return { pass: hidden && drawer.right === 800 && closed, detail: `plan hidden at 800px=${hidden}; drawer ${drawer.x}..${drawer.right}; Esc closes=${closed}` };
  });
  await p.close();
  await context.close();
}

// 10. Terminals keep scrollback across Home / Plan / Terminals switches.
async function readScrollback(p, marker) {
  const xterm = p.locator(`.xterm[data-verify-marker="${marker}"]`);
  if (!(await xterm.count())) return null;
  const nums = () => xterm.locator('.xterm-rows').evaluate((r) => [...r.textContent.matchAll(/scrollback-line-(\d+)/g)].map((m) => +m[1]));
  const box = await xterm.locator('.xterm-screen').boundingBox();
  if (!box) return null;
  await p.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  const wheel = async (dy) => {
    for (let i = 0; i < 40; i++) { await p.mouse.wheel(0, dy); await p.waitForTimeout(20); }
    await p.waitForTimeout(400);
    return nums();
  };
  const top = await wheel(-500);
  const bottom = await wheel(500);
  return { top: top.length ? Math.min(...top) : null, bottom: bottom.length ? Math.max(...bottom) : null };
}
// Type 120 numbered lines into the focused xterm and tag it.
async function fill(p, helper, marker) {
  await helper.focus();
  await p.keyboard.type('for /L %i in (1,1,120) do @echo scrollback-line-%i', { delay: 2 });
  await p.keyboard.press('Enter');
  await p.waitForTimeout(3000);
  await p.evaluate((m) => document.activeElement?.closest('.xterm')?.setAttribute('data-verify-marker', m), marker);
}
const cycle = async (steps) => {
  const trail = [];
  for (const [name, go] of steps) { await go(); await page.waitForTimeout(400); trail.push(`${name}(${await view(page)})`); }
  return trail.join(' -> ');
};
const terminalsTab = () => page.getByRole('tab', { name: 'Terminals', exact: true }).first().click();
const planTab = () => page.getByRole('tab', { name: 'Plan', exact: true }).first().click();
await check('terminal-scrollback-worker-tile', async () => {
  if (!LIVE) return { pass: null, detail: `demo renders ${await page.locator('.xterm').count()} xterms; checked in live mode` };
  await selectPlan(page, big.title);
  await terminalsTab();
  await page.waitForTimeout(500);
  const helper = page.locator('.tile:not(.pane-hidden)').filter({ has: page.locator('.pane-role-worker, .th', { hasText: 'worker' }) }).locator('.xterm-helper-textarea').first();
  if (!(await helper.count())) return { pass: false, detail: 'no live worker terminal in Terminals' };
  await fill(page, helper, 'w');
  const before = await readScrollback(page, 'w');
  const trail = await cycle([
    ['Home', () => page.keyboard.press('Control+Shift+D')], ['Plan', () => selectPlan(page, big.title)], ['Terminals', terminalsTab],
    ['Home', () => page.click('.side .brand-home')], ['Plan', () => selectPlan(page, big.title)], ['Terminals', terminalsTab],
  ]);
  const kept = await page.locator('.xterm[data-verify-marker="w"]').count();
  const after = await readScrollback(page, 'w');
  await rest(page);
  await shot(page, 'terminals-scrollback');
  return {
    pass: kept === 1 && before?.top === 1 && before?.bottom === 120 && after?.top === 1 && after?.bottom === 120,
    detail: `worker tile: before lines ${before?.top}..${before?.bottom}; ${trail}; same xterm element=${kept === 1}; after lines ${after?.top}..${after?.bottom}`,
  };
});
await check('terminal-scrollback-orchestrator-home', async () => {
  if (!LIVE) return { pass: null, detail: 'demo renders no xterms' };
  const plan = PLANS[0].title;
  await selectPlan(page, plan);
  const helper = page.locator('.orch-agent-terminal .xterm-helper-textarea').first();
  if (!(await helper.count())) return { pass: false, detail: `no live orchestrator terminal in "${plan}"` };
  await fill(page, helper, 'o');
  const before = await readScrollback(page, 'o');
  const trail = await cycle([
    ['Home', () => page.keyboard.press('Control+Shift+D')], ['Plan', () => selectPlan(page, plan)],
    ['Home', () => page.click('.side .brand-home')], ['Plan', () => selectPlan(page, plan)],
  ]);
  const kept = await page.locator('.orch-agent-terminal .xterm[data-verify-marker="o"]').count();
  const after = await readScrollback(page, 'o');
  await rest(page);
  await shot(page, 'orchestrator-scrollback');
  return {
    pass: kept === 1 && before?.top === 1 && before?.bottom === 120 && after?.top === 1 && after?.bottom === 120,
    detail: `"${plan}" orchestrator: before lines ${before?.top}..${before?.bottom}; ${trail}; same xterm element=${kept === 1}; after lines ${after?.top}..${after?.bottom}`,
  };
});
// The orchestrator changes owner between the Plan view and Terminals. Its one xterm moves
// between them without a replay (verify-term-scrollback-e2e.mjs checks this at 5 sizes).
await check('terminal-scrollback-orchestrator-plan-terminals', async () => {
  if (!LIVE) return { pass: null, detail: 'demo renders no xterms' };
  const plan = PLANS[0].title;
  const trail = await cycle([
    ['Terminals', terminalsTab], ['Plan', planTab], ['Terminals', terminalsTab], ['Plan', planTab],
  ]);
  await page.evaluate(() => document.querySelector('.orch-agent-terminal .xterm')?.setAttribute('data-verify-marker', 'o2'));
  const after = await readScrollback(page, 'o2');
  return {
    pass: after?.top === 1 && after?.bottom === 120,
    detail: `"${plan}" orchestrator after ${trail}: lines ${after?.top}..${after?.bottom} (same xterm, moved between owners)`,
  };
});

// 11. Keyboard focus is visible on Home, the Plan view and Terminals.
async function tabAudit(p, presses) {
  // Read final focus styles, not a transition's first frame.
  await p.addStyleTag({ content: '*, *::before, *::after { transition: none !important; animation: none !important; }' });
  const missing = [];
  const indirect = [];
  let count = 0;
  for (let i = 0; i < presses; i++) {
    await p.keyboard.press('Tab');
    const info = await p.evaluate(() => {
      const el = document.activeElement;
      if (!el || el === document.body) return null;
      const s = getComputedStyle(el);
      const outline = s.outlineStyle !== 'none' && parseFloat(s.outlineWidth) > 0;
      const shadow = !!s.boxShadow && s.boxShadow !== 'none';
      const label = (el.getAttribute('aria-label') || el.textContent || el.className || el.tagName).trim().slice(0, 40);
      const where = el.closest('.side') ? 'sidebar' : el.closest('.home') ? 'home' : el.closest('.plan-panel') ? 'plan' : el.closest('.top') ? 'topbar' : 'main';
      // The indicator may be drawn by a pseudo-element (the resize line) or by an ancestor via :has() (plan cards).
      const pseudo = ['::after', '::before'].some((pe) => {
        const ps = getComputedStyle(el, pe);
        return ps.content !== 'none' && ps.backgroundColor !== 'rgba(0, 0, 0, 0)' && ps.backgroundColor !== 'transparent';
      });
      let ancestor = null;
      for (let a = el.parentElement, i = 0; a && i < 4 && !ancestor; a = a.parentElement, i++) {
        const as = getComputedStyle(a);
        if (as.outlineStyle !== 'none' && parseFloat(as.outlineWidth) > 0) ancestor = a.className;
      }
      const via = outline || shadow ? 'self' : pseudo ? 'pseudo' : ancestor ? `ancestor .${ancestor.split(' ')[0]}` : null;
      return { key: `${el.tagName}|${label}|${where}`, label, where, via, ok: el.matches(':focus-visible') && !!via, xterm: !!el.closest('.xterm') };
    });
    if (!info) continue;
    count++;
    if (!info.ok && !info.xterm && !missing.some((m) => m.key === info.key)) missing.push(info);
    if (info.ok && info.via !== 'self' && !indirect.some((m) => m.key === info.key)) indirect.push(info);
  }
  return { count, missing, indirect };
}
for (const [name, prep, presses] of [
  ['home', () => page.keyboard.press('Control+Shift+D'), 90],
  ['plan', () => selectPlan(page, big.title), 90],
  ['terminals', () => page.getByRole('tab', { name: 'Terminals', exact: true }).first().click(), 40],
]) {
  await check(`focus-visible-${name}`, async () => {
    await prep();
    await rest(page);
    await page.evaluate(() => document.querySelector('.side .brand-home')?.focus());
    const r = await tabAudit(page, presses);
    if (name === 'home') await shot(page, 'home-focus');
    return { pass: r.missing.length === 0, detail: `${r.count} tab stops; without visible focus: ${r.missing.map((m) => `${m.where}:"${m.label}"`).join(', ') || 'none'}`
      + `; drawn indirectly: ${r.indirect.map((m) => `"${m.label}" (${m.via})`).join(', ') || 'none'}` };
  });
}
await check('focus-shots', async () => {
  await page.keyboard.press('Control+Shift+D');
  await rest(page);
  await page.locator('.plan-card .plan-card-title button').first().focus();
  await page.keyboard.press('Shift+Tab');
  await page.keyboard.press('Tab');
  await shot(page, 'focus-plan-card');
  await selectPlan(page, big.title);
  await rest(page);
  await page.locator('.plan-resize').focus();
  await page.keyboard.press('Shift+Tab');
  await page.keyboard.press('Tab');
  const line = await page.evaluate(() => getComputedStyle(document.querySelector('.plan-resize'), '::after').backgroundColor);
  await shot(page, 'focus-resize-handle');
  return { pass: true, detail: `screenshots of the plan-card and resize-handle focus indicators (resize line ${line})` };
});
await page.close();

// 12. No overflow at 480/600/1024/1440 on Home, Plan and Terminals.
async function overflowAudit(p) {
  return p.evaluate(() => {
    const doc = document.documentElement;
    const offenders = [];
    const vw = window.innerWidth;
    for (const el of document.querySelectorAll('.side *, .top *, .main *')) {
      if (el.closest('.xterm')) continue;
      const r = el.getBoundingClientRect();
      if (!r.width || !r.height) continue;
      const s = getComputedStyle(el);
      if (s.visibility === 'hidden' || s.display === 'none') continue;
      if (el.closest('[aria-hidden=true], [hidden], .pane-hidden, .sr-only')) continue;
      let right = r.right;
      for (let a = el.parentElement; a; a = a.parentElement) {
        if (getComputedStyle(a).overflowX !== 'visible') right = Math.min(right, a.getBoundingClientRect().right);
      }
      const spill = el.scrollWidth > el.clientWidth + 1 && s.overflowX === 'visible' && s.textOverflow !== 'ellipsis' && el.children.length === 0;
      if (right > vw + 1 || spill) offenders.push(`${el.className || el.tagName}${el.textContent ? ` "${el.textContent.trim().slice(0, 24)}"` : ''} right=${Math.round(right)}${spill ? ' spills' : ''}`);
    }
    return { pageScroll: doc.scrollWidth > doc.clientWidth, offenders: [...new Set(offenders)].slice(0, 12) };
  });
}
for (const width of WIDTHS) {
  const p = await open(width, 900);
  await check(`overflow-${width}`, async () => {
    const parts = [];
    let fails = 0;
    for (const [name, prep] of [
      ['home', async () => {}],
      ['plan', async () => { await selectPlan(p, big.title); if (width < 900) { await p.click('.orch-plan-toggle'); await p.waitForTimeout(200); } }],
      ['terminals', async () => { if (width < 900) await p.keyboard.press('Escape'); await p.getByRole('tab', { name: 'Terminals', exact: true }).first().click(); }],
    ]) {
      await prep();
      await rest(p);
      await p.waitForTimeout(250);
      const a = await overflowAudit(p);
      if (a.pageScroll || a.offenders.length) fails++;
      parts.push(`${name}: h-scroll=${a.pageScroll}${a.offenders.length ? `, overflow: ${a.offenders.join(' | ')}` : ''}`);
      if (width !== 1440 || name !== 'home') await shot(p, `w${width}-${name}`);
    }
    return { pass: fails === 0, detail: parts.join('; ') };
  });
  await p.close();
}

await finish();

async function finish() {
  record('console-errors', errors.length === 0, errors.length ? errors.slice(0, 10).join(' | ') : 'none');
  writeFileSync(path.join(outDir, `results-${MODE}.json`), JSON.stringify({ mode: MODE, daemon: LIVE ? DAEMON : null, results }, null, 2));
  const failed = results.filter((r) => r.pass === false).length;
  console.log(`${results.length - failed} of ${results.length} checks did not fail (${failed} failed)`);
  await browser.close();
  server.close();
  process.exit(failed ? 1 : 0);
}
