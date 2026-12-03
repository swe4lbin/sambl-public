import type { Brief, BriefUrgency } from './wire/snapshot';
import { parseTime } from './plan-status';

/*
 * Brief routing as the notification feed sees it (daemon brief routing,
 * packages/daemon/src/briefs.rs): a worker's brief goes to its plan's
 * orchestrator first and reaches the user only once the orchestrator
 * escalates it (with a note) or leaves it open past the escalation time.
 * Several open briefs of one plan read as one grouped item in the feed;
 * a subplan's briefs group under its parent plan. Each brief in a group
 * stays answerable on its own.
 */

const URGENCY_RANK: Record<BriefUrgency, number> = { blocking: 0, soon: 1, fyi: 2 };

/** A brief the user sees: open and with the user (not with the orchestrator). */
export function briefForUser(brief: Pick<Brief, 'status' | 'to'>): boolean {
  return brief.status === 'open' && brief.to === 'user';
}

/** One feed item: a plan's open briefs (its subplans' included). */
export interface BriefGroup {
  /** The top-level plan the group belongs to; null for briefs of no plan. */
  runId: string | null;
  /** Most urgent first, then oldest. */
  briefs: Brief[];
  /** The most urgent brief's urgency. */
  urgency: BriefUrgency;
  /** When the newest brief of the group was raised (epoch ms). */
  latestAt?: number;
}

/**
 * Open briefs for the user grouped by top-level plan (`parentOf` maps a
 * subplan to its parent), most urgent group first. A group of one is still a
 * group: the feed shows it as a single brief.
 */
export function groupBriefsByPlan(briefs: readonly Brief[], parentOf: (runId: string) => string | null | undefined): BriefGroup[] {
  const groups = new Map<string, BriefGroup>();
  for (const brief of briefs) {
    if (!briefForUser(brief)) continue;
    const runId = brief.run_id ? parentOf(brief.run_id) || brief.run_id : null;
    const key = runId ?? '';
    let group = groups.get(key);
    if (!group) {
      group = { runId, briefs: [], urgency: brief.urgency };
      groups.set(key, group);
    }
    group.briefs.push(brief);
  }
  const at = (brief: Brief) => parseTime(brief.created_at) ?? 0;
  const result = [...groups.values()];
  for (const group of result) {
    group.briefs.sort((a, b) => URGENCY_RANK[a.urgency] - URGENCY_RANK[b.urgency] || at(a) - at(b));
    group.urgency = group.briefs[0].urgency;
    group.latestAt = Math.max(...group.briefs.map(at));
  }
  return result.sort((a, b) => URGENCY_RANK[a.urgency] - URGENCY_RANK[b.urgency] || (b.latestAt ?? 0) - (a.latestAt ?? 0));
}

/** "3 briefs from Checkout redesign" for a group, or the brief's own title for a group of one. */
export function briefGroupTitle(group: Pick<BriefGroup, 'briefs'>, planTitle: string | undefined): string {
  if (group.briefs.length === 1) return group.briefs[0].title;
  return planTitle ? `${group.briefs.length} briefs from ${planTitle}` : `${group.briefs.length} briefs`;
}
