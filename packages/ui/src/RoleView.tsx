import { useEffect, useId, useMemo, useState } from 'react';
import { usePool } from './store';
import { workspaceKey } from './runs-model';
import {
  COORDINATOR, NOT_EMITTED, ROLE_PERMISSIONS, ROLE_RULES_HINT, dueLabel, factAgeLabel, findRole, isUserDecision, keepsAwake, logLine, memoryDirOf, messageLine, parseRoleState, roleBriefs, roleKey, roleMessages,
  rolePaneId, rulesBytes, stateSizeLabel, subscriptionEvent, subscriptionLabel, toMs, waitingCount, type RoleMessage, type RoleRef,
} from './roles-model';
import {
  ROLE_LAYOUT_LABEL, diffSummary, diffText, readRoleDrawer, roleLayout, roleLogRows, shortTime, waitsOnLabel, whoLabel, writeRoleDrawer,
  type DrawerTab, type LogFilter, type LogRow, type RoleLayout,
} from './role-view-model';
import type { Brief, Role } from './wire/snapshot';
import type { RoleLogEntry } from './wire/role_info';
import type { RoleStateHistory } from './wire/role_state_history';
import { Markdown } from './markdown';
import { BriefCard } from './BriefCard';
import { StatusMark, type MarkKind } from './StatusMark';
import { Icon } from './icons';
import { LazyPaneView } from './terminals-lazy';
import { ReleaseTrain } from './ReleaseTrain';
import { Production } from './Production';
import { demoScreen } from './demo-screens';
import { useNow } from './use-now';
import './roles.css';

/*
 * The Role page (ADR-008 section 8, terminal-first since the amendment of
 * 2026-11-15): the role's live agent pane fills the main area like a step
 * or session terminal (focused on open, typing goes to the agent), under
 * one compact header row: its glyph, name, state (Awake, Starting,
 * Refreshing, Asleep, Wake failed), what it waits on (open briefs, queued
 * messages) and Details. Without a live pane the terminal area says why:
 * a keep-awake role starting or refreshing, a sleeping role with Wake, a
 * failed wake with its item and Wake.
 *
 * Details opens a right-side drawer (closed by default, its open tab
 * remembered per role): Charter (with Keep awake and Message), State file
 * (edit, history with diffs and revert), Subscriptions, Permissions, Log
 * (its open briefs on top, messages in and out, its own log) and, for the
 * Coordinator, the Release train.
 */

const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;
const tokens = (n: number) => (n >= 1_000_000 ? `${+(n / 1_000_000).toFixed(1)}M` : n >= 1000 ? `${Math.round(n / 1000)}k` : String(n));

const LAYOUT_MARK: Record<RoleLayout, MarkKind> = { live: 'running', starting: 'running', refreshing: 'running', asleep: 'asleep', 'wake-failed': 'failed' };

const storage = () => (typeof window === 'undefined' ? undefined : window.localStorage);

export function RoleView() {
  const ref = usePool((s) => s.roleShown);
  const role = usePool((s) => findRole(s.roles, s.roleShown));
  if (!ref || !role) {
    return (
      <div className="rl-page rl-gone" role="status">
        <b>No such role</b>
        <p>{ref ? `${ref.roleId} is not a role of this workspace (any more).` : 'Pick a role in the sidebar.'}</p>
      </div>
    );
  }
  return <RolePage key={roleKey(ref)} role={role} refs={ref} />;
}

/** The role's layout from the pool: its pane's lifecycle, keep_awake, its wake-failed item, its workspace's plans. */
function useRoleLayout(role: Role): RoleLayout {
  const paneId = rolePaneId(role);
  const live = usePool((s) => !!paneId && s.paneMeta[paneId]?.lifecycle === 'live' && s.core.has(paneId));
  const sleepReason = usePool((s) => (paneId ? s.paneMeta[paneId]?.sleep?.reason : undefined));
  const wakeFailed = usePool((s) => !!paneId && s.attention.some((item) => item.kind === 'role-wake-failed' && item.paneId === paneId));
  const workspaceActive = usePool((s) => s.runs.some((run) => !run.archived && workspaceKey(run.root, run.id) === role.workspace_id)
    || s.sessions.some((session) => workspaceKey(session.root, session.id) === role.workspace_id));
  return roleLayout({ live, keepAwake: keepsAwake(role), workspaceActive, wakeFailed, sleepReason, lastWakeReason: role.last_wake?.reason });
}

/** Its open briefs and the messages queued for it. */
function useRoleWaits(role: Role) {
  const messages = usePool((s) => s.messages);
  const runs = usePool((s) => s.runs);
  const sessions = usePool((s) => s.sessions);
  const allBriefs = usePool((s) => s.briefs);
  const workspaceRuns = useMemo(() => new Set([...runs.map((run) => ({ id: run.id, root: run.root })), ...sessions.map((session) => ({ id: session.id, root: session.root }))]
    .filter((run) => workspaceKey(run.root, run.id) === role.workspace_id).map((run) => run.id)), [runs, sessions, role.workspace_id]);
  const list = useMemo(() => roleMessages(messages, role, workspaceRuns), [messages, role, workspaceRuns]);
  const briefs = useMemo(() => roleBriefs(allBriefs, role), [allBriefs, role]);
  return { list, briefs, queued: waitingCount(list) };
}

