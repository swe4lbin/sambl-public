// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Sidebar } from './Sidebar';
import { OrchView } from './OrchView';
import { Palette } from './Palette';
import { Overview } from './Overview';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';
import { PLAN_STATUS_LABEL, type PlanStatus } from './plan-status';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => true,
  openStream: vi.fn(),
}));
vi.mock('./PaneView', () => ({ PaneView: () => null }));

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  usePool.setState({ core: new PanePoolCore(), closedPanes: [], attention: [], paletteOpen: false, view: 'orch' });
  usePool.getState().loadDemo();
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

/** Make a plan current the way the store does, without spawning anything. */
function select(runId: string) {
  const state = usePool.getState();
  act(() => usePool.setState({ runId, stages: state.runStages[runId] ?? [] }));
}

interface Seen { status: string | null; done: number; total: number }

function sidebarRow(title: string): Seen {
  const item = [...host.querySelectorAll('.side .plan-item')].find((el) => el.querySelector('.t')?.textContent === title)!;
  const [done, total] = item.querySelector('.plan-count')!.textContent!.split('/').map(Number);
  return { status: item.querySelector('.plan-mark')!.getAttribute('data-status'), done, total };
}

/** The plan's row on the Overview. */
function homeCard(runId: string): Seen {
  const row = host.querySelector(`.hc-home .ov-row[data-plan="${runId}"]`)!;
  const [done, total] = row.querySelector('.plan-count')!.textContent!.split('/').map(Number);
  return { status: row.querySelector('.plan-mark')!.getAttribute('data-status'), done, total };
}

function planHeader(): Seen & { label: string } {
  const status = host.querySelector('.orch-status')!;
  // The header's progress reads "n of N steps" (v6), beside its ring.
  const match = /^(\d+) of (\d+) steps$/.exec(host.querySelector('.orch-plan-progress')!.textContent!);
  return { status: status.getAttribute('data-status'), label: status.textContent!, done: Number(match?.[1] ?? 0), total: Number(match?.[2] ?? 0) };
}

function paletteHint(title: string): string {
  const row = [...host.querySelectorAll('.pal .pal-i')].find((el) => el.querySelector('.t')?.textContent === title)!;
  return row.querySelector('.tag')!.textContent!;
}

describe('plan status across surfaces', () => {
  const plans: [string, string, PlanStatus, number, number][] = [
    ['run-214', 'WF Migration · retry', 'needs-approval', 1, 4],
    ['run-213', 'Endpoint sweep', 'running', 1, 3],
    ['run-212', 'Fix loop', 'failed', 1, 2],
  ];

  it.each(plans)('sidebar row, Overview row, Plan header and palette agree for %s', (runId, title, status, done, total) => {
    select(runId);
    usePool.setState({ view: 'home', homeFrom: 'orch' });
    act(() => root.render(<><Sidebar /><OrchView /><Palette /><Overview /></>));
    act(() => usePool.getState().setPalette(true));

    const expected = { status, done, total };
    expect(sidebarRow(title)).toEqual(expected);
    expect(homeCard(runId)).toEqual(expected);
    expect(planHeader()).toEqual({ ...expected, label: PLAN_STATUS_LABEL[status] });
    // v4 groups the rows under "Plans", so the hint no longer repeats the kind.
    expect(paletteHint(title)).toBe(`${PLAN_STATUS_LABEL[status].toLowerCase()} · ${done}/${total}`);
  });

  it('a step change on the current plan updates every surface at once', () => {
    select('run-213');
    usePool.setState({ view: 'home', homeFrom: 'orch' });
    act(() => root.render(<><Sidebar /><OrchView /><Overview /></>));
    act(() => { void usePool.getState().stageStatus('st-contract', 'done'); });

    const expected = { status: 'ready', done: 2, total: 3 };
    expect(sidebarRow('Endpoint sweep')).toEqual(expected);
    expect(homeCard('run-213')).toEqual(expected);
    expect(planHeader()).toEqual({ ...expected, label: 'Ready' });
  });
});
