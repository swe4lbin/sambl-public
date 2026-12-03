// New plan and the Agents search as data: workspaces newest first, why Create is off, the commands
// it sends (as `sambl plan create` + `sambl plan start`), when Start shows, the search and the
// recent terminals.
import type { HomeChat } from '@/chat/model';
import { emptyData, type SyncState } from '@/sync/types';
import { liveRecent, RECENT_KEPT, RECENT_KEY, RecentTerminals } from '@/terminal/recent';
import { memoryKv } from '@/test-utils';
import type { AppAgentCard } from '@/wire/app';
import { canStart, createCommand, createdRunId, createProblem, followUp, REQUEST_MAX, workspaceChoices, type NewPlan } from './create';
import { agent, card, planDetail, T0 } from './fixtures';
import { agentGroups, cannotResume, searchAgents, SLEEPING_LINE, wakePane } from './model';

const NOW = T0 + 12 * 60_000;

const plan = (extra: Partial<NewPlan> = {}): NewPlan => ({ kind: 'plan', title: 'Retry policy', root: 'C:/work/acme-web', request: 'Make the retries configurable', start: true, cli: 'claude', ...extra });

describe('new plan', () => {
  it('offers the workspaces newest plan first, then those with sessions only', () => {
    const cards = [
      card({ run_id: 'run-1', workspace_id: 'root:c:/work/acme-web', workspace_name: 'acme-web' }),
      card({ run_id: 'run-2', workspace_id: 'root:c:/work/shop', workspace_name: null }),
      card({ run_id: 'run-3', workspace_id: 'root:c:/work/acme-web', workspace_name: 'acme-web' }),
      card({ run_id: 'session-1', kind: 'session', workspace_id: 'root:c:/work/notes', workspace_name: 'Notes' }),
    ];
    expect(workspaceChoices(cards)).toEqual([
      { id: 'root:c:/work/acme-web', name: 'acme-web', runId: 'run-3' },
      { id: 'root:c:/work/shop', name: 'shop', runId: 'run-2' },
      { id: 'root:c:/work/notes', name: 'Notes', runId: 'session-1' },
    ]);
    expect(workspaceChoices([])).toEqual([]);
  });

  it('says why Create is off: terminal input first, then the connection, the folder, the title and the request length', () => {
    const ok = { terminal: true, live: true };
    expect(createProblem(plan(), { ...ok, terminal: false })).toMatch(/Allow terminal input/);
    expect(createProblem(plan(), { ...ok, live: false })).toBe('Not connected to this computer.');
    expect(createProblem(plan({ root: '' }), ok)).toBe('Reading the workspace…');
    expect(createProblem(plan(), { ...ok, rootError: 'no folder' })).toBe('no folder');
    expect(createProblem(plan({ title: '  ' }), ok)).toBe('Give the plan a title.');
    expect(createProblem(plan({ request: 'x'.repeat(REQUEST_MAX + 1) }), ok)).toMatch(/limit is 4000/);
    expect(createProblem(plan(), ok)).toBeNull();
    // A session's title is optional.
    expect(createProblem(plan({ kind: 'session', title: '' }), ok)).toBeNull();
  });

  it('creates the plan, then starts it with the request, or keeps the request as its notes', () => {
    expect(createCommand(plan({ title: ' Retry policy ' }))).toEqual({ kind: 'run-create', name: 'Retry policy', root: 'C:/work/acme-web', base_branches: [] });
    expect(followUp(plan({ request: ' Make the retries configurable\n' }), 'run-9')).toEqual({ kind: 'run-start', run_id: 'run-9', request: 'Make the retries configurable' });
    expect(followUp(plan({ request: '' }), 'run-9')).toEqual({ kind: 'run-start', run_id: 'run-9' });
    expect(followUp(plan({ start: false }), 'run-9')).toEqual({ kind: 'run-set-notes', run_id: 'run-9', notes: 'Make the retries configurable' });
    expect(followUp(plan({ start: false, request: ' ' }), 'run-9')).toBeNull();
    expect(createCommand(plan({ kind: 'session', title: 'Look around', cli: 'omp' }))).toEqual({ kind: 'session-create', root: 'C:/work/acme-web', title: 'Look around', agent_cli: 'omp', mode: 'worktree', panes: 1 });
    expect(followUp(plan({ kind: 'session' }), 'session-9')).toBeNull();
    expect(createdRunId({ run_id: 'run-9', seqs: [4] })).toBe('run-9');
    expect(createdRunId({ seqs: [4] })).toBeNull();
    expect(createdRunId(null)).toBeNull();
  });

  it('offers Start on a plan with no orchestrator that is not paused, done or a session', () => {
    const fresh = planDetail({ agents: [], stages: [] });
    expect(canStart(fresh)).toBe(true);
    expect(canStart(planDetail())).toBe(false);
    expect(canStart({ ...fresh, run: { ...fresh.run, paused: true } })).toBe(false);
    expect(canStart({ ...fresh, run: { ...fresh.run, status: 'done' } })).toBe(false);
    expect(canStart({ ...fresh, run: { ...fresh.run, kind: 'session' } })).toBe(false);
  });
});

function home(homeId: string, homeName: string, agents: AppAgentCard[]): HomeChat {
  const data = emptyData();
  data.reads.agents = { data: { cursor: 1, agents }, cursor: 1, etag: null, at: 1 };
  data.reads.inbox = { data: { cursor: 1, briefs: [], attention: [] }, cursor: 1, etag: null, at: 1 };
  return { homeId, homeName, state: { homeId, data } as SyncState };
}