function RolePage({ role, refs }: { role: Role; refs: RoleRef }) {
  const key = roleKey(refs);
  const [drawer, setDrawerState] = useState<DrawerTab | null>(() => readRoleDrawer(storage(), key));
  const setDrawer = (tab: DrawerTab | null) => {
    setDrawerState(tab);
    writeRoleDrawer(storage(), key, tab);
  };
  const layout = useRoleLayout(role);
  const waits = useRoleWaits(role);
  const coordinator = role.id === COORDINATOR;
  // A remembered Release train tab of a role that is no Coordinator (any more) opens on its charter.
  const tab = (drawer === 'release' || drawer === 'prod') && !coordinator ? 'charter' : drawer;
  const drawerId = useId();
  return (
    <div className="rl-page" data-role={role.id} data-layout={layout} data-awake={layout === 'live' || undefined} data-drawer={tab ?? undefined}>
      <RoleHeader role={role} layout={layout} briefs={waits.briefs.length} queued={waits.queued} drawerId={drawerId} drawerOpen={!!tab}
        onDetails={() => setDrawer(tab ? null : 'charter')} onBriefs={() => setDrawer('log')} />
      <div className="rl-body">
        <section className="rl-stage" aria-label={`${role.name}: terminal`}>
          {layout === 'live' ? <RoleTerminal role={role} /> : <RoleIdle role={role} layout={layout} />}
        </section>
        {tab && <RoleDrawer id={drawerId} role={role} refs={refs} tab={tab} onTab={setDrawer} onClose={() => setDrawer(null)} waits={waits} />}
      </div>
    </div>
  );
}

/* ------------------------------------------------------------------ */
/* Header row                                                          */
/* ------------------------------------------------------------------ */

function RoleHeader({ role, layout, briefs, queued, drawerId, drawerOpen, onDetails, onBriefs }: {
  role: Role; layout: RoleLayout; briefs: number; queued: number; drawerId: string; drawerOpen: boolean; onDetails: () => void; onBriefs: () => void;
}) {
  const waits = waitsOnLabel(briefs, queued);
  return (
    <header className="rl-head">
      <span className={'rl-glyph' + (layout === 'live' ? ' awake' : '')} aria-hidden="true"><Icon name="role" /></span>
      <h1>{role.name}</h1>
      <span className={'rl-state' + (layout === 'live' ? ' awake' : '')} data-state={layout}>
        <StatusMark kind={LAYOUT_MARK[layout]} label={ROLE_LAYOUT_LABEL[layout]} />{ROLE_LAYOUT_LABEL[layout]}
      </span>
      {waits && (
        <span className="rl-waits" title={`What ${role.name} waits on`}>
          {briefs > 0 && <button type="button" className="rl-waits-briefs" onClick={onBriefs} title="Open its briefs in the details">{plural(briefs, 'open brief')}</button>}
          {briefs > 0 && queued > 0 && <span aria-hidden="true"> · </span>}
          {queued > 0 && <span className="rl-waits-queued">{plural(queued, 'queued message')}</span>}
        </span>
      )}
      <span className="rl-grow" />
      <button type="button" className={'btn sm rl-details' + (drawerOpen ? ' on' : '')} aria-expanded={drawerOpen} aria-controls={drawerOpen ? drawerId : undefined} onClick={onDetails}>
        Details
      </button>
    </header>
  );
}

/* ------------------------------------------------------------------ */
/* The terminal area                                                   */
/* ------------------------------------------------------------------ */

function RoleTerminal({ role }: { role: Role }) {
  const paneId = rolePaneId(role)!;
  const title = usePool((s) => s.core.ordered().find((pane) => pane.id === paneId)?.title ?? role.name);
  const demo = usePool((s) => s.conn === 'demo');
  // Demo panes have no agent behind them: show the role's demo transcript where its terminal would be.
  const transcript = demo ? demoScreen(paneId) : undefined;
  return (
    <div className="rl-term" data-pane={paneId} data-demo={transcript !== undefined || undefined}>
      {transcript !== undefined
        ? <pre className="rl-demo-term" aria-label={`${title} terminal`}>{transcript}</pre>
        : <LazyPaneView id={paneId} title={title} />}
    </div>
  );
}

