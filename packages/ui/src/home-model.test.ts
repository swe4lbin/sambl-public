import { describe, expect, it } from 'vitest';
import {
  currentStep, homeNeeds, lastActivityAt, parseTime, relativeTime,
} from './home-model';
import { needsYouCount, type NeedAttempt, type NeedMessage } from './plan-status';
import type { Stage, StageStatus } from './pipeline-model';

const stage = (id: string, status: StageStatus = 'queued', extra: Partial<Stage> = {}): Stage => ({
  id, kind: 'implementor', title: `Step ${id}`, spec: '', status, done: 0, total: 0, owner: 'omp', accepted: true, ...extra,
});
const T0 = Date.parse('2026-09-26T12:00:00Z');
/** Daemon timestamps: epoch milliseconds as a string. */
const ms = (offset: number) => String(T0 + offset);
const message = (id: string, extra: Partial<NeedMessage> = {}): NeedMessage => ({
  id, run_id: 'p1', from: 'worker-1', to: 'orchestrator', message_type: 'message', subject: `Subject ${id}`, body: '', created_at: ms(0), ...extra,
});
const attempt = (id: string, extra: Partial<NeedAttempt> = {}): NeedAttempt => ({
  id, run_id: 'p1', stage_id: 's1', status: 'running', ...extra,
});

describe('relativeTime', () => {
  const now = Date.parse('2026-09-26T12:00:00Z');
  it.each([
    [0, 'just now'],
    [9_999, 'just now'],
    [10_000, '10s ago'],
    [59_000, '59s ago'],
    [60_000, '1m ago'],
    [2 * 60_000 + 30_000, '2m ago'],
    [59 * 60_000, '59m ago'],
    [60 * 60_000, '1h ago'],
    [23 * 3_600_000, '23h ago'],
    [24 * 3_600_000, '1d ago'],
    [9 * 86_400_000, '9d ago'],
  ])('%i ms ago reads %s', (ago, text) => {
    expect(relativeTime(now - ago, now)).toBe(text);
  });

  it('reads clock skew into the future as just now', () => {
    expect(relativeTime(now + 90_000, now)).toBe('just now');
  });

  it('parses daemon timestamps and rejects missing or malformed ones', () => {
    expect(parseTime('2026-09-26T12:00:00Z')).toBe(now);
    expect(parseTime(undefined)).toBeUndefined();
    expect(parseTime(null)).toBeUndefined();
    expect(parseTime('soon')).toBeUndefined();
    expect(parseTime(String(now))).toBe(now);
  });
});
describe('homeNeeds', () => {
  const plans = [{ id: 'p1' }, { id: 'p2' }];
  const stagesByRun: Record<string, Stage[]> = {
    p1: [stage('s1', 'failed', { title: 'Build' }), stage('s2', 'queued', { accepted: false, title: 'Proposed docs' })],
    p2: [stage('s3', 'blocked', { title: 'Contract' }), stage('s4', 'running', { title: 'Sweep' })],
  };
  const needs = (input: Partial<Parameters<typeof homeNeeds>[0]> = {}) => homeNeeds({
    plans, stagesFor: (id) => stagesByRun[id] ?? [], attention: [], messages: [], attempts: [], ...input,
  });

  it('gathers every plan\'s items plus daemon items that belong to no plan, most urgent first', () => {
    const items = needs({
      attention: [{ id: 'g', label: 'Disk almost full' }, { id: 'x', label: 'Hidden plan item', runId: 'archived' }],
      attempts: [attempt('a1', { stage_id: 's1', status: 'failed', exit_reason: 'Tests failed', finished_at: ms(5_000) }), attempt('a4', { run_id: 'p2', stage_id: 's4', agent_id: 'w4' })],
      messages: [message('q', { run_id: 'p2', message_type: 'question', from: 'w4', attempt_id: 'a4', stage_id: 's4', body: 'Which endpoint first?', created_at: ms(9_000) })],
    });
    expect(items.map((item) => [item.kind, item.runId, item.title])).toEqual([
      ['question', 'p2', 'Sweep'],
      ['attention', undefined, 'Disk almost full'],
      ['blocked', 'p2', 'Contract'],
      ['failed', 'p1', 'Build'],
      ['approval', 'p1', 'Proposed docs'],
    ]);
    expect(items[0]).toMatchObject({ detail: 'Which endpoint first?', from: 'w4', at: T0 + 9_000 });
    expect(items[3]).toMatchObject({ detail: 'Tests failed', at: T0 + 5_000, stageId: 's1' });
  });

  it('lists exactly what the per-plan counts add up to, plus daemon items of no plan', () => {
    const input = {
      stagesFor: (id: string) => stagesByRun[id] ?? [],
      // One item names the blocked step's worker and so counts once with it; one belongs to a hidden plan.
      attention: [
        { id: 'g', label: 'Disk almost full' },
        { id: 'lease', label: 'w3 wants src/api.rs, held by w9', runId: 'p2' },
        { id: 'merge', label: 'merged x into main', runId: 'p1' },
        { id: 'x', label: 'Hidden plan item', runId: 'archived' },
      ],
      attempts: [attempt('a3', { run_id: 'p2', stage_id: 's3', agent_id: 'w3', status: 'created' }), attempt('a4', { run_id: 'p2', stage_id: 's4', agent_id: 'w4' })],
      messages: [
        message('q', { run_id: 'p2', message_type: 'question', from: 'w4', attempt_id: 'a4', stage_id: 's4', body: 'Which endpoint first?' }),
        message('q-blocked', { run_id: 'p2', message_type: 'question', from: 'w3', attempt_id: 'a3', stage_id: 's3', body: 'Wait for the lease?' }),
      ],
    };
    const items = needs(input);
    const perPlan = plans.map((plan) => needsYouCount(input.stagesFor(plan.id), input.attention, plan.id, input));
    expect(perPlan).toEqual([3, 2]);
    expect(items).toHaveLength(perPlan[0] + perPlan[1] + 1);
    expect(new Set(items.map((item) => item.key)).size).toBe(items.length);
    expect(items.find((item) => item.stageId === 's3')).toMatchObject({ kind: 'attention', attentionId: 'lease' });
  });

  it('is empty when nothing needs you', () => {
    expect(needs({ stagesFor: () => [stage('a', 'running'), stage('b', 'done')] })).toEqual([]);
  });
});

describe('currentStep and lastActivityAt', () => {
  it('reports the first running step with its work items and how many run beside it', () => {
    expect(currentStep([stage('a', 'done'), stage('b', 'running', { title: 'Build', done: 3, total: 8 }), stage('c', 'running')]))
      .toEqual({ title: 'Build', done: 3, total: 8, others: 1 });
    expect(currentStep([stage('a', 'done'), stage('b')])).toBeUndefined();
  });

  it('takes the newest message or attempt time of one plan', () => {
    expect(lastActivityAt('p1', [message('m', { created_at: ms(2_000) }), message('o', { run_id: 'p2', created_at: ms(9_000) })],
      [attempt('a', { started_at: ms(1_000), heartbeat_at: ms(3_000) })])).toBe(T0 + 3_000);
    expect(lastActivityAt('p3', [], [])).toBeUndefined();
  });
});
