// Demo-mode check of briefs in the Plan view's Steps panel (kn-77717 / kn-81727): screenshots at panel widths
// 300, 380 and 560 px, a narrow window and the needs drawer; fails when a brief button overflows the panel, an
// escalated brief also shows under the orchestrator while the panel shows it, the Recommended pill wraps a short
// choice label, or the expanded markdown brief's code block clips or widens the card instead of scrolling sideways.
// Scrollbars are shown (headless hides them), and the code block is shot scrolled part way. Needs the Vite dev server
// (`npx vite --port 5781 --strictPort` in packages/ui; BASE overrides the URL).
// v4: the UI opens on the Overview, closed with Esc (closeOverview); the plan panel's Steps tab holds the step rows.
// Env: SHOTS (output dir; VERIFY_OUT as a fallback), TAG (before/after).
import { chromium } from 'playwright-core';
import path from 'node:path';
import { mkdirSync } from 'node:fs';
import { closeOverview } from './lib/ui-e2e.mjs';

const out = process.env.SHOTS ?? process.env.VERIFY_OUT;
const tag = process.env.TAG ?? 'shot';
if (!out) throw new Error('set SHOTS (or VERIFY_OUT)');
mkdirSync(out, { recursive: true });
const base = process.env.BASE ?? 'http://localhost:5781/?demo=1';

const ago = (s) => String(Date.now() - s * 1000);
const wideSvg = 'data:image/svg+xml;utf8,' + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="1400" height="420"><rect width="1400" height="420" fill="#2a3b4c"/><text x="40" y="220" font-size="64" fill="#fff">A wide screenshot, 1400 x 420</text></svg>');
const common = { to: 'user', source: 'journal', status: 'open', run_id: 'run-214', stage_id: 'st-impl', from: 'agent-demo-impl', pane_id: 'pane-1' };
const extra = [
  {
    ...common, id: 'brief-shot-long', urgency: 'soon', answer_spec: 'choice', created_at: ago(5 * 60), updated_at: ago(5 * 60),
    title: 'Which migration path should the case-notes handlers take now that the literals are gone?',
    blocks: [
      { type: 'markdown', text: 'Two ways to move the remaining handlers.' },
      { type: 'choice', recommended: 'gradual', options: [
        { id: 'gradual', label: 'Migrate the handlers one by one behind the existing feature flag, keeping v1 as fallback', description: 'Slower, but every step can be rolled back on its own.' },
        { id: 'bigbang', label: 'Switch every handler in one commit and delete the v1 code path afterwards', description: 'Faster; one large diff to review.' },
      ] },
    ],
    actions: [{ id: 'later', label: 'Ask me again after the parity sweep has finished running' }],
  },
  {
    ...common, id: 'brief-shot-text', urgency: 'soon', answer_spec: 'text', created_at: ago(3 * 60), updated_at: ago(3 * 60),
    title: 'What should the new error message say?',
    blocks: [{ type: 'text-input', label: 'Message', multiline: true, placeholder: 'e.g. "Case note could not be saved"' }],
  },
  {
    ...common, id: 'brief-shot-md', urgency: 'blocking', answer_spec: 'ack', created_at: ago(12 * 60), updated_at: ago(12 * 60),
    escalated_at: ago(60), escalation_note: 'This needs your call: it changes the public API.',
    title: 'Review the retry design before I touch the public API',
    blocks: [
      { type: 'markdown', text: '## Summary\n\nThe retry queue now owns **all** retries. Handlers no longer call `retry()` themselves.\n\n### Changes\n\n- `RetryQueue` → `JobQueue`\n- backoff: `min(2^n * 250ms, 30s)` with jitter\n- give up after **30 minutes**\n\n```ts\nexport function schedule(job: Job, delay: number): void { queue.push({ job, at: Date.now() + delay, attempts: job.attempts + 1, reason: job.lastError?.message ?? "unknown" }); }\n```\n\n> Old callers keep working through a shim for one release.\n\n1. Merge the queue\n2. Flip the flag\n3. Delete the shim' },
      { type: 'mermaid', source: 'graph LR\n  A[Handler] --> B[JobQueue]\n  B --> C{Failed?}\n  C -- yes --> D[Backoff]\n  D --> B\n  C -- no --> E[Done]' },
      { type: 'table', columns: ['Handler', 'Retries before', 'Retries after', 'Backoff', 'Gives up after', 'Owner'], rows: [['case-notes/create', '3', 'unbounded', 'exponential', '30 min', 'agent-demo-impl'], ['case-notes/update', '3', 'unbounded', 'exponential', '30 min', 'agent-demo-impl']] },
      { type: 'image', artifact: wideSvg, alt: 'Wide screenshot' },
      { type: 'diff', path: 'src/queue/job-queue.ts', text: '@@ -1,4 +1,6 @@\n-export class RetryQueue {\n+export class JobQueue {\n+  private readonly giveUpAfterMs = 30 * 60 * 1000;\n   push(job: Job) {\n' + Array.from({ length: 40 }, (_, i) => `+    // line ${i}: a long added line that goes well past the width of the narrow steps panel to check sideways scrolling`).join('\n') },
      { type: 'html', html: '<p style="font:14px sans-serif">An html block, sandboxed.</p><div style="height:400px;background:linear-gradient(#eee,#ccc)">tall content</div>' },
    ],
  },
];

