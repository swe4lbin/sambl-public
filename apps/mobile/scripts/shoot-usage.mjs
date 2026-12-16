// The Claude usage meter on the Plans tab and its breakdown sheet, shot from the web build with
// placeholder data and no daemon: the app opens with a paired home and its cached reads in storage (as
// shoot-plans-chat.mjs), and the home's address is a small fake that opens the stream with a hello
// frame and answers the read-only `usage` command, so the sheet loads as on a live home.
//
//   pnpm --dir apps/mobile web:export        (writes apps/mobile/dist-web)
//   node apps/mobile/scripts/shoot-usage.mjs
//
// Checks: two accounts show two named meters (the second near its 5-hour limit, no weekly reading
// yet), the sheet ranks plans by share with outside Sambl and cloud: not measured after them and the
// estimate labelled as not billed, a plan opens to its panes, the window and account switches ask
// again; one account shows no name; hit, passed reset and no reading read as they should. Shots
// (90-96) go to MOBILE_SHOTS_OUT, else VERIFY_OUT, else docs/mobile/shots. Names and paths are placeholders.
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
const HOME_PORT = await freePort();
const STATIC = `http://127.0.0.1:${STATIC_PORT}`;
const HOME = 'home-e2e';
const now = Date.now();
const liveAt = now - 60_000;
const iso = (ms) => new Date(ms).toISOString();
const ago = (min) => String(now - min * 60_000);
const WEB = 'root:c:/work/acme-web';
const OWN = 'C:\\demo\\home\\.claude';
const WORK = 'C:\\demo\\home\\.claude-work';

const plan = (run_id, title, extra = {}) => ({
  run_id, title, kind: 'plan', status: 'running', workspace_id: WEB, workspace_name: 'acme-web', stages_total: 4, stages_done: 1,
  attempts_running: 1, needs_you: 0, news_at: null, ...extra,
});
const PLANS = [
  plan('run-101', 'Billing export', { news_at: ago(3), now: { stage_id: 'stage-2', title: 'Replace literals', kind: 'implementor', status: 'running', number: 2, since: ago(20) } }),
  plan('run-104', 'Checkout redesign', { news_at: ago(8), needs_you: 1 }),
  plan('run-103', 'Endpoint sweep', { news_at: ago(30), attempts_running: 0 }),
];

// Readings: the top of the hour 3 hours on for the 5-hour window, 4 days on for the week.
const topOfHour = (ms) => { const d = new Date(ms); d.setMinutes(0, 0, 0); return d.getTime(); };
const FIVE = topOfHour(now + 3 * 3_600_000);
const WEEK = now + 4 * 86_400_000;
const reading = (used, resetsAt, extra = {}) => ({ used_percentage: used, resets_at: iso(resetsAt), observed_at: iso(now - 4 * 60_000), from_pane: 'pane-2', ...extra });
const own = (limits) => ({ account: OWN, limits, plans_five_hour: [{ run_id: 'run-101', share: 0.46 }, { run_id: 'run-104', share: 0.21 }] });
const CASES = {
  two: { accounts: [own({ five_hour: reading(42, FIVE), seven_day: reading(61, WEEK) }), { account: WORK, limits: { five_hour: reading(93, now + 47 * 60_000), seven_day: null }, plans_five_hour: [{ run_id: 'session-7', share: 0.8 }] }] },
  one: { accounts: [own({ five_hour: reading(42, FIVE), seven_day: reading(61, WEEK) })] },
  hit: { accounts: [own({ five_hour: reading(100, FIVE), seven_day: reading(78, WEEK), hit: { kind: 'five_hour', resets_at: iso(FIVE), at: iso(now - 6 * 60_000), pane: 'pane-6' } })] },
  reset: { accounts: [own({ five_hour: reading(88, now - 20 * 60_000, { reset: true }), seven_day: reading(64, WEEK) })] },
  unknown: { accounts: [own({ five_hour: null, seven_day: null })] },
};