function RoleIdle({ role, layout }: { role: Role; layout: Exclude<RoleLayout, 'live'> }) {
  const paneId = rolePaneId(role);
  const now = useNow(30_000);
  const pending = usePool((s) => !!paneId && !!s.panePending[paneId]);
  const error = usePool((s) => (paneId ? s.paneSleepErrors[paneId] : undefined));
  const item = usePool((s) => (paneId ? s.attention.find((candidate) => candidate.kind === 'role-wake-failed' && candidate.paneId === paneId) : undefined));
  const wokeAt = toMs(role.last_wake?.at);
  const wake = paneId ? (
    <button type="button" className="btn p sm rl-wake" disabled={pending} onClick={() => usePool.getState().wakePane(paneId)}
      title="A fresh conversation with its charter, state file and waiting messages">
      {pending ? 'Waking…' : 'Wake'}
    </button>
  ) : null;
  if (layout === 'starting' || layout === 'refreshing') {
    return (
      <div className="rl-idle" data-layout={layout} role="status" aria-live="polite">
        <span className="rl-spin" aria-hidden="true" />
        <b>{layout === 'starting' ? `Starting the ${role.name}…` : `Refreshing the ${role.name}…`}</b>
        <p>{layout === 'starting'
          ? 'Its Claude Code terminal opens here once the pane is live.'
          : 'A fresh conversation: it read its state file back and starts again from it.'}</p>
      </div>
    );
  }
  if (layout === 'wake-failed') {
    return (
      <div className="rl-idle" data-layout={layout} role="alert">
        <b>Wake failed</b>
        <p className="rl-idle-item">{item?.label ?? `${role.name} could not start.`}</p>
        {error && <p className="rl-err">{error}</p>}
        {wake}
      </div>
    );
  }
  return (
    <div className="rl-idle" data-layout={layout} role="status">
      <b>{Number.isFinite(wokeAt) ? `Asleep, woke ${shortTime(wokeAt, now)}` : 'Asleep, never woken'}</b>
      <p>Messages to {role.id} wake it after its batch window; Wake starts it now.</p>
      {error && <p className="rl-err">{error}</p>}
      {wake}
    </div>
  );
}

/* ------------------------------------------------------------------ */
/* Details drawer                                                      */
/* ------------------------------------------------------------------ */

function RoleDrawer({ id, role, refs, tab, onTab, onClose, waits }: {
  id: string; role: Role; refs: RoleRef; tab: DrawerTab; onTab: (tab: DrawerTab) => void; onClose: () => void; waits: ReturnType<typeof useRoleWaits>;
}) {
  const coordinator = role.id === COORDINATOR;
  const [composing, setComposing] = useState(false);
  const tabs: { id: DrawerTab; label: string; count?: number }[] = [
    { id: 'charter', label: 'Charter' },
    { id: 'state', label: 'State file' },
    { id: 'subs', label: 'Subscriptions', count: role.subscriptions?.length ?? 0 },
    { id: 'perms', label: 'Permissions' },
    { id: 'log', label: 'Log', count: waits.briefs.length },
    ...(coordinator ? [{ id: 'release' as const, label: 'Release train' }, { id: 'prod' as const, label: 'Production' }] : []),
  ];
  const tabsId = useId();
  return (
    <aside className="rl-drawer" id={id} aria-label={`${role.name}: details`}>
      <div className="rl-drawer-h">
        <b className="rl-drawer-t">Details</b>
        <span className="rl-grow" />
        <button type="button" className="btn sm rl-msg" aria-expanded={composing} onClick={() => setComposing(!composing)}>Message</button>
        <button type="button" className="btn ghost sm icon-only rl-drawer-x" aria-label="Close details" title="Close details" onClick={onClose}><Icon name="close" /></button>
      </div>
      <div className="rl-tabs" role="tablist" aria-label={`${role.name} details`}>
        {tabs.map((item) => (
          <button key={item.id} type="button" role="tab" id={`${tabsId}-${item.id}`} aria-selected={tab === item.id} className={tab === item.id ? 'on' : undefined}
            data-tab={item.id} onClick={() => onTab(item.id)}>
            {item.label}{item.count ? <span className="c">{item.count}</span> : null}
          </button>
        ))}
      </div>
      {composing && <MessageComposer role={role} errorKey={roleKey(refs)} onSent={() => setComposing(false)} />}
      <div className="rl-scroll" role="tabpanel" aria-labelledby={`${tabsId}-${tab}`}>
        {tab === 'charter' && <CharterTab role={role} refs={refs} />}
        {tab === 'state' && <StateTab role={role} refs={refs} />}
        {tab === 'subs' && <SubscriptionsTab role={role} />}
        {tab === 'perms' && <PermissionsTab />}
        {tab === 'log' && <RoleLog role={role} list={waits.list} briefs={waits.briefs} />}
        {tab === 'release' && <ReleaseTrain workspaceId={role.workspace_id} />}
        {tab === 'prod' && <Production workspaceId={role.workspace_id} />}
      </div>
    </aside>
  );
}

