// @ts-expect-error Node types are intentionally absent from the browser bundle.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import {
  KNOWLEDGE_BODY_MAX, KNOWLEDGE_TITLE_MAX, SECTION_ORDER, anchorGroups, authorLabel, draftProblem, groupBySection, isPlaceholder, kb,
  needsReviewLabel, pendingCount, pendingLanding, pendingLandingHint, pendingLandingLabel, renderedSize, reviewCommand, reviewCounts, reviewHeading, reviewOf,
  reviewSummary, secretFindings, secretWarning, sortEntries, splitList, staleness, workspaceKnowledge,
  type KnowledgeEntry, type KnowledgeProposal, type KnowledgeReview, type KnowledgeReviewItem,
} from './knowledge-model';

const DAY = 24 * 60 * 60 * 1000;
const NOW = Date.UTC(2026, 8, 28, 12);
const daysAgo = (days: number) => String(NOW - days * DAY);

function entry(id: string, extra: Partial<KnowledgeEntry> = {}): KnowledgeEntry {
  return {
    id, workspace_id: 'root:c:/src/booking', section: 'run', title: `Title ${id}`, body: `Body ${id}`,
    status: 'active', version: 1, author: { role: 'user' }, source: {},
    created_at: daysAgo(2), updated_at: daysAgo(2), verified_at: daysAgo(2), ...extra,
  };
}

function proposal(id: string, extra: Partial<KnowledgeProposal> = {}): KnowledgeProposal {
  return {
    id, workspace_id: 'root:c:/src/booking', section: 'test', title: 'T', body: 'B', reason: 'R',
    author: { role: 'worker', agent_id: 'agent-1' }, source: {}, proposed_at: daysAgo(1), status: 'pending', ...extra,
  };
}

describe('sections', () => {
  it('orders sections git, environment, setup, run, test, test-commands, risky-paths, screenshots, planning, other', () => {
    expect(SECTION_ORDER).toEqual(['git', 'environment', 'setup', 'run', 'test', 'test-commands', 'risky-paths', 'screenshots', 'planning', 'other']);
  });

  it('groups by section in that order, skipping empty sections', () => {
    const groups = groupBySection([
      entry('kn-1', { section: 'other' }), entry('kn-2', { section: 'test' }), entry('kn-3', { section: 'git' }), entry('kn-4', { section: 'test' }),
    ]);
    expect(groups.map((group) => [group.section, group.label, group.entries.map((e) => e.id)])).toEqual([
      ['git', 'Git', ['kn-3']],
      ['test', 'Test', ['kn-2', 'kn-4']],
      ['other', 'Other', ['kn-1']],
    ]);
  });

  it('sorts fresh before flagged, then verified newest first; unverified sorts like fresh', () => {
    const sorted = sortEntries([
      entry('kn-1', { verified_at: daysAgo(10) }),
      entry('kn-2', { verified_at: daysAgo(1), stale: { reason: 'moved', at: daysAgo(1), by: { role: 'user' } } }),
      entry('kn-3', { verified_at: daysAgo(3) }),
      entry('kn-4', { verified_at: daysAgo(45) }),
    ]);
    expect(sorted.map((e) => e.id)).toEqual(['kn-3', 'kn-1', 'kn-4', 'kn-2']);
  });

  it('sorts entries needing review after fresh ones and before flagged ones', () => {
    const needsReview = { run_id: 'run-9', plan_title: 'Admin docs', review_id: 'kr-1', since: daysAgo(1) };
    const sorted = sortEntries([
      entry('kn-1', { verified_at: daysAgo(10), stale: { reason: 'moved', at: daysAgo(1), by: { role: 'user' } } }),
      entry('kn-2', { verified_at: daysAgo(1), needs_review: needsReview }),
      entry('kn-3', { verified_at: daysAgo(45) }),
      entry('kn-4', { verified_at: daysAgo(5), needs_review: needsReview }),
      entry('kn-5', { verified_at: daysAgo(2), needs_review: needsReview, stale: { reason: 'gone', at: daysAgo(1), by: { role: 'user' } } }),
      entry('kn-6', { verified_at: daysAgo(3) }),
    ]);
    expect(sorted.map((e) => e.id)).toEqual(['kn-6', 'kn-3', 'kn-2', 'kn-4', 'kn-5', 'kn-1']);
  });
});

