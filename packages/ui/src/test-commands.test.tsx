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
import { commandLines, compactCommands, draftProblem, sameCommands, shownCommand, testCommandsProblem } from './knowledge-model';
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

const COMMANDS: KnowledgeEntry = {
  id: 'kn-7', workspace_id: BATTLE, section: 'test-commands', title: 'Test commands', body: 'Isolated daemons only.',
  test_commands: { change_only: ['cargo fmt --check', 'cargo test -p {changed_packages} {test_filter}'], full: ['cargo test --workspace'] },
  status: 'active', version: 1, author: { role: 'user' }, source: {}, created_at: now, updated_at: now, verified_at: now,
};
const PROPOSED: KnowledgeProposal = {
  id: 'kp-3', workspace_id: BATTLE, target: 'kn-7', base_version: 1, section: 'test-commands', title: 'Test commands', body: 'Isolated daemons only.',
  test_commands: { change_only: ['cargo fmt --check'], e2e: ['node packages/ui/scripts/verify-stall-e2e.mjs'] },
  reason: 'ran them in a worker', author: { role: 'worker', agent_id: 'agent-2' }, source: { run_id: 'run-1' },
  proposed_at: now, status: 'pending',
};

function snapshot(attention: AttentionItem[] = []): Snapshot {
  return {
    cursor: 1,
    runs: [{ id: 'run-1', title: 'Testing levels', status: 'running', root: 'C:/src/battle', archived: false, pipeline: { stages: ['st-1'] }, settings: DEFAULT_PLAN_SETTINGS }],
    stages: [{ id: 'st-1', run_id: 'run-1', kind: 'implementor', title: 'Brief', status: 'running', done_items: 0, total_items: 0, accepted: true, progress: 0, gate: false, proposed_by: 'human' }],
    knowledge: [COMMANDS], knowledge_proposals: [PROPOSED], attention,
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

describe('test-command drafts', () => {
  it('splits lines, drops blanks and empty lists', () => {
    expect(commandLines(' cargo build \n\n cargo build\ncargo fmt --check ')).toEqual(['cargo build', 'cargo fmt --check']);
    expect(compactCommands({ hotfix: [], full: [' npm test '] })).toEqual({ full: ['npm test'] });
    expect(compactCommands({ hotfix: [' '] })).toBeNull();
    expect(sameCommands({ full: ['a'], e2e: [] }, { full: [' a '] })).toBe(true);
  });

  it('needs a command, but neither a title nor notes', () => {
    const base = { title: '', body: '', section: 'test-commands' as const };
    expect(draftProblem({ ...base, test_commands: null })).toBe('At least one command is required');
    expect(draftProblem({ ...base, test_commands: { full: ['npm test'] } })).toBeNull();
    expect(testCommandsProblem({ e2e: Array.from({ length: 13 }, (_, i) => `s${i}`) })).toContain('keep it to 12');
    expect(testCommandsProblem({ full: ['x'.repeat(2000)] })).toBeNull();
    expect(testCommandsProblem({ full: ['x'.repeat(2001)] })).toContain('longer than 2000');
  });

  it('shows a long command cut, never changing what is stored', () => {
    expect(shownCommand('npm test')).toBe('npm test');
    expect(shownCommand('y'.repeat(300))).toBe('y'.repeat(300));
    const long = `npx vitest run ${'x'.repeat(1985)}`;
    expect([...shownCommand(long)]).toHaveLength(300);
    expect(shownCommand(long).endsWith('x…')).toBe(true);
    expect(compactCommands({ full: [long] })).toEqual({ full: [long] });
  });
});

describe('test commands in the knowledge panel', () => {
  beforeEach(() => {
    usePool.getState().applySnapshot(snapshot());
    usePool.getState().openKnowledge(BATTLE);
  });

  it('shows the lists under Test commands', () => {
    render(<KnowledgePanel />);
    const group = q('[data-section="test-commands"]');
    expect(q('.kn-h', group).textContent).toBe('Test commands');
    const rows = [...q('[data-entry="kn-7"]').querySelectorAll('.kn-commands-row')].map((row) => row.textContent);
    expect(rows).toEqual(['Change onlycargo fmt --checkcargo test -p {changed_packages} {test_filter}', 'Fullcargo test --workspace']);
    expect(q('[data-proposal="kp-3"] .kn-after .kn-commands').dataset.changed).toBe('true');
  });

  it('adds an entry with commands per level; title and notes are optional', async () => {
    render(<KnowledgePanel />);
    act(() => button('Add entry').click());
    const editor = q<HTMLFormElement>('.kn-editor');
    choose(field<HTMLSelectElement>('Section', editor), 'test-commands');
    expect(button('Add entry', editor).disabled).toBe(true);
    type(field<HTMLTextAreaElement>('Change only', editor), 'npx ng lint\nnpx ng test --include {changed_files} --watch=false\n');
    type(field<HTMLTextAreaElement>('Full', editor), 'npx ng test --watch=false');
    type(field<HTMLTextAreaElement>('Notes (optional)', editor), 'ng test needs 16-29 GB; use --include <spec>');
    expect(button('Add entry', editor).disabled).toBe(false);
    act(() => editor.requestSubmit());
    await settle();
    expect(commands()).toEqual([{
      kind: 'knowledge-write', workspace_id: BATTLE, section: 'test-commands', title: 'Test commands',
      body: 'ng test needs 16-29 GB; use --include <spec>', paths: [], repos: [],
      test_commands: { change_only: ['npx ng lint', 'npx ng test --include {changed_files} --watch=false'], full: ['npx ng test --watch=false'] },
      retire: false,
    }]);
  });

  it('Edit & accept sends only the changed commands', async () => {
    render(<KnowledgePanel />);
    const card = q('[data-proposal="kp-3"]');
    act(() => button('Edit & accept', card).click());
    type(field<HTMLTextAreaElement>('Affected', card), 'cargo test -p {changed_packages}');
    act(() => q<HTMLFormElement>('.kn-editor', card).requestSubmit());
    await settle();
    expect(commands()).toEqual([{
      kind: 'knowledge-resolve', proposal_id: 'kp-3', accept: true,
      edit: { test_commands: { change_only: ['cargo fmt --check'], affected: ['cargo test -p {changed_packages}'], e2e: ['node packages/ui/scripts/verify-stall-e2e.mjs'] } },
    }]);
  });
});

describe('over budget in the needs-you drawer', () => {
  it('can be dismissed; nothing is stopped', () => {
    usePool.getState().applySnapshot(snapshot([{
      id: 'over-budget-attempt-5', kind: 'over-budget', label: "'Brief' (attempt-5) has been running for 46 minutes at testing level change-only: over 3x its 15-minute budget. Nothing was stopped.",
      run_id: 'run-1', stage_id: 'st-1', attempt_id: 'attempt-5', test_level: 'change-only',
    } as AttentionItem]));
    usePool.setState({ needsOpen: true });
    render(<NeedsDrawer />);
    const dismiss = button('Dismiss');
    expect(dismiss.title).toContain('Nothing was stopped');
    act(() => dismiss.click());
    expect(commands()).toEqual([{ kind: 'attention-dismiss', id: 'over-budget-attempt-5' }]);
  });
});
