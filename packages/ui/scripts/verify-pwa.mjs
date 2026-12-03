// PWA check of the built bundle at a 390px phone viewport (demo data, no daemon).
// Serves dist/ on 127.0.0.1 (a secure context, like the HTTPS tailscale address); run after `pnpm build`:
//   node scripts/verify-pwa.mjs
// Checks:
//   - Chrome's installability check (CDP Page.getInstallabilityErrors, what Lighthouse's
//     installable audit reads) finds no errors, and the manifest parses without errors;
//   - the manifest's icons load as PNGs of their declared sizes, one of them maskable;
//   - the service worker activates and controls the page; its cache holds the app shell and
//     never an API path (/snapshot, /stream, /cmd, /pair, /shutdown, /remote/*), and a page load
//     with the loopback daemon's ?token= leaves no token in it (the phone's remote listener uses
//     device credentials, no URL token; no daemon runs here, so neither auth is exercised live);
//   - offline, a reload still opens the app (the cached shell);
//   - the phone layout shows: the tab bar with Briefs selected, and each tab opens;
//   - no console or page errors.
// Output: results.json in VERIFY_OUT (default docs/verification/pwa).
import { chromium } from 'playwright-core';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/pwa');
mkdirSync(outDir, { recursive: true });
if (!existsSync(path.join(root, 'dist', 'index.html'))) throw new Error('build first: pnpm --filter sambl-ui build');

