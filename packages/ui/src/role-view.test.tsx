// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { RoleView } from './RoleView';
import { usePool, type PoolState } from './store';
import { PanePoolCore } from './pool-core';
import { postCmd } from './daemon';
import { DEFAULT_PLAN_SETTINGS } from './runs-model';
import { COORDINATOR } from './roles-model';
import { ROLE_DRAWER_KEY } from './role-view-model';
import { DEMO_CHECK_HOST_RUN, DEMO_COORDINATOR_RUN, DEMO_ROLE_WORKSPACE, demoProduction, demoReleases, demoRoleBriefs, demoRoleLog, demoRoleMessages, demoRoles } from './demo-roles';
import type { RoleStateHistory } from './wire/role_state_history';
import type { Brief, Role } from './wire/snapshot';
import type { AttentionItem } from './attention-model';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(async () => { throw new Error('offline'); }),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: () => () => {},
}));
vi.mock('./terminals-lazy', () => ({ LazyPaneView: ({ id }: { id: string }) => <div className="term" data-test-pane={id} /> }));

const ago = (seconds: number) => String(Date.now() - seconds * 1000);
const COORD_PANE = `pane-${DEMO_COORDINATOR_RUN}`;
const HOST_PANE = `pane-${DEMO_CHECK_HOST_RUN}`;
const history: RoleStateHistory = {
  workspace_id: DEMO_ROLE_WORKSPACE, role_id: COORDINATOR,
  versions: [
    { version: 23, at: ago(60), by: 'agent-1', body: 'x', diff: [{ kind: 'heading', text: '## Decisions' }, { kind: 'added', text: '- 2026-11-05 · New call' }] },
    { version: 22, at: ago(3600), by: 'user', body: 'y', diff: [{ kind: 'heading', text: '## Facts' }, { kind: 'removed', text: '- About 22 GB RAM free' }, { kind: 'added', text: '- About 14 GB RAM free' }] },
  ],
};
const releaseBrief: Brief = {
  id: 'brief-release-1', run_id: DEMO_COORDINATOR_RUN, from: 'daemon', to: 'user', source: 'journal', status: 'open', urgency: 'soon', kind: 'release',
  answer_spec: 'action', created_at: ago(60), updated_at: ago(60), title: 'Release the repo: push main 2d9d6a5..9a0298a',
  blocks: [{ type: 'markdown', text: '2 landed plans, 4 commits.' }],
  actions: [
    { id: 'push', label: 'Push main', command: { kind: 'release-push', workspace_id: DEMO_ROLE_WORKSPACE, repo: '', base_branch: 'main', from: '2d9d6a5', to: '9a0298a' } },
    { id: 'not-yet', label: 'Not yet' },
  ],
};

let host: HTMLDivElement;
let root: Root;
const post = vi.mocked(postCmd);

interface Seed {
  roleId?: string;
  /** Role panes whose lifecycle is live. */
  live?: string[];
  /** Pane meta besides the live ones. */
  meta?: PoolState['paneMeta'];
  attention?: AttentionItem[];
  briefs?: Brief[];
  role?: (role: Role) => Role;
}

function seed({ roleId = COORDINATOR, live = [], meta = {}, attention = [], briefs = demoRoleBriefs(ago), role = (r) => r }: Seed = {}) {
  const core = new PanePoolCore();
  core.register(COORD_PANE, DEMO_COORDINATOR_RUN, 'Coordinator');
  core.register(HOST_PANE, DEMO_CHECK_HOST_RUN, 'Check host');
  usePool.setState({
    core, conn: 'live', view: 'role', roles: demoRoles(ago).map(role), releases: demoReleases(ago), messages: demoRoleMessages(ago), briefs,
    runs: ['run-213', 'run-214', 'run-215'].map((id) => ({ id, title: id, root: 'C:\\demo\\repo-a', attention: 0, artifacts: 0, settings: { ...DEFAULT_PLAN_SETTINGS } })),
    sessions: [], agents: [], attention,
    paneMeta: { ...meta, ...Object.fromEntries(live.map((id) => [id, { kind: 'agent' as const, lifecycle: 'live' as const }])) },
    panePending: {}, paneSleepErrors: {},
    roleShown: { workspaceId: DEMO_ROLE_WORKSPACE, roleId }, roleErrors: {}, rolePending: {},
    briefPending: {}, briefErrors: {}, briefDesk: {}, briefOutcome: {},
  });
}

