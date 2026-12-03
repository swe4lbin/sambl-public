// Live check of the branch picker against a real, isolated daemon with fake agents.
// Run after `pnpm build` and `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-branch-picker-e2e.mjs
// It copies the binaries into %TEMP%/sambl-branch-picker-e2e and runs its own daemon on
// SAMBL_E2E_PORT (default 4651, never 4499) with its own data dir and a rustc-built fake agent.
// Scratch folders:
//   shop/    main checked out, .github/workflows/deploy.yml deploys on push to main; develop and
//            feature/checkout; a bare origin that also has release/2.3 (origin only).
//   shop2/   a copy of shop without a workspace base: its plan waits for a base branch.
//   suite/   no repo itself; api/ (main, develop) and web/ (main, deploys on push).
//   empty/   no repo.
// Checks: New workspace loads branches for a typed folder, preselects the recommended branch and
// sends it as RunCreate.base_branches (single and multi repo), but never preselects a branch that
// deploys on push (web starts unselected until main is picked explicitly); picker order, filter, keyboard and
// the deploy warning with evidence; the no-repo and load-failure hints; the workspace default in
// Settings (WorkspaceSetBaseBranch); Plan settings' "Workspace default (<branch>)"; the base-branch
// attention item uses the same picker. Screenshots and results: docs/verification/branch-picker/.
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, openSync, rmSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch, freePort, uiQuery } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';
import { chromium } from 'playwright-core';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/branch-picker');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4651);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const TEMP = process.env.TEMP ?? process.env.TMP;
const SCRATCH = path.join(TEMP, 'sambl-branch-picker-e2e');
const BIN = path.join(SCRATCH, 'bin');
const FAKEBIN = path.join(SCRATCH, 'fakebin');
const DATA = path.join(SCRATCH, 'data');
// The UI server's port is picked up front: the daemon must list its origin in SAMBL_ALLOWED_ORIGINS.
const UI_ORIGIN = `http://127.0.0.1:${await freePort()}`;
const SHOP = path.join(SCRATCH, 'shop');
const SHOP2 = path.join(SCRATCH, 'shop2');
const SUITE = path.join(SCRATCH, 'suite');
const EMPTY = path.join(SCRATCH, 'empty');
const MISSING = path.join(SCRATCH, 'missing');
const GIT_ID = ['-c', 'user.name=branch-picker-e2e', '-c', 'user.email=branch-picker-e2e@example.invalid'];
mkdirSync(outDir, { recursive: true });

const results = [];
const record = (id, pass, detail) => {
  results.push({ id, pass: !!pass, detail });
  console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// ---------------------------------------------------------------- processes
const psJson = (script) => {
  const out = execFileSync('powershell', ['-NoProfile', '-Command', `${script} | ConvertTo-Json -Compress`], { encoding: 'utf8' }).trim();
  if (!out) return [];
  const value = JSON.parse(out);
  return Array.isArray(value) ? value : [value];
};
const daemonPids = () => psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${PORT}*' } | Select-Object ProcessId`).map((p) => p.ProcessId);
const fakeAgents = () => psJson(`Get-CimInstance Win32_Process -Filter "Name='claude.exe' OR Name='omp.exe'" | Where-Object { $_.ExecutablePath -like '*sambl-branch-picker-e2e*' } | Select-Object ProcessId`);
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* already gone */ } };
const stopAll = () => { for (const pid of daemonPids()) killTree(pid); for (const p of fakeAgents()) killTree(p.ProcessId); };

