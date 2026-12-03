// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { KnowledgePanel } from './KnowledgePanel';
import { Sidebar } from './Sidebar';
import { Palette } from './Palette';
import { NeedsDrawer } from './NeedsDrawer';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';
import type { KnowledgeEntry, KnowledgeProposal, Snapshot } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(() => new Promise(() => {})),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));
import { postCmd } from './daemon';

const BOOKING = 'root:c:/src/booking';
const OTHER = 'root:c:/src/other';
const DAY = 24 * 60 * 60 * 1000;
const ago = (days: number) => String(Date.now() - days * DAY);

function entry(id: string, extra: Partial<KnowledgeEntry> = {}): KnowledgeEntry {
  return {
    id, workspace_id: BOOKING, section: 'run', title: `Title ${id}`, body: `Body ${id}`, status: 'active', version: 1,
    author: { role: 'worker', agent_id: 'attempt-46468' }, accepted_by: { role: 'orchestrator', agent_id: 'agent-orch' },
    source: { run_id: 'run-1', stage_id: 'st-shots' }, created_at: ago(3), updated_at: ago(3), verified_at: ago(3), ...extra,
  };
}

function proposal(id: string, extra: Partial<KnowledgeProposal> = {}): KnowledgeProposal {
  return {
    id, workspace_id: BOOKING, section: 'test', title: 'Headless Karma', body: '`npx ng test --watch=false --browsers=ChromeHeadless`',
    reason: 'Karma needed a headless browser; ran it twice.', author: { role: 'worker', agent_id: 'attempt-7' },
    source: { run_id: 'run-1', stage_id: 'st-shots', attempt_id: 'attempt-7' }, proposed_at: ago(0.1), status: 'pending', ...extra,
  };
}

const KNOWLEDGE: KnowledgeEntry[] = [
  entry('kn-3', { title: 'Start the local stack', body: '`node local-dev/dev.cjs`; web :4200', version: 2 }),
  entry('kn-5', { section: 'test', title: 'Unit tests', verified_at: ago(41), updated_at: ago(41) }),
  entry('kn-7', { section: 'run', title: 'Seed users', stale: { reason: 'dev.cjs moved to tools/', at: ago(1), by: { role: 'worker', agent_id: 'attempt-9' } } }),
  entry('kn-8', { section: 'git', title: 'Old branch rule', status: 'retired' }),
];
const PROPOSALS: KnowledgeProposal[] = [
  proposal('kp-1'),
  proposal('kp-2', { target: 'kn-3', base_version: 2, section: 'run', title: 'Start the local stack', body: '`node tools/dev.cjs`; web :4200', reason: 'dev.cjs moved', proposed_at: ago(0.05) }),
];

function snapshot(cursor: number, knowledge = KNOWLEDGE, proposals = PROPOSALS): Snapshot {
  const run = (id: string, title: string, root: string) => ({
    id, title, status: 'running' as const, root, archived: false, pipeline: { stages: id === 'run-1' ? ['st-shots'] : [] }, settings: DEFAULT_PLAN_SETTINGS,
  });
  return {
    cursor,
    runs: [run('run-1', 'Booking UI', 'C:/src/booking'), run('run-3', 'Other', 'C:/src/other')],
    stages: [{ id: 'st-shots', run_id: 'run-1', kind: 'implementor', title: 'Screenshots', status: 'queued', done_items: 0, total_items: 0, accepted: true, progress: 0, gate: false, proposed_by: 'human' }],
    knowledge, knowledge_proposals: proposals,
    attention: [{ id: `knowledge:${BOOKING}`, kind: 'knowledge-proposals', label: '2 knowledge proposals in booking', run_id: 'run-1' }],
    workspaces: [], workspace_settings: [], agents: [], panes: [], artifacts: [], attempts: [], messages: [],
  } as Snapshot;
}