function CharterTab({ role, refs }: { role: Role; refs: RoleRef }) {
  const [editing, setEditing] = useState(false);
  return (
    <div className="rl-charter-tab">
      <p className="rl-ident">
        <code className="rl-addr" title="Its address: sambl message send --to …">{role.id}</code>
        {role.builtin && <span className="chip rl-default" title="Every workspace has one; it cannot be removed">default</span>}
      </p>
      {editing
        ? <CharterEditor role={role} refs={refs} onClose={() => setEditing(false)} />
        : (
          <div className="rl-charter">
            <Markdown text={role.charter} className="rl-charter-md" />
            <button type="button" className="btn ghost sm rl-charter-edit" onClick={() => setEditing(true)}><Icon name="pencil" />Edit charter</button>
          </div>
        )}
      <KeepAwakeToggle role={role} refs={refs} />
      <MemoryDirSetting role={role} refs={refs} />
      <p className="rl-limits">
        <span title="Wakes a day before further wakes wait for you">Wakes ≤ <b>{role.budget_wakes}</b>/day</span>
        <span title="Tokens a day before further wakes wait for you">Tokens ≤ <b>{tokens(role.budget_tokens)}</b>/day</span>
        <span>Model <b>{role.model ?? 'default'}</b></span>
      </p>
    </div>
  );
}

/** The role's Keep awake setting (`role-edit --keep-awake`): one live pane, or sleeping between wakes. */
function KeepAwakeToggle({ role, refs }: { role: Role; refs: RoleRef }) {
  const key = `${roleKey(refs)}|keep-awake`;
  const on = keepsAwake(role);
  const pending = usePool((s) => !!s.rolePending[key]);
  const error = usePool((s) => s.roleErrors[key]);
  const set = (next: boolean) => {
    void usePool.getState().roleCommand(key, { kind: 'role-edit', workspace_id: refs.workspaceId, role_id: refs.roleId, keep_awake: next });
  };
  return (
    <section className="rl-keep" aria-label="Keep awake">
      <label className="rl-keep-row">
        <input type="checkbox" role="switch" checked={on} disabled={pending} aria-checked={on} onChange={(event) => set(event.target.checked)} />
        <span><b>Keep awake</b> {on ? 'on' : 'off'}</span>
      </label>
      <p className="rl-hint">{on
        ? `One live pane: restarted when its agent exits, refreshed daily at ${role.refresh_at ?? '04:00'} and once its conversation reaches ${Math.round((role.refresh_tokens ?? 100_000) / 1000)}k tokens (after ${role.refresh_turns ?? 40} turns when its agent reports no size); messages are typed in at once.`
        : `Sleeps between wakes: messages wake it after its ${plural(role.batch_minutes ?? 5, 'minute')} batch window, and it sleeps again after ${plural(role.idle_minutes ?? 2, 'idle minute')}.`}</p>
      {error && <p className="rl-err" role="alert">{error}</p>}
    </section>
  );
}

/** The role's shared memory folder (`role-edit --memory-dir`): Claude Code's folder for the workspace, none, or a folder of the user's. */
function MemoryDirSetting({ role, refs }: { role: Role; refs: RoleRef }) {
  const key = `${roleKey(refs)}|memory-dir`;
  const setting = memoryDirOf(role);
  const mode = setting === 'auto' || setting === 'off' ? setting : 'path';
  const [path, setPath] = useState(mode === 'path' ? setting : '');
  const [choosing, setChoosing] = useState(false);
  const pending = usePool((s) => !!s.rolePending[key]);
  const error = usePool((s) => s.roleErrors[key]);
  const set = (memory_dir: string) => usePool.getState().roleCommand(key, { kind: 'role-edit', workspace_id: refs.workspaceId, role_id: refs.roleId, memory_dir });
  const pick = (next: string) => {
    if (next === 'path') { setChoosing(true); return; }
    setChoosing(false);
    void set(next);
  };
  const shown = choosing ? 'path' : mode;
  return (
    <section className="rl-keep rl-memory" aria-label="Shared memory">
      <label className="rl-keep-row">
        <b>Shared memory</b>
        <select value={shown} disabled={pending} onChange={(event) => pick(event.target.value)}>
          <option value="auto">Workspace (auto)</option>
          <option value="off">Off</option>
          <option value="path">Folder…</option>
        </select>
      </label>
      {shown === 'path' && (
        <form className="rl-edit" onSubmit={(event) => { event.preventDefault(); void set(path.trim()).then((refused) => { if (!refused) setChoosing(false); }); }}>
          <input type="text" aria-label="Memory folder (absolute path)" placeholder="C:\Users\you\.claude\projects\…\memory" value={path} onChange={(event) => setPath(event.target.value)} />
          <div className="rl-edit-acts">
            <button type="submit" className="btn p sm" disabled={pending || !path.trim() || path.trim() === setting}>Use folder</button>
          </div>
        </form>
      )}
      <p className="rl-hint">{shown === 'auto'
        ? 'Claude Code\'s memory folder for this workspace (MEMORY.md and one file per fact), shared with its Claude Code orchestrators. Its state file still wins for rules, promises and decisions.'
        : shown === 'off'
          ? 'No shared memory: its state file only.'
          : 'This folder as its Claude Code memory (an omp pane\'s brief names it and its index).'}</p>
      {error && <p className="rl-err" role="alert">{error}</p>}
    </section>
  );
}

