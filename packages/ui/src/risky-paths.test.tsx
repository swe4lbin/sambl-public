// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { KnowledgePanel } from './KnowledgePanel';
import { NeedsDrawer } from './NeedsDrawer';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';
import { draftProblem, globProblem, normalizeGlob } from './knowledge-model';
import type { AttentionItem, KnowledgeEntry, KnowledgeProposal, Snapshot } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(() => new Promise(() => {})),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));
import { postCmd } from './daemon';

const BATTLE = 'root:c:/src/battle';
const now = String(Date.now());

const RISKY: KnowledgeEntry = {
  id: 'kn-4', workspace_id: BATTLE, section: 'risky-paths', title: 'packages/journal', body: 'Journal migrations: every old journal must still load.',
  risky: { glob: 'packages/journal', min_level: 'full' }, status: 'active', version: 1, author: { role: 'user' }, source: {},
  created_at: now, updated_at: now, verified_at: now,
};
const MISS: KnowledgeProposal = {
  id: 'kp-9', workspace_id: BATTLE, section: 'risky-paths', title: 'packages/daemon/src/**',
  body: 'Missed at change-only: step "Land" ran at change-only and cargo test failed later.',
  risky: { glob: 'packages/daemon/src/**', min_level: 'affected' },
  reason: 'Recorded from a miss in plan run-1.', author: { role: 'agent', agent_id: 'agent-verify' }, source: { run_id: 'run-1' },
  proposed_at: now, status: 'pending',
};

function snapshot(attention: AttentionItem[] = []): Snapshot {
  return {
    cursor: 1,
    runs: [{ id: 'run-1', title: 'Testing levels', status: 'running', root: 'C:/src/battle', archived: false, pipeline: { stages: ['st-land'] }, settings: DEFAULT_PLAN_SETTINGS }],
    stages: [{ id: 'st-land', run_id: 'run-1', kind: 'implementor', title: 'Land', status: 'running', done_items: 0, total_items: 0, accepted: true, progress: 0, gate: false, proposed_by: 'human' }],
    knowledge: [RISKY], knowledge_proposals: [MISS], attention,
    workspaces: [], workspace_settings: [], agents: [], panes: [], artifacts: [], attempts: [], messages: [],
  } as unknown as Snapshot;
}