let host: HTMLDivElement;
let root: Root;
function render(node: React.ReactNode = <KnowledgePanel />) {
  act(() => root.render(node));
}
function q<T extends HTMLElement = HTMLButtonElement>(selector: string, scope: ParentNode = host): T {
  const el = scope.querySelector<T>(selector);
  if (!el) throw new Error(`Missing element: ${selector}`);
  return el;
}
function button(label: string, scope: ParentNode = host): HTMLButtonElement {
  const found = [...scope.querySelectorAll<HTMLButtonElement>('button')].find((el) => el.textContent?.trim() === label);
  if (!found) throw new Error(`Missing button: ${label}`);
  return found;
}
function type(input: HTMLInputElement | HTMLTextAreaElement, value: string) {
  const proto = input instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  Object.getOwnPropertyDescriptor(proto, 'value')?.set?.call(input, value);
  act(() => { input.dispatchEvent(new Event('input', { bubbles: true })); });
}
function field<T extends HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement = HTMLInputElement>(label: string, scope: ParentNode = host): T {
  const labelEl = [...scope.querySelectorAll('label')].find((el) => el.textContent?.startsWith(label));
  const id = labelEl?.getAttribute('for');
  if (!id) throw new Error(`Missing field: ${label}`);
  return q<T>(`[id="${id}"]`, scope);
}
async function settle() {
  await act(async () => { for (let i = 0; i < 5; i++) await Promise.resolve(); });
}
const proposalCard = (id: string) => q<HTMLElement>(`[data-proposal="${id}"]`);
const entryCard = (id: string) => q<HTMLElement>(`[data-entry="${id}"]`);
const commands = () => vi.mocked(postCmd).mock.calls.map(([, params]) => params);

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  usePool.setState({
    core: new PanePoolCore(), runId: 'run-1', view: 'home', conn: 'live', connReason: null, snapshotCursor: -1,
    runs: [], stages: [], runStages: {}, attention: [], messages: [], attempts: [], agents: [], paneMeta: {},
    knowledge: [], knowledgeProposals: [], knowledgeWorkspace: null, knowledgeErrors: {}, paletteOpen: false,
    ensureOrchestrator: vi.fn(),
  });
  usePool.getState().applySnapshot(snapshot(1));
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('knowledge in the store', () => {
  it('maps knowledge and pending proposals from the snapshot; older snapshots have none', () => {
    expect(usePool.getState().knowledge.map((e) => e.id)).toEqual(['kn-3', 'kn-5', 'kn-7', 'kn-8']);
    expect(usePool.getState().knowledgeProposals.map((p) => p.id)).toEqual(['kp-1', 'kp-2']);
    const legacy = snapshot(2) as Partial<Snapshot>;
    delete legacy.knowledge;
    delete legacy.knowledge_proposals;
    usePool.getState().applySnapshot(legacy as Snapshot);
    expect(usePool.getState().knowledge).toEqual([]);
    expect(usePool.getState().knowledgeProposals).toEqual([]);
  });
});

