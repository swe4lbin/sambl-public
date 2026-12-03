import { describe, expect, test } from 'vitest';
import type { Snapshot } from './wire/snapshot';
import type { Command } from './wire/command';
import type { RpcRequest } from './wire/rpc_request';

/**
 * Generated-contract smoke: the checked-in `src/wire/*` modules must
 * describe the shapes this app actually speaks. If `pnpm gen:wire`
 * changes them incompatibly, this breaks at compile time.
 */
describe('wire-types', () => {
  test('snapshot shape matches app usage', () => {
    const s: Snapshot = {
      cursor: 2,
      runs: [{ id: 'run-1', title: 't', status: 'running', pipeline: { stages: [] }, settings: { granularity: 'balanced', worker_assignment: 'fresh', start_policy: 'auto', keep_completed_workers: false } }],
      workspaces: [],
      stages: [],
      agents: [],
      panes: [],
      attention: [],
      artifacts: [],
      attempts: [],
      messages: [],
    };
    expect(s.cursor).toBe(2);
  });

  test('command and request shapes match app usage', () => {
    const c: Command = { kind: 'worktree-list', repo: '.' };
    const r: RpcRequest = { jsonrpc: '2.0', id: 1, method: 'cmd', params: c };
    expect(r.method).toBe('cmd');
  });
});
