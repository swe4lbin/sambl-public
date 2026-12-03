// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Board } from './Board';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';
import { useVisiblePaneCount } from './WorkFilterBar';
import type { Snapshot } from './wire/snapshot';

const renders = vi.hoisted(() => new Map<string, number>());
vi.mock('./PaneView', () => ({
  PaneView: ({ id }: { id: string }) => {
    renders.set(id, (renders.get(id) ?? 0) + 1);
    return <div>{id}</div>;
  },
}));
vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: vi.fn(() => () => {}),
}));

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

let host: HTMLDivElement;
let root: Root;
let shellRenders = 0;

/** Stands in for App: it reads the visible pane count for its subtitle. */
function Shell() {
  shellRenders += 1;
  const count = useVisiblePaneCount();
  return <><span className="count">{count}</span><Board onLaunch={() => {}} /></>;
}

const snapshot = (cursor: number): Snapshot => ({
  cursor,
  runs: [{ id: 'run-1', title: 'Plan', status: 'running', root: 'C:/repo', archived: false, pipeline: { stages: [] } }],
  panes: [{ id: 'orch', run_id: 'run-1', title: 'orchestrator · omp' }, { id: 'worker', run_id: 'run-1', title: 'worker' }, { id: 'shell', run_id: 'run-1', title: 'shell' }],
  agents: [{ id: 'ag-orch', pane_id: 'orch', run_id: 'run-1', profile: 'orchestrator · omp' }, { id: 'ag-worker', pane_id: 'worker', run_id: 'run-1', profile: 'omp' }],
  attempts: [], messages: [], stages: [], artifacts: [], attention: [], workspaces: [],
} as unknown as Snapshot);

beforeEach(() => {
  renders.clear();
  shellRenders = 0;
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  usePool.setState({
    core: new PanePoolCore(), conn: 'boot', snapshotCursor: -1, view: 'work', terminalFilter: 'all', runId: null, runs: [],
    paneMeta: {}, paneOutputAt: {}, closedPanes: [], handles: {}, maximizedId: null, orchestratorPaneId: null, orchestratorSpawnPending: false,
  });
  usePool.getState().applySnapshot(snapshot(1));
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('render churn', () => {
  it('an output tick re-renders only the busy pane, an unchanged snapshot nothing', () => {
    act(() => root.render(<Shell />));
    expect(host.querySelector('.count')?.textContent).toBe('3');
    const shellBefore = shellRenders;
    const before = new Map(renders);

    act(() => usePool.getState().recordPaneOutput('worker', 50_000));
    act(() => usePool.getState().recordPaneOutput('worker', 52_000));
    expect(shellRenders).toBe(shellBefore);
    expect(renders.get('shell')).toBe(before.get('shell'));
    expect(renders.get('orch')).toBe(before.get('orch'));
    expect(renders.get('worker')! - before.get('worker')!).toBeLessThanOrEqual(2);

    const afterTicks = new Map(renders);
    act(() => usePool.getState().applySnapshot(snapshot(2)));
    expect(shellRenders).toBe(shellBefore);
    expect(renders).toEqual(afterTicks);
  });
});