describe('knowledge in step with the base branch', () => {
  const runs = [{ id: 'run-221', title: 'Admin API' }];
  const origin = { run_id: 'run-221', repo: '', commit: '4f2c9a1e7b3d' };

  it('marks an entry pending landing until its origin plan lands', () => {
    expect(pendingLanding(entry('kn-1'))).toBe(false);
    expect(pendingLanding(entry('kn-1', { origin }))).toBe(true);
    expect(pendingLanding(entry('kn-1', { origin: { ...origin, landed_at: daysAgo(1) } }))).toBe(false);
    expect(pendingLandingLabel(entry('kn-1', { origin }), runs)).toBe('Pending landing · from Admin API');
    expect(pendingLandingLabel(entry('kn-1', { origin: { ...origin, run_id: 'run-9' } }), runs)).toBe('Pending landing · from run-9');
    expect(pendingLandingLabel(entry('kn-1', { origin: { ...origin, landed_at: daysAgo(1) } }), runs)).toBeNull();
    expect(pendingLandingLabel(entry('kn-1'), runs)).toBeNull();
  });

  it('explains who sees a pending entry, and what other plans see meanwhile', () => {
    expect(pendingLandingHint(entry('kn-1', { origin }), runs))
      .toBe('Proposed on the plan branch of “Admin API” (commit 4f2c9a1): only that plan and its subplans see it until the plan lands. Other plans do not see it yet.');
    expect(pendingLandingHint(entry('kn-1', { origin, landed_version: entry('kn-1', { version: 2 }) }), runs)).toContain('Other plans see v2 meanwhile.');
    expect(pendingLandingHint(entry('kn-1'), runs)).toBeNull();
  });

  it('labels entries a landing review left unreviewed', () => {
    expect(needsReviewLabel(entry('kn-1', { needs_review: { run_id: 'run-9', plan_title: 'Admin docs', review_id: 'kr-1', since: daysAgo(1) } })))
      .toBe('Needs review since Admin docs');
    expect(needsReviewLabel(entry('kn-1'))).toBeNull();
  });

  it('groups declared links as CLI, settings, commands, skipping empty kinds', () => {
    expect(anchorGroups(undefined)).toEqual([]);
    expect(anchorGroups({ commands: ['pnpm shots'], cli: ['sambl plan edit'], settings: [] })).toEqual([
      { kind: 'cli', label: 'CLI', values: ['sambl plan edit'] },
      { kind: 'commands', label: 'Commands', values: ['pnpm shots'] },
    ]);
  });
});

