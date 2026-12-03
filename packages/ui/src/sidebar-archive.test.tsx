// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Sidebar } from './Sidebar';
import { usePool } from './store';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';

let host: HTMLDivElement;
let root: Root;
const archiveWorkspace = vi.fn();

function runs(includeArchived = true) {
  return [
    { id: 'active', title: 'Active plan', root: 'C:/active', attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS },
    ...(includeArchived ? [{ id: 'old', title: 'Old plan', root: 'C:/archived', attention: 0, artifacts: 0, workspaceArchived: true, settings: DEFAULT_PLAN_SETTINGS }] : []),
  ];
}

function render() { act(() => root.render(<Sidebar />)); }
function click(selector: string) {
  const button = host.querySelector<HTMLButtonElement>(selector);
  if (!button) throw new Error(`Missing button: ${selector}`);
  act(() => button.click());
}

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  archiveWorkspace.mockReset();
  usePool.setState({
    runId: 'active', conn: 'live', connReason: null, workspaceError: null,
    runs: runs(), archiveWorkspace,
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('sidebar archived workspaces disclosure', () => {
  it('starts collapsed while keeping active navigation and New workspace visible', () => {
    render();
    const toggle = host.querySelector<HTMLButtonElement>('#archived-workspaces-toggle');
    const list = host.querySelector<HTMLElement>('#archived-workspaces-list');
    expect(toggle?.getAttribute('aria-expanded')).toBe('false');
    expect(toggle?.getAttribute('aria-controls')).toBe('archived-workspaces-list');
    expect(list?.hidden).toBe(true);
    expect(host.querySelector('.ws.current')?.textContent).toContain('active');
    expect(host.textContent).toContain('New workspace');
    expect(list?.querySelector('[aria-label="Restore archived workspace"]')).not.toBeNull();
  });

  it('reveals and hides only the archived workspace list on activation', () => {
    render();
    click('#archived-workspaces-toggle');
    expect(host.querySelector('#archived-workspaces-toggle')?.getAttribute('aria-expanded')).toBe('true');
    expect(host.querySelector<HTMLElement>('#archived-workspaces-list')?.hidden).toBe(false);
    expect(host.querySelector('#archived-workspaces-list')?.textContent).toContain('archived');
    expect(host.querySelector('[aria-label="Restore archived workspace"]')).not.toBeNull();
    expect(host.querySelector('.ws.current')?.textContent).toContain('active');
    expect(host.textContent).toContain('New workspace');

    click('#archived-workspaces-toggle');
    expect(host.querySelector('#archived-workspaces-toggle')?.getAttribute('aria-expanded')).toBe('false');
    expect(host.querySelector<HTMLElement>('#archived-workspaces-list')?.hidden).toBe(true);
  });

  it('restores a workspace from the expanded list', () => {
    render();
    click('#archived-workspaces-toggle');
    click('[aria-label="Restore archived workspace"]');
    expect(archiveWorkspace).toHaveBeenCalledWith('root:c:/archived', false);
  });

  it('does not show a disclosure when no archived workspaces exist', () => {
    usePool.setState({ runs: runs(false) });
    render();
    expect(host.querySelector('#archived-workspaces-toggle')).toBeNull();
    expect(host.querySelector('#archived-workspaces-list')).toBeNull();
  });
});

describe('sidebar workspace row actions', () => {
  it('renders Archive and Restore as labelled icon buttons with tooltips', () => {
    render();
    const archive = host.querySelector<HTMLButtonElement>('[aria-label="Archive active workspace"]');
    const restore = host.querySelector<HTMLButtonElement>('[aria-label="Restore archived workspace"]');
    for (const button of [archive, restore]) {
      expect(button?.classList.contains('ws-archive')).toBe(true);
      expect(button?.textContent).toBe('');
      expect(button?.querySelector('svg')).not.toBeNull();
    }
    expect(archive?.title).toBe('Archive workspace');
    expect(restore?.title).toBe('Restore workspace');
  });
});
