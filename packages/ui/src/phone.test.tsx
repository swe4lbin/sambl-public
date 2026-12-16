// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from './App';
import { PanePoolCore } from './pool-core';
import { usePool, wantsFullSnapshot } from './store';
import { postCmd, sendSession } from './daemon';
import { useDevice } from './remote';
import { PhoneNotifications, usePhone, useChatSeen } from './PhoneApp';
import { AGENT_REPLY } from './plan-status';
import { setAppLinks } from './app-links';
import { DEFAULT_PLAN_SETTINGS, type RunSummary } from './runs-model';
import type { Stage } from './pipeline-model';
import type { Brief } from './briefs-model';
import { COMPOSITION_WAIT_MS } from './phone-model';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  // The snapshot never lands: the fixture below is the store.
  fetchSnapshot: vi.fn(() => new Promise(() => {})),
  postCmd: vi.fn(async () => ({})),
  sendSession: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: vi.fn(),
}));
// xterm needs a real canvas: the screen is a probe here.
vi.mock('./PhoneTermScreen', () => ({ PhoneTermScreen: ({ agentId }: { agentId: string }) => <div className="term-probe">{agentId}</div> }));

let host: HTMLDivElement;
let root: Root;

const plan = (id: string, title: string): RunSummary => ({ id, title, root: 'C:/w/shop', attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS });
const stage = (id: string, title: string, extra: Partial<Stage> = {}): Stage => ({
  id, kind: 'implementor', title, spec: 'What done means', status: 'queued', done: 0, total: 0, owner: '', accepted: true, ...extra,
});

const choiceBrief: Brief = {
  id: 'brief-1', run_id: 'run-1', stage_id: 's-1', from: 'agent-w', to: 'user', urgency: 'blocking', title: 'Keep the retry cap?', answer_spec: 'choice',
  status: 'open', source: 'journal', created_at: String(Date.now() - 60_000), updated_at: String(Date.now() - 60_000),
  blocks: [{ type: 'markdown', text: 'The v1 handlers cap retries at 3.' }, { type: 'choice', options: [{ id: 'keep', label: 'Keep it', recommended: true }, { id: 'drop', label: 'Drop it' }] }],
};

function fixture() {
  const core = new PanePoolCore();
  core.register('pane-orch', 'run-1', 'orchestrator · claude');
  const stages = [stage('s-1', 'Login form', { status: 'running' }), stage('s-2', 'Password reset', { accepted: false })];
  usePool.setState({
    core,
    conn: 'live',
    view: 'orch',
    runId: 'run-1',
    runs: [plan('run-1', 'Checkout')],
    sessions: [],
    roles: [],
    stages,
    runStages: { 'run-1': stages },
    attempts: [],
    attention: [],
    briefs: [choiceBrief],
    briefPending: {}, briefErrors: {}, briefOutcome: {}, briefRestoreErrors: {}, briefDesk: {}, briefFocusId: null,
    messages: [
      { id: 'm-1', run_id: 'run-1', from: 'orchestrator', to: 'user', message_type: 'message', subject: 'Plan ready', body: 'Two steps proposed.', created_at: String(Date.now() - 60_000) },
      { id: 'm-2', run_id: 'run-1', from: 'agent-w', to: 'orchestrator', message_type: 'message', subject: 'Worker note', body: 'not for the user', created_at: String(Date.now() - 30_000) },
    ],
    agents: [{ id: 'agent-orch', pane_id: 'pane-orch', run_id: 'run-1', profile: 'orchestrator · claude' }, { id: 'agent-w', pane_id: 'pane-w', run_id: 'run-1', profile: 'worker · claude' }],
    paneMeta: { 'pane-orch': { kind: 'agent', lifecycle: 'live', size: { cols: 100, rows: 30 } } },
    needsOpen: false,
    needsRunFilter: null,
  });
}

const tab = (name: string) => [...host.querySelectorAll<HTMLButtonElement>('.ph-tabs [role="tab"]')].find((b) => b.textContent?.includes(name))!;
const button = (label: string) => [...host.querySelectorAll<HTMLButtonElement>('button')].find((b) => b.textContent?.trim() === label || b.getAttribute('aria-label') === label);
const click = (el: Element | undefined) => act(() => { (el as HTMLElement).click(); });
const type = (el: HTMLInputElement | HTMLTextAreaElement, value: string) => act(() => {
  const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  Object.getOwnPropertyDescriptor(proto, 'value')!.set!.call(el, value);
  el.dispatchEvent(new Event('input', { bubbles: true }));
});

