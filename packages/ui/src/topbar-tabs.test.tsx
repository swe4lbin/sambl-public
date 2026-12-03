// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { TopBar } from './TopBar';
import { agentGlyph } from './NeedsDrawer';
import { usePool } from './store';

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  usePool.setState({ view: 'work', conn: 'live', connReason: null, runs: [], runId: null });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('top bar view tabs', () => {
  it('keeps shortcut hints in tooltips instead of visible key chips', () => {
    act(() => root.render(<TopBar onLaunch={vi.fn()} />));
    const tabs = [...host.querySelectorAll<HTMLButtonElement>('[role="tab"]')];
    expect(tabs.map((tab) => tab.textContent)).toEqual(['Plan', 'Terminals']);
    expect(host.querySelector('.seg .kbd')).toBeNull();
    tabs.forEach((tab, index) => {
      expect([`(Ctrl+${index + 1})`, `(⌘${index + 1})`].some((hint) => tab.title.endsWith(hint))).toBe(true);
      expect([`Control+${index + 1}`, `Meta+${index + 1}`]).toContain(tab.getAttribute('aria-keyshortcuts'));
    });
  });

  it('sit right after the breadcrumb, and the plan title shows once: in the Plan header, else in the breadcrumb', () => {
    const plan = { id: 'run-1', title: 'Customer booking flow review', root: 'C:/src/booking', attention: 0, artifacts: 0, settings: usePool.getState().runs[0]?.settings ?? ({} as never) };
    usePool.setState({ runs: [plan], runId: 'run-1', view: 'orch' });
    act(() => root.render(<TopBar onLaunch={vi.fn()} terminals={3} />));
    const top = host.querySelector('.top')!;
    // The tabs come straight after the title area, before the counters.
    expect(top.querySelector('.title + .view-tabs')).not.toBeNull();
    expect(top.querySelector('.crumb-ws')?.textContent).toBe('booking');
    expect(top.querySelector('.crumb [aria-current="page"]')).toBeNull();
    expect(top.textContent).not.toContain('Customer booking flow review');
    expect(top.querySelector('.crumb-sep')).toBeNull();
    // The terminal count sits on the Terminals tab in both views (v6), not as a separate subtitle.
    const count = () => top.querySelector('.view-tabs [role="tab"]:nth-child(2) .c')?.textContent;
    expect(count()).toBe('3');
    act(() => usePool.setState({ view: 'work' }));
    expect(top.querySelector('.crumb [aria-current="page"]')?.textContent).toBe('Customer booking flow review');
    expect(count()).toBe('3');
    expect(top.querySelector('.top-sub')).toBeNull();
  });

  it('draws the live agents as letter glyphs: C for Claude Code, O for omp', () => {
    expect(agentGlyph('claude', 'orchestrator')).toBe('C');
    expect(agentGlyph(undefined, ' omp')).toBe('O');
    expect(agentGlyph(undefined, 'claude')).toBe('C');
    expect(agentGlyph(undefined, 'aider')).toBe('A');
    usePool.setState({
      agents: [
        { id: 'a1', pane_id: 'p1', run_id: 'run-1', profile: 'orchestrator · omp' },
        { id: 'a2', pane_id: 'p2', run_id: 'run-1', profile: 'claude' },
        { id: 'a3', pane_id: 'p3', run_id: 'run-1', profile: 'claude' },
      ],
      paneMeta: { p3: { kind: 'agent', historicalKinds: ['agent'], lifecycle: 'sleeping' } },
    });
    act(() => root.render(<TopBar onLaunch={vi.fn()} />));
    const counter = host.querySelector('.top .hc-agents-pill')!;
    // A sleeping agent is no live agent.
    expect([...counter.querySelectorAll('.ag')].map((glyph) => glyph.textContent)).toEqual(['O', 'C']);
    expect(counter.getAttribute('aria-label')).toMatch(/^2 agents running/);
    act(() => usePool.setState({ agents: [] }));
    expect(counter.textContent).toBe('No agents');
  });

  it('shows the daemon as a dot while it is connected, and names it otherwise', () => {
    act(() => root.render(<TopBar onLaunch={vi.fn()} />));
    const name = () => host.querySelector('.sb-daemon b')!;
    expect(name().className).toBe('sr-only');
    act(() => usePool.setState({ conn: 'offline', connReason: 'refused' }));
    expect(name().className).toBe('');
  });
});
