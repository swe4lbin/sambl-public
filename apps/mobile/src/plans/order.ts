/*
 * The plan list's order, the desktop's rule (app-design, "Plans"): the
 * Overview's Plans tab with its default display, the plan tree, which is the
 * sidebar widened. packages/ui holds the rule as overview-tree.ts
 * overviewWorkspaces (workspaces in snapshot order, finished plans folded
 * last) with runs-model.ts planTree and byActivity (a worker running now
 * first, then the latest news, subplans under their plan ranked the same
 * way, ties in snapshot order), and OverviewTree.tsx workspaceRows (active
 * plans, the workspace's sessions, then the folded done plans; sessions of
 * no plan's workspace in a last "Sessions" group).
 *
 * The iOS build ships apps/mobile alone, so the app cannot import
 * packages/ui: this file mirrors those functions on the app's plan cards and
 * imports nothing, so packages/ui/src/mobile-plan-order.test.ts runs it and
 * the desktop on one snapshot fixture and checks both give the same order.
 * Change the two together.
 */

/** What the order reads of an `/app/plans` card (AppPlanCard). */
export interface OrderCard {
  run_id: string;
  kind: string;
  workspace_id: string;
  parent?: string | null;
  paused?: boolean;
  stages_total: number;
  stages_done: number;
  stages_proposed?: number;
  attempts_running: number;
  /** Latest news, epoch ms; `null` none yet; missing from an older daemon. */
  news_at?: string | null;
  unlanded?: boolean;
}

export interface OrderedRow<T> {
  card: T;
  /** A subplan, shown under its plan. */
  nested: boolean;
}

export interface OrderedWorkspace<T> {
  /** The workspace id, or "" for the sessions of no plan's workspace. */
  key: string;
  rows: OrderedRow<T>[];
}

interface Node<T> {
  card: T;
  children: T[];
}

/** planTree: top-level plans in daemon order with their subplans; a subplan whose plan is not listed stands alone. */
function planTree<T extends OrderCard>(cards: readonly T[]): Node<T>[] {
  const ids = new Set(cards.map((c) => c.run_id));
  return cards
    .filter((c) => !c.parent || !ids.has(c.parent))
    .map((c) => ({ card: c, children: cards.filter((child) => child.parent === c.run_id && child.run_id !== c.run_id) }));
}

const newsOf = (card: OrderCard): number | undefined => {
  const at = Number(card.news_at);
  return card.news_at && Number.isFinite(at) && at > 0 ? at : undefined;
};

/**
 * byActivity: a worker running now first (an attempt created or running; the desktop counts running
 * ones, which differs only for the seconds an attempt starts), then the latest news (a plan counts its
 * subplans'); ties keep the daemon order.
 */
function byActivity<T extends OrderCard>(nodes: readonly Node<T>[]): Node<T>[] {
  const rank = <I,>(items: readonly I[], of: (item: I) => OrderCard[]): I[] => items
    .map((item, index) => {
      const all = of(item);
      const times = all.map(newsOf).filter((at): at is number => at !== undefined);
      return { item, index, running: all.some((one) => one.attempts_running > 0), at: times.length ? Math.max(...times) : undefined };
    })
    .sort((a, b) => Number(b.running) - Number(a.running) || (b.at ?? -Infinity) - (a.at ?? -Infinity) || a.index - b.index)
    .map(({ item }) => item);
  return rank(nodes, (node) => [node.card, ...node.children]).map((node) => ({ card: node.card, children: rank(node.children, (child) => [child]) }));
}

/** Accepted steps, all done or skipped (plan-status.ts finishedMember; none of them runs then). */
const finished = (c: OrderCard) => {
  const accepted = c.stages_total - (c.stages_proposed ?? 0);
  return accepted > 0 && c.stages_done >= accepted;
};

/** The desktop's status "done" (planStatus, or groupStatus with subplans). */
function isDone<T extends OrderCard>(card: T, cards: readonly T[]): boolean {
  const children = cards.filter((c) => c.parent === card.run_id && c.run_id !== card.run_id);
  const members = [card, ...children];
  if (members.some((m) => (m.stages_proposed ?? 0) > 0)) return false;
  if (!children.length) return !card.paused && finished(card);
  const accepted = (m: OrderCard) => m.stages_total - (m.stages_proposed ?? 0);
  return members.some((m) => accepted(m) > 0) && members.every((m) => accepted(m) === 0 || finished(m));
}

/** Folded with the done plans: done, and no member's changes wait to land (overviewWorkspaces `folds`, landPhase "ready"). */
function folds<T extends OrderCard>(node: Node<T>, cards: readonly T[]): boolean {
  return isDone(node.card, cards) && ![node.card, ...node.children].some((m) => !!m.unlanded && isDone(m, cards));
}

const flat = <T,>(nodes: readonly Node<T>[]): OrderedRow<T>[] =>
  nodes.flatMap(({ card, children }) => [{ card, nested: false }, ...children.map((child) => ({ card: child, nested: true }))]);

/**
 * One home's plans and sessions in the desktop's order, by workspace. Cards from a daemon that
 * does not send `news_at` keep its order (plans still nest, nothing folds).
 */
export function orderPlans<T extends OrderCard>(cards: readonly T[]): OrderedWorkspace<T>[] {
  const known = cards.some((c) => c.news_at !== undefined);
  const plans = cards.filter((c) => c.kind !== 'session');
  const sessions = cards.filter((c) => c.kind === 'session');
  const groups = new Map<string, T[]>();
  for (const plan of plans) groups.set(plan.workspace_id, [...(groups.get(plan.workspace_id) ?? []), plan]);
  const out: OrderedWorkspace<T>[] = [...groups].map(([key, group]) => {
    const tree = planTree(group);
    const nodes = known ? byActivity(tree) : tree;
    const done = known ? nodes.filter((node) => folds(node, group)) : [];
    const active = nodes.filter((node) => !done.includes(node));
    const own = sessions.filter((s) => s.workspace_id === key).map((card) => ({ card, nested: false }));
    return { key, rows: [...flat(active), ...own, ...flat(done)] };
  });
  const loose = sessions.filter((s) => !groups.has(s.workspace_id));
  if (loose.length) out.push({ key: '', rows: loose.map((card) => ({ card, nested: false })) });
  return out;
}
