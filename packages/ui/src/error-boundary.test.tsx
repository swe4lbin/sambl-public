// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ErrorBoundary, retryableLazy } from './ErrorBoundary';

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.spyOn(console, 'error').mockImplementation(() => {});
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.restoreAllMocks();
});

const button = (label: string) => [...host.querySelectorAll('button')].find((b) => b.textContent === label)!;

describe('ErrorBoundary', () => {
  it('shows what failed in place of its part, and Retry renders it again', () => {
    let fail = true;
    function Flaky() {
      if (fail) throw new Error('bad snapshot field');
      return <p>recovered</p>;
    }
    act(() => root.render(<div><ErrorBoundary name="Sidebar"><Flaky /></ErrorBoundary><p>rest of the app</p></div>));
    expect(host.querySelector('[role="alert"]')?.textContent).toContain('Sidebar failed to render');
    expect(host.textContent).toContain('bad snapshot field');
    expect(host.textContent).toContain('rest of the app');
    expect(button('Reload window')).toBeDefined();
    fail = false;
    act(() => button('Retry').click());
    expect(host.textContent).toContain('recovered');
    expect(host.querySelector('.error-boundary')).toBeNull();
  });

  it('retries a lazy chunk that failed to load', async () => {
    let attempt = 0;
    const Panel = retryableLazy(async () => {
      attempt += 1;
      if (attempt === 1) throw new Error('Failed to fetch dynamically imported module');
      return { default: () => <p>panel loaded</p> };
    });
    await act(async () => root.render(<ErrorBoundary name="Settings" onRetry={Panel.retry}><Panel.Component /></ErrorBoundary>));
    expect(host.textContent).toContain('Settings failed to render');
    expect(host.textContent).toContain('Failed to fetch dynamically imported module');
    await act(async () => button('Retry').click());
    expect(host.textContent).toContain('panel loaded');
    expect(attempt).toBe(2);
  });
});
