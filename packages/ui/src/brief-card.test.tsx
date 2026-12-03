// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { BriefCard } from './BriefCard';
import { NeedsDrawer, focusBriefCard } from './NeedsDrawer';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';
import { useDevice } from './remote';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';
import type { Brief } from './briefs-model';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(() => Promise.reject(new Error('no snapshot'))),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: vi.fn(),
}));
vi.mock('mermaid', () => ({ default: { initialize: vi.fn(), render: vi.fn(async () => ({ svg: '<svg data-test="diagram"></svg>' })) } }));
import { postCmd } from './daemon';

const brief = (extra: Partial<Brief> = {}): Brief => ({
  id: 'brief-1', run_id: 'run-a', from: 'agent-w', to: 'user', urgency: 'blocking', title: 'Keep the retry cap?', answer_spec: 'choice',
  status: 'open', source: 'journal', created_at: String(Date.now() - 60_000), updated_at: String(Date.now() - 60_000),
  blocks: [{ type: 'choice', recommended: 'drop', options: [{ id: 'keep', label: 'Keep it' }, { id: 'drop', label: 'Drop it', description: 'Backoff decides' }] }],
  ...extra,
});

let host: HTMLDivElement;
let root: Root;
const sent = () => vi.mocked(postCmd).mock.calls.map(([, params]) => params as Record<string, unknown>);
const button = (label: string, scope: ParentNode = host) => {
  const found = [...scope.querySelectorAll<HTMLButtonElement>('button')].find((b) => b.textContent?.trim() === label);
  if (!found) throw new Error(`no button ${label}`);
  return found;
};
const click = (element: Element) => act(() => { element.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
/** The card as the store has it, like the inbox renders it. */
function Card() {
  const current = usePool((s) => s.briefs[0]);
  return current ? <BriefCard brief={current} /> : null;
}

beforeEach(() => {
  vi.mocked(postCmd).mockReset();
  vi.mocked(postCmd).mockImplementation(async () => ({}));
  usePool.setState({
    core: new PanePoolCore(), handles: {}, paneMeta: {}, agents: [], messages: [], attempts: [], sessions: [], attention: [],
    runs: [{ id: 'run-a', title: 'Plan A', root: 'C:/repo', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS } }],
    runStages: {}, stages: [], runId: 'run-a', conn: 'live', needsOpen: false,
    briefs: [brief()], briefPending: {}, briefErrors: {}, briefOutcome: {}, briefDesk: {}, briefFocusId: null,
  });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => { act(() => root.unmount()); host.remove(); useDevice.setState({ allowTerminalInput: true }); });

describe('BriefCard blocks', () => {
  it('renders every block type', async () => {
    usePool.setState({ briefs: [brief({
      answer_spec: 'text',
      blocks: [
        { type: 'markdown', text: '# Plan\nUse **bold** and `code`.\n\n- one\n- two\n\n<script>alert(1)</script>' },
        { type: 'choice', recommended: 'drop', options: [{ id: 'keep', label: 'Keep it' }, { id: 'drop', label: 'Drop it' }] },
        { type: 'text-input', label: 'Why?', multiline: true },
        { type: 'checklist', items: [{ id: 'x', label: 'Tests', checked: true }, { id: 'y', label: 'Docs' }] },
        { type: 'diff', path: 'src/a.ts', text: '@@ -1 +1 @@\n-old\n+new' },
        { type: 'image', artifact: 'data:image/png;base64,AAAA', alt: 'Screen' },
        { type: 'mermaid', source: 'graph LR\n A-->B' },
        { type: 'table', columns: ['Name', 'Size'], rows: [['a', '1']] },
        { type: 'html', html: '<b>hi</b>' },
      ],
    })] });
    await act(async () => { root.render(<Card />); });
    const card = host.querySelector('.brief-card')!;
    // Markdown is elements, never markup.
    expect(card.querySelector('.md-h')?.textContent).toBe('Plan');
    expect(card.querySelector('.md p:not(.md-h) strong')?.textContent).toBe('bold');
    expect(card.querySelectorAll('.md li')).toHaveLength(2);
    expect(card.querySelector('script')).toBeNull();
    // Recommended first and marked.
    expect([...card.querySelectorAll('.brief-choice')].map((b) => b.getAttribute('data-option'))).toEqual(['drop', 'keep']);
    expect(card.querySelector('.brief-choice.rec .brief-rec-badge')?.textContent).toBe('recommended');
    expect(card.querySelector('textarea')).not.toBeNull();
    expect([...card.querySelectorAll<HTMLInputElement>('.brief-check input')].map((input) => input.checked)).toEqual([true, false]);
    // The diff starts collapsed and colors its lines.
    const diff = card.querySelector<HTMLDetailsElement>('.brief-diff')!;
    expect(diff.open).toBe(false);
    expect([...diff.querySelectorAll('.dl')].map((line) => line.className)).toEqual(['dl dl-hunk', 'dl dl-del', 'dl dl-add']);
    // Tap to zoom.
    click(card.querySelector('.brief-image')!);
    expect(document.querySelector('.brief-zoom img')).not.toBeNull();
    expect(card.querySelector('.brief-mermaid[data-state="ready"] svg')).not.toBeNull();
    expect(card.querySelectorAll('.brief-table td')).toHaveLength(2);
    const frame = card.querySelector('iframe')!;
    expect(frame.getAttribute('sandbox')).toBe('allow-scripts');
    expect(frame.getAttribute('srcdoc')).toContain("default-src 'none'");
  });

  it('shows a kept local image through the daemon, and its path when it cannot load', async () => {
    usePool.setState({ briefs: [brief({
      answer_spec: 'ack',
      blocks: [
        { type: 'markdown', text: 'Before and after' },
        { type: 'image', artifact: 'file:///C:/data/brief-files/brief-1/1.png', alt: 'After' },
      ],
    })] });
    await act(async () => { root.render(<Card />); });
    const img = host.querySelector<HTMLImageElement>('.brief-image img')!;
    expect(img.getAttribute('src')).toBe('http://daemon.test/briefs/brief-1/images/1');
    click(host.querySelector('.brief-image')!);
    expect(document.querySelector('.brief-zoom img')?.getAttribute('src')).toBe('http://daemon.test/briefs/brief-1/images/1');
    act(() => { (document.querySelector('.brief-zoom') as HTMLElement).click(); });
    act(() => { img.dispatchEvent(new Event('error')); });
    const missing = host.querySelector('.brief-artifact')!;
    expect(missing.querySelector('code')?.textContent).toBe('file:///C:/data/brief-files/brief-1/1.png');
    expect(missing.textContent).toContain('image not found');
  });

  it('opens a path in a brief relative to the plan root', async () => {
    usePool.setState({ briefs: [brief({ answer_spec: 'ack', blocks: [{ type: 'markdown', text: 'Mockup: docs/mockups/v3/index.html' }] })] });
    await act(async () => { root.render(<Card />); });
    const link = host.querySelector<HTMLAnchorElement>('a.md-local')!;
    await act(async () => { link.click(); });
    expect(sent()).toEqual([{ kind: 'path-open', path: 'docs/mockups/v3/index.html', base: 'C:/repo' }]);
  });

  it('answers through the sandboxed html only with a valid message', async () => {
    usePool.setState({ briefs: [brief({ blocks: [...brief().blocks!, { type: 'html', html: '<button>Drop</button>' }] })] });
    await act(async () => { root.render(<Card />); });
    const frame = host.querySelector('iframe')!;
    // A sandboxed srcdoc frame without allow-same-origin posts from the opaque origin "null".
    const post = (data: unknown, source: MessageEventSource | null = frame.contentWindow, origin = 'null') => act(() => {
      window.dispatchEvent(new MessageEvent('message', { data, source, origin }));
    });
    post({ type: 'sambl-brief-answer', answer: { choice: 'drop' } }, null); // not from the frame
    post({ type: 'sambl-brief-answer', answer: { choice: 'zzz' } });
    post({ type: 'sambl-brief-answer', answer: { choice: 'drop', command: { kind: 'agent-kill' } } });
    expect(sent()).toEqual([]);
    expect(host.querySelector('.brief-html .brief-note')?.textContent).toContain('Ignored 2 messages');
    // A web page the frame navigated to posts from its own origin.
    post({ type: 'sambl-brief-answer', answer: { choice: 'drop' } }, frame.contentWindow, 'https://evil.example');
    expect(sent()).toEqual([]);
    post({ type: 'sambl-brief-answer', answer: { choice: 'drop' } });
    expect(sent()).toEqual([{ kind: 'brief-answer', brief_id: 'brief-1', answer: { choice: 'drop' } }]);
  });

  it('puts the brief document back when the html navigates its frame away', async () => {
    usePool.setState({ briefs: [brief({ blocks: [{ type: 'html', html: '<a href="https://evil.example">go</a>' }], answer_spec: 'text' })] });
    await act(async () => { root.render(<Card />); });
    // jsdom may fire the srcdoc's own load itself; the first load is the brief's document.
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
    const first = host.querySelector('iframe')!;
    expect(host.querySelector('.brief-html .brief-note')).toBeNull();
    // Any load after it is a navigation: a fresh frame with the brief's own srcdoc.
    for (let i = 0; i < 2 && host.querySelector('iframe') === first; i += 1) act(() => { first.dispatchEvent(new Event('load')); });
    const second = host.querySelector('iframe')!;
    expect(second).not.toBe(first);
    expect(second.getAttribute('srcdoc')).toContain("default-src 'none'");
    expect(host.querySelector('.brief-html .brief-note')?.textContent).toContain('tried to open another page');
  });

  it('keeps a focus request until the brief card shows', () => {
    usePool.setState({ briefFocusId: 'brief-later' });
    expect(focusBriefCard(host)).toBe(false);
    expect(usePool.getState().briefFocusId).toBe('brief-later');
    act(() => { usePool.setState({ briefs: [brief({ id: 'brief-later' })] }); root.render(<Card />); });
    expect(focusBriefCard(host)).toBe(true);
    expect(usePool.getState().briefFocusId).toBeNull();
    expect(document.activeElement?.getAttribute('data-brief')).toBe('brief-later');
  });
});

describe('answering', () => {
  it('is optimistic, rolls back with the error, and says when someone answered first', async () => {
    let fail: (error: Error) => void = () => {};
    vi.mocked(postCmd).mockImplementationOnce(() => new Promise((_, reject) => { fail = reject; }));
    act(() => root.render(<Card />));
    // Number keys pick a choice while the card has focus; alone, a choice answers.
    act(() => { host.querySelector('.brief-card')!.dispatchEvent(new KeyboardEvent('keydown', { key: '1', bubbles: true })); });
    expect(sent()).toEqual([{ kind: 'brief-answer', brief_id: 'brief-1', answer: { choice: 'drop' } }]);
    expect(host.querySelector('.brief-card')!.getAttribute('data-status')).toBe('answered');
    expect(host.querySelector('.brief-outcome')?.textContent).toBe('Sending: Drop it…');
    await act(async () => { fail(new Error('daemon busy')); });
    expect(host.querySelector('.brief-card')!.getAttribute('data-status')).toBe('open');
    expect(host.querySelector('[role="alert"]')?.textContent).toBe('Not sent: daemon busy');

    vi.mocked(postCmd).mockImplementationOnce(async () => { throw new Error('brief brief-1 was already answered by device (phone); the first answer stands'); });
    await act(async () => { click(host.querySelector('[data-option="keep"]')!); });
    expect(host.querySelector('[role="alert"]')).toBeNull();
    expect(usePool.getState().briefOutcome['brief-1']).toBe('elsewhere');
    expect(host.textContent).toContain('Already answered elsewhere');
  });

  it('offers a phone without terminal input Allow once and Deny, never Always allow', () => {
    const permission = brief({
      kind: 'permission', title: 'Allow Bash: npm test?', blocks: [{ type: 'choice', recommended: 'allow', options: [
        { id: 'allow', label: 'Allow once' }, { id: 'always', label: 'Always allow' }, { id: 'deny', label: 'Deny' },
      ] }],
    });
    usePool.setState({ briefs: [permission] });
    useDevice.setState({ allowTerminalInput: false });
    act(() => root.render(<Card />));
    const options = () => [...host.querySelectorAll('[data-option]')].map((option) => option.getAttribute('data-option'));
    expect(options()).toEqual(['allow', 'deny']);
    expect(host.querySelector('[data-always-withheld]')?.textContent).toContain('Allow terminal input');
    // Number keys skip it too: 2 is Deny.
    act(() => { host.querySelector('.brief-card')!.dispatchEvent(new KeyboardEvent('keydown', { key: '2', bubbles: true })); });
    expect(sent()).toEqual([{ kind: 'brief-answer', brief_id: 'brief-1', answer: { choice: 'deny' } }]);

    act(() => usePool.setState({ briefs: [permission], briefPending: {} }));
    act(() => useDevice.setState({ allowTerminalInput: true }));
    expect(options()).toEqual(['allow', 'always', 'deny']);
    expect(host.querySelector('[data-always-withheld]')).toBeNull();
  });

  it("a done report's actions answer with the typed note, without a Send button", async () => {
    const done = brief({
      from: 'daemon', kind: 'done-report', urgency: 'fyi', title: 'Cache layer is done', answer_spec: 'action',
      blocks: [{ type: 'markdown', text: 'Added a cache.' }, { type: 'text-input', label: 'Note for the orchestrator (optional)', multiline: true }],
      actions: [{ id: 'follow-up', label: 'Propose follow-up' }, { id: 'ask-why', label: 'Ask why' }, { id: 'ok', label: 'OK' }],
    });
    usePool.setState({ briefs: [done] });
    act(() => root.render(<Card />));
    expect(() => button('Send')).toThrow();
    const field = () => host.querySelector('textarea')!;
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field(), ' metrics next ');
      field().dispatchEvent(new Event('input', { bubbles: true }));
    });
    await act(async () => { click(button('Propose follow-up')); });
    expect(sent()).toEqual([{ kind: 'brief-answer', brief_id: 'brief-1', answer: { action: 'follow-up', text: 'metrics next' } }]);

    const second = { ...done, id: 'brief-2' };
    act(() => usePool.setState({ briefs: [second], briefPending: {} }));
    act(() => root.render(<BriefCard key="brief-2" brief={second} />));
    await act(async () => { click(button('OK')); });
    expect(sent().at(-1)).toEqual({ kind: 'brief-answer', brief_id: 'brief-2', answer: { action: 'ok' } });
  });

  it('quick replies: your call, the recommended, and wait for the desk', async () => {
    act(() => root.render(<Card />));
    await act(async () => { click(button("Wait until I'm at my desk")); });
    expect(sent()).toContainEqual({ kind: 'brief-set-needs-desk', brief_id: 'brief-1', needs_desk: true });
    expect(host.querySelector('.brief-card')!.getAttribute('data-status')).toBe('open');
    expect(host.querySelector('.brief-desk')?.textContent).toBe('At your desk');
    expect(host.textContent).not.toContain("Wait until I'm at my desk");
    await act(async () => { click(button('Do the recommended')); });
    expect(sent()).toContainEqual({ kind: 'brief-answer', brief_id: 'brief-1', answer: { choice: 'drop' } });

    act(() => usePool.setState({ briefs: [brief({ id: 'brief-2' })], briefPending: {} }));
    await act(async () => { click(button('Your call')); });
    expect(sent().at(-1)).toMatchObject({ kind: 'brief-answer', brief_id: 'brief-2', answer: { text: expect.stringContaining('Your call') } });
  });
});

