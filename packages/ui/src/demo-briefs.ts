import type { Brief } from './wire/snapshot';

/** A small SVG "screenshot" for the demo image block: the mockup has no image files, and the demo no daemon. */
const DEMO_SHOT = 'data:image/svg+xml;utf8,' + encodeURIComponent(
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 390 240"><rect width="390" height="240" fill="#0f0f10"/><rect width="390" height="34" fill="#1a1a1c"/>'
  + '<text x="16" y="22" fill="#8a8b91" font-size="12" font-family="Consolas,monospace">localhost:5173/cart</text>'
  + '<text x="20" y="66" fill="#ececed" font-size="18" font-weight="600" font-family="Segoe UI,sans-serif">Cart</text>'
  + '<rect x="20" y="84" width="350" height="28" rx="3" fill="#18181a" stroke="#2a2a2d"/><text x="30" y="103" fill="#c9cacd" font-size="12" font-family="Segoe UI,sans-serif">Trailer 750 kg · 1 day</text><text x="360" y="103" fill="#c9cacd" font-size="12" text-anchor="end" font-family="Segoe UI,sans-serif">450 kr</text>'
  + '<rect x="20" y="120" width="350" height="28" rx="3" fill="#18181a" stroke="#2a2a2d"/><text x="30" y="139" fill="#c9cacd" font-size="12" font-family="Segoe UI,sans-serif">Insurance</text><text x="360" y="139" fill="#c9cacd" font-size="12" text-anchor="end" font-family="Segoe UI,sans-serif">79 kr</text>'
  + '<rect x="20" y="156" width="350" height="28" rx="3" fill="#18181a" stroke="#e0a84f" stroke-width="1.5"/><text x="30" y="175" fill="#e0a84f" font-size="12" font-family="Segoe UI,sans-serif">VAT 25 %</text><text x="360" y="175" fill="#e0a84f" font-size="12" text-anchor="end" font-family="Segoe UI,sans-serif">132 kr</text>'
  + '<text x="30" y="214" fill="#ececed" font-size="13" font-weight="600" font-family="Segoe UI,sans-serif">Total</text><text x="360" y="214" fill="#ececed" font-size="13" font-weight="600" text-anchor="end" font-family="Segoe UI,sans-serif">661 kr</text></svg>');

