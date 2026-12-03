// Chat attachments and the "Allow terminal input" path in Settings, shot from the web build with
// placeholder data and no daemon (as shoot-plans-chat.mjs: a paired home with cached reads whose
// address answers nothing, so a sent message waits in the outbox).
//
//   pnpm --dir apps/mobile web:export        (writes apps/mobile/dist-web)
//   node apps/mobile/scripts/shoot-attachments.mjs
//
// Checks: the composer's paperclip opens Photo library / Files, a picked file shows as a thumbnail
// with remove, a file over the 25 MB cap is not added and the composer says why, Send shows with a
// file and no text, the sent message shows its image inline while it waits for the computer, and
// Settings shows the terminal input path. Shots (74-77) go to MOBILE_SHOTS_OUT, else VERIFY_OUT,
// else docs/mobile/shots. The image is Sambl's own app icon; names are placeholders.
import { existsSync, mkdirSync, readFileSync } from 'node:fs';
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
const IMAGE = readFileSync(path.join(app, 'assets/icon.png'));

const STATIC_PORT = await freePort();
const DEAD_PORT = await freePort(); // never listened on: every request is refused
const STATIC = `http://127.0.0.1:${STATIC_PORT}`;
const HOME = 'home-e2e';
const liveAt = Date.now() - 3 * 60_000;
const ago = (min) => String(liveAt - min * 60_000);
const WEB = 'root:c:/work/acme-web';
const RUN = 'role-coordinator-1';
const WITH = 'role:coordinator';

const line = (id, side, body, min) => ({ side, ...(side === 'user' ? { delivery: 'delivered' } : {}), message: { id, run_id: RUN, from: side === 'user' ? 'user' : 'coordinator', to: side === 'user' ? WITH : 'user', body, subject: '', message_type: side === 'user' ? 'message' : 'agent_reply', created_at: ago(min) } });
const LINES = [
  line('m1', 'user', 'The checkout page looks off on my phone.', 12),
  line('m2', 'agent', 'Send me a screenshot and I will look at it.', 11),
];
const CONVERSATIONS = [
  { run_id: RUN, title: 'Coordinator', kind: 'role', workspace_id: WEB, workspace_name: 'acme-web', recipient: WITH, last: LINES.at(-1) },
];
const slot = (data) => ({ data, cursor: 120, etag: '"cached"', at: liveAt });
const cache = {
  v: 1,
  data: {
    cursor: 120,
    liveAt,
    messages: { [`${RUN}|${WITH}`]: { ...slot({ cursor: 120, run_id: RUN, lines: LINES, more_before: false }), runId: RUN, with: WITH } },
    seen: { [`${RUN}|${WITH}`]: liveAt },
    reads: {
      inbox: slot({ cursor: 120, attention: [], briefs: [] }),
      conversations: slot({ cursor: 120, conversations: CONVERSATIONS }),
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
  const shown = (id, timeout = 15_000) => byTest(id).waitFor({ state: 'visible', timeout }).then(() => true, () => false);
  const shot = (name) => page.screenshot({ path: path.join(outDir, `${name}.png`) });
  // Picks through the source's browser file input.
  const pick = async (source, files) => {
    const chooser = page.waitForEvent('filechooser', { timeout: 10_000 });
    await byTest(`composer-attach-sheet-${source}`).click();
    await (await chooser).setFiles(files);
  };

  await page.goto(`${STATIC}/`);
  await shown('tab-chat');
  await byTest('tab-chat').click();
  await shown(`conversation-row-${RUN}`);
  await byTest(`conversation-row-${RUN}`).click();
  record('composer-attach-button', await shown('composer-attach'), 'the paperclip shows in the composer');

  await byTest('composer-attach').click();
  const sheet = await shown('composer-attach-sheet-library');
  await shot('74-chat-attach-sheet');
  record('attach-sheet', sheet && (await shown('composer-attach-sheet-files')), 'Photo library and Files offered');

  await pick('library', { name: 'checkout-screenshot.png', mimeType: 'image/png', buffer: IMAGE });
  const thumb = await shown('composer-pending-checkout-screenshot.png');
  const send = await shown('composer-send', 3_000);
  record('pending-thumbnail', thumb && send && (await shown('composer-pending-remove-checkout-screenshot.png', 1_000)), 'thumbnail with × and Send without text');

  await byTest('composer-attach').click();
  await shown('composer-attach-sheet-files');
  await pick('files', { name: 'screen-recording.mov', mimeType: 'video/quicktime', buffer: Buffer.alloc(26 * 1024 * 1024) });
  const notice = await shown('composer-attach-notice', 5_000);
  const noticeText = notice ? await byTest('composer-attach-notice').innerText() : '';
  await byTest('composer-input').fill('This is how the cart looks on the phone');
  await shot('75-chat-composer-attachment');
  record('size-cap', /too big to attach: 26 MB, the computer takes up to 25 MB/.test(noticeText) && !(await shown('composer-pending-screen-recording.mov', 500)), noticeText || 'no notice');

  await byTest('composer-send').click();
  await page.waitForTimeout(500);
  // The files block of a bubble, not the images and file rows inside it (chat-files-<id>-image-<name>).
  const bubbles = page.locator('[data-testid^="chat-files-"]:not([data-testid*="-image-"]):not([data-testid*="-file-"]):not([data-testid*="-progress-"])').filter({ visible: true });
  const inline = await bubbles.locator('img').count().catch(() => 0);
  await shot('76-chat-sent-with-image');
  record('sent-inline-image', (await bubbles.count()) === 1 && inline >= 1 && !(await shown('composer-pending-checkout-screenshot.png', 500)), `bubbles with files ${await bubbles.count()}, images ${inline}`);

  await page.goto(`${STATIC}/settings`);
  const path_ = await shown('settings-terminal-path');
  const pathText = path_ ? await byTest('settings-terminal-path').innerText() : '';
  await shot('77-settings-terminal-input');
  record('settings-terminal-path', pathText === 'On the computer: Sambl window > Settings > Remote access > Paired devices > Allow terminal input for this iPhone' && (await shown('settings-terminal-Windows PC', 2_000)), pathText);
  record('no-page-errors', errors.length === 0, errors.slice(0, 3).join(' | ') || 'none');
} finally {
  await browser.close();
  server.close();
}
const failed = results.filter((r) => !r.pass).length;
console.log(`${results.length - failed}/${results.length} passed; shots in ${outDir}`);
process.exit(failed ? 1 : 0);