beforeEach(() => {
  // A 390px phone: the media query matches.
  Object.defineProperty(window, 'innerWidth', { value: 390, configurable: true });
  window.matchMedia = ((query: string) => ({ matches: query.includes('max-width'), media: query, addEventListener() {}, removeEventListener() {} })) as unknown as typeof window.matchMedia;
  vi.mocked(postCmd).mockClear();
  vi.mocked(sendSession).mockClear();
  usePhone.setState({ tab: 'briefs', planId: null, paneId: null, chatId: null });
  useChatSeen.setState({ seen: { baseline: 0, marks: {} } });
  useDevice.setState({ deviceId: 'dev-1', allowTerminalInput: false, unpaired: false });
  fixture();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('phone layout at 390px', () => {
  it('replaces the desktop shell with tabs, Briefs first with its badge', async () => {
    await act(async () => root.render(<App />));
    expect(host.querySelector('.shell')).toBeNull();
    expect(tab('Briefs').getAttribute('aria-selected')).toBe('true');
    // The proposed step and the worker's brief need you.
    expect(tab('Briefs').querySelector('.ph-badge')?.textContent).toBe('2');
    expect(host.querySelector('#needs-title')?.textContent).toBe('Needs you');

    click(tab('Plans'));
    expect(host.querySelector('.ph-board [data-plan="run-1"]')).not.toBeNull();
    click(tab('Agents'));
    expect(host.querySelector('[data-agent="agent-orch"]')?.textContent).toContain('Orchestrator');
    click(tab('Chat'));
    expect(host.querySelector('.ph-convs [data-conversation="run-1"]')).not.toBeNull();
  });

  it('shows the briefs inline as compact cards and answers a choice with one tap', async () => {
    await act(async () => root.render(<App />));
    // No list/detail split on the phone: the card itself, compact, with its body behind Details.
    expect(host.querySelector('.ph-inbox .brief-split')).toBeNull();
    const card = host.querySelector<HTMLElement>('.ph-inbox .brief-card[data-brief="brief-1"]')!;
    expect(card.classList.contains('compact')).toBe(true);
    expect(card.textContent).not.toContain('cap retries at 3');
    click([...card.querySelectorAll('button')].find((b) => b.textContent === 'Details'));
    expect(card.textContent).toContain('cap retries at 3');
    // The proposed step is a need card in the same list; the Updates segment is empty here.
    expect(host.querySelector('.ph-inbox .need-card[data-kind="approval"]')).not.toBeNull();
    click([...card.querySelectorAll<HTMLButtonElement>('.brief-choice')].find((b) => b.textContent?.includes('Keep it')));
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', expect.objectContaining({ kind: 'brief-answer', brief_id: 'brief-1', answer: { choice: 'keep' } }));
    const updates = [...host.querySelectorAll<HTMLButtonElement>('.ph-seg [role="tab"]')].find((b) => b.textContent?.startsWith('Updates'))!;
    click(updates);
    expect(host.querySelector('.ph-inbox')?.getAttribute('data-seg')).toBe('updates');
    expect(host.querySelector('.ph-inbox .ib-empty')?.textContent).toContain('No updates');
  });

  it('accepts a proposed step from the plan screen', async () => {
    await act(async () => root.render(<App />));
    click(tab('Plans'));
    click(host.querySelector('.ph-board [data-plan="run-1"]')!);
    expect(host.querySelector('#ph-plan-title')?.textContent).toBe('Checkout');
    const proposed = host.querySelector('[data-stage="s-2"]')!;
    expect(proposed.getAttribute('data-status')).toBe('proposed');
    expect(host.querySelector('[data-stage="s-1"] .ph-stage-actions')).toBeNull();
    click([...proposed.querySelectorAll('button')].find((b) => b.textContent === 'Accept'));
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', { kind: 'plan-accept-proposed', run_id: 'run-1', stage_id: 's-2' });
  });

  it('messages the orchestrator and shows only its conversation', async () => {
    await act(async () => root.render(<App />));
    click(tab('Chat'));
    click(host.querySelector('[data-conversation="run-1"]')!);
    const feed = host.querySelector('.ph-feed')!;
    expect(feed.textContent).toContain('Two steps proposed.');
    expect(feed.textContent).not.toContain('not for the user');
    type(host.querySelector('textarea')!, 'Skip the reset step for now');
    await act(async () => { host.querySelector<HTMLFormElement>('.ph-chat form')!.requestSubmit(); });
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', expect.objectContaining({
      kind: 'message-send', run_id: 'run-1', from: 'user', to: 'orchestrator', body: 'Skip the reset step for now',
    }), { requestId: expect.any(String) });
  });

  it('loads older messages only while Chat shows them, never for good', async () => {
    // docs/mobile/phone-diagnosis.md, cause 9: the full snapshot (112 MB) refetched on every event.
    usePool.setState({ omittedMessages: { 'run-1': 5 }, fullHistory: false });
    await act(async () => root.render(<App />));
    click(tab('Chat'));
    click(host.querySelector('[data-conversation="run-1"]')!);
    click(button('Load older messages'));
    expect(usePool.getState().fullHistory).toBe(true);
    // Not only in the Plan view: the phone's view need not be 'orch'.
    usePool.setState({ view: 'home' });
    expect(wantsFullSnapshot(usePool.getState())).toBe(true);
    click(tab('Briefs'));
    expect(usePool.getState().fullHistory).toBe(false);
    expect(wantsFullSnapshot(usePool.getState())).toBe(false);
    // Back to the list closes it too.
    click(tab('Chat'));
    click(button('Load older messages'));
    expect(usePool.getState().fullHistory).toBe(true);
    click(button('All conversations'));
    expect(usePool.getState().fullHistory).toBe(false);
  });

  it('offers the workspace Coordinator first and chats with it in its role run', async () => {
    // The plan's reply is newer: the Coordinator still heads the list.
    usePool.setState((s) => ({
      roles: [{ id: 'role:coordinator', name: 'Coordinator', workspace_id: 'root:c:/w/shop', run_id: 'role-coordinator-shop', charter: '', created_at: '1', created_by: 'daemon', updated_at: '1', budget_tokens: 1, budget_wakes: 1, builtin: true }],
      messages: [...s.messages, { id: 'm-c', run_id: 'role-coordinator-shop', from: 'role:coordinator', to: 'user', message_type: 'message', subject: 'Noted', body: 'Saved: release Fridays only.', created_at: String(Date.now() - 120_000) }],
    }));
    await act(async () => root.render(<App />));
    // run-1 stays selected: the Coordinator is still the chat the tab opens on.
    click(tab('Chat'));
    expect(host.querySelector('#ph-chat-title')?.textContent).toBe('Coordinator');
    // Back shows the list, the Coordinator first.
    click(button('All conversations'));
    const first = host.querySelector<HTMLElement>('.ph-convs [data-conversation]')!;
    expect(first.dataset.conversation).toBe('role-coordinator-shop');
    expect(first.querySelector('b')?.textContent).toBe('Coordinator');
    expect(first.querySelector('.ph-conv-sub')?.textContent).toBe('shop');
    click(first);
    expect(host.querySelector('#ph-chat-title')?.textContent).toBe('Coordinator');
    expect(host.querySelector('textarea')?.getAttribute('aria-label')).toBe('Message the Coordinator');
    const feed = host.querySelector('.ph-feed')!;
    expect(feed.textContent).toContain('Saved: release Fridays only.');
    expect(feed.textContent).not.toContain('Two steps proposed.');
    expect(feed.querySelector('small')?.textContent).toMatch(/^Coordinator/);
    type(host.querySelector('textarea')!, 'Ship 2.0.16 tomorrow');
    await act(async () => { host.querySelector<HTMLFormElement>('.ph-chat form')!.requestSubmit(); });
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', expect.objectContaining({
      kind: 'message-send', run_id: 'role-coordinator-shop', from: 'user', to: 'role:coordinator', body: 'Ship 2.0.16 tomorrow',
    }), { requestId: expect.any(String) });
  });

  it("shows a Coordinator's `--to user` reply and its turn summary as they arrive, signed Coordinator", async () => {
    usePool.setState({
      roles: [{ id: 'role:coordinator', name: 'Coordinator', workspace_id: 'root:c:/w/shop', run_id: 'role-coordinator-ba081485', charter: '', created_at: '1', created_by: 'daemon', updated_at: '1', budget_tokens: 1, budget_wakes: 1, builtin: true }],
    });
    await act(async () => root.render(<App />));
    click(tab('Chat'));
    const feed = host.querySelector('.ph-feed')!;
    expect(feed.textContent).toContain('No messages with the Coordinator yet');
    // The daemon journals both from the Coordinator pane's agent id; the next snapshot carries them.
    await act(async () => usePool.setState((s) => ({
      messages: [
        ...s.messages,
        { id: 'm-ask', run_id: 'role-coordinator-ba081485', from: 'user', to: 'role:coordinator', message_type: 'message', subject: 'Start the plan', body: 'Start the plan', created_at: String(Date.now() - 30_000) },
        { id: 'm-reply', run_id: 'role-coordinator-ba081485', from: 'agent-coord', to: 'user', message_type: 'message', subject: '', body: 'Starting it now.', created_at: String(Date.now() - 20_000) },
        { id: 'm-summary', run_id: 'role-coordinator-ba081485', from: 'agent-coord', to: 'user', message_type: 'agent_reply', subject: '', body: 'Done: plan started.', created_at: String(Date.now() - 10_000) },
      ],
    })));
    const lines = [...feed.querySelectorAll<HTMLElement>('.ph-msg')];
    expect(lines.map((l) => l.dataset.message)).toEqual(['m-ask', 'm-reply', 'm-summary']);
    expect(lines.map((l) => l.classList.contains('agent'))).toEqual([false, true, true]);
    expect(lines.map((l) => l.querySelector('small')?.textContent?.split(' · ')[0])).toEqual(['You', 'Coordinator', 'Coordinator']);
  });

  it('shows the terminal read-only unless the device may type', async () => {
    await act(async () => root.render(<App />));
    click(tab('Agents'));
    click(host.querySelector('[data-agent="agent-orch"]')!);
    await act(async () => {});
    expect(host.querySelector('.term-probe')?.textContent).toBe('agent-orch');
    expect(host.querySelector('[data-readonly]')).not.toBeNull();
    expect(host.querySelector('.ph-input')).toBeNull();

    act(() => useDevice.setState({ allowTerminalInput: true }));
    expect(host.querySelector('[data-readonly]')).toBeNull();
    click(button('Ctrl+C'));
    expect(sendSession).toHaveBeenCalledWith('http://daemon.test', 'agent-orch', '\x03');
    // Never a resize: the phone only watches the PTY.
    expect(vi.mocked(postCmd).mock.calls.some(([, params]) => (params as { kind: string }).kind === 'session-resize')).toBe(false);
  });

  it('attaches a photo: uploads it for the pane and types its path as a paste, without Enter', async () => {
    useDevice.setState({ allowTerminalInput: true });
    const fetchMock = vi.fn(async (url: string, init: RequestInit) => {
      expect(url).toMatch(/\/panes\/[^/]+\/attachments/);
      const name = decodeURIComponent((init.headers as Record<string, string>)['X-Sambl-File-Name']);
      return new Response(JSON.stringify({ path: `C:\\scratch\\attachments\\${name}` }), { status: 200 });
    });
    vi.stubGlobal('fetch', fetchMock);
    try {
      await act(async () => root.render(<App />));
      click(tab('Agents'));
      click(host.querySelector('[data-agent="agent-orch"]')!);
      await act(async () => {});
      expect(button('Attach a photo or file')).not.toBeNull();
      const picker = host.querySelector<HTMLInputElement>('[data-attach-picker]')!;
      const photo = new File(['jpeg'], 'IMG 0042.jpg', { type: 'image/jpeg' });
      Object.defineProperty(picker, 'files', { value: [photo], configurable: true });
      await act(async () => { picker.dispatchEvent(new Event('change', { bubbles: true })); });
      await act(async () => {});

      expect(fetchMock).toHaveBeenCalledTimes(1);
      expect(sendSession).toHaveBeenCalledWith('http://daemon.test', 'agent-orch', '\x1b[200~"C:\\scratch\\attachments\\IMG 0042.jpg"\x1b[201~');
      expect(vi.mocked(sendSession).mock.calls.at(-1)![2]).not.toMatch(/\r/);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('sends a typed line once even when Send is pressed twice on a slow link', async () => {
    useDevice.setState({ allowTerminalInput: true });
    let finish: () => void = () => {};
    vi.mocked(postCmd).mockImplementationOnce(() => new Promise((resolve) => { finish = () => resolve({}); }));
    await act(async () => root.render(<App />));
    click(tab('Agents'));
    click(host.querySelector('[data-agent="agent-orch"]')!);
    await act(async () => {});
    type(host.querySelector<HTMLInputElement>('.ph-input input')!, 'run the tests');
    const form = host.querySelector<HTMLFormElement>('.ph-input .ph-compose')!;
    await act(async () => { form.requestSubmit(); });
    await act(async () => { form.requestSubmit(); });
    const sends = () => vi.mocked(postCmd).mock.calls.filter(([, params]) => (params as { kind: string }).kind === 'session-send');
    expect(sends()).toHaveLength(1);
    expect(sends()[0][1]).toMatchObject({ agent_id: 'agent-orch', text: 'run the tests', raw: false });
    await act(async () => { finish(); });
    expect(host.querySelector<HTMLInputElement>('.ph-input input')!.value).toBe('');
  });

  describe('chat as a messenger', () => {
    const addSession = () => usePool.setState((s) => ({
      sessions: [{ id: 'sess-1', title: 'Fix flaky login', root: 'C:/w/shop', agentCli: 'claude', mode: 'main', state: 'open', cwd: 'C:/w/shop', archived: false }],
      agents: [...s.agents, { id: 'agent-s', pane_id: 'pane-s', run_id: 'sess-1', profile: 'claude' }],
      messages: [...s.messages, { id: 'r-s', run_id: 'sess-1', from: 'agent-s', to: 'user', message_type: AGENT_REPLY, subject: 'Fixed', body: 'Fixed the flaky wait.', created_at: String(Date.now() - 10_000) }],
    }));
    const rows = () => [...host.querySelectorAll<HTMLElement>('.ph-convs [data-conversation]')];

    it('lists conversations newest first with the last line, time and an unread mark that opening clears', async () => {
      addSession();
      await act(async () => root.render(<App />));
      click(tab('Chat'));
      expect(rows().map((row) => row.dataset.conversation)).toEqual(['sess-1', 'run-1']);
      const session = rows()[0];
      expect(session.querySelector('.ph-conv-last')?.textContent).toBe('Fixed the flaky wait.');
      expect(session.querySelector('time')?.textContent).toBeTruthy();
      expect(rows().every((row) => row.querySelector('.ph-unread'))).toBe(true);
      click(rows()[1]);
      expect(host.querySelector('#ph-chat-title')?.textContent).toBe('Checkout');
      click(button('All conversations'));
      expect(rows()[1].querySelector('.ph-unread')).toBeNull();
      expect(rows()[0].querySelector('.ph-unread')).not.toBeNull();
      // A new reply makes it unread again and moves it to the top.
      await act(async () => usePool.setState((s) => ({ messages: [...s.messages, { id: 'r-2', run_id: 'run-1', from: 'agent-orch', to: 'user', message_type: AGENT_REPLY, subject: 'Done', body: 'Done.', created_at: String(Date.now() + 1_000) }] })));
      expect(rows()[0].dataset.conversation).toBe('run-1');
      expect(rows()[0].querySelector('.ph-unread')).not.toBeNull();
    });

    it('shows replies as markdown bubbles oldest first, web links opening a new tab, long replies folded', async () => {
      const long = `Summary first.\n\n${Array.from({ length: 20 }, (_, n) => `- point ${n}`).join('\n')}`;
      usePool.setState((s) => ({ messages: [
        ...s.messages,
        { id: 'u-1', run_id: 'run-1', from: 'user', to: 'orchestrator', message_type: 'message', subject: 'Status?', body: 'Status?', created_at: String(Date.now() - 20_000) },
        { id: 'r-1', run_id: 'run-1', from: 'agent-orch', to: 'user', message_type: AGENT_REPLY, subject: 'See the PR', body: 'See **the PR**: [#12](https://example.com/pr/12)', created_at: String(Date.now() - 10_000) },
        { id: 'r-long', run_id: 'run-1', from: 'agent-orch', to: 'user', message_type: AGENT_REPLY, subject: 'Summary first.', body: long, created_at: String(Date.now() - 5_000) },
      ] }));
      usePhone.setState({ tab: 'chat', chatId: 'run-1' });
      await act(async () => root.render(<App />));
      const bubbles = [...host.querySelectorAll<HTMLElement>('.ph-feed .ph-msg')];
      expect(bubbles.map((b) => [b.dataset.message, b.classList.contains('user') ? 'user' : 'agent'])).toEqual([['m-1', 'agent'], ['u-1', 'user'], ['r-1', 'agent'], ['r-long', 'agent']]);
      const reply = bubbles[2];
      // The TL;DR subject is not repeated over the reply.
      expect(reply.querySelector(':scope > b')).toBeNull();
      expect(reply.querySelector('small')?.textContent).toMatch(/^Orchestrator · /);
      expect(bubbles[1].querySelector('small')?.textContent).toMatch(/^You · /);
      expect(reply.querySelector('strong')?.textContent).toBe('the PR');
      const link = reply.querySelector<HTMLAnchorElement>('a[href="https://example.com/pr/12"]')!;
      expect(link.target).toBe('_blank');
      const folded = bubbles[3];
      expect(folded.hasAttribute('data-folded')).toBe(true);
      click([...folded.querySelectorAll('button')].find((b) => b.textContent === 'Show more'));
      expect(folded.hasAttribute('data-folded')).toBe(false);
      expect(bubbles[1].hasAttribute('data-folded')).toBe(false);
      expect(bubbles[2].querySelector('.ph-more')).toBeNull();
    });

    it('sends from the composer, shows the line at once and "working…" until the turn ends', async () => {
      let finish = () => {};
      vi.mocked(postCmd).mockImplementationOnce(() => new Promise((resolve) => { finish = () => resolve({}); }));
      usePhone.setState({ tab: 'chat', chatId: 'run-1' });
      await act(async () => root.render(<App />));
      expect(host.querySelector('[data-working]')).toBeNull();
      const field = host.querySelector<HTMLTextAreaElement>('.ph-chat-compose textarea')!;
      type(field, 'Skip the reset step\nand land it');
      await act(async () => { host.querySelector<HTMLFormElement>('.ph-chat-compose')!.requestSubmit(); });
      expect(postCmd).toHaveBeenCalledWith('http://daemon.test', expect.objectContaining({
        kind: 'message-send', run_id: 'run-1', from: 'user', to: 'orchestrator', subject: 'Skip the reset step', body: 'Skip the reset step\nand land it',
      }), { requestId: expect.any(String) });
      expect(field.value).toBe('');
      const pending = host.querySelector<HTMLElement>('.ph-msg[data-pending]')!;
      expect(pending.textContent).toContain('Skip the reset step');
      expect(pending.textContent).toContain('Sending…');
      expect(host.querySelector('[data-working]')).not.toBeNull();
      await act(async () => { finish(); });
      // The daemon's copy replaces the pending line; the agent is still in its turn.
      await act(async () => usePool.setState((s) => ({ messages: [...s.messages, { id: 'u-9', run_id: 'run-1', from: 'user', to: 'orchestrator', message_type: 'message', subject: 'Skip the reset step', body: 'Skip the reset step\nand land it', created_at: String(Date.now()) }] })));
      expect(host.querySelector('.ph-msg[data-pending]')).toBeNull();
      expect(host.querySelector('.ph-msg[data-message="u-9"]')).not.toBeNull();
      expect(host.querySelector('[data-working]')).not.toBeNull();
      // The turn ends: the reply and the daemon's waiting item.
      await act(async () => usePool.setState((s) => ({
        messages: [...s.messages, { id: 'r-9', run_id: 'run-1', from: 'agent-orch', to: 'user', message_type: AGENT_REPLY, subject: 'Skipped', body: 'Skipped it.', created_at: String(Date.now() + 1) }],
        attention: [{ id: 'waiting-agent-orch', kind: 'waiting', waiting: 'replied', runId: 'run-1', agentId: 'agent-orch', paneId: 'pane-orch', label: 'Skipped it.' }],
      })));
      expect(host.querySelector('[data-working]')).toBeNull();
      expect(host.querySelector('.ph-feed')!.lastElementChild?.textContent).toContain('Skipped it.');
    });

    it('keeps a failed line with Retry, and lines starting with / or ! need terminal input', async () => {
      vi.mocked(postCmd).mockRejectedValueOnce(new Error('daemon unreachable'));
      usePhone.setState({ tab: 'chat', chatId: 'run-1' });
      await act(async () => root.render(<App />));
      type(host.querySelector('textarea')!, 'Land it');
      await act(async () => { host.querySelector<HTMLFormElement>('.ph-chat-compose')!.requestSubmit(); });
      const failed = host.querySelector<HTMLElement>('.ph-msg[data-pending]')!;
      expect(failed.textContent).toContain('Not sent: daemon unreachable');
      // Nothing went out, so the agent is not working on it.
      expect(host.querySelector('[data-working]')).toBeNull();
      await act(async () => { click(button('Retry')); });
      expect(postCmd).toHaveBeenCalledTimes(2);
      expect(host.querySelectorAll('.ph-msg[data-pending]')).toHaveLength(1);
      expect(host.querySelector('.ph-msg[data-pending]')!.textContent).toContain('Sending…');

      type(host.querySelector('textarea')!, '/model opus');
      expect(host.querySelector('[data-command-line]')).not.toBeNull();
      expect(button('Send')!.disabled).toBe(true);
    });

    it('opens a conversation from a plan and from an agent card', async () => {
      addSession();
      usePool.setState({ attempts: [{ id: 'att-w', number: 1, run_id: 'run-1', stage_id: 's-1', agent_id: 'agent-w', status: 'running' }] as never });
      await act(async () => root.render(<App />));
      click(tab('Plans'));
      click(host.querySelector('.ph-board [data-plan="run-1"]')!);
      click(host.querySelector('.ph-plan [data-chat="run-1"]')!);
      expect(tab('Chat').getAttribute('aria-selected')).toBe('true');
      expect(host.querySelector('#ph-chat-title')?.textContent).toBe('Checkout');
      click(tab('Agents'));
      // Workers have no conversation of their own; the session's agent does.
      expect(host.querySelectorAll('button.ph-card-chat')).toHaveLength(2);
      click(host.querySelector('.ph-card-chat[data-chat="sess-1"]')!);
      expect(host.querySelector('#ph-chat-title')?.textContent).toBe('Fix flaky login');
      // Tapping Chat again goes back to the list.
      click(tab('Chat'));
      expect(host.querySelector('.ph-convs')).not.toBeNull();
    });
  });

  describe('v6 polish', () => {
    /** The worker of step s-1 runs in pane-w, 17 minutes in. */
    const workerRuns = () => {
      usePool.getState().core.register('pane-w', 'run-1', 'Login form');
      usePool.setState((s) => ({
        attempts: [{ id: 'att-w', number: 1, run_id: 'run-1', stage_id: 's-1', agent_id: 'agent-w', status: 'running', started_at: String(Date.now() - 17 * 60_000) }] as never,
        paneMeta: { ...s.paneMeta, 'pane-w': { kind: 'agent', lifecycle: 'live', activityTitle: 'Writing the form validation' } },
      }));
    };

    it('lists plans as 56 px rows: v6 mark, one-line title with its tinted need count, the Overview Now line', async () => {
      await act(async () => root.render(<App />));
      click(tab('Plans'));
      const row = host.querySelector('.ph-plans .ph-prow[data-plan="run-1"]')!;
      expect(row.querySelector('.smark')).not.toBeNull();
      expect(row.querySelector('.ph-prow-top .t')?.textContent).toBe('Checkout');
      // The worker's brief and the proposed step.
      expect(row.querySelector('.badge.need')?.textContent).toBe('2');
      expect(row.querySelector('.ph-prow-now')?.textContent).toContain('1 Login form');
      expect(host.querySelector('.ph-ws-h')?.textContent).toContain('shop');
      click(row);
      expect(host.querySelector('#ph-plan-title')?.textContent).toBe('Checkout');
    });

    it('pins a kept plan and puts the last contact after the Now line, never a made-up time', async () => {
      const setRun = (extra: Partial<RunSummary>) => act(() => usePool.setState((s) => ({ runs: s.runs.map((r) => (r.id === 'run-1' ? { ...r, ...extra } : r)) })));
      await setRun({ kept: true, contactRecorded: true, lastUserContact: { at: String(Date.now() - 3 * 86_400_000 - 3_600_000), kind: 'chat' } });
      await act(async () => root.render(<App />));
      click(tab('Plans'));
      const row = () => host.querySelector('.ph-plans .ph-prow[data-plan="run-1"]')!;
      expect(row().querySelector('.ph-prow-top .pin-mark')).not.toBeNull();
      expect(row().querySelector('.ph-prow-sub .contact-hint')?.textContent).toBe('talked 3d ago');
      await setRun({ kept: false, contactRecorded: false, lastUserContact: { at: String(Date.now() - 20 * 86_400_000 - 3_600_000), kind: 'brief_answer', backfilled: true } });
      expect(row().querySelector('.pin-mark')).toBeNull();
      expect(row().querySelector('.contact-hint')?.textContent).toBe('backfilled 20d ago');
      await setRun({ lastUserContact: null });
      expect(row().querySelector('.contact-hint')?.textContent).toBe('no recorded contact');
      expect(row().querySelector('.contact-hint')?.getAttribute('title')).toMatch(/unknown/);
    });

    it('opens a plan on its needs, what runs now and the steps with mark, kind and time', async () => {
      workerRuns();
      await act(async () => root.render(<App />));
      click(tab('Plans'));
      click(host.querySelector('.ph-plans [data-plan="run-1"]')!);
      const screen = host.querySelector('.ph-plan')!;
      // Header: the status mark and progress; Chat and Pause stay quiet icons; Land waits until the plan is ready.
      expect(screen.querySelector('.ph-plan-head .ph-status .smark')).not.toBeNull();
      expect(screen.querySelector('.ph-plan-head [data-chat="run-1"]')).not.toBeNull();
      expect(screen.querySelector('.ph-plan-head .land-btn')).toBeNull();
      // Needs you first, as rows: the brief and the proposed step.
      const blocks = [...screen.querySelectorAll('.ph-block')].map((block) => block.getAttribute('aria-label'));
      expect(blocks).toEqual(['Needs you', 'Now', 'Steps']);
      expect([...screen.querySelectorAll('.ph-need-row')].map((row) => row.getAttribute('data-kind'))).toEqual(expect.arrayContaining(['question', 'approval']));
      // Now: the step and what its agent does.
      const now = screen.querySelector('.ph-now-row[data-step="s-1"]')!;
      expect(now.textContent).toContain('Login form');
      expect(now.textContent).toContain('Writing the form validation');
      // Steps: v6 marks, kind and time.
      expect(screen.querySelector('[data-stage="s-1"]')?.getAttribute('data-mark')).toBe('need');
      expect(screen.querySelector('[data-stage="s-1"] .ph-stage-sub')?.textContent).toBe('implementor · 17m');

      click(screen.querySelector('.ph-pause')!);
      expect(postCmd).toHaveBeenCalledWith('http://daemon.test', expect.objectContaining({ kind: 'run-set-paused', run_id: 'run-1', paused: true }));
      // The running step opens its agent's terminal.
      click(now);
      expect(tab('Agents').getAttribute('aria-selected')).toBe('true');
      expect(host.querySelector('#ph-term-title')?.textContent).toBe('Login form');
    });

    it('opens a brief of the plan on the Briefs tab, filtered to the plan', async () => {
      await act(async () => root.render(<App />));
      click(tab('Plans'));
      click(host.querySelector('.ph-plans [data-plan="run-1"]')!);
      click(host.querySelector('.ph-need-row[data-brief="brief-1"]')!);
      expect(tab('Briefs').getAttribute('aria-selected')).toBe('true');
      expect(usePool.getState().needsRunFilter).toBe('run-1');
      // The inbox shows the brief (and took the focus request).
      expect(host.querySelector('.ph-inbox .brief-card[data-brief="brief-1"]')).not.toBeNull();
    });

    it('shows the latest reply above the terminal, readable, with status and time; it folds and the input bar stays', async () => {
      useDevice.setState({ allowTerminalInput: true });
      usePool.setState((s) => ({
        messages: [...s.messages,
          { id: 'r-1', run_id: 'run-1', from: 'agent-orch', to: 'user', message_type: AGENT_REPLY, subject: 'Older', body: 'An older reply', created_at: String(Date.now() - 20 * 60_000) },
          { id: 'r-2', run_id: 'run-1', from: 'agent-orch', to: 'user', message_type: AGENT_REPLY, subject: 'Plan ready', body: 'The plan has **two steps**.\n\nShall I start?', created_at: String(Date.now() - 4 * 60_000) },
        ],
        attention: [{ id: 'waiting-pane-orch', kind: 'waiting', waiting: 'question', label: 'Shall I start?', runId: 'run-1', paneId: 'pane-orch', agentId: 'agent-orch' }],
      }));
      await act(async () => root.render(<App />));
      click(tab('Agents'));
      click(host.querySelector('[data-agent="agent-orch"]')!);
      await act(async () => {});
      const screen = host.querySelector('.ph-terminal')!;
      const order = [...screen.children].map((el) => el.className.split(' ')[0]);
      expect(order.indexOf('ph-reply')).toBeLessThan(order.indexOf('term-probe'));
      expect(order.indexOf('term-probe')).toBeLessThan(order.indexOf('ph-input'));
      const reply = screen.querySelector('.ph-reply')!;
      expect(reply.querySelector('.ph-reply-body .md strong')?.textContent).toBe('two steps');
      expect(reply.textContent).not.toContain('An older reply');
      expect(reply.querySelector('.ph-reply-meta')?.textContent).toBe('Waits on you · 4m ago');
      // Folds to one line; the choice holds for the next agent.
      click(reply.querySelector('.ph-reply-head')!);
      expect(reply.querySelector('.ph-reply-body')).toBeNull();
      expect(reply.querySelector('.ph-reply-peek')?.textContent).toBe('The plan has two steps. Shall I start?');
      expect(usePhone.getState().replyOpen).toBe(false);
      act(() => usePhone.setState({ replyOpen: true }));
      // The input bar works as before.
      type(screen.querySelector<HTMLInputElement>('.ph-input input')!, 'go on');
      await act(async () => { screen.querySelector<HTMLFormElement>('.ph-compose')!.requestSubmit(); });
      expect(postCmd).toHaveBeenCalledWith('http://daemon.test', { kind: 'session-send', agent_id: 'agent-orch', text: 'go on', raw: false });
    });

    it('says when an agent has not replied yet', async () => {
      await act(async () => root.render(<App />));
      click(tab('Agents'));
      click(host.querySelector('[data-agent="agent-orch"]')!);
      await act(async () => {});
      expect(host.querySelector('.ph-reply[data-empty]')?.textContent).toContain('No reply yet');
      expect(host.querySelector('.ph-reply-body')).toBeNull();
    });

    it('fits the layout above the iOS keyboard (visualViewport) so the input bar stays on it', async () => {
      useDevice.setState({ allowTerminalInput: true });
      const viewport = Object.assign(new EventTarget(), { height: 844, offsetTop: 0 });
      Object.defineProperty(window, 'visualViewport', { value: viewport, configurable: true });
      Object.defineProperty(window, 'innerHeight', { value: 844, configurable: true });
      try {
        await act(async () => root.render(<App />));
        click(tab('Agents'));
        click(host.querySelector('[data-agent="agent-orch"]')!);
        await act(async () => {});
        expect(host.querySelector('.phone')?.hasAttribute('data-keyboard')).toBe(false);
        act(() => { viewport.height = 420; viewport.dispatchEvent(new Event('resize')); });
        const phone = host.querySelector<HTMLElement>('.phone')!;
        expect(phone.hasAttribute('data-keyboard')).toBe(true);
        expect(phone.style.height).toBe('420px');
        expect(phone.querySelector('.ph-input input')).not.toBeNull();
      } finally {
        Object.defineProperty(window, 'visualViewport', { value: undefined, configurable: true });
      }
    });
  });
});

// docs/mobile/notifications.md: an iPhone with the Sambl app opens briefs there from the web app.
describe('the Sambl iPhone app on the same phone', () => {
  afterEach(() => {
    act(() => setAppLinks(false));
    vi.unstubAllGlobals();
  });

  it('is offered on an iPhone; once on, brief cards link to the app with this address and device', async () => {
    vi.stubGlobal('navigator', { ...navigator, userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_3 like Mac OS X)', maxTouchPoints: 5 });
    await act(async () => root.render(<PhoneNotifications onClose={() => {}} />));
    const toggle = [...host.querySelectorAll<HTMLLabelElement>('.ph-switch')].find((l) => l.textContent?.includes('This phone has the Sambl app'))!;
    expect(toggle.querySelector('input')!.checked).toBe(false);
    click(toggle.querySelector('input')!);
    expect(toggle.querySelector('input')!.checked).toBe(true);
    expect(localStorage.getItem('sambl.appLinks')).toBe('1');

    await act(async () => root.render(<App />));
    const card = host.querySelector<HTMLElement>('.ph-inbox .brief-card[data-brief="brief-1"]')!;
    const link = card.querySelector<HTMLAnchorElement>('a.brief-app')!;
    expect(link.textContent).toBe('Open in the app');
    expect(link.getAttribute('href')).toBe(`sambl://brief/brief-1?origin=${encodeURIComponent(location.origin)}&web_device=dev-1`);
  });

  it('is not offered on other phones while off, and cards have no app link', async () => {
    vi.stubGlobal('navigator', { ...navigator, userAgent: 'Mozilla/5.0 (Linux; Android 15; Pixel 9)', maxTouchPoints: 5 });
    await act(async () => root.render(<PhoneNotifications onClose={() => {}} />));
    expect(host.textContent).not.toContain('This phone has the Sambl app');
    await act(async () => root.render(<App />));
    expect(host.querySelector('a.brief-app')).toBeNull();
  });
});

// Repros of the phone chat bugs of run-450575 (docs/investigations/2026-12-phone-chat-cut-and-duplicate.md),
// on the phone web Chat's send path. They were expected failures (`it.fails`) until the stage named on
// each was done.
describe('phone web Chat send (repro, run-450575)', () => {
  const openCoordinatorChat = async () => {
    await act(async () => root.render(<App />));
    click(tab('Chat'));
    click(host.querySelector('[data-conversation="run-1"]')!);
  };
  const messageSends = () => vi.mocked(postCmd).mock.calls.filter(([, params]) => (params as { kind: string }).kind === 'message-send');
  /** The idempotency key a send carries, wherever the fix puts it (the command or postCmd's options). */
  const keyOf = (call: unknown[]) => (call[1] as { request_id?: string }).request_id ?? (call[2] as { requestId?: string } | undefined)?.requestId;

  // stage-450587 "One Send is one message": ChatThread.send posts message-send without a request id
  // (PhoneApp.tsx send/postCmd), so the daemon's replay layer (replay.rs) cannot tell Retry from a
  // new message. A send that timed out on the phone may still have been applied (postCmd's 15 s
  // message-send timeout says "Safe to try again"); Retry then makes a second message.
  it('two submits before a re-render post one message', async () => {
    await openCoordinatorChat();
    type(host.querySelector('textarea')!, 'Cloud plan do');
    await act(async () => {
      const form = host.querySelector<HTMLFormElement>('.ph-chat form')!;
      form.requestSubmit();
      form.requestSubmit();
    });
    expect(messageSends()).toHaveLength(1);
    expect(keyOf(messageSends()[0]!)).toBeTruthy();
    expect(host.querySelector('textarea')!.value).toBe('');
  });

  it('Retry after a refused send takes a fresh request id (the daemon applied nothing)', async () => {
    vi.mocked(postCmd).mockImplementationOnce(async () => { throw Object.assign(new Error('rejected: unknown run'), { rpcCode: -32000 }); });
    await openCoordinatorChat();
    type(host.querySelector('textarea')!, 'Skip the reset step for now');
    await act(async () => { host.querySelector<HTMLFormElement>('.ph-chat form')!.requestSubmit(); });
    await act(async () => {});
    await act(async () => { host.querySelector<HTMLButtonElement>('.ph-retry')!.click(); });
    const [first, again] = messageSends();
    expect(keyOf(again!)).toBeTruthy();
    expect(keyOf(again!)).not.toBe(keyOf(first!));
  });

  it('Retry after a timed-out send resends under the first send\'s request id', async () => {
    vi.mocked(postCmd).mockImplementationOnce(async () => { throw new Error('The computer did not answer message-send in 15 s; it may or may not have run it.'); });
    await openCoordinatorChat();
    type(host.querySelector('textarea')!, 'Skip the reset step for now');
    await act(async () => { host.querySelector<HTMLFormElement>('.ph-chat form')!.requestSubmit(); });
    await act(async () => {});
    await act(async () => { host.querySelector<HTMLButtonElement>('.ph-retry')!.click(); });
    expect(messageSends()).toHaveLength(2);
    const [first, again] = messageSends();
    expect(keyOf(first)).toBeTruthy();
    expect(keyOf(again)).toBe(keyOf(first));
  });

  // stage-450586 "Send sends what is on screen": ChatComposer.submit reads the `text` state, which
  // holds the word being composed only as far as the last input event. Send's pointerdown is
  // prevented (the field keeps focus), so an open composition (predictive text, autocorrect,
  // dictation) is committed after the submit: the message ends with the cut word and the committed
  // text lands in the box that was just cleared.
  it('a composition committed after Send is pressed goes with the message and leaves the box empty', async () => {
    await openCoordinatorChat();
    const field = host.querySelector('textarea')!;
    act(() => { field.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
    type(field, 'Cloud plan do');
    await act(async () => {
      host.querySelector<HTMLFormElement>('.ph-chat form')!.requestSubmit();
      // The keyboard commits the word it was composing right after the tap.
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, 'Cloud plan done?');
      field.dispatchEvent(new Event('input', { bubbles: true }));
      field.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, data: 'done?' }));
    });
    await act(async () => {});
    expect(messageSends().map(([, params]) => (params as { body: string }).body)).toEqual(['Cloud plan done?']);
    expect(host.querySelector('textarea')!.value).toBe('');
  });

  /** What the keyboard does: the field's value changes, then input (React's onChange). */
  const commit = (field: HTMLTextAreaElement, value: string) => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, value);
    field.dispatchEvent(new Event('input', { bubbles: true }));
  };
  const bodies = () => messageSends().map(([, params]) => (params as { body: string }).body);

  // stage-450586. Ctrl/⌘+Enter while the keyboard composes waits for the commit, like Send.
  it('Enter during a composition sends the committed text once', async () => {
    await openCoordinatorChat();
    const field = host.querySelector('textarea')!;
    act(() => { field.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
    type(field, 'Cloud plan do');
    await act(async () => {
      field.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, bubbles: true, isComposing: true }));
      field.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, bubbles: true, isComposing: true }));
    });
    expect(messageSends()).toHaveLength(0);
    await act(async () => {
      commit(field, 'Cloud plan done?');
      field.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, data: 'done?' }));
    });
    expect(bodies()).toEqual(['Cloud plan done?']);
    expect(field.value).toBe('');
  });

  // stage-450586. Safari may fire compositionend before the input that carries the commit: the
  // field already holds the committed text, and the late input finds the box empty.
  it('compositionend before its input event still sends the committed text', async () => {
    await openCoordinatorChat();
    const field = host.querySelector('textarea')!;
    act(() => { field.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
    type(field, 'Cloud plan do');
    await act(async () => {
      host.querySelector<HTMLFormElement>('.ph-chat form')!.requestSubmit();
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, 'Cloud plan done?');
      field.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, data: 'done?' }));
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(bodies()).toEqual(['Cloud plan done?']);
    expect(field.value).toBe('');
  });

  // stage-450586. A commit after the box was emptied (message-452652 "Done?", message-450557
  // "Determine") does not stay in the box; the next message typed letter by letter does.
  it('a late commit of the sent word does not come back into the emptied box', async () => {
    await openCoordinatorChat();
    const field = host.querySelector('textarea')!;
    type(field, 'Cloud plan do');
    await act(async () => { host.querySelector<HTMLFormElement>('.ph-chat form')!.requestSubmit(); });
    expect(bodies()).toEqual(['Cloud plan do']);
    act(() => commit(field, 'Done'));
    expect(field.value).toBe('');
    act(() => commit(field, 'Cloud plan done '));
    expect(field.value).toBe('');
    type(field, 'N');
    type(field, 'Next');
    expect(field.value).toBe('Next');
  });

  it('a composition that never ends is sent as the field shows it after a second', async () => {
    vi.useFakeTimers();
    try {
      await openCoordinatorChat();
      const field = host.querySelector('textarea')!;
      act(() => { field.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
      type(field, 'Cloud plan done');
      await act(async () => { host.querySelector<HTMLFormElement>('.ph-chat form')!.requestSubmit(); });
      expect(messageSends()).toHaveLength(0);
      await act(async () => { vi.advanceTimersByTime(COMPOSITION_WAIT_MS); });
      expect(bodies()).toEqual(['Cloud plan done']);
      expect(field.value).toBe('');
    } finally {
      vi.useRealTimers();
    }
  });
});
