import { useShallow } from 'zustand/react/shallow';
import { mainView, paneMatchesTerminalFilter, usePool, type TerminalFilter } from './store';
import { paneCounts } from './terminals-model';
import { capLabel } from './runs-model';

/*
 * Terminals chrome that the shell renders without the terminals chunk: the
 * filter bar and the pane count behind the toolbar subtitle. Board itself,
 * PaneView and xterm load on demand (terminals-lazy).
 */

const WORK_FILTERS: { id: TerminalFilter; label: string }[] = [
  { id: 'agents', label: 'Agents' },
  { id: 'terminals', label: 'Terminals' },
  { id: 'all', label: 'All' },
];

export function WorkFilterBar() {
  const terminalFilter = usePool((s) => s.terminalFilter);
  const setTerminalFilter = usePool((s) => s.setTerminalFilter);
  // Primitive counts: a snapshot or output tick that changes none of them re-renders nothing.
  const counts = usePool(useShallow((s): Record<TerminalFilter, number> => {
    const panes = s.core.ordered().filter((pane) => pane.runId === s.runId);
    return {
      agents: panes.filter((pane) => paneMatchesTerminalFilter(s.paneMeta[pane.id], 'agents')).length,
      terminals: panes.filter((pane) => paneMatchesTerminalFilter(s.paneMeta[pane.id], 'terminals')).length,
      all: panes.length,
    };
  }));
  // One compact line of small inline chips; the count reads as "Agents 2".
  return (
    <div className="work-filter" role="group" aria-label="Filter terminal panes">
      <span className="work-filter-label">Show</span>
      <div className="work-filter-options">
        {WORK_FILTERS.map((filter) => (
          <button
            key={filter.id}
            type="button"
            aria-pressed={terminalFilter === filter.id}
            className={terminalFilter === filter.id ? 'on' : ''}
            onClick={() => setTerminalFilter(filter.id)}
          >
            {filter.label} <span className="work-filter-count">{counts[filter.id]}</span>
          </button>
        ))}
      </div>
    </div>
  );
}

/** How many panes the current view shows; drives the toolbar subtitle and empty state. A number, so App re-renders only when it changes. */
export function useVisiblePaneCount(): number {
  return usePool((s) => visiblePaneCount(s));
}

export function visiblePaneCount(s: Pick<ReturnType<typeof usePool.getState>, 'view' | 'homeFrom' | 'core' | 'runId' | 'sessionId' | 'paneMeta' | 'terminalFilter'>): number {
  // Under the Overview: the view it opened from.
  const view = mainView(s);
  const panes = s.core.ordered().filter((pane) => pane.runId === (view === 'session' ? s.sessionId : s.runId));
  if (view === 'work') return panes.filter((p) => paneMatchesTerminalFilter(s.paneMeta[p.id], s.terminalFilter)).length;
  return panes.length;
}

/**
 * The Terminals status bar (v6): how many panes the plan has, how many are
 * awake and asleep, the machine's memory and pane budget (when the daemon
 * reports them) and the view's keys.
 */
export function TerminalsStatusBar() {
  const counts = usePool(useShallow((s) => paneCounts(s.core.ordered().filter((pane) => pane.runId === s.runId).map((pane) => s.paneMeta[pane.id]?.lifecycle))));
  const memory = usePool((s) => s.memoryLimits);
  return (
    <footer className="term-status">
      <span className="ts-panes"><span className="ts-dot" data-live={counts.live > 0 || undefined} aria-hidden="true" />{counts.panes} pane{counts.panes === 1 ? '' : 's'} · {counts.live} live{counts.asleep ? ` · ${counts.asleep} asleep` : ''}</span>
      {memory && memory.total_ram > 0 && (
        <span className="ts-memory" title="The budget every pane, check and setup command shares, and the machine's RAM">
          memory {memory.budget > 0 ? `budget ${capLabel(memory.budget)} of ${capLabel(memory.total_ram)}` : capLabel(memory.total_ram)}
        </span>
      )}
      <span className="grow" />
      <span className="ts-key"><span className="kbd">Ctrl</span><span className="kbd">1</span> Plan</span>
      <span className="ts-key"><span className="kbd">←</span><span className="kbd">→</span> panes</span>
      <span className="ts-key"><span className="kbd">⏎</span> zoom</span>
    </footer>
  );
}
