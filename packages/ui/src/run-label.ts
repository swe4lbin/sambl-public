import type { PoolState } from './store';
import { workspaceKey, workspaceLabel } from './runs-model';
import { roleOfRun } from './roles-model';

/** What a run ID names in the UI: a plan, a session, or a role (whose synthetic run is in no run list). */
export interface RunLabel {
  kind: 'plan' | 'session' | 'role';
  name: string;
  /** The workspace's label ("Sessions" for a session). */
  workspace?: string;
  /** The role, for kind 'role'. */
  roleId?: string;
  workspaceId?: string;
}

/** A workspace's label from any of its plans, else the last part of its folder. */
export function workspaceLabelOf(runs: PoolState['runs'], workspaceId: string): string {
  const run = runs.find((candidate) => workspaceKey(candidate.root, candidate.id) === workspaceId);
  if (run) return workspaceLabel(run.root, run.title, run.workspaceName);
  return workspaceId.replace(/^root:/, '').split('/').filter(Boolean).pop() ?? workspaceId;
}

export function runLabelOf(s: Pick<PoolState, 'runs' | 'sessions' | 'roles'>, runId: string | null | undefined): RunLabel | undefined {
  if (!runId) return undefined;
  const run = s.runs.find((candidate) => candidate.id === runId);
  if (run) return { kind: 'plan', name: run.title, workspace: workspaceLabel(run.root, run.title, run.workspaceName) };
  const session = s.sessions.find((candidate) => candidate.id === runId);
  if (session) return { kind: 'session', name: session.title, workspace: 'Sessions' };
  const role = roleOfRun(s.roles, runId);
  if (role) return { kind: 'role', name: role.name, workspace: workspaceLabelOf(s.runs, role.workspace_id), roleId: role.id, workspaceId: role.workspace_id };
  return undefined;
}
