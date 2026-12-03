// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PaneBriefBanner } from './PaneBriefBanner';
import { NeedsDrawer, StepNeeds } from './NeedsDrawer';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';
import type { Brief } from './briefs-model';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(() => Promise.reject(new Error('no snapshot'))),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: vi.fn(),
}));
import { postCmd } from './daemon';

const brief = (extra: Partial<Brief> = {}): Brief => ({
  id: 'brief-1', run_id: 'run-a', stage_id: 's1', from: 'agent-w', to: 'user', urgency: 'blocking', title: 'Keep the retry cap?', answer_spec: 'choice',
  status: 'open', source: 'journal', created_at: String(Date.now() - 60_000), updated_at: String(Date.now() - 60_000),
  blocks: [
    { type: 'markdown', text: 'The cap hides **slow** retries.' },
    { type: 'choice', recommended: 'drop', options: [{ id: 'keep', label: 'Keep it' }, { id: 'drop', label: 'Drop it' }] },
  ],
  ...extra,
});
const permission = brief({
  id: 'perm-1', kind: 'permission', title: 'Run npm test?', pane_id: 'pane-w', permission: { tool: 'Bash', rules: ['Bash(npm test:*)'] },
  blocks: [
    { type: 'choice', options: [{ id: 'allow', label: 'Allow once' }, { id: 'always', label: 'Always allow this rule' }, { id: 'deny', label: 'Deny' }] },
    { type: 'text-input', label: 'Note to the agent (with Deny)' },
  ],
});

let host: HTMLDivElement;
let root: Root;
const sent = () => vi.mocked(postCmd).mock.calls.map(([, params]) => params as Record<string, unknown>);
const button = (label: string, scope: ParentNode = host) => {
  const found = [...scope.querySelectorAll<HTMLButtonElement>('button')].find((b) => b.textContent?.trim().startsWith(label));
  if (!found) throw new Error(`no button ${label}`);
  return found;
};
const click = (element: Element) => act(() => { element.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
const render = (node: React.ReactNode) => act(() => root.render(node));

beforeEach(() => {
  vi.mocked(postCmd).mockReset();
  vi.mocked(postCmd).mockImplementation(async () => ({}));
  usePool.setState({
    core: new PanePoolCore(), handles: {}, paneMeta: {}, messages: [], attempts: [], sessions: [], attention: [],
    agents: [{ id: 'agent-w', pane_id: 'pane-w', run_id: 'run-a' } as never],
    runs: [
      { id: 'run-a', title: 'Plan A', root: 'C:/repo', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS } },
      { id: 'run-sub', title: 'Sub of A', root: 'C:/repo', parent: 'run-a', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS } },
      { id: 'run-b', title: 'Plan B', root: 'C:/repo', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS } },
    ],
    runStages: { 'run-a': [{ id: 's1', title: 'Build', status: 'running', accepted: true } as never] }, stages: [], runId: 'run-a', conn: 'live',
    needsOpen: false, needsRunFilter: null,
    briefs: [], briefPending: {}, briefErrors: {}, briefOutcome: {}, briefDesk: {}, briefFocusId: null,
  });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => { act(() => root.unmount()); host.remove(); });

describe('brief surfaces', () => {
  it("a pane's permission brief shows one line with Allow / Always / Deny, answered in place", async () => {
    usePool.setState({ briefs: [permission] });
    render(<PaneBriefBanner paneId="pane-w" />);
    expect(host.querySelector('.pane-brief-title')?.textContent).toBe('Run npm test?');
    expect([...host.querySelectorAll('.pane-brief-actions button')].map((b) => b.textContent)).toEqual(['Allow', 'Always', 'Deny']);
    await click(button('Allow'));
    expect(sent()).toEqual([{ kind: 'brief-answer', brief_id: 'perm-1', answer: { choice: 'allow' } }]);
    render(<PaneBriefBanner paneId="pane-other" />);
    expect(host.querySelector('.pane-brief')).toBeNull();
  });

  it("a step's brief in the Plan view is a compact card answered in place, details behind Details", async () => {
    usePool.setState({ briefs: [brief()] });
    render(<StepNeeds runId="run-a" stageId="s1" />);
    const card = host.querySelector<HTMLElement>('.brief-card.compact')!;
    expect(card).not.toBeNull();
    expect(card.textContent).not.toContain('slow');
    await click(button('Details', card));
    expect(card.textContent).toContain('slow');
    await click(button('1Drop it', card));
    expect(sent()).toEqual([{ kind: 'brief-answer', brief_id: 'brief-1', answer: { choice: 'drop' } }]);
  });

  it("a card's badge opens the drawer filtered to its plan, subplans grouped under it", () => {
    usePool.setState({ briefs: [brief({ id: 'a1', stage_id: null }), brief({ id: 'sub1', run_id: 'run-sub', stage_id: null }), brief({ id: 'b1', run_id: 'run-b', stage_id: null })] });
    render(<NeedsDrawer />);
    act(() => usePool.getState().openNeedsFor('run-a'));
    const groups = [...host.querySelectorAll<HTMLElement>('.brief-section')];
    expect(groups.map((group) => group.dataset.group)).toEqual(['run-a']);
    expect(groups[0].querySelector('.brief-group-head')?.textContent).toContain('2 briefs from Plan A');
    expect([...host.querySelectorAll<HTMLElement>('.ib-row[data-brief]')].map((row) => row.dataset.brief).sort()).toEqual(['a1', 'sub1']);
    act(() => button('Show all').dispatchEvent(new MouseEvent('click', { bubbles: true })));
    expect([...host.querySelectorAll<HTMLElement>('.brief-section')].map((group) => group.dataset.group)).toEqual(['run-a', 'run-b']);
  });
});
