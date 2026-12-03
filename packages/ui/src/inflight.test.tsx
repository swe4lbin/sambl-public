// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { StepPanel } from './StepPanel';
import { PlanGraphArea } from './PlanGraphArea';
import { KnowledgePanel } from './KnowledgePanel';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';
import { SLOW_MS, WORKER_SLOW_HINT } from './inflight';
import { fetchSnapshot, postCmd } from './daemon';
import type { KnowledgeProposal, Snapshot } from './wire/snapshot';
import type { Stage } from './pipeline-model';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));

const BOOKING = 'root:c:/src/booking';

/** A postCmd answer the test releases by hand. */
function deferred() {
  let resolve!: () => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<unknown>((ok, fail) => { resolve = () => ok({}); reject = fail; });
  const answer = { promise, resolve, reject };
  unanswered.push(answer);
  return answer;
}
/** Answered after each test: an open request would hold its key in the shared store. */
const unanswered: { resolve: () => void }[] = [];

function stage(id: string, title: string, accepted = false): Stage {
  return { id, kind: 'implementor', title, spec: '', status: 'queued', done: 0, total: 0, owner: '', accepted };
}

function proposal(id: string): KnowledgeProposal {
  return {
    id, workspace_id: BOOKING, section: 'test', title: `Proposal ${id}`, body: 'Run `npm test` headless.',
    reason: 'Needed it twice.', author: { role: 'worker', agent_id: 'attempt-7' },
    source: { run_id: 'run-1' }, proposed_at: String(Date.now()), status: 'pending',
  };
}

/** The daemon's view: steps (accepted or not) and pending knowledge proposals. */
function snapshot(cursor: number, stages: Stage[], proposals: KnowledgeProposal[] = []): Snapshot {
  return {
    cursor,
    runs: [{ id: 'run-1', title: 'Plan', status: 'running', root: 'C:/src/booking', archived: false,
      pipeline: { stages: stages.map((item) => item.id) }, settings: DEFAULT_PLAN_SETTINGS }],
    stages: stages.map((item) => ({ id: item.id, run_id: 'run-1', kind: 'implementor', title: item.title, status: item.status,
      accepted: item.accepted, done_items: 0, total_items: 0, progress: 0, gate: false, proposed_by: 'human' })),
    knowledge: [], knowledge_proposals: proposals,
    workspaces: [], workspace_settings: [], agents: [], panes: [], attention: [], artifacts: [], attempts: [], messages: [],
  } as Snapshot;
}

let host: HTMLDivElement;
let root: Root;
const render = (node: React.ReactNode) => act(() => root.render(node));
/** The plan panel's Step tab for each of `ids` (one panel per step, so each can be checked). */
const steps = (...ids: string[]) => <>{ids.map((id) => <StepPanel key={id} stageId={id} paneId={null} onOpenStep={() => {}} onOpenTerminal={() => {}} onOpenChecks={() => {}} />)}</>;
const row = (id: string) => host.querySelector<HTMLElement>(`.step-panel[data-step="${id}"]`)!;
const stateWord = (id: string) => row(id).querySelector('.sp-state')!.textContent;
function buttonStarting(label: string, scope: ParentNode = host): HTMLButtonElement {
  const found = [...scope.querySelectorAll<HTMLButtonElement>('button')].find((el) => el.textContent?.trim().startsWith(label));
  if (!found) throw new Error(`Missing button: ${label}`);
  return found;
}
const click = (el: HTMLElement) => act(() => { el.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
async function settle() {
  await act(async () => { for (let i = 0; i < 8; i++) await Promise.resolve(); });
}

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  vi.mocked(fetchSnapshot).mockReset().mockReturnValue(new Promise(() => {}));
  usePool.setState({
    core: new PanePoolCore(), runId: 'run-1', view: 'orch', conn: 'live', connReason: null, snapshotCursor: -1,
    runs: [{ id: 'run-1', title: 'Plan', root: 'C:/src/booking', attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS }],
    stages: [stage('st-1', 'Build feature')], runStages: {}, attempts: [], agents: [], attention: [], messages: [],
    stageStatusErrors: {}, commandError: null, inflight: {}, pausePending: {},
    knowledge: [], knowledgeProposals: [], knowledgeErrors: {}, knowledgeWorkspace: null,
  });
});