describe('KnowledgePanel', () => {
  beforeEach(() => usePool.getState().openKnowledge(BOOKING));

  it('shows the workspace, entry count, injected size, and pending proposals first', () => {
    render();
    expect(q<HTMLElement>('.knowledge-dialog h2').textContent).toBe('booking');
    expect(q<HTMLElement>('.kn-summary').textContent).toMatch(/^3 entries · 1 retired · \d+(\.\d)? \/ 6 KB injected into workers$/);
    const groups = [...host.querySelectorAll<HTMLElement>('.kn-group')];
    expect(groups[0].classList.contains('kn-pending')).toBe(true);
    expect(groups[0].querySelector('.kn-h')?.textContent).toBe('Pending proposals 2');
    expect(groups.slice(1).map((group) => group.dataset.section)).toEqual(['run', 'test']);
    // Proposal: author, source plan and stage, reason.
    const kp1 = proposalCard('kp-1');
    expect(kp1.querySelector('.tag')?.textContent).toBe('New entry');
    expect(kp1.querySelector('.kn-meta')?.textContent).toContain('by worker attempt-7 (plan “Booking UI”, stage “Screenshots”)');
    expect(kp1.querySelector('.kn-reason')?.textContent).toBe('Karma needed a headless browser; ran it twice.');
    // An edit shows the current entry beside the proposed text.
    const kp2 = proposalCard('kp-2');
    expect(kp2.querySelector('.tag')?.textContent).toBe('Edit kn-3');
    expect(kp2.querySelector('.kn-before .kn-text')?.textContent).toBe('`node local-dev/dev.cjs`; web :4200');
    expect(kp2.querySelector('.kn-after .kn-text')?.textContent).toBe('`node tools/dev.cjs`; web :4200');
    expect(kp2.querySelector('.kn-after .kn-text')?.hasAttribute('data-changed')).toBe(true);
  });

  it('a proposal with possible duplicates names them and what to do', () => {
    usePool.getState().applySnapshot(snapshot(2, KNOWLEDGE, [
      proposal('kp-1', { possible_duplicates: ['kn-5', 'kn-9'] }),
      { ...PROPOSALS[1], possible_duplicates: ['kn-7'] },
      proposal('kp-4'),
    ]));
    render();
    const note = q<HTMLElement>('.kn-duplicates', proposalCard('kp-1'));
    expect(note.querySelector('b')?.textContent).toBe('Possible duplicate of');
    expect([...note.querySelectorAll('li')].map((li) => li.textContent)).toEqual(['kn-5 Unit tests', 'kn-9 (no longer listed)']);
    expect(note.textContent).toContain('Auto-accept leaves such proposals for you.');
    const replacement = q<HTMLElement>('.kn-duplicates', proposalCard('kp-2'));
    expect(replacement.querySelector('b')?.textContent).toBe('Also similar to');
    expect(replacement.textContent).toContain('kn-7 Seed users');
    expect(proposalCard('kp-4').querySelector('.kn-duplicates')).toBeNull();
  });

  it('Accept sends knowledge-resolve without by', async () => {
    render();
    act(() => button('Accept', proposalCard('kp-1')).click());
    await settle();
    expect(commands()).toEqual([{ kind: 'knowledge-resolve', proposal_id: 'kp-1', accept: true }]);
  });

  it('Edit & accept sends only the changed fields', async () => {
    render();
    act(() => button('Edit & accept', proposalCard('kp-1')).click());
    const card = proposalCard('kp-1');
    type(field('Title', card), 'Headless Karma unit tests');
    act(() => q<HTMLFormElement>('.kn-editor', card).requestSubmit());
    await settle();
    expect(commands()).toEqual([{ kind: 'knowledge-resolve', proposal_id: 'kp-1', accept: true, edit: { title: 'Headless Karma unit tests' } }]);
    expect(card.querySelector('.kn-editor')).toBeNull();
  });

  it('Reject sends the optional note', async () => {
    render();
    act(() => button('Reject', proposalCard('kp-2')).click());
    const card = proposalCard('kp-2');
    type(field('Reject note', card), 'duplicate of kn-3');
    act(() => q<HTMLFormElement>('.kn-inline', card).requestSubmit());
    await settle();
    expect(commands()).toEqual([{ kind: 'knowledge-resolve', proposal_id: 'kp-2', accept: false, note: 'duplicate of kn-3' }]);
  });

  it('a refused accept shows the reason on the proposal', async () => {
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('entry kn-3 changed since kp-2 was proposed; propose again'));
    render();
    act(() => button('Accept', proposalCard('kp-2')).click());
    await settle();
    expect(q<HTMLElement>('[role="alert"]', proposalCard('kp-2')).textContent).toContain('changed since kp-2 was proposed');
  });

  it('badges flagged and unverified entries; flagged sort last', () => {
    render();
    expect(q<HTMLElement>('.kn-stale', entryCard('kn-7')).textContent).toBe('stale');
    expect(q<HTMLElement>('.kn-stale', entryCard('kn-7')).title).toBe('Flagged stale: dev.cjs moved to tools/');
    expect(entryCard('kn-7').querySelector('.kn-stale-reason')?.textContent).toContain('by worker attempt-9: dev.cjs moved to tools/');
    expect(q<HTMLElement>('.kn-stale', entryCard('kn-5')).textContent).toBe('unverified 41 days');
    expect(entryCard('kn-3').querySelector('.kn-stale')).toBeNull();
    const run = q<HTMLElement>('[data-section="run"]');
    expect([...run.querySelectorAll<HTMLElement>('[data-entry]')].map((el) => el.dataset.entry)).toEqual(['kn-3', 'kn-7']);
    expect(entryCard('kn-3').querySelector('.kn-meta')?.textContent).toMatch(/^updated \d{4}-\d{2}-\d{2} by worker attempt-46468, accepted by orchestrator agent-orch \(plan “Booking UI”, stage “Screenshots”\)$/);
  });

  it('Show retired lists retired entries', () => {
    render();
    expect(host.querySelector('[data-entry="kn-8"]')).toBeNull();
    expect(q<HTMLElement>('.kn-toggle').textContent).toBe('Show retired (1)');
    act(() => q<HTMLInputElement>('.kn-toggle input').click());
    expect(entryCard('kn-8').textContent).toContain('retired');
    expect(button('Edit', entryCard('kn-3'))).toBeTruthy();
    expect(entryCard('kn-8').querySelector('.kn-actions')).toBeNull();
  });

  it('Add entry warns about secrets while typing and sends knowledge-write', async () => {
    render();
    act(() => button('Add entry').click());
    const editor = q<HTMLElement>('.kn-editor');
    const select = field<HTMLSelectElement>('Section', editor);
    act(() => {
      select.value = 'test';
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });
    type(field('Title', editor), 'Dev database');
    type(field<HTMLTextAreaElement>('Body', editor), 'Connect with DB_PASSWORD=hunter22');
    expect(q<HTMLElement>('.kn-secret', editor).textContent).toContain('secret (password)');
    type(field<HTMLTextAreaElement>('Body', editor), 'The password is in .env.local (DB_PASSWORD)');
    expect(editor.querySelector('.kn-secret')).toBeNull();
    type(field('Depends on files', editor), '.env.local, docker-compose.yml');
    act(() => (editor as HTMLFormElement).requestSubmit());
    await settle();
    expect(commands()).toEqual([{
      kind: 'knowledge-write', workspace_id: BOOKING, section: 'test', title: 'Dev database', body: 'The password is in .env.local (DB_PASSWORD)',
      paths: ['.env.local', 'docker-compose.yml'], repos: [], retire: false,
    }]);
    expect(host.querySelector('.kn-editor')).toBeNull();
  });

  it('the editor counts characters and blocks text over the limits', () => {
    render();
    act(() => button('Edit', entryCard('kn-3')).click());
    const editor = q<HTMLFormElement>('.kn-editor');
    expect(q<HTMLElement>('.kn-count', editor).textContent).toBe('21/100');
    type(field('Title', editor), 'x'.repeat(101));
    expect(q<HTMLElement>('.kn-count.over', editor).textContent).toBe('101/100');
    expect(button('Save', editor).disabled).toBe(true);
    type(field('Title', editor), 'Start the stack');
    act(() => editor.requestSubmit());
    expect(commands()).toEqual([{
      kind: 'knowledge-write', workspace_id: BOOKING, entry_id: 'kn-3', section: 'run', title: 'Start the stack',
      body: '`node local-dev/dev.cjs`; web :4200', paths: [], repos: [], retire: false,
    }]);
  });

  it('Verify and Flag stale send knowledge-mark', async () => {
    render();
    act(() => button('Verify', entryCard('kn-5')).click());
    await settle();
    act(() => button('Flag stale', entryCard('kn-3')).click());
    const card = entryCard('kn-3');
    type(field('What no longer works', card), 'port moved to 4300');
    act(() => q<HTMLFormElement>('.kn-inline', card).requestSubmit());
    await settle();
    expect(commands()).toEqual([
      { kind: 'knowledge-mark', entry_id: 'kn-5', verify: true },
      { kind: 'knowledge-mark', entry_id: 'kn-3', verify: false, stale_reason: 'port moved to 4300' },
    ]);
  });

  it('Pin and Unpin send knowledge-pin; a pinned entry shows its badge', async () => {
    render();
    const pin = button('Pin', entryCard('kn-3'));
    expect(pin.getAttribute('aria-pressed')).toBe('false');
    expect(entryCard('kn-3').querySelector('.kn-pinned')).toBeNull();
    act(() => pin.click());
    await settle();
    act(() => usePool.setState((s) => ({ knowledge: s.knowledge.map((e) => e.id === 'kn-3' ? { ...e, pinned: true } : e) })));
    expect(q<HTMLElement>('.kn-pinned', entryCard('kn-3')).textContent).toBe('pinned');
    const unpin = button('Unpin', entryCard('kn-3'));
    expect(unpin.getAttribute('aria-pressed')).toBe('true');
    act(() => unpin.click());
    await settle();
    expect(commands()).toEqual([
      { kind: 'knowledge-pin', entry_id: 'kn-3', pinned: true },
      { kind: 'knowledge-pin', entry_id: 'kn-3', pinned: false },
    ]);
  });

  it('Retire reminds to rotate leaked secrets and sends knowledge-write with retire', async () => {
    render();
    act(() => button('Retire', entryCard('kn-3')).click());
    expect(entryCard('kn-3').querySelector('.kn-confirm')?.textContent).toContain('rotate that credential');
    act(() => button('Retire entry', entryCard('kn-3')).click());
    await settle();
    expect(commands()).toEqual([{
      kind: 'knowledge-write', workspace_id: BOOKING, entry_id: 'kn-3', section: 'run', title: 'Start the local stack',
      body: '`node local-dev/dev.cjs`; web :4200', paths: [], repos: [], retire: true,
    }]);
  });

  it('offline disables every write', async () => {
    usePool.setState({ conn: 'offline' });
    render();
    for (const label of ['Accept', 'Edit & accept', 'Reject']) expect(button(label, proposalCard('kp-1')).disabled).toBe(true);
    for (const label of ['Edit', 'Verify', 'Pin', 'Flag stale', 'Retire']) expect(button(label, entryCard('kn-3')).disabled).toBe(true);
    expect(button('Add entry').disabled).toBe(true);
    expect(await usePool.getState().markKnowledge('kn-3', { verify: true })).toContain('Connect to the daemon');
    expect(postCmd).not.toHaveBeenCalled();
  });

  it('a workspace without knowledge shows the empty state', () => {
    act(() => usePool.getState().openKnowledge(OTHER));
    render();
    expect(q<HTMLElement>('.knowledge-dialog h2').textContent).toBe('other');
    expect(q<HTMLElement>('.kn-summary').textContent).toBe('0 entries · 0 / 6 KB injected into workers');
    expect(q<HTMLElement>('.kn-empty').textContent).toContain('No knowledge for other yet.');
    expect(host.querySelector('.kn-pending')).toBeNull();
    expect(host.querySelector('[data-entry]')).toBeNull();
    expect(button('Add entry').disabled).toBe(false);
  });

  it('Escape in an inline editor cancels it; Escape elsewhere closes the panel', async () => {
    render();
    await settle();
    act(() => button('Edit', entryCard('kn-3')).click());
    const title = field('Title', entryCard('kn-3'));
    act(() => { title.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })); });
    expect(host.querySelector('.kn-editor')).toBeNull();
    expect(usePool.getState().knowledgeWorkspace).toBe(BOOKING);
    act(() => { document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })); });
    expect(usePool.getState().knowledgeWorkspace).toBeNull();
  });
});