const MIME = {
  '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml',
  '.png': 'image/png', '.webmanifest': 'application/manifest+json', '.json': 'application/json',
};
const server = createServer(async (req, res) => {
  const p = decodeURIComponent(new URL(req.url, 'http://x').pathname);
  if (/^\/(snapshot|stream|cmd|pair|shutdown|remote)(\/|$)/.test(p)) { res.writeHead(404); res.end(); return; }
  try {
    const file = p === '/' || !path.extname(p) ? 'index.html' : p.slice(1);
    const data = await readFile(path.join(root, 'dist', file));
    res.writeHead(200, { 'content-type': MIME[path.extname(file)] ?? 'application/octet-stream', 'cache-control': 'no-cache' });
    res.end(data);
  } catch { res.writeHead(404); res.end(); }
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const origin = `http://127.0.0.1:${server.address().port}`;

const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const results = [];
const record = (id, pass, detail) => {
  results.push({ id, pass: !!pass, detail });
  console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
};

// A persistent profile: Chrome reports an incognito context (browser.newContext) as not installable.
const profile = markE2eScratch(mkdtempSync(path.join(tmpdir(), 'sambl-verify-pwa-')));
const context = await chromium.launchPersistentContext(profile, {
  ...(existsSync(CHROME) ? { executablePath: CHROME } : {}),
  viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, deviceScaleFactor: 3, reducedMotion: 'reduce',
});
const page = context.pages()[0] ?? await context.newPage();
const errors = [];
page.on('console', (msg) => { if (msg.type() === 'error') errors.push(msg.text()); });
page.on('pageerror', (error) => errors.push(String(error)));
// Which request a "Failed to load resource" console error was about.
const failedRequests = [];
page.on('requestfailed', (request) => failedRequests.push(`${request.url()} (${request.failure()?.errorText ?? '?'})`));

try {
  await page.goto(`${origin}/?demo=1`, { waitUntil: 'load' });
  await page.waitForSelector('.ph-tabs', { timeout: 10_000 });

  // Installability, as Chrome (and Lighthouse's installable audit) sees it.
  const cdp = await context.newCDPSession(page);
  const sw = await page.evaluate(async () => {
    const reg = await Promise.race([navigator.serviceWorker.ready, new Promise((r) => setTimeout(() => r(null), 10_000))]);
    return { active: !!reg?.active, scope: reg?.scope ?? null };
  });
  record('service-worker', sw.active, JSON.stringify(sw));
  if (!(await page.evaluate(() => !!navigator.serviceWorker.controller))) {
    await page.reload({ waitUntil: 'load' });
    await page.waitForSelector('.ph-tabs');
  }
  record('sw-controls-page', await page.evaluate(() => !!navigator.serviceWorker.controller), 'navigator.serviceWorker.controller after a reload');
  const manifest = await cdp.send('Page.getAppManifest');
  record('manifest-parses', manifest.url && !manifest.errors?.length, `${manifest.url} errors=${JSON.stringify(manifest.errors ?? [])}`);
  const installability = await cdp.send('Page.getInstallabilityErrors');
  record('installable', !installability.installabilityErrors.length, JSON.stringify(installability.installabilityErrors));

  // Icons: PNGs of their declared sizes, one maskable.
  const parsed = JSON.parse(manifest.data ?? '{}');
  const icons = parsed.icons ?? [];
  for (const icon of icons) {
    const res = await fetch(new URL(icon.src, origin));
    const bytes = Buffer.from(await res.arrayBuffer());
    const png = bytes.subarray(1, 4).toString('ascii') === 'PNG';
    const size = png ? `${bytes.readUInt32BE(16)}x${bytes.readUInt32BE(20)}` : '?';
    record(`icon ${icon.src}`, res.ok && png && size === icon.sizes, `${res.status} ${size} (declared ${icon.sizes}, ${icon.purpose})`);
  }
  record('icon-maskable', icons.some((icon) => icon.purpose?.includes('maskable')), 'a maskable icon is declared');

  // A browser tab on the loopback daemon carries its API token in the page URL (?token=, from
  // `sambl daemon ui-url`); a paired phone on the remote listener uses its device credentials, never
  // a URL token. A page load with a token goes through the worker, which must not keep the token.
  const TOKEN = 'verify-pwa-not-a-real-token';
  await page.goto(`${origin}/?demo=1&token=${TOKEN}`, { waitUntil: 'load' });
  await page.waitForSelector('.ph-tabs', { timeout: 10_000 });

  // The cache: the shell, never an API path, never a daemon token.
  const cachedUrls = await page.evaluate(async () => {
    const urls = [];
    for (const key of await caches.keys()) for (const req of await (await caches.open(key)).keys()) urls.push(req.url);
    return urls;
  });
  const cached = cachedUrls.map((url) => new URL(url).pathname);
  record('cache-shell', cached.includes('/') && cached.some((p) => p.startsWith('/assets/')), cached.join(', '));
  record('cache-no-api', !cached.some((p) => /^\/(snapshot|stream|cmd|pair|shutdown|remote)(\/|$)/.test(p)), 'no API path cached');
  record('cache-no-token', !cachedUrls.some((url) => /[?&]token=/.test(url) || url.includes(TOKEN)), 'no cached request URL carries a ?token= after a page load with one');

  // Phone layout and its tabs.
  record('briefs-default', await page.getAttribute('.ph-tabs [data-tab="briefs"]', 'aria-selected') === 'true', 'Briefs is the selected tab');
  for (const tab of ['plans', 'agents', 'chat', 'briefs']) {
    await page.tap(`.ph-tabs [data-tab="${tab}"]`);
    record(`tab ${tab}`, await page.getAttribute(`.ph-tabs [data-tab="${tab}"]`, 'aria-selected') === 'true', 'opens');
  }
  await page.screenshot({ path: path.join(outDir, 'phone-briefs.png') });

  // Offline: the cached shell still opens.
  await context.setOffline(true);
  await page.reload({ waitUntil: 'load' }).catch(() => {});
  const offline = await page.waitForSelector('.ph-tabs', { timeout: 10_000 }).then(() => true, () => false);
  record('offline-shell', offline, 'the app opens with the network off');
  await context.setOffline(false);

  record('no-errors', !errors.length, `${errors.slice(0, 5).join(' | ') || 'none'}${failedRequests.length ? `; failed requests: ${failedRequests.join(', ')}` : ''}`);
} finally {
  writeFileSync(path.join(outDir, 'results.json'), JSON.stringify(results, null, 2));
  await context.close();
  server.close();
  rmSync(profile, { recursive: true, force: true });
}
const failed = results.filter((r) => !r.pass);
console.log(failed.length ? `${failed.length} check(s) failed` : 'all checks passed');
process.exit(failed.length ? 1 : 0);
