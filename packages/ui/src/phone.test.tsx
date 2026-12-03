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
import { PhoneNotifications, usePhone } from './PhoneApp';
import { setAppLinks } from './app-links';
import { DEFAULT_PLAN_SETTINGS, type RunSummary } from './runs-model';
import type { Stage } from './pipeline-model';
import type { Brief } from './briefs-model';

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
    expect(host.querySelector('select[aria-label="Conversation"]')).not.toBeNull();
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
    const feed = host.querySelector('.ph-feed')!;
    expect(feed.textContent).toContain('Two steps proposed.');
    expect(feed.textContent).not.toContain('not for the user');
    type(host.querySelector('textarea')!, 'Skip the reset step for now');
    await act(async () => { host.querySelector<HTMLFormElement>('.ph-chat form')!.requestSubmit(); });
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', expect.objectContaining({
      kind: 'message-send', run_id: 'run-1', from: 'user', to: 'orchestrator', body: 'Skip the reset step for now',
    }));
  });

  it('loads older messages only while Chat shows them, never for good', async () => {
    // docs/mobile/phone-diagnosis.md, cause 9: the full snapshot (112 MB) refetched on every event.
    usePool.setState({ omittedMessages: { 'run-1': 5 }, fullHistory: false });
    await act(async () => root.render(<App />));
    click(tab('Chat'));
    click(button('Load older messages'));
    expect(usePool.getState().fullHistory).toBe(true);
    // Not only in the Plan view: the phone's view need not be 'orch'.
    usePool.setState({ view: 'home' });
    expect(wantsFullSnapshot(usePool.getState())).toBe(true);
    click(tab('Briefs'));
    expect(usePool.getState().fullHistory).toBe(false);
    expect(wantsFullSnapshot(usePool.getState())).toBe(false);
  });

  it('offers the workspace Coordinator first and chats with it in its role run', async () => {
    // run-1 stays selected: the Coordinator is still the chat it opens on.
    usePool.setState((s) => ({
      roles: [{ id: 'role:coordinator', name: 'Coordinator', workspace_id: 'root:c:/w/shop', run_id: 'role-coordinator-shop', charter: '', created_at: '1', created_by: 'daemon', updated_at: '1', budget_tokens: 1, budget_wakes: 1, builtin: true }],
      messages: [...s.messages, { id: 'm-c', run_id: 'role-coordinator-shop', from: 'role:coordinator', to: 'user', message_type: 'message', subject: 'Noted', body: 'Saved: release Fridays only.', created_at: String(Date.now() - 10_000) }],
    }));
    await act(async () => root.render(<App />));
    click(tab('Chat'));
    const select = host.querySelector<HTMLSelectElement>('select[aria-label="Conversation"]')!;
    expect(select.options[0].dataset.kind).toBe('role');
    expect(select.options[0].textContent).toBe('Coordinator · shop');
    expect(select.value).toBe('role-coordinator-shop');
    const feed = host.querySelector('.ph-feed')!;
    expect(feed.textContent).toContain('Saved: release Fridays only.');
    expect(feed.textContent).not.toContain('Two steps proposed.');
    expect(feed.querySelector('small')?.textContent).toMatch(/^Coordinator/);
    type(host.querySelector('textarea')!, 'Ship 2.0.16 tomorrow');
    await act(async () => { host.querySelector<HTMLFormElement>('.ph-chat form')!.requestSubmit(); });
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', expect.objectContaining({
      kind: 'message-send', run_id: 'role-coordinator-shop', from: 'user', to: 'role:coordinator', body: 'Ship 2.0.16 tomorrow',
    }));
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
