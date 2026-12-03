// Demo-mode phone screenshots (390x844) of the v4 phone screens (stage 169482): Briefs tab, a choice brief, the plan list, a plan, a terminal. Copied in only while it runs.
import { chromium } from 'playwright-core';
import { mkdirSync } from 'node:fs';

const out = process.env.SHOTS;
if (!out) throw new Error('set SHOTS');
mkdirSync(out, { recursive: true });
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true, deviceScaleFactor: 2 });
page.on('pageerror', (error) => console.log('pageerror', error.message));
await page.goto('http://localhost:5781/?demo=1', { waitUntil: 'networkidle' });
await page.waitForSelector('.phone', { timeout: 60_000 });
await page.waitForTimeout(600);
const shot = (name) => page.screenshot({ path: `${out}/${name}.png` });
const tab = (id) => page.click(`.ph-tabs [data-tab="${id}"]`);

await shot('01-briefs');
const choice = await page.$('.ph-briefs [data-brief="brief-demo-retry"]');
if (choice) { await choice.scrollIntoViewIfNeeded(); await page.waitForTimeout(200); await choice.screenshot({ path: `${out}/02-brief-choice.png` }); await choice.$eval('.brief-expand', (b) => b.click()); await page.waitForTimeout(250); await choice.screenshot({ path: `${out}/02c-brief-choice-details.png` }); }
const updates = (await page.$$('.ph-seg [role="tab"]')).pop();
if (updates) { await updates.click(); await page.waitForTimeout(300); await shot('02b-updates'); }
await tab('plans');
await page.waitForTimeout(400);
await shot('03-plans');
const card = await page.$('.ph-board .plan-card [data-plan], .ph-board [data-plan]');
if (card) { await card.click(); await page.waitForTimeout(400); await shot('04-plan'); }
await tab('agents');
await page.waitForTimeout(400);
await shot('05-agents');
const agent = await page.$('.ph-agents [data-agent]');
if (agent) { await agent.click(); await page.waitForTimeout(1200); await shot('06-terminal'); }
await tab('chat');
await page.waitForTimeout(400);
await shot('07-chat');
await browser.close();
