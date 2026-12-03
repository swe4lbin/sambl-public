// Verify Orchestrator geometry, clipping, and responsive refits at representative viewports.
import { chromium } from 'playwright-core';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createServer } from 'node:http';
import { readFile } from 'node:fs/promises';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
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
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const base = `http://127.0.0.1:${server.address().port}/?demo=1`;
const browser = await chromium.launch();
const errors = [];
for (const [w, h] of [[1440, 900], [1024, 768], [760, 900]]) {
  const page = await browser.newPage({ viewport: { width: w, height: h } });
  page.on('pageerror', (e) => errors.push(`${w}: page: ${e.message}`));
  page.on('console', (m) => { if (m.type() === 'error') errors.push(`${w}: console: ${m.text()}`); });
  await page.goto(base, { waitUntil: 'networkidle' });
  await page.getByRole('tab', { name: /^Plan/ }).click();
  await page.waitForSelector('.orch-hero');
  await page.evaluate(() => document.activeElement instanceof HTMLElement && document.activeElement.blur());
  await page.mouse.move(w - 1, h - 1);
  await page.waitForTimeout(400);
  const report = await page.evaluate(() => {
    const box = (sel) => { const el = document.querySelector(sel); if (!el) return null; const r = el.getBoundingClientRect(); return { x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height) }; };
    const orch = document.querySelector('.orch');
    const overflowX = orch ? orch.scrollWidth - orch.clientWidth : null;
    // elements that spill horizontally out of their card without ellipsis
    const spills = [];
    for (const el of document.querySelectorAll('.orch *')) {
      const cs = getComputedStyle(el);
      if (cs.overflowX !== 'visible' || cs.textOverflow === 'ellipsis') continue;
      if (el.closest('.prail, .plan-rail-list, .xterm, .orch-agent-terminal')) continue;
      if (el.scrollWidth > el.clientWidth + 1 && el.clientWidth > 0 && el.children.length === 0) spills.push(`${el.tagName.toLowerCase()}.${el.className} (${el.scrollWidth}>${el.clientWidth}) "${(el.textContent || '').slice(0, 40)}"`);
    }
    const terminal = document.querySelector('.orch-agent-terminal');
    const terminalBox = terminal?.getBoundingClientRect();
    const cardBox = document.querySelector('.orch-agent')?.getBoundingClientRect();
    const term = terminal?.querySelector('.term');
    const xterm = term?.querySelector('.xterm');
    return {
      overflowX,
      rail: box('.plan-rail'), hero: box('.orch-hero'), status: document.querySelector('.orch-status')?.textContent,
      stats: [...document.querySelectorAll('.orch-stats > div')].map((d) => d.textContent),
      progress: document.querySelector('.orch-plan-progress')?.textContent,
      cards: document.querySelectorAll('.pcard').length, firstCard: box('.pcard'), links: document.querySelectorAll('.plink').length,
      chips: [...document.querySelectorAll('.pchip')].map((c) => c.textContent),
      actions: [...document.querySelectorAll('.pcard .prow .btn')].map((b) => b.textContent),
      composerHidden: !document.querySelector('#pipeline-composer'),
      agent: box('.orch-agent'), terminal: box('.orch-agent-terminal'), side: box('.orch-side'),
      terminalFitsCard: !!terminalBox && !!cardBox && terminalBox.bottom <= cardBox.bottom + 1,
      terminalHasNoClippedContent: !!terminal && terminal.scrollHeight <= terminal.clientHeight + 1
        && (!term || term.scrollHeight <= term.clientHeight + 1),
      xterm: xterm ? {
        height: Math.round(xterm.getBoundingClientRect().height),
        rows: xterm.querySelector('.xterm-screen')?.getBoundingClientRect().height,
      } : null,
      messages: document.querySelectorAll('.orch-message').length, sessions: document.querySelectorAll('.orch-session-list button').length,
      planCards: document.querySelectorAll('.plan-card').length,
      spills: spills.slice(0, 12),
    };
  });
  if (!report.terminalFitsCard || !report.terminalHasNoClippedContent) {
    throw new Error(`${w}x${h}: terminal does not fit its card or clips content: ${JSON.stringify(report)}`);
  }
  if (w > 1100 && report.terminal.h < Math.min(560, Math.max(320, h * 0.46)) - 1) {
    throw new Error(`${w}x${h}: desktop terminal is shorter than its viewport target: ${JSON.stringify(report.terminal)}`);
  }
  console.log(`\n=== ${w}x${h} ===\n` + JSON.stringify(report, null, 1));
  const terminalHeight = report.terminal.h;
  await page.setViewportSize({ width: w, height: h - 100 });
  await page.waitForTimeout(150);
  const resized = await page.evaluate(() => {
    const terminal = document.querySelector('.orch-agent-terminal');
    const card = document.querySelector('.orch-agent');
    return {
      terminal: terminal?.getBoundingClientRect(),
      card: card?.getBoundingClientRect(),
      clipped: !!terminal && terminal.scrollHeight > terminal.clientHeight + 1,
    };
  });
  if (!resized.terminal || !resized.card || resized.clipped
    || resized.terminal.bottom > resized.card.bottom + 1
    || Math.abs(resized.terminal.height - terminalHeight) < 30) {
    throw new Error(`${w}x${h}: terminal failed to refit after viewport resize: ${JSON.stringify(resized)}`);
  }
  await page.screenshot({ path: path.join(root, 'shots', `orch-redesign-${w}.png`) });
  if (w === 1440) {
    await page.getByRole('button', { name: '+ Add step' }).click();
    const composer = await page.evaluate(() => ({ open: !!document.querySelector('#pipeline-composer'), kinds: document.querySelectorAll('.pkind').length, focused: document.activeElement?.getAttribute('aria-label') }));
    await page.keyboard.press('Escape');
    const closed = await page.evaluate(() => !document.querySelector('#pipeline-composer'));
    console.log('composer', JSON.stringify(composer), 'closedOnEsc', closed);
    await page.getByRole('button', { name: /Worker attempts/ }).click().catch(() => console.log('no attempts strip in demo'));
  }
  await page.close();
}
await browser.close();
server.close();
console.log(errors.length ? 'ERRORS:\n' + errors.join('\n') : '\nno console errors');
