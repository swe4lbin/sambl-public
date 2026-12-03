// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { NeedsDrawer } from './NeedsDrawer';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';
import { replyTarget, usePool } from './store';
import { WAITING, type AttentionItem } from './attention-model';
import { needsYouCount } from './plan-status';
import { homeNeeds } from './home-model';
import type { SessionSummary } from './sessions-model';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(async () => { throw new Error('offline'); }),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));

const question: AttentionItem = {
  id: 'waiting-agent-1', kind: WAITING, waiting: 'question', runId: 'run-1', agentId: 'agent-1', paneId: 'pane-orch',
  label: 'I drafted three steps.\nShould I start the first one?',
};
const replied: AttentionItem = {
  id: 'waiting-agent-2', kind: WAITING, waiting: 'replied', runId: 'run-1', agentId: 'agent-2', paneId: 'pane-attempt-9',
  stageId: 'stage-2', attemptId: 'attempt-9', label: 'Done: the parser handles CRLF now.',
};
const session: SessionSummary = { id: 'session-5', title: 'Fix login', root: 'C:\\w', agentCli: 'claude', mode: 'worktree', state: 'open', cwd: 'C:\\w', archived: false };
const sessionQuestion: AttentionItem = { id: 'waiting-agent-5', kind: WAITING, waiting: 'question', runId: 'session-5', agentId: 'agent-5', paneId: 'pane-session-5', label: 'Which branch?' };

const agents = [
  { id: 'agent-1', profile: 'orchestrator', run_id: 'run-1', pane_id: 'pane-orch' },
  { id: 'agent-2', profile: 'worker', run_id: 'run-1', pane_id: 'pane-attempt-9' },
  { id: 'agent-5', profile: 'claude', run_id: 'session-5', pane_id: 'pane-session-5' },
];
const attempts = [{ id: 'attempt-9', run_id: 'run-1', stage_id: 'stage-2', status: 'running', agent_id: 'agent-2' }];
const panes = [
  { id: 'pane-orch', runId: 'run-1', title: 'orchestrator' },
  { id: 'pane-attempt-9', runId: 'run-1', title: 'worker' },
  { id: 'pane-session-5', runId: 'session-5', title: 'Fix login' },
];
const state = { agents, attempts, sessions: [session], core: { ordered: () => panes } } as unknown as Parameters<typeof replyTarget>[1];

describe('waiting items', () => {
  it('count toward needs you as Question, show but do not count as Replied', () => {
    expect(needsYouCount([], [question, replied], 'run-1')).toBe(1);
    expect(needsYouCount([], [replied], 'run-1')).toBe(0);
    const needs = homeNeeds({ plans: [{ id: 'run-1' }], stagesFor: () => [], attention: [question, replied, sessionQuestion], messages: [], attempts: [], sessions: [session] });
    expect(needs.map((item) => [item.kind, item.title])).toEqual([
      ['question', 'Orchestrator'], ['question', 'Fix login'], ['replied', 'Worker of a step'],
    ]);
  });

  it('Reply goes to the agent\'s own terminal', () => {
    expect(replyTarget(question, state)).toEqual({ kind: 'orchestrator', runId: 'run-1', paneId: 'pane-orch' });
    expect(replyTarget(replied, state)).toEqual({ kind: 'pane', runId: 'run-1', paneId: 'pane-attempt-9' });
    expect(replyTarget(sessionQuestion, state)).toEqual({ kind: 'session', runId: 'session-5', paneId: 'pane-session-5' });
    // Without a pane on the item, the agent's pane.
    expect(replyTarget({ ...replied, paneId: undefined }, state)).toEqual({ kind: 'pane', runId: 'run-1', paneId: 'pane-attempt-9' });
  });
});

describe('waiting items in the needs-you drawer', () => {
  let host: HTMLDivElement;
  let root: Root;
  beforeEach(() => {
    host = document.createElement('div');
    document.body.append(host);
    root = createRoot(host);
  });
  afterEach(() => {
    act(() => root.unmount());
    host.remove();
  });

  it('labels Question and Replied, and Reply opens the worker pane with the cursor in it', () => {
    const openPane = vi.fn();
    const selectSession = vi.fn();
    usePool.setState({ runId: 'run-1', runs: [{ id: 'run-1', title: 'Checkout', root: 'C:/repo', attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS }], conn: 'live', attention: [question, replied], sessions: [session], agents, attempts: attempts as never, openPane, selectSession });
    act(() => { usePool.setState({ needsOpen: true }); root.render(<NeedsDrawer />); });
    // The list: the question first, then the reply under Updates; the selected one's card on the right.
    const rows = [...host.querySelectorAll<HTMLElement>('.ib-row')];
    expect(rows).toHaveLength(2);
    const card = () => host.querySelector<HTMLElement>('.ib-detail .need-card')!;
    expect(card().querySelector('.need-kind')?.textContent).toBe('Question');
    // The whole excerpt, kept to its last lines by CSS (.tail) so its question shows.
    const quote = card().querySelector('.need-quote');
    expect(quote?.classList.contains('tail')).toBe(true);
    expect(quote?.querySelector('span')?.textContent).toBe('I drafted three steps. Should I start the first one?');
    act(() => rows[1].click());
    expect(card().querySelector('.need-kind')?.textContent).toBe('Replied');
    expect(card().classList.contains('replied')).toBe(true);
    const reply = [...card().querySelectorAll('button')].find((button) => button.textContent === 'Reply')!;
    act(() => reply.dispatchEvent(new MouseEvent('click', { bubbles: true })));
    expect(openPane).toHaveBeenCalledWith('pane-attempt-9');
    expect(selectSession).not.toHaveBeenCalled();
  });
});