describe('the Agents search', () => {
  const homes = [
    home('pc', 'Windows PC', [
      agent('agent-o', 'orchestrator', { title: 'orchestrator · claude', cli: 'claude' }),
      agent('agent-w', 'worker', { title: 'worker · Replace literals in case notes', cli: 'omp' }),
      agent('agent-z', 'worker', { title: 'worker · Docs pass', sleeping: true }),
    ]),
    home('mac', 'Mac mini', [agent('agent-m', 'worker', { title: 'worker · Build the iOS app', run_id: 'run-m', run_title: 'Ship the app', cli: 'claude' })]),
  ];
  const groups = agentGroups(homes, 'all', NOW);
  const ids = (query: string) => searchAgents(groups, query).flatMap((g) => g.rows.map((r) => r.agentId));

  it('finds an agent by plan title, step title, kind, CLI or home, every word, any case or accent', () => {
    expect(ids('')).toEqual(['agent-o', 'agent-w', 'agent-z', 'agent-m']);
    expect(ids('wf migration')).toEqual(['agent-o', 'agent-w', 'agent-z']);
    expect(ids('literals')).toEqual(['agent-w']);
    expect(ids('LITÉRALS case')).toEqual(['agent-w']);
    expect(ids('orchestrator')).toEqual(['agent-o']);
    expect(ids('omp')).toEqual(['agent-w']);
    expect(ids('claude')).toEqual(['agent-o', 'agent-m']);
    expect(ids('mac')).toEqual(['agent-m']);
    expect(ids('ship ios')).toEqual(['agent-m']);
    expect(ids('nothing like it')).toEqual([]);
    // Groups that lose every row go.
    expect(searchAgents(groups, 'mac').map((g) => g.title)).toEqual(['Ship the app · Mac mini']);
  });

  it('says how to wake a sleeping agent', () => {
    const z = groups[0]!.rows.find((r) => r.agentId === 'agent-z')!;
    expect([z.activity, z.line]).toEqual(['Sleeping', SLEEPING_LINE]);
    expect(SLEEPING_LINE).toMatch(/chat message/);
  });

  it('wakes a pane, or starts a new conversation in it when the daemon has none to resume', () => {
    expect(wakePane('pane-1')).toEqual({ kind: 'pane-wake', pane_id: 'pane-1' });
    expect(wakePane('pane-1', true)).toEqual({ kind: 'pane-wake', pane_id: 'pane-1', fresh: true });
    expect(cannotResume('rejected: cannot resume pane pane-1: no omp session was recorded for this pane, so there is no conversation to resume. Start a new conversation in it instead (`sambl pane wake --fresh`)')).toBe(true);
    expect(cannotResume('rejected: pane pane-1 is not asleep')).toBe(false);
    expect(cannotResume(undefined)).toBe(false);
  });
});

describe('recent terminals', () => {
  it('keeps the panes opened last, newest first, once each, on the device', async () => {
    const kv = memoryKv();
    const store = new RecentTerminals(kv);
    await store.load();
    store.opened('pc', 'pane-a', 1);
    store.opened('pc', 'pane-b', 2);
    store.opened('pc', 'pane-a', 3);
    expect(store.getState().map((r) => r.paneId)).toEqual(['pane-a', 'pane-b']);
    for (let i = 0; i < RECENT_KEPT + 3; i += 1) store.opened('mac', `pane-${i}`, 10 + i);
    expect(store.getState()).toHaveLength(RECENT_KEPT);
    await Promise.resolve();
    const again = new RecentTerminals(kv);
    await again.load();
    expect(again.getState()[0]).toEqual({ homeId: 'mac', paneId: `pane-${RECENT_KEPT + 2}`, at: 10 + RECENT_KEPT + 2 });
    expect(JSON.parse((await kv.get(RECENT_KEY))!)).toHaveLength(RECENT_KEPT);
  });

  it('shows only those whose agent is live, with its plan and, with several homes, its home', () => {
    const agents = new Map([
      ['pc', { homeName: 'Windows PC', agents: [agent('agent-o', 'orchestrator', { title: 'orchestrator · claude' }), agent('agent-z', 'worker', { title: 'worker · Docs pass', sleeping: true })] }],
      ['mac', { homeName: 'Mac mini', agents: [] }],
    ]);
    const recent = [
      { homeId: 'pc', paneId: 'pane-agent-z', at: 3 },
      { homeId: 'mac', paneId: 'pane-gone', at: 2 },
      { homeId: 'pc', paneId: 'pane-agent-o', at: 1 },
    ];
    expect(liveRecent(recent, agents)).toEqual([
      { key: 'pc|pane-agent-z', homeId: 'pc', paneId: 'pane-agent-z', title: 'worker · Docs pass', detail: 'WF Migration · Windows PC', sleeping: true },
      { key: 'pc|pane-agent-o', homeId: 'pc', paneId: 'pane-agent-o', title: 'orchestrator · claude', detail: 'WF Migration · Windows PC', sleeping: false },
    ]);
    expect(liveRecent(recent, new Map([['pc', agents.get('pc')!]]), 1).map((r) => r.detail)).toEqual(['WF Migration']);
  });
});