describe('knowledge reviews', () => {
  const item = (id: string, extra: Partial<KnowledgeReviewItem> = {}): KnowledgeReviewItem => ({
    entry_id: id, group: 'read', section: 'run', title: `Title ${id}`, version: 1, ...extra,
  });
  const review = (extra: Partial<KnowledgeReview> = {}): KnowledgeReview => ({
    id: 'kr-1', workspace_id: 'root:c:/src/booking', run_id: 'run-7', plan_title: 'Dev script', opened_at: daysAgo(1), commits: [],
    items: [item('kn-1', { group: 're-verify', matched: ['path local-dev/dev.cjs'] }), item('kn-2', { group: 're-verify' }), item('kn-3'), item('kn-4'), item('kn-5')],
    ...extra,
  });

  it('counts groups while open', () => {
    expect(reviewCounts(review())).toEqual({ reVerify: 2, read: 3, planScoped: 0, promoted: 0, unchanged: 0, reVerified: 0, updated: 0, retired: 0, unreviewed: 0 });
    expect(reviewSummary(review())).toBe('Open · 2 to re-verify · 3 to read');
    expect(reviewSummary(review({ items: [item('kn-3')] }))).toBe('Open · 1 to read');
    expect(reviewSummary(review({ items: [] }))).toBe('Open · nothing to review');
  });

  it('counts outcomes once closed, leaving out zeros', () => {
    const closed = review({
      closed_at: daysAgo(0.5),
      items: [
        item('kn-1', { group: 're-verify', outcome: 're-verified' }), item('kn-2', { group: 're-verify', outcome: 'updated' }),
        item('kn-3', { outcome: 'unchanged' }), item('kn-4', { outcome: 'unchanged' }), item('kn-5', { outcome: 'retired' }),
        item('kn-6', { outcome: 'unreviewed' }), item('kn-7', { outcome: 'unreviewed' }), item('kn-8', { outcome: 'unreviewed' }),
      ],
    });
    expect(reviewCounts(closed)).toEqual({ reVerify: 2, read: 6, planScoped: 0, promoted: 0, unchanged: 2, reVerified: 1, updated: 1, retired: 1, unreviewed: 3 });
    expect(reviewSummary(closed)).toBe('2 unchanged · 1 re-verified · 1 updated · 1 retired · 3 unreviewed');
    expect(reviewSummary(review({ closed_at: daysAgo(0.5), items: [item('kn-3', { outcome: 'unchanged' })] }))).toBe('1 unchanged');
  });

  it('heads the review by its trigger and names the orchestrator command', () => {
    expect(reviewHeading(review())).toBe('Knowledge review after landing');
    expect(reviewHeading(review({ trigger: 'landing' }))).toBe('Knowledge review after landing');
    expect(reviewHeading(review({ trigger: 'final-verification' }))).toBe('Knowledge review after final verification');
    expect(reviewCommand('run-7')).toBe('sambl workspace knowledge review --run run-7');
  });

  it("finds a plan's latest review", () => {
    const reviews = [review({ id: 'kr-1', opened_at: daysAgo(3) }), review({ id: 'kr-4', opened_at: daysAgo(1) }), review({ id: 'kr-2', run_id: 'run-8' })];
    expect(reviewOf(reviews, 'run-7')?.id).toBe('kr-4');
    expect(reviewOf(reviews, 'run-8')?.id).toBe('kr-2');
    expect(reviewOf(reviews, 'run-9')).toBeUndefined();
  });
});

describe('staleness', () => {
  it('flags an entry marked stale, with its reason', () => {
    expect(staleness(entry('kn-1', { stale: { reason: 'dev.cjs moved', at: daysAgo(1), by: { role: 'worker', agent_id: 'a' } } }), NOW))
      .toEqual({ kind: 'flagged', label: 'stale', reason: 'dev.cjs moved' });
  });

  it('labels entries not verified for more than 30 days as unverified', () => {
    expect(staleness(entry('kn-1', { verified_at: daysAgo(41) }), NOW)).toEqual({ kind: 'unverified', label: 'unverified 41 days', days: 41 });
    expect(staleness(entry('kn-1', { verified_at: daysAgo(30) }), NOW)).toBeNull();
    expect(staleness(entry('kn-1', { verified_at: new Date(NOW - 5 * DAY).toISOString() }), NOW)).toBeNull();
  });
});