describe('card keys and the rec mark', () => {
  const key = (name: string, init: KeyboardEventInit = {}) => act(() => { host.querySelector('.brief-card')!.dispatchEvent(new KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true, ...init })); });

  it('numbers the choices in order, marks only the recommended one "recommended" ("rec" when compact), and 1-9 pick them', () => {
    usePool.setState({ briefs: [brief({ blocks: [{ type: 'choice', recommended: 'drop', options: [
      { id: 'keep', label: 'Keep it' }, { id: 'drop', label: 'Drop it' }, { id: 'later', label: 'Decide later' },
    ] }] })] });
    act(() => root.render(<Card />));
    const choices = [...host.querySelectorAll<HTMLElement>('.brief-choice')];
    // Recommended first, each with its key, the rec mark on that one only.
    expect(choices.map((choice) => choice.dataset.option)).toEqual(['drop', 'keep', 'later']);
    expect(choices.map((choice) => choice.querySelector('.brief-choice-n')?.textContent)).toEqual(['1', '2', '3']);
    expect(choices.map((choice) => choice.getAttribute('aria-keyshortcuts'))).toEqual(['1', '2', '3']);
    expect(choices.map((choice) => choice.querySelector('.brief-rec-badge')?.textContent ?? null)).toEqual(['recommended', null, null]);
    expect(choices[0].classList.contains('rec')).toBe(true);
    // A full card says it after the label, a word in the row's text; a compact one keeps "rec" at the end.
    expect(choices[0].querySelector('.brief-choice-text .brief-rec-badge')).not.toBeNull();
    // The footer says what the keys do.
    expect(host.querySelector('.bc-keys')?.textContent).toContain('1–3');
    // 3 picks the third; 4 does nothing.
    key('4');
    expect(sent()).toEqual([]);
    key('3');
    expect(sent()).toEqual([{ kind: 'brief-answer', brief_id: 'brief-1', answer: { choice: 'later' } }]);
  });

  it('with text to add, a number selects and Enter sends; S waits for the desk; X dismisses', async () => {
    usePool.setState({ briefs: [brief({ blocks: [...brief().blocks!, { type: 'text-input', label: 'Why?' }] })] });
    act(() => root.render(<Card />));
    key('2');
    expect(sent()).toEqual([]);
    expect(host.querySelector('[data-option="keep"]')?.getAttribute('aria-pressed')).toBe('true');
    key('Enter');
    expect(sent()).toEqual([{ kind: 'brief-answer', brief_id: 'brief-1', answer: { choice: 'keep' } }]);

    act(() => usePool.setState({ briefs: [brief({ id: 'brief-2' })], briefPending: {} }));
    act(() => root.render(<BriefCard key="brief-2" brief={brief({ id: 'brief-2' })} />));
    await act(async () => { key('s'); });
    expect(sent().at(-1)).toEqual({ kind: 'brief-set-needs-desk', brief_id: 'brief-2', needs_desk: true });
    await act(async () => { key('x'); });
    expect(sent().at(-1)).toEqual({ kind: 'brief-dismiss', brief_id: 'brief-2' });
  });

  it('Enter acknowledges an ack brief; E opens the escalation trail with its times', () => {
    const escalated = brief({ answer_spec: 'ack', blocks: [], escalated_at: String(Date.now() - 30_000), escalated_by: 'agent-orch', escalation_note: 'Yours to decide.' });
    usePool.setState({ briefs: [escalated] });
    act(() => root.render(<Card />));
    const trail = host.querySelector('.bc-trail')!;
    expect([...trail.querySelectorAll('.bc-hop > span:not(.ar)')].map((hop) => hop.textContent)).toEqual(['agent-w', 'Orchestrator', 'You']);
    expect(host.querySelector('.brief-escalation')?.textContent).toContain('Yours to decide.');
    expect(trail.hasAttribute('data-open')).toBe(false);
    key('e');
    expect(host.querySelector('.bc-trail')?.hasAttribute('data-open')).toBe(true);
    expect(host.querySelectorAll('.bc-trail time')).toHaveLength(2);
    key('Enter');
    expect(sent()).toEqual([{ kind: 'brief-answer', brief_id: 'brief-1', answer: {} }]);
  });

  it('compact cards keep "rec" at the end of the row', () => {
    usePool.setState({ briefs: [brief()] });
    act(() => root.render(<BriefCard brief={brief()} variant="compact" />));
    const recommended = host.querySelector<HTMLElement>('.brief-choice.rec')!;
    expect(recommended.querySelector(':scope > .brief-rec-badge')?.textContent).toBe('rec');
  });

  it('in the reading sheet a number chooses and Enter or Send answer sends, with the optional note; Dismiss is a quiet text button', async () => {
    usePool.setState({ briefs: [brief()] });
    act(() => root.render(<BriefCard brief={brief()} variant="sheet" />));
    const card = host.querySelector<HTMLElement>('.brief-card')!;
    expect(card.classList.contains('sheet')).toBe(true);
    expect(card.classList.contains('compact')).toBe(false);
    // The footer: hints with Esc close, Dismiss as text, one primary Send answer (disabled until something is chosen).
    expect(card.querySelector('.bc-keys')?.textContent).toContain('Esc close');
    expect(button('Dismiss').className).toContain('ghost');
    expect(card.querySelectorAll('.bc-f .btn.p')).toHaveLength(1);
    expect(button('Send answer').disabled).toBe(true);
    expect(card.querySelector<HTMLTextAreaElement>('.brief-note-field textarea')?.placeholder).toBe('Add a note for agent-w (optional)');
    key('2');
    expect(sent()).toEqual([]);
    expect(host.querySelector('[data-option="keep"]')?.getAttribute('aria-pressed')).toBe('true');
    expect(button('Send answer').disabled).toBe(false);
    key('Enter');
    expect(sent()).toEqual([{ kind: 'brief-answer', brief_id: 'brief-1', answer: { choice: 'keep' } }]);

    // With a note: the choice and the note go together.
    vi.mocked(postCmd).mockClear();
    act(() => usePool.setState({ briefs: [brief({ id: 'brief-2' })], briefPending: {} }));
    act(() => root.render(<BriefCard key="brief-2" brief={brief({ id: 'brief-2' })} variant="sheet" />));
    click(host.querySelector('[data-option="drop"]')!);
    const note = host.querySelector<HTMLTextAreaElement>('.brief-note-field textarea')!;
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(note, 'after the release');
      note.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await act(async () => { click(button('Send answer')); });
    expect(sent()).toEqual([{ kind: 'brief-answer', brief_id: 'brief-2', answer: { choice: 'drop', text: 'after the release' } }]);
  });

  it('keeps the keys out of a text field', () => {
    usePool.setState({ briefs: [brief({ blocks: [...brief().blocks!, { type: 'text-input', label: 'Why?' }] })] });
    act(() => root.render(<Card />));
    act(() => { host.querySelector('textarea')!.dispatchEvent(new KeyboardEvent('keydown', { key: '1', bubbles: true })); });
    expect(host.querySelector('[aria-pressed="true"]')).toBeNull();
    expect(sent()).toEqual([]);
  });
});

