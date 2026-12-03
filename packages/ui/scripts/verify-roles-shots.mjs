// Demo-mode screenshots of standing roles (ADR-008 section 8 and its amendment of 2026-11-15, plans run-271546
// and run-297866): the sidebar's Roles group, the Overview's Roles line with the role brief in the needs-you list,
// the Roles group of Terminals with the live Coordinator, the terminal-first Coordinator page (its terminal fills
// the main area under one header row, the drawer closed), the details drawer on each tab (Charter with Keep awake,
// State file and its history, Subscriptions, Permissions, Log with the open brief, Release train with Propose
// release and the release brief's Push / Not yet) and the sleeping Check host with Wake. Needs the Vite dev server
// on :5781 (`npx vite --port 5781 --strictPort` in packages/ui) and SHOTS=<dir>. Prints what it found and fails on
// page errors, a missing piece, a terminal that is not the main area or a drawer open by default.
import { chromium } from 'playwright-core';
import { mkdirSync } from 'node:fs';

const out = process.env.SHOTS;
if (!out) throw new Error('set SHOTS');
mkdirSync(out, { recursive: true });
const base = process.env.UI_URL ?? 'http://localhost:5781';
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
const problems = [];
page.on('pageerror', (error) => problems.push(`pageerror ${error.message}`));
await page.goto(`${base}/?demo=1`, { waitUntil: 'networkidle' });
await page.waitForSelector('.hc-home[data-open] .ov-plans', { timeout: 90_000 });
await page.waitForTimeout(1500);
const shot = async (name) => { await page.waitForTimeout(300); await page.screenshot({ path: `${out}/${name}.png` }); };
const texts = (selector) => page.$$eval(selector, (els) => els.map((el) => el.textContent.trim()));

// Overview: the Roles line under repo-a, the role brief among the needs-you rows.
const overview = {
  roles: await texts('.ov-roles .ov-role b'),
  roleNeed: await page.$$eval('.ov-need', (els) => els.filter((el) => el.dataset.card?.startsWith('role-')).map((el) => el.querySelector('.ov-need-where')?.textContent)),
  sidebarRoles: await texts('.side .side-roles .role-item .t'),
};
console.log(JSON.stringify(overview, null, 1));
if (!overview.roles.includes('Coordinator')) problems.push('no Roles line in the Overview');
if (!overview.roleNeed.some((where) => where?.startsWith('Coordinator'))) problems.push('the role brief is not in the needs-you list, named after the role');
if (!overview.sidebarRoles.includes('Check host')) problems.push('no Roles group in the sidebar');
await shot('01-overview-roles');

// Terminals: the live Coordinator pane in a Roles group; the sleeping Check host stays out.
await page.click('.hc-head [data-tab="terminals"]');
await page.waitForTimeout(800);
const roleTiles = await page.locator('.hc-terms .hc-tgroup[data-group="roles"] .tile').count();
if (roleTiles !== 1) problems.push(`the Roles group in Terminals has ${roleTiles} tiles, not the Coordinator's one`);
await shot('02-terminals-roles');

// The role page: the Coordinator from the sidebar, its terminal the main area, the drawer closed.
await page.click('.side .role-item[data-role="role:coordinator"]');
await page.waitForSelector('.rl-page', { timeout: 10_000 });
await page.waitForTimeout(600);
const layout = await page.evaluate(() => {
  const box = (selector) => { const r = document.querySelector(selector)?.getBoundingClientRect(); return r ? { x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height) } : null; };
  return {
    crumb: document.querySelector('.main > .top .crumb')?.textContent,
    layout: document.querySelector('.rl-page')?.getAttribute('data-layout'),
    state: document.querySelector('.rl-head .rl-state')?.textContent,
    waits: document.querySelector('.rl-head .rl-waits')?.textContent,
    head: box('.rl-head'),
    main: box('.main'),
    term: box('.rl-stage .rl-term'),
    transcript: document.querySelector('.rl-term')?.textContent?.includes('Claude Code') ?? false,
    drawer: !!document.querySelector('.rl-drawer'),
    details: document.querySelector('.rl-details')?.getAttribute('aria-expanded'),
    stateFileOnPage: !!document.querySelector('.rl-fact'),
  };
});
console.log(JSON.stringify(layout, null, 1));
if (!layout.crumb?.includes('Roles')) problems.push('the top bar does not name the role');
if (layout.layout !== 'live' || !layout.state?.includes('Awake')) problems.push(`the demo Coordinator is not live: ${layout.layout} / ${layout.state}`);
if (!layout.term || !layout.main || layout.term.w < layout.main.w * 0.9 || layout.term.h < layout.main.h * 0.75) problems.push(`the terminal is not the main area: ${JSON.stringify(layout.term)} of ${JSON.stringify(layout.main)}`);
if (!layout.head || layout.head.h > 56) problems.push(`the header is not one compact row: ${JSON.stringify(layout.head)}`);
if (!layout.transcript) problems.push('the demo terminal shows no transcript');
if (layout.drawer || layout.details !== 'false') problems.push('the details drawer is open by default');
if (layout.stateFileOnPage) problems.push('the state file shows outside the drawer');
if (!layout.waits?.includes('open brief')) problems.push(`the header does not say what it waits on: ${layout.waits}`);
await shot('03-role-coordinator-terminal');

