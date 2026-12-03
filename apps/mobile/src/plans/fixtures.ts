// A plan as the app API answers it, for the Plans tests. Not a test file itself; only tests import it.
import type { AppAgentCard, AppPlanCard, AppPlanDetail, Brief, Check, Stage, StageAttempt } from '@/wire/app';

export const RUN = 'run-7';
export const T0 = 1_700_000_000_000;

export const stage = (id: string, title: string, status: Stage['status'], extra: Partial<Stage> = {}): Stage =>
  ({ id, title, kind: 'implementor', status, accepted: true, gate: false, done_items: 0, total_items: 0, progress: 0, proposed_by: 'human', ...extra }) as Stage;

export const attempt = (id: string, stageId: string, extra: Partial<StageAttempt> = {}): StageAttempt =>
  ({ id, number: 1, run_id: RUN, stage_id: stageId, status: 'running', ...extra }) as StageAttempt;

export const check = (id: string, extra: Partial<Check> = {}): Check =>
  ({
    id,
    run_id: RUN,
    status: 'pass',
    purpose: 'attempt',
    commands: [{ command: 'cargo test -p handlers', dir: 'C:/work/acme-web' }],
    log_path: 'C:/work/check.log',
    started_at: String(T0),
    started_by: 'agent-w',
    timeout_secs: 600,
    ...extra,
  }) as Check;

export const brief = (id: string, title: string, extra: Partial<Brief> = {}): Brief =>
  ({ id, title, from: 'agent-w', to: 'user', urgency: 'blocking', status: 'open', answer_spec: 'choice', created_at: String(T0), updated_at: String(T0), run_id: RUN, ...extra }) as Brief;

export const agent = (id: string, role: AppAgentCard['role'], extra: Partial<AppAgentCard> = {}): AppAgentCard =>
  ({ agent_id: id, pane_id: `pane-${id}`, role, run_id: RUN, run_title: 'WF Migration', title: role, ...extra }) as AppAgentCard;

export const card = (extra: Partial<AppPlanCard> = {}): AppPlanCard =>
  ({ run_id: RUN, title: 'WF Migration', kind: 'plan', status: 'running', stages_done: 1, stages_total: 4, attempts_running: 1, needs_you: 0, workspace_id: 'C:/work/acme-web', workspace_name: 'acme-web', ...extra }) as AppPlanCard;

/**
 * Four steps: 1 done, 2 running with its worker and a blocking brief, 3 queued behind it, 4 proposed;
 * a passed check and a failed one with its output.
 */
export function planDetail(extra: Partial<AppPlanDetail> = {}): AppPlanDetail {
  return {
    cursor: 1,
    run: { id: RUN, title: 'WF Migration', status: 'running', pipeline: { stages: ['stage-1', 'stage-2', 'stage-3', 'stage-4'] } },
    stages: [
      stage('stage-1', 'Survey retry literals', 'done', { done_items: 4, total_items: 4, progress: 1 }),
      stage('stage-2', 'Replace literals in case notes', 'running', { done_items: 3, total_items: 8, progress: 0.375 }),
      stage('stage-3', 'Review handler diffs', 'queued', { kind: 'reviewer' }),
      stage('stage-4', 'Browser smoke', 'queued', { accepted: false, proposed_by: 'agent', kind: 'browser-test', spec: Array.from({ length: 20 }, (_, i) => `line ${i + 1}`).join('\n') }),
    ],
    attempts: [attempt('attempt-1', 'stage-1', { status: 'succeeded', agent_id: 'agent-s', finished_at: String(T0) }), attempt('attempt-2', 'stage-2', { agent_id: 'agent-w', started_at: String(T0) })],
    checks: [
      check('check-2', {
        stage_id: 'stage-2',
        status: 'fail',
        duration_ms: 492_000,
        finished_at: String(T0 + 492_000),
        failing_command: 'cargo test -p handlers',
        results: [{ index: 0, status: 'fail', duration_ms: 492_000, detail: 'exited with code 101' }],
        last_lines: 'running 14 tests\ntest retry::backoff_caps ... ok\ntest retry::cap_holds ... FAILED\n\nfailures:\n    retry::cap_holds\nerror: test failed, to rerun pass `-p handlers --lib`\n',
      }),
      check('check-1', { stage_id: 'stage-1', status: 'pass', duration_ms: 61_000, finished_at: String(T0 - 3_600_000), results: [{ index: 0, status: 'pass', duration_ms: 61_000 }] }),
    ],
    briefs: [brief('brief-1', 'Keep the v1 retry cap?', { stage_id: 'stage-2' })],
    agents: [agent('agent-o', 'orchestrator', { title: 'orchestrator · claude', activity: 'working', activity_since: T0 }), agent('agent-w', 'worker', { title: 'implementor · omp' })],
    ...extra,
  } as AppPlanDetail;
}
