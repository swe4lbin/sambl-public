// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { NeedsInbox, StepNeeds } from './NeedsDrawer';
import { PaneBriefBanner } from './PaneBriefBanner';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';
import { LEAVE_COLLAPSE_MS, LEAVE_NOTE_MS } from './use-leaving';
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
  blocks: [{ type: 'choice', options: [{ id: 'keep', label: 'Keep it' }, { id: 'drop', label: 'Drop it' }] }],
  ...extra,
});
// Asked before brief-1, so it lists after it (newest first).
const second = brief({ id: 'brief-2', title: 'Rename the flag?', created_at: String(Date.now() - 90_000) });

let host: HTMLDivElement;
let root: Root;
const sent = () => vi.mocked(postCmd).mock.calls.map(([, params]) => params as Record<string, unknown>);
const button = (label: string, scope: ParentNode = host) => {
  const found = [...scope.querySelectorAll<HTMLButtonElement>('button')].find((b) => b.textContent?.trim().startsWith(label) || b.getAttribute('aria-label') === label);
  if (!found) throw new Error(`no button ${label}`);
  return found;
};
const card = (id: string) => host.querySelector<HTMLElement>(`.brief-card[data-brief="${id}"]`);
const click = async (element: Element) => { await act(async () => { element.dispatchEvent(new MouseEvent('click', { bubbles: true })); }); };
const render = (node: React.ReactNode) => act(() => root.render(node));
const advance = (ms: number) => act(() => { vi.advanceTimersByTime(ms); });
/** The note, then the collapse (scheduled once the card collapses). */
const leave = () => { advance(LEAVE_NOTE_MS); advance(LEAVE_COLLAPSE_MS); };
let reducedMotion = false;