const tokens = (n) => ({ input: Math.round(n * 0.02), output: Math.round(n * 0.04), cache_read: Math.round(n * 0.86), cache_write: Math.round(n * 0.08) });
const usagePlan = (run_id, title, share, usd, panes) => ({
  run_id, title, share, tokens: tokens(share * 3.84e7), api_usd_estimate: usd,
  panes: panes.map(([role, pane_id, attempt_id, part]) => ({ role, pane_id, attempt_id, stage_id: null, share: share * part, tokens: tokens(share * part * 3.84e7), api_usd_estimate: usd * part })),
});
const spend = (window, account) => {
  const scale = window === 'five_hour' ? 1 : window === 'seven_day' ? 5.5 : 9;
  const base = { window, since: window === 'plan' ? null : iso(now - 3 * 3_600_000), unit: 'token_share', estimate: 'API list prices: an estimate, not billed.', total_tokens: Math.round(3.84e7 * scale), cloud: { measured: false }, scanned_at: iso(now - 40_000) };
  if (account === WORK) return { ...base, total_tokens: Math.round(1.28e7 * scale), plans: [usagePlan('session-7', 'Fix flaky login test', 0.8, 2.1 * scale, [['session', 'pane-session-7', null, 1]])], outside_sambl: { share: 0.2, tokens: tokens(2e6), api_usd_estimate: 0.5 * scale } };
  const later = window !== 'five_hour';
  return {
    ...base,
    plans: [
      usagePlan('run-101', 'Billing export', later ? 0.31 : 0.46, 6.4 * scale, [['worker', 'pane-2', 'attempt-12', 0.7], ['orchestrator', 'pane-1', null, 0.22], ['unknown', null, null, 0.08]]),
      usagePlan('run-104', 'Checkout redesign', later ? 0.38 : 0.21, 3.1 * scale, [['worker', 'pane-6', 'attempt-31', 0.85], ['orchestrator', 'pane-5', null, 0.15]]),
      usagePlan('run-103', 'Endpoint sweep', 0.12, 1.7 * scale, [['worker', 'pane-3', 'attempt-27', 1]]),
      usagePlan('role-coordinator-1', 'Coordinator', 0.06, 0.8 * scale, [['role', 'pane-coord-1', null, 1]]),
    ],
    outside_sambl: { share: later ? 0.13 : 0.15, tokens: tokens(5.7e6 * scale), api_usd_estimate: 2.0 * scale },
  };
};
let usageCase = 'two';
const asked = [];
const report = (arg) => {
  const window = arg === '7d' ? 'seven_day' : arg === 'plan' ? 'plan' : 'five_hour';
  return { accounts: CASES[usageCase].accounts.map((a) => ({ account: a.account, limits: a.limits, spend: spend(window, a.account) })) };
};

const slot = (data) => ({ data, cursor: 120, etag: '"cached"', at: liveAt });
const cacheOf = (usage) => ({
  v: 1,
  data: {
    cursor: 120, liveAt, messages: {}, seen: {},
    reads: {
      inbox: slot({ cursor: 120, attention: [], briefs: [] }),
      conversations: slot({ cursor: 120, conversations: [] }),
      plans: slot({ cursor: 120, plans: PLANS, usage }),
      agents: slot({ cursor: 120, agents: [] }),
    },
  },
});
const homes = { homes: [{ id: HOME, name: 'Windows PC', baseUrl: `http://127.0.0.1:${HOME_PORT}`, deviceId: 'device-e2e', pairedAt: liveAt }], activeId: HOME };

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

