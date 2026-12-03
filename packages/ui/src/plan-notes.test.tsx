// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { OrchView } from './OrchView';
import { usePool } from './store';
import { PanePoolCore } from './pool-core';
import { DEFAULT_PLAN_SETTINGS, type RunSummary } from './runs-model';
import { fetchSnapshot, postCmd } from './daemon';
import type { Snapshot } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));
vi.mock('./PaneView', () => ({ PaneView: () => null }));

const plan = (id: string, title: string, extra: Partial<RunSummary> = {}): RunSummary => ({
  id, title, root: 'C:/repo', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS }, ...extra,
});

function snapshot(cursor: number, notes: string): Snapshot {
  return {
    cursor,
    runs: [{ id: 'run-1', title: 'Plan', status: 'running', root: 'C:/repo', archived: false,
      pipeline: { stages: [] }, settings: { ...DEFAULT_PLAN_SETTINGS }, notes }],
    workspaces: [], stages: [], agents: [], panes: [], attention: [], artifacts: [], attempts: [], messages: [],
  };
}

let host: HTMLDivElement;
let root: Root;

function seed(runs: RunSummary[], runId = 'run-1') {
  usePool.setState({
    core: new PanePoolCore(), runId, conn: 'live', snapshotCursor: -1,
    orchestratorPaneId: null, orchestratorSpawnPending: false, paneMeta: {}, messages: [], stages: [],
    runs, planSettingsErrors: {}, planNotesErrors: {}, planNotesPending: {}, planSettingsOpen: false,
    view: 'orch', spawnTerminals: vi.fn(), setView: vi.fn(),
  });
}
const indicator = () => host.querySelector<HTMLButtonElement>('.orch-notes');
const dialog = () => host.querySelector('[role="dialog"][aria-labelledby]');
const notesField = () => host.querySelector('.ps-notes');
const textarea = () => notesField()?.querySelector('textarea') ?? null;
function button(label: string, scope: ParentNode | null = notesField()) {
  const found = [...(scope?.querySelectorAll('button') ?? [])].find((item) => item.textContent === label);
  if (!found) throw new Error(`Missing ${label} button`);
  return found as HTMLButtonElement;
}
function type(input: HTMLTextAreaElement, value: string) {
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set?.call(input, value);
  act(() => { input.dispatchEvent(new Event('input', { bubbles: true })); });
}
function openSettings() {
  const gear = host.querySelector<HTMLButtonElement>('button[aria-label="Plan settings"]');
  if (!gear) throw new Error('Missing Plan settings button');
  act(() => gear.click());
}
const flush = () => act(async () => { await Promise.resolve(); await Promise.resolve(); });

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  vi.mocked(fetchSnapshot).mockReset();
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('plan notes indicator', () => {
  it('is hidden without notes and opens Plan settings with them', () => {
    seed([plan('run-1', 'Plan')]);
    act(() => root.render(<OrchView />));
    expect(indicator()).toBeNull();

    act(() => usePool.setState({ runs: [plan('run-1', 'Plan', { notes: '- Do not edit term-bind.ts\n- Never touch :4499' })] }));
    const chip = indicator();
    expect(chip?.textContent).toBe('Notes');
    expect(chip?.dataset.notes).toBe('own');
    expect(chip?.title).toBe('- Do not edit term-bind.ts\n- Never touch :4499');
    expect(chip?.getAttribute('aria-label')).toBe('Plan notes: Do not edit term-bind.ts. Open plan settings');
    expect(dialog()).toBeNull();
    act(() => chip?.click());
    expect(dialog()).not.toBeNull();
    expect(textarea()?.value).toBe('- Do not edit term-bind.ts\n- Never touch :4499');
  });

  it("shows a subplan's inherited parent notes", () => {
    seed([plan('run-1', 'Parent', { notes: 'Isolated daemons only.' }), plan('run-2', 'Child', { parent: 'run-1' })], 'run-2');
    act(() => root.render(<OrchView />));
    const chip = indicator();
    expect(chip?.textContent).toBe('Parent notes');
    expect(chip?.dataset.notes).toBe('parent');
    expect(chip?.title).toBe('From parent plan Parent:\nIsolated daemons only.');
    openSettings();
    const parent = notesField()?.querySelector('[aria-label="From parent plan"]');
    expect(parent?.textContent).toContain('From parent plan Parent');
    expect(parent?.textContent).toContain('Isolated daemons only.');
  });
});

describe('plan notes field', () => {
  it('previews markdown and saves the notes as the user', async () => {
    seed([plan('run-1', 'Plan')]);
    act(() => root.render(<OrchView />));
    openSettings();
    const save = button('Save notes');
    expect(save.disabled).toBe(true);
    type(textarea()!, '## Rules\n- Do not edit `term-bind.ts`\n- **Never** touch the live daemon');
    expect(save.disabled).toBe(false);

    act(() => button('Preview').click());
    expect(textarea()).toBeNull();
    const preview = notesField()?.querySelector('[aria-label="Notes preview"]');
    expect(preview?.querySelector('strong')?.textContent).toBe('Rules');
    expect([...(preview?.querySelectorAll('li') ?? [])].map((item) => item.textContent)).toEqual(['Do not edit term-bind.ts', 'Never touch the live daemon']);
    expect(preview?.querySelector('li code')?.textContent).toBe('term-bind.ts');
    act(() => button('Write').click());

    vi.mocked(fetchSnapshot).mockResolvedValueOnce(snapshot(2, '## Rules\n- Do not edit `term-bind.ts`\n- **Never** touch the live daemon'));
    act(() => button('Save notes').click());
    await flush();
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', {
      kind: 'run-set-notes', run_id: 'run-1', notes: '## Rules\n- Do not edit `term-bind.ts`\n- **Never** touch the live daemon',
    });
    await act(async () => { await vi.waitFor(() => expect(usePool.getState().runs[0]?.notes).toContain('## Rules')); });
    expect(notesField()?.querySelector('[role="status"]')?.textContent).toBe('Saved');
    expect(indicator()?.textContent).toBe('Notes');

    // Clear sends empty notes.
    act(() => button('Clear').click());
    await flush();
    expect(postCmd).toHaveBeenLastCalledWith('http://daemon.test', { kind: 'run-set-notes', run_id: 'run-1', notes: '' });
  });

  it('shows a refusal beside the field and keeps the draft', async () => {
    seed([plan('run-1', 'Plan', { notes: 'old' })]);
    act(() => root.render(<OrchView />));
    openSettings();
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('plan notes look like they contain a secret (API token)'));
    type(textarea()!, 'token ghp_x');
    act(() => button('Save notes').click());
    await flush();
    expect(notesField()?.querySelector('[role="alert"]')?.textContent).toBe('Not applied: plan notes look like they contain a secret (API token)');
    expect(textarea()?.value).toBe('token ghp_x');
    expect(usePool.getState().runs[0]?.notes).toBe('old');
    act(() => button('Revert').click());
    expect(textarea()?.value).toBe('old');
  });

  it('takes notes changed elsewhere into an untouched draft', () => {
    seed([plan('run-1', 'Plan', { notes: 'first' })]);
    act(() => root.render(<OrchView />));
    openSettings();
    act(() => usePool.setState({ runs: [plan('run-1', 'Plan', { notes: 'from the orchestrator' })] }));
    expect(textarea()?.value).toBe('from the orchestrator');
    // A draft being edited is kept.
    type(textarea()!, 'mine');
    act(() => usePool.setState({ runs: [plan('run-1', 'Plan', { notes: 'again' })] }));
    expect(textarea()?.value).toBe('mine');
  });
});