let host: HTMLDivElement;
let root: Root;
function render(node: React.ReactNode) {
  act(() => root.render(node));
}
function q<T extends HTMLElement = HTMLElement>(selector: string, scope: ParentNode = host): T {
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
function choose(select: HTMLSelectElement, value: string) {
  act(() => {
    select.value = value;
    select.dispatchEvent(new Event('change', { bubbles: true }));
  });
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
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('risky-path drafts', () => {
  it('normalizes globs and refuses ones outside the repo', () => {
    expect(normalizeGlob(' ./packages\\journal/ ')).toBe('packages/journal');
    expect(globProblem('')).toBe('A glob is required');
    expect(globProblem('../x')).toContain('relative to the repo root');
    expect(globProblem('C:/x')).toContain('relative to the repo root');
    expect(globProblem('**/migrations/*.sql')).toBeNull();
  });

  it('needs a glob and a level above hotfix, not a title', () => {
    const base = { title: '', body: 'why', section: 'risky-paths' as const };
    expect(draftProblem({ ...base, risky: null })).toBe('A glob and a minimum level are required');
    expect(draftProblem({ ...base, risky: { glob: 'a', min_level: 'hotfix' } })).toContain('lowest level');
    expect(draftProblem({ ...base, risky: { glob: 'a', min_level: 'full' } })).toBeNull();
    expect(draftProblem({ ...base, section: 'test', risky: null })).toBe('A title is required');
  });
});

describe('risky paths in the knowledge panel', () => {
  beforeEach(() => {
    usePool.getState().applySnapshot(snapshot());
    usePool.getState().openKnowledge(BATTLE);
  });

  it('shows the glob and its level under Risky paths', () => {
    render(<KnowledgePanel />);
    const group = q('[data-section="risky-paths"]');
    expect(q('.kn-h', group).textContent).toBe('Risky paths');
    expect(q('[data-entry="kn-4"] .kn-risky').textContent).toBe('packages/journal needs Full or higher');
    expect(q('[data-proposal="kp-9"] .kn-risky').textContent).toBe('packages/daemon/src/** needs Affected or higher');
  });

  it('adds a risky path with its glob, level and reason; the title defaults to the glob', async () => {
    render(<KnowledgePanel />);
    act(() => button('Add entry').click());
    const editor = q<HTMLFormElement>('.kn-editor');
    choose(field<HTMLSelectElement>('Section', editor), 'risky-paths');
    expect(field('Title (optional)', editor).value).toBe('');
    expect([...field<HTMLSelectElement>('Minimum level', editor).options].map((option) => option.value)).toEqual(['change-only', 'affected', 'full']);
    type(field<HTMLTextAreaElement>('Why it is risky', editor), 'Every agent launch goes through it.');
    // No glob yet: nothing to save.
    expect(button('Add entry', editor).disabled).toBe(true);
    type(field('Glob', editor), '../natives');
    expect(q('.settings-error', editor).textContent).toContain('relative to the repo root');
    type(field('Glob', editor), '.\\packages\\natives\\src\\conpty.rs');
    choose(field<HTMLSelectElement>('Minimum level', editor), 'affected');
    expect(button('Add entry', editor).disabled).toBe(false);
    act(() => editor.requestSubmit());
    await settle();
    expect(commands()).toEqual([{
      kind: 'knowledge-write', workspace_id: BATTLE, section: 'risky-paths', title: 'packages/natives/src/conpty.rs',
      body: 'Every agent launch goes through it.', paths: [], repos: [],
      risky: { glob: 'packages/natives/src/conpty.rs', min_level: 'affected' }, retire: false,
    }]);
  });

  it('edits a risky path level and retires it', async () => {
    render(<KnowledgePanel />);
    const card = q('[data-entry="kn-4"]');
    act(() => button('Edit', card).click());
    expect(field('Glob', card).value).toBe('packages/journal');
    choose(field<HTMLSelectElement>('Minimum level', card), 'affected');
    act(() => q<HTMLFormElement>('.kn-editor', card).requestSubmit());
    await settle();
    expect(commands().at(-1)).toEqual({
      kind: 'knowledge-write', workspace_id: BATTLE, entry_id: 'kn-4', section: 'risky-paths', title: 'packages/journal',
      body: 'Journal migrations: every old journal must still load.', paths: [], repos: [],
      risky: { glob: 'packages/journal', min_level: 'affected' }, retire: false,
    });
    act(() => button('Retire', q('[data-entry="kn-4"]')).click());
    act(() => button('Retire entry').click());
    await settle();
    expect(commands().at(-1)).toMatchObject({ kind: 'knowledge-write', entry_id: 'kn-4', retire: true });
  });

  it('Edit & accept of a missed path sends only the changed level', async () => {
    render(<KnowledgePanel />);
    const card = q('[data-proposal="kp-9"]');
    act(() => button('Edit & accept', card).click());
    choose(field<HTMLSelectElement>('Minimum level', card), 'full');
    act(() => q<HTMLFormElement>('.kn-editor', card).requestSubmit());
    await settle();
    expect(commands()).toEqual([{
      kind: 'knowledge-resolve', proposal_id: 'kp-9', accept: true,
      edit: { risky: { glob: 'packages/daemon/src/**', min_level: 'full' } },
    }]);
  });
});

describe('held merges in the needs-you drawer', () => {
  const held = (kind: string, level: 'affected' | 'full'): AttentionItem => ({
    id: 'risky:attempt-5', kind, label: 'Land: nothing was merged', run_id: 'run-1', stage_id: 'st-land', attempt_id: 'attempt-5',
    test_level: level,
    risky: [{ path: 'packages/journal/src/lib.rs', glob: 'packages/journal', min_level: level, reason: 'journal replay', knowledge_id: 'kn-4' }],
  } as AttentionItem);

  it('a worker that exited offers Rerun at the level', () => {
    usePool.getState().applySnapshot(snapshot([held('risky-rerun', 'affected')]));
    usePool.setState({ needsOpen: true });
    render(<NeedsDrawer />);
    const rerun = button('Rerun at Affected');
    expect(rerun.title).toContain('packages/journal/src/lib.rs (packages/journal, min Affected): journal replay');
    act(() => rerun.click());
    expect(commands()).toEqual([{ kind: 'attempt-risky-resolve', attempt_id: 'attempt-5', accept_risk: false }]);
    expect(button('Open plan')).toBeTruthy();
  });

  it('above the plan max it offers Allow or a confirmed Accept the risk', () => {
    usePool.getState().applySnapshot(snapshot([held('risky-ceiling', 'full')]));
    usePool.setState({ needsOpen: true });
    render(<NeedsDrawer />);
    act(() => button('Allow Full').click());
    expect(commands()).toEqual([{ kind: 'attempt-risky-resolve', attempt_id: 'attempt-5', accept_risk: false }]);
    act(() => button('Accept the risk').click());
    expect(commands()).toHaveLength(1);
    act(() => button('Confirm accept').click());
    expect(commands().at(-1)).toEqual({ kind: 'attempt-risky-resolve', attempt_id: 'attempt-5', accept_risk: true });
  });
});
