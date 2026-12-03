// StatusMark: the one status mark set (v6), its words, and the plan, step, pane and agent mappings onto it.
// @ts-expect-error Node types are intentionally absent from the browser bundle.
import { readFileSync } from 'node:fs';
import type { ReactElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { AGENT_MARK, MARK_LABEL, PEEK_MARK, SessionMark, StatusMark, planMarkKind, stepMarkKind, wordLabel, type MarkKind } from './StatusMark';
import { PlanSegments } from './Sidebar';
import { paneMark } from './terminals-model';

const html = (node: ReactElement) => renderToStaticMarkup(node);
const app = readFileSync('src/app.css', 'utf8') as string;

describe('StatusMark', () => {
  it('names its status in words: role img, aria-label and tooltip, never in the text around it', () => {
    const out = html(<StatusMark kind="failed" />);
    expect(out).toMatch(/^<span class="smark failed" data-mark="failed" role="img" aria-label="Failed" title="Failed"><svg viewBox="0 0 12 12" aria-hidden="true">/);
    expect(out).not.toContain('<title>');
    expect(html(<StatusMark kind="need" label="Blocking" title="Blocking: its step waits for you" />)).toContain('aria-label="Blocking" title="Blocking: its step waits for you"');
    for (const kind of Object.keys(MARK_LABEL) as MarkKind[]) expect(html(<StatusMark kind={kind} />)).toContain(`aria-label="${MARK_LABEL[kind]}"`);
  });

  it('draws running as a turning arc, or a still arc of its progress', () => {
    expect(html(<StatusMark kind="running" />)).toContain('class="smark running spin"');
    const still = html(<StatusMark kind="running" progress={0.5} />);
    expect(still).toContain('class="smark running"');
    const dash = /stroke-dasharray="([\d.]+) ([\d.]+)"/.exec(still)!;
    expect(Number(dash[1]) / Number(dash[2])).toBeCloseTo(0.5);
    // A plan just started still shows a sliver.
    const start = /stroke-dasharray="([\d.]+) ([\d.]+)"/.exec(html(<StatusMark kind="running" progress={0} />))!;
    expect(Number(start[1])).toBeGreaterThan(0);
  });

  it('tints only needs-you, blocked and failed; the rest stays grey with no filled colour', () => {
    const rule = (selector: string) => app.split('\n').filter((line) => line.startsWith(selector + ' {') || line.startsWith(selector + ',')).join('\n');
    expect(rule('.smark.need')).toContain('var(--want)');
    expect(rule('.smark.failed')).toContain('var(--bad)');
    for (const kind of ['queued', 'running', 'done', 'paused', 'waiting', 'asleep']) {
      expect(app.split('\n').filter((line) => line.startsWith(`.smark.${kind}`)).join('\n'), kind).not.toMatch(/--want|--bad/);
    }
    expect(app).toMatch(/\.smark \{[^}]*fill: none;/);
  });

  it('maps plans, steps, agents, panes and peeks onto the one set', () => {
    expect(['running', 'needs-approval', 'blocked', 'failed', 'paused', 'waiting', 'done', 'ready'].map((status) => planMarkKind(status as never)))
      .toEqual(['running', 'need', 'blocked', 'failed', 'paused', 'waiting', 'done', 'queued']);
    expect(['proposed', 'waiting', 'queued', 'running', 'blocked', 'done', 'failed', 'skipped'].map((tone) => stepMarkKind(tone as never)))
      .toEqual(['need', 'waiting', 'queued', 'running', 'blocked', 'done', 'failed', 'skipped']);
    expect(AGENT_MARK).toEqual({ running: 'running', starting: 'running', idle: 'queued', asleep: 'asleep', stalled: 'need', stopped: 'skipped' });
    expect(paneMark('Working')).toBe('running');
    expect(PEEK_MARK.needs).toBe('need');
    expect(PEEK_MARK.failed).toBe('failed');
    expect(wordLabel('waits on you')).toBe('Waits on you');
  });

  it('marks sessions: live and starting turn, asleep is faint, idle a quiet ring', () => {
    expect(html(<SessionMark state="live" />)).toContain('class="smark running spin session-mark" data-mark="running" role="img" aria-label="Live"');
    expect(html(<SessionMark state="sleeping" />)).toContain('aria-label="Sleeping: Wake resumes its conversation"');
    expect(html(<SessionMark state="idle" />)).toContain('data-mark="queued"');
  });
});

describe('PlanSegments', () => {
  const segs = (props: Parameters<typeof PlanSegments>[0]) => [...html(<PlanSegments {...props} />).matchAll(/<i class="([^"]*)"/g)].map((m) => m[1]);

  it('fills done in grey, running after it, and only failed steps in red', () => {
    expect(segs({ done: 2, total: 6, running: 1, failed: 1 })).toEqual(['on', 'on', 'run', 'bad', '', '']);
    expect(segs({ done: 0, total: 3 })).toEqual(['', '', '']);
    expect(segs({ done: 3, total: 3 })).toEqual(['on', 'on', 'on']);
  });

  it('keeps a running or failed step visible when a long plan compresses', () => {
    expect(segs({ done: 10, total: 20, running: 1, failed: 1 })).toEqual(['on', 'on', 'on', 'on', 'run', 'bad', '', '']);
  });
});