function CharterEditor({ role, refs, onClose }: { role: Role; refs: RoleRef; onClose: () => void }) {
  const key = roleKey(refs);
  const [text, setText] = useState(role.charter);
  const pending = usePool((s) => !!s.rolePending[key]);
  const error = usePool((s) => s.roleErrors[key]);
  const save = () => {
    void usePool.getState().roleCommand(key, { kind: 'role-edit', workspace_id: refs.workspaceId, role_id: refs.roleId, charter: text.trim() })
      .then((refused) => { if (!refused) onClose(); });
  };
  return (
    <div className="rl-edit rl-charter-editor">
      <label className="sr-only" htmlFor={`${key}-charter`}>Charter</label>
      <textarea id={`${key}-charter`} value={text} rows={4} onChange={(event) => setText(event.target.value)} />
      {error && <p className="rl-err" role="alert">{error}</p>}
      <div className="rl-edit-acts">
        <button type="button" className="btn ghost sm" onClick={onClose}>Cancel</button>
        <button type="button" className="btn p sm" disabled={pending || !text.trim() || text.trim() === role.charter} onClick={save}>Save charter</button>
      </div>
    </div>
  );
}

function MessageComposer({ role, errorKey, onSent }: { role: Role; errorKey: string; onSent: () => void }) {
  const key = `${errorKey}|message`;
  const [subject, setSubject] = useState('');
  const [body, setBody] = useState('');
  const [urgent, setUrgent] = useState(false);
  const pending = usePool((s) => !!s.rolePending[key]);
  const error = usePool((s) => s.roleErrors[key]);
  const send = () => {
    if (!role.run_id || !body.trim()) return;
    void usePool.getState().roleCommand(key, {
      kind: 'message-send', run_id: role.run_id, from: 'user', to: role.id, message_type: 'message',
      subject: subject.trim() || messageLine({ subject: '', body }), body: body.trim(), ...(urgent ? { urgent: true } : {}),
    }).then((refused) => { if (!refused) onSent(); });
  };
  return (
    <form className="rl-edit rl-compose" aria-label={`Message ${role.name}`} onSubmit={(event) => { event.preventDefault(); send(); }}>
      <input type="text" placeholder="Subject" aria-label="Subject" value={subject} onChange={(event) => setSubject(event.target.value)} />
      <textarea placeholder={`What ${role.name} should handle`} aria-label="Message" rows={3} value={body} onChange={(event) => setBody(event.target.value)} />
      {error && <p className="rl-err" role="alert">{error}</p>}
      <div className="rl-edit-acts">
        <label className="rl-urgent"><input type="checkbox" checked={urgent} onChange={(event) => setUrgent(event.target.checked)} />Wake it now</label>
        <span className="rl-grow" />
        <button type="submit" className="btn p sm" disabled={pending || !body.trim() || !role.run_id} title={role.run_id ? undefined : 'This daemon does not name the role\'s run'}>Send</button>
      </div>
    </form>
  );
}

/* ------------------------------------------------------------------ */
/* State file                                                          */
/* ------------------------------------------------------------------ */

const TEMPLATE = (name: string) => `# ${name}: state\n\n## Rules and promises\n\n## Facts\n\n## Decisions\n\n## Open items\n`;

function StateTab({ role, refs }: { role: Role; refs: RoleRef }) {
  const [mode, setMode] = useState<'read' | 'edit' | 'history'>('read');
  const body = role.state?.body ?? TEMPLATE(role.name);
  return (
    <div className="rl-state-file">
      <div className="rl-sf-head">
        <span className="rl-sf-meta">state.md · {role.state ? `v${role.state.version}` : 'not saved yet'} · <span title="Facts and Open items count toward the cap; Rules and promises and Decisions do not">{stateSizeLabel(body)}</span></span>
        <span className="rl-grow" />
        <button type="button" className={'btn ghost sm' + (mode === 'history' ? ' on' : '')} aria-pressed={mode === 'history'} disabled={!role.state}
          onClick={() => setMode(mode === 'history' ? 'read' : 'history')}>History</button>
        <button type="button" className={'btn ghost sm' + (mode === 'edit' ? ' on' : '')} aria-pressed={mode === 'edit'} onClick={() => setMode(mode === 'edit' ? 'read' : 'edit')}>
          <Icon name="pencil" />Edit
        </button>
      </div>
      {mode === 'edit' && <StateEditor role={role} refs={refs} body={body} onClose={() => setMode('read')} />}
      {mode === 'history' && <StateHistory role={role} refs={refs} onClose={() => setMode('read')} />}
      {mode === 'read' && (role.state ? <StateRead role={role} body={body} /> : (
        <div className="rl-empty">
          <p>No state saved yet: {role.name} writes it on its first wake. This is where it starts:</p>
          <pre>{body}</pre>
        </div>
      ))}
    </div>
  );
}

