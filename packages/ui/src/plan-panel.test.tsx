// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { loadTerminals } from './terminals-lazy';
import { OrchView, PLAN_PANEL_COLLAPSED_KEY, PLAN_PANEL_WIDTH_KEY } from './OrchView';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';
import type { Stage } from './pipeline-model';

// Counts mounts so a remounted terminal (a fresh PTY binding) fails the test.
const mounts = vi.hoisted(() => ({ count: 0 }));
vi.mock('./PaneView', async () => {
  const { useEffect } = await import('react');
  return {
    PaneView: ({ id }: { id: string }) => {
      useEffect(() => { mounts.count += 1; }, []);
      return <div data-terminal-pane={id}>Session output for {id}</div>;
    },
  };
});

const step = (id: string, patch: Partial<Stage> = {}): Stage => ({
  id, kind: 'implementor', title: `Step ${id}`, spec: `Spec for ${id}`, status: 'queued', done: 0, total: 0, owner: '', accepted: true, ...patch,
});

let host: HTMLDivElement;
let root: Root;
let narrow = false;
const listeners = new Set<() => void>();

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  window.localStorage.clear();
  mounts.count = 0;
  narrow = false;
  listeners.clear();
  window.matchMedia = vi.fn().mockImplementation((query: string) => ({
    get matches() { return query.includes('max-width: 900px') ? narrow : false; },
    media: query,
    addEventListener: (_: string, fn: () => void) => listeners.add(fn),
    removeEventListener: (_: string, fn: () => void) => listeners.delete(fn),
  }));
  const core = new PanePoolCore();
  core.register('orch', 'run-1', 'orchestrator · claude');
  usePool.setState({
    core, runId: 'run-1', conn: 'live', view: 'orch', attempts: [], messages: [], stageStatusErrors: {}, paneMeta: {}, handles: {},
    orchestratorPaneId: 'orch', orchestratorSpawnPending: false, orchestratorSpawnError: null,
    agents: [{ id: 'orch-agent', pane_id: 'orch', run_id: 'run-1', profile: 'orchestrator' }],
    runs: [{ id: 'run-1', title: 'Split plan', root: 'C:/repo', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS } }],
    stages: [step('a'), step('b', { accepted: false })],
    planSettingsOpen: false, planSettingsErrors: {}, focusStageId: null,
    stageEdit: vi.fn(), stageStatus: vi.fn(), stageAccept: vi.fn(), stageRemove: vi.fn(),
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

const render = () => act(() => root.render(<OrchView />));
const q = <T extends Element = HTMLElement>(selector: string) => host.querySelector<T>(selector);
const click = (el: Element) => act(() => { el.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
const press = (el: Element, key: string) => act(() => { el.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true })); });
const pointer = (target: EventTarget, type: string, clientX: number) => act(() => {
  target.dispatchEvent(new MouseEvent(type, { bubbles: true, cancelable: true, clientX, button: 0 }));
});
const terminal = () => q('.orch-agent #orch-panel-terminal [data-terminal-pane="orch"]');
const panel = () => q('aside.plan-panel');
const separator = () => q('[role="separator"][aria-label="Resize plan panel"]')!;

// The terminals chunk (Board, PaneView) loads on demand; preload it so renders stay synchronous.
beforeAll(() => loadTerminals());

