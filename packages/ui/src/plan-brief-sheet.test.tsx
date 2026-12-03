// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
// @ts-expect-error Node types are intentionally absent from the browser bundle.
import { readdirSync, readFileSync } from 'node:fs';
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { loadTerminals } from './terminals-lazy';
import { OrchView } from './OrchView';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';
import type { Stage } from './pipeline-model';
import type { Brief } from './briefs-model';

/*
 * Briefs in the plan panel (Step and Briefs tabs): compact cards in the
 * panel's one vertical scroller, Open (or Enter on a focused card) reads one
 * in the wide sheet over the terminal area, J/K move through the plan's open
 * briefs there, Esc closes it and focus goes back to the card.
 */

vi.mock('./PaneView', () => ({ PaneView: ({ id }: { id: string }) => <div data-terminal-pane={id} /> }));

const step = (id: string, patch: Partial<Stage> = {}): Stage => ({
  id, kind: 'implementor', title: `Step ${id}`, spec: `Spec for ${id}`, status: 'running', done: 0, total: 0, owner: '', accepted: true, ...patch,
});
const LONG_MD = ['A long brief.', '', ...Array.from({ length: 30 }, (_, i) => `- point ${i + 1}`), '', '```ts', 'export const BACKOFF = { base: 5_000, factor: 2, jitter: 0.2, capMs: 30 * 60_000, maxTries: Infinity } as const;', '```'].join('\n');
const brief = (id: string, extra: Partial<Brief> = {}): Brief => ({
  id, run_id: 'run-1', stage_id: 'a', from: 'agent-w', to: 'user', urgency: 'soon', title: `Question ${id}`, answer_spec: 'choice',
  status: 'open', source: 'journal', created_at: String(Date.now() - 60_000), updated_at: String(Date.now() - 60_000),
  blocks: [{ type: 'markdown', text: `Context for ${id}` }, { type: 'choice', options: [{ id: 'yes', label: 'Yes' }, { id: 'no', label: 'No' }] }],
  ...extra,
});
const long = brief('brief-long', {
  urgency: 'blocking', created_at: String(Date.now() - 120_000),
  blocks: [
    { type: 'markdown', text: LONG_MD },
    { type: 'diff', path: 'src/retry.ts', text: '@@ -1,2 +1,2 @@\n-a\n+b' },
    { type: 'table', columns: ['Layout', 'Rows'], rows: [['Stacked', '6']] },
    { type: 'image', artifact: 'data:image/png;base64,AAAA', alt: 'Shot' },
    { type: 'mermaid', source: 'graph LR\n  A --> B' },
    { type: 'html', html: '<p>Pick</p>' },
    { type: 'choice', recommended: 'b', options: [{ id: 'a', label: 'A' }, { id: 'b', label: 'B' }, { id: 'c', label: 'C' }, { id: 'd', label: 'D' }, { id: 'e', label: 'E' }] },
  ],
});

let host: HTMLDivElement;
let root: Root;
const answerBrief = vi.fn(async (_briefId: string, _answer: unknown) => true);

beforeAll(() => loadTerminals());
beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  window.localStorage.clear();
  window.matchMedia = vi.fn().mockImplementation((query: string) => ({ matches: false, media: query, addEventListener: () => undefined, removeEventListener: () => undefined }));
  answerBrief.mockClear();
  const core = new PanePoolCore();
  core.register('orch', 'run-1', 'orchestrator · claude');
  usePool.setState({
    core, runId: 'run-1', conn: 'live', view: 'orch', attempts: [], messages: [], stageStatusErrors: {}, paneMeta: {}, handles: {}, attention: [], sessions: [],
    orchestratorPaneId: 'orch', orchestratorSpawnPending: false, orchestratorSpawnError: null,
    agents: [{ id: 'orch-agent', pane_id: 'orch', run_id: 'run-1', profile: 'orchestrator' }],
    runs: [{ id: 'run-1', title: 'Split plan', root: 'C:/repo', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS } }],
    stages: [step('a'), step('b')], runStages: { 'run-1': [step('a'), step('b')] },
    planSettingsOpen: false, planSettingsErrors: {}, focusStageId: null, needsOpen: false, needsRunFilter: null,
    // Oldest first within an urgency, blocking before soon: long, one, other.
    briefs: [long, brief('brief-one', { created_at: String(Date.now() - 90_000) }), brief('brief-other', { stage_id: 'b' })],
    briefPending: {}, briefErrors: {}, briefOutcome: {}, briefDesk: {}, briefFocusId: null,
    answerBrief,
  });
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

