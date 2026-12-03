import { describe, expect, it } from 'vitest';
import { ROLE_DRAWER_KEY, diffSummary, diffText, readRoleDrawer, roleLayout, roleLogRows, shortTime, waitsOnLabel, whoLabel, workspaceName, writeRoleDrawer } from './role-view-model';
import type { RoleMessage } from './roles-model';
import type { OrchestrationMessage } from './wire/snapshot';

const message = (id: string): OrchestrationMessage => ({ id, run_id: 'run-1', from: 'a', to: 'role:coordinator', message_type: 'message', subject: id, body: '', created_at: '0' });

describe('the role log', () => {
  const messages: RoleMessage[] = [
    { message: message('in'), dir: 'in', at: 3000, waiting: false },
    { message: message('out'), dir: 'out', at: 1000, waiting: false },
  ];
  const log = [{ at: '2000', by: 'user', what: 'release-pushed', text: 'pushed main' }];

  it('merges messages and log entries, newest first', () => {
    expect(roleLogRows(messages, log).map((row) => row.key)).toEqual(['m:in', 'l:0:2000', 'm:out']);
  });

  it('filters to messages in or out', () => {
    expect(roleLogRows(messages, log, 'in').map((row) => row.key)).toEqual(['m:in']);
    expect(roleLogRows(messages, log, 'out').map((row) => row.key)).toEqual(['m:out']);
  });
});

describe('diffs and labels', () => {
  it('writes diff lines and sums them up', () => {
    expect(diffText({ kind: 'added', text: '- a' })).toBe('+ - a');
    expect(diffText({ kind: 'removed', text: '- a' })).toBe('- - a');
    expect(diffText({ kind: 'heading', text: '## Facts' })).toBe('## Facts');
    expect(diffSummary([{ kind: 'heading' }, { kind: 'added' }, { kind: 'added' }, { kind: 'removed' }])).toBe('+2 · -1');
    expect(diffSummary([])).toBe('no change');
  });

  it('names who saved and the workspace', () => {
    expect(whoLabel('user')).toBe('You');
    expect(whoLabel('daemon')).toBe('Sambl');
    expect(whoLabel('agent-12')).toBe('the role');
    expect(workspaceName('root:c:/demo/repo-a')).toBe('repo-a');
  });

  it('shows a time today, a date before', () => {
    const now = new Date(2026, 10, 5, 15, 0).getTime();
    expect(shortTime(new Date(2026, 10, 5, 9, 7).getTime(), now)).toBe('09:07');
    expect(shortTime(new Date(2026, 9, 14, 9, 7).getTime(), now)).toBe('Oct 14');
    expect(shortTime(NaN, now)).toBe('');
  });
});

describe('the terminal-first layout', () => {
  const base = { live: false, keepAwake: true, workspaceActive: true, wakeFailed: false };
  it('shows the terminal while the pane is live, whatever else holds', () => {
    expect(roleLayout({ ...base, live: true, wakeFailed: true, keepAwake: false })).toBe('live');
  });

  it('says a keep-awake role starts or refreshes until its pane is live', () => {
    expect(roleLayout(base)).toBe('starting');
    expect(roleLayout({ ...base, lastWakeReason: 'restarted-after-exit' })).toBe('starting');
    expect(roleLayout({ ...base, lastWakeReason: 'daily-refresh', sleepReason: 'idle' })).toBe('refreshing');
    expect(roleLayout({ ...base, lastWakeReason: 'turn-refresh' })).toBe('refreshing');
    expect(roleLayout({ ...base, lastWakeReason: 'size-refresh' })).toBe('refreshing');
  });

  it('sleeps a role without keep-awake, one the user put to sleep and one of an archived workspace', () => {
    expect(roleLayout({ ...base, keepAwake: false })).toBe('asleep');
    expect(roleLayout({ ...base, sleepReason: 'requested' })).toBe('asleep');
    expect(roleLayout({ ...base, workspaceActive: false })).toBe('asleep');
  });

  it('shows a failed wake over starting or sleeping', () => {
    expect(roleLayout({ ...base, wakeFailed: true })).toBe('wake-failed');
    expect(roleLayout({ ...base, keepAwake: false, wakeFailed: true })).toBe('wake-failed');
  });

  it('says what the role waits on', () => {
    expect(waitsOnLabel(0, 0)).toBe('');
    expect(waitsOnLabel(1, 0)).toBe('1 open brief');
    expect(waitsOnLabel(2, 3)).toBe('2 open briefs · 3 queued messages');
  });
});

describe('the details drawer state', () => {
  const memory = () => {
    const items = new Map<string, string>();
    return { getItem: (key: string) => items.get(key) ?? null, setItem: (key: string, value: string) => { items.set(key, value); } };
  };
  it('is closed by default and remembers the open tab per role', () => {
    const storage = memory();
    expect(readRoleDrawer(storage, 'ws|role:coordinator')).toBeNull();
    writeRoleDrawer(storage, 'ws|role:coordinator', 'release');
    writeRoleDrawer(storage, 'ws|role:check-host', 'log');
    expect(readRoleDrawer(storage, 'ws|role:coordinator')).toBe('release');
    expect(readRoleDrawer(storage, 'ws|role:check-host')).toBe('log');
    writeRoleDrawer(storage, 'ws|role:coordinator', null);
    expect(readRoleDrawer(storage, 'ws|role:coordinator')).toBeNull();
    expect(readRoleDrawer(storage, 'ws|role:check-host')).toBe('log');
  });

  it('reads junk and a missing storage as closed', () => {
    const storage = memory();
    storage.setItem(ROLE_DRAWER_KEY, '{not json');
    expect(readRoleDrawer(storage, 'ws|role:coordinator')).toBeNull();
    storage.setItem(ROLE_DRAWER_KEY, JSON.stringify({ 'ws|role:coordinator': 'nope' }));
    expect(readRoleDrawer(storage, 'ws|role:coordinator')).toBeNull();
    expect(readRoleDrawer(undefined, 'ws|role:coordinator')).toBeNull();
  });
});
