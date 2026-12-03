/**
 * pool-core: UI-agnostic pane registry. View switches (status/work/orch)
 * are layout-only — this registry is never cleared by them, so terminal
 * instances keyed by paneId survive every reflow.
 */
export type PaneId = string;

export interface PaneRecord {
  id: PaneId;
  runId: string;
  title: string;
  /** insertion order; focus follows this, not DOM order */
  order: number;
}

export class PanePoolCore {
  private panes = new Map<PaneId, PaneRecord>();
  private seq = 0;
  focusedId: PaneId | null = null;

  register(id: PaneId, runId: string, title: string): PaneRecord {
    const existing = this.panes.get(id);
    if (existing) return existing;
    const rec = { id, runId, title, order: this.seq++ };
    this.panes.set(id, rec);
    if (this.focusedId === null) this.focusedId = id;
    return rec;
  }

  /**
   * Take the daemon's new title for a registered pane (a promoted session's
   * agent pane becomes `orchestrator · <cli>`), keeping its place. Returns
   * whether it changed; unknown panes are left to `register`.
   */
  retitle(id: PaneId, title: string): boolean {
    const existing = this.panes.get(id);
    if (!existing || !title || existing.title === title) return false;
    this.panes.set(id, { ...existing, title });
    return true;
  }

  remove(id: PaneId): void {
    this.panes.delete(id);
    if (this.focusedId === id) {
      const rest = this.ordered();
      this.focusedId = rest.length ? rest[0].id : null;
    }
  }

  has(id: PaneId): boolean {
    return this.panes.has(id);
  }

  /** View switches call nothing here — by design there is no `clear()`. */
  ordered(): PaneRecord[] {
    return [...this.panes.values()].sort((a, b) => a.order - b.order);
  }

  focus(id: PaneId): void {
    if (this.panes.has(id)) this.focusedId = id;
  }

  focusNext(dir: 1 | -1): void {
    const list = this.ordered();
    if (!list.length) return;
    const i = list.findIndex((p) => p.id === this.focusedId);
    const n = list[(i < 0 ? 0 : (i + dir + list.length) % list.length)];
    this.focusedId = n.id;
  }

  get size(): number {
    return this.panes.size;
  }
}

/** Platform modifier: Cmd on macOS, Ctrl elsewhere. Single choke point. */
export function isMod(e: { metaKey: boolean; ctrlKey: boolean }, platform: 'mac' | 'other' = defaultPlatform()): boolean {
  return platform === 'mac' ? e.metaKey : e.ctrlKey;
}

function defaultPlatform(): 'mac' | 'other' {
  let p = '';
  try { p = navigator.platform; } catch { /* non-DOM (tests) */ }
  return p.startsWith('Mac') ? 'mac' : 'other';
}