const q = <T extends Element = HTMLElement>(selector: string) => host.querySelector<T>(selector);
const click = (el: Element) => act(() => { el.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
const press = (el: Element, key: string, init: KeyboardEventInit = {}) => act(() => { el.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init })); });
const sheet = () => q('.plan-brief-sheet');
const openTab = (id: 'step' | 'briefs') => click(q(`#plan-tab-${id}`)!);
const panelCard = (id: string) => q(`.plan-panel-scroll .brief-card[data-brief="${id}"]`)!;
const buttonIn = (scope: Element, label: string) => [...scope.querySelectorAll<HTMLButtonElement>('button')].find((b) => b.textContent?.trim() === label)!;
const render = () => act(() => root.render(<OrchView />));

describe('brief reading sheet', () => {
  it('opens from Open on a Step tab card: the full card over the terminal area, left of the panel', () => {
    render();
    openTab('step');
    const card = panelCard('brief-long');
    expect(card.classList.contains('compact')).toBe(true);
    // The compact card keeps the answer controls; the heavy blocks wait behind Details.
    expect(card.querySelector('.brief-choices')).not.toBeNull();
    expect(card.querySelector('.brief-diff, .brief-table, iframe, .brief-image')).toBeNull();
    click(buttonIn(card, 'Open'));
    const shown = sheet()!;
    expect(shown.getAttribute('role')).toBe('dialog');
    expect(shown.dataset.brief).toBe('brief-long');
    // A sibling of the terminals and the panel, never inside the panel's scroller.
    expect(shown.parentElement?.classList.contains('orch-lower')).toBe(true);
    expect(shown.style.right).toBe('380px');
    const full = shown.querySelector<HTMLElement>('.ws-body .brief-card')!;
    expect(full.classList.contains('compact')).toBe(false);
    expect(full.querySelector('.brief-diff')).not.toBeNull();
    expect(full.querySelector('.brief-table')).not.toBeNull();
    expect(shown.querySelector('.pbs-pos')?.textContent).toBe('1 of 3');
    expect(document.activeElement).toBe(full);
  });

  it('opens with Enter on a focused card; Enter on its buttons keeps their own meaning', () => {
    render();
    openTab('briefs');
    const card = panelCard('brief-one');
    // Enter on a choice button does not open the sheet.
    press(buttonIn(card, '1Yes'), 'Enter');
    expect(sheet()).toBeNull();
    act(() => card.focus());
    press(card, 'Enter');
    expect(sheet()?.dataset.brief).toBe('brief-one');
  });

  it("moves through the plan's open briefs with J and K, across steps", () => {
    render();
    openTab('step');
    click(buttonIn(panelCard('brief-long'), 'Open'));
    const at = () => [sheet()!.dataset.brief, sheet()!.querySelector('.pbs-pos')!.textContent];
    press(document.activeElement!, 'j');
    expect(at()).toEqual(['brief-one', '2 of 3']);
    press(document.activeElement!, 'j');
    expect(at()).toEqual(['brief-other', '3 of 3']);
    // The end stays the end.
    press(document.activeElement!, 'j');
    expect(at()).toEqual(['brief-other', '3 of 3']);
    press(document.activeElement!, 'k');
    expect(at()).toEqual(['brief-one', '2 of 3']);
    // The header's arrows do the same.
    click(q('.pbs-nav[aria-label="Previous brief"]')!);
    expect(at()).toEqual(['brief-long', '1 of 3']);
  });

  it('answers in the sheet with the card keys (a number chooses, Enter sends); J then goes on to the brief that took its place', () => {
    render();
    openTab('briefs');
    click(buttonIn(panelCard('brief-one'), 'Open'));
    expect(sheet()!.querySelector('.pbs-pos')?.textContent).toBe('2 of 3');
    // The sheet's card: a floating v6 sheet over a plain scrim, its choices numbered rows with a note and Send answer.
    expect(sheet()!.classList.contains('ws-float')).toBe(true);
    expect(q('.orch-lower > .ws-scrim')).not.toBeNull();
    expect(sheet()!.querySelector('.brief-card.sheet .brief-note-field')).not.toBeNull();
    press(document.activeElement!, '1');
    expect(answerBrief).not.toHaveBeenCalled();
    press(document.activeElement!, 'Enter');
    expect(answerBrief).toHaveBeenCalledWith('brief-one', { choice: 'yes' });
    // The answered brief leaves the open list.
    act(() => usePool.setState((s) => ({ briefs: s.briefs.map((b) => (b.id === 'brief-one' ? { ...b, status: 'answered' as const, answer: { choice: 'yes' } } : b)) })));
    expect(sheet()!.dataset.brief).toBe('brief-one');
    press(sheet()!, 'j');
    expect(sheet()!.dataset.brief).toBe('brief-other');
  });

  it('closes from its scrim too, focus back to the card', () => {
    render();
    openTab('step');
    click(buttonIn(panelCard('brief-one'), 'Open'));
    click(q('.ws-scrim')!);
    expect(sheet()).toBeNull();
    expect(q('.ws-scrim')).toBeNull();
    expect(document.activeElement).toBe(panelCard('brief-one'));
  });

  it('closes with Esc and gives focus back to the card in the panel', () => {
    render();
    openTab('step');
    click(buttonIn(panelCard('brief-one'), 'Open'));
    press(document.activeElement!, 'Escape');
    expect(sheet()).toBeNull();
    expect(document.activeElement).toBe(panelCard('brief-one'));
    // Moved on with J to a brief this tab does not show: back to the card it was opened from.
    click(buttonIn(panelCard('brief-one'), 'Open'));
    press(document.activeElement!, 'j');
    expect(sheet()!.dataset.brief).toBe('brief-other');
    click(q('.ws-close')!);
    expect(sheet()).toBeNull();
    expect(document.activeElement?.closest('.brief-card')).toBe(panelCard('brief-one'));
  });

  it('shows the open count and Open in inbox (the needs drawer, this plan only) on the Briefs tab', () => {
    render();
    openTab('briefs');
    const head = q('.plan-briefs-head')!;
    expect(head.querySelector('.n')?.textContent).toBe('3 open');
    click(buttonIn(head, 'Open in inbox'));
    expect(usePool.getState().needsOpen).toBe(true);
    expect(usePool.getState().needsRunFilter).toBe('run-1');
  });
});

