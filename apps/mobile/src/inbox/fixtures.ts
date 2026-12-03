/*
 * Briefs of every kind as the daemon sends them (packages/daemon brief_daemon.rs
 * land, release.rs/prod.rs release, `sambl brief ask` blocks), for the Inbox
 * tests. Placeholder names and SHAs only. Not a test file itself.
 */
import { brief } from '@/sync/fake-daemon';
import type { Brief } from '@/wire/app';

const at = (min: number) => String(1_700_000_000_000 + min * 60_000);

export const choiceBrief = (): Brief =>
  brief('b-choice', 'Keep the v1 retry cap?', {
    urgency: 'blocking',
    answer_spec: 'choice',
    run_id: 'run-1',
    created_at: at(1),
    blocks: [
      { type: 'markdown', text: 'Backoff **gives up** after 30 minutes.\n\n- one\n- two' },
      { type: 'choice', options: [{ id: 'keep', label: 'Keep the cap at 3', description: 'Same as v1.' }, { id: 'drop', label: 'Drop the cap', description: 'Backoff gives up after 30 minutes.' }], recommended: 'drop' },
    ],
  });

export const textBrief = (): Brief =>
  brief('b-text', 'Which plan first tomorrow?', { answer_spec: 'text', created_at: at(2), blocks: [{ type: 'text-input', label: 'Answer', multiline: true }] });

export const checklistBrief = (): Brief =>
  brief('b-check', 'Which repos get the fix?', {
    answer_spec: 'checklist',
    created_at: at(3),
    blocks: [{ type: 'checklist', items: [{ id: 'web', label: 'acme-web', checked: true }, { id: 'api', label: 'acme-api' }] }],
  });

export const approvalBrief = (kind = 'deploy'): Brief =>
  brief(`b-${kind}`, `Deploy acme-web to staging?`, {
    kind,
    urgency: 'blocking',
    answer_spec: 'choice',
    created_at: at(4),
    blocks: [
      { type: 'markdown', text: 'Runs the staging workflow.' },
      { type: 'diff', path: 'deploy.yml', text: '--- a/deploy.yml\n+++ b/deploy.yml\n@@ -1,2 +1,2 @@\n-env: dev\n+env: staging\n context' },
      { type: 'choice', options: [{ id: 'approve', label: 'Approve' }, { id: 'decline', label: 'Decline' }], recommended: 'approve' },
    ],
  });

export const permissionBrief = (): Brief =>
  brief('b-perm', 'Allow Bash: npm test?', {
    kind: 'permission',
    urgency: 'blocking',
    answer_spec: 'choice',
    created_at: at(5),
    permission: { tool: 'Bash', rules: ['Bash(npm test:*)'] },
    blocks: [
      { type: 'markdown', text: '```\nnpm test\n```' },
      { type: 'choice', options: [{ id: 'allow', label: 'Allow once' }, { id: 'always', label: 'Always allow' }, { id: 'deny', label: 'Deny' }], recommended: 'allow' },
    ],
  });

export const landBrief = (): Brief =>
  brief('b-land', 'Land Billing export into main?', {
    kind: 'land',
    from: 'daemon',
    answer_spec: 'action',
    run_id: 'run-1',
    created_at: at(6),
    blocks: [
      { type: 'table', columns: ['Repo', 'Branches', 'Commits', 'Files', 'Status'], rows: [['.', 'main ← sambl/plan/run-1', '9', '12', 'ready'], ['acme-api', 'main ← sambl/plan/run-1', '5', '3', 'ready']] },
      { type: 'markdown', text: '### Commits\n- a1b2c3d Add the cache' },
      { type: 'text-input', label: 'Question for the orchestrator (with Ask)', multiline: true },
    ],
    actions: [
      { id: 'land', label: 'Land', recommended: true, command: { kind: 'run-land', run_id: 'run-1', repos: null, expect: [{ repo: '', base_sha: '3f2a1c0aaaaaaa', plan_sha: '9b7e4d2bbbbbbb' }, { repo: 'acme-api', base_sha: '77ac010ccccccc', plan_sha: '01de55fddddddd' }] } },
      { id: 'not-yet', label: 'Not yet' },
      { id: 'ask', label: 'Ask the orchestrator' },
    ],
  });

export const releaseBrief = (): Brief =>
  brief('b-release', 'Release acme-web: push main 1111111..2222222', {
    kind: 'release',
    from: 'daemon',
    answer_spec: 'action',
    created_at: at(7),
    blocks: [{ type: 'markdown', text: '2 landed plans, 6 commits. A push runs the deploy workflow.' }],
    actions: [
      { id: 'push', label: 'Push main', recommended: true, command: { kind: 'release-push', workspace_id: 'ws-1', repo: '', base_branch: 'main', from: '1111111aaaa', to: '2222222bbbb' } },
      { id: 'not-yet', label: 'Not yet' },
    ],
  });

export const releaseShaBrief = (): Brief =>
  brief('b-release-sha', 'Release: push 1 repo', {
    kind: 'release',
    answer_spec: 'action',
    actions: [{ id: 'push', label: 'Push', command: { kind: 'release-push-sha', workspace_id: 'ws-1', steps: [{ repo: 'acme-api', release_branch: 'release', from: 'abcdef0123', sha: 'fedcba9876' }] } }, { id: 'not-yet', label: 'Not yet' }],
  });

export const credentialsBrief = (): Brief => brief('b-cred', 'Paste the staging API key', { kind: 'credentials', urgency: 'blocking', answer_spec: 'text', created_at: at(8), blocks: [{ type: 'text-input' }] });

export const ackBrief = (): Brief => brief('b-ack', 'Nightly import finished', { answer_spec: 'ack', created_at: at(9) });

export const actionsBrief = (): Brief =>
  brief('b-actions', 'Release failed: push rejected', { kind: 'release-failed', answer_spec: 'action', created_at: at(10), actions: [{ id: 'ok', label: 'Seen', recommended: true }] });

export const mediaBrief = (): Brief =>
  brief('b-media', 'Which layout?', {
    answer_spec: 'choice',
    created_at: at(11),
    blocks: [
      { type: 'markdown', text: 'Two layouts:' },
      { type: 'image', artifact: 'file:///placeholder/layout.png', alt: 'Layout A' },
      { type: 'mermaid', source: 'flowchart TD\n  A --> B' },
      { type: 'table', columns: ['Layout', 'Width'], rows: [['A', '393'], ['B', '430']] },
      { type: 'choice', options: [{ id: 'a', label: 'Layout A' }, { id: 'b', label: 'Layout B' }] },
    ],
  });

export const htmlBrief = (): Brief => brief('b-html', 'Pick a colour', { answer_spec: 'choice', blocks: [{ type: 'html', html: '<b>x</b>' }, { type: 'choice', options: [{ id: 'a', label: 'A' }] }] });