const browser = await chromium.launch({ ignoreDefaultArgs: ['--hide-scrollbars'] });
const errors = [];
for (const width of [300, 380, 560]) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 2200 } });
  page.on('pageerror', (e) => errors.push(`${width} page: ${e.message}`));
  await page.addInitScript((w) => { try { localStorage.setItem('sambl:plan-panel:width', String(w)); } catch {} }, width);
  await page.goto(base, { waitUntil: 'networkidle' });
  await page.waitForSelector('.hc-home[data-open]', { timeout: 15000 });
  await closeOverview(page);
  await page.waitForSelector('.orch-head', { timeout: 10000 });
  await page.click('#plan-tab-steps');
  await page.waitForSelector('.plan-panel .pipeline .pstep', { timeout: 10000 });
  await page.evaluate(async (briefs) => {
    const { usePool } = await import('/src/store.ts');
    usePool.setState((s) => ({
      briefs: [...s.briefs, ...briefs],
      attention: [...s.attention, { id: 'attn-shot-lease', label: 'agent-demo-impl waits for the lease on src/retry.ts, held by agent-demo-rev', runId: 'run-214' }],
    }));
  }, extra);
  await page.waitForTimeout(600);
  const panel = page.locator('.plan-panel');
  const step = page.locator('.pstep[data-stage="st-impl"]');
  await step.scrollIntoViewIfNeeded();
  await page.mouse.move(1, 1);
  await panel.screenshot({ path: path.join(out, `${tag}-w${width}-steps.png`) });
  for (const id of ['brief-shot-long', 'brief-demo-retry']) await page.locator(`.pstep [data-brief="${id}"] .brief-choices`).first().screenshot({ path: path.join(out, `${tag}-w${width}-choices-${id.replace('brief-', '')}.png`) });
  // The markdown-heavy brief expanded.
  const md = page.locator('[data-brief="brief-shot-md"]').first();
  const details = md.getByRole('button', { name: /Details/ });
  if (await details.count()) await details.first().click();
  await page.waitForTimeout(1200);
  await page.mouse.move(1, 1);
  const code = md.locator('.md pre').first();
  await code.scrollIntoViewIfNeeded();
  await code.evaluate((el) => { el.scrollLeft = Math.round((el.scrollWidth - el.clientWidth) / 2); });
  await page.waitForTimeout(100);
  await panel.screenshot({ path: path.join(out, `${tag}-w${width}-expanded.png`) });
  await md.screenshot({ path: path.join(out, `${tag}-w${width}-expanded-card.png`) });
  const metrics = await page.evaluate(() => {
    const panelBox = document.querySelector('.plan-panel').getBoundingClientRect();
    const over = [...document.querySelectorAll('.pstep[data-stage="st-impl"] button')].filter((b) => b.getBoundingClientRect().right > panelBox.right + 1).map((b) => b.textContent.trim().slice(0, 40));
    // "Drop the cap" (recommended) must stay on one line: the pill moves, the label does not wrap.
    const label = document.querySelector('.pstep [data-brief="brief-demo-retry"] [data-option="drop"] .brief-choice-label');
    const range = document.createRange();
    if (label) range.selectNodeContents(label.firstChild);
    const shortLabelLines = label ? new Set([...range.getClientRects()].map((r) => Math.round(r.top))).size : -1;
    const card = document.querySelector('.pstep [data-brief="brief-shot-md"]');
    const pre = card?.querySelector('.md pre');
    const code = pre && { scrolls: getComputedStyle(pre).overflowX === 'auto' && pre.scrollWidth > pre.clientWidth && pre.scrollLeft > 0,
      inCard: pre.getBoundingClientRect().right <= card.getBoundingClientRect().right + 1, cardInPanel: card.getBoundingClientRect().right <= panelBox.right + 1 };
    return { panel: Math.round(panelBox.width), overflowingButtons: over, escalatedUnderOrchestrator: document.querySelectorAll('[data-brief-escalated]').length, shortLabelLines, code };
  });
  console.log(width, JSON.stringify(metrics));
  if (metrics.overflowingButtons.length) errors.push(`${width}: buttons overflow the panel: ${metrics.overflowingButtons.join(', ')}`);
  if (metrics.escalatedUnderOrchestrator) errors.push(`${width}: an escalated brief also shows under the orchestrator`);
  if (metrics.shortLabelLines !== 1) errors.push(`${width}: the short recommended label "Drop the cap" takes ${metrics.shortLabelLines} lines`);
  if (!metrics.code?.scrolls || !metrics.code.inCard || !metrics.code.cardInPanel) errors.push(`${width}: the code block does not scroll sideways inside the card: ${JSON.stringify(metrics.code)}`);
  await page.close();
}
// The needs drawer and a narrow window (plan panel as an overlay).
{
  const page = await browser.newPage({ viewport: { width: 1280, height: 2400 } });
  await page.goto(base, { waitUntil: 'networkidle' });
  await page.waitForSelector('.hc-home[data-open]', { timeout: 15000 });
  await closeOverview(page);
  await page.waitForSelector('.orch-head', { timeout: 10000 });
  await page.click('#plan-tab-steps');
  await page.waitForSelector('.plan-panel .pipeline .pstep', { timeout: 10000 });
  await page.evaluate(async (briefs) => { const { usePool } = await import('/src/store.ts'); usePool.setState((s) => ({ briefs: [...s.briefs, ...briefs] })); }, extra);
  await page.locator('.need-pill').first().click();
  await page.waitForSelector('.needs-drawer [data-brief]');
  await page.waitForTimeout(800);
  await page.mouse.move(1, 1);
  await page.locator('.needs-drawer').screenshot({ path: path.join(out, `${tag}-drawer.png`) });
  await page.close();
}
{
  const page = await browser.newPage({ viewport: { width: 820, height: 1600 } });
  page.setDefaultTimeout(8000);
  await page.goto(base, { waitUntil: 'networkidle' });
  await page.waitForSelector('.hc-home[data-open]', { timeout: 15000 });
  await closeOverview(page);
  await page.waitForSelector('.orch-plan-toggle');
  await page.evaluate(async (briefs) => { const { usePool } = await import('/src/store.ts'); usePool.setState((s) => ({ briefs: [...s.briefs, ...briefs] })); }, extra);
  await page.waitForTimeout(500);
  if (await page.locator('[data-brief-escalated]').count() !== 1) errors.push('narrow window, plan closed: the escalated brief is not under the orchestrator');
  await page.screenshot({ path: path.join(out, tag + '-narrow-page.png') });
  await page.locator('.orch-plan-toggle').click();
  await page.waitForTimeout(800);
  await page.mouse.move(1, 1);
  await page.locator('.plan-panel').screenshot({ path: path.join(out, `${tag}-narrow-overlay.png`) });
  await page.close();
}
await browser.close();
if (errors.length) { console.error('FAILED:\n' + errors.join('\n')); process.exit(1); }
console.log(`ok: shots in ${out}`);
