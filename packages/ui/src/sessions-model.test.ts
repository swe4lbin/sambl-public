import { describe, expect, it } from 'vitest';
import {
  SESSION_DIRTY_CHECKOUT, changedFilesCount, claudeTrustPromptShown, previewBehindTips, sessionOutputAt, discardConsequence, isSessionRun, openSessions, sessionBranchLabel, sessionCreateCommand,
  sessionForAttention, sessionFromRun, sessionLandDisabledReason, sessionLive, workspaceRoots, type SessionSummary,
} from './sessions-model';
import type { LandingPreview } from './landing';
import type { Run } from './wire/snapshot';

const sessionRun = (extra: Partial<Run> = {}): Run => ({
  id: 'session-3', title: 'Fix login', status: 'running', root: 'C:/repo', archived: false, pipeline: { stages: [] },
  kind: 'session',
  session: { cwd: 'C:/wt/session-3', mode: 'worktree', agent_cli: 'claude', state: 'open' },
  branches: [{ repo: '', base_branch: 'main', plan_branch: 'sambl/session-3', worktree: 'C:/wt/session-3' } as NonNullable<Run['branches']>[number]],
  ...extra,
});

const summary = (extra: Partial<SessionSummary> = {}): SessionSummary => ({
  id: 'session-3', title: 'Fix login', root: 'C:/repo', agentCli: 'claude', mode: 'worktree', state: 'open',
  cwd: 'C:/wt/session-3', branch: 'sambl/session-3', baseBranch: 'main', archived: false, ...extra,
});

const preview = (files: string[][], commits = 1): LandingPreview => ({
  run_id: 'session-3', confirmation: '',
  repos: files.map((list, index) => ({
    repo: files.length > 1 ? `repo-${index}` : '', base_branch: 'main', plan_branch: 'sambl/session-3', base_sha: 'a', plan_sha: 'b',
    commits: Array.from({ length: commits }, (_, n) => ({ sha: `c${n}`, subject: 'work' })),
    files: list, blocking: [], push_triggers: [], pending_migrations: [], warnings: [],
  })),
});

