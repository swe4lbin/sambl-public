// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { EscalatedBriefs, StepNeeds } from './NeedsDrawer';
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

/*
 * Briefs in the Plan view's Step tab: a slim card (one header line, the
 * answer controls, Details for the rest), shown once (not again under the
 * orchestrator).
 */

const brief = (extra: Partial<Brief> = {}): Brief => ({
  id: 'brief-1', run_id: 'run-a', stage_id: 's1', from: 'agent-w', to: 'user', urgency: 'blocking', title: 'Keep the retry cap?', answer_spec: 'choice',
  status: 'open', source: 'journal', created_at: String(Date.now() - 60_000), updated_at: String(Date.now() - 60_000),
  blocks: [
    { type: 'markdown', text: 'The cap hides **slow** retries.' },
    { type: 'choice', recommended: 'drop', options: [{ id: 'keep', label: 'Keep it' }, { id: 'drop', label: 'Drop it' }] },
  ],
  ...extra,
});
const stage = { id: 's1', kind: 'implementor', title: 'Build', spec: '', status: 'queued' as const, done: 0, total: 1, owner: '', accepted: true };

let host: HTMLDivElement;
let root: Root;
const render = (node: React.ReactNode) => act(() => root.render(node));
const buttons = (scope: ParentNode) => [...scope.querySelectorAll<HTMLButtonElement>('button')].map((b) => b.textContent?.trim());
const button = (label: string, scope: ParentNode = host) => {
  const found = [...scope.querySelectorAll<HTMLButtonElement>('button')].find((b) => b.textContent?.trim() === label);
  if (!found) throw new Error(`no button ${label}`);
  return found;
};

beforeEach(() => {
  usePool.setState({
    core: new PanePoolCore(), handles: {}, paneMeta: {}, messages: [], attempts: [], sessions: [], attention: [],
    agents: [{ id: 'agent-w', pane_id: 'pane-w', run_id: 'run-a', profile: 'claude' } as never],
    runs: [
      { id: 'run-a', title: 'Plan A', root: 'C:/repo', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS } },
      { id: 'run-sub', title: 'Sub of A', root: 'C:/repo', parent: 'run-a', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS } },
    ],
    stages: [stage], runStages: { 'run-a': [stage] }, runId: 'run-a', conn: 'live', view: 'orch', stageEdit: vi.fn(),
    needsOpen: false, needsRunFilter: null,
    briefs: [], briefPending: {}, briefErrors: {}, briefOutcome: {}, briefDesk: {}, briefFocusId: null,
  });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => { act(() => root.unmount()); host.remove(); });

describe('briefs in the Step tab', () => {
  it('are slim: one header line without plan or step, the answer controls, the rest behind Details', () => {
    usePool.setState({ briefs: [brief()] });
    render(<StepNeeds runId="run-a" stageId="s1" />);
    const card = host.querySelector<HTMLElement>('.brief-card.slim')!;
    expect(card).not.toBeNull();
    const head = card.querySelector('.brief-slim-head')!;
    expect(head.querySelector('.brief-urgency')?.getAttribute('aria-label')).toBeTruthy();
    expect(head.querySelector('.brief-title')?.textContent).toBe('Keep the retry cap?');
    expect(head.querySelector('.brief-slim-meta')?.textContent).toMatch(/^agent-w · /);
    // The row already names the plan and the step.
    expect(head.textContent).not.toContain('Plan A');
    expect(head.textContent).not.toContain('Build');
    // Controls visible, details hidden.
    expect(buttons(card)).toEqual(expect.arrayContaining(['1Drop itrec', '2Keep it', 'Details', 'Open terminal']));
    expect(card.textContent).not.toContain('slow');
    expect(card.querySelector('.brief-details')).toBeNull();
    // Details opens the rest under the answer row and stays where it was, as Less.
    act(() => button('Details', card).click());
    const details = card.querySelector('.brief-details')!;
    expect(details.textContent).toContain('slow');
    const toggle = button('Less', card);
    expect(toggle.closest('.brief-actions')).not.toBeNull();
    expect(toggle.getAttribute('aria-controls')).toBe(details.id);
    expect(toggle.compareDocumentPosition(details) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    act(() => toggle.click());
    expect(card.querySelector('.brief-details')).toBeNull();
  });

  it('give a text answer fewer rows than the drawer', () => {
    usePool.setState({ briefs: [brief({ answer_spec: 'text', blocks: [{ type: 'text-input', label: 'Message', multiline: true }] })] });
    render(<StepNeeds runId="run-a" stageId="s1" />);
    expect(host.querySelector('.brief-card.slim textarea')?.getAttribute('rows')).toBe('2');
  });

  it('show an escalated brief once, in its step, while the plan panel is shown', () => {
    const escalated = brief({ escalated_at: String(Date.now() - 5_000), escalation_note: 'Your call: public API.' });
    const sub = brief({ id: 'brief-sub', run_id: 'run-sub', stage_id: 'sx', escalated_at: String(Date.now() - 5_000), title: 'Subplan question' });
    usePool.setState({ briefs: [escalated, sub] });
    render(<><EscalatedBriefs runId="run-a" panelShown /><StepNeeds runId="run-a" stageId="s1" /></>);
    expect(host.querySelectorAll('[data-brief="brief-1"]')).toHaveLength(1);
    expect(host.querySelector('.step-needs [data-brief="brief-1"]')?.textContent).toContain('Your call: public API.');
    // A subplan's step is not in this panel: it stays under the orchestrator.
    expect([...host.querySelectorAll<HTMLElement>('[data-brief-escalated]')].map((row) => row.dataset.briefEscalated)).toEqual(['brief-sub']);
    // Panel hidden (collapsed, or a closed drawer): the orchestrator lists both.
    render(<EscalatedBriefs runId="run-a" panelShown={false} />);
    expect([...host.querySelectorAll<HTMLElement>('[data-brief-escalated]')].map((row) => row.dataset.briefEscalated)).toEqual(['brief-1', 'brief-sub']);
  });

  it('zoom images outside the card, so a transformed row cannot trap the full-screen view', () => {
    usePool.setState({ briefs: [brief({ blocks: [{ type: 'image', artifact: 'data:image/png;base64,AAAA', alt: 'Shot' }, { type: 'choice', options: [{ id: 'ok', label: 'OK' }] }] })] });
    render(<StepNeeds runId="run-a" stageId="s1" />);
    act(() => button('Details').click());
    act(() => host.querySelector<HTMLButtonElement>('.brief-image')!.click());
    const zoom = document.querySelector('.brief-zoom')!;
    expect(zoom.parentElement).toBe(document.body);
    expect(host.contains(zoom)).toBe(false);
    act(() => (zoom as HTMLElement).click());
    expect(document.querySelector('.brief-zoom')).toBeNull();
  });
});
