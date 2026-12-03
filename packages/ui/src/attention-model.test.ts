import { describe, expect, test } from 'vitest';
import { WAITING_EXCERPT_MAX, upsertAttention, dismissAttention, knowledgeWorkspaceOf, waitingExcerpt } from './attention-model';

describe('attention-model', () => {
  test('upsert appends new and replaces same id', () => {
    let q = upsertAttention([], { id: 'a', label: 'first' });
    expect(q).toHaveLength(1);
    q = upsertAttention(q, { id: 'b', label: 'second' });
    expect(q.map((x) => x.id)).toEqual(['a', 'b']);
    q = upsertAttention(q, { id: 'a', label: 'updated', cost: '~2m' });
    expect(q).toHaveLength(2);
    expect(q[0].label).toBe('updated');
  });

  test('dismiss removes by id and ignores unknown', () => {
    const q = [{ id: 'a', label: 'x' }];
    expect(dismissAttention(q, 'zz')).toHaveLength(1);
    expect(dismissAttention(q, 'a')).toHaveLength(0);
  });
});

describe('knowledgeWorkspaceOf', () => {
  test('pending proposals and the size warning name their workspace; other items none', () => {
    expect(knowledgeWorkspaceOf({ id: 'knowledge:root:c:/booking', kind: 'knowledge-proposals' })).toBe('root:c:/booking');
    expect(knowledgeWorkspaceOf({ id: 'knowledge-size:root:c:/booking', kind: 'knowledge-size' })).toBe('root:c:/booking');
    expect(knowledgeWorkspaceOf({ id: 'knowledge-size:root:c:/booking', kind: 'knowledge-proposals' })).toBeNull();
    expect(knowledgeWorkspaceOf({ id: 'knowledge-size:', kind: 'knowledge-size' })).toBeNull();
    expect(knowledgeWorkspaceOf({ id: 'memory-limit-a', kind: 'memory-limit' })).toBeNull();
  });
});

describe('waitingExcerpt', () => {
  test('a short TL;DR shows whole, its lines on one line', () => {
    expect(waitingExcerpt('Added CRLF support to the parser.\nShould I also migrate the old tests?'))
      .toBe('Added CRLF support to the parser. Should I also migrate the old tests?');
    expect(waitingExcerpt('…the fixtures pass.\n\nShould I land it?')).toBe('…the fixtures pass. Should I land it?');
    expect(waitingExcerpt(undefined)).toBe('');
  });

  test('a long excerpt keeps its end, the question, from a word boundary after one leading ellipsis', () => {
    const label = '…' + 'The parser now reads CRLF files and the fixtures cover both endings. '.repeat(8) + '\n\nShould I also migrate the old tests?';
    const text = waitingExcerpt(label, 120);
    expect(text.length).toBeLessThanOrEqual(120);
    expect(text).toMatch(/^…[A-Za-z]/);
    expect(text.endsWith('Should I also migrate the old tests?')).toBe(true);
    // Cut at the start only: never "…middle…".
    expect(text.indexOf('…', 1)).toBe(-1);
    expect(text.endsWith('…')).toBe(false);
    // Whole words: the text after the ellipsis starts a word of the label.
    expect(label.replace(/\s+/g, ' ')).toContain(` ${text.slice(1)}`);
    // The daemon's 300-character label fits whole at the default cap.
    expect(waitingExcerpt(label.slice(0, 300))).toBe(label.slice(0, 300).replace(/\s*\n+\s*/g, ' ').trim());
    expect(WAITING_EXCERPT_MAX).toBeGreaterThan(300);
  });

  test('one long word is cut mid-word rather than dropped', () => {
    expect(waitingExcerpt('x'.repeat(50), 10)).toBe(`…${'x'.repeat(9)}`);
  });
});