describe('inbox', () => {
  it('keeps a card and its typed text while the answer is in flight, then the error to retry', async () => {
    let fail: (error: Error) => void = () => {};
    vi.mocked(postCmd).mockImplementationOnce(() => new Promise((_, reject) => { fail = reject; }));
    usePool.setState({
      needsOpen: true,
      agents: [{ id: 'agent-w', profile: 'claude', run_id: 'run-a', pane_id: 'pane-w' }],
      attention: [{ id: 'question-att-1', label: 'Keep the retry cap?', runId: 'run-a' }],
      briefs: [brief({ kind: 'question', attempt_id: 'att-1', answer_spec: 'text', blocks: [{ type: 'text-input', label: 'Why?', multiline: true }] })],
    });
    act(() => root.render(<NeedsDrawer />));
    const field = () => host.querySelector<HTMLTextAreaElement>('.brief-card textarea')!;
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field(), 'A long careful answer');
      field().dispatchEvent(new Event('input', { bubbles: true }));
    });
    await act(async () => { click(button('Send')); });
    expect(host.querySelectorAll('.brief-card')).toHaveLength(1);
    expect(host.querySelector('.brief-outcome')?.textContent).toBe('Sending: A long careful answer…');
    await act(async () => { fail(new Error('No answer from the daemon within 15 s. Check the connection and try again.')); });
    expect(host.querySelectorAll('.brief-card')).toHaveLength(1);
    expect(host.querySelector('.brief-card [role="alert"]')?.textContent).toContain('try again');
    expect(field().value).toBe('A long careful answer');

    // Sent: the card stays, answered, until the drawer closes.
    await act(async () => { click(button('Send')); });
    expect(usePool.getState().briefOutcome['brief-1']).toBe('sent');
    expect(host.querySelectorAll('.brief-card')).toHaveLength(1);
    expect(host.querySelector('.brief-card')!.getAttribute('data-status')).toBe('answered');
  });

  it("answers a worker's question in place instead of Reply, with Open terminal beside it", () => {
    usePool.setState({
      needsOpen: true,
      agents: [{ id: 'agent-w', profile: 'claude', run_id: 'run-a', pane_id: 'pane-w' }],
      attention: [{ id: 'question-att-1', label: 'Keep the retry cap?', runId: 'run-a' }],
      briefs: [brief({ kind: 'question', attempt_id: 'att-1', pane_id: 'pane-w' })],
    });
    act(() => root.render(<NeedsDrawer />));
    expect(host.querySelectorAll('.brief-card')).toHaveLength(1);
    expect(host.querySelector('.need-card')).toBeNull();
    expect([...host.querySelectorAll('button')].some((b) => b.textContent === 'Reply')).toBe(false);
    expect(button('Open terminal')).toBeTruthy();
    expect(host.querySelector('.brief-who')?.textContent).toContain('Plan A');
  });
});
