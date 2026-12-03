// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ScratchSection } from './ScratchSection';
import { scratchRows, scratchTotal, type ScratchListing } from './scratch-model';
import { postCmd } from './daemon';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  isDemo: () => false,
  postCmd: vi.fn(async () => ({})),
}));

const listing: ScratchListing = {
  root: 'C:/wt/sambl-scratch/inst',
  allowed_roots: ['C:/wt/sambl-scratch/inst'],
  log_file: 'C:/wt/sambl-scratch/removals.log',
  entries: [
    { path: 'C:/wt/sambl-scratch/inst/pane-a', owner: 'pane-a', kind: 'worker', bytes: 1024, reason: 'pane open' },
    { path: 'C:/wt/sambl-scratch/inst/pane-b', owner: 'pane-b', kind: 'orchestrator', bytes: 4096, removable: true, reason: 'pane closed' },
    { path: 'C:/wt/sambl-scratch/inst/pane-c', owner: 'pane-c', kind: 'session', reason: 'pane open' },
    { path: 'C:/Temp/sambl-wt-x-1', owner: 'sambl-wt-x-1', kind: 'test', bytes: 99999, temp: true, reason: 'test process gone' },
  ],
};

describe('scratch model', () => {
  it('lists pane scratch per owner, biggest first, without temp folders', () => {
    const rows = scratchRows(listing);
    expect(rows.map((row) => row.owner)).toEqual(['pane-b', 'pane-a', 'pane-c']);
    expect(rows[0].removable).toBe(true);
    expect(scratchTotal(rows)).toBe(5120);
  });
});

describe('ScratchSection', () => {
  let host: HTMLDivElement;
  let root: Root;
  beforeEach(() => {
    host = document.createElement('div');
    document.body.append(host);
    root = createRoot(host);
  });
  afterEach(() => {
    act(() => root.unmount());
    host.remove();
    vi.mocked(postCmd).mockReset();
  });

  it('shows each owner with its size from scratch-list', async () => {
    vi.mocked(postCmd).mockResolvedValue({ result: listing });
    await act(async () => { root.render(<ScratchSection live />); });
    await act(async () => { await Promise.resolve(); });
    expect(vi.mocked(postCmd).mock.calls[0][1]).toEqual({ kind: 'scratch-list' });
    const text = host.textContent ?? '';
    expect(text).toContain('pane-b');
    expect(text).toContain('removed next sweep: pane closed');
    expect(text).toContain('in 3 folders');
    expect(text).not.toContain('sambl-wt-x-1');
  });

  it('renders nothing while the daemon is not live', async () => {
    await act(async () => { root.render(<ScratchSection live={false} />); });
    expect(host.textContent).toBe('');
    expect(postCmd).not.toHaveBeenCalled();
  });
});
