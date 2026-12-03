/*
 * Which briefs just arrived (docs/mobile/notifications.md): the in-app banner's source while the
 * app is open or back in front. A home's first look only learns what is open (the Inbox shows
 * those); after that, a brief that needs the user and was not open at the last look arrived.
 */
import { needsYou, URGENCY_RANK } from '@/inbox/order';
import type { Brief } from '@/wire/app';

export interface HomeOpenBriefs {
  homeId: string;
  /** The home's open briefs; null until its inbox was read (from the cache or the daemon). */
  briefs: readonly Brief[] | null;
  /** Briefs put off with "Later" on this phone: never announced. */
  snoozed?: (briefId: string) => boolean;
}

export interface Arrival {
  homeId: string;
  brief: Brief;
}

export class ArrivalTracker {
  private known = new Map<string, Set<string>>();

  /** What arrived since the last look, blocking first; forgets homes no longer listed. */
  look(homes: readonly HomeOpenBriefs[]): Arrival[] {
    const arrivals: Arrival[] = [];
    for (const home of homes) {
      if (!home.briefs) continue;
      const open = home.briefs.filter(needsYou);
      const before = this.known.get(home.homeId);
      this.known.set(home.homeId, new Set(open.map((b) => b.id)));
      if (!before) continue;
      for (const brief of open) if (!before.has(brief.id) && !home.snoozed?.(brief.id)) arrivals.push({ homeId: home.homeId, brief });
    }
    const listed = new Set(homes.map((h) => h.homeId));
    for (const id of this.known.keys()) if (!listed.has(id)) this.known.delete(id);
    return arrivals.sort((a, b) => URGENCY_RANK[a.brief.urgency] - URGENCY_RANK[b.brief.urgency]);
  }
}

/** The banner's line for what arrived: the brief itself, or how many. */
export function bannerText(arrivals: readonly Arrival[]): { text: string; detail?: string } {
  const first = arrivals[0];
  if (!first) return { text: '' };
  if (arrivals.length === 1) return { text: first.brief.title, detail: `${first.brief.from === 'daemon' ? 'Sambl' : first.brief.from} needs you` };
  const blocking = arrivals.filter((a) => a.brief.urgency === 'blocking').length;
  return { text: `${arrivals.length} new briefs need you`, detail: blocking ? `${blocking} blocking` : undefined };
}
