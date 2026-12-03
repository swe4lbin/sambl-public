// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Sidebar } from './Sidebar';
import { TopBar } from './TopBar';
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
  usePool.setState({ core: new PanePoolCore(), closedPanes: [] });
  usePool.getState().loadDemo();
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('app chrome', () => {
  it('labels demo mode exactly once', () => {
    act(() => root.render(<><Sidebar /><TopBar onLaunch={() => {}} /></>));
    const mentions = [...host.querySelectorAll('*')]
      .filter((el) => el.children.length === 0 && /demo/i.test(el.textContent ?? ''));
    expect(mentions.map((el) => el.className)).toEqual(['sfoot-conn']);
    expect(host.querySelector('.top .pill[class*="conn-"]')).toBeNull();
  });

  it('still shows the top-bar connection pill when offline', () => {
    act(() => usePool.setState({ conn: 'offline', connReason: 'refused' }));
    act(() => root.render(<TopBar onLaunch={() => {}} />));
    expect(host.querySelector('.top .pill[class*="conn-"]')?.textContent).toContain('offline');
  });

  it('shows the search shortcut for the platform, Ctrl+K off macOS', () => {
    // jsdom reports an empty navigator.platform, like Windows and Linux here.
    act(() => root.render(<Sidebar />));
    const omni = host.querySelector('.omni')!;
    expect(omni.querySelector('.kbd')?.textContent).toBe('Ctrl+K');
    expect(omni.getAttribute('aria-keyshortcuts')).toBe('Control+K');
    expect(omni.textContent).not.toContain('⌘');
  });
});