/*
 * Layout: the real style sheets against the rendered panel. Every element in
 * the plan panel whose winning overflow rules make it a vertical scroller
 * (overflow-y auto or scroll, or visible beside a scrolling x axis) must be
 * the panel body itself; the panel clips rather than hides, so focus cannot
 * scroll it either.
 */
const css = (readdirSync('src') as string[]).filter((file) => file.endsWith('.css')).map((file) => [file, readFileSync(`src/${file}`, 'utf8') as string] as const);
type Decl = { value: string; spec: number; order: number };
const RULES = css.flatMap(([file, text]) => [...text.replace(/\/\*[\s\S]*?\*\//g, '').matchAll(/([^{}]+)\{([^{}]*)\}/g)].map((m, at) => ({ file, at, selector: m[1].trim(), body: m[2] })));
const specificity = (selector: string) => {
  const ids = (selector.match(/#[\w-]+/g) ?? []).length;
  const classes = (selector.match(/\.[\w-]+|\[[^\]]+\]|:(?!:)[\w-]+/g) ?? []).length;
  const types = (selector.replace(/\[[^\]]+\]|\.[\w-]+|#[\w-]+|:+[\w-]+(\([^)]*\))?/g, ' ').match(/[a-z][\w-]*/gi) ?? []).length;
  return ids * 10_000 + classes * 100 + types;
};
const axes = (body: string) => {
  const out: { x?: string; y?: string } = {};
  for (const m of body.matchAll(/(?:^|;)\s*(overflow(?:-x|-y)?)\s*:\s*([^;]+)/g)) {
    const [prop, raw] = [m[1], m[2].trim()];
    const [a, b = a] = raw.split(/\s+/);
    if (prop === 'overflow') { out.x = a; out.y = b; } else if (prop === 'overflow-x') out.x = raw; else out.y = raw;
  }
  return out;
};
/** The overflow-y an element computes from the winning rules (ties: the scrolling one, so a test cannot pass by sheet order). */
function computedOverflowY(el: Element): string {
  let x: Decl | undefined;
  let y: Decl | undefined;
  const scrolls = (v: string) => v === 'auto' || v === 'scroll';
  const better = (cur: Decl | undefined, next: Decl) => !cur || next.spec > cur.spec || (next.spec === cur.spec && (scrolls(next.value) || (!scrolls(cur.value) && next.order > cur.order)));
  RULES.forEach((rule, order) => {
    const set = axes(rule.body);
    if (!set.x && !set.y) return;
    for (const part of rule.selector.split(',').map((s) => s.trim())) {
      if (!part || part.startsWith('@') || /::|:hover|:focus|:active|^from$|^to$|%$/.test(part)) continue;
      let hit = false;
      try { hit = el.matches(part); } catch { continue; }
      if (!hit) continue;
      const spec = specificity(part);
      if (set.x && better(x, { value: set.x, spec, order })) x = { value: set.x, spec, order };
      if (set.y && better(y, { value: set.y, spec, order })) y = { value: set.y, spec, order };
    }
  });
  const vx = x?.value ?? 'visible';
  const vy = y?.value ?? 'visible';
  return vy === 'visible' && vx !== 'visible' && vx !== 'clip' ? 'auto' : vy;
}

describe('plan panel layout', () => {
  it('has exactly one vertical scroller, the panel body, with long briefs open in the Step and Briefs tabs', () => {
    render();
    for (const tab of ['step', 'briefs'] as const) {
      openTab(tab);
      // Every Details open, every diff unfolded.
      for (const toggle of host.querySelectorAll<HTMLButtonElement>('.plan-panel .brief-expand[aria-expanded="false"]')) click(toggle);
      host.querySelectorAll<HTMLDetailsElement>('.plan-panel details').forEach((details) => { details.open = true; });
      const panel = q('.plan-panel')!;
      const body = panel.querySelector('.plan-panel-scroll')!;
      expect(body.querySelector('.brief-details .brief-diff pre')).not.toBeNull();
      expect(body.querySelector('.brief-details .md pre')).not.toBeNull();
      expect(body.querySelector('.brief-details .brief-table')).not.toBeNull();
      const scrollers = [panel, ...panel.querySelectorAll('*')].filter((el) => {
        const y = computedOverflowY(el);
        return y === 'auto' || y === 'scroll';
      });
      expect(scrollers.map((el) => el.className), tab).toEqual([body.className]);
      // The panel clips: a focused card cannot scroll it and push the tabs away.
      expect(RULES.find((rule) => rule.selector === '.plan-panel')?.body).toMatch(/overflow: clip/);
      // Briefs and the plan-level callout sit in the scroller, so nothing outside it grows with them.
      for (const card of panel.querySelectorAll('.brief-card')) expect(body.contains(card)).toBe(true);
    }
    // getComputedStyle on every element of two fully open tabs: 2.4 s alone,
    // past the 5 s default in a loaded full run (Verify plan check-357867).
  }, 20_000);

  it('keeps the plan-level callout inside the scrolling body', () => {
    usePool.setState((s) => ({ briefs: [...s.briefs, brief('brief-plan', { stage_id: null })] }));
    render();
    const callout = q('.plan-panel .plan-needs')!;
    expect(callout).not.toBeNull();
    expect(q('.plan-panel-scroll')!.contains(callout)).toBe(true);
    expect(callout.querySelector('.brief-card.compact')).not.toBeNull();
  });
});
