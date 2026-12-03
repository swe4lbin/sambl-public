// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { StepPanel } from './StepPanel';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';

const stage = {
  id: 'step-1', kind: 'implementor', title: 'Build feature', spec: 'Meet all acceptance criteria.',
  status: 'queued' as const, done: 0, total: 3, owner: '', accepted: true,
  parallelGroup: 'feature-work',
};

let host: HTMLDivElement;
let root: Root;

/** The plan panel's Step tab with `stageId` selected and `paneId` as its worker's terminal. */
function render(stageId = 'step-1', paneId: string | null = null, onOpenTerminal = () => {}) {
  act(() => root.render(<StepPanel stageId={stageId} paneId={paneId} onOpenStep={() => {}} onOpenTerminal={onOpenTerminal} onOpenChecks={() => {}} />));
}

/** Labels of the Step tab's action buttons. */
function actionLabels() {
  return [...host.querySelectorAll('.sp-step-actions button')].map((item) => item.textContent?.trim());
}

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  usePool.setState({
    core: new PanePoolCore(), stages: [stage], attempts: [], agents: [], runId: 'run-1',
    conn: 'live', view: 'orch', stageEdit: vi.fn(),
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('step details', () => {
  it('shows the full specification and the parallel group of the selected step', () => {
    render();
    expect(host.querySelector('.sp-spec')?.textContent).toContain('Meet all acceptance criteria.');
    expect(host.querySelector('.sp-kicker')?.textContent).toContain('∥ feature-work');
  });

  it('names the group on every parallel step and on no other', () => {
    usePool.setState({
      stages: [
        stage,
        { ...stage, id: 'step-2', title: 'Audit dependencies' },
        { ...stage, id: 'step-3', title: 'Implement result', parallelGroup: undefined },
      ],
    });
    const kicker = (id: string) => {
      render(id);
      return host.querySelector('.sp-kicker')?.textContent ?? '';
    };
    expect(kicker('step-1')).toContain('∥ feature-work');
    expect(kicker('step-2')).toContain('∥ feature-work');
    expect(kicker('step-3')).not.toContain('∥');
  });

  it('shows edit controls only for an unlocked step on an editable connection', () => {
    render();
    expect(actionLabels()).toContain('Edit');

    usePool.setState({ stages: [{ ...stage, status: 'running' }] });
    render();
    expect(actionLabels()).not.toContain('Edit');

    usePool.setState({ stages: [stage], conn: 'offline' });
    render();
    expect(actionLabels()).not.toContain('Edit');
  });

  it("opens the worker's terminal when it has one, and offers none otherwise", () => {
    const openTerminal = vi.fn();
    render('step-1', 'pane-1', openTerminal);
    const terminal = [...host.querySelectorAll('button')].find((item) => item.textContent?.trim() === 'Terminal');
    expect(terminal).toBeDefined();
    act(() => terminal!.dispatchEvent(new MouseEvent('click', { bubbles: true })));
    expect(openTerminal).toHaveBeenCalledTimes(1);

    render('step-1', null, openTerminal);
    expect([...host.querySelectorAll('button')].some((item) => item.textContent?.trim() === 'Terminal')).toBe(false);
  });
});
