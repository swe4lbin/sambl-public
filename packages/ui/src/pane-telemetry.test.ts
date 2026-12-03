import { describe, expect, it } from 'vitest';
import {
  mergePaneIdentity,
  paneActivityState,
  paneMatchesTerminalFilter,
  type PaneTelemetry,
} from './store';

describe('pane identity', () => {
  it('keeps an agent in its filter when a later snapshot cannot classify it', () => {
    const observed = mergePaneIdentity(undefined, 'agent');
    const previous: PaneTelemetry = { ...observed, lifecycle: 'live' };

    const afterExit: PaneTelemetry = { ...previous, ...mergePaneIdentity(previous, 'unknown'), lifecycle: 'stopped' };

    expect(afterExit.kind).toBe('agent');
    expect(afterExit.historicalKinds).toEqual(['agent']);
    expect(paneMatchesTerminalFilter(afterExit, 'agents')).toBe(true);
    expect(paneMatchesTerminalFilter(afterExit, 'terminals')).toBe(false);
    expect(paneMatchesTerminalFilter(afterExit, 'all')).toBe(true);
  });

  it('retains both kinds when durable evidence changes', () => {
    const previous: PaneTelemetry = {
      kind: 'agent',
      historicalKinds: ['agent'],
      lifecycle: 'stopped',
    };
    const reclassified: PaneTelemetry = {
      ...previous,
      ...mergePaneIdentity(previous, 'terminal'),
    };

    expect(reclassified.kind).toBe('terminal');
    expect(reclassified.historicalKinds).toEqual(['agent', 'terminal']);
    expect(paneMatchesTerminalFilter(reclassified, 'agents')).toBe(true);
    expect(paneMatchesTerminalFilter(reclassified, 'terminals')).toBe(true);
  });
});

describe('pane activity state', () => {
  const live: PaneTelemetry = { kind: 'agent', lifecycle: 'live' };

  it('uses the output threshold deterministically', () => {
    expect(paneActivityState(live, 10_000, 25_000, 15_000)).toBe('Working');
    expect(paneActivityState(live, 10_000, 25_001, 15_000)).toBe('Waiting');
  });

  it('reports stopped before considering recent output', () => {
    expect(paneActivityState({ ...live, lifecycle: 'stopped' }, 10_000, 10_001)).toBe('Stopped');
  });

  it('treats live panes without observed output as waiting', () => {
    expect(paneActivityState({ kind: 'terminal', lifecycle: 'live' }, undefined, 10_001)).toBe('Waiting');
  });

  it('takes the daemon\'s word over output this window saw', () => {
    const working: PaneTelemetry = { ...live, sessionId: 'agent-1', activity: { state: 'working', since: 1, agentId: 'agent-1' } };
    // Off screen: no output here at all, still working.
    expect(paneActivityState(working, undefined, 99_000)).toBe('Working');
    const waiting: PaneTelemetry = { ...working, activity: { state: 'waiting', since: 1, agentId: 'agent-1' } };
    // Its last redraw just arrived, but its turn ended.
    expect(paneActivityState(waiting, 99_000, 99_001)).toBe('Waiting');
    // A word about the pane's previous agent does not count.
    const stale: PaneTelemetry = { ...working, sessionId: 'agent-2' };
    expect(paneActivityState(stale, undefined, 99_000)).toBe('Waiting');
    expect(paneActivityState({ ...working, lifecycle: 'sleeping' }, undefined, 1)).toBe('Sleeping');
  });
});