describe('sessions model', () => {
  it('tells sessions from plans, including old journals without a kind', () => {
    expect(isSessionRun(sessionRun())).toBe(true);
    expect(isSessionRun({ kind: 'plan' })).toBe(false);
    expect(isSessionRun({})).toBe(false);
    expect(isSessionRun({ session: { cwd: 'C:/repo' } })).toBe(true);
  });

  it('summarises a session run with its agent, mode, branch and state', () => {
    expect(sessionFromRun(sessionRun())).toEqual(summary());
    const main = sessionFromRun(sessionRun({ session: { cwd: 'C:/repo', mode: 'main', agent_cli: null }, branches: [] }));
    expect(main).toMatchObject({ mode: 'main', agentCli: null, state: 'open', cwd: 'C:/repo' });
    expect(main.branch).toBeUndefined();
    expect(sessionBranchLabel(main)).toBe('workspace checkout');
    expect(sessionBranchLabel(summary())).toBe('sambl/session-3');
  });

  it('lists only open sessions and reads live from bound agents', () => {
    const sessions = [summary(), summary({ id: 'session-4', state: 'landed', archived: true }), summary({ id: 'session-5', archived: true })];
    expect(openSessions(sessions).map((session) => session.id)).toEqual(['session-3']);
    expect(sessionLive('session-3', [{ run_id: 'session-3' }])).toBe(true);
    expect(sessionLive('session-3', [{ run_id: 'run-1' }])).toBe(false);
  });

  it('counts changed files across repos from the landing preview', () => {
    expect(changedFilesCount(undefined)).toBeUndefined();
    expect(changedFilesCount(preview([['a.ts', 'b.ts']]))).toBe(2);
    expect(changedFilesCount(preview([['a.ts'], ['a.ts', 'c.ts']]))).toBe(3);
  });

  it('builds session-create with worktree mode by default', () => {
    expect(sessionCreateCommand({ root: ' C:/repo ', agentCli: 'omp' })).toEqual({ kind: 'session-create', root: 'C:/repo', mode: 'worktree', agent_cli: 'omp' });
    expect(sessionCreateCommand({ root: 'C:/repo', agentCli: null, mode: 'main', title: ' Shell ' })).toEqual({ kind: 'session-create', root: 'C:/repo', mode: 'main', agent_cli: null, title: 'Shell' });
    expect(sessionCreateCommand({ root: 'C:/repo', agentCli: null })).toEqual({ kind: 'session-create', root: 'C:/repo', mode: 'main', agent_cli: null });
    expect(sessionCreateCommand({ root: 'C:/repo', agentCli: 'claude', panes: 3 })).toEqual({ kind: 'session-create', root: 'C:/repo', mode: 'worktree', agent_cli: 'claude', panes: 3 });
    // Skip-permissions goes along for Claude Code only.
    expect(sessionCreateCommand({ root: 'C:/repo', agentCli: 'claude', skipPermissions: true })).toEqual({ kind: 'session-create', root: 'C:/repo', mode: 'worktree', agent_cli: 'claude', claude_skip_permissions: true });
    expect(sessionCreateCommand({ root: 'C:/repo', agentCli: 'omp', skipPermissions: true })).toEqual({ kind: 'session-create', root: 'C:/repo', mode: 'worktree', agent_cli: 'omp' });
  });

  it('says why a session cannot land', () => {
    expect(sessionLandDisabledReason(summary({ mode: 'main', branch: undefined }), 'live')).toMatch(/workspace checkout/);
    expect(sessionLandDisabledReason(summary(), 'offline')).toMatch(/Connect/);
    expect(sessionLandDisabledReason(summary({ branch: undefined }), 'live')).toMatch(/branch/);
    expect(sessionLandDisabledReason(summary(), 'live', preview([[]], 0))).toMatch(/Nothing to land/);
    expect(sessionLandDisabledReason(summary(), 'live', preview([['a.ts']]))).toBeNull();
  });

  it('names what Discard deletes', () => {
    expect(discardConsequence(summary())).toMatch(/worktree .* branch sambl\/session-3 are deleted/);
    expect(discardConsequence(summary({ mode: 'main' }))).toMatch(/checkout is left as it is/);
  });

  it('collects workspace folders from plans and sessions, once each', () => {
    const runs = [
      { id: 'run-1', root: 'C:/one' },
      { id: 'run-2', root: 'c:\\one\\' },
      { id: 'run-3', root: 'C:/archived', workspaceArchived: true },
      { id: 'run-4', root: '' },
    ];
    expect(workspaceRoots(runs, [summary({ root: 'C:/two' })])).toEqual(['C:/one', 'C:/two']);
  });

  it('finds the session holding a dirty-checkout merge by name, else by workspace', () => {
    const main = summary({ id: 'session-9', title: 'Shell', mode: 'main', root: 'C:/repo' });
    const runs = [{ id: 'run-1', root: 'C:/repo' }];
    const named = { kind: SESSION_DIRTY_CHECKOUT, runId: 'run-1', label: 'Landing Plan into C:/repo is held: session Shell (session-9) works there' };
    expect(sessionForAttention(named, [summary(), main], runs)?.id).toBe('session-9');
    const unnamed = { kind: SESSION_DIRTY_CHECKOUT, runId: 'run-1', label: 'held' };
    expect(sessionForAttention(unnamed, [summary(), main], runs)?.id).toBe('session-9');
    expect(sessionForAttention({ ...unnamed, kind: 'base-branch' }, [main], runs)).toBeUndefined();
  });
});

describe('session branch tips and pane output', () => {
  it("takes the latest output of the session's own panes", () => {
    const agents = [
      { run_id: 'session-3', pane_id: 'p1' }, { run_id: 'session-3', pane_id: 'p2' }, { run_id: 'run-1', pane_id: 'p3' },
    ];
    expect(sessionOutputAt('session-3', agents, {})).toBeUndefined();
    expect(sessionOutputAt('session-3', agents, { p1: 5, p2: 9, p3: 99 })).toBe(9);
  });

  it('calls a preview stale only when a readable tip moved', () => {
    const shown = preview([['a.txt']]); // plan_sha 'b'
    expect(previewBehindTips(shown, [{ repo: '', branch: 'sambl/session-3', sha: 'b' }])).toBe(false);
    expect(previewBehindTips(shown, [{ repo: '', branch: 'sambl/session-3', sha: 'c' }])).toBe(true);
    expect(previewBehindTips(shown, [{ repo: '', branch: 'sambl/session-3', sha: null }])).toBe(false);
    expect(previewBehindTips(shown, [{ repo: 'other', branch: 'sambl/session-3', sha: 'b' }])).toBe(true);
    expect(previewBehindTips(undefined, [{ repo: '', branch: 'sambl/session-3', sha: 'b' }])).toBe(true);
    expect(previewBehindTips(undefined, [{ repo: '', branch: 'sambl/session-3', sha: null }])).toBe(false);
  });

  it("recognizes Claude's folder trust prompt", () => {
    expect(claudeTrustPromptShown('Is this a project you created or one you trust?\n❯ 1. No, exit\n  2. Yes, I trust this folder')).toBe(true);
    expect(claudeTrustPromptShown('? for shortcuts')).toBe(false);
    expect(claudeTrustPromptShown(undefined)).toBe(false);
  });
});