// The drawer on each tab.
const tab = async (name) => {
  const el = page.locator('.rl-drawer [role="tab"]', { hasText: name }).first();
  if (await el.count()) { await el.click(); await page.waitForTimeout(400); return true; }
  problems.push(`no ${name} tab`);
  return false;
};
await page.click('.rl-details');
await page.waitForSelector('.rl-drawer', { timeout: 5_000 });
const drawer = await page.evaluate(() => ({
  tabs: [...document.querySelectorAll('.rl-drawer [role="tab"]')].map((el) => el.textContent.replace(/\d+$/, '').trim()),
  term: Math.round(document.querySelector('.rl-stage .rl-term')?.getBoundingClientRect().width ?? 0),
  keepAwake: document.querySelector('.rl-keep input')?.checked,
}));
console.log(JSON.stringify(drawer, null, 1));
if (drawer.tabs.join('|') !== 'Charter|State file|Subscriptions|Permissions|Log|Release train') problems.push(`drawer tabs: ${drawer.tabs.join('|')}`);
if (drawer.term < 500) problems.push(`the terminal shrank to ${drawer.term}px beside the drawer`);
if (drawer.keepAwake !== true) problems.push('no Keep awake on the Coordinator charter');
await shot('04-drawer-charter');
if (await tab('State file')) {
  const facts = await page.locator('.rl-drawer .rl-fact').count();
  const stale = await page.locator('.rl-drawer .rl-fact[data-stale]').count();
  if (!facts || !stale) problems.push(`state file: ${facts} facts, ${stale} stale`);
  await shot('05-drawer-state');
  const history = page.locator('.rl-drawer button', { hasText: 'History' }).first();
  if (await history.count()) { await history.click(); await page.waitForTimeout(500); await shot('06-drawer-history'); await history.click().catch(() => {}); }
  else problems.push('no History on the state file');
}
if (await tab('Subscriptions')) await shot('07-drawer-subscriptions');
if (await tab('Permissions')) await shot('08-drawer-permissions');
if (await tab('Log')) {
  const routed = await page.evaluate(() => [...document.querySelectorAll('.rl-drawer *')].some((el) => el.children.length === 0 && /routed to Coordinator/.test(el.textContent ?? '')));
  if (!routed) problems.push('the log shows no routed message');
  if (!(await page.locator('.rl-drawer .rl-briefs .brief-card').count())) problems.push('the open role brief is not on top of the log');
  await shot('09-drawer-log');
}
if (await tab('Release train')) {
  await shot('10-drawer-release-train');
  const propose = page.locator('.rl-drawer button', { hasText: 'Propose release' }).first();
  if (await propose.count() && await propose.isEnabled()) {
    await propose.click();
    await page.waitForTimeout(600);
    const buttons = await texts('.rl-drawer .brief-card button');
    if (!buttons.some((text) => text.includes('Push main')) || !buttons.some((text) => text.includes('Not yet'))) problems.push(`the release brief has no Push / Not yet: ${buttons.join(' | ')}`);
    await shot('11-drawer-release-brief');
  } else problems.push('Propose release is missing or off in the demo');
}

// The header's brief count opens the brief in the drawer's Log.
await page.locator('.rl-drawer-x').click();
await page.waitForTimeout(300);
const briefs = page.locator('.rl-waits-briefs');
if (await briefs.count()) {
  await briefs.click();
  await page.waitForTimeout(400);
  const selected = await page.getAttribute('.rl-drawer [role="tab"][aria-selected="true"]', 'data-tab').catch(() => null);
  if (selected !== 'log') problems.push(`the brief count opened ${selected}, not the Log`);
  await shot('12-header-briefs-in-drawer');
  await page.locator('.rl-drawer-x').click();
} else problems.push('no open-brief count in the header');

// The sleeping Check host: Asleep, woke <time>, with Wake; its drawer starts closed.
await page.click('.side .role-item[data-role="role:check-host"]');
await page.waitForTimeout(800);
const host = await page.evaluate(() => ({
  layout: document.querySelector('.rl-page')?.getAttribute('data-layout'),
  idle: document.querySelector('.rl-idle b')?.textContent,
  wake: !!document.querySelector('.rl-idle .rl-wake'),
  drawer: !!document.querySelector('.rl-drawer'),
}));
console.log(JSON.stringify(host, null, 1));
if (host.layout !== 'asleep' || !/^Asleep, woke /.test(host.idle ?? '') || !host.wake) problems.push(`the Check host is not asleep with Wake: ${JSON.stringify(host)}`);
if (host.drawer) problems.push('the Check host drawer is open by default');
await shot('13-role-check-host-asleep');

await browser.close();
if (problems.length) {
  console.error(problems.join('\n'));
  process.exit(1);
}
console.log('roles shots ok');