function StateRead({ role, body }: { role: Role; body: string }) {
  const now = useNow(60_000);
  const parsed = useMemo(() => parseRoleState(body, now, role.stale_after_days ?? 7), [body, now, role.stale_after_days]);
  const stale = parsed.facts.filter((fact) => fact.stale).length;
  const overdue = parsed.rules.filter((rule) => (rule.dueInDays ?? 0) < 0).length;
  const rulesSize = rulesBytes(body);
  return (
    <>
      <section className="rl-sec" aria-label="Rules and promises">
        <h3>Rules and promises <span className="n">{parsed.rules.length}</span>{overdue > 0 ? <span className="rl-stale-n">{overdue} overdue</span>
          : <span className="rl-sec-note" title="Standing rules, priorities and promises: never stale; a change needs a Decision">never stale</span>}</h3>
        {rulesSize > ROLE_RULES_HINT && (
          <p className="rl-hint" role="note">Large ({(rulesSize / 1024).toFixed(1)} KB): every fresh conversation of {role.name} carries it.</p>
        )}
        {!parsed.rules.length && <p className="rl-none">None yet.</p>}
        <ul className="rl-list">
          {parsed.rules.map((rule, index) => {
            const due = dueLabel(rule);
            const late = (rule.dueInDays ?? 0) < 0;
            return (
              <li key={index} className="rl-rule" data-kind={rule.kind}>
                <span className="rl-vchip">{rule.kind}</span>
                <span className="rl-ft">{rule.text}</span>
                {due && <span className={'rl-vchip' + (late ? ' stale' : '')} data-overdue={late || undefined} title={`Due ${rule.due}`}>{late ? '⚠ ' : ''}{due}</span>}
                {rule.since && <span className="rl-dt" title={rule.source ? `Since ${rule.since}, from ${rule.source}` : `Since ${rule.since}`}>since {rule.since}</span>}
              </li>
            );
          })}
        </ul>
      </section>
      <section className="rl-sec" aria-label="Facts">
        <h3>Facts <span className="n">{parsed.facts.length}</span>{stale > 0 && <span className="rl-stale-n">{stale} stale</span>}</h3>
        {!parsed.facts.length && <p className="rl-none">None yet.</p>}
        <ul className="rl-list">
          {parsed.facts.map((fact, index) => (
            <li key={index} className={'rl-fact' + (fact.stale ? ' stale' : '')} data-stale={fact.stale || undefined}>
              <span className={'rl-vchip' + (fact.stale ? ' stale' : '')}
                title={fact.verified ? `Verified ${fact.verified}${fact.stale ? `: older than ${fact.staleAfter} days, stale` : ''}` : 'Never verified: stale'}>
                {fact.stale ? '⚠ ' : '✓ '}{factAgeLabel(fact)}
              </span>
              <span className="rl-ft">{fact.text}</span>
              {fact.verify && <code className="rl-verify" title="Re-verifies it">{fact.verify}</code>}
            </li>
          ))}
        </ul>
      </section>
      <section className="rl-sec" aria-label="Decisions">
        <h3>Decisions <span className="n">{parsed.decisions.length}</span><span className="rl-sec-note" title="A save may only add decisions; revert a whole version to drop one">append only</span></h3>
        {parsed.archivedDecisions > 0 && <p className="rl-hint">{parsed.archivedDecisions} earlier decision{parsed.archivedDecisions === 1 ? '' : 's'} archived: History shows them.</p>}
        {!parsed.decisions.length && <p className="rl-none">None yet.</p>}
        <ul className="rl-list">
          {[...parsed.decisions].reverse().map((decision, index) => (
            <li key={index} className="rl-dec">
              <span className="rl-dt">{decision.date}{decision.time ? ` ${decision.time}` : ''}</span>
              <span className="rl-tx">{decision.text}</span>
            </li>
          ))}
        </ul>
      </section>
      <section className="rl-sec" aria-label="Open items">
        <h3>Open items <span className="n">{parsed.openItems.length}</span></h3>
        {!parsed.openItems.length && <p className="rl-none">Nothing open.</p>}
        <ul className="rl-list">
          {parsed.openItems.map((item, index) => <li key={index} className="rl-oi"><span className="rl-ob" aria-hidden="true" /><span className="rl-tx">{item}</span></li>)}
        </ul>
      </section>
    </>
  );
}

function StateEditor({ role, refs, body, onClose }: { role: Role; refs: RoleRef; body: string; onClose: () => void }) {
  const key = roleKey(refs);
  const [text, setText] = useState(body);
  const pending = usePool((s) => !!s.rolePending[key]);
  const error = usePool((s) => s.roleErrors[key]);
  const save = () => {
    void usePool.getState().roleCommand(key, { kind: 'role-save', workspace_id: refs.workspaceId, role_id: refs.roleId, body: text })
      .then((refused) => { if (!refused) onClose(); });
  };
  return (
    <div className="rl-edit rl-state-editor">
      <p className="rl-hint">Change Facts and Open items; a changed or removed rule or promise needs a new Decision; Decisions only grow (revert a version to drop one). Your edit does not wake {role.name}: its next wake shows the diff.</p>
      <label className="sr-only" htmlFor={`${key}-state`}>State file</label>
      <textarea id={`${key}-state`} className="rl-mono" value={text} rows={18} spellCheck={false} onChange={(event) => setText(event.target.value)} />
      {error && <p className="rl-err" role="alert">{error}</p>}
      <div className="rl-edit-acts">
        <span className="rl-sf-meta">{stateSizeLabel(text)}</span>
        <span className="rl-grow" />
        <button type="button" className="btn ghost sm" onClick={onClose}>Cancel</button>
        <button type="button" className="btn p sm" disabled={pending || text === body} onClick={save}>Save</button>
      </div>
    </div>
  );
}

