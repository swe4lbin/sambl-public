import { describe, expect, it } from 'vitest';
import { briefGroupTitle, groupBriefsByPlan } from './brief-groups';
import { needsYouItems } from './plan-status';
import type { Brief } from './wire/snapshot';

const brief = (id: string, run: string, extra: Partial<Brief> = {}): Brief => ({
  id, run_id: run, from: 'agent-1', to: 'user', urgency: 'soon', title: `Brief ${id}`, answer_spec: 'ack',
  status: 'open', created_at: String(1000 + Number(id.replace(/\D/g, ''))), updated_at: '0', ...extra,
});

describe('groupBriefsByPlan', () => {
  it('groups open briefs for the user per top-level plan, subplans under their parent', () => {
    const parents: Record<string, string> = { 'run-sub': 'run-a' };
    const groups = groupBriefsByPlan([
      brief('b1', 'run-a'),
      brief('b2', 'run-sub', { urgency: 'blocking' }),
      brief('b3', 'run-b', { urgency: 'fyi' }),
      brief('b4', 'run-a', { to: 'orchestrator' }),
      brief('b5', 'run-a', { status: 'answered' }),
    ], (run) => parents[run]);
    expect(groups.map((group) => [group.runId, group.briefs.map((b) => b.id), group.urgency])).toEqual([
      ['run-a', ['b2', 'b1'], 'blocking'],
      ['run-b', ['b3'], 'fyi'],
    ]);
    expect(briefGroupTitle(groups[0], 'Checkout')).toBe('2 briefs from Checkout');
    expect(briefGroupTitle(groups[1], 'Docs')).toBe('Brief b3');
  });
});

describe('needsYouItems', () => {
  it('leaves out daemon items still with the orchestrator', () => {
    const items = needsYouItems([], [
      { id: 'waiting-agent-1', label: 'Which API?', runId: 'run-a', kind: 'waiting', waiting: 'question', stageId: 's1', withOrchestrator: true },
      { id: 'landing-conflict-run-a', label: 'Conflict', runId: 'run-a', kind: 'landing-conflict' },
    ], 'run-a');
    expect(items.map((item) => item.attentionId)).toEqual(['landing-conflict-run-a']);
  });
});
