// Plans in the PC's order and Chat's plan filter, shot from the web build with placeholder data and no
// daemon: as shoot-cold-start.mjs, the app opens with a paired home and its cached reads in storage
// while the home's address answers nothing (so the reconnecting line shows after 2 s).
//
//   pnpm --dir apps/mobile web:export        (writes apps/mobile/dist-web)
//   node apps/mobile/scripts/shoot-plans-chat.mjs
//
// Checks: the Plans tab opens with the workspace Coordinators on top (awake with an unread reply, asleep),
// then the rows in the desktop's order (running first, then latest news, subplans under their plan,
// finished plans last; the status mark does not move a row); a tap on a workspace head folds it with a
// summary ("6 plans · 1 needs you · 1 running"), the fold survives a reload, unfolding brings the rows
// back in that order, and with 68 plans a fold and an unfold take well under a second; Chat's plan filter button
// opens a sheet listing All then the plans in that order, its search narrows the list (accents and case
// ignored), picking a plan narrows the chat list to it and its subplans, the choice is still in effect
// after a reload and the clear (x) goes back to All; with 60 plans the sheet opens and filters quickly.
// Coordinators: Chat pins them in a section of their own above the filter, under All and under a plan
// filter alike; the header of every tab (Inbox, Chat, Plans, Agents) has the Coordinator button with the
// unread count, and with two Coordinators it opens the chooser, whose row opens that Coordinator's chat.
// Plan rows end with the last contact ("talked 3h ago", "backfilled 20d ago", "no recorded contact") and
// kept plans carry a pin. Shots (70-73, 78-81) go to MOBILE_SHOTS_OUT, else VERIFY_OUT, else
// docs/mobile/shots. Names and paths are placeholders.
import { existsSync, mkdirSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';

import { freePort } from '../../../packages/ui/scripts/lib/daemon-auth.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const app = path.resolve(here, '..');
const repoRoot = path.resolve(app, '../..');
const DIST = path.join(app, 'dist-web');
const outDir = path.resolve(process.env.MOBILE_SHOTS_OUT ?? process.env.VERIFY_OUT ?? path.join(repoRoot, 'docs/mobile/shots'));
const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
if (!existsSync(path.join(DIST, 'index.html'))) throw new Error(`no web build at ${DIST}: run pnpm --dir apps/mobile web:export first`);
mkdirSync(outDir, { recursive: true });

const STATIC_PORT = await freePort();
const DEAD_PORT = await freePort(); // never listened on: every request is refused
const STATIC = `http://127.0.0.1:${STATIC_PORT}`;
const HOME = 'home-e2e';
const liveAt = Date.now() - 3 * 60_000;
const ago = (min) => String(liveAt - min * 60_000);
const WEB = 'root:c:/work/acme-web';
const SHOP = 'root:c:/work/web-shop';

const plan = (run_id, title, extra = {}) => ({
  run_id, title, kind: 'plan', status: 'running', workspace_id: WEB, workspace_name: 'acme-web', stages_total: 4, stages_done: 1,
  attempts_running: 0, needs_you: 0, news_at: null, ...extra,
});
const now = (title, status, number, extra = {}) => ({ stage_id: `stage-${number}`, title, kind: 'implementor', status, number, ...extra });
// Daemon (journal) order; the expected phone order is ORDER below.
// Last user contact: recorded (talked), backfilled, recorded but none (never) and from before recording
// (unknown, no fields); run-102 and run-104 carry the keep pin.
const contact = (min, kind, extra = {}) => ({ contact_recorded: !extra.backfilled, last_user_contact: { at: ago(min), kind, ...extra } });
const DAY_MIN = 24 * 60;
const PLANS = [
  plan('run-101', 'Billing export', { needs_you: 2, news_at: ago(40), now: now('Replace literals', 'blocked', 2), ...contact(2 * DAY_MIN, 'chat') }),
  plan('run-102', 'iOS app design', { status: 'done', stages_done: 4, news_at: ago(5), kept: true, ...contact(20 * DAY_MIN, 'brief_answer', { backfilled: true }) }),
  plan('run-103', 'Search filters', { stages_done: 3, news_at: ago(25), unlanded: true, status: 'done', stages_total: 3, contact_recorded: true }),
  plan('run-104', 'Checkout redesign', { stages_total: 6, stages_done: 2, news_at: ago(90), now: now('Cart summary', 'queued', 3), kept: true, ...contact(3 * 60, 'pane_input') }),
  plan('run-105', 'Checkout: payment step', { parent: 'run-104', stages_total: 3, stages_done: 1, attempts_running: 1, news_at: ago(2), now: now('Card form', 'running', 2, { since: ago(12) }), ...contact(3 * DAY_MIN, 'chat') }),
  plan('run-106', 'Checkout: receipts', { parent: 'run-104', stages_total: 2, stages_done: 0, news_at: ago(60), now: now('Receipt email', 'queued', 1) }),
  plan('run-107', 'Nightly import fix', { workspace_id: SHOP, workspace_name: 'web-shop', check_failed: 'ng test', news_at: ago(15) }),
  plan('run-108', 'Price rounding', { workspace_id: SHOP, workspace_name: 'web-shop', attempts_running: 1, news_at: ago(30), now: now('Round half even', 'running', 2, { since: ago(8) }) }),
];
const ORDER = ['run-104', 'run-105', 'run-106', 'run-103', 'run-101', 'run-102', 'run-108', 'run-107'];

const line = (id, run, side, body, min) => ({ side, message: { id, run_id: run, from: side === 'user' ? 'user' : 'orchestrator', to: side === 'user' ? 'orchestrator' : 'user', body, subject: '', message_type: 'agent_reply', created_at: ago(min) } });
const conv = (run_id, title, kind, last, extra = {}) => ({ run_id, title, kind, workspace_id: WEB, workspace_name: 'acme-web', recipient: kind === 'role' ? 'role:coordinator' : 'orchestrator', last, ...extra });
const CONVERSATIONS = [
  conv('role-coordinator-1', 'Coordinator', 'role', line('m1', 'role-coordinator-1', 'agent', 'Two plans wait for you; Checkout is moving.', 4), { agent_id: 'agent-coord-1', working: true }),
  conv('role-coordinator-2', 'Coordinator', 'role', line('m0', 'role-coordinator-2', 'agent', 'Nightly import needs a look at ng test.', 50), { workspace_id: SHOP, workspace_name: 'web-shop' }),
  conv('run-101', 'Billing export', 'plan', line('m2', 'run-101', 'agent', 'Keep the v1 retry cap? Asked in your inbox.', 40), { needs_you: 2 }),
  conv('run-102', 'iOS app design', 'plan', line('m3', 'run-102', 'user', 'Looks good, ship it.', 5)),
  conv('run-103', 'Search filters', 'plan', line('m4', 'run-103', 'agent', 'All steps done, ready to land.', 25)),
  conv('run-104', 'Checkout redesign', 'plan', line('m5', 'run-104', 'agent', 'Payment step is underway in its subplan.', 9)),
  conv('run-105', 'Checkout: payment step', 'plan', line('m6', 'run-105', 'agent', 'Card form tests pass locally.', 2), { working: true }),
  conv('run-106', 'Checkout: receipts', 'plan', null),
  conv('run-107', 'Nightly import fix', 'plan', line('m7', 'run-107', 'agent', 'ng test fails on the date pipe.', 15), { workspace_id: SHOP, workspace_name: 'web-shop' }),
  conv('run-108', 'Price rounding', 'plan', line('m8', 'run-108', 'user', 'Use half-even rounding.', 30), { workspace_id: SHOP, workspace_name: 'web-shop' }),
];

// The Coordinator panes: acme-web's awake and working, web-shop's asleep.
const AGENTS = [
  { agent_id: 'agent-coord-1', pane_id: 'pane-coord-1', run_id: 'role-coordinator-1', run_title: 'Coordinator', role: 'coordinator', title: 'Coordinator', activity: 'working', activity_since: Number(ago(4)) },
  { agent_id: 'pane-coord-2', pane_id: 'pane-coord-2', run_id: 'role-coordinator-2', run_title: 'Coordinator', role: 'coordinator', title: 'Coordinator', sleeping: true, activity_since: Number(ago(45)) },
];
const COORDINATORS = ['role-coordinator-1', 'role-coordinator-2'];

const slot = (data) => ({ data, cursor: 120, etag: '"cached"', at: liveAt });
const cacheOf = (plans, conversations) => ({
  v: 1,
  data: {
    cursor: 120,
    liveAt,
    messages: {},
    // Every conversation seen up to now except the newest replies of the payment step and acme-web's Coordinator.
    seen: Object.fromEntries(conversations.map((c) => [`${c.run_id}|${c.recipient}`, c.run_id === 'run-105' || c.run_id === 'role-coordinator-1' ? Number(ago(10)) : liveAt])),
    reads: {
      inbox: slot({ cursor: 120, attention: [], briefs: [] }),
      conversations: slot({ cursor: 120, conversations }),
      plans: slot({ cursor: 120, plans }),
      agents: slot({ cursor: 120, agents: AGENTS }),
    },
  },
});
const cache = cacheOf(PLANS, CONVERSATIONS);
// 60 more plans (20 with two subplans each) in a third workspace, for the sheet's speed.
const MANY = Array.from({ length: 60 }, (_, i) => plan(`run-${200 + i}`, `Filler plan ${200 + i}`, {
  workspace_id: 'root:c:/work/acme-api', workspace_name: 'acme-api', news_at: ago(100 + i), ...(i % 3 ? { parent: `run-${200 + i - (i % 3)}` } : {}),
}));
const manyCache = cacheOf([...PLANS, ...MANY], [...CONVERSATIONS, ...MANY.map((p) => conv(p.run_id, p.title, 'plan', null, { workspace_id: p.workspace_id }))]);
const homes = { homes: [{ id: HOME, name: 'Windows PC', baseUrl: `http://127.0.0.1:${DEAD_PORT}`, deviceId: 'device-e2e', pairedAt: liveAt }], activeId: HOME };

const MIME = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml', '.png': 'image/png', '.ico': 'image/x-icon', '.json': 'application/json', '.ttf': 'font/ttf' };
const server = createServer(async (req, res) => {
  const p = decodeURIComponent(new URL(req.url, STATIC).pathname);
  const file = path.join(DIST, p);
  const inside = file.startsWith(DIST) && existsSync(file) && path.extname(file);
  try {
    const data = await readFile(inside ? file : path.join(DIST, 'index.html'));
    res.writeHead(200, { 'content-type': MIME[path.extname(inside ? file : 'x.html')] ?? 'application/octet-stream' });
    res.end(data);
  } catch {
    res.writeHead(404);
    res.end();
  }
});
await new Promise((r) => server.listen(STATIC_PORT, '127.0.0.1', r));

const results = [];
const record = (id, pass, detail) => {
  results.push({ id, pass: !!pass });
  console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
};
const browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
try {
  const errors = [];
  // A phone-sized tab whose storage holds the paired home and `seededCache`; seeded once per tab, so a
  // reload keeps what the app stored (the chat filter).
  const openPage = async (seededCache) => {
    const context = await browser.newContext({ viewport: { width: 393, height: 852 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, colorScheme: 'dark' });
    await context.addInitScript(([h, c, home]) => {
      if (sessionStorage.getItem('seeded')) return;
      sessionStorage.setItem('seeded', '1');
      localStorage.setItem('sambl.homes.v1', h);
      localStorage.setItem(`sambl.cache.${home}`, c);
      sessionStorage.setItem(`home.${home}.token`, 'sd_placeholder-token');
    }, [JSON.stringify(homes), JSON.stringify(seededCache), HOME]);
    const page = await context.newPage();
    page.on('pageerror', (e) => errors.push(e.message));
    return page;
  };
  const page = await openPage(cache);
  const byTest = (id, on = page) => on.getByTestId(id).filter({ visible: true }).first();
  const shown = (id, timeout = 15_000, on = page) => byTest(id, on).waitFor({ state: 'visible', timeout }).then(() => true, () => false);
  // The run ids of the visible rows with this test id prefix, in screen order (row parts like "-line" left out).
  const ids = (prefix, on = page) => on.locator(`[data-testid^="${prefix}"]`).filter({ visible: true })
    .evaluateAll((els, p) => els.map((e) => e.dataset.testid.slice(p.length)).filter((id) => /^run-\d+$|^role-[a-z0-9-]+$/.test(id)), prefix);
  // The rows of the Coordinators pinned on top of Chat, and of the (filtered) list under them.
  const pinned = async () => ids('conversation-row-', byTest('chat-coordinators'));
  const listed = async () => ids('conversation-row-', byTest('conversation-list'));
  const label = async () => (await byTest('chat-filter-label').textContent().catch(() => null))?.trim();
  const shot = (name) => page.screenshot({ path: path.join(outDir, `${name}.png`) });
  // A reload opens the Chat tab again inside the 2 s before the reconnecting line shows.
  const freshChat = async () => {
    await page.reload();
    await shown('tab-chat');
    await byTest('tab-chat').click();
    await shown('chat-filter');
    await page.waitForTimeout(300);
  };
  const PLAN_ROWS = ['run-104', 'run-105', 'run-106'];
  const same = (a, b) => JSON.stringify([...a].sort()) === JSON.stringify([...b].sort());

  // A workspace's head on the Plans tab (the section key is home|workspace).
  const headOf = (workspace) => `plan-section-head-${HOME}|${workspace}`;
  // A reload opens the Plans tab again inside the 2 s before the reconnecting line shows.
  const freshPlans = async () => {
    await page.reload();
    await shown('tab-plans');
    await byTest('tab-plans').click();
    await shown('coordinator-row-role-coordinator-1');
    await page.waitForTimeout(300);
  };

  await page.goto(`${STATIC}/`);
  await shown('tab-plans');
  await byTest('tab-plans').click();
  await shown('plan-row-run-101');
  await shown('coordinator-row-role-coordinator-1');
  const planIds = await ids('plan-row-');
  const coordIds = (await ids('coordinator-row-')).filter((id) => !id.endsWith('-line'));
  const coordBottom = await byTest('coordinator-list').evaluate((e) => e.getBoundingClientRect().bottom);
  const firstHeadTop = await byTest(headOf(WEB)).evaluate((e) => e.getBoundingClientRect().top);
  const coordLines = [await byTest('coordinator-row-role-coordinator-1-line').textContent(), await byTest('coordinator-row-role-coordinator-2-line').textContent()];
  const coordUnread = await byTest('coordinator-unread-role-coordinator-1').textContent().catch(() => null);
  await shot('70-plans-pc-order');
  record('plans-pc-order', JSON.stringify(planIds) === JSON.stringify(ORDER), `rows ${planIds.join(', ')}; want ${ORDER.join(', ')}`);
  record(
    'plans-coordinators-on-top',
    JSON.stringify(coordIds) === JSON.stringify(COORDINATORS) && coordBottom <= firstHeadTop && coordLines[0] === 'Working' && coordLines[1]?.startsWith('Asleep') && coordUnread === '1',
    `rows ${coordIds.join(', ')}, above the workspaces ${coordBottom <= firstHeadTop}; lines ${coordLines.join(' | ')}; unread ${coordUnread}`,
  );

  // Each row ends its second line with the last contact (never a made-up time); kept plans carry a pin.
  const hints = {};
  for (const id of ORDER) hints[id] = (await byTest(`plan-contact-${id}`).textContent().catch(() => null))?.trim();
  const keptIds = await ids('plan-kept-');
  const HINTS = { 'run-101': 'talked 2d ago', 'run-102': 'backfilled 20d ago', 'run-103': 'no recorded contact', 'run-104': 'talked 3h ago', 'run-105': 'talked 3d ago', 'run-106': 'no recorded contact', 'run-107': 'no recorded contact', 'run-108': 'no recorded contact' };
  await shot('81-plans-contact-pin');
  record('plans-contact-pin', JSON.stringify(hints) === JSON.stringify(Object.fromEntries(ORDER.map((id) => [id, HINTS[id]]))) && same(keptIds, ['run-102', 'run-104']), `hints ${JSON.stringify(hints)}; pinned ${keptIds.join(', ')}`);

  // Fold acme-web: its rows go, its head says what it holds; the fold outlives a reload.
  await byTest(headOf(WEB)).click();
  await page.waitForTimeout(200);
  const foldedIds = await ids('plan-row-');
  const summary = (await byTest(`${headOf(WEB)}-summary`).textContent().catch(() => null))?.trim();
  await freshPlans();
  const keptFold = await ids('plan-row-');
  await shot('73-plans-folded');
  const WEB_SUMMARY = '6 plans · 1 needs you · 1 running';
  record('plans-fold', same(foldedIds, ['run-107', 'run-108']) && summary === WEB_SUMMARY && same(keptFold, ['run-107', 'run-108']), `rows ${foldedIds.join(', ')}, after a reload ${keptFold.join(', ')}; summary "${summary}", want "${WEB_SUMMARY}"`);
  await byTest(headOf(WEB)).click();
  await shown('plan-row-run-101');
  const unfolded = await ids('plan-row-');
  record('plans-unfold', JSON.stringify(unfolded) === JSON.stringify(ORDER), `rows ${unfolded.join(', ')}`);

  await freshChat();
  const allRows = await ids('conversation-row-');
  const pinnedAll = await pinned();
  const listAll = await listed();
  const pinnedBottom = await byTest('chat-coordinators').evaluate((e) => e.getBoundingClientRect().bottom);
  const filterTop = await byTest('chat-filter').evaluate((e) => e.getBoundingClientRect().top);
  await shot('71-chat-all');
  record('chat-all-coordinator-first', allRows[0] === 'role-coordinator-1' && allRows.length === CONVERSATIONS.length && (await label()) === 'All chats', `button "${await label()}"; rows ${allRows.join(', ')}`);
  record(
    'chat-coordinators-pinned',
    JSON.stringify(pinnedAll) === JSON.stringify(COORDINATORS) && !listAll.some((id) => id.startsWith('role-')) && listAll.length === CONVERSATIONS.length - COORDINATORS.length && pinnedBottom <= filterTop,
    `pinned ${pinnedAll.join(', ')} above the filter ${pinnedBottom <= filterTop}; list ${listAll.join(', ')}`,
  );

  // The sheet: search focused on top, All, then the plans in the Plans tab's order.
  await byTest('chat-filter').click();
  await shown('chat-filter-search');
  await shown('chat-filter-run-104');
  await page.waitForTimeout(400);
  const sheetIds = await ids('chat-filter-');
  const focused = await page.evaluate(() => document.activeElement?.getAttribute('data-testid'));
  await shot('78-chat-filter-sheet');
  record('chat-filter-sheet-order', JSON.stringify(sheetIds) === JSON.stringify(ORDER) && (await byTest('chat-filter-all').isVisible()), `rows ${sheetIds.join(', ')}; want All, ${ORDER.join(', ')}`);
  record('chat-filter-search-focused', focused === 'chat-filter-search', `focused ${focused}`);

  await byTest('chat-filter-search').fill('CHÉCKOUT');
  await page.waitForTimeout(200);
  const accentIds = await ids('chat-filter-');
  await byTest('chat-filter-search').fill('checkout');
  await page.waitForTimeout(200);
  const searchIds = await ids('chat-filter-');
  await shot('79-chat-filter-search');
  record('chat-filter-search', same(accentIds, PLAN_ROWS) && same(searchIds, PLAN_ROWS), `"CHÉCKOUT" ${accentIds.join(', ')}; "checkout" ${searchIds.join(', ')}`);

  await byTest('chat-filter-run-104').click();
  await page.waitForTimeout(400);
  const closed = !(await byTest('chat-filter-search').isVisible().catch(() => false));
  const planRows = await listed();
  const pinnedPlan = await pinned();
  record('chat-plan-filter', closed && same(planRows, PLAN_ROWS), `sheet closed ${closed}; rows ${planRows.join(', ')}`);
  record('chat-coordinators-pinned-under-filter', JSON.stringify(pinnedPlan) === JSON.stringify(COORDINATORS), `pinned ${pinnedPlan.join(', ')} with the filter on "${await label()}"`);

  // After a reload the plan is still the filter.
  await freshChat();
  const keptRows = await listed();
  const keptLabel = await label();
  await shot('72-chat-plan-filter');
  record('chat-filter-kept', same(keptRows, PLAN_ROWS) && keptLabel?.startsWith('Checkout redesign'), `after a reload: button "${keptLabel}"; rows ${keptRows.join(', ')}`);

  await byTest('chat-filter-clear').click();
  await page.waitForTimeout(300);
  const clearedRows = await ids('conversation-row-');
  record('chat-filter-clear', clearedRows[0] === 'role-coordinator-1' && clearedRows.length === CONVERSATIONS.length && (await label()) === 'All chats', `button "${await label()}"; rows ${clearedRows.join(', ')}`);

  // The Coordinator button on every tab: acme-web's unread reply on it; two Coordinators, so the chooser.
  const onTabs = [];
  for (const tab of ['inbox', 'chat', 'plans', 'agents']) {
    await byTest(`tab-${tab}`).click();
    if (await shown('coordinator-shortcut', 5_000)) onTabs.push(tab);
  }
  const badge = (await byTest('coordinator-shortcut-unread').textContent().catch(() => null))?.trim();
  record('coordinator-shortcut-every-tab', onTabs.length === 4 && badge === '1', `on ${onTabs.join(', ')}; unread "${badge}"`);
  await byTest('tab-inbox').click();
  await byTest('coordinator-shortcut').click();
  const chooser = await shown('screen-coordinators', 5_000);
  await page.waitForTimeout(300);
  const chooserIds = (await ids('coordinator-row-', byTest('coordinator-chooser'))).filter((id) => !id.endsWith('-line'));
  await shot('80-coordinators-chooser');
  await byTest('coordinator-row-role-coordinator-2').click();
  const thread = await shown('screen-chat-thread', 5_000);
  const threadTitle = await page.getByText('Coordinator · web-shop').filter({ visible: true }).count();
  record('coordinator-shortcut-chooser', chooser && JSON.stringify(chooserIds) === JSON.stringify(COORDINATORS) && thread && threadTitle > 0, `chooser ${chooser}: ${chooserIds.join(', ')}; the web-shop chat ${thread}, titled ${threadTitle > 0}`);

  // 68 plans: the sheet opens and narrows without lag.
  const big = await openPage(manyCache);
  await big.goto(`${STATIC}/`);
  await shown('tab-chat', 15_000, big);
  await byTest('tab-chat', big).click();
  await shown('chat-filter', 15_000, big);
  let t = Date.now();
  await byTest('chat-filter', big).click();
  await shown('chat-filter-run-104', 5_000, big);
  const openMs = Date.now() - t;
  t = Date.now();
  await byTest('chat-filter-search', big).fill('filler 237');
  await shown('chat-filter-run-237', 5_000, big);
  await byTest('chat-filter-run-104', big).waitFor({ state: 'hidden', timeout: 5_000 }).catch(() => {});
  const searchMs = Date.now() - t;
  const bigIds = await ids('chat-filter-', big);
  record('chat-filter-many-plans', openMs < 1500 && searchMs < 1000 && same(bigIds, ['run-237']), `open ${openMs} ms, search ${searchMs} ms; rows ${bigIds.join(', ')}`);

  // 68 plans on the Plans tab: folding and unfolding the 60-plan workspace is quick.
  const API = 'root:c:/work/acme-api';
  await big.reload();
  await shown('tab-plans', 15_000, big);
  await byTest('tab-plans', big).click();
  await shown(headOf(API), 15_000, big);
  t = Date.now();
  await byTest(headOf(API), big).click();
  await big.locator('[data-testid="plan-row-run-200"]').waitFor({ state: 'detached', timeout: 5_000 }).catch(() => {});
  const foldMs = Date.now() - t;
  const foldedApi = (await ids('plan-row-', big)).filter((id) => Number(id.slice(4)) >= 200).length;
  t = Date.now();
  await byTest(headOf(API), big).click();
  const back = await shown('plan-row-run-259', 5_000, big);
  const unfoldMs = Date.now() - t;
  record('plans-fold-many-plans', foldMs < 1000 && unfoldMs < 1000 && foldedApi === 0 && back, `fold ${foldMs} ms (${foldedApi} acme-api rows left), unfold ${unfoldMs} ms`);
  record('no-page-errors', errors.length === 0, errors.slice(0, 3).join(' | ') || 'none');
} finally {
  await browser.close();
  server.close();
}
const failed = results.filter((r) => !r.pass).length;
console.log(`${results.length - failed}/${results.length} passed; shots in ${outDir}`);
process.exit(failed ? 1 : 0);