const FAKE_AGENT = `use std::io::Write;
fn main() {
    let mut out = std::io::stdout();
    let _ = write!(out, "fake agent ready\\r\\n");
    let _ = out.flush();
    loop { std::thread::park(); }
}
`;
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_')));
function startDaemon() {
  const env = cleanEnv();
  const pathKey = Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH';
  env[pathKey] = `${FAKEBIN};${env[pathKey]}`;
  env.SAMBL_DATA_DIR = DATA;
  // Never the live worktree root (lib/e2e-isolation.mjs).
  env.SAMBL_WORKTREE_ROOT = path.join(SCRATCH, 'worktrees');
  assertIsolatedDaemonEnv(env);
  env.SAMBL_ALLOWED_ORIGINS = UI_ORIGIN;
  env.SAMBL_CLAUDE_BIN = path.join(FAKEBIN, 'claude.exe');
  const out = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', SHOP, '--port', String(PORT)], { env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
}
const snap = async () => (await authFetch(DATA)(`${DAEMON}/snapshot`)).json();
async function waitFor(label, fn, timeout = 20_000, every = 250) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try { last = await fn(); if (last) return last; } catch (error) { last = error; }
    await sleep(every);
  }
  throw new Error(`timed out waiting for ${label}${last instanceof Error ? `: ${last.message}` : ''}`);
}
async function rpc(params) {
  const res = await authFetch(DATA)(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json();
  return body.error ? { ok: false, out: JSON.stringify(body.error) } : { ok: true, result: body.result };
}
const git = (cwd, ...args) => execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
const same = (a, b) => path.resolve(a).toLowerCase() === path.resolve(b).toLowerCase();

// ---------------------------------------------------------------- scratch repos
const DEPLOY_YML = 'name: Deploy\non:\n  push:\n    branches: [main]\njobs:\n  deploy:\n    runs-on: ubuntu-latest\n    steps:\n      - run: vercel deploy --prod\n';
function commit(repo, file, body, message) {
  mkdirSync(path.dirname(path.join(repo, file)), { recursive: true });
  writeFileSync(path.join(repo, file), body);
  git(repo, 'add', '-A');
  git(repo, ...GIT_ID, 'commit', '-q', '-m', message);
}
function makeShop(dir) {
  mkdirSync(dir, { recursive: true });
  git(dir, 'init', '-q', '-b', 'main');
  commit(dir, 'README.md', '# shop\n', 'init');
  commit(dir, '.github/workflows/deploy.yml', DEPLOY_YML, 'deploy on push to main');
  git(dir, 'checkout', '-q', '-b', 'develop');
  commit(dir, 'src/cart.ts', 'export const cart = [];\n', 'cart');
  git(dir, 'checkout', '-q', '-b', 'release/2.3', 'main');
  commit(dir, 'CHANGELOG.md', '2.3\n', 'release notes');
  git(dir, 'checkout', '-q', '-b', 'feature/checkout', 'develop');
  commit(dir, 'src/checkout.ts', 'export const checkout = 1;\n', 'checkout');
  git(dir, 'checkout', '-q', 'main');
  const remote = `${dir}-origin.git`;
  git(SCRATCH, 'init', '-q', '--bare', remote);
  git(dir, 'remote', 'add', 'origin', remote);
  git(dir, 'push', '-q', 'origin', 'main', 'develop', 'release/2.3');
  git(dir, 'branch', '-q', '-D', 'release/2.3');
  git(dir, 'fetch', '-q', 'origin');
  git(dir, 'remote', 'set-head', 'origin', 'main');
}
function makeRepo(dir, withDeploy, extra = []) {
  mkdirSync(dir, { recursive: true });
  git(dir, 'init', '-q', '-b', 'main');
  commit(dir, 'README.md', `# ${path.basename(dir)}\n`, 'init');
  if (withDeploy) commit(dir, '.github/workflows/deploy.yml', DEPLOY_YML, 'deploy on push to main');
  for (const branch of extra) {
    git(dir, 'checkout', '-q', '-b', branch);
    commit(dir, `${branch}.txt`, branch, branch);
    git(dir, 'checkout', '-q', 'main');
  }
}

stopAll();
await sleep(500);
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, FAKEBIN, DATA, EMPTY]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
writeFileSync(path.join(SCRATCH, 'fake-agent.rs'), FAKE_AGENT);
execFileSync('rustc', ['-O', path.join(SCRATCH, 'fake-agent.rs'), '-o', path.join(FAKEBIN, 'claude.exe')], { stdio: 'inherit' });
copyFileSync(path.join(FAKEBIN, 'claude.exe'), path.join(FAKEBIN, 'omp.exe'));
makeShop(SHOP);
makeShop(SHOP2);
makeRepo(path.join(SUITE, 'api'), false, ['develop']);
makeRepo(path.join(SUITE, 'web'), true);

startDaemon();
await waitFor('daemon', async () => (await snap()).cursor !== undefined);