afterEach(async () => {
  for (const answer of unanswered.splice(0)) answer.resolve();
  await settle();
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
});

describe('step commands in flight', () => {
  it('Approve reads Approving… and is disabled, the step reads approved at once, then settles from the snapshot', async () => {
    const answer = deferred();
    vi.mocked(postCmd).mockReturnValueOnce(answer.promise);
    render(steps('st-1'));
    expect(stateWord('st-1')).toBe('Needs approval');

    click(buttonStarting('Approve', row('st-1')));
    const approving = buttonStarting('Approving…', row('st-1'));
    expect(approving.disabled).toBe(true);
    expect(approving.getAttribute('aria-busy')).toBe('true');
    expect(approving.querySelector('.busy-spin')).not.toBeNull();
    expect(row('st-1').getAttribute('aria-busy')).toBe('true');
    expect(stateWord('st-1')).toBe('Approved, starting…');
    // The truth is still the snapshot: the step is not accepted yet.
    expect(usePool.getState().stages[0].accepted).toBe(false);
    // A second click while in flight sends nothing.
    click(approving);
    void usePool.getState().stageAccept('st-1');
    expect(postCmd).toHaveBeenCalledTimes(1);

    vi.mocked(fetchSnapshot).mockResolvedValueOnce(snapshot(2, [stage('st-1', 'Build feature', true)]));
    answer.resolve();
    await settle();
    expect(fetchSnapshot).toHaveBeenCalled();
    expect(usePool.getState().inflight).toEqual({});
    expect(stateWord('st-1')).toBe('Queued');
    expect(row('st-1').getAttribute('aria-busy')).toBeNull();
  });

  it('a refused approve reverts to Needs approval with the error beside the step', async () => {
    const answer = deferred();
    vi.mocked(postCmd).mockReturnValueOnce(answer.promise);
    render(steps('st-1'));
    click(buttonStarting('Approve', row('st-1')));
    expect(stateWord('st-1')).toBe('Approved, starting…');

    answer.reject(new Error('stage st-1 is not proposed'));
    await settle();
    expect(stateWord('st-1')).toBe('Needs approval');
    expect(row('st-1').querySelector('.p-command-error[role="alert"]')?.textContent).toContain('stage st-1 is not proposed');
    expect(buttonStarting('Approve', row('st-1')).disabled).toBe(false);
    expect(row('st-1').getAttribute('aria-busy')).toBeNull();
    // Inline only: not the global toast.
    expect(usePool.getState().commandError).toBeNull();
  });

  it('says Sambl is busy once a command takes longer than the threshold', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    vi.mocked(postCmd).mockReturnValueOnce(deferred().promise);
    render(steps('st-1'));
    click(buttonStarting('Approve', row('st-1')));
    act(() => { vi.advanceTimersByTime(SLOW_MS - 100); });
    expect(row('st-1').querySelector('.slow-hint')).toBeNull();
    act(() => { vi.advanceTimersByTime(200); });
    expect(row('st-1').querySelector('.slow-hint[role="status"]')?.textContent).toBe(WORKER_SLOW_HINT);
  });

  it('Mark done and Remove show their own pending labels', async () => {
    usePool.setState({ stages: [{ ...stage('st-1', 'Build feature', true), status: 'running' }, stage('st-2', 'Docs')] });
    vi.mocked(postCmd).mockReturnValue(deferred().promise);
    render(steps('st-1', 'st-2'));
    click(buttonStarting('Mark done', row('st-1')));
    expect(buttonStarting('Marking done…', row('st-1')).disabled).toBe(true);
    await act(async () => { void usePool.getState().stageRemove('st-2'); });
    expect(usePool.getState().inflight['stage:st-2:remove']?.label).toBe('Removing…');
    expect(row('st-2').getAttribute('aria-busy')).toBe('true');
  });

  it('Approve all approves one step after another and counts them', async () => {
    usePool.setState({ stages: [stage('st-1', 'One'), stage('st-2', 'Two'), stage('st-3', 'Three')] });
    const answers = [deferred(), deferred(), deferred()];
    for (const answer of answers) vi.mocked(postCmd).mockReturnValueOnce(answer.promise);
    // Approve all sits at the graph's side.
    render(<>
      <PlanGraphArea selectedId={null} paneOf={{}} focusId={null} onSelect={() => {}} onPick={() => {}} jumpRequest={0} />
      {steps('st-1', 'st-2', 'st-3')}
    </>);

    click(buttonStarting('Approve all (3)'));
    const all = () => buttonStarting('Approving');
    expect(all().textContent).toBe('Approving 1 of 3…');
    expect(all().disabled).toBe(true);
    expect(stateWord('st-1')).toBe('Approved, starting…');
    expect(stateWord('st-2')).toBe('Approval queued');
    expect(buttonStarting('Approve', row('st-2')).disabled).toBe(true);
    expect(postCmd).toHaveBeenCalledTimes(1);

    answers[0].resolve();
    await settle();
    expect(all().textContent).toBe('Approving 2 of 3…');
    expect(stateWord('st-2')).toBe('Approved, starting…');
    expect(stateWord('st-3')).toBe('Approval queued');

    answers[1].reject(new Error('dispatch failed'));
    await settle();
    expect(all().textContent).toBe('Approving 3 of 3…');
    expect(stateWord('st-2')).toBe('Needs approval');
    expect(row('st-2').querySelector('.p-command-error')?.textContent).toContain('dispatch failed');

    answers[2].resolve();
    await settle();
    expect(usePool.getState().inflight['run:run-1:accept-all']).toBeUndefined();
    expect(vi.mocked(postCmd).mock.calls.map(([, params]) => (params as { stage_id: string }).stage_id)).toEqual(['st-1', 'st-2', 'st-3']);
  });
});

