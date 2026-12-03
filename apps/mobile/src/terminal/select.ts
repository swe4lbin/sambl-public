// Selectors and links of the terminal screen.
import type { SyncState } from '@/sync/types';
import type { AppAgentCard } from '@/wire/app';

/** The live agent in pane `paneId`, from `/app/agents`. */
export const agentByPane = (paneId: string) => (s: SyncState): AppAgentCard | null =>
  s.data.reads.agents.data?.agents.find((a) => a.pane_id === paneId) ?? null;

/** The pane of live agent `agentId` (a conversation's agent), null when it is not live. */
export const paneOfAgent = (agentId: string | null | undefined) => (s: SyncState): string | null =>
  (agentId && s.data.reads.agents.data?.agents.find((a) => a.agent_id === agentId)?.pane_id) || null;

/** The terminal screen of a pane: `/pane/<pane id>?home=<home id>` (deep link `sambl://<home>/pane/<pane id>`). */
export const terminalHref = (homeId: string, paneId: string) => ({ pathname: '/pane/[id]' as const, params: { id: paneId, home: homeId } });

/** The header's second line: role, plan, the PTY's own size, what the agent does. */
export function terminalSubtitle(agent: AppAgentCard, cols: number, rows: number): string {
  const activity = agent.sleeping ? 'Sleeping' : agent.activity === 'working' ? 'Working' : agent.activity === 'waiting' ? 'Waiting' : null;
  return [agent.role === 'coordinator' ? 'Coordinator' : agent.role, agent.run_title, `${cols}×${rows}`, activity].filter(Boolean).join(' · ');
}