// ---------------------------------------------------------------- browser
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
await new Promise((r) => server.listen(Number(new URL(UI_ORIGIN).port), '127.0.0.1', r));
const base = `${UI_ORIGIN}/?daemon=${DAEMON}&${uiQuery(DATA)}`;
const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
const context = await browser.newContext({ reducedMotion: 'reduce', viewport: { width: 1280, height: 860 } });
const page = await context.newPage();
const errors = [];
const sentCmds = [];
page.on('pageerror', (error) => errors.push(error.message));
page.on('console', (message) => { if (message.type() === 'error' && !/Failed to load resource/.test(message.text())) errors.push(`console: ${message.text()}`); });
page.on('request', (request) => {
  if (request.method() !== 'POST' || !new URL(request.url()).pathname.endsWith('/cmd')) return;
  try { sentCmds.push(JSON.parse(request.postData() ?? '{}').params ?? {}); } catch { /* not JSON */ }
});
const shot = (name, selector) => (selector ? page.locator(selector).first() : page).screenshot({ path: path.join(outDir, `${name}.png`) });
const optionNames = (scope) => page.locator(`${scope} [role="option"]`).evaluateAll((rows) => rows.map((row) => row.querySelector('code')?.textContent ?? row.querySelector('.bp-name')?.textContent));
const activeName = (scope) => page.locator(`${scope} .bp-filter`).evaluate((input) => {
  const row = document.getElementById(input.getAttribute('aria-activedescendant') ?? '');
  return row ? (row.querySelector('code')?.textContent ?? row.querySelector('.bp-name')?.textContent) : null;
});
const runsAt = async (dir) => (await snap()).runs.filter((run) => same(run.root, dir));
const workspaceBases = async (dir) => {
  const key = `root:${path.resolve(dir).replaceAll('\\', '/').replace(/\/+$/, '').toLowerCase()}`;
  return (await snap()).workspace_settings?.find((settings) => settings.workspace_id === key)?.base_branches ?? [];
};
/** Select a plan in the sidebar, opening its workspace group first. */
async function selectPlan(run) {
  const row = page.locator(`.side [data-plan="${run.id}"] .plan-item`);
  if (!(await row.count())) await page.locator('.side button.ws').filter({ has: page.locator(`.t:text-is("${path.basename(run.root)}")`) }).first().click();
  await row.first().click();
}
async function openCreate(folder) {
  await page.getByRole('button', { name: 'New workspace' }).last().click();
  await page.waitForSelector('.wsform');
  await page.locator('.wsform-f input').first().fill(folder);
}