function StateHistory({ role, refs, onClose }: { role: Role; refs: RoleRef; onClose: () => void }) {
  const key = roleKey(refs);
  const [history, setHistory] = useState<RoleStateHistory | null | undefined>(undefined);
  const [picked, setPicked] = useState<number | null>(null);
  const pending = usePool((s) => !!s.rolePending[key]);
  const error = usePool((s) => s.roleErrors[key]);
  const now = useNow(60_000);
  const version = role.state?.version;
  useEffect(() => {
    let live = true;
    void usePool.getState().fetchRoleHistory(refs.workspaceId, refs.roleId).then((result) => { if (live) setHistory(result); });
    return () => { live = false; };
  }, [refs.workspaceId, refs.roleId, version]);
  if (history === undefined) return <p className="rl-none" role="status">Loading the history…</p>;
  if (!history?.versions.length) return <p className="rl-none">No history to show.</p>;
  const newest = history.versions[0].version;
  const shown = history.versions.find((entry) => entry.version === (picked ?? newest)) ?? history.versions[0];
  const revert = () => {
    void usePool.getState().roleCommand(key, { kind: 'role-revert', workspace_id: refs.workspaceId, role_id: refs.roleId, version: shown.version })
      .then((refused) => { if (!refused) onClose(); });
  };
  return (
    <div className="rl-hist">
      <ol className="rl-hv-list" aria-label="Versions">
        {history.versions.map((entry) => (
          <li key={entry.version}>
            <button type="button" className={'rl-hv' + (entry.version === shown.version ? ' on' : '')} aria-pressed={entry.version === shown.version} onClick={() => setPicked(entry.version)}>
              <span className="rl-vn">v{entry.version}</span>
              <span className="rl-who">{whoLabel(entry.by)}</span>
              <span className="rl-at">{shortTime(toMs(entry.at), now)}</span>
              <span className="rl-sum">{entry.reverted_from ? `reverted to v${entry.reverted_from}` : diffSummary(entry.diff)}</span>
            </button>
          </li>
        ))}
      </ol>
      <div className="rl-diff-box">
        {!!history.archived?.length && (
          <details className="rl-archive">
            <summary>Archived decisions ({history.archived.reduce((sum, batch) => sum + batch.lines.length, 0)})</summary>
            <ul className="rl-list" aria-label="Archived decisions">
              {history.archived.flatMap((batch) => batch.lines).map((line, index) => <li key={index} className="rl-dec"><span className="rl-tx">{line}</span></li>)}
            </ul>
          </details>
        )}
        <div className="rl-diff-h">state.md · v{shown.version} · {whoLabel(shown.by)}</div>
        <pre className="rl-diff" aria-label={`Changes in version ${shown.version}`}>
          {shown.diff.length ? shown.diff.map((line, index) => <span key={index} className={`rl-dl ${line.kind}`} data-kind={line.kind}>{diffText(line)}{'\n'}</span>) : 'No change.'}
        </pre>
        {error && <p className="rl-err" role="alert">{error}</p>}
        <div className="rl-edit-acts">
          <span className="rl-grow" />
          <button type="button" className="btn ghost sm" onClick={onClose}>Close</button>
          {shown.version !== newest && (
            <button type="button" className="btn sm" disabled={pending} onClick={revert} title="Saves this version again as the newest; the role sees it on its next wake">Revert to v{shown.version}</button>
          )}
        </div>
      </div>
    </div>
  );
}

/* ------------------------------------------------------------------ */
/* Subscriptions, permissions, pane                                    */
/* ------------------------------------------------------------------ */

function SubscriptionsTab({ role }: { role: Role }) {
  const subs = role.subscriptions ?? [];
  return (
    <div className="rl-subs">
      <section className="rl-sec" aria-label="Wakes for">
        <h3>Wakes for <span className="n">{subs.length}</span></h3>
        <p className="rl-hint">Messages to {role.id} always wake it. Besides those:</p>
        {!subs.length && <p className="rl-none">No events: messages only.</p>}
        <ul className="rl-list">
          {subs.map((sub) => (
            <li key={sub} className="rl-sub" data-sub={sub}>
              <span className="rl-tx">{subscriptionLabel(sub)}</span>
              <code className="rl-verify">{sub}</code>
              {NOT_EMITTED.has(subscriptionEvent(sub)) && <span className="rl-sec-note">nothing emits this yet</span>}
            </li>
          ))}
        </ul>
      </section>
      <section className="rl-sec" aria-label="Pace">
        <h3>Pace</h3>
        <dl className="rl-dl-grid">
          <dt>Batch window</dt><dd>{plural(role.batch_minutes ?? 5, 'minute')}: what arrives waits that long, unless urgent</dd>
          <dt>Sleeps after</dt><dd>{plural(role.idle_minutes ?? 2, 'idle minute')}</dd>
          <dt>Facts stale after</dt><dd>{plural(role.stale_after_days ?? 7, 'day')}</dd>
          <dt>Model</dt><dd>{role.model ?? (role.id === COORDINATOR ? 'the workspace’s agent and model' : 'default (Sonnet on Claude Code)')}</dd>
        </dl>
      </section>
    </div>
  );
}