describe('split layout', () => {
  it('puts the plan header and graph on top, the terminals on the left and the plan panel on the right', () => {
    render();
    const main = q('main.orch')!;
    // Header, graph, then the split.
    expect(main.firstElementChild?.classList.contains('orch-head')).toBe(true);
    expect(main.querySelector('.plan-graph .gnode[data-step="a"]')).not.toBeNull();
    const lower = q('.orch-lower')!;
    expect(lower.firstElementChild?.classList.contains('orch-agent')).toBe(true);
    expect([...host.querySelectorAll('.orch-tabs [role="tab"]')].map((tab) => tab.textContent)).toEqual(['Orchestrator', 'Messages0', 'Terminals0']);
    expect(q('.orch-tabs [role="tab"]')?.getAttribute('title')).toBe('Orchestrator · Claude Code');
    expect(terminal()).not.toBeNull();

    const head = q('.orch-head')!;
    expect(head.querySelector('h2')?.textContent).toBe('Split plan');
    expect(head.querySelector('.orch-status')?.textContent).toBe('Needs approval');
    expect(head.querySelector('[aria-label="Plan progress"]')).not.toBeNull();
    expect(head.querySelector('.orch-settings-summary')).not.toBeNull();
    expect(head.querySelector('[aria-label="Plan settings"]')).not.toBeNull();

    const plan = panel()!;
    expect(plan.getAttribute('aria-label')).toBe('Plan');
    expect(plan.style.width).toBe('380px');
    expect([...plan.querySelectorAll('.plan-tabs [role="tab"]')].map((tab) => tab.textContent)).toEqual(['Step', 'Checks', 'Briefs']);
    // The selected step scrolls inside the panel, never the terminal; the graph above lists the steps.
    const scroll = plan.querySelector('.plan-panel-scroll')!;
    expect(scroll.querySelector('.step-panel')).not.toBeNull();
    expect(q('.plan-graph .gnode[data-step="a"]')).not.toBeNull();
    // Add step sits at the end of the graph; its form opens in the Step tab.
    expect(q('.plan-graph .gnode.gadd')).not.toBeNull();
    expect(q('.orch-agent')?.contains(scroll)).toBe(false);
  });

  it('opens plan settings over the plan panel, not over the terminal', () => {
    render();
    click(q('.orch-head [aria-label="Plan settings"]')!);
    const settings = q('.plan-settings')!;
    expect(settings.parentElement).toBe(panel());
    expect(q('.orch-agent')?.contains(settings)).toBe(false);
    expect(q('main.orch')?.classList.contains('has-panel')).toBe(true);
    expect(terminal()).not.toBeNull();
  });
});

describe('plan panel resize and collapse', () => {
  it('resizes from its left edge within 300 to 560px and keeps the width in localStorage', () => {
    render();
    expect(separator().getAttribute('aria-valuenow')).toBe('380');

    pointer(separator(), 'pointerdown', 1000);
    pointer(window, 'pointermove', 900);
    expect(panel()!.style.width).toBe('480px');
    expect(q('main.orch')?.classList.contains('plan-resizing')).toBe(true);
    pointer(window, 'pointerup', 900);
    expect(window.localStorage.getItem(PLAN_PANEL_WIDTH_KEY)).toBe('480');
    expect(q('main.orch')?.classList.contains('plan-resizing')).toBe(false);

    pointer(separator(), 'pointerdown', 1000);
    pointer(window, 'pointermove', 100);
    pointer(window, 'pointerup', 100);
    expect(panel()!.style.width).toBe('560px');
    pointer(separator(), 'pointerdown', 500);
    pointer(window, 'pointermove', 1400);
    pointer(window, 'pointerup', 1400);
    expect(panel()!.style.width).toBe('300px');
    expect(window.localStorage.getItem(PLAN_PANEL_WIDTH_KEY)).toBe('300');

    // Keyboard: arrows step the width, Home/End jump to the limits.
    press(separator(), 'ArrowLeft');
    expect(panel()!.style.width).toBe('320px');
    press(separator(), 'End');
    expect(window.localStorage.getItem(PLAN_PANEL_WIDTH_KEY)).toBe('560');
    act(() => { separator().dispatchEvent(new MouseEvent('dblclick', { bubbles: true })); });
    expect(panel()!.style.width).toBe('380px');
    // Not the store: the layout is a local preference.
    expect(Object.keys(usePool.getState()).some((key) => /panel(width|collapsed)/i.test(key))).toBe(false);
  });

  it('collapses to a rail and back, and keeps that state in localStorage', () => {
    render();
    click(q('[aria-label="Collapse plan panel"]')!);
    expect(panel()).toBeNull();
    expect(window.localStorage.getItem(PLAN_PANEL_COLLAPSED_KEY)).toBe('true');
    const rail = q('.plan-rail [aria-label="Expand plan panel"]')!;
    expect(rail.textContent).toContain('Plan · 0/1');

    // A fresh mount (reload) restores the collapsed rail and the stored width.
    window.localStorage.setItem(PLAN_PANEL_WIDTH_KEY, '444');
    act(() => root.unmount());
    root = createRoot(host);
    render();
    expect(panel()).toBeNull();
    click(q('[aria-label="Expand plan panel"]')!);
    expect(panel()!.style.width).toBe('444px');
    expect(window.localStorage.getItem(PLAN_PANEL_COLLAPSED_KEY)).toBe('false');

    // Garbage in storage falls back to the clamp.
    window.localStorage.setItem(PLAN_PANEL_WIDTH_KEY, '9000');
    act(() => root.unmount());
    root = createRoot(host);
    render();
    expect(panel()!.style.width).toBe('560px');
  });

  it('keeps the orchestrator terminal mounted across collapse, expand and resize', () => {
    render();
    const mounted = terminal();
    expect(mounts.count).toBe(1);
    click(q('[aria-label="Collapse plan panel"]')!);
    expect(terminal()).toBe(mounted);
    click(q('[aria-label="Expand plan panel"]')!);
    expect(terminal()).toBe(mounted);
    pointer(separator(), 'pointerdown', 1000);
    pointer(window, 'pointermove', 850);
    pointer(window, 'pointerup', 850);
    press(separator(), 'ArrowRight');
    click(q('.orch-head [aria-label="Plan settings"]')!);
    click(q('[aria-label="Collapse plan panel"]')!);
    expect(usePool.getState().planSettingsOpen).toBe(false);
    expect(terminal()).toBe(mounted);
    expect(mounts.count).toBe(1);
  });

  it('brings a collapsed panel back for plan settings and step deep links', () => {
    window.localStorage.setItem(PLAN_PANEL_COLLAPSED_KEY, 'true');
    render();
    expect(panel()).toBeNull();
    act(() => usePool.setState({ focusStageId: 'a' }));
    expect(panel()).not.toBeNull();
    expect(q('.step-panel')?.getAttribute('data-step')).toBe('a');
    expect(usePool.getState().focusStageId).toBeNull();

    click(q('[aria-label="Collapse plan panel"]')!);
    act(() => usePool.getState().setPlanSettingsOpen(true));
    expect(panel()?.querySelector('.plan-settings')).not.toBeNull();
  });
});

