// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Sidebar } from './Sidebar';
import { Overview } from './Overview';
import { TopBar } from './TopBar';
import { RoutedNote } from './RolesGroup';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';
import { DEFAULT_PLAN_SETTINGS, type RunSummary } from './runs-model';
import { homeNeeds } from './home-model';
import { needsStrip } from './overview-tree';
import { runLabelOf } from './run-label';
import type { Brief, OrchestrationMessage, Role } from './wire/snapshot';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  fetchSnapshot: vi.fn(() => new Promise(() => {})),
  postCmd: vi.fn(async () => ({})),
  isDemo: () => false,
  openStream: vi.fn(),
}));
vi.mock('./PaneView', () => ({ PaneView: ({ title }: { title: string }) => <div className="pane-probe">{title}</div> }));

/*
 * Roles in the shell (ADR-008 section 8): the sidebar's Roles group, the
 * Overview's Roles line and owner chips, role briefs in the needs-you list
 * named after the role, awake role panes in a Roles group of Terminals,
 * "routed to Coordinator" on a rerouted message, and the role crumb.
 */

const WS = 'root:c:/one';
const COORD_RUN = 'role-coordinator-aaaa';
const HOST_RUN = 'role-check-host-aaaa';
const T0 = Date.now() - 60 * 60_000;
const ms = (offset: number) => String(T0 + offset);

const plan = (id: string, extra: Partial<RunSummary> = {}): RunSummary => ({
  id, title: `Plan ${id}`, root: 'C:/one', attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS, ...extra,
});
const role = (id: string, name: string, runId: string, extra: Partial<Role> = {}): Role => ({
  id, name, workspace_id: WS, run_id: runId, charter: 'charter', budget_wakes: 40, budget_tokens: 1, created_by: 'daemon', created_at: ms(0), updated_at: ms(0), ...extra,
});
const message = (id: string, extra: Partial<OrchestrationMessage>): OrchestrationMessage => ({
  id, run_id: 'a', from: 'agent-1', to: 'orchestrator', message_type: 'message', subject: `Subject ${id}`, body: 'body', created_at: ms(1000), ...extra,
});
const brief = (id: string, runId: string, title: string): Brief => ({
  id, run_id: runId, from: 'agent-coord', to: 'user', source: 'journal', status: 'open', urgency: 'soon', answer_spec: 'text', title, created_at: ms(5000), updated_at: ms(5000),
});

const ROLES = [
  role('role:coordinator', 'Coordinator', COORD_RUN, { builtin: true, state: { version: 3, at: ms(2000), by: 'agent-coord', body: '' } }),
  role('role:check-host', 'Check host', HOST_RUN),
];
const ROUTED = message('m-routed', { to: 'role:coordinator', delivered_at: ms(1500), route: { routed_from: 'plan:run-9', reason: 'run-9 is archived', hops: 1 } });
const WAITING = message('m-wait', { run_id: 'b', to: 'role:check-host', subject: 'Disk full?' });

let host: HTMLDivElement;
let root: Root;