function PermissionsTab() {
  return (
    <div className="rl-perms">
      <p className="rl-never"><b>Never:</b> a writable checkout, commits or pushes. A role runs every Sambl command, attributed to it; code changes go through plans. The daemon refuses its pushes: only your Push answer to a release brief pushes.</p>
      <section className="rl-sec" aria-label="Allowed">
        <h3>Allowed</h3>
        <ul className="rl-list">{ROLE_PERMISSIONS.allowed.map((item) => <li key={item} className="rl-perm ok"><span aria-hidden="true">✓</span><span className="rl-tx">{item}</span></li>)}</ul>
      </section>
      <section className="rl-sec" aria-label="Refused">
        <h3>Refused</h3>
        <ul className="rl-list">{ROLE_PERMISSIONS.refused.map((item) => <li key={item} className="rl-perm no"><span aria-hidden="true">✕</span><span className="rl-tx">{item}</span></li>)}</ul>
      </section>
    </div>
  );
}

/* ------------------------------------------------------------------ */
/* Log                                                                 */
/* ------------------------------------------------------------------ */

function RoleLog({ role, list, briefs }: { role: Role; list: RoleMessage[]; briefs: Brief[] }) {
  const [filter, setFilter] = useState<LogFilter>('all');
  const [log, setLog] = useState<RoleLogEntry[]>([]);
  const now = useNow(30_000);
  const version = role.state?.version ?? 0;
  useEffect(() => {
    let live = true;
    void usePool.getState().fetchRoleLog(role.workspace_id, role.id).then((entries) => { if (live && entries) setLog(entries); });
    return () => { live = false; };
  }, [role.workspace_id, role.id, version, list.length, role.updated_at]);
  const rows = roleLogRows(list, log, filter);
  const waiting = waitingCount(list);
  return (
    <div className="rl-log" aria-label={`${role.name}: log`}>
      <div className="rl-log-h">
        <b>Log</b>
        {waiting > 0 && <span className="rl-new" title="Messages waiting to reach it">{waiting} waiting</span>}
        <span className="rl-grow" />
        <span className="rl-seg" role="group" aria-label="Show">
          {(['all', 'in', 'out'] as const).map((id) => (
            <button key={id} type="button" aria-pressed={filter === id} className={filter === id ? 'on' : undefined} onClick={() => setFilter(id)}>{id === 'all' ? 'All' : id === 'in' ? 'In' : 'Out'}</button>
          ))}
        </span>
      </div>
      {briefs.length > 0 && (
        <div className="rl-briefs" aria-label="Open briefs">
          {briefs.map((brief) => <BriefCard key={brief.id} brief={brief} variant="strip" headingLevel={3} />)}
        </div>
      )}
      <ol className="rl-log-list">
        {!rows.length && <li className="rl-none">Nothing yet.</li>}
        {rows.map((row) => <LogItem key={row.key} row={row} now={now} roleName={role.name} />)}
      </ol>
    </div>
  );
}

function LogItem({ row, now, roleName }: { row: LogRow; now: number; roleName: string }) {
  const time = <time className="rl-lt" dateTime={Number.isFinite(row.at) ? new Date(row.at).toISOString() : undefined}>{shortTime(row.at, now)}</time>;
  if (row.kind === 'log') {
    const push = row.entry.what === 'release-pushed';
    return (
      <li className={'rl-li log' + (push ? ' push' : '')} data-what={row.entry.what}>
        {time}<span className="rl-ld" aria-hidden="true">{push ? '↑' : '•'}</span><span className="rl-lx">{logLine(row.entry)}</span>
      </li>
    );
  }
  const { message, dir, routedFrom, waiting } = row.entry;
  const urgent = !!message.route?.urgent;
  return (
    <li className={'rl-li msg ' + dir + (routedFrom ? ' routed' : '')} data-message={message.id} data-dir={dir}>
      {time}
      <span className="rl-ld" aria-label={dir === 'in' ? 'In' : 'Out'}>{dir === 'in' ? '↘' : '↗'}</span>
      <span className="rl-lx">
        {routedFrom
          ? <>From <b>{message.from}</b> for <b>{routedFrom}</b> · <span className="rl-routed">routed to {roleName}</span></>
          : dir === 'in' ? <>From <b>{message.from}</b></> : <>To <b>{message.to}</b></>}
        {urgent && <span className="rl-tag urgent">urgent</span>}
        {isUserDecision(message) && <span className="rl-tag decision">user decision</span>}
        {waiting && <span className="rl-tag">waits for the next wake</span>}
        <span className="rl-ls">{messageLine(message)}</span>
        {routedFrom && message.route?.reason && <span className="rl-lr">{message.route.reason}</span>}
      </span>
    </li>
  );
}
