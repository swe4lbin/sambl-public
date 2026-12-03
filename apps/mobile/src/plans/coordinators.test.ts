// The Coordinators on top of the Plans tab: one row per workspace Coordinator of every home, its
// workspace, awake or asleep from its pane, its unread replies and its needs-you count.
import type { HomeChat } from '@/chat/model';
import { emptyData, type SyncState } from '@/sync/types';
import type { AppAgentCard, AppConversation } from '@/wire/app';
import { agent, T0 } from './fixtures';
import { coordinatorRows } from './coordinators';

const reply = (run_id: string, at: number) => ({ side: 'agent', message: { id: `m-${run_id}`, run_id, from: 'role:coordinator', to: 'user', body: 'Two plans wait for you.', created_at: String(at) } });
const coordinator = (run_id: string, workspace: string, extra: Partial<AppConversation> = {}) =>
  ({ run_id, title: 'Coordinator', kind: 'role', recipient: 'role:coordinator', workspace_id: `root:c:/work/${workspace}`, workspace_name: workspace, last: reply(run_id, T0), ...extra }) as AppConversation;
const orchestrator = (run_id: string) => ({ run_id, title: 'Billing export', kind: 'plan', recipient: 'orchestrator', workspace_id: 'root:c:/work/acme-web' }) as AppConversation;

function home(homeId: string, homeName: string, conversations: AppConversation[], agents: AppAgentCard[] = [], seen: Record<string, number> = {}): HomeChat {
  const data = emptyData();
  data.reads.conversations = { data: { cursor: 1, conversations }, cursor: 1, etag: null, at: 1 };
  data.reads.agents = { data: { cursor: 1, agents }, cursor: 1, etag: null, at: 1 };
  data.seen = seen;
  return { homeId, homeName, state: { homeId, data, outbox: [], older: {} } as unknown as SyncState };
}

describe('the Coordinator rows', () => {
  const pc = home(
    'pc',
    'Windows PC',
    [coordinator('role-web', 'acme-web', { agent_id: 'agent-cw', working: true }), coordinator('role-shop', 'web-shop', { needs_you: 1 }), orchestrator('run-a'), coordinator('role-api', '', { workspace_name: null, workspace_id: 'root:c:/work/acme-api', agent_id: 'agent-ca' })],
    [
      agent('agent-cw', 'coordinator', { run_id: 'role-web', pane_id: 'pane-cw', activity: 'working' }),
      agent('pane-cs', 'coordinator', { run_id: 'role-shop', pane_id: 'pane-cs', sleeping: true }),
      agent('agent-ca', 'coordinator', { run_id: 'role-api', pane_id: 'pane-ca', activity: 'waiting' }),
      agent('agent-o', 'orchestrator', { run_id: 'run-a' }),
    ],
    // acme-web's newest reply is unseen; web-shop's is seen.
    { 'role-web|role:coordinator': T0 - 1, 'role-shop|role:coordinator': T0, 'role-api|role:coordinator': T0 },
  );

  it('lists one row per workspace Coordinator in the daemon order, with workspace, state, unread and needs you', () => {
    const rows = coordinatorRows([pc], 'all');
    expect(rows.map((r) => [r.runId, r.title, r.state, r.mark, r.unread, r.needsYou, r.paneId, r.sleeping])).toEqual([
      ['role-web', 'Coordinator · acme-web', 'Working', 'live', 1, 0, 'pane-cw', false],
      ['role-shop', 'Coordinator · web-shop', 'Asleep', 'offline', 0, 1, 'pane-cs', true],
      // No display name: the workspace folder.
      ['role-api', 'Coordinator · acme-api', 'Awake', 'waiting', 0, 0, 'pane-ca', false],
    ]);
    expect(rows[0]!.key).toBe('pc|role-web');
  });

  it('reads a Coordinator without a pane as asleep (a message starts it), and one with a live agent but no card as awake', () => {
    const lone = home('pc', 'Windows PC', [coordinator('role-web', 'acme-web'), coordinator('role-shop', 'web-shop', { agent_id: 'agent-cs' })]);
    const rows = coordinatorRows([lone], 'all');
    expect(rows.map((r) => [r.state, r.paneId])).toEqual([['Asleep', null], ['Awake', null]]);
  });

  it('prefers the awake pane when a Coordinator run has a sleeping one too', () => {
    const two = home('pc', 'Windows PC', [coordinator('role-web', 'acme-web', { agent_id: 'agent-new' })], [
      agent('pane-old', 'coordinator', { run_id: 'role-web', pane_id: 'pane-old', sleeping: true }),
      agent('agent-new', 'coordinator', { run_id: 'role-web', pane_id: 'pane-new' }),
    ]);
    expect(coordinatorRows([two], 'all').map((r) => [r.state, r.paneId])).toEqual([['Awake', 'pane-new']]);
  });

  it('names the home with several homes, homes in their order, and follows the home filter', () => {
    const mac = home('mac', 'Mac mini', [coordinator('role-docs', 'docs', { agent_id: 'agent-cd' })]);
    expect(coordinatorRows([pc, mac], 'all').map((r) => r.title)).toEqual([
      'Coordinator · acme-web · Windows PC',
      'Coordinator · web-shop · Windows PC',
      'Coordinator · acme-api · Windows PC',
      'Coordinator · docs · Mac mini',
    ]);
    expect(coordinatorRows([pc, mac], 'mac').map((r) => r.runId)).toEqual(['role-docs']);
    expect(coordinatorRows([pc, mac], 'gone')).toEqual([]);
  });

  it('lists nothing before the conversations read arrives', () => {
    const data = emptyData();
    expect(coordinatorRows([{ homeId: 'pc', homeName: 'Windows PC', state: { homeId: 'pc', data, outbox: [], older: {} } as unknown as SyncState }], 'all')).toEqual([]);
  });
});
