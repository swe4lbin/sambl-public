// The Overview (v4) against the approved mockups: side-by-side screenshots, mid-transition frames,
// animation properties and timing, reduced motion. Demo mode, no daemon. Run after
// `pnpm --filter sambl-ui build`:
//   node scripts/verify-home-cards.mjs
// The mockups are docs/mockups/v4/01-overview.html (the Overview), 02-plan.html (the Plan view) and
// 06-phone-briefs.html (the phone); they are static stills, so only the app is driven: the UI opens
// on the Overview (.hc-home[data-open]), the Overview button (.hc-ov) toggles it, and mid-transition
// frames are taken by pausing every Web Animation at the same time (document.getAnimations(),
// currentTime = t), so frames are deterministic.
// "Morph" below means the Overview layer's own animations (targets inside .hc-home): the design
// fades the layer in quickly (hc-open: opacity only) and closes it at once (overview.css). Endless
// animations (status pulses) and transitions elsewhere in the page (the sidebar's current row
// changing colour as the view flips) are not the morph and are left out of every count, wait and
// timing below; they are reported in the details.
// Checks:
//   - 1440/1024/800: Overview and Plan screenshots of app and mockup, composed side by side; the
//     Overview shows on load, closes to the Plan view with Esc, and the sidebar's Overview button
//     reopens it;
//   - 600: at and below 700 px the phone layout (PHONE_QUERY) replaces the desktop, so there is no
//     Overview: the app shows the phone tabs instead, without horizontal overflow;
//   - mid-open 40/80 ms frames at 1440 (the fade in progress) and a mid-close 190 ms frame: the
//     close is instant by design, so at 190 ms there is no morph animation and the Overview is
//     already closed;
//   - the morph animates transform and opacity only (keyframe properties of every morph animation);
//   - open ends within its budget (the fade, --fast, plus a 150 ms allowance); close is instant;
//   - toggling back mid-way reverses: the Overview is closed at the end, at once;
//   - reduced motion: no morph animations, the state switches at once;
//   - no horizontal overflow and no page errors.
// Output: docs/verification/home-cards/ (VERIFY_OUT=<dir>): app-*, mock-*, side-*.png, results.json.
import { chromium } from 'playwright-core';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { existsSync, mkdirSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const repo = path.resolve(root, '../..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/home-cards');
const mock = (file) => pathToFileURL(path.join(repo, 'docs/mockups/v4', file)).href;
const MOCK = { home: mock('01-overview.html'), plan: mock('02-plan.html'), phone: mock('06-phone-briefs.html') };
// The public export leaves docs/mockups out: then only the app is checked, without mock-*/side-* sheets.
const HAS_MOCKS = existsSync(path.join(repo, 'docs/mockups/v4'));
if (!HAS_MOCKS) console.log('docs/mockups/v4 is not in this checkout: checking the app only, no mockup screenshots or side-by-side sheets');
mkdirSync(outDir, { recursive: true });

const MIME = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml', '.png': 'image/png' };
const server = createServer(async (req, res) => {
  let p = decodeURIComponent(new URL(req.url, 'http://x').pathname);
  if (p === '/' || !path.extname(p)) p = '/index.html';
  try {
    const data = p.startsWith('/__out/') ? await readFile(path.join(outDir, p.slice(7))) : await readFile(path.join(root, 'dist', p.slice(1)));
    res.writeHead(200, { 'content-type': MIME[path.extname(p)] ?? 'application/octet-stream' });
    res.end(data);
  } catch { res.writeHead(404); res.end(); }
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const BASE = `http://127.0.0.1:${server.address().port}`;
const APP = `${BASE}/?demo=1`;

const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
const results = [];
const errors = [];
const record = (id, pass, detail) => {
  results.push({ id, pass: !!pass, detail });
  console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// Page-side helpers, installed on window by `open` (serialised functions; keep them self-contained).
const PAGE_HELPERS = `
  // Finite animations whose target is inside the Overview layer: the morph.
  window.__morph = () => document.getAnimations().filter((a) => a.effect?.getComputedTiming?.().iterations !== Infinity && !!a.effect?.target?.closest?.('.hc-home'));
  // Finite animations elsewhere (reported, never counted): "<property> on <element>".
  window.__others = () => document.getAnimations()
    .filter((a) => a.effect?.getComputedTiming?.().iterations !== Infinity && !a.effect?.target?.closest?.('.hc-home'))
    .map((a) => (a.animationName ?? a.transitionProperty ?? '?') + ' on .' + String(a.effect?.target?.className ?? '?').split(' ')[0]);
  window.__morphProps = () => {
    const props = new Set();
    for (const a of window.__morph()) for (const kf of a.effect?.getKeyframes?.() ?? []) for (const key of Object.keys(kf)) if (!['offset', 'computedOffset', 'easing', 'composite'].includes(key)) props.add(key);
    return [...props];
  };
  window.__isOpen = () => !!document.querySelector('.hc-home[data-open]');
  window.__toggle = () => [...document.querySelectorAll('.hc-ov')].find((b) => b.offsetParent)?.click();
`;

async function open(url, width, { reduced = false, name } = {}) {
  const page = await browser.newPage({ viewport: { width, height: 900 }, reducedMotion: reduced ? 'reduce' : 'no-preference' });
  page.on('pageerror', (e) => errors.push(`${name} ${width}: ${e.message}`));
  page.on('console', (m) => { if (m.type() === 'error') errors.push(`${name} ${width} console: ${m.text()}`); });
  await page.addInitScript(PAGE_HELPERS);
  await page.goto(url);
  if (name.startsWith('app')) await page.locator('.hc-home[data-open], .ph-tabs').first().waitFor({ state: 'attached', timeout: 20_000 });
  else await page.locator('body').waitFor({ timeout: 20_000 });
  await page.mouse.move(width - 1, 899);
  await sleep(400);
  return page;
}
const isOpen = (page) => page.evaluate(() => window.__isOpen());
const toggle = (page) => page.evaluate(() => window.__toggle());
const settled = (page) => page.waitForFunction(() => window.__morph().every((a) => a.playState !== 'running'), null, { timeout: 5000, polling: 50 }).catch(() => null);
/** Esc closes the Overview (the v4 way); the sidebar's Overview button reopens it. */
async function setOpen(page, want) {
  if ((await isOpen(page)) !== want) {
    if (want) await toggle(page);
    else await page.keyboard.press('Escape');
    await settled(page);
    await sleep(200);
  }
  return (await isOpen(page)) === want;
}
/** Toggle and freeze every morph animation at `ms`; returns the morph count and the other animations. */
async function frameAt(page, ms) {
  await toggle(page);
  await page.waitForFunction(() => window.__morph().length > 0, null, { timeout: 1000, polling: 'raf' }).catch(() => null);
  return page.evaluate((t) => {
    const all = window.__morph();
    for (const a of all) { a.pause(); a.currentTime = t; }
    return { count: all.length, others: window.__others() };
  }, ms);
}
const resume = async (page) => { await page.evaluate(() => { for (const a of window.__morph()) a.play(); }); await settled(page); await sleep(150); };
/** Two screenshots side by side with captions, as one image. */
async function sideBySide(left, right, file, caption) {
  const page = await browser.newPage({ viewport: { width: 1600, height: 600 } });
  await page.setContent(`<body style="margin:0;background:#111;color:#eee;font:13px system-ui"><p style="margin:6px 10px">${caption}</p>
    <div style="display:flex;gap:8px;padding:0 8px 8px"><figure style="margin:0;flex:1"><figcaption>App</figcaption><img style="width:100%" src="${BASE}/__out/${left}"></figure>
    <figure style="margin:0;flex:1"><figcaption>Mockup</figcaption><img style="width:100%" src="${BASE}/__out/${right}"></figure></div></body>`);
  await page.waitForFunction(() => [...document.images].every((img) => img.complete), null, { timeout: 10_000 }).catch(() => null);
  await page.screenshot({ path: path.join(outDir, file), fullPage: true });
  await page.close();
}

try {
  // ---------------------------------------------------------------- stills at three widths
  for (const width of [1440, 1024, 800]) {
    for (const [state, url] of HAS_MOCKS ? [['home', MOCK.home], ['plan', MOCK.plan]] : []) {
      const page = await open(url, width, { name: 'mock', reduced: true });
      await page.screenshot({ path: path.join(outDir, `mock-${width}-${state}.png`) });
      await page.close();
    }
    const page = await open(APP, width, { name: 'app', reduced: true });
    const onLoad = await isOpen(page);
    const home = await setOpen(page, true);
    await page.screenshot({ path: path.join(outDir, `app-${width}-home.png`) });
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth);
    const plan = await setOpen(page, false);
    await page.screenshot({ path: path.join(outDir, `app-${width}-plan.png`) });
    const reopened = await setOpen(page, true);
    record(`w${width}-states`, onLoad && home && plan && reopened && !overflow, `Overview on load: ${onLoad}, Esc closes to the plan: ${plan}, the button reopens: ${reopened}, horizontal overflow: ${overflow}`);
    await page.close();
    if (HAS_MOCKS) {
      await sideBySide(`app-${width}-home.png`, `mock-${width}-home.png`, `side-${width}-home.png`, `Overview at ${width}px`);
      await sideBySide(`app-${width}-plan.png`, `mock-${width}-plan.png`, `side-${width}-plan.png`, `Plan at ${width}px`);
    }
  }

  // ---------------------------------------------------------------- phone width: the phone layout, no Overview
  {
    const page = await browser.newPage({ viewport: { width: 600, height: 900 } });
    page.on('pageerror', (e) => errors.push(`app 600: ${e.message}`));
    page.on('console', (m) => { if (m.type() === 'error') errors.push(`app 600 console: ${m.text()}`); });
    await page.goto(APP);
    const tabs = await page.locator('.ph-tabs').waitFor({ timeout: 20_000 }).then(() => true, () => false);
    const overview = await page.locator('.hc-ov, .hc-home').count();
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth);
    await page.screenshot({ path: path.join(outDir, 'app-600-phone.png') });
    await page.close();
    if (HAS_MOCKS) {
      const mockPage = await open(MOCK.phone, 600, { name: 'mock', reduced: true });
      await mockPage.screenshot({ path: path.join(outDir, 'mock-600-phone.png') });
      await mockPage.close();
      await sideBySide('app-600-phone.png', 'mock-600-phone.png', 'side-600-phone.png', 'Phone layout at 600px');
    }
    record('w600-phone-layout', tabs && overview === 0 && !overflow, `phone tabs shown: ${tabs}, Overview elements: ${overview}, horizontal overflow: ${overflow}`);
  }

  // ---------------------------------------------------------------- mid-transition frames at 1440 (app only: the v4 mockups are stills)
  for (const [label, from, ms] of [['mid-open-40ms', false, 40], ['mid-open-80ms', false, 80], ['mid-close-190ms', true, 190]]) {
    const page = await open(APP, 1440, { name: 'app' });
    await setOpen(page, from);
    const frame = await frameAt(page, ms);
    const appOpen = await isOpen(page);
    await page.screenshot({ path: path.join(outDir, `app-1440-${label}.png`) });
    await resume(page);
    await page.close();
    const others = frame.others.length ? `; other animations (not the morph): ${frame.others.join(', ')}` : '';
    if (from) record(`frame-${label}`, frame.count === 0 && appOpen === false, `instant close: morph animations ${frame.count}, Overview open ${appOpen}${others}`);
    else record(`frame-${label}`, frame.count > 0 && appOpen === true, `morph animations frozen: ${frame.count}, Overview open ${appOpen}${others}`);
  }

  // ---------------------------------------------------------------- properties and timing
  const page = await open(APP, 1440, { name: 'app' });
  const fast = await page.evaluate(() => parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--fast')) || 0);
  const fastMs = fast && fast < 10 ? fast * 1000 : fast; // "100ms" or ".1s"
  const OPEN_BUDGET = (fastMs || 100) + 150;
  await setOpen(page, false);
  const measure = async () => page.evaluate(() => new Promise((resolve) => {
    const t0 = performance.now();
    window.__toggle();
    const props = new Set();
    const others = new Set();
    let count = 0;
    let longest = 0;
    let frames = 0;
    let worstGap = 0;
    let last = t0;
    const tick = (now) => {
      frames += 1;
      worstGap = Math.max(worstGap, now - last);
      last = now;
      const morph = window.__morph();
      for (const a of morph) {
        const timing = a.effect?.getComputedTiming?.();
        if (timing) longest = Math.max(longest, (timing.delay ?? 0) + (timing.duration ?? 0));
      }
      for (const p of window.__morphProps()) props.add(p);
      for (const o of window.__others()) others.add(o);
      count = Math.max(count, morph.length);
      const running = morph.some((a) => a.playState === 'running');
      const done = { props: [...props], others: [...others], count, longest: Math.round(longest), frames, worstGap: Math.round(worstGap), open: window.__isOpen() };
      if (!running && now - t0 > 50) resolve({ ms: Math.round(now - t0), ...done });
      else if (now - t0 > 3000) resolve({ ms: -1, ...done });
      else requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  }));
  const opened = await measure();
  await sleep(300);
  const closed = await measure();
  const allProps = [...new Set([...opened.props, ...closed.props])];
  const onlyCheap = allProps.every((p) => ['transform', 'opacity'].includes(p));
  const othersNote = (m) => (m.others.length ? `; other animations (not the morph): ${m.others.join(', ')}` : '');
  record('animates-transform-opacity-only', onlyCheap && opened.count > 0, `morph properties: ${allProps.join(', ') || 'none'} (${opened.count} morph animations on open, ${closed.count} on close)${othersNote(opened)}`);
  record('open-timing', opened.open && opened.ms > 0 && opened.ms <= OPEN_BUDGET, `open ran ${opened.ms} ms (longest delay+duration ${opened.longest} ms; budget --fast ${fastMs} ms + 150 ms allowance); ${opened.frames} frames, worst frame gap ${opened.worstGap} ms`);
  record('close-instant', !closed.open && closed.count === 0 && closed.ms > 0, `close: Overview closed ${!closed.open}, morph animations ${closed.count}, settled after ${closed.ms} ms${othersNote(closed)}`);
  writeFileSync(path.join(outDir, 'timing.json'), JSON.stringify({ fastMs, opened, closed }, null, 2));

  // Reverse mid-way: open, then close after 40 ms (inside the fade).
  await setOpen(page, false);
  const reverse = await page.evaluate(() => new Promise((resolve) => {
    window.__toggle();
    setTimeout(() => {
      const t1 = performance.now();
      const running = window.__morph().some((a) => a.playState === 'running');
      window.__toggle();
      const wait = () => {
        if (!window.__morph().some((a) => a.playState === 'running')) resolve({ ms: Math.round(performance.now() - t1), running, left: window.__morph().length });
        else if (performance.now() - t1 > 3000) resolve({ ms: -1, running, left: window.__morph().length });
        else requestAnimationFrame(wait);
      };
      requestAnimationFrame(wait);
    }, 40);
  }));
  await sleep(200);
  const endClosed = !(await isOpen(page));
  record('reverse-mid-way', endClosed && reverse.ms >= 0 && reverse.left === 0 && reverse.ms <= 100, `toggled back 40 ms into the open (fade running: ${reverse.running}): settled closed: ${endClosed} after ${reverse.ms} ms with ${reverse.left} morph animations left`);
  await page.close();

  // ---------------------------------------------------------------- reduced motion
  const still = await open(APP, 1440, { name: 'app-reduced', reduced: true });
  await setOpen(still, false);
  const instant = await still.evaluate(() => { window.__toggle(); return window.__morph().length; });
  await sleep(50);
  const reducedOpen = await isOpen(still);
  record('reduced-motion-instant', instant === 0 && reducedOpen, `morph animations after the click: ${instant}; Overview open at once: ${reducedOpen}`);
  await still.close();
} catch (error) {
  record('run', false, error.stack ?? String(error));
}
record('no-page-errors', errors.length === 0, errors.length ? errors.slice(0, 6).join(' | ') : 'none');
await browser.close();
server.close();
writeFileSync(path.join(outDir, 'results.json'), JSON.stringify(results, null, 2));
const failed = results.filter((r) => !r.pass);
console.log(`${results.length - failed.length}/${results.length} passed; output in ${outDir}`);
process.exit(failed.length ? 1 : 0);