describe('knowledge proposals in flight', () => {
  beforeEach(() => {
    usePool.getState().applySnapshot(snapshot(1, [stage('st-1', 'Build feature')], [proposal('kp-1'), proposal('kp-2')]));
    usePool.getState().openKnowledge(BOOKING);
  });
  const card = (id: string) => host.querySelector<HTMLElement>(`[data-proposal="${id}"]`);

  it('Accept reads Accepting…, holds the card, and the snapshot removes it', async () => {
    const answer = deferred();
    vi.mocked(postCmd).mockReturnValueOnce(answer.promise);
    render(<KnowledgePanel />);
    click(buttonStarting('Accept', card('kp-1')!));

    const accepting = buttonStarting('Accepting…', card('kp-1')!);
    expect(accepting.disabled).toBe(true);
    expect(accepting.getAttribute('aria-busy')).toBe('true');
    expect(card('kp-1')!.getAttribute('aria-busy')).toBe('true');
    expect(card('kp-1')!.dataset.pending).toBe('accept');
    expect(card('kp-1')!.querySelector('.kn-pending-note')?.textContent).toBe('Accepting…');
    expect([...card('kp-1')!.querySelectorAll('button')].filter((el) => el.closest('.kn-actions')).every((el) => el.disabled)).toBe(true);
    // The other proposal stays usable.
    expect(buttonStarting('Accept', card('kp-2')!).disabled).toBe(false);

    vi.mocked(fetchSnapshot).mockResolvedValueOnce(snapshot(2, [stage('st-1', 'Build feature')], [proposal('kp-2')]));
    answer.resolve();
    await settle();
    expect(card('kp-1')).toBeNull();
    expect(usePool.getState().inflight).toEqual({});
  });

  it('Reject reads Rejecting…; a refusal clears it and shows the reason on the card', async () => {
    const answer = deferred();
    vi.mocked(postCmd).mockReturnValueOnce(answer.promise);
    render(<KnowledgePanel />);
    click(buttonStarting('Reject', card('kp-1')!));
    act(() => { card('kp-1')!.querySelector('form')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })); });

    expect(buttonStarting('Rejecting…', card('kp-1')!).disabled).toBe(true);
    expect(card('kp-1')!.dataset.pending).toBe('reject');

    answer.reject(new Error('proposal kp-1 is already resolved'));
    await settle();
    expect(card('kp-1')!.getAttribute('aria-busy')).toBeNull();
    expect(card('kp-1')!.querySelector('[role="alert"]')?.textContent).toBe('Not applied: proposal kp-1 is already resolved');
    expect(buttonStarting('Reject', card('kp-1')!).disabled).toBe(false);
  });
});
