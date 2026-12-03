/**
 * scratch-model: the scratch folders of the daemon's panes (`scratch-list`,
 * read-only). Every agent pane has one as SAMBL_SCRATCH_DIR; the daemon
 * removes it once its owner ends (docs/daemon-ops.md, "Scratch").
 */
import { daemonBase, isDemo, postCmd } from './daemon';
import type { ScratchEntry, ScratchListing } from './wire/scratch_listing';

export type { ScratchEntry, ScratchListing };

/** `scratch-list` without the `%TEMP%` part. */
export async function fetchScratch(): Promise<ScratchListing> {
  if (isDemo()) return { root: '', entries: [], allowed_roots: [], log_file: '' };
  const response = (await postCmd(daemonBase(), { kind: 'scratch-list' })) as { result?: ScratchListing } | null;
  if (!response?.result || !Array.isArray(response.result.entries)) throw new Error('the daemon returned no scratch list');
  return response.result;
}

export interface ScratchRow {
  owner: string;
  kind: string;
  bytes: number | null;
  removable: boolean;
  reason: string;
  path: string;
}

/** One row per owner, biggest first; unmeasured ones last. */
export function scratchRows(listing: ScratchListing): ScratchRow[] {
  return listing.entries
    .filter((entry) => !entry.temp)
    .map((entry) => ({
      owner: entry.owner,
      kind: entry.kind,
      bytes: entry.bytes ?? null,
      removable: entry.removable ?? false,
      reason: entry.reason,
      path: entry.path,
    }))
    .sort((a, b) => (b.bytes ?? -1) - (a.bytes ?? -1) || a.owner.localeCompare(b.owner));
}

/** Measured bytes over every row. */
export function scratchTotal(rows: ScratchRow[]): number {
  return rows.reduce((sum, row) => sum + (row.bytes ?? 0), 0);
}