try {
  await page.goto(base);
  await page.waitForSelector('.side');

  // ------------------------------------------------------------ 1. single repo: preselect, order, keyboard, deploy warning
  await openCreate(SHOP);
  const trigger = page.locator('.wsform-base .bp-trigger').first();
  await trigger.waitFor({ timeout: 10_000 });
  const preselected = (await trigger.textContent())?.trim();
  const labels = await page.locator('.wsform-base > span:first-child').allTextContents();
  await shot('01-create-workspace-single-repo', '.wsform');
  record('create-single-preselect', labels.length === 1 && labels[0] === 'Default base branch' && preselected?.startsWith('develop') && preselected.includes('recommended'),
    `fields ${JSON.stringify(labels)}; preselected "${preselected}"`);

  await trigger.focus();
  await page.keyboard.press('ArrowDown');
  await page.waitForSelector('.wsform .bp-pop');
  const order = await optionNames('.wsform');
  const checkedOut = await page.locator('.wsform [role="option"]:has(code:text-is("main"))').textContent();
  const focusOnFilter = await page.evaluate(() => document.activeElement?.classList.contains('bp-filter'));
  await shot('02-picker-open-order', '.wsform');
  record('picker-order', JSON.stringify(order) === JSON.stringify(['develop', 'feature/checkout', 'main', 'release/2.3']) && /checked out/.test(checkedOut) && focusOnFilter,
    `options ${JSON.stringify(order)}; main row "${checkedOut}"; filter focused ${focusOnFilter}`);

  await page.keyboard.press('ArrowDown');
  const unchecked = await activeName('.wsform');
  const uncheckedDetail = await page.locator('.wsform .bp-detail').textContent();
  const uncheckedTag = await page.locator('.wsform [role="option"]:has(code:text-is("feature/checkout")) .bp-deploys').count();
  await shot('03-unchecked-branch-hint', '.wsform');
  record('unchecked-hint', unchecked === 'feature/checkout' && uncheckedDetail === 'Deploy workflows were not checked for this branch.' && uncheckedTag === 0,
    `highlighted ${unchecked}; detail "${uncheckedDetail}"; deploy tags ${uncheckedTag}`);

  await page.keyboard.press('ArrowDown');
  const highlighted = await activeName('.wsform');
  const detail = await page.locator('.wsform .bp-detail').textContent();
  const ring = await page.locator('.wsform .bp-opt[data-active]').evaluate((row) => getComputedStyle(row).outlineStyle + ' ' + getComputedStyle(row).outlineColor);
  await shot('04-deploy-warning-evidence', '.wsform');
  record('deploy-warning', highlighted === 'main' && /^Deploys on push: runs \.github\/workflows\/deploy\.yml \(deploy\)\.github\/workflows\/deploy\.yml:\d+: /.test(detail) && ring.startsWith('solid'),
    `highlighted ${highlighted}; detail "${detail}"; focus ring ${ring}`);

  await page.keyboard.type('rel');
  const filtered = await optionNames('.wsform');
  await shot('05-filter-origin-only', '.wsform');
  await page.keyboard.press('Escape');
  const stillOpen = await page.locator('.wsform').count();
  const closedList = await page.locator('.wsform .bp-pop').count();
  record('picker-filter-escape', JSON.stringify(filtered) === JSON.stringify(['release/2.3']) && stillOpen === 1 && closedList === 0 && (await trigger.textContent())?.startsWith('develop'),
    `filter "rel" -> ${JSON.stringify(filtered)}; after Escape dialog open ${stillOpen === 1}, list closed ${closedList === 0}, value kept`);

  await page.getByRole('button', { name: 'Create', exact: true }).click();
  await waitFor('shop workspace', async () => (await runsAt(SHOP)).length === 1, 15_000);
  const createCmd = sentCmds.find((cmd) => cmd.kind === 'run-create' && same(cmd.root, SHOP));
  const shopBases = await workspaceBases(SHOP);
  record('create-single-sends-base', JSON.stringify(createCmd?.base_branches) === JSON.stringify([{ repo: '', base_branch: 'develop' }]) && shopBases[0]?.base_branch === 'develop',
    `run-create base_branches ${JSON.stringify(createCmd?.base_branches)}; daemon workspace base ${JSON.stringify(shopBases)}`);

  // ------------------------------------------------------------ 2. multi repo: one field per repo; web's only branch deploys, so it starts unselected until main is picked
  await openCreate(SUITE);
  await page.locator('.wsform-base').nth(1).waitFor({ timeout: 10_000 });
  const multiLabels = await page.locator('.wsform-base > span:first-child').allTextContents();
  const web = page.locator('.wsform-base[data-repo="web"]');
  const webInitial = (await web.locator('.bp-trigger').textContent())?.trim();
  const webInitialFacts = await web.locator('.bp-selected-facts').count();
  await shot('06a-create-workspace-web-unselected', '.wsform');
  record('create-multi-deploying-unselected', /^Choose later/.test(webInitial ?? '') && webInitialFacts === 0,
    `web starts as "${webInitial}"; selected facts shown ${webInitialFacts}`);
  await web.locator('.bp-trigger').click();
  await web.locator('[role="option"]:has(code:text-is("main"))').click();
  const webWarning = await web.locator('.bp-selected-facts').textContent();
  await page.locator('.wsform-base[data-repo="api"] .bp-trigger').click();
  await page.locator('.wsform-base[data-repo="api"] [role="option"]:has(code:text-is("develop"))').click();
  await shot('06-create-workspace-multi-repo', '.wsform');
  record('create-multi-fields', JSON.stringify(multiLabels) === JSON.stringify(['Default base branch · api', 'Default base branch · web']) && /Deploys on push/.test(webWarning),
    `fields ${JSON.stringify(multiLabels)}; web main shows "${webWarning}"`);
  await page.getByRole('button', { name: 'Create', exact: true }).click();
  await waitFor('suite workspace', async () => (await runsAt(SUITE)).length === 1, 15_000);
  const multiCmd = sentCmds.find((cmd) => cmd.kind === 'run-create' && same(cmd.root, SUITE));
  const suiteBases = await workspaceBases(SUITE);
  record('create-multi-sends-bases', JSON.stringify(multiCmd?.base_branches) === JSON.stringify([{ repo: 'api', base_branch: 'develop' }, { repo: 'web', base_branch: 'main' }]) && suiteBases.length === 2,
    `run-create base_branches ${JSON.stringify(multiCmd?.base_branches)}; daemon ${JSON.stringify(suiteBases)}`);

  // ------------------------------------------------------------ 3. no repo, and a folder whose branches cannot be loaded
  await openCreate(EMPTY);
  await page.waitForFunction(() => /No Git repository/.test(document.querySelector('.wsform-bases')?.textContent ?? ''), null, { timeout: 10_000, polling: 250 }).catch(() => null);
  const emptyHint = await page.locator('.wsform-bases').textContent();
  await shot('07-create-workspace-no-repo', '.wsform');
  record('no-repo-hint', /No Git repository was found in this folder/.test(emptyHint), emptyHint.trim());
  await page.locator('.wsform-f input').first().fill(MISSING);
  await page.waitForFunction(() => /could not be loaded/.test(document.querySelector('.wsform-bases')?.textContent ?? ''), null, { timeout: 10_000, polling: 250 });
  const failHint = await page.locator('.wsform-bases').textContent();
  await shot('08-create-workspace-branches-unavailable', '.wsform');
  mkdirSync(MISSING, { recursive: true });
  const before = sentCmds.length;
  await page.getByRole('button', { name: 'Create', exact: true }).click();
  await waitFor('missing workspace', async () => (await runsAt(MISSING)).length === 1, 15_000).catch(() => null);
  const failCmd = sentCmds.slice(before).find((cmd) => cmd.kind === 'run-create');
  record('create-when-branches-fail', /Branches could not be loaded: .*root is not a directory/.test(failHint) && failCmd && !('base_branches' in failCmd) && (await runsAt(MISSING)).length === 1,
    `hint "${failHint.trim()}"; run-create ${JSON.stringify(failCmd)}; created ${(await runsAt(MISSING)).length === 1}`);
  if (await page.locator('.wsform').count()) await page.keyboard.press('Escape');

  // ------------------------------------------------------------ 4. workspace default in Settings
  const shopRun = (await runsAt(SHOP))[0];
  await selectPlan(shopRun);
  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  // The base branch field (the workspace section also has its name and Claude trust fields).
  const field = page.locator('.settings-field[data-repo]').first();
  await field.locator('.bp-trigger').waitFor({ timeout: 10_000 });
  const shownBase = (await field.locator('.bp-trigger').textContent())?.trim();
  await shot('09-workspace-settings-default-base', '.settings-dialog');
  await field.locator('.bp-trigger').click();
  await field.locator('[role="option"]:has(code:text-is("feature/checkout"))').click();
  await waitFor('workspace base changed', async () => (await workspaceBases(SHOP))[0]?.base_branch === 'feature/checkout', 10_000);
  await page.waitForFunction(() => document.querySelector('.settings-field[data-repo] .ps-saved')?.textContent === 'Saved', null, { timeout: 5_000, polling: 100 }).catch(() => null);
  await shot('10-workspace-default-changed', '.settings-dialog');
  const setCmd = sentCmds.find((cmd) => cmd.kind === 'workspace-set-base-branch');
  record('workspace-default-change', shownBase?.startsWith('develop') && setCmd?.base_branch === 'feature/checkout' && setCmd?.repo === '',
    `shown "${shownBase}"; sent ${JSON.stringify(setCmd)}; daemon now ${JSON.stringify(await workspaceBases(SHOP))}`);
  await page.getByRole('button', { name: 'Done' }).click();

  // ------------------------------------------------------------ 5. plan settings: Workspace default (<branch>)
  await page.getByRole('tab', { name: 'Plan', exact: true }).first().click();
  await page.getByRole('button', { name: 'Plan settings', exact: true }).first().click();
  const planField = page.locator('.ps-field', { has: page.locator('.ps-name', { hasText: /^Base branch$/ }) });
  await planField.locator('.bp-trigger').waitFor({ timeout: 10_000 });
  await page.waitForFunction(() => /Workspace default \(feature\/checkout\)/.test(document.querySelector('.plan-settings .bp-trigger')?.textContent ?? ''), null, { timeout: 10_000, polling: 250 });
  const planTrigger = (await planField.locator('.bp-trigger').textContent())?.trim();
  await shot('11-plan-settings-workspace-default', '.plan-settings');
  await planField.locator('.bp-trigger').click();
  await page.waitForFunction(() => document.querySelectorAll('.plan-settings [role="option"]').length >= 5, null, { timeout: 10_000, polling: 250 }).catch(() => null);
  const planOptions = await optionNames('.plan-settings');
  await shot('12-plan-settings-picker', '.plan-settings');
  record('plan-default-option', planTrigger?.startsWith('Workspace default (feature/checkout)') && JSON.stringify(planOptions) === JSON.stringify(['Workspace default (feature/checkout)', 'develop', 'feature/checkout', 'main', 'release/2.3']),
    `trigger "${planTrigger}"; options ${JSON.stringify(planOptions)}`);
  await page.keyboard.press('Escape');

  // ------------------------------------------------------------ 6. base-branch attention item uses the same picker
  const created = await rpc({ kind: 'run-create', name: 'Waits for a base', root: SHOP2 });
  if (!created.ok) throw new Error(`run-create shop2: ${created.out}`);
  const waitRun = await waitFor('shop2 run', async () => (await runsAt(SHOP2))[0]);
  await rpc({ kind: 'run-set-settings', run_id: waitRun.id, settings: { granularity: 'balanced', worker_assignment: 'fresh', start_policy: 'auto', worktree_policy: 'isolated', keep_completed_workers: false, agent_cli: 'claude' } });
  const added = await rpc({ kind: 'plan-add-stage', run_id: waitRun.id, stage_kind: 'implementor', title: 'Add coupons', spec: 'Add coupons', after: null, as_proposed: false, parallel_group: null, repos: [] });
  if (!added.ok) throw new Error(`plan-add-stage: ${added.out}`);
  const item = await waitFor('base-branch item', async () => (await snap()).attention.find((a) => a.kind === 'base-branch' && a.run_id === waitRun.id), 20_000);
  await selectPlan(waitRun);
  await page.getByRole('button', { name: 'Choose base' }).first().click();
  const attn = '.attn-detail';
  await page.locator(`${attn} .bp`).waitFor({ timeout: 10_000 });
  await page.waitForFunction(() => document.querySelectorAll('.attn-detail [role="option"]').length >= 4, null, { timeout: 10_000, polling: 250 });
  const attnOrder = await optionNames(attn);
  await page.locator(`${attn} [role="option"]:has(code:text-is("main"))`).click();
  const attnWarning = await page.locator(`${attn} .bp-detail`).textContent();
  await shot('13-attention-picker-deploy-warning', attn);
  await page.locator(`${attn} [role="option"]:has(code:text-is("develop"))`).click();
  await shot('14-attention-picker-develop', attn);
  await page.getByRole('button', { name: 'Use develop' }).click();
  await waitFor('base item cleared', async () => !(await snap()).attention.some((a) => a.id === item.id), 15_000);
  const planBase = (await snap()).runs.find((run) => run.id === waitRun.id)?.base_branches;
  record('attention-picker', JSON.stringify(attnOrder) === JSON.stringify(['develop', 'feature/checkout', 'main', 'release/2.3']) && /Deploys on push/.test(attnWarning) && planBase?.[0]?.base_branch === 'develop',
    `options ${JSON.stringify(attnOrder)}; main shows "${attnWarning}"; plan base ${JSON.stringify(planBase)}; item cleared`);

  record('no-page-errors', errors.length === 0, errors.length ? errors.slice(0, 5).join(' | ') : 'none');
} catch (error) {
  record('run', false, error instanceof Error ? error.stack ?? error.message : String(error));
  await shot('failure').catch(() => {});
} finally {
  await browser.close();
  server.close();
  stopAll();
  writeFileSync(path.join(outDir, 'e2e-results.json'), `${JSON.stringify({ port: PORT, results }, null, 2)}\n`);
  // The plan that got its base dispatched: remove its plan and worker worktrees (outside SCRATCH).
  await sleep(1000);
  for (const repo of [SHOP, SHOP2]) {
    const trees = git(repo, 'worktree', 'list', '--porcelain').split('\n').filter((line) => line.startsWith('worktree ')).map((line) => line.slice(9)).filter((tree) => !same(tree, repo));
    for (const tree of trees) {
      try { git(repo, 'worktree', 'remove', '--force', tree); } catch (error) { console.log(`could not remove ${tree}: ${error.message}`); }
    }
  }
  if (!process.env.SAMBL_E2E_KEEP) rmSync(SCRATCH, { recursive: true, force: true });
}
const failed = results.filter((r) => !r.pass);
console.log(`${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
