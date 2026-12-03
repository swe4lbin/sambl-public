// Phone screenshots (390x844) of the honest connection states (docs/mobile/phone-diagnosis.md,
// causes 2 and 7), on the Vite dev server (`npx vite --port 5781 --strictPort`, kn-81727):
//   01-unreachable   a remote page whose /remote/whoami gets no answer: "Can't reach Sambl", retrying,
//                    never the pairing form;
//   02-unpaired      Retry now once the daemon answers 401: the pairing form;
//   03-reconnecting  the demo app with the store reconnecting: the header says so, with Retry.
// No daemon is involved. SHOTS=<dir> node scripts/verify-phone-reconnect-shots.mjs; exits 1 on a failed check.
import { chromium } from 'playwright-core';
import { mkdirSync } from 'node:fs';

const out = process.env.SHOTS;
if (!out) throw new Error('set SHOTS');
mkdirSync(out, { recursive: true });
const ORIGIN = process.env.UI_ORIGIN ?? 'http://localhost:5781';
const failures = [];
const check = (name, ok) => { console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}`); if (!ok) failures.push(name); };

const browser = await chromium.launch();
try {
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true, deviceScaleFactor: 2 });
  page.on('pageerror', (error) => console.log('pageerror', error.message));
  const shot = (name) => page.screenshot({ path: `${out}/${name}.png` });

  // A page the remote listener served (its meta), with the daemon not answering.
  let whoami = 'fail';
  await page.route(`${ORIGIN}/`, async (route) => {
    const response = await route.fetch();
    const html = (await response.text()).replace('<head>', '<head><meta name="sambl-remote" content="1">');
    await route.fulfill({ response, body: html });
  });
  await page.route('**/remote/whoami', (route) => (whoami === 'fail'
    ? route.abort('internetdisconnected')
    : route.fulfill({ status: 401, contentType: 'application/json', body: '{"error":"unauthorized"}' })));
  await page.goto(`${ORIGIN}/`, { waitUntil: 'domcontentloaded' });
  await page.waitForSelector('[data-gate="unreachable"]', { timeout: 60_000 });
  await page.waitForTimeout(300);
  await shot('01-unreachable');
  check('no answer shows Can\'t reach Sambl', (await page.textContent('.remote-gate h1'))?.includes("Can't reach Sambl") === true);
  check('no answer never shows the pairing form', (await page.$('input[aria-label="Pairing code"]')) === null);
  check('it says when it tries again', /Trying again/.test((await page.textContent('.remote-gate-retry')) ?? ''));

  whoami = '401';
  await page.getByRole('button', { name: 'Retry now' }).click();
  await page.waitForSelector('input[aria-label="Pairing code"]', { timeout: 10_000 });
  await shot('02-unpaired');
  check('a 401 shows the pairing form', true);

  // The demo app, then the store as a dead link leaves it: reconnecting.
  await page.unrouteAll({ behavior: 'ignoreErrors' });
  await page.goto(`${ORIGIN}/?demo=1`, { waitUntil: 'networkidle' });
  await page.waitForSelector('.phone', { timeout: 60_000 });
  await page.evaluate(async () => {
    // The store module the page loaded (kn-185965), not a second copy.
    const url = performance.getEntriesByType('resource').map((e) => e.name).find((n) => new URL(n).pathname === '/src/store.ts') ?? '/src/store.ts';
    const { usePool } = await import(/* @vite-ignore */ url);
    usePool.setState({ conn: 'offline', reconnecting: true, connReason: 'no data from the daemon for 33 s' });
  });
  await page.waitForSelector('.ph-banner.warn', { timeout: 10_000 });
  await page.waitForTimeout(200);
  await shot('03-reconnecting');
  check('the header says reconnecting', /Reconnecting to Sambl/.test((await page.textContent('.ph-banner')) ?? ''));
  check('the dot is not live', !((await page.getAttribute('.ph-conn', 'class')) ?? '').includes('conn-live'));
  check('reconnecting offers Retry', (await page.$('.ph-banner button')) !== null);
} finally {
  await browser.close();
}
if (failures.length) {
  console.log(`${failures.length} failed`);
  process.exit(1);
}
console.log(`all passed; shots in ${out}`);
