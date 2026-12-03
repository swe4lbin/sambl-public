// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';
import { focusPageTerminal, keyboardTaken, pageKey, pageTerminal } from './page-focus';

function core(...panes: [id: string, runId: string][]): PanePoolCore {
  const pool = new PanePoolCore();
  for (const [id, runId] of panes) pool.register(id, runId, id);
  return pool;
}
const page = (overrides: Partial<Parameters<typeof pageTerminal>[0]>) => ({
  view: 'orch' as const, core: core(), sessionId: null, runId: 'run-1', orchestratorPaneId: null, maximizedId: null, paneMeta: {}, terminalFilter: 'all' as const,
  ...overrides,
});

describe('the terminal a page types into', () => {
  it('is a session’s focused pane, else its first', () => {
    const pool = core(['pane-orch', 'run-1'], ['pane-s1', 'session-1'], ['pane-s1-2', 'session-1']);
    expect(pageTerminal(page({ view: 'session', sessionId: 'session-1', core: pool }))).toBe('pane-s1');
    pool.focus('pane-s1-2');
    expect(pageTerminal(page({ view: 'session', sessionId: 'session-1', core: pool }))).toBe('pane-s1-2');
  });

  it('is the plan’s orchestrator in the Plan view and none on the Overview', () => {
    expect(pageTerminal(page({ view: 'orch', orchestratorPaneId: 'pane-orch' }))).toBe('pane-orch');
    expect(pageTerminal(page({ view: 'home', orchestratorPaneId: 'pane-orch' }))).toBeNull();
  });

  it('is the maximized, else focused, else first pane of the plan the Terminals filter shows', () => {
    const pool = core(['pane-other', 'run-2'], ['pane-a', 'run-1'], ['pane-b', 'run-1']);
    const paneMeta = { 'pane-a': { kind: 'agent' as const, lifecycle: 'live' as const }, 'pane-b': { kind: 'terminal' as const, lifecycle: 'live' as const } };
    expect(pageTerminal(page({ view: 'work', core: pool, paneMeta }))).toBe('pane-a');
    expect(pageTerminal(page({ view: 'work', core: pool, paneMeta, terminalFilter: 'terminals' }))).toBe('pane-b');
    expect(pageTerminal(page({ view: 'work', core: pool, paneMeta, maximizedId: 'pane-b' }))).toBe('pane-b');
  });

  it('is the role page’s pane once it is live, and its key changes when it goes live', () => {
    const pool = core(['pane-role-coordinator-1', 'role-coordinator-1']);
    const roles = [{ id: 'role:coordinator', workspace_id: 'ws', run_id: 'role-coordinator-1' }] as never;
    const roleShown = { workspaceId: 'ws', roleId: 'role:coordinator' };
    const starting = page({ view: 'role', core: pool, roles, roleShown });
    const live = page({ view: 'role', core: pool, roles, roleShown, paneMeta: { 'pane-role-coordinator-1': { kind: 'agent', lifecycle: 'live' } } });
    expect(pageTerminal(starting)).toBeNull();
    expect(pageTerminal(live)).toBe('pane-role-coordinator-1');
    const key = (state: typeof live) => pageKey({ ...state, selectionRevision: 1 });
    expect(key(starting)).not.toBe(key(live));
    expect(key(starting)).toContain('ws|role:coordinator');
  });

  it('changes with the page, a fresh pick and the orchestrator arriving, and is empty on the Overview', () => {
    const base = { view: 'orch' as const, sessionId: null, runId: 'run-1', orchestratorPaneId: null, selectionRevision: 1 };
    expect(pageKey({ ...base, view: 'home' })).toBe('');
    const keys = new Set([
      pageKey(base),
      pageKey({ ...base, orchestratorPaneId: 'pane-orch' }),
      pageKey({ ...base, selectionRevision: 2 }),
      pageKey({ ...base, view: 'work' }),
      pageKey({ ...base, view: 'session', sessionId: 'session-1' }),
    ]);
    expect(keys.size).toBe(5);
    // Terminals keeps its key while the orchestrator changes.
    expect(pageKey({ ...base, view: 'work', orchestratorPaneId: 'pane-orch' })).toBe(pageKey({ ...base, view: 'work' }));
  });
});

describe('focusing the page’s terminal', () => {
  let focus: ReturnType<typeof vi.fn>;
  beforeEach(() => {
    document.body.innerHTML = '';
    focus = vi.fn();
    const pool = core(['pane-orch', 'run-1'], ['pane-s1', 'session-1']);
    usePool.setState({ ...usePool.getInitialState(), core: pool, view: 'session', sessionId: 'session-1', runId: 'run-1' });
    usePool.setState({ handles: { 'pane-s1': { focus } as never } });
  });

  it('focuses it and makes it the focused pane', () => {
    focusPageTerminal();
    expect(focus).toHaveBeenCalledOnce();
    expect(usePool.getState().core.focusedId).toBe('pane-s1');
  });

  it('leaves the keyboard to a field or dialog the user is in', () => {
    const input = document.createElement('input');
    document.body.append(input);
    input.focus();
    expect(keyboardTaken(document.activeElement)).toBe(true);
    focusPageTerminal();
    expect(focus).not.toHaveBeenCalled();

    const dialog = document.createElement('div');
    dialog.setAttribute('role', 'dialog');
    const close = document.createElement('button');
    dialog.append(close);
    document.body.append(dialog);
    close.focus();
    expect(keyboardTaken(document.activeElement)).toBe(true);
  });

  it('takes it from a button and from another terminal', () => {
    const button = document.createElement('button');
    document.body.append(button);
    button.focus();
    expect(keyboardTaken(document.activeElement)).toBe(false);
    const xterm = document.createElement('div');
    xterm.className = 'xterm';
    const textarea = document.createElement('textarea');
    xterm.append(textarea);
    document.body.append(xterm);
    textarea.focus();
    expect(keyboardTaken(document.activeElement)).toBe(false);
    focusPageTerminal();
    expect(focus).toHaveBeenCalledOnce();
  });
});