/** Demo (?demo=1) briefs: one of each kind of block and of the special kinds the daemon raises, answered locally. */
export function demoBriefs(ago: (seconds: number) => string): Brief[] {
  const base = { to: 'user', source: 'journal', status: 'open' } as const;
  return [
    {
      ...base, id: 'brief-demo-retry', run_id: 'run-214', stage_id: 'st-impl', attempt_id: 'att-demo-impl', from: 'agent-demo-impl', pane_id: 'pane-1',
      urgency: 'blocking', title: 'Keep the v1 retry cap?', answer_spec: 'choice', created_at: ago(9 * 60), updated_at: ago(9 * 60),
      blocks: [
        { type: 'markdown', text: 'The **v1 handlers** cap retries at 3. The new queue retries with backoff, so the cap is now a choice:\n\n- keep it, and match v1 exactly\n- drop it, and let backoff decide' },
        { type: 'choice', recommended: 'drop', options: [
          { id: 'keep', label: 'Keep the cap at 3', description: 'Same as v1; a few jobs fail early.' },
          { id: 'drop', label: 'Drop the cap', description: 'Backoff gives up after 30 minutes.' },
        ] },
        { type: 'diff', path: 'src/retry.ts', text: '@@ -12,7 +12,6 @@ export function retry(job: Job) {\n   const delay = backoff(job.attempts);\n-  if (job.attempts >= 3) return fail(job);\n+  if (elapsed(job) > HALF_HOUR) return fail(job);\n   return schedule(job, delay);\n }' },
      ],
    },
    {
      ...base, id: 'brief-demo-layout', run_id: 'run-215', stage_id: 'st-summary', from: 'agent-demo-cart', pane_id: 'pane-6',
      urgency: 'soon', title: 'Which totals layout?', answer_spec: 'choice', created_at: ago(4 * 60), updated_at: ago(4 * 60),
      blocks: [
        { type: 'table', columns: ['Layout', 'Rows', 'Fits 390px'], rows: [['Stacked', '6', 'yes'], ['Two columns', '3', 'no']] },
        { type: 'html', html: '<p>Pick one:</p><button onclick="sambl.answer({choice:\'stacked\'})">Stacked</button> <button onclick="sambl.answer({choice:\'columns\'})">Two columns</button>' },
        { type: 'choice', options: [{ id: 'stacked', label: 'Stacked' }, { id: 'columns', label: 'Two columns' }] },
        { type: 'text-input', label: 'Anything else?', multiline: true },
      ],
    },
    {
      ...base, id: 'brief-demo-flow', run_id: 'run-212', from: 'agent-demo-verify', urgency: 'fyi', title: 'Verify flow, for review', answer_spec: 'checklist',
      created_at: ago(30 * 60), updated_at: ago(30 * 60),
      blocks: [
        { type: 'mermaid', source: 'graph LR\n  A[Build] --> B[Unit tests]\n  B --> C{Flaky?}\n  C -- yes --> D[Retry once]\n  C -- no --> E[Report]' },
        { type: 'checklist', items: [{ id: 'retry', label: 'Retry flaky tests once', checked: true }, { id: 'report', label: 'Post a report' }] },
      ],
    },
    {
      // A stage's done report: an FYI, so an update in the drawer, never "needs you".
      ...base, id: 'brief-demo-done', run_id: 'run-213', stage_id: 'st-endpoint', from: 'daemon', kind: 'done-report', urgency: 'fyi',
      title: 'Map endpoint regressions is done', answer_spec: 'action', created_at: ago(40 * 60), updated_at: ago(40 * 60),
      blocks: [
        { type: 'markdown', text: 'Mapped 14 endpoints: 2 still return the v1 error shape (`/orders`, `/refunds`). Report in docs/endpoints.md.' },
        { type: 'text-input', label: 'Note for the orchestrator (optional)', multiline: true },
      ],
      actions: [{ id: 'follow-up', label: 'Propose follow-up' }, { id: 'ask-why', label: 'Ask why' }, { id: 'ok', label: 'OK' }],
    },
    {
      // A deploy approval: always the user's; the recommended choice first.
      ...base, id: 'brief-demo-deploy', run_id: 'run-215', from: 'agent-demo-cart-orch', kind: 'deploy', urgency: 'blocking', title: 'Deploy checkout 2.0.0-rc.3 to staging?', answer_spec: 'choice',
      created_at: ago(2 * 60), updated_at: ago(2 * 60),
      blocks: [
        { type: 'markdown', text: 'For the manual Stripe check on the release checklist. What happens:\n\n- builds rc.3 from `sambl/plan/215` (41 commits since rc.2)\n- deploys to **staging** only, not production\n- runs 3 migrations on the staging database\n- about 6 min; rc.2 stays one click away' },
        { type: 'table', columns: ['', 'Files', '+', '−'], rows: [['checkout', '58', '2 114', '391'], ['api', '12', '640', '88'], ['migrations', '3', '96', '0']] },
        { type: 'choice', recommended: 'approve', options: [{ id: 'approve', label: 'Approve deploy', description: 'Staging only; rc.2 stays one click away' }, { id: 'reject', label: 'Reject' }] },
      ],
    },
    {
      // A Claude Code permission prompt, the same one its terminal shows.
      ...base, id: 'brief-demo-permission', run_id: 'run-215', stage_id: 'st-summary', attempt_id: 'att-demo-summary', from: 'agent-demo-cart', pane_id: 'pane-6', kind: 'permission',
      urgency: 'blocking', title: 'Allow Bash: npm install date-fns-tz@3.2.0?', answer_spec: 'choice', created_at: ago(60), updated_at: ago(60),
      permission: { tool: 'Bash', rules: ['Bash(npm install:*)'] },
      blocks: [
        { type: 'markdown', text: '```\n$ npm install date-fns-tz@3.2.0\n```\nin `C:\\demo\\sambl-plans\\run-215\\checkout`' },
        { type: 'choice', recommended: 'allow', options: [{ id: 'allow', label: 'Allow once' }, { id: 'always', label: 'Always allow in this session' }, { id: 'deny', label: 'Deny' }] },
      ],
    },
    {
      // A worker's screenshot question, handed to the user by the orchestrator (the escalation trail).
      ...base, id: 'brief-demo-shot', run_id: 'run-215', stage_id: 'st-summary', attempt_id: 'att-demo-summary', from: 'agent-demo-cart', pane_id: 'pane-6',
      urgency: 'soon', title: 'Is the tax line in the right place?', answer_spec: 'choice', created_at: ago(7 * 60), updated_at: ago(3 * 60),
      escalated_at: ago(3 * 60), escalated_by: 'agent-demo-cart-orch', escalation_note: 'Layout taste, not mine to decide.',
      blocks: [
        { type: 'markdown', text: 'Rendered at 390 px with the new tax row. Code: `src/cart/summary.tsx:88`' },
        { type: 'image', artifact: DEMO_SHOT, alt: 'Cart summary at 390 px' },
        { type: 'choice', recommended: 'ok', options: [{ id: 'ok', label: 'Looks right', description: 'Tax above the total, as the mockup' }, { id: 'below', label: 'Move it below the total', description: 'Check with accounting first' }] },
      ],
    },
    {
      // Expired: the asking attempt ended.
      ...base, id: 'brief-demo-expired', run_id: 'run-212', from: 'agent-demo-verify', urgency: 'soon', title: 'Handlebars or MJML for the report?', answer_spec: 'choice',
      status: 'expired', reason: 'the asking attempt ended', created_at: ago(90 * 60), updated_at: ago(50 * 60),
      blocks: [{ type: 'choice', options: [{ id: 'hbs', label: 'Handlebars' }, { id: 'mjml', label: 'MJML' }] }],
    },
    {
      // A long review brief (long markdown, a wide diff, image, diagram, html, many choices): what the plan panel and its reading sheet must scroll.
      ...base, id: 'brief-demo-review', run_id: 'run-214', stage_id: 'st-impl', attempt_id: 'att-demo-impl', from: 'agent-demo-impl', pane_id: 'pane-1',
      urgency: 'soon', title: 'Which backoff schedule for the new retry queue?', answer_spec: 'choice', created_at: ago(5 * 60), updated_at: ago(5 * 60),
      blocks: [
        { type: 'markdown', text: [
          'The new queue replaces the v1 handlers\' fixed 3 retries with backoff. Before I wire it into **all 14 job kinds** I need the schedule; it changes how long a failing job holds its lease and how loud the alerts are.',
          '',
          '### What I measured',
          '',
          'Over the last 30 days in `jobs_v1` (staging copy, 1.2 M runs):',
          '',
          '- 2.1 % of runs failed at least once; **81 %** of those succeeded on the 2nd try',
          '- the 3rd try saved another 9 %; tries 4 and later saved under 1 %',
          '- failures cluster around the nightly import (02:00-02:20), when the database is busy',
          '- long jobs (`report.render`, `export.csv`) fail late, so a retry costs minutes',
          '',
          '### Options',
          '',
          '1. **Exponential, capped at 30 min**: 5 s, 10 s, 20 s ... gives up after 30 min. Rides out the import window.',
          '2. **Exponential, capped at 5 tries**: same delays, gives up after the 5th; faster alerts.',
          '3. **Linear 30 s**: simple and predictable; hammers the database during the import.',
          '4. **Per job kind**: long jobs get fewer tries, short ones more. Most config; best fit.',
          '5. **Keep v1**: 3 immediate retries; no change in behaviour, no gain.',
          '',
          'Alerts fire when a job gives up, so options 1 and 4 alert later than today. The dashboard in `ops/retry.md` already shows pending retries.',
          '',
          '```ts',
          'export const BACKOFF = { base: 5_000, factor: 2, jitter: 0.2, capMs: 30 * 60_000, maxTries: Infinity } as const;',
          '```',
        ].join('\n') },
        { type: 'diff', path: 'src/queue/retry-policy.ts', text: [
          '@@ -1,12 +1,38 @@',
          '-import { Job } from "../job";',
          '-',
          '-export const MAX_RETRIES = 3;',
          '-',
          '-export function shouldRetry(job: Job): boolean {',
          '-  return job.attempts < MAX_RETRIES;',
          '-}',
          '+import { Job, JobKind } from "../job";',
          '+import { clock } from "../clock";',
          '+',
          '+/** How a failed job is tried again: exponential backoff with jitter, until the cap or the deadline. */',
          '+export interface RetryPolicy { base: number; factor: number; jitter: number; capMs: number; maxTries: number }',
          '+',
          '+export const DEFAULT_POLICY: RetryPolicy = { base: 5_000, factor: 2, jitter: 0.2, capMs: 30 * 60_000, maxTries: Infinity };',
          '+',
          '+/** Long jobs fail late, so each retry costs minutes: fewer of them. */',
          '+export const POLICY_BY_KIND: Partial<Record<JobKind, Partial<RetryPolicy>>> = {',
          '+  "report.render": { maxTries: 3, base: 60_000 },',
          '+  "export.csv": { maxTries: 3, base: 60_000 },',
          '+  "mail.send": { capMs: 2 * 60 * 60_000 },',
          '+};',
          '+',
          '+export function policyFor(kind: JobKind): RetryPolicy {',
          '+  return { ...DEFAULT_POLICY, ...POLICY_BY_KIND[kind] };',
          '+}',
          '+',
          '+export function nextDelay(job: Job, policy = policyFor(job.kind)): number | null {',
          '+  if (job.attempts >= policy.maxTries) return null;',
          '+  if (clock.now() - job.firstFailedAt > policy.capMs) return null;',
          '+  const raw = policy.base * policy.factor ** (job.attempts - 1);',
          '+  const spread = raw * policy.jitter * (Math.random() * 2 - 1);',
          '+  return Math.round(raw + spread);',
          '+}',
          '+',
          '+export function shouldRetry(job: Job): boolean {',
          '+  return nextDelay(job) !== null;',
          '+}',
        ].join('\n') },
        { type: 'image', artifact: DEMO_SHOT, alt: 'Retry dashboard at 390 px' },
        { type: 'mermaid', source: 'graph TD\n  F[Job fails] --> T{Tries left?}\n  T -- yes --> D[Wait backoff]\n  D --> R[Run again]\n  R -- fails --> F\n  R -- ok --> OK[Done]\n  T -- no --> A[Give up and alert]' },
        { type: 'html', html: '<p style="font:13px sans-serif">Delays for the first 6 tries (option 1): 5 s, 10 s, 20 s, 40 s, 80 s, 160 s.</p><button onclick="sambl.answer({choice:\'cap-time\'})">Take option 1</button>' },
        { type: 'choice', recommended: 'per-kind', options: [
          { id: 'cap-time', label: 'Exponential, 30 min cap', description: 'Rides out the nightly import; alerts later' },
          { id: 'cap-tries', label: 'Exponential, 5 tries', description: 'Faster alerts; may give up during the import' },
          { id: 'linear', label: 'Linear 30 s', description: 'Simple; hammers the database at 02:00' },
          { id: 'per-kind', label: 'Per job kind', description: 'Long jobs fewer tries, short ones more' },
          { id: 'keep', label: 'Keep v1', description: '3 immediate retries, no change' },
        ] },
      ],
    },
    {
      ...base, id: 'brief-demo-old', run_id: 'run-214', from: 'agent-demo-impl', urgency: 'soon', title: 'Rename RetryQueue to JobQueue?', answer_spec: 'text',
      status: 'answered', answer: { text: 'Yes, rename it.' }, answered_by: 'device', answered_by_id: 'phone', created_at: ago(70 * 60), updated_at: ago(60 * 60),
      blocks: [{ type: 'text-input', label: 'Reply' }],
    },
  ];
}