// The fake home: the stream says hello and pings, the reads answer what the cache holds, `/cmd` answers
// `usage` (anything else gets no seqs). Another origin than the app's, so every answer carries CORS headers.
const cors = { 'access-control-allow-origin': '*', 'access-control-allow-headers': '*', 'access-control-allow-methods': 'GET, POST, OPTIONS', 'access-control-expose-headers': '*' };
const streams = new Set();
const home = createServer((req, res) => {
  const url = new URL(req.url, `http://127.0.0.1:${HOME_PORT}`);
  const json = (body) => { res.writeHead(200, { ...cors, 'content-type': 'application/json' }); res.end(JSON.stringify(body)); };
  if (req.method === 'OPTIONS') { res.writeHead(204, cors); res.end(); return; }
  if (url.pathname === '/stream') {
    res.writeHead(200, { ...cors, 'content-type': 'text/event-stream', 'cache-control': 'no-cache' });
    res.write(`retry: 3000\n\nevent: hello\ndata: ${JSON.stringify({ app_api_version: 1, cursor: 120, head: 120, heartbeat_secs: 15 })}\n\n`);
    const ping = setInterval(() => res.write(`event: ping\ndata: ${JSON.stringify({ head: 120 })}\n\n`), 5_000);
    streams.add(res);
    req.on('close', () => { clearInterval(ping); streams.delete(res); });
    return;
  }
  if (url.pathname === '/remote/whoami') return json({ device_id: 'device-e2e', name: 'iPhone', allow_terminal_input: false });
  if (url.pathname === '/app/plans') return json({ cursor: 120, plans: PLANS, usage: CASES[usageCase] });
  if (url.pathname === '/app/inbox') return json({ cursor: 120, briefs: [], attention: [] });
  if (url.pathname === '/app/conversations') return json({ cursor: 120, conversations: [] });
  if (url.pathname === '/app/agents') return json({ cursor: 120, agents: [] });
  if (url.pathname === '/cmd') {
    let body = '';
    req.on('data', (c) => { body += c; });
    req.on('end', () => {
      const rpc = JSON.parse(body || '{}');
      const params = rpc.params ?? {};
      if (params.kind === 'usage') asked.push(params.window);
      json({ jsonrpc: '2.0', id: rpc.id ?? 1, result: params.kind === 'usage' ? report(params.window) : { seqs: [] } });
    });
    return;
  }
  res.writeHead(404, cors);
  res.end();
});
await new Promise((r) => home.listen(HOME_PORT, '127.0.0.1', r));

