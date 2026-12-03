/**
 * overview-model: pure derivations for the Overview (Home) board and its
 * header: which plans and workspaces it shows, the urgency order of cards and
 * sections (taken when the board opens, then kept while it is open), the
 * column span of each section, the live-agent count shared by the header
 * counter and the cards, and the grouping of the all-terminals view.
 */
import { effectivelyArchived, groupRunsByWorkspace, workspaceKey, type RunSummary } from './runs-model';
import type { PlanStatus } from './plan-status';

/** Workspaces the board shows: archived workspaces stay out. */
export function activeWorkspaceGroups(runs: readonly RunSummary[]): RunSummary[][] {
  return groupRunsByWorkspace([...runs]).filter((group) => !group.some((run) => run.workspaceArchived));
}

/** Plans the board and the needs-you pill read: active workspaces, archived plans (and subplans of archived parents) left out. */
export function visiblePlans(runs: readonly RunSummary[]): RunSummary[] {
  return activeWorkspaceGroups(runs).flat().filter((run) => !effectivelyArchived(run, runs));
}

/** Key shared by a workspace's sidebar row and its board section header. */
export function workspaceGroupKey(group: readonly RunSummary[]): string {
  const first = group.find((run) => !run.archived) ?? group[0];
  return workspaceKey(first.root, first.id);
}

/* ------------------------------------------------------------------ */
/* Urgency order                                                       */
/* ------------------------------------------------------------------ */

/** 0 needs you, 1 running, 2 waiting or paused, 3 ready / no steps, 4 done. */
export type UrgencyRank = 0 | 1 | 2 | 3 | 4;

const NEEDS_YOU_STATUS: ReadonlySet<PlanStatus> = new Set(['failed', 'blocked', 'needs-approval']);

/**
 * A plan card's rank: what needs the user (a question, an approval, a failed
 * or blocked step, in the plan or any of its subplans) comes first, then
 * running, then waiting or paused, then ready, then done. `status` is the
 * card's status (a parent's group status).
 */
export function planRank(card: { status: PlanStatus; needs: number }): UrgencyRank {
  if (card.needs > 0 || NEEDS_YOU_STATUS.has(card.status)) return 0;
  if (card.status === 'running') return 1;
  if (card.status === 'waiting' || card.status === 'paused') return 2;
  return card.status === 'done' ? 4 : 3;
}

/** A session card's rank: a question first, then a live agent, then idle. */
export function sessionRank(session: { live: boolean; needs: number }): UrgencyRank {
  if (session.needs > 0) return 0;
  return session.live ? 1 : 3;
}

export const SESSIONS_SECTION = 'sessions';

export interface RankedSection {
  key: string;
  items: readonly { id: string; rank: UrgencyRank }[];
}

export interface BoardOrder {
  sections: { key: string; ids: string[] }[];
  /** Cards (plan or session ids) that needed the user when the order was taken. */
  needs: ReadonlySet<string>;
}

/**
 * Sorts cards within each section by rank, then sections by their most urgent
 * card. Ties keep the given order, so the Sessions section (given first) leads
 * workspaces of equal urgency. Empty sections keep their place among the
 * calm ones (they rank after done).
 */
export function urgencyOrder(sections: readonly RankedSection[], needs: Iterable<string> = []): BoardOrder {
  const byRank = <T extends { rank: number }>(list: readonly T[]) => list
    .map((item, index) => ({ item, index }))
    .sort((a, b) => a.item.rank - b.item.rank || a.index - b.index)
    .map(({ item }) => item);
  const ranked = sections.map((section) => ({
    key: section.key,
    ids: byRank(section.items).map((item) => item.id),
    rank: Math.min(5, ...section.items.map((item) => item.rank)),
  }));
  return { sections: byRank(ranked).map(({ key, ids }) => ({ key, ids })), needs: new Set(needs) };
}

/**
 * The order the open board shows: the one taken when it opened, so nothing
 * reshuffles under the cursor. Cards and sections that appeared since are
 * added at the end of their section (and new sections at the end); ones that
 * went away are dropped. The current order decides only for new items.
 */
export function applyFrozenOrder(frozen: BoardOrder, current: BoardOrder): BoardOrder {
  const now = new Map(current.sections.map((section) => [section.key, section.ids] as const));
  const known = new Set(frozen.sections.map((section) => section.key));
  const sections = frozen.sections
    .filter((section) => now.has(section.key))
    .map((section) => {
      const ids = now.get(section.key)!;
      const live = new Set(ids);
      const kept = section.ids.filter((id) => live.has(id));
      const had = new Set(kept);
      return { key: section.key, ids: [...kept, ...ids.filter((id) => !had.has(id))] };
    });
  for (const section of current.sections) if (!known.has(section.key)) sections.push(section);
  return { sections, needs: frozen.needs };
}

/** Needs the user now but did not when the board opened: its badge is highlighted, the card stays put. */
export function freshNeed(order: BoardOrder | null, ids: readonly string[], needsNow: (id: string) => boolean): boolean {
  return !!order && ids.some((id) => needsNow(id) && !order.needs.has(id));
}

/* ------------------------------------------------------------------ */
/* Columns                                                             */
/* ------------------------------------------------------------------ */

/** Board columns by window width: 4 from 1280px, 3 from 1000px, 2 from 700px, else 1 (the CSS breakpoints). */
export function columnsFor(width: number): number {
  if (width >= 1280) return 4;
  if (width >= 1000) return 3;
  if (width >= 700) return 2;
  return 1;
}

/** Columns a section spans: one per card, at least one, at most the board's. Sections then share rows. */
export function sectionSpan(cards: number, columns: number): number {
  return Math.min(Math.max(cards, 1), Math.max(columns, 1));
}

