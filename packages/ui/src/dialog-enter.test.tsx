// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SettingsModal } from './SettingsModal';
import { LaunchModal } from './LaunchModal';
import { NeedsDrawer } from './NeedsDrawer';
import { CreateWorkspace } from './CreateWorkspace';
import { usePool } from './store';
import { useDialogFocus } from './use-dialog-focus';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: vi.fn(),
}));

/*
 * The palette bug (F1) was a keydown Enter handler that closed its dialog:
 * focus went back to the opener and the same keypress then activated it.
 * These tests audit every other useDialogFocus dialog for that pattern.
 */

let host: HTMLDivElement;
let root: Root;
let openerClicks = 0;

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  openerClicks = 0;
  usePool.setState({
    // A session needs a workspace folder: the selected plan's.
    runs: [{ id: 'run-1', title: 'Plan', root: 'C:/repo', attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS }],
    conn: 'live', runId: 'run-1', stages: [], settingsOpen: false, needsOpen: false, workspaceOpen: false, workspaceError: null,
    spawnTerminals: vi.fn(), createRun: vi.fn(),
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

const flush = () => act(async () => { await Promise.resolve(); });

/** keydown Enter, then what a browser does with an unconsumed Enter: activate the focused button. */
function pressEnter(target: HTMLElement): KeyboardEvent {
  const enter = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
  act(() => { target.dispatchEvent(enter); });
  const focused = document.activeElement;
  if (!enter.defaultPrevented && focused instanceof HTMLButtonElement) act(() => focused.click());
  return enter;
}

function Opener({ onOpen }: { onOpen: () => void }) {
  return <button type="button" className="opener" onClick={() => { openerClicks += 1; onOpen(); }}>open</button>;
}

async function openFrom(opener: () => HTMLButtonElement) {
  const button = opener();
  button.focus();
  act(() => button.click());
  await flush();
  expect(openerClicks).toBe(1);
  expect(button.contains(document.activeElement)).toBe(false);
  return button;
}

function button(label: string): HTMLButtonElement {
  const found = [...host.querySelectorAll<HTMLButtonElement>('button')].find((el) => el.textContent === label || el.getAttribute('aria-label') === label);
  if (!found) throw new Error(`Missing button ${label}`);
  return found;
}

describe('dialogs do not re-fire their opener on Enter', () => {
  it('settings: Enter on Done closes it and leaves the opener alone', async () => {
    act(() => root.render(<><Opener onOpen={() => usePool.getState().setSettingsOpen(true)} /><SettingsModal /></>));
    const opener = await openFrom(() => host.querySelector<HTMLButtonElement>('.opener')!);
    const done = button('Done');
    done.focus();
    pressEnter(done);
    expect(usePool.getState().settingsOpen).toBe(false);
    expect(document.activeElement).toBe(opener);
    expect(openerClicks).toBe(1);
  });

  it('launch: Enter on the submit button launches once and leaves the opener alone', async () => {
    function Harness() {
      const [open, setOpen] = useState(false);
      return <><Opener onOpen={() => setOpen(true)} />{open && <LaunchModal kind="terminal" onClose={() => setOpen(false)} />}</>;
    }
    act(() => root.render(<Harness />));
    const opener = await openFrom(() => host.querySelector<HTMLButtonElement>('.opener')!);
    const submit = button('Open terminal');
    submit.focus();
    pressEnter(submit);
    expect(usePool.getState().spawnTerminals).toHaveBeenCalledTimes(1);
    expect(host.querySelector('.launch-dialog')).toBeNull();
    expect(document.activeElement).toBe(opener);
    expect(openerClicks).toBe(1);
  });

  it('needs-you drawer: Enter on close closes it and leaves the opener alone', async () => {
    act(() => root.render(<><Opener onOpen={() => usePool.getState().setNeedsOpen(true)} /><NeedsDrawer /></>));
    const opener = await openFrom(() => host.querySelector<HTMLButtonElement>('.opener')!);
    const close = button('Close');
    close.focus();
    pressEnter(close);
    expect(usePool.getState().needsOpen).toBe(false);
    expect(document.activeElement).toBe(opener);
    expect(openerClicks).toBe(1);
  });

  it('create workspace: Enter in a field submits and is consumed', async () => {
    act(() => root.render(<><Opener onOpen={() => usePool.getState().setWorkspace(true)} /><CreateWorkspace /></>));
    await openFrom(() => host.querySelector<HTMLButtonElement>('.opener')!);
    const [folder] = [...host.querySelectorAll<HTMLInputElement>('.wsform input')];
    expect(document.activeElement).toBe(folder);
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
    act(() => {
      setter.call(folder, 'C:/src/app');
      folder.dispatchEvent(new Event('input', { bubbles: true }));
    });
    const enter = pressEnter(folder);
    expect(enter.defaultPrevented).toBe(true);
    expect(usePool.getState().createRun).toHaveBeenCalledWith('app', 'C:/src/app', undefined, undefined, undefined, {}, expect.objectContaining({ max_workers: 2 }));
    expect(openerClicks).toBe(1);
  });
});

describe('dialog focus stability', () => {
  it('create workspace opens again after closing (hooks run in a stable order)', async () => {
    act(() => root.render(<CreateWorkspace />));
    for (let i = 0; i < 2; i += 1) {
      act(() => usePool.getState().setWorkspace(true));
      await flush();
      expect(host.querySelector('.wsform')).not.toBeNull();
      act(() => usePool.getState().setWorkspace(false));
      expect(host.querySelector('.wsform')).toBeNull();
    }
  });

  it('typing in a later field keeps focus there', async () => {
    act(() => root.render(<CreateWorkspace />));
    act(() => usePool.getState().setWorkspace(true));
    await flush();
    const [, name] = [...host.querySelectorAll<HTMLInputElement>('.wsform input')];
    name.focus();
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
    act(() => {
      setter.call(name, 'My app');
      name.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await flush();
    expect(document.activeElement).toBe(name);
  });

  it('a new onClose identity on re-render does not move focus', async () => {
    function Dialog({ tick }: { tick: number }) {
      const ref = useDialogFocus<HTMLDivElement>(true, () => void tick);
      return <div ref={ref}><button type="button">first</button><button type="button" className="second">second {tick}</button></div>;
    }
    act(() => root.render(<Dialog tick={0} />));
    await flush();
    const second = host.querySelector<HTMLButtonElement>('.second')!;
    second.focus();
    act(() => root.render(<Dialog tick={1} />));
    await flush();
    expect(document.activeElement).toBe(second);
  });
});
