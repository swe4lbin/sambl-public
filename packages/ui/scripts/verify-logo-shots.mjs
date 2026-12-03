// Demo-mode screenshots of the Segmented S brand (docs/mockups/v4/logo.html): the sidebar brand,
// the Overview header, the phone header, the favicon in a tab strip at 16 and 32 px (dark and
// light browser UI), the PWA icons (the maskable one under a circle mask with its 80% safe zone)
// and every size in the desktop icon.ico. Needs the Vite dev server on :5781 (kn-81727):
//   npx vite --port 5781 --strictPort      then      SHOTS=<dir> node scripts/verify-logo-shots.mjs
import { chromium } from 'playwright-core';
import { existsSync, mkdirSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { closeOverview } from './lib/ui-e2e.mjs';

const out = process.env.SHOTS;
if (!out) throw new Error('set SHOTS');
mkdirSync(out, { recursive: true });
const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const base = 'http://localhost:5781';
const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const browser = await chromium.launch(existsSync(CHROME) ? { executablePath: CHROME } : {});
const errors = [];
const fail = (msg) => { errors.push(msg); console.log('FAIL', msg); };

// Desktop: the Overview header, then the sidebar brand with the Overview closed.
{
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
  page.on('pageerror', (error) => fail(`pageerror ${error.message}`));
  await page.goto(`${base}/?demo=1`, { waitUntil: 'networkidle' });
  await page.waitForSelector('.hc-home[data-open]', { timeout: 60_000 });
  await page.waitForTimeout(500);
  await page.screenshot({ path: `${out}/overview-header.png`, clip: { x: 0, y: 0, width: 720, height: 110 } });
  await page.screenshot({ path: `${out}/overview-full.png` });
  await closeOverview(page);
  await page.waitForTimeout(400);
  await page.screenshot({ path: `${out}/sidebar-brand.png`, clip: { x: 0, y: 0, width: 300, height: 130 } });
  await page.screenshot({ path: `${out}/plan-full.png` });
  const brand = await page.$eval('.side .brand-home', (el) => {
    const chip = el.querySelector('.logo-chip');
    const r = chip.getBoundingClientRect();
    const word = el.querySelector('.wordmark');
    const cs = getComputedStyle(word);
    return { chip: [r.width, r.height], bg: getComputedStyle(chip).backgroundColor, word: word.textContent, weight: cs.fontWeight, letterSpacing: cs.letterSpacing, paths: chip.querySelectorAll('path').length, letter: el.textContent };
  });
  console.log('sidebar brand', JSON.stringify(brand));
  if (brand.chip[0] !== 20 || brand.chip[1] !== 20) fail(`chip is ${brand.chip}`);
  if (brand.paths !== 2 || brand.word !== 'sambl' || brand.letter !== 'sambl') fail(`brand markup ${JSON.stringify(brand)}`);
  await page.close();
}

// Phone header.
{
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, deviceScaleFactor: 3 });
  page.on('pageerror', (error) => fail(`pageerror ${error.message}`));
  await page.goto(`${base}/?demo=1`, { waitUntil: 'networkidle' });
  await page.waitForSelector('.ph-head .ph-brand .logo-chip', { timeout: 60_000 });
  await page.waitForTimeout(400);
  await page.screenshot({ path: `${out}/phone-header.png`, clip: { x: 0, y: 0, width: 390, height: 120 } });
  await page.screenshot({ path: `${out}/phone-full.png` });
  await page.close();
}

// The favicon from index.html in a tab strip, and the generated icons.
const favicon = readFileSync(join(root, 'index.html'), 'utf8').match(/<link rel="icon"[^>]*href="([^"]+)"/)[1];
const ico = readFileSync(join(root, '..', '..', 'apps', 'shell', 'icons', 'icon.ico'));
const icoSizes = [];
for (let i = 0; i < ico.readUInt16LE(4); i++) {
  const e = 6 + 16 * i;
  const png = ico.subarray(ico.readUInt32LE(e + 12), ico.readUInt32LE(e + 12) + ico.readUInt32LE(e + 8));
  icoSizes.push([ico[e] || 256, `data:image/png;base64,${png.toString('base64')}`]);
}
const tabs = (scheme) => `
  <div class="strip ${scheme}">
    <span class="tab"><img src="${favicon}" width="16" height="16">sambl</span>
    <span class="tab"><img src="${favicon}" width="32" height="32">32 px</span>
  </div>`;
for (const scheme of ['dark', 'light']) {
  const page = await browser.newPage({ viewport: { width: 420, height: 90 }, deviceScaleFactor: 1, colorScheme: scheme });
  await page.setContent(`<style>
    body { margin: 0; font: 12px 'Segoe UI', system-ui; }
    .strip { display: flex; gap: 2px; padding: 12px 12px 0; height: 78px; box-sizing: border-box; align-items: flex-end; }
    .strip.dark { background: #1f2023; color: #c8c9cc; } .strip.dark .tab { background: #35363a; }
    .strip.light { background: #dee1e6; color: #3c4043; } .strip.light .tab { background: #fff; }
    .tab { display: flex; align-items: center; gap: 8px; height: 42px; padding: 0 14px; border-radius: 8px 8px 0 0; }
  </style>${tabs(scheme)}`);
  await page.waitForTimeout(200);
  await page.screenshot({ path: `${out}/favicon-tab-${scheme}.png` });
  await page.close();
}
{
  const page = await browser.newPage({ viewport: { width: 1180, height: 760 }, deviceScaleFactor: 1 });
  await page.setContent(`<style>
    body { margin: 0; padding: 24px; background: #2a2b2f; color: #c8c9cc; font: 12px 'Segoe UI', system-ui; display: flex; flex-wrap: wrap; gap: 24px; align-items: flex-end; }
    figure { margin: 0; display: flex; flex-direction: column; align-items: center; gap: 6px; }
    .mask { position: relative; width: 512px; height: 512px; }
    .mask img { border-radius: 50%; }
    .mask i { position: absolute; inset: 51.2px; border: 1px dashed #f0b44c; border-radius: 50%; }
    .ico { display: flex; gap: 14px; align-items: flex-end; }
  </style>
  <figure><img src="${base}/icons/icon-512.png" width="512" height="512"><figcaption>icon-512.png (any)</figcaption></figure>
  <figure><div class="mask"><img src="${base}/icons/maskable-512.png" width="512" height="512"><i></i></div><figcaption>maskable-512.png under a circle mask; dashed: the 80% safe zone</figcaption></figure>
  <figure><img src="${base}/icons/icon-192.png" width="192" height="192"><figcaption>icon-192.png</figcaption></figure>
  <figure><img src="${base}/icons/apple-touch-icon.png" width="180" height="180" style="border-radius: 40px"><figcaption>apple-touch-icon.png (iOS mask)</figcaption></figure>
  <figure><div class="ico">${icoSizes.map(([size, src]) => `<img src="${src}" width="${size}" height="${size}" title="${size}">`).join('')}</div><figcaption>apps/shell/icons/icon.ico: ${icoSizes.map(([s]) => s).join(', ')}</figcaption></figure>`);
  await page.waitForTimeout(300);
  await page.screenshot({ path: `${out}/icons.png`, fullPage: true });
  const pwa512 = await page.$('figure img');
  await pwa512.screenshot({ path: `${out}/icon-512.png` });
  await (await page.$('.mask')).screenshot({ path: `${out}/maskable-512-masked.png` });
  await page.close();
}
await browser.close();
console.log(errors.length ? `${errors.length} failure(s)` : 'all shots taken');
process.exit(errors.length ? 1 : 0);
