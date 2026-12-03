// Cold start from the cache, without a daemon: the web build opens with a paired home and its cached
// state in storage (as the sync engine writes them) while the home's address answers nothing. The
// first frame shows the cached briefs; after the 2 s quiet the reconnecting line says how old they are.
//
//   pnpm --dir apps/mobile web:export        (writes apps/mobile/dist-web)
//   node apps/mobile/scripts/shoot-cold-start.mjs
//
// Shots go to MOBILE_SHOTS_OUT, else VERIFY_OUT, else docs/mobile/shots. No daemon, no account; the
// home address is a free loopback port nobody listens on. Fixture names are placeholders.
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
const liveAt = Date.now() - 42 * 60_000;
const at = String(liveAt);

const brief = (id, title, urgency, from) => ({ id, title, urgency, from, to: 'user', status: 'open', answer_spec: 'choice', created_at: at, updated_at: at, run_id: 'run-101' });
const slot = (data) => ({ data, cursor: 120, etag: '"cached"', at: liveAt });
const cache = {
  v: 1,
  data: {
    cursor: 120,
    liveAt,
    messages: {},
    reads: {
      inbox: slot({
        cursor: 120,
        attention: [],
        briefs: [
          brief('brief-1', 'Keep the v1 retry cap?', 'blocking', 'implementor'),
          brief('brief-2', 'Land Billing export?', 'blocking', 'orchestrator'),
          brief('brief-3', 'Which date format for the CSV?', 'soon', 'implementor'),
          brief('brief-4', 'Rename the export button?', 'soon', 'designer'),
        ],
      }),
      conversations: slot({ cursor: 120, conversations: [{ run_id: 'run-101', kind: 'plan', title: 'Billing export', workspace_id: 'acme-web', recipient: 'orchestrator', needs_you: 2, last: { side: 'agent', message: { id: 'msg-1', run_id: 'run-101', from: 'orchestrator', to: 'user', body: 'Stage 2 is in review.', subject: '', message_type: 'agent_reply', created_at: at } } }] }),
      plans: slot({ cursor: 120, plans: [] }),
      agents: slot({ cursor: 120, agents: [] }),
    },
  },
};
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
  const context = await browser.newContext({ viewport: { width: 393, height: 852 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, colorScheme: 'dark' });
  await context.addInitScript(([h, c, home]) => {
    if (sessionStorage.getItem('seeded')) return;
    sessionStorage.setItem('seeded', '1');
    localStorage.setItem('sambl.homes.v1', h);
    localStorage.setItem(`sambl.cache.${home}`, c);
    sessionStorage.setItem(`home.${home}.token`, 'sd_placeholder-token');
  }, [JSON.stringify(homes), JSON.stringify(cache), HOME]);
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const byTest = (id) => page.getByTestId(id).filter({ visible: true }).first();
  const shown = (id, timeout) => byTest(id).waitFor({ state: 'visible', timeout }).then(() => true, () => false);

  const start = Date.now();
  await page.goto(`${STATIC}/`);
  const rows = await Promise.all(['brief-1', 'brief-2', 'brief-3', 'brief-4'].map((id) => shown(`brief-row-${id}`, 15_000)));
  const firstMs = Date.now() - start;
  const quiet = !(await byTest('banner-reconnecting').isVisible().catch(() => false));
  await page.screenshot({ path: path.join(outDir, 'cold-start-seeded-first-frame.png') });
  const line = await shown('banner-reconnecting', 10_000);
  const text = line ? ((await byTest('banner-reconnecting').textContent()) ?? '') : '';
  await page.screenshot({ path: path.join(outDir, 'cold-start-seeded.png') });
  record('cold-start-rows', rows.every(Boolean), `cached briefs shown ${rows.join('/')} ${firstMs} ms after navigation (bundle load included)`);
  record('quiet-then-honest', quiet && line && /Reconnecting to Windows PC/.test(text) && /Showing what Sambl had at/.test(text), `no line at first ${quiet}; then "${text}"`);
  record('no-page-errors', errors.length === 0, errors.slice(0, 3).join(' | ') || 'none');
} finally {
  await browser.close();
  server.close();
}
const failed = results.filter((r) => !r.pass).length;
console.log(`${results.length - failed}/${results.length} passed; shots in ${outDir}`);
process.exit(failed ? 1 : 0);