describe('narrow windows', () => {
  beforeEach(() => { narrow = true; });

  it('turns the plan into a toggleable drawer so the terminal keeps the full width', () => {
    render();
    const mounted = terminal();
    expect(panel()).toBeNull();
    expect(q('.plan-rail')).toBeNull();
    const toggle = q<HTMLButtonElement>('.orch-agent-heading .orch-plan-toggle')!;
    expect(toggle.getAttribute('aria-expanded')).toBe('false');

    click(toggle);
    expect(panel()?.classList.contains('is-drawer')).toBe(true);
    expect(panel()?.style.width).toBe('');
    expect(q('[role="separator"]')).toBeNull();
    expect(toggle.getAttribute('aria-expanded')).toBe('true');
    expect(terminal()).toBe(mounted);

    press(panel()!.querySelector('.plan-tabs [role="tab"]')!, 'Escape');
    expect(panel()).toBeNull();
    click(toggle);
    click(q('[aria-label="Close plan"]')!);
    expect(panel()).toBeNull();
    click(toggle);
    click(q('.plan-scrim')!);
    expect(panel()).toBeNull();
    expect(terminal()).toBe(mounted);
    expect(mounts.count).toBe(1);
    // The wide layout's collapsed state is untouched by the drawer.
    expect(window.localStorage.getItem(PLAN_PANEL_COLLAPSED_KEY)).toBeNull();
  });

  it('moves focus into the drawer when the toggle opens it, so Esc closes it straight away', () => {
    render();
    const toggle = q<HTMLButtonElement>('.orch-plan-toggle')!;
    toggle.focus();
    click(toggle);
    expect(document.activeElement).toBe(q('[aria-label="Close plan"]'));
    press(document.activeElement as HTMLElement, 'Escape');
    expect(panel()).toBeNull();
    expect(document.activeElement).toBe(toggle);
  });

  it('follows the window across the breakpoint', () => {
    render();
    expect(q('.orch-plan-toggle')).not.toBeNull();
    narrow = false;
    act(() => listeners.forEach((fn) => fn()));
    expect(q('.orch-plan-toggle')).toBeNull();
    expect(panel()?.classList.contains('is-drawer')).toBe(false);
  });
});
