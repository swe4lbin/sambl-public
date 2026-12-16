/**
 * The phone layout's navigation (PhoneApp and its screens): which tab and
 * sub-screen are open, the moves between them, and the small pieces every
 * screen's header shares (back chevron, tab icons).
 */
import { create } from 'zustand';
import { usePool } from './store';
import type { PhoneTab } from './phone-model';

interface PhoneNav {
  tab: PhoneTab;
  /** The plan the Plans tab shows (its steps); null = the plan list. */
  planId: string | null;
  /** The pane whose terminal the Agents tab shows; null = the agent cards. */
  paneId: string | null;
  /**
   * The open conversation of the Chat tab (a Coordinator's role run, a plan
   * or session id); CHAT_LIST = the conversation list; null = none picked
   * yet: the workspace's Coordinator (the main chat), else the list.
   */
  chatId: string | null;
  /** The agent screen's Latest reply panel is unfolded (kept across agents while the page lives). */
  replyOpen: boolean;
}

/** chatId of the conversation list, picked with Back or the Chat tab. */
export const CHAT_LIST = '';

export const usePhone = create<PhoneNav>(() => ({ tab: 'briefs', planId: null, paneId: null, chatId: null, replyOpen: true }));

export const openTab = (tab: PhoneTab) => usePhone.setState({ tab });

/** Open a conversation (a plan's orchestrator, a session's agent) on the Chat tab. */
export const openChat = (id: string) => usePhone.setState({ tab: 'chat', chatId: id });

/** Open an agent's terminal screen on the Agents tab. */
export const openAgent = (paneId: string) => usePhone.setState({ tab: 'agents', paneId });

/** Open the Briefs tab on one plan's needs, the given brief in view. */
export function openNeeds(runId: string, briefId?: string) {
  usePool.setState(briefId ? { needsRunFilter: runId, briefFocusId: briefId } : { needsRunFilter: runId });
  openTab('briefs');
}

/** Where a plan or session row goes on the phone: its own plan and agent screens. */
export const PHONE_NAV = {
  plan: (runId: string) => {
    usePool.getState().selectRun(runId, 'orch');
    usePhone.setState({ tab: 'plans', planId: runId });
  },
  session: (sessionId: string) => {
    const state = usePool.getState();
    const agent = state.agents.find((candidate) => candidate.run_id === sessionId);
    state.selectSession(sessionId);
    if (agent) openAgent(agent.pane_id);
  },
};

/** The 40 px back chevron of a sub-screen (plan, terminal, conversation). */
export function BackButton({ label, onClick }: { label: string; onClick: () => void }) {
  return (
    <button type="button" className="ib ph-back" aria-label={label} onClick={onClick}>
      <svg className="icon" viewBox="0 0 24 24" aria-hidden="true"><path d="m14 6-6 6 6 6" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" /></svg>
    </button>
  );
}

export function TabIcon({ tab }: { tab: PhoneTab }) {
  const paths: Record<PhoneTab, string> = {
    briefs: 'M5 4h14v16l-7-4-7 4z',
    plans: 'M4 6h16M4 12h10M4 18h13',
    agents: 'M4 5h16v14H4zM8 10l3 2-3 2M13 15h4',
    chat: 'M4 5h16v11H9l-5 4z',
  };
  return <svg className="icon" viewBox="0 0 24 24" aria-hidden="true"><path d={paths[tab]} fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" /></svg>;
}