/* ------------------------------------------------------------------ */
/* Live agents                                                         */
/* ------------------------------------------------------------------ */

export type AgentRole = 'orchestrator' | 'worker' | 'session';

export interface AgentCountInput {
  agents: readonly { id: string; run_id: string; pane_id: string }[];
  /** Pane kind and lifecycle; plain shells are not agents, sleeping and stopped panes not live. */
  paneMeta: Readonly<Record<string, { kind?: string; lifecycle?: string } | undefined>>;
  /** Plan-less sessions (their agents are session agents). */
  sessionIds: ReadonlySet<string>;
  /** Whether a live agent is its plan's orchestrator. */
  isOrchestrator: (agent: { id: string; run_id: string; pane_id: string }) => boolean;
  /** Whether a live agent waits for input (finished its turn, idle) rather than working. */
  isWaiting: (agent: { id: string; run_id: string; pane_id: string }) => boolean;
  /** Pane ids, for the asleep count. */
  paneIds: readonly string[];
}

export interface AgentCounts {
  total: number;
  orchestrators: number;
  workers: number;
  sessions: number;
  working: number;
  waiting: number;
  /** Sleeping agent panes: not counted in total. */
  asleep: number;
  /** Live agents per plan or session id. */
  byRun: ReadonlyMap<string, number>;
}

/**
 * Every live agent process: orchestrators, workers and plan-less session
 * agents. An agent whose pane sleeps or stopped does not count, and a plain
 * shell is no agent. A plan's agents that are neither its orchestrator nor
 * a session count as workers. The header counter and every card read this.
 */
export function agentCounts(input: AgentCountInput): AgentCounts {
  const byRun = new Map<string, number>();
  const counts = { orchestrators: 0, workers: 0, sessions: 0, working: 0, waiting: 0 };
  for (const agent of input.agents) {
    const meta = input.paneMeta[agent.pane_id];
    if (meta?.kind === 'terminal') continue;
    if (meta?.lifecycle === 'sleeping' || meta?.lifecycle === 'stopped') continue;
    const role: AgentRole = input.sessionIds.has(agent.run_id) ? 'session' : input.isOrchestrator(agent) ? 'orchestrator' : 'worker';
    if (role === 'orchestrator') counts.orchestrators += 1;
    else if (role === 'worker') counts.workers += 1;
    else counts.sessions += 1;
    if (input.isWaiting(agent)) counts.waiting += 1;
    else counts.working += 1;
    byRun.set(agent.run_id, (byRun.get(agent.run_id) ?? 0) + 1);
  }
  const asleep = input.paneIds.filter((id) => input.paneMeta[id]?.lifecycle === 'sleeping' && input.paneMeta[id]?.kind !== 'terminal').length;
  return { ...counts, total: counts.orchestrators + counts.workers + counts.sessions, asleep, byRun };
}

const plural = (n: number, one: string, many = one + 's') => `${n} ${n === 1 ? one : many}`;

/** "3 orchestrators · 3 workers · 1 session agent — 5 working, 2 waiting · 2 asleep" */
export function agentBreakdown(counts: AgentCounts): string {
  const roles = `${plural(counts.orchestrators, 'orchestrator')} · ${plural(counts.workers, 'worker')} · ${plural(counts.sessions, 'session agent')}`;
  return `${roles} — ${counts.working} working, ${counts.waiting} waiting${counts.asleep ? ` · ${counts.asleep} asleep` : ''}`;
}

/** Live agents of a card: the plan's own plus its subplans', so the cards add up to the header. */
export function cardAgents(counts: AgentCounts, ids: readonly string[]): number {
  return ids.reduce((sum, id) => sum + (counts.byRun.get(id) ?? 0), 0);
}

/* ------------------------------------------------------------------ */
/* All terminals                                                       */
/* ------------------------------------------------------------------ */

export interface TerminalGroup {
  kind: 'plan' | 'session';
  /** Plan or session id. */
  id: string;
  /** A subplan, listed after its parent. */
  parent?: string;
  paneIds: string[];
}

export interface TerminalSection {
  key: string;
  groups: TerminalGroup[];
  panes: number;
}

/**
 * The all-terminals view: the board's sections in the board's order, each
 * plan followed by its subplans, every one with the panes it holds
 * (orchestrator first). Groups without panes and sections without groups
 * are left out.
 */
export function terminalSections(input: {
  order: BoardOrder;
  panes: readonly { id: string; runId: string }[];
  /** A top-level plan's subplans (archived ones left out). */
  childrenOf: (planId: string) => readonly string[];
  isOrchestratorPane: (paneId: string, runId: string) => boolean;
}): TerminalSection[] {
  const byRun = new Map<string, string[]>();
  for (const pane of input.panes) {
    const list = byRun.get(pane.runId) ?? [];
    if (input.isOrchestratorPane(pane.id, pane.runId)) list.unshift(pane.id);
    else list.push(pane.id);
    byRun.set(pane.runId, list);
  }
  const out: TerminalSection[] = [];
  for (const section of input.order.sections) {
    const groups: TerminalGroup[] = [];
    const add = (group: TerminalGroup) => { if (group.paneIds.length) groups.push(group); };
    for (const id of section.ids) {
      if (section.key === SESSIONS_SECTION) {
        add({ kind: 'session', id, paneIds: byRun.get(id) ?? [] });
        continue;
      }
      add({ kind: 'plan', id, paneIds: byRun.get(id) ?? [] });
      for (const child of input.childrenOf(id)) add({ kind: 'plan', id: child, parent: id, paneIds: byRun.get(child) ?? [] });
    }
    if (groups.length) out.push({ key: section.key, groups, panes: groups.reduce((sum, group) => sum + group.paneIds.length, 0) });
  }
  return out;
}
