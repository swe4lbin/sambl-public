import type { RoleLogEntry } from './wire/role_info';
import type { RoleDiffLine } from './wire/role_state_history';
import { toMs, type RoleMessage } from './roles-model';

/*
 * The Role page's pure parts: its log (messages in and out, merged with the
 * role's own log of definition changes, state saves and release pushes),
 * diff lines, times and the workspace's name from its ID.
 */

export type LogFilter = 'all' | 'in' | 'out';

export type LogRow =
  | { kind: 'message'; key: string; at: number; entry: RoleMessage }
  | { kind: 'log'; key: string; at: number; entry: RoleLogEntry };

/** Messages and log entries in one list, newest first; In and Out show messages only. */
export function roleLogRows(messages: readonly RoleMessage[], log: readonly RoleLogEntry[], filter: LogFilter = 'all'): LogRow[] {
  const rows: LogRow[] = messages
    .filter((entry) => filter === 'all' || entry.dir === filter)
    .map((entry) => ({ kind: 'message' as const, key: `m:${entry.message.id}`, at: entry.at, entry }));
  if (filter === 'all') log.forEach((entry, index) => rows.push({ kind: 'log', key: `l:${index}:${entry.at}`, at: toMs(entry.at), entry }));
  return rows.sort((a, b) => (b.at || 0) - (a.at || 0));
}

/** "14:27" today, else "Oct 14". */
export function shortTime(at: number, now: number): string {
  if (!Number.isFinite(at)) return '';
  const date = new Date(at);
  const today = new Date(now);
  if (date.toDateString() === today.toDateString()) return `${String(date.getHours()).padStart(2, '0')}:${String(date.getMinutes()).padStart(2, '0')}`;
  return date.toLocaleDateString('en-US', { month: 'short', day: 'numeric' });
}

/** A diff line as text: "+ added", "- removed", or the heading itself. */
export function diffText(line: Pick<RoleDiffLine, 'kind' | 'text'>): string {
  return line.kind === 'added' ? `+ ${line.text}` : line.kind === 'removed' ? `- ${line.text}` : line.text;
}

/** "+2 · -1" for a version's diff (headings not counted); "no change" for none. */
export function diffSummary(diff: readonly Pick<RoleDiffLine, 'kind'>[]): string {
  const added = diff.filter((line) => line.kind === 'added').length;
  const removed = diff.filter((line) => line.kind === 'removed').length;
  const parts = [added ? `+${added}` : '', removed ? `-${removed}` : ''].filter(Boolean);
  return parts.length ? parts.join(' · ') : 'no change';
}

/** Who saved or approved, in words: "You", "Sambl", "the role" (its agent), else as given. */
export function whoLabel(by: string): string {
  if (by === 'user') return 'You';
  if (by === 'daemon') return 'Sambl';
  if (by.startsWith('agent-')) return 'the role';
  return by;
}

/** A workspace's folder name from its ID (`root:c:/demo/repo-a` → `repo-a`). */
export function workspaceName(workspaceId: string): string {
  const path = workspaceId.replace(/^root:/, '');
  return path.split('/').filter(Boolean).at(-1) ?? workspaceId;
}

/*
 * The terminal-first role page (ADR-008 amendment of 2026-11-15): what its
 * main area shows, and the details drawer, remembered per role.
 */

/** What the main area of the role page shows: the live terminal, or why there is none. */
export type RoleLayout = 'live' | 'starting' | 'refreshing' | 'asleep' | 'wake-failed';

export const ROLE_LAYOUT_LABEL: Record<RoleLayout, string> = {
  live: 'Awake', starting: 'Starting', refreshing: 'Refreshing', asleep: 'Asleep', 'wake-failed': 'Wake failed',
};

/** `RoleWake::reason` of a keep-awake pane's daily, size or turn refresh. */
const REFRESH_REASONS = new Set(['daily-refresh', 'size-refresh', 'turn-refresh', 'account-refresh']);

/**
 * The role page's layout. A live pane shows its terminal. Otherwise a raised
 * `role-wake-failed` item wins; a keep-awake role (in a workspace with an
 * unarchived plan or session, not put to sleep by the user) is starting, or
 * refreshing when its latest wake was a refresh; any other role sleeps.
 */
export function roleLayout(input: {
  live: boolean; keepAwake: boolean; workspaceActive: boolean; wakeFailed: boolean;
  sleepReason?: string | null; lastWakeReason?: string | null;
}): RoleLayout {
  if (input.live) return 'live';
  if (input.wakeFailed) return 'wake-failed';
  if (!input.keepAwake || !input.workspaceActive || input.sleepReason === 'requested') return 'asleep';
  return input.lastWakeReason && REFRESH_REASONS.has(input.lastWakeReason) ? 'refreshing' : 'starting';
}

/** "2 open briefs · 1 queued message": what the role waits on, or '' for nothing. */
export function waitsOnLabel(briefs: number, queued: number): string {
  return [
    briefs ? `${briefs} open brief${briefs === 1 ? '' : 's'}` : '',
    queued ? `${queued} queued message${queued === 1 ? '' : 's'}` : '',
  ].filter(Boolean).join(' · ');
}

/** The details drawer's tabs; Release train and Production are the Coordinator's only. */
export type DrawerTab = 'charter' | 'state' | 'subs' | 'perms' | 'log' | 'release' | 'prod';
export const DRAWER_TABS: readonly DrawerTab[] = ['charter', 'state', 'subs', 'perms', 'log', 'release', 'prod'];

/** Where the drawer's open tab per role is remembered (role key → tab; absent = closed). */
export const ROLE_DRAWER_KEY = 'sambl.roleDrawer';

type Store = Pick<Storage, 'getItem' | 'setItem'>;

/** The drawer tab remembered for `key`, or null (closed, the default). */
export function readRoleDrawer(storage: Store | undefined, key: string): DrawerTab | null {
  try {
    const value = (JSON.parse(storage?.getItem(ROLE_DRAWER_KEY) ?? '{}') as Record<string, unknown>)[key];
    return typeof value === 'string' && (DRAWER_TABS as readonly string[]).includes(value) ? value as DrawerTab : null;
  } catch {
    return null;
  }
}

/** Remember `tab` for `key` (null: closed). */
export function writeRoleDrawer(storage: Store | undefined, key: string, tab: DrawerTab | null): void {
  try {
    const all = JSON.parse(storage?.getItem(ROLE_DRAWER_KEY) ?? '{}') as Record<string, unknown>;
    if (tab) all[key] = tab;
    else delete all[key];
    storage?.setItem(ROLE_DRAWER_KEY, JSON.stringify(all));
  } catch {
    /* storage full or blocked: the drawer still opens, it is just not remembered */
  }
}
