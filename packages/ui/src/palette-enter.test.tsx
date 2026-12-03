// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Palette } from './Palette';
import { Sidebar } from './Sidebar';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => true,
  openStream: vi.fn(),
}));

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  usePool.setState({ view: 'orch', conn: 'demo', runs: [], runId: null, paletteOpen: false });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

function type(input: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
  act(() => {
    setter.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

/** keydown Enter, then what a browser does with an unconsumed Enter: activate the focused button. */
function pressEnter(target: HTMLElement): KeyboardEvent {
  const enter = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
  act(() => { target.dispatchEvent(enter); });
  const focused = document.activeElement;
  if (!enter.defaultPrevented && focused instanceof HTMLButtonElement) act(() => focused.click());
  return enter;
}

describe('palette Enter', () => {
  it('consumes Enter so the button focus returns to is not activated too', () => {
    act(() => root.render(<Palette />));
    act(() => usePool.getState().setPalette(true));
    const input = host.querySelector<HTMLInputElement>('.pal .pal-in input')!;
    type(input, 'Go to Terminals');
    const enter = pressEnter(input);
    expect(enter.defaultPrevented).toBe(true);
    expect(usePool.getState().view).toBe('work');
    expect(usePool.getState().paletteOpen).toBe(false);
  });

  it('switches to the picked plan even when opened from a focused sidebar plan', () => {
    usePool.setState({ core: new PanePoolCore(), closedPanes: [] });
    usePool.getState().loadDemo();
    act(() => root.render(<><Sidebar /><Palette /></>));
    const planButton = (title: string) => [...host.querySelectorAll<HTMLButtonElement>('.plan-item')]
      .find((button) => button.querySelector('.t')?.textContent === title)!;

    // The verify run's path: click "Endpoint sweep", then Ctrl+K, type, Enter.
    act(() => planButton('Endpoint sweep').click());
    planButton('Endpoint sweep').focus();
    expect(usePool.getState().runId).toBe('run-213');
    act(() => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', ctrlKey: true, bubbles: true, cancelable: true })); });
    expect(usePool.getState().paletteOpen).toBe(true);

    const input = host.querySelector<HTMLInputElement>('.pal .pal-in input')!;
    type(input, 'WF Migration');
    // The plan itself first; its panes (which name it in their hint) follow.
    expect([...host.querySelectorAll('.pal .pal-i .t')].map((el) => el.textContent)[0]).toBe('WF Migration · retry');
    pressEnter(input);

    expect(usePool.getState().paletteOpen).toBe(false);
    expect(usePool.getState().runId).toBe('run-214');
    expect(host.querySelector('.plan-item.on .t')?.textContent).toBe('WF Migration · retry');
  });

  it('picking a plan from Home opens it in the Plan view', () => {
    usePool.setState({ core: new PanePoolCore(), closedPanes: [] });
    usePool.getState().loadDemo();
    act(() => root.render(<Palette />));
    act(() => usePool.setState({ view: 'home', paletteOpen: true }));
    type(host.querySelector<HTMLInputElement>('.pal .pal-in input')!, 'Fix loop');
    pressEnter(host.querySelector<HTMLInputElement>('.pal .pal-in input')!);
    expect(usePool.getState().runId).toBe('run-212');
    expect(usePool.getState().view).toBe('orch');
  });

  it('"Go to Overview" opens the Overview', () => {
    act(() => root.render(<Palette />));
    act(() => usePool.setState({ view: 'work', sideOpen: true, paletteOpen: true }));
    type(host.querySelector<HTMLInputElement>('.pal .pal-in input')!, 'overview');
    expect([...host.querySelectorAll('.pal .pal-i .t')].map((el) => el.textContent)).toEqual(['Go to Overview']);
    pressEnter(host.querySelector<HTMLInputElement>('.pal .pal-in input')!);
    expect(usePool.getState().view).toBe('home');
    expect(usePool.getState().sideOpen).toBe(false);
  });
});