describe('workspace knowledge', () => {
  it('splits a workspace into active, retired and pending (oldest proposal first)', () => {
    const knowledge = [entry('kn-1'), entry('kn-2', { status: 'retired' }), entry('kn-3', { workspace_id: 'root:c:/other' })];
    const proposals = [proposal('kp-2', { proposed_at: daysAgo(1) }), proposal('kp-1', { proposed_at: daysAgo(3) }), proposal('kp-3', { workspace_id: 'root:c:/other' }), proposal('kp-4', { status: 'rejected' })];
    const split = workspaceKnowledge(knowledge, proposals, 'root:c:/src/booking');
    expect(split.active.map((e) => e.id)).toEqual(['kn-1']);
    expect(split.retired.map((e) => e.id)).toEqual(['kn-2']);
    expect(split.pending.map((p) => p.id)).toEqual(['kp-1', 'kp-2']);
    expect(pendingCount(proposals, 'root:c:/src/booking')).toBe(2);
    expect(pendingCount(proposals, 'root:c:/nothing')).toBe(0);
  });

  it('labels authors by role and agent', () => {
    expect(authorLabel({ role: 'worker', agent_id: 'attempt-46468' })).toBe('worker attempt-46468');
    expect(authorLabel({ role: 'user' })).toBe('user');
    expect(authorLabel({ role: 'orchestrator' })).toBe('orchestrator');
    expect(authorLabel({ role: 'role', agent_id: 'agent-9', role_id: 'role:coordinator' })).toBe('role:coordinator');
  });

  it('approximates the worker block: active non-planning entries only', () => {
    expect(renderedSize([])).toBe(0);
    const one = renderedSize([entry('kn-1')]);
    expect(one).toBeGreaterThan('- [kn-1] Title kn-1: Body kn-1'.length);
    expect(renderedSize([entry('kn-1'), entry('kn-2', { section: 'planning' }), entry('kn-3', { status: 'retired' })])).toBe(one);
    expect(renderedSize([entry('kn-1', { body: 'x'.repeat(1000) })]) - one).toBe(1000 - 'Body kn-1'.length);
    expect(kb(4100)).toBe('4.1');
    expect(kb(6000)).toBe('6');
    expect(kb(0)).toBe('0');
  });

  it('checks the limits', () => {
    expect(draftProblem({ title: '', body: '' })).toContain('title is required');
    expect(draftProblem({ title: 'x'.repeat(KNOWLEDGE_TITLE_MAX), body: 'y'.repeat(KNOWLEDGE_BODY_MAX) })).toBeNull();
    expect(draftProblem({ title: 'x'.repeat(KNOWLEDGE_TITLE_MAX + 1), body: '' })).toContain('100');
    expect(draftProblem({ title: 't', body: 'y'.repeat(KNOWLEDGE_BODY_MAX + 1) })).toContain('1500');
    expect(draftProblem({ title: 't', body: '  ' })).toContain('body is required');
    expect(splitList('a, b\nc,,')).toEqual(['a', 'b', 'c']);
  });
});

describe('secretFindings', () => {
  const fixture = JSON.parse(readFileSync('src/knowledge-secrets.fixture.json', 'utf8') as string) as {
    refused: { text: string; label: string }[];
    allowed: string[];
  };

  it.each(fixture.refused.map((c) => [c.text, c.label] as const))('refuses %j as %s', (text, label) => {
    expect(secretFindings(text)).toContain(label);
  });

  it.each(fixture.allowed.map((text) => [text] as const))('allows %j', (text) => {
    expect(secretFindings(text)).toEqual([]);
  });

  it('allows saying where a password lives', () => {
    expect(secretFindings('password is in .env.local (DB_PASSWORD)')).toEqual([]);
  });

  it('labels each kind once, in scan order', () => {
    expect(secretFindings('-----BEGIN RSA PRIVATE KEY----- x -----END RSA PRIVATE KEY-----')).toEqual(['private key']);
    expect(secretFindings('postgres://admin:hunter22@localhost:5432/db')).toEqual(['URL with credentials']);
    expect(secretFindings('DB_CONNECTION_STRING=Server=x;Password=y')).toEqual(['connection string']);
    expect(secretFindings('jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl')).toEqual(['JWT']);
  });

  it('reports each kind once and words the warning like the daemon', () => {
    const findings = secretFindings('DB_PASSWORD=hunter22 ADMIN_PASSWORD=hunter23 token ghp_FAKEfakeFAKEfakeFAKEfakeFAKEfake0000');
    expect(findings).toEqual(['API token', 'password']);
    expect(secretWarning(findings)).toBe('Looks like it contains a secret (API token, password). Describe where it lives (file and variable name, vault item) instead of its value.');
    expect(secretWarning([])).toBeNull();
  });

  it('treats short values and placeholders as no secret', () => {
    expect(secretFindings('PASSWORD=abc12')).toEqual([]);
    expect(secretFindings('PASSWORD=abc123')).toEqual(['password']);
    for (const value of ['$X', '${X}', '%X%', '<x', '{X}', '***', '...', 'changeme', 'my-example', 'PLACEHOLDER']) expect(isPlaceholder(value)).toBe(true);
    expect(isPlaceholder('hunter22')).toBe(false);
  });
});