const results = [];
const record = (id, pass, detail) => {
  results.push({ id, pass: !!pass });
  console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
};
const browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
try {
  const errors = [];
  const openPage = async (which) => {
    usageCase = which;
    const context = await browser.newContext({ viewport: { width: 393, height: 852 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, colorScheme: 'dark' });
    await context.addInitScript(([h, c, id]) => {
      localStorage.setItem('sambl.homes.v1', h);
      localStorage.setItem(`sambl.cache.${id}`, c);
      sessionStorage.setItem(`home.${id}.token`, 'sd_placeholder-token');
    }, [JSON.stringify(homes), JSON.stringify(cacheOf(CASES[which])), HOME]);
    const page = await context.newPage();
    page.on('pageerror', (e) => errors.push(e.message));
    await page.goto(STATIC, { waitUntil: 'load' });
    const tab = page.getByTestId('tab-plans').filter({ visible: true }).first();
    await tab.waitFor({ state: 'visible', timeout: 30_000 });
    await tab.click();
    await page.getByTestId(`usage-meter-${HOME}`).filter({ visible: true }).first().waitFor({ state: 'visible', timeout: 15_000 });
    await page.waitForTimeout(400);
    return page;
  };
  const text = async (page, id) => ((await page.getByTestId(id).filter({ visible: true }).first().textContent({ timeout: 5_000 }).catch(() => null)) ?? '').trim();
  const visible = (page, id, timeout = 5_000) => page.getByTestId(id).filter({ visible: true }).first().waitFor({ state: 'visible', timeout }).then(() => true, () => false);
  const shot = (page, name) => page.screenshot({ path: path.join(outDir, `${name}.png`) });
  const rows = (page, prefix) => page.locator(`[data-testid^="${prefix}"]`).filter({ visible: true }).evaluateAll((els, p) => els.map((e) => e.dataset.testid.slice(p.length)), prefix);

  // Two accounts: named meters, the second near its limit.
  const page = await openPage('two');
  const five = await text(page, 'usage-window-.claude-five_hour');
  const work = await text(page, 'usage-window-.claude-work-five_hour');
  const workWeek = await text(page, 'usage-window-.claude-work-seven_day');
  record('meter-two-accounts', /^5h 42% · resets \S+/.test(five) && /^5h 93% · resets \S+/.test(work) && workWeek === 'week · no reading yet', `${five} | ${work} | ${workWeek}`);
  record('meter-no-dollars', !(await page.getByTestId('usage-meters').textContent()).includes('$'), 'no $ in the meter');
  await shot(page, '90-usage-meter-two-accounts');

  // The sheet: plans by share, outside Sambl and cloud after them, the estimate labelled.
  await page.getByTestId(`usage-meter-${HOME}`).filter({ visible: true }).first().click();
  const loaded = await visible(page, 'usage-breakdown', 10_000);
  const order = await rows(page, 'usage-plan-row-');
  record('sheet-ranked', loaded && JSON.stringify(order) === JSON.stringify(['run-101', 'run-104', 'run-103', 'role-coordinator-1']), order.join(', '));
  record('sheet-estimate-label', (await text(page, 'usage-usd-head')) === 'API-price estimate (not billed)' && (await text(page, 'usage-cloud')).startsWith('cloud: not measured'), 'label and cloud row');
  await page.waitForTimeout(300);
  await shot(page, '91-usage-sheet-5h');
  await page.getByTestId('usage-plan-row-run-101').filter({ visible: true }).first().click();
  const panes = await rows(page, 'usage-pane-');
  record('sheet-plan-panes', JSON.stringify(panes) === JSON.stringify(['pane-2', 'pane-1', 'unknown']), panes.join(', '));
  await page.waitForTimeout(200);
  await shot(page, '92-usage-sheet-plan-open');
  await page.getByTestId('usage-window-chip-7d').filter({ visible: true }).first().click();
  await page.waitForTimeout(500);
  const week = await rows(page, 'usage-plan-row-');
  record('sheet-week', asked.includes('7d') && week[0] === 'run-104', `asked ${asked.join(', ')}; first ${week[0]}`);
  await shot(page, '93-usage-sheet-week');
  await page.getByTestId('usage-account-chip-.claude-work').filter({ visible: true }).first().click();
  await page.waitForTimeout(300);
  const second = await rows(page, 'usage-plan-row-');
  record('sheet-second-account', JSON.stringify(second) === JSON.stringify(['session-7']), second.join(', '));
  await shot(page, '94-usage-sheet-second-account');
  await page.context().close();

  // One account: no name; the hit, passed-reset and unknown cases.
  for (const [which, want, name] of [
    ['one', /^5h 42% · resets \S+$/, '95-usage-meter-one'],
    ['hit', /^5h 100% · limit hit · resets \S+$/, '96-usage-meter-hit'],
    ['reset', /^5h · reset at \S+, next reading with the next request$/, '97-usage-meter-reset'],
    ['unknown', /^5h · no reading yet$/, '98-usage-meter-unknown'],
  ]) {
    const p = await openPage(which);
    const line = await text(p, 'usage-window-own-five_hour');
    const named = await p.locator('[data-testid^="usage-account-"]').filter({ visible: true }).evaluateAll((els) => els.map((e) => e.dataset.testid));
    record(`meter-${which}`, want.test(line) && JSON.stringify(named) === JSON.stringify(['usage-account-own']), `${line} (${named.join(', ')})`);
    await shot(p, name);
    await p.context().close();
  }
  record('no-page-errors', errors.length === 0, errors.slice(0, 3).join(' | ') || 'none');
} finally {
  await browser.close();
  for (const s of streams) s.end();
  server.close();
  home.close();
}
const failed = results.filter((r) => !r.pass).length;
console.log(`${results.length - failed}/${results.length} passed; shots in ${outDir}`);
process.exit(failed ? 1 : 0);
