import { useMemo } from 'react';
import { usePool, type PoolState } from './store';
import { workspaceKey } from './runs-model';
import { keepsAwake, nonDefaultOwner, rolePaneId, roleRow, rolesOfWorkspace, roleSlug, routedNote, workspaceRunIds, type RoleRow } from './roles-model';
import type { OrchestrationMessage } from './wire/snapshot';
import { shortAge } from './overview-table';
import { needsYouLabel } from './plan-status';
import { Icon } from './icons';
import { useNow } from './use-now';
import type { RunSummary } from './runs-model';
import './roles-group.css';

/*
 * The small "Roles" group of a workspace (ADR-008 section 8): one line per
 * role with its name, asleep or awake, the messages waiting for its next
 * wake, its open briefs and the last thing it did. The sidebar lists them
 * above the workspace's plans; the Overview puts them on one line under the
 * workspace header. A click opens the role page.
 */

type RowState = Pick<PoolState, 'roles' | 'messages' | 'briefs' | 'paneMeta' | 'runs' | 'sessions'>;

function rowsOf(s: RowState, workspaceId: string): RoleRow[] {
  const roles = rolesOfWorkspace(s.roles, workspaceId);
  if (!roles.length) return [];
  const runs = workspaceRunIds([...s.runs, ...s.sessions], workspaceId, workspaceKey);
  return roles.map((role) => {
    const paneId = rolePaneId(role);
    return roleRow(role, { messages: s.messages, briefs: s.briefs, lifecycle: paneId ? s.paneMeta[paneId]?.lifecycle : undefined, workspaceRuns: runs });
  });
}

/** A workspace's role rows, recomputed when what they read changes. */
export function useRoleRows(workspaceId: string): RoleRow[] {
  const roles = usePool((s) => s.roles);
  const messages = usePool((s) => s.messages);
  const briefs = usePool((s) => s.briefs);
  const paneMeta = usePool((s) => s.paneMeta);
  const runs = usePool((s) => s.runs);
  const sessions = usePool((s) => s.sessions);
  return useMemo(() => rowsOf({ roles, messages, briefs, paneMeta, runs, sessions }, workspaceId), [roles, messages, briefs, paneMeta, runs, sessions, workspaceId]);
}

const openRole = (row: RoleRow) => usePool.getState().openRole(row.role.workspace_id, row.role.id);

function stateLabel(row: RoleRow): string {
  return row.awake ? 'awake' : keepsAwake(row.role) ? 'kept awake, its pane not live yet' : 'asleep';
}

function rowTitle(row: RoleRow, now: number): string {
  return [
    `${row.role.name} (${row.role.id}) · ${stateLabel(row)}`,
    row.waiting ? `${row.waiting} message${row.waiting === 1 ? '' : 's'} wait for its next wake` : '',
    row.needs ? needsYouLabel(row.needs) : '',
    row.last ? `Last: ${row.last.text} (${shortAge(row.last.at, now)} ago)` : '',
  ].filter(Boolean).join('\n');
}

/** The sidebar's Roles group, above a workspace's plans. */
export function SidebarRoles({ workspaceId }: { workspaceId: string }) {
  const rows = useRoleRows(workspaceId);
  const shown = usePool((s) => (s.view === 'role' ? s.roleShown : null));
  const now = useNow(30_000);
  if (!rows.length) return null;
  return (
    <div className="side-roles" role="group" aria-label="Roles">
      {rows.map((row) => {
        const on = shown?.workspaceId === workspaceId && shown.roleId === row.role.id;
        return (
          <button key={row.role.id} type="button" className={'role-item' + (on ? ' on' : '')} data-role={row.role.id} data-awake={row.awake || undefined}
            aria-current={on ? 'page' : undefined} title={rowTitle(row, now)} onClick={() => openRole(row)}>
            <span className="role-ic" aria-hidden="true"><Icon name="role" /></span>
            <span className="t">{row.role.name}</span>
            {row.awake && <span className="role-awake">awake</span>}
            {row.needs > 0 ? <span className="badge need nb" title={needsYouLabel(row.needs)}>{row.needs}</span>
              : row.waiting > 0 ? <span className="role-n num" title={`${row.waiting} waiting`}>{row.waiting}</span>
                : row.last && <span className="role-age num">{shortAge(row.last.at, now)}</span>}
          </button>
        );
      })}
    </div>
  );
}

/** The Overview's Roles line under a workspace header: one quiet chip per role. */
export function OverviewRoles({ workspaceId }: { workspaceId: string }) {
  const rows = useRoleRows(workspaceId);
  const now = useNow(30_000);
  if (!rows.length) return null;
  return (
    <div className="ov-roles" role="list" aria-label="Roles">
      <span className="ov-roles-l" aria-hidden="true">Roles</span>
      {rows.map((row) => (
        <button key={row.role.id} type="button" role="listitem" className="ov-role" data-role={row.role.id} data-awake={row.awake || undefined}
          title={rowTitle(row, now)} onClick={() => openRole(row)}>
          <span className="role-ic" aria-hidden="true"><Icon name="role" /></span>
          <b>{row.role.name}</b>
          {row.awake && <span className="role-awake">awake</span>}
          {row.last && <span className="ov-role-last">{row.last.text}</span>}
          {row.needs > 0 && <span className="badge need" title={needsYouLabel(row.needs)}>{row.needs}</span>}
          {row.waiting > 0 && <span className="role-n num" title={`${row.waiting} waiting for its next wake`}>{row.waiting} waiting</span>}
          {row.last && <span className="role-age num">{shortAge(row.last.at, now)}</span>}
        </button>
      ))}
    </div>
  );
}

/** A plan's owner, only when it is not the Coordinator ("◇ Check host"). */
export function OwnerChip({ run }: { run: Pick<RunSummary, 'parent' | 'ownership' | 'root' | 'id'> }) {
  const owner = nonDefaultOwner(run);
  const role = usePool((s) => (owner ? s.roles.find((candidate) => candidate.id === owner && candidate.workspace_id === workspaceKey(run.root, run.id)) : undefined));
  if (!owner) return null;
  const name = role?.name ?? roleSlug(owner);
  return (
    <span className="owner-chip" data-owner={owner} title={`Owned by ${name}: only it changes this plan's order, waits and pause`}>
      <Icon name="role" />{name}
    </span>
  );
}

/** On a message the daemon rerouted: "for plan:run-118655 · routed to Coordinator", with why in its title. */
export function RoutedNote({ message, className }: { message: Pick<OrchestrationMessage, 'route' | 'to'>; className?: string }) {
  const roles = usePool((s) => s.roles);
  const note = routedNote(message, roles);
  if (!note) return null;
  return (
    <span className={'routed-note' + (className ? ` ${className}` : '')} data-routed="" title={message.route?.reason ? `${message.route.reason}: nobody else owns it` : undefined}>
      for {message.route?.routed_from} · {note}
    </span>
  );
}
