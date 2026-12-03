// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { StepPanel } from './StepPanel';
import { StepView } from './StepView';
import { RunsOnChip, runsOnTitle } from './RunsOnChip';
import { usePool } from './store';
import { DEFAULT_GLOBAL_SETTINGS, DEFAULT_PLAN_SETTINGS } from './runs-model';
import { fetchSnapshot, postCmd } from './daemon';
import type { Snapshot } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));

/*
 * Cloud workers (docs/adr/009-cloud-workers.md): a step that chose where its
 * worker runs shows a read-only Local/Cloud chip; a step that did not shows
 * none (it runs here, as before). A cloud step the daemon holds offers
 * "Run locally" next to its waiting reason.
 */

const HELD = 'Waiting for cloud: cloud workers are off (run it locally with sambl plan edit --run run-1 --stage stage-cloud --runs-on local, or turn them on with sambl workspace settings --root "C:/repo" --cloud-workers on)';

function snapshot(): Snapshot {
  const stage = (id: string, runs_on?: 'local' | 'cloud') => ({
    id, kind: 'implementor' as const, title: `Step ${id}`, status: 'queued' as const, accepted: true,
    done_items: 0, total_items: 0, progress: 0, gate: false, proposed_by: 'human' as const, ...(runs_on ? { runs_on } : {}),
  });
  return {
    cursor: 1,
    runs: [{ id: 'run-1', title: 'Plan', status: 'running', root: 'C:/repo', archived: false,
      pipeline: { stages: ['stage-cloud', 'stage-local', 'stage-plain'] }, settings: { ...DEFAULT_PLAN_SETTINGS } }],
    workspaces: [],
    workspace_settings: [],
    stages: [stage('stage-cloud', 'cloud'), stage('stage-local', 'local'), stage('stage-plain')],
    agents: [], panes: [], attention: [], artifacts: [], messages: [],
    attempts: [{ id: 'attempt-1', number: 1, run_id: 'run-1', stage_id: 'stage-cloud', status: 'created', exit_reason: HELD }],
    settings: { ...DEFAULT_GLOBAL_SETTINGS },
  };
}

let host: HTMLDivElement;
let root: Root;
const render = (node: React.ReactNode) => act(() => root.render(node));
const chipOf = (stage: string) => host.querySelector<HTMLElement>(`.step-panel[data-step="${stage}"] .prun`);
const panels = () => <>{['stage-cloud', 'stage-local', 'stage-plain'].map((id) => <StepPanel key={id} stageId={id} paneId={null} onOpenStep={() => {}} onOpenTerminal={() => {}} onOpenChecks={() => {}} />)}</>;

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  window.matchMedia = vi.fn().mockImplementation((query: string) => ({ matches: false, media: query, addEventListener: () => undefined, removeEventListener: () => undefined }));
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  vi.mocked(fetchSnapshot).mockReset().mockResolvedValue(snapshot());
  usePool.setState({ runId: null, conn: 'boot', snapshotCursor: -1, stageStatusErrors: {} });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('runs-on chip', () => {
  it('reads Cloud or Local, and nothing for a step that never chose', () => {
    render(<>
      <RunsOnChip stage={{ runsOn: 'cloud' }} />
      <RunsOnChip stage={{ runsOn: 'local' }} />
      <RunsOnChip stage={{}} />
      <RunsOnChip stage={{ runsOn: 'local' }} cloudOnly />
    </>);
    const chips = [...host.querySelectorAll<HTMLElement>('.prun')];
    expect(chips.map((chip) => [chip.dataset.runsOn, chip.textContent])).toEqual([['cloud', 'Runs on: Cloud'], ['local', 'Runs on: Local']]);
    // The level chip's v6 look; Cloud stands out like a step's own level.
    expect(chips[0].className).toBe('plevel prun own');
    expect(chips[1].className).toBe('plevel prun');
    expect(chips[0].tagName).toBe('SPAN');
    expect(chips[0].title).toBe(runsOnTitle({ runsOn: 'cloud' }));
    expect(runsOnTitle({ runsOn: 'local' })).toBe('Runs in a terminal on this PC.');
  });

  it('shows on each step row from the snapshot, read-only', () => {
    usePool.getState().applySnapshot(snapshot());
    expect(usePool.getState().stages.map((stage) => stage.runsOn)).toEqual(['cloud', 'local', undefined]);
    render(panels());
    expect(chipOf('stage-cloud')?.textContent).toContain('Cloud');
    expect(chipOf('stage-local')?.textContent).toContain('Local');
    expect(chipOf('stage-plain')).toBeNull();
    expect(host.querySelector('.step-panel[data-step="stage-cloud"] button.prun')).toBeNull();
  });

  it('offers Run locally on a held cloud step, which runs it here (its waiting cloud attempt cancelled)', async () => {
    usePool.getState().applySnapshot(snapshot());
    usePool.setState({ conn: 'live', runId: 'run-1' });
    render(<StepView runId="run-1" stageId="stage-cloud" paneId={null} onMove={() => {}} onClose={() => {}} />);
    const wait = host.querySelector<HTMLElement>('.sv-wait')!;
    expect(wait.textContent).toContain('cloud workers are off');
    const run = [...wait.querySelectorAll('button')].find((button) => button.textContent === 'Run locally')!;
    expect(run).toBeTruthy();
    await act(async () => { run.dispatchEvent(new MouseEvent('click', { bubbles: true })); await Promise.resolve(); });
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', { kind: 'stage-run-locally', run_id: 'run-1', stage_id: 'stage-cloud' });
    // Other waits offer no such button.
    render(<StepView runId="run-1" stageId="stage-local" paneId={null} onMove={() => {}} onClose={() => {}} />);
    expect([...host.querySelectorAll('button')].some((button) => button.textContent === 'Run locally')).toBe(false);
  });
});