describe('knowledge entry points', () => {
  it('the sidebar workspace row opens knowledge and badges pending proposals', () => {
    render(<><Sidebar /><KnowledgePanel /></>);
    const booking = q('[aria-label="booking workspace knowledge, 2 to review"]');
    expect(booking.classList.contains('pending')).toBe(true);
    expect(booking.textContent).toBe('2');
    const other = q('[aria-label="other workspace knowledge"]');
    expect(other.classList.contains('pending')).toBe(false);
    expect(other.textContent).toBe('');
    act(() => other.click());
    expect(usePool.getState().knowledgeWorkspace).toBe(OTHER);
    expect(q<HTMLElement>('.kn-empty')).toBeTruthy();
  });

  it('the palette opens the current workspace\'s knowledge', () => {
    usePool.setState({ paletteOpen: true });
    render(<Palette />);
    const row = [...host.querySelectorAll<HTMLButtonElement>('.pal-list .row')].find((el) => el.textContent?.startsWith('Workspace knowledge'));
    expect(row?.textContent).toContain('booking · 2 to review');
    act(() => row!.click());
    expect(usePool.getState().knowledgeWorkspace).toBe(BOOKING);
  });

  it('the attention strip offers Review instead of Resolve', () => {
    { usePool.setState({ needsOpen: true }); render(<NeedsDrawer />); };
    const item = q<HTMLElement>('.need-card[data-attention-kind="knowledge-proposals"]');
    expect([...item.querySelectorAll('button')].map((el) => el.textContent?.trim())).toEqual(['Review']);
    act(() => button('Review', item).click());
    expect(usePool.getState().knowledgeWorkspace).toBe(BOOKING);
    expect(postCmd).not.toHaveBeenCalled();
  });

  it('a knowledge-size item opens the knowledge and dismisses its brief', () => {
    const snap = snapshot(2);
    const id = `knowledge-size:${BOOKING}`;
    snap.attention = [...snap.attention, {
      id, kind: 'knowledge-size', run_id: 'run-1',
      label: 'booking knowledge has outgrown worker briefs: 40 active entries, 41,230 characters (soft limits 25 entries, 18,000 characters); a worker brief holds 6,000 characters of entries, the rest only as index lines. Run `sambl workspace knowledge lint` to merge, shorten or retire entries.',
    }];
    usePool.getState().applySnapshot(snap);
    const dismissBrief = vi.fn(async () => true);
    usePool.setState({ needsOpen: true, dismissBrief });
    render(<NeedsDrawer />);
    act(() => q<HTMLElement>(`.ib-row[data-attention="${id}"]`).click());
    const item = q<HTMLElement>('.need-card[data-attention-kind="knowledge-size"]');
    expect(item.textContent).toContain('40 active entries');
    expect(item.textContent).toContain('`sambl workspace knowledge lint` lists likely duplicates');
    expect([...item.querySelectorAll('button')].map((el) => el.textContent?.trim())).toEqual(['Open knowledge', 'Dismiss']);
    act(() => button('Dismiss', item).click());
    expect(dismissBrief).toHaveBeenCalledWith(id);
    act(() => button('Open knowledge', item).click());
    expect(usePool.getState().knowledgeWorkspace).toBe(BOOKING);
    expect(postCmd).not.toHaveBeenCalled();
  });

  it('demo data has knowledge and pending proposals, and accepting works in place', async () => {
    usePool.getState().loadDemo();
    const { knowledge, knowledgeProposals } = usePool.getState();
    expect(knowledge.some((e) => e.stale)).toBe(true);
    expect(knowledgeProposals.map((p) => [p.id, p.target ?? null])).toEqual([['kp-1', null], ['kp-2', 'kn-2']]);
    expect(await usePool.getState().resolveKnowledge('kp-2', true)).toBeNull();
    expect(usePool.getState().knowledge.find((e) => e.id === 'kn-2')?.body).toContain(':5002');
    expect(usePool.getState().attention.find((a) => a.kind === 'knowledge-proposals')?.label).toBe('1 knowledge proposal in acme');
    expect(await usePool.getState().resolveKnowledge('kp-1', false)).toBeNull();
    expect(usePool.getState().attention.some((a) => a.kind === 'knowledge-proposals')).toBe(false);
    expect(postCmd).not.toHaveBeenCalled();
  });
});