function render(node: React.ReactNode) { act(() => root.render(node)); }
function q<T extends HTMLElement = HTMLElement>(selector: string): T {
  const el = host.querySelector<T>(selector);
  if (!el) throw new Error(`Missing element: ${selector}`);
  return el;
}

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  const core = new PanePoolCore();
  core.register('a-orch', 'a', 'orchestrator');
  core.register(`pane-${HOST_RUN}`, HOST_RUN, 'Check host');
  core.register(`pane-${COORD_RUN}`, COORD_RUN, 'Coordinator');
  usePool.setState({
    core, runId: 'a', view: 'orch', homeFrom: 'orch', homeTab: 'plans', conn: 'live', connReason: null, openGroups: {}, needsOpen: false,
    runs: [plan('a', { ownership: { owner: 'role:coordinator' } }), plan('b', { ownership: { owner: 'role:check-host', owner_set_by: 'user' } })],
    stages: [], runStages: { a: [], b: [] }, attention: [], attempts: [], agents: [], sessions: [],
    roles: ROLES, roleShown: null, messages: [ROUTED, WAITING], briefs: [brief('br-role', COORD_RUN, 'Bug report from Plan a → new plan?')],
    paneMeta: { [`pane-${HOST_RUN}`]: { kind: 'agent', lifecycle: 'live' }, [`pane-${COORD_RUN}`]: { kind: 'agent', lifecycle: 'sleeping' } },
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('roles in the sidebar', () => {
  it('lists the workspace roles above its plans: awake, waiting messages, open briefs; a click opens the role page', () => {
    render(<Sidebar />);
    const rows = [...host.querySelectorAll<HTMLButtonElement>('.side-roles .role-item')];
    expect(rows.map((row) => row.dataset.role)).toEqual(['role:coordinator', 'role:check-host']);
    // The Coordinator asked the user: its brief count; the check host is awake with one message waiting.
    expect(rows[0].querySelector('.badge.need')?.textContent).toBe('1');
    expect(rows[0].hasAttribute('data-awake')).toBe(false);
    expect(rows[1].hasAttribute('data-awake')).toBe(true);
    expect(rows[1].querySelector('.role-awake')?.textContent).toBe('awake');
    expect(rows[1].querySelector('.role-n')?.textContent).toBe('1');
    expect(rows[0].title).toContain('Last: Asked you: Bug report from Plan a → new plan?');
    // The group sits before the first plan row.
    const group = q('.plans .side-roles');
    expect(group.compareDocumentPosition(q('.plans .plan-row')) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    act(() => rows[1].click());
    expect(usePool.getState()).toMatchObject({ view: 'role', roleShown: { workspaceId: WS, roleId: 'role:check-host' } });
  });

  it('tags a plan with its owner only when that is not the Coordinator', () => {
    render(<Sidebar />);
    const chip = (id: string) => host.querySelector(`.plan-row[data-plan="${id}"] .owner-chip`);
    expect(chip('a')).toBeNull();
    expect(chip('b')?.textContent).toBe('Check host');
  });

  it('names the role in the top bar on its page', () => {
    usePool.setState({ view: 'role', roleShown: { workspaceId: WS, roleId: 'role:coordinator' } });
    render(<TopBar onLaunch={() => {}} />);
    expect(q('.crumb').textContent).toBe('Oone/Roles/Coordinator');
  });
});

describe('roles in the Overview', () => {
  it('shows the Roles line, owner chips and the role brief named after the role', () => {
    usePool.setState({ view: 'home', homeOpenCount: 1 });
    render(<Overview />);
    const chips = [...host.querySelectorAll<HTMLButtonElement>('.ov-roles .ov-role')];
    expect(chips.map((chip) => chip.querySelector('b')?.textContent)).toEqual(['Coordinator', 'Check host']);
    expect(chips[0].textContent).toContain('Asked you: Bug report');
    expect(chips[1].textContent).toContain('1 waiting');
    expect(host.querySelector('.ov-row[data-plan="b"] .owner-chip')?.textContent).toBe('Check host');
    expect(host.querySelector('.ov-row[data-plan="a"] .owner-chip')).toBeNull();
    // The role's brief shares the needs-you list with plan cards, named after the role.
    const card = q(`.ov-needs .ov-need[data-card="${COORD_RUN}"]`);
    expect(card.querySelector('.ov-need-t')?.textContent).toBe('Bug report from Plan a → new plan?');
    expect(card.querySelector('.ov-need-where')?.textContent).toBe('Coordinator · one');
    act(() => card.querySelector<HTMLButtonElement>('.ov-need-t')!.click());
    expect(usePool.getState()).toMatchObject({ view: 'role', roleShown: { workspaceId: WS, roleId: 'role:coordinator' } });
  });

  it('puts awake role panes in a Roles group of Terminals; sleeping ones stay out', () => {
    usePool.setState({ view: 'home', homeTab: 'terminals', homeOpenCount: 1 });
    render(<Overview />);
    const group = q('.hc-terms .hc-tgroup[data-group="roles"]');
    expect([...group.querySelectorAll('.tile')].map((tile) => tile.getAttribute('data-pane'))).toEqual([`pane-${HOST_RUN}`]);
    expect(group.querySelector('.tile .pane-role')?.textContent).toBe('Role');
    expect(group.querySelector('.tile .nm')?.textContent).toBe('Check host');
    act(() => group.querySelector<HTMLButtonElement>('.hc-troles-h button')!.click());
    expect(usePool.getState().roleShown).toEqual({ workspaceId: WS, roleId: 'role:check-host' });
  });
});

describe('routing and naming', () => {
  it('says where a rerouted message went', () => {
    render(<RoutedNote message={ROUTED} />);
    expect(q('.routed-note').textContent).toBe('for plan:run-9 · routed to Coordinator');
    expect(q('.routed-note').title).toBe('run-9 is archived: nobody else owns it');
    render(<RoutedNote message={WAITING} />);
    expect(host.querySelector('.routed-note')).toBeNull();
  });

  it('names a role run after its role, and role needs become role cards', () => {
    const state = usePool.getState();
    expect(runLabelOf(state, COORD_RUN)).toMatchObject({ kind: 'role', name: 'Coordinator', workspace: 'one', roleId: 'role:coordinator' });
    expect(runLabelOf(state, 'a')).toMatchObject({ kind: 'plan', name: 'Plan a' });
    const items = homeNeeds({
      plans: [{ id: 'a' }], stagesFor: () => [], attention: [{ id: 'loop-1', label: 'Loop guard held a message', runId: COORD_RUN }],
      messages: [], attempts: [], briefs: state.briefs, roles: [{ runId: COORD_RUN, name: 'Coordinator' }],
    });
    expect(items.map((item) => [item.kind, item.runId, item.title])).toEqual([
      ['question', COORD_RUN, 'Bug report from Plan a → new plan?'],
      ['attention', COORD_RUN, 'Loop guard held a message'],
    ]);
    // Without the role their items stay out, as for any unknown run.
    expect(homeNeeds({ plans: [], stagesFor: () => [], attention: [], messages: [], attempts: [], briefs: state.briefs })).toEqual([]);
    const cards = needsStrip({ items, sessionIds: new Set(), roleIds: new Set([COORD_RUN]), replyUnread: () => false, readyToLand: ['a'] });
    expect(cards.map((card) => [card.id, card.kind, card.reason, card.count])).toEqual([[COORD_RUN, 'role', 'needs', 2], ['a', 'plan', 'land', 0]]);
  });
});
