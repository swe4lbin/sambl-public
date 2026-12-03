// The Tauri desktop app (WebView2) checked over the DevTools protocol: Overview/Plan/Terminals
// tabs and their keyboard shortcuts, the Overview morph's frame timing, reduced motion and an html brief answered in
// its sandboxed frame, in the real shell window. Demo mode: after the first load the daemon only
// serves the html brief's frame page (/brief-frame), so run a daemon built with it.
//
// The shell always talks to the live daemon on :4499 and is single-instance, so this script never
// starts it on its own unless asked:
//   1. Close the sambl desktop app.
//   2. Build it: `pnpm --filter sambl-ui build` then `cargo build -p sambl-shell`.
//   3. Either start it yourself with DevTools on:
//        set WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9333
//        target\debug\sambl-shell.exe
//      or let the script start it: SAMBL_E2E_LAUNCH_SHELL=1 (it then closes it at the end).
//   4. node scripts/verify-tauri-webview2.mjs   (SAMBL_E2E_CDP_PORT, default 9333)
// The first load connects to :4499 as any launch does; the script then reloads the window with
// ?demo=1, runs the checks there, and puts the window back on its original URL.
// Output: docs/verification/tauri-webview2/ (VERIFY_OUT=<dir>): screenshots, timing.json, results.json.
import { chromium } from 'playwright-core';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { existsSync, mkdirSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/tauri-webview2');
const CDP_PORT = Number(process.env.SAMBL_E2E_CDP_PORT ?? 9333);
const SHELL = path.resolve(process.env.SAMBL_E2E_SHELL ?? path.resolve(root, '../../target/debug/sambl-shell.exe'));
mkdirSync(outDir, { recursive: true });

const results = [];
const record = (id, pass, detail) => {
  results.push({ id, pass: !!pass, detail });
  console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const shellPids = () => {
  try {
    return execFileSync('tasklist', ['/FI', 'IMAGENAME eq sambl-shell.exe', '/FO', 'CSV', '/NH'], { encoding: 'utf8' })
      .split('\n').map((line) => line.split('","')[1]).filter(Boolean).map(Number);
  } catch { return []; }
};

let launched = null;
if (process.env.SAMBL_E2E_LAUNCH_SHELL === '1') {
  if (shellPids().length) throw new Error('the sambl desktop app is running: close it first (it is single-instance, a second launch only focuses it)');
  if (!existsSync(SHELL)) throw new Error(`no shell build at ${SHELL}: cargo build -p sambl-shell`);
  launched = spawn(SHELL, [], { env: { ...process.env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${CDP_PORT}` }, detached: true, stdio: 'ignore' });
  launched.unref();
}

const browser = await (async () => {
  const end = Date.now() + 30_000;
  for (;;) {
    try { return await chromium.connectOverCDP(`http://127.0.0.1:${CDP_PORT}`); } catch (error) {
      if (Date.now() > end) throw new Error(`no WebView2 DevTools on :${CDP_PORT} (${error.message}); start the shell with WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=${CDP_PORT}`);
      await sleep(500);
    }
  }
})();
const page = browser.contexts().flatMap((c) => c.pages()).find((p) => /tauri\.localhost|^tauri:/.test(p.url())) ?? browser.contexts()[0]?.pages()[0];
if (!page) throw new Error('no shell window page over CDP');
const original = page.url();
const errors = [];
page.on('pageerror', (e) => errors.push(e.message));
const shot = (name) => page.screenshot({ path: path.join(outDir, `${name}.png`) }).catch(() => null);

try {
  const ua = await page.evaluate(() => navigator.userAgent);
  record('webview2', /Edg\//.test(ua), `user agent ${ua}`);
  const demo = new URL(original);
  demo.search = '?demo=1';
  await page.goto(demo.href);
  await page.locator('.hc-ov').first().waitFor({ state: 'attached', timeout: 20_000 });
  await sleep(800);
  const vp = await page.evaluate(() => ({ w: innerWidth, h: innerHeight, dpr: devicePixelRatio }));
  await shot('01-start');

  const isOpen = () => page.evaluate(() => document.querySelector('.hc-home')?.hasAttribute('data-open') ?? false);
  const settled = () => page.waitForFunction(() => !document.getAnimations().some((a) => a.playState === 'running'), null, { timeout: 5000, polling: 50 }).catch(() => null);
  const tabs = () => page.evaluate(() => [...document.querySelectorAll('[role=tab]')].filter((t) => t.offsetParent).map((t) => `${t.textContent.trim()}${t.getAttribute('aria-selected') === 'true' ? '*' : ''}`));

  // Overview tabs: Plans|Terminals; Ctrl+1/2 within the scope.
  if (!(await isOpen())) { await page.keyboard.press('Control+Shift+D'); await settled(); }
  const overviewTabs = await tabs();
  await page.keyboard.press('Control+2'); await settled(); await sleep(200);
  const overviewTerms = await tabs();
  await shot('02-overview-terminals');
  await page.keyboard.press('Control+1'); await settled(); await sleep(200);
  record('overview-tabs', overviewTabs.some((t) => /^Plans/.test(t)) && overviewTerms.some((t) => /^Terminals\*/.test(t)), `Overview tabs ${overviewTabs.join(' | ')}; after Ctrl+2 ${overviewTerms.join(' | ')}`);

  // Close to the plan: Plan|Terminals.
  await page.keyboard.press('Escape'); await settled(); await sleep(200);
  const planTabs = await tabs();
  await page.keyboard.press('Control+2'); await settled(); await sleep(300);
  const planTerms = await tabs();
  await shot('03-plan-terminals');
  await page.keyboard.press('Control+1'); await settled(); await sleep(200);
  await shot('04-plan');
  record('plan-tabs', !(await isOpen()) && planTabs.some((t) => /^Plan\*/.test(t)) && planTerms.some((t) => /^Terminals\*/.test(t)), `Plan tabs ${planTabs.join(' | ')}; after Ctrl+2 ${planTerms.join(' | ')}`);

  // Morph frame timing in WebView2.
  const measure = () => page.evaluate(() => new Promise((resolve) => {
    const t0 = performance.now();
    [...document.querySelectorAll('.hc-ov')].find((b) => b.offsetParent)?.click();
    const gaps = [];
    let last = t0;
    const tick = (now) => {
      gaps.push(now - last);
      last = now;
      const running = document.getAnimations().some((a) => a.playState === 'running');
      if ((!running && now - t0 > 50) || now - t0 > 3000) {
        const sorted = [...gaps].sort((a, b) => a - b);
        resolve({ ms: Math.round(now - t0), frames: gaps.length, worst: Math.round(sorted.at(-1) ?? 0), p95: Math.round(sorted[Math.floor(sorted.length * 0.95)] ?? 0), over33: gaps.filter((g) => g > 33.4).length });
      } else requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  }));
  const runs = [];
  for (let i = 0; i < 3; i += 1) { runs.push({ open: await measure() }); await sleep(300); runs[i].close = await measure(); await sleep(300); }
  writeFileSync(path.join(outDir, 'timing.json'), JSON.stringify({ viewport: vp, runs }, null, 2));
  const all = runs.flatMap((r) => [r.open, r.close]);
  const worst = Math.max(...all.map((r) => r.worst));
  const dropped = all.reduce((n, r) => n + r.over33, 0);
  record('morph-timing', all.every((r) => r.ms > 0 && r.ms <= 800) && worst <= 50, `open ${runs.map((r) => r.open.ms).join('/')} ms, close ${runs.map((r) => r.close.ms).join('/')} ms; worst frame gap ${worst} ms; frames over 33 ms: ${dropped} (viewport ${vp.w}x${vp.h} @${vp.dpr}x)`);

  // Reduced motion through CDP emulation.
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-motion', value: 'reduce' }] });
  const before = await isOpen();
  const animations = await page.evaluate(() => { [...document.querySelectorAll('.hc-ov')].find((b) => b.offsetParent)?.click(); return document.getAnimations().length; });
  await sleep(50);
  record('reduced-motion', animations === 0 && (await isOpen()) !== before, `animations after the toggle: ${animations}; switched at once: ${(await isOpen()) !== before}`);
  await cdp.send('Emulation.setEmulatedMedia', { features: [] });

  // An html brief answers in the app: the app's CSP blocks inline scripts in a srcdoc frame, so the
  // block runs in the daemon's sandboxed /brief-frame (needs a daemon with it on :4499).
  await page.evaluate(() => { if (!document.querySelector('.brief-inbox')) [...document.querySelectorAll('button[aria-label="Briefs"]')].find((b) => b.offsetParent)?.click(); });
  const htmlCard = '.brief-card[data-brief="brief-demo-layout"]';
  await page.locator(htmlCard).waitFor({ timeout: 10_000 });
  await page.locator(htmlCard).scrollIntoViewIfNeeded();
  const frameSrc = await page.locator(`${htmlCard} iframe`).getAttribute('src');
  const frameSandbox = await page.locator(`${htmlCard} iframe`).getAttribute('sandbox');
  await page.frameLocator(`${htmlCard} iframe`).locator('button', { hasText: 'Stacked' }).click({ timeout: 10_000 }).catch(() => null);
  await page.waitForFunction((sel) => document.querySelector(sel)?.getAttribute('data-status') === 'answered', htmlCard, { timeout: 5000 }).catch(() => null);
  const htmlStatus = await page.locator(htmlCard).getAttribute('data-status').catch(() => null);
  const htmlNotes = await page.locator(`${htmlCard} .brief-html .brief-note`).allTextContents().catch(() => []);
  await shot('05-html-brief');
  record('html-brief', htmlStatus === 'answered' && /\/brief-frame$/.test(frameSrc ?? '') && frameSandbox === 'allow-scripts',
    `frame ${frameSrc} (sandbox ${frameSandbox}); status after a click inside it: ${htmlStatus}; notes: ${htmlNotes.join(' | ') || 'none'}`);
} catch (error) {
  record('run', false, error.stack ?? String(error));
} finally {
  record('no-page-errors', errors.length === 0, errors.slice(0, 5).join(' | ') || 'none');
  await page.goto(original).catch(() => null);
  await browser.close().catch(() => null);
  // Never /T: a daemon the shell started on :4499 is its child and must outlive the window.
  if (launched) for (const pid of shellPids()) { try { execFileSync('taskkill', ['/PID', String(pid), '/F'], { stdio: 'ignore' }); } catch { /* gone */ } }
  writeFileSync(path.join(outDir, 'results.json'), JSON.stringify(results, null, 2));
}
const failed = results.filter((r) => !r.pass);
console.log(`${results.length - failed.length}/${results.length} passed; output in ${outDir}`);
process.exit(failed.length ? 1 : 0);