function render() {
  act(() => { root.render(<RoleView />); });
}
async function flush() {
  await act(async () => { await Promise.resolve(); await Promise.resolve(); });
}
function button(label: string | RegExp, scope: ParentNode = host) {
  const found = [...scope.querySelectorAll('button')].find((item) => (typeof label === 'string' ? item.textContent?.trim() === label : label.test(item.textContent ?? '')));
  if (!found) throw new Error(`Missing ${label} button`);
  return found as HTMLButtonElement;
}
function type(input: HTMLTextAreaElement, value: string) {
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set?.call(input, value);
  act(() => { input.dispatchEvent(new Event('input', { bubbles: true })); });
}
const drawer = () => host.querySelector('.rl-drawer');
const tabs = () => [...host.querySelectorAll('.rl-drawer [role="tab"]')].map((tab) => tab.textContent?.replace(/\d+$/, '').trim());
const stateOf = () => host.querySelector('.rl-head .rl-state')?.getAttribute('data-state');
/** Open the drawer (Details) on `tab`. */
function details(tab?: string | RegExp) {
  if (!drawer()) act(() => button('Details').click());
  if (tab) act(() => button(tab, drawer()!).click());
}

beforeEach(() => {
  localStorage.clear();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  post.mockReset();
  post.mockImplementation(async (_base, params) => {
    const kind = (params as { kind: string }).kind;
    if (kind === 'role-state-history') return { result: history };
    if (kind === 'workspace-prod-show') return { result: demoProduction(DEMO_ROLE_WORKSPACE).show };
    if (kind === 'prod-log') return { result: demoProduction(DEMO_ROLE_WORKSPACE).log };
    if (kind === 'role-show') return { result: { role: {}, state_body: '', state_file: '', log: demoRoleLog(COORDINATOR, ago) } };
    return {};
  });
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('the role page layout', () => {
  it('fills the main area with the live terminal under one header row, the drawer closed', () => {
    seed({ live: [COORD_PANE] });
    render();
    const page = host.querySelector('.rl-page')!;
    expect(page.getAttribute('data-layout')).toBe('live');
    expect(host.querySelector(`.rl-stage .rl-term [data-test-pane="${COORD_PANE}"]`)).not.toBeNull();
    expect(host.querySelector('.rl-head h1')?.textContent).toBe('Coordinator');
    expect(stateOf()).toBe('live');
    expect(host.querySelector('.rl-head .rl-state')?.textContent).toContain('Awake');
    // What it waits on: its open brief and the queued message from run-214.
    expect(host.querySelector('.rl-waits')?.textContent).toBe('1 open brief · 1 queued message');
    expect(drawer()).toBeNull();
    expect(page.hasAttribute('data-drawer')).toBe(false);
    expect(button('Details').getAttribute('aria-expanded')).toBe('false');
    // The details are not on the page until the drawer opens.
    expect(host.querySelector('.rl-fact')).toBeNull();
    expect(host.querySelector('[role="tab"]')).toBeNull();
  });

  it('shows Starting for a keep-awake role whose pane is not live yet, then its terminal', () => {
    seed({ role: (role) => (role.last_wake ? { ...role, last_wake: { ...role.last_wake, reason: 'restarted-after-exit' } } : role) });
    render();
    expect(stateOf()).toBe('starting');
    expect(host.querySelector('.rl-idle[data-layout="starting"]')?.textContent).toContain('Starting the Coordinator…');
    expect(host.querySelector('[data-test-pane]')).toBeNull();
    act(() => usePool.setState({ paneMeta: { [COORD_PANE]: { kind: 'agent', lifecycle: 'live' } } }));
    expect(stateOf()).toBe('live');
    expect(host.querySelector(`[data-test-pane="${COORD_PANE}"]`)).not.toBeNull();
  });

  it('shows Refreshing while a keep-awake role starts a fresh conversation', () => {
    seed({
      meta: { [COORD_PANE]: { kind: 'agent', lifecycle: 'sleeping', sleep: { reason: 'idle', at: ago(1), screen: '' } } },
      role: (role) => (role.last_wake ? { ...role, last_wake: { ...role.last_wake, reason: 'turn-refresh' } } : role),
    });
    render();
    expect(stateOf()).toBe('refreshing');
    expect(host.querySelector('.rl-idle[data-layout="refreshing"]')?.textContent).toContain('Refreshing the Coordinator…');
  });

  it('shows a sleeping role asleep with when it woke and a Wake that sends the pane wake', async () => {
    seed({ roleId: 'role:check-host', meta: { [HOST_PANE]: { kind: 'agent', lifecycle: 'sleeping', sleep: { reason: 'idle', at: ago(60), screen: '' } } } });
    render();
    expect(stateOf()).toBe('asleep');
    expect(host.querySelector('.rl-idle[data-layout="asleep"] b')?.textContent).toMatch(/^Asleep, woke \d\d:\d\d$/);
    await act(async () => { button('Wake').click(); });
    expect(post).toHaveBeenCalledWith('http://daemon.test', { kind: 'pane-wake', pane_id: HOST_PANE, fresh: false });
  });

  it('keeps a keep-awake role the user put to sleep asleep, and one of an archived workspace', () => {
    seed({ meta: { [COORD_PANE]: { kind: 'agent', lifecycle: 'sleeping', sleep: { reason: 'requested', at: ago(60), screen: '' } } } });
    render();
    expect(stateOf()).toBe('asleep');
    act(() => usePool.setState({ paneMeta: {}, runs: usePool.getState().runs.map((run) => ({ ...run, archived: true })) }));
    expect(stateOf()).toBe('asleep');
  });

  it('shows a failed wake with its item and Wake', async () => {
    const label = 'Coordinator could not start 3 times in a row: its agent exited. Sambl stopped restarting it until you wake it.';
    seed({ attention: [{ id: `role-wake-failed:${COORD_PANE}`, label, kind: 'role-wake-failed', paneId: COORD_PANE }] });
    render();
    expect(stateOf()).toBe('wake-failed');
    expect(host.querySelector('.rl-head .rl-state')?.textContent).toContain('Wake failed');
    expect(host.querySelector('.rl-idle[data-layout="wake-failed"]')?.textContent).toContain(label);
    await act(async () => { button('Wake').click(); });
    expect(post).toHaveBeenCalledWith('http://daemon.test', expect.objectContaining({ kind: 'pane-wake', pane_id: COORD_PANE }));
  });
});

describe('the details drawer', () => {
  it('opens on Details with the Coordinator tabs and is remembered per role', () => {
    seed({ live: [COORD_PANE] });
    render();
    details();
    expect(tabs()).toEqual(['Charter', 'State file', 'Subscriptions', 'Permissions', 'Log', 'Release train', 'Production']);
    expect(host.querySelector('.rl-page')?.getAttribute('data-drawer')).toBe('charter');
    // The terminal stays the main area beside it.
    expect(host.querySelector(`.rl-stage [data-test-pane="${COORD_PANE}"]`)).not.toBeNull();
    act(() => button(/^Subscriptions/, drawer()!).click());
    expect(JSON.parse(localStorage.getItem(ROLE_DRAWER_KEY)!)).toEqual({ [`${DEMO_ROLE_WORKSPACE}|${COORDINATOR}`]: 'subs' });
    // Another role starts closed; back on the Coordinator its drawer opens where it was.
    act(() => usePool.setState({ roleShown: { workspaceId: DEMO_ROLE_WORKSPACE, roleId: 'role:check-host' } }));
    expect(drawer()).toBeNull();
    act(() => usePool.setState({ roleShown: { workspaceId: DEMO_ROLE_WORKSPACE, roleId: COORDINATOR } }));
    expect(host.querySelector('.rl-drawer [role="tab"][aria-selected="true"]')?.getAttribute('data-tab')).toBe('subs');
    act(() => host.querySelector<HTMLButtonElement>('.rl-drawer-x[aria-label="Close details"]')!.click());
    expect(drawer()).toBeNull();
    expect(JSON.parse(localStorage.getItem(ROLE_DRAWER_KEY)!)).toEqual({});
  });

  it('has no Release train for other roles', () => {
    seed({ roleId: 'role:check-host' });
    render();
    details();
    expect(tabs()).toEqual(['Charter', 'State file', 'Subscriptions', 'Permissions', 'Log']);
  });

  it('shows the charter, the address, the limits and the Keep awake setting, which edits the role', async () => {
    seed({ live: [COORD_PANE] });
    render();
    details();
    expect(host.querySelector('.rl-addr')?.textContent).toBe(COORDINATOR);
    expect(host.querySelector('.rl-default')).not.toBeNull();
    expect(host.querySelector('.rl-charter-md')?.textContent).toMatch(/Owns what no plan owns/);
    const toggle = host.querySelector<HTMLInputElement>('.rl-keep input[role="switch"]')!;
    expect(toggle.checked).toBe(true);
    expect(host.querySelector('.rl-keep')?.textContent).toMatch(/Keep awake on.*refreshed daily at 04:00 and once its conversation reaches 100k tokens \(after 40 turns when its agent reports no size\)/);
    await act(async () => { toggle.click(); });
    expect(post).toHaveBeenCalledWith('http://daemon.test', { kind: 'role-edit', workspace_id: DEMO_ROLE_WORKSPACE, role_id: COORDINATOR, keep_awake: false });
  });

  it('shows the Shared memory setting, auto for the Coordinator, and edits it', async () => {
    seed();
    render();
    details();
    const select = host.querySelector<HTMLSelectElement>('.rl-memory select')!;
    expect(select.value).toBe('auto');
    expect(host.querySelector('.rl-memory')?.textContent).toMatch(/shared with its Claude Code orchestrators/);
    await act(async () => { select.value = 'off'; select.dispatchEvent(new Event('change', { bubbles: true })); });
    expect(post).toHaveBeenCalledWith('http://daemon.test', { kind: 'role-edit', workspace_id: DEMO_ROLE_WORKSPACE, role_id: COORDINATOR, memory_dir: 'off' });
    act(() => { select.value = 'path'; select.dispatchEvent(new Event('change', { bubbles: true })); });
    const input = host.querySelector<HTMLInputElement>('.rl-memory input[type="text"]')!;
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(input, 'D:\\memory');
    act(() => { input.dispatchEvent(new Event('input', { bubbles: true })); });
    await act(async () => { button('Use folder').click(); });
    expect(post).toHaveBeenCalledWith('http://daemon.test', { kind: 'role-edit', workspace_id: DEMO_ROLE_WORKSPACE, role_id: COORDINATOR, memory_dir: 'D:\\memory' });
  });

  it('edits the charter', async () => {
    seed();
    render();
    details();
    act(() => button('Edit charter').click());
    type(host.querySelector<HTMLTextAreaElement>('.rl-charter-editor textarea')!, 'Owns plan order.');
    await act(async () => { button('Save charter').click(); });
    expect(post).toHaveBeenCalledWith('http://daemon.test', expect.objectContaining({ kind: 'role-edit', role_id: COORDINATOR, charter: 'Owns plan order.' }));
  });

  it('shows the state file with age chips and a stale mark', async () => {
    seed();
    render();
    details('State file');
    await flush();
    expect(host.querySelector('.rl-sf-meta')?.textContent).toMatch(/^state\.md · v23 · \d\.\d \/ 32 KB$/);
    const facts = [...host.querySelectorAll('.rl-fact')];
    expect(facts).toHaveLength(4);
    expect(facts[0].querySelector('.rl-vchip')?.textContent).toMatch(/today/);
    expect(facts[3].getAttribute('data-stale')).toBe('true');
    expect(facts[3].querySelector('.rl-vchip')?.textContent).toMatch(/11d/);
    expect(host.querySelector('.rl-stale-n')?.textContent).toBe('1 stale');
    expect(host.querySelectorAll('.rl-dec')).toHaveLength(3);
    expect(host.querySelectorAll('.rl-oi')).toHaveLength(3);
  });

  it('shows Rules and promises first with due and overdue chips and no stale marks, and the archived count', async () => {
    const day = (offset: number) => {
      const date = new Date(Date.now() + offset * 86_400_000);
      return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}-${String(date.getDate()).padStart(2, '0')}`;
    };
    const body = `# Coordinator: state

## Rules and promises
- rule · Workers never touch production.
  since: 2020-01-01
  source: kn-311943
- promise · Svea live for Korslycke.
  since: ${day(-5)}
  due: ${day(-2)}
- promise · Invoice export.
  since: ${day(-5)}
  due: ${day(3)}
${'- rule · A long standing rule the user stated once, kept word for word.\n  since: 2026-11-01\n'.repeat(250)}
## Facts
- Plans land in order.
  verified: 2020-01-01

## Decisions
- (61 earlier decisions: sambl role state --decisions)
- ${day(0)} · Keep the schedule.

## Open items
`;
    seed({ role: (r) => (r.id === COORDINATOR ? { ...r, state: { ...r.state!, body } } : r) });
    render();
    details('State file');
    await flush();
    const sections = [...host.querySelectorAll('.rl-state-file .rl-sec')].map((section) => section.getAttribute('aria-label'));
    expect(sections).toEqual(['Rules and promises', 'Facts', 'Decisions', 'Open items']);
    const rules = [...host.querySelectorAll('.rl-rule')];
    expect(rules).toHaveLength(253);
    expect(rules.every((rule) => !rule.hasAttribute('data-stale'))).toBe(true);
    expect(rules[0].querySelector('[data-overdue]')).toBeNull();
    expect(rules[0].textContent).toContain('since 2020-01-01');
    expect(rules[1].querySelector('[data-overdue]')?.textContent).toBe('⚠ overdue 2d');
    expect(rules[2].textContent).toContain('due in 3d');
    const head = host.querySelector('.rl-sec[aria-label="Rules and promises"] h3')!;
    expect(head.querySelector('.rl-stale-n')?.textContent).toBe('1 overdue');
    expect(host.querySelector('.rl-sec[aria-label="Rules and promises"] [role="note"]')?.textContent).toMatch(/^Large \(\d+\.\d KB\): every fresh conversation/);
    // Facts and Open items are what the cap counts: well under it.
    expect(host.querySelector('.rl-sf-meta')?.textContent).toBe('state.md · v23 · 0.1 / 32 KB');
    expect(host.querySelector('.rl-sec[aria-label="Decisions"]')?.textContent).toContain('61 earlier decisions archived: History shows them.');
    expect(host.querySelectorAll('.rl-dec')).toHaveLength(1);
  });

  it('shows the archived decisions in History', async () => {
    seed();
    render();
    post.mockImplementation(async (_base, params) => ((params as { kind: string }).kind === 'role-state-history'
      ? { result: { ...history, archived: [{ at: ago(7200), lines: ['2026-10-01 · First call.', '2026-10-02 · Second call.'] }] } }
      : {}));
    details('State file');
    await act(async () => { button('History').click(); });
    await flush();
    expect(host.querySelector('.rl-archive summary')?.textContent).toBe('Archived decisions (2)');
    expect([...host.querySelectorAll('.rl-archive li')].map((item) => item.textContent)).toEqual(['2026-10-01 · First call.', '2026-10-02 · Second call.']);
  });

  it('saves an edited state file as the user and shows a refusal', async () => {
    seed();
    render();
    details('State file');
    act(() => button('Edit', drawer()!).click());
    const area = host.querySelector<HTMLTextAreaElement>('.rl-state-editor textarea')!;
    type(area, `${area.value}- One more open item\n`);
    post.mockImplementationOnce(async () => { throw new Error('Decisions only grow: line 12 changed'); });
    await act(async () => { button('Save').click(); });
    await flush();
    expect(post).toHaveBeenCalledWith('http://daemon.test', expect.objectContaining({ kind: 'role-save', workspace_id: DEMO_ROLE_WORKSPACE, role_id: COORDINATOR, body: expect.stringContaining('One more open item') }));
    expect(host.querySelector('.rl-err')?.textContent).toBe('Decisions only grow: line 12 changed');
  });

  it('shows the history with diffs and reverts to an older version', async () => {
    seed();
    render();
    details('State file');
    await act(async () => { button('History').click(); });
    await flush();
    const versions = [...host.querySelectorAll('.rl-hv')];
    expect(versions.map((item) => item.querySelector('.rl-vn')?.textContent)).toEqual(['v23', 'v22']);
    expect(host.querySelector('.rl-diff')?.textContent).toContain('+ - 2026-11-05 · New call');
    expect(() => button(/^Revert/)).toThrow();
    act(() => (versions[1] as HTMLButtonElement).click());
    expect(host.querySelector('.rl-dl.removed')?.textContent).toContain('- - About 22 GB RAM free');
    await act(async () => { button('Revert to v22').click(); });
    expect(post).toHaveBeenCalledWith('http://daemon.test', expect.objectContaining({ kind: 'role-revert', role_id: COORDINATOR, version: 22 }));
  });

  it('opens its open briefs from the header count, on top of the log of routed, waiting and pushed', async () => {
    seed({ live: [COORD_PANE] });
    render();
    act(() => button('1 open brief').click());
    await flush();
    expect(host.querySelector('.rl-drawer [role="tab"][aria-selected="true"]')?.getAttribute('data-tab')).toBe('log');
    expect(host.querySelector('.rl-briefs')?.textContent).toContain('Bug report from Endpoint sweep');
    const routed = host.querySelector('.rl-li[data-message="msg-demo-routed"]');
    expect(routed?.textContent).toContain('routed to Coordinator');
    expect(routed?.textContent).toContain('plan:run-211');
    expect(routed?.textContent).toContain('run-211 is archived');
    expect(host.querySelector('.rl-li[data-message="msg-demo-coord-wait"]')?.textContent).toContain('waits for the next wake');
    expect(host.querySelector('.rl-li[data-what="release-pushed"]')?.textContent).toContain('approved by you');
    act(() => button('Out').click());
    expect([...host.querySelectorAll('.rl-li')].map((item) => item.getAttribute('data-message'))).toEqual(['msg-demo-coord-out']);
  });

  it('shows the decisions of the user in the log, tagged', async () => {
    seed();
    usePool.setState({
      messages: [...demoRoleMessages(ago), {
        id: 'msg-decision', run_id: 'run-214', from: 'daemon', to: COORDINATOR, message_type: 'user_decision',
        subject: 'User rule (plan "run-214"): Never deploy on Fridays', body: 'dec-4: a rule of the user.', created_at: ago(60),
      }],
    });
    render();
    details(/^Log/);
    await flush();
    const item = host.querySelector('.rl-li[data-message="msg-decision"]');
    expect(item?.getAttribute('data-dir')).toBe('in');
    expect(item?.querySelector('.rl-tag.decision')?.textContent).toBe('user decision');
    expect(item?.textContent).toContain('Never deploy on Fridays');
    expect(host.querySelector('.rl-li[data-message="msg-demo-routed"] .rl-tag.decision')).toBeNull();
  });

  it('lists the permissions, the refusals among them, and subscriptions in words', () => {
    seed();
    render();
    details('Permissions');
    expect(host.querySelector('.rl-never')?.textContent).toMatch(/Never:.*writable checkout.*pushes.*every Sambl command/);
    expect([...host.querySelectorAll('.rl-perm.no')].map((item) => item.textContent)).toContain('✕Push: only your Push answer to a release brief pushes');
    expect([...host.querySelectorAll('.rl-perm.ok')].map((item) => item.textContent)).toContain('✓Each change attributed to the role and told to the plan’s orchestrator');
    act(() => button(/^Subscriptions/).click());
    expect([...host.querySelectorAll('.rl-sub .rl-tx')].map((item) => item.textContent)).toEqual(['A plan landed', 'A check failed (after landing)', 'A brief nobody answered', 'Every day at 08:00']);
  });

  it('sends the role a message as the user', async () => {
    seed();
    render();
    details();
    act(() => button('Message').click());
    type(host.querySelector<HTMLTextAreaElement>('.rl-compose textarea')!, 'Please order the cart plans');
    await act(async () => { button('Send').click(); });
    expect(post).toHaveBeenCalledWith('http://daemon.test', expect.objectContaining({
      kind: 'message-send', from: 'user', to: COORDINATOR, run_id: DEMO_COORDINATOR_RUN, body: 'Please order the cart plans', subject: 'Please order the cart plans',
    }));
  });

  it('shows production read-only: release branches in order, named commands with their last run, runs and pushes', async () => {
    seed({ live: [COORD_PANE] });
    render();
    details('Production');
    await flush();
    const prod = host.querySelector('.rl-drawer [aria-label="Production"]')!;
    expect(prod).not.toBeNull();
    expect(post).toHaveBeenCalledWith('http://daemon.test', { kind: 'workspace-prod-show', workspace_id: DEMO_ROLE_WORKSPACE });
    expect(post).toHaveBeenCalledWith('http://daemon.test', { kind: 'prod-log', workspace_id: DEMO_ROLE_WORKSPACE });
    expect([...prod.querySelectorAll('[aria-label="Release branches"] li[data-repo]')].map((item) => item.getAttribute('data-repo'))).toEqual(['directus-do', 'api', 'web-app']);
    const ci = prod.querySelector('.prod-check[data-when="post-push"]')!;
    expect(ci.textContent).toContain('app-ci');
    expect(ci.querySelector('.rt-check.bad')?.textContent).toContain('timed out after 5 min');
    expect(prod.querySelectorAll('.prod-run')).toHaveLength(3);
    expect(prod.querySelector('.prod-push')?.textContent).toContain('directus-do master 5b4c3d2..2d9d6a5 for brief-release-9');
    // Nothing here changes production: no buttons, no commands sent.
    expect(prod.querySelectorAll('button')).toHaveLength(0);
    const kinds = post.mock.calls.map(([, params]) => (params as { kind: string }).kind);
    expect(kinds.filter((kind) => kind.startsWith('workspace-prod-') && kind !== 'workspace-prod-show')).toEqual([]);
  });

  it('keeps the release train: Propose release, and Push main only answers the release brief', async () => {
    seed({ live: [COORD_PANE], briefs: [...demoRoleBriefs(ago), releaseBrief] });
    render();
    details('Release train');
    expect(host.querySelector('.rt-repo')).not.toBeNull();
    await act(async () => { host.querySelector<HTMLButtonElement>('.rt-propose')!.click(); });
    expect(post).toHaveBeenCalledWith('http://daemon.test', { kind: 'release-propose', workspace_id: DEMO_ROLE_WORKSPACE, repo: null });
    post.mockClear();
    const push = [...host.querySelectorAll<HTMLButtonElement>('.rt-briefs button')].find((item) => item.textContent?.trim() === 'Push main')!;
    expect([...host.querySelectorAll('.rt-briefs button')].map((item) => item.textContent?.trim())).toContain('Not yet');
    await act(async () => { push.click(); });
    const kinds = post.mock.calls.map(([, params]) => (params as { kind: string }).kind);
    expect(kinds).toContain('brief-answer');
    expect(kinds).not.toContain('release-push');
    expect(post.mock.calls.find(([, params]) => (params as { kind: string }).kind === 'brief-answer')?.[1]).toMatchObject({ brief_id: 'brief-release-1', answer: { action: 'push' } });
  });
});