beforeEach(() => {
  vi.useFakeTimers();
  reducedMotion = false;
  vi.stubGlobal('matchMedia', (query: string) => ({ matches: reducedMotion && query.includes('reduce'), media: query, addEventListener() {}, removeEventListener() {} }));
  vi.mocked(postCmd).mockReset();
  vi.mocked(postCmd).mockImplementation(async () => ({}));
  usePool.setState({
    core: new PanePoolCore(), handles: {}, paneMeta: {}, messages: [], attempts: [], sessions: [], attention: [],
    agents: [{ id: 'agent-w', pane_id: 'pane-w', run_id: 'run-a' } as never],
    runs: [{ id: 'run-a', title: 'Plan A', root: 'C:/repo', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS } }],
    runStages: { 'run-a': [{ id: 's1', title: 'Build', status: 'running', accepted: true } as never] }, stages: [], runId: 'run-a', conn: 'live',
    needsOpen: false, needsRunFilter: null,
    briefs: [brief(), second], briefPending: {}, briefErrors: {}, briefOutcome: {}, briefRestoreErrors: {}, briefDesk: {}, briefFocusId: null,
  });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('inbox rows leave once answered', () => {
  it('answered here: "Answered ✓" with the answer, then it collapses out, moves to History, and focus goes to the next card', async () => {
    render(<NeedsInbox />);
    expect(host.querySelector('.drawer-title .sm')?.textContent).toBe('2 open');
    const choice = card('brief-1')!.querySelector<HTMLButtonElement>('[data-option="drop"]')!;
    choice.focus();
    await click(choice);
    expect(sent()).toEqual([{ kind: 'brief-answer', brief_id: 'brief-1', answer: { choice: 'drop' } }]);
    // The count drops as soon as the daemon accepted it; the card says what happened.
    expect(host.querySelector('.drawer-title .sm')?.textContent).toBe('1 open');
    expect(card('brief-1')?.querySelector('.brief-departed-note')?.textContent).toBe('Answered ✓ · Drop it');
    expect(card('brief-1')?.closest('[data-leave]')?.getAttribute('data-leave')).toBe('done');
    advance(LEAVE_NOTE_MS);
    expect(card('brief-1')?.closest('[data-leave]')?.getAttribute('data-leave')).toBe('leaving');
    expect(document.activeElement?.closest('[data-brief]')?.getAttribute('data-brief')).toBe('brief-2');
    advance(LEAVE_COLLAPSE_MS);
    expect(card('brief-1')).toBeNull();
    expect(host.querySelector('[data-history="brief-1"]')?.textContent).toContain('Answered by you: Drop it');
  });

  it('answered elsewhere: a one-line note says where, then it leaves', () => {
    render(<NeedsInbox />);
    act(() => usePool.setState({ briefs: [brief({ status: 'answered', answered_by: 'device', answered_by_id: 'phone-1', answer: { choice: 'keep' } }), second] }));
    expect(card('brief-1')?.querySelector('.brief-departed-note')?.textContent).toBe('Answered on your phone · Keep it');
    leave();
    expect(card('brief-1')).toBeNull();
    expect(card('brief-2')).not.toBeNull();
  });

  it('a refusal because someone answered first counts as answered elsewhere', async () => {
    vi.mocked(postCmd).mockImplementation(async () => { throw new Error('brief brief-1 was already answered by device (phone-1); the first answer stands'); });
    render(<NeedsInbox />);
    await click(card('brief-1')!.querySelector('[data-option="keep"]')!);
    act(() => usePool.setState({ briefs: [brief({ status: 'answered', answered_by: 'orchestrator', answer: { text: 'Keep' } }), second] }));
    expect(card('brief-1')?.querySelector('.brief-departed-note')?.textContent).toBe('Answered by the orchestrator · Keep');
    leave();
    expect(card('brief-1')).toBeNull();
  });

  it('a failed answer keeps its card with the error, open to retry', async () => {
    vi.mocked(postCmd).mockImplementation(async () => { throw new Error('daemon unreachable'); });
    render(<NeedsInbox />);
    await click(card('brief-1')!.querySelector('[data-option="keep"]')!);
    leave();
    expect(card('brief-1')?.getAttribute('data-status')).toBe('open');
    expect(card('brief-1')?.querySelector('.brief-error')?.textContent).toBe('Not sent: daemon unreachable');
    expect(card('brief-1')?.querySelector<HTMLButtonElement>('[data-option="keep"]')?.disabled).toBe(false);
  });

  it('with reduced motion the card goes at once after its note, without the collapse', () => {
    reducedMotion = true;
    render(<NeedsInbox />);
    act(() => usePool.setState({ briefs: [brief({ status: 'answered', answered_by: 'user', answer: { choice: 'keep' } }), second] }));
    advance(LEAVE_NOTE_MS - 1);
    expect(card('brief-1')?.closest('[data-leave]')?.getAttribute('data-leave')).toBe('done');
    advance(1);
    expect(card('brief-1')).toBeNull();
  });

  it('the last card going leaves focus on the drawer heading', async () => {
    usePool.setState({ briefs: [brief()] });
    render(<NeedsInbox />);
    const choice = card('brief-1')!.querySelector<HTMLButtonElement>('[data-option="keep"]')!;
    choice.focus();
    await click(choice);
    leave();
    expect(card('brief-1')).toBeNull();
    expect(document.activeElement?.id).toBe('needs-title');
  });

  it('Dismiss puts a brief away without answering; History offers Restore', async () => {
    render(<NeedsInbox />);
    await click(button('Dismiss without answering', card('brief-1')!));
    expect(sent()).toEqual([{ kind: 'brief-dismiss', brief_id: 'brief-1' }]);
    expect(card('brief-1')?.querySelector('.brief-departed-note')?.textContent).toBe('Dismissed ✓');
    expect(host.querySelector('.drawer-title .sm')?.textContent).toBe('1 open');
    leave();
    expect(card('brief-1')).toBeNull();
    const row = host.querySelector<HTMLElement>('[data-history="brief-1"]')!;
    expect(row.textContent).toContain('Dismissed without an answer');
    await click(button('Restore', row));
    expect(sent()[1]).toEqual({ kind: 'brief-restore', brief_id: 'brief-1' });
    expect(card('brief-1')?.getAttribute('data-status')).toBe('open');
  });

  it("a waiting agent's next turn updates the same card instead of adding one", () => {
    const waiting = (text: string): Brief => brief({
      id: 'waiting-agent-w', source: 'attention', kind: 'waiting', title: 'Waiting for your reply', answer_spec: 'text', urgency: 'soon',
      blocks: [{ type: 'markdown', text }, { type: 'text-input', label: 'Reply', multiline: true }],
    });
    const item = { id: 'waiting-agent-w', label: 'first', runId: 'run-a', kind: 'waiting', waiting: 'question' as const, agentId: 'agent-w', stageId: 's1' };
    usePool.setState({ briefs: [waiting('Should I keep going?')], attention: [item] });
    render(<NeedsInbox />);
    // Answered elsewhere (the item cleared), then the agent stopped again with a new message.
    act(() => usePool.setState({ briefs: [], attention: [] }));
    expect(card('waiting-agent-w')?.querySelector('.brief-departed-note')).not.toBeNull();
    act(() => usePool.setState({ briefs: [waiting('Done. Anything else?')], attention: [{ ...item, label: 'second' }] }));
    const cards = host.querySelectorAll('.brief-card[data-brief="waiting-agent-w"]');
    expect(cards.length).toBe(1);
    expect(cards[0].textContent).toContain('Done. Anything else?');
    expect(cards[0].closest('[data-leave]')?.hasAttribute('data-updated')).toBe(true);
    leave();
    expect(card('waiting-agent-w')?.getAttribute('data-status')).toBe('open');
  });
});

describe('other surfaces', () => {
  it("a step's inline brief in the Plan view says it was answered, then leaves", async () => {
    render(<StepNeeds runId="run-a" stageId="s1" />);
    expect(host.querySelectorAll('.need-inline-brief').length).toBe(2);
    await click(card('brief-2')!.querySelector('[data-option="keep"]')!);
    expect(card('brief-2')?.querySelector('.brief-departed-note')?.textContent).toBe('Answered ✓ · Keep it');
    leave();
    expect(card('brief-2')).toBeNull();
    expect(host.querySelectorAll('.need-inline-brief').length).toBe(1);
  });

  it("the pane banner says where its brief was answered, then goes with it", () => {
    usePool.setState({ briefs: [brief({ pane_id: 'pane-w' })] });
    render(<PaneBriefBanner paneId="pane-w" />);
    expect(host.querySelector('.pane-brief-title')?.textContent).toBe('Keep the retry cap?');
    act(() => usePool.setState({ briefs: [brief({ pane_id: 'pane-w', status: 'dismissed', dismissed_by: 'device' })] }));
    expect(host.querySelector('[data-departed]')?.textContent).toBe('Dismissed on your phone');
    leave();
    expect(host.querySelector('.pane-brief')).toBeNull();
  });
});
