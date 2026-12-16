import { describe, expect, it } from 'vitest';
import { excerptMarkdown, groupInbox, paneBriefs, parseHtmlAnswer, quickReplies, recommendedAnswer, type Brief, type InboxEntry } from './briefs-model';

const brief = (extra: Partial<Brief> = {}): Brief => ({
  id: 'b1', from: 'agent-1', to: 'user', urgency: 'soon', title: 'Cache?', answer_spec: 'choice', status: 'open', source: 'journal',
  created_at: '1000', updated_at: '1000',
  blocks: [
    { type: 'choice', recommended: 'b', options: [{ id: 'a', label: 'Keep' }, { id: 'b', label: 'Drop' }] },
    { type: 'checklist', items: [{ id: 'x', label: 'X' }] },
  ],
  ...extra,
});

describe('inbox order', () => {
  it('sorts by urgency then newest first (desk-marked last of their urgency, untimed last), groups by plan, selected plan first', () => {
    const entry = (key: string, runId: string | undefined, urgency: InboxEntry['urgency'], at?: number, desk = false): InboxEntry => ({ key, runId, urgency, at, desk });
    const groups = groupInbox([
      entry('a-fyi', 'a', 'fyi', 1),
      entry('b-soon-new', 'b', 'soon', 50),
      entry('b-soon-old', 'b', 'soon', 10),
      entry('a-block', 'a', 'blocking', 40),
      entry('daemon-block', undefined, 'blocking', 30),
      entry('a-block-desk', 'a', 'blocking', 5, true),
      entry('b-untimed', 'b', 'soon'),
    ], null);
    expect(groups.map((group) => [group.runId, group.entries.map((e) => e.key)])).toEqual([
      ['a', ['a-block', 'a-block-desk', 'a-fyi']],
      [null, ['daemon-block']],
      ['b', ['b-soon-new', 'b-soon-old', 'b-untimed']],
    ]);
    // Briefs of one time keep their given order.
    expect(groupInbox([entry('x', 'a', 'soon', 7), entry('y', 'a', 'soon', 7), entry('z', 'a', 'soon', 7)], null)[0].entries.map((e) => e.key)).toEqual(['x', 'y', 'z']);
    expect(groupInbox([entry('a1', 'a', 'blocking', 1), entry('b1', 'b', 'fyi', 2)], 'b').map((group) => group.runId)).toEqual(['b', 'a']);
  });
});

describe('sandboxed html answers', () => {
  it("accepts only a well-formed answer of the brief's own options", () => {
    const b = brief();
    expect(parseHtmlAnswer({ type: 'sambl-brief-answer', answer: { choice: 'b', text: 'ok', checked: ['x'] } }, b)).toEqual({ choice: 'b', text: 'ok', checked: ['x'] });
    for (const bad of [
      null, 'b', [], { type: 'other', answer: { choice: 'b' } },
      { type: 'sambl-brief-answer' },
      { type: 'sambl-brief-answer', answer: {} },
      { type: 'sambl-brief-answer', answer: { choice: 'zzz' } },
      { type: 'sambl-brief-answer', answer: { choice: 1 } },
      { type: 'sambl-brief-answer', answer: { checked: ['nope'] } },
      { type: 'sambl-brief-answer', answer: { action: 'prune-all' } },
      { type: 'sambl-brief-answer', answer: { choice: 'b', command: { kind: 'agent-kill' } } },
      { type: 'sambl-brief-answer', answer: { choice: 'b' }, extra: true },
    ]) expect(parseHtmlAnswer(bad, b), JSON.stringify(bad)).toBeNull();
  });
});

describe('quick replies', () => {
  it('offers Your call to agents, the recommended when there is one, and the desk until marked', () => {
    expect(quickReplies(brief())).toEqual(['your-call', 'recommended', 'desk']);
    expect(recommendedAnswer(brief())).toEqual({ choice: 'b' });
    expect(quickReplies(brief({ blocks: [], answer_spec: 'text', needs_desk: true }))).toEqual(['your-call']);
    const daemonItem = brief({ source: 'attention', answer_spec: 'action', blocks: [], actions: [{ id: 'base:main', label: 'main', recommended: true, command: { kind: 'run-set-base-branch' } as never }] });
    expect(quickReplies(daemonItem)).toEqual(['recommended', 'desk']);
    expect(recommendedAnswer(daemonItem)).toEqual({ action: 'base:main' });
  });
});

describe('inbox groups by top-level plan', () => {
  it('puts subplans under their parent and keeps the selected plan (or its parent) first', () => {
    const entry = (key: string, runId: string, urgency: InboxEntry['urgency'], at: number): InboxEntry => ({ key, runId, urgency, at });
    const parentOf = (id: string) => (id === 'child' ? 'parent' : null);
    const groups = groupInbox([entry('other', 'other', 'blocking', 1), entry('kid', 'child', 'soon', 2), entry('own', 'parent', 'fyi', 3)], 'child', parentOf);
    expect(groups.map((group) => [group.runId, group.entries.map((e) => e.key)])).toEqual([['parent', ['kid', 'own']], ['other', ['other']]]);
  });
});

describe('paneBriefs', () => {
  it("lists a pane's open briefs by pane or asking agent, most urgent first, a linked dialog item once", () => {
    const agents = [{ id: 'agent-1', pane_id: 'pane-1' }];
    const list = paneBriefs([
      brief({ id: 'by-agent', urgency: 'soon' }),
      brief({ id: 'perm', from: 'agent-9', pane_id: 'pane-1', urgency: 'blocking', kind: 'permission', linked: 'dialog' }),
      brief({ id: 'dialog', from: 'daemon', source: 'attention', pane_id: 'pane-1', urgency: 'blocking', linked: 'perm' }),
      brief({ id: 'elsewhere', from: 'agent-2' }),
      brief({ id: 'with-orch', to: 'orchestrator' }),
    ], 'pane-1', agents);
    expect(list.map((b) => b.id)).toEqual(['perm', 'by-agent']);
  });
});

describe('excerptMarkdown', () => {
  it('leaves a TL;DR and paragraphs after a leading ellipsis as they are', () => {
    expect(excerptMarkdown('Done. Should I land it?')).toBe('Done. Should I land it?');
    expect(excerptMarkdown('…the tests pass.\n\nShould I land it?')).toBe('…the tests pass.\n\nShould I land it?');
  });

  it('keeps the ellipsis out of a block it would break, and reopens a code block cut at its start', () => {
    expect(excerptMarkdown('…- one\n- two\n\nWhich?')).toBe('…\n\n- one\n- two\n\nWhich?');
    expect(excerptMarkdown('…```ts\nx()\n```\n\nWhich?')).toBe('…\n\n```ts\nx()\n```\n\nWhich?');
    // The closing fence of a cut code block would otherwise open one around the question.
    expect(excerptMarkdown('…x()\n```\n\nWhich?')).toBe('…\n\n```\nx()\n```\n\nWhich?');
  });
});
