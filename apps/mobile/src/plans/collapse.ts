/*
 * Collapsible workspace sections on the Plans tab (app-design, "Plans"): a
 * tap on the section head folds or unfolds it, the choice kept on the phone
 * per home and workspace (the section's key) as a JSON list of the folded
 * keys, so every section starts unfolded. A folded head still says how many
 * plans it holds and how many need the user, failed or run. Pure.
 */
import type { PlanRow } from './model';

/** Where the folded sections are kept on the phone, across restarts. */
export const PLANS_COLLAPSED_KEY = 'sambl.view.plans-collapsed';
/** Nothing folded: the first time, every section is open. */
export const NONE_COLLAPSED = '[]';

/** The folded section keys from the stored value; anything unreadable folds nothing. */
export function parseCollapsed(stored: string | null): ReadonlySet<string> {
  try {
    const list: unknown = JSON.parse(stored ?? NONE_COLLAPSED);
    return new Set(Array.isArray(list) ? list.filter((k): k is string => typeof k === 'string') : []);
  } catch {
    return new Set();
  }
}

/** The stored value with `key` folded or unfolded. Keys of sections not listed now stay (a home may be offline). */
export function toggleCollapsed(stored: string | null, key: string): string {
  const keys = new Set(parseCollapsed(stored));
  if (keys.has(key)) keys.delete(key);
  else keys.add(key);
  return JSON.stringify([...keys]);
}

export interface SummaryPart {
  text: string;
  /** Amber for needs you, red for failed; plain otherwise. */
  tone?: 'want' | 'bad';
}

const count = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;

/** A folded head's summary: "6 plans · 2 need you · 1 failed · 1 running" (sessions counted apart, zeros left out). */
export function sectionSummary(rows: readonly PlanRow[]): SummaryPart[] {
  const plans = rows.filter((r) => r.kind !== 'session').length;
  const sessions = rows.length - plans;
  const needYou = rows.filter((r) => r.mark === 'blocking').length;
  const failed = rows.filter((r) => r.mark === 'failed').length;
  const running = rows.filter((r) => r.mark === 'live').length;
  const parts: SummaryPart[] = [];
  if (plans || !sessions) parts.push({ text: count(plans, 'plan', 'plans') });
  if (sessions) parts.push({ text: count(sessions, 'session', 'sessions') });
  if (needYou) parts.push({ text: `${needYou} need${needYou === 1 ? 's' : ''} you`, tone: 'want' });
  if (failed) parts.push({ text: `${failed} failed`, tone: 'bad' });
  if (running) parts.push({ text: `${running} running` });
  return parts;
}

export const summaryText = (parts: readonly SummaryPart[]) => parts.map((p) => p.text).join(' · ');
