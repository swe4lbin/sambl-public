import type { Brief, OrchestrationMessage, RepoRelease, Role } from './wire/snapshot';
import type { RoleLogEntry } from './wire/role_info';
import type { RoleStateHistory } from './wire/role_state_history';
import { COORDINATOR } from './roles-model';
import type { ProdShow } from './wire/prod_show';
import type { ProdLog } from './wire/prod_log';

/*
 * Demo data for roles (ADR-008) and the release train, so `?demo=1` shows
 * the Roles group, the role page and the release train without a daemon:
 * the kept-awake (live) Coordinator and a sleeping Check host role in
 * repo-a, the Coordinator of acme, their messages (one routed), a role brief and a release brief.
 */

export const DEMO_ROLE_WORKSPACE = 'root:c:/demo/repo-a';
const ACME = 'root:c:/demo/acme';
export const DEMO_COORDINATOR_RUN = 'role-coordinator-1a2b3c4d';
export const DEMO_CHECK_HOST_RUN = 'role-check-host-1a2b3c4d';
const ACME_COORDINATOR_RUN = 'role-coordinator-9f8e7d6c';

const dayIso = (now: number, days: number) => {
  const date = new Date(now - days * 86_400_000);
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}-${String(date.getDate()).padStart(2, '0')}`;
};

function coordinatorState(now: number): string {
  return `# Coordinator: state

## Facts
- Checkout redesign lands after WF Migration: both change the cart handlers.
  verified: ${dayIso(now, 0)}
- Tailwind v4 upgrade (run-211) is archived; its messages come here.
  verified: ${dayIso(now, 1)}
- About 14 GB RAM free on this PC: two repo-a plans at a time.
  verified: ${dayIso(now, 3)}
  verify: sambl plan status
- The staging deploy runs on every push to main.
  verified: ${dayIso(now, 11)}

## Decisions
- ${dayIso(now, 5)} 09:12 · Checkout redesign waits for WF Migration (shared cart handlers)
- ${dayIso(now, 1)} 16:05 · Knowledge review after Fix loop landed: 2 proposals accepted
- ${dayIso(now, 0)} 14:27 · Bug in Tailwind v4 code → asked you: new plan or Endpoint sweep

## Open items
- Your answer on the Tailwind bug report
- Re-verify: the staging deploy runs on every push
- When WF Migration lands: propose a release of main
`;
}

function checkHostState(now: number): string {
  return `# Check host: state

## Facts
- The host is an AWS m7i.2xlarge, on 08-23h.
  verified: ${dayIso(now, 0)}
  verify: sambl check-host status
- Login keys live in %APPDATA%\\sambl\\check-hosts.
  verified: ${dayIso(now, 20)}
  stale: 30d

## Decisions
- ${dayIso(now, 4)} 10:30 · Power off after 30 idle minutes: the host costs by the hour

## Open items
- Watch the free disk on the host
`;
}

export function demoRoles(ago: (seconds: number) => string, now = Date.now()): Role[] {
  const base = { batch_minutes: 5, stale_after_days: 7, idle_minutes: 2, created_by: 'daemon', created_at: ago(9 * 86_400), updated_at: ago(2 * 86_400) };
  return [
    {
      ...base, id: COORDINATOR, workspace_id: DEMO_ROLE_WORKSPACE, name: 'Coordinator', builtin: true, run_id: DEMO_COORDINATOR_RUN,
      charter: 'Owns what no plan owns: stray messages, plan order, bug triage, knowledge after landings and the release train. Asks you before a new plan starts or anything is pushed.',
      subscriptions: ['plan-landed', 'check-failed:after-landing', 'brief-escalated', 'daily:08:00'],
      budget_wakes: 40, budget_tokens: 1_500_000, keep_awake: true, refresh_at: '04:00', refresh_turns: 40, refresh_tokens: 100_000,
      state: { version: 23, at: ago(27 * 60), by: 'agent-demo-coord', body: coordinatorState(now) },
      last_wake: { at: ago(5 * 3600), agent_id: 'agent-demo-coord', pane_id: `pane-${DEMO_COORDINATOR_RUN}`, state_version: 22, reason: 'daily-refresh', day_wakes: 1 },
    },
    {
      ...base, id: 'role:check-host', workspace_id: DEMO_ROLE_WORKSPACE, name: 'Check host', run_id: DEMO_CHECK_HOST_RUN, created_by: 'user', model: 'sonnet',
      charter: 'Owns the remote check host: its power, schedule, disk and failures. Never touches the check queue.',
      subscriptions: ['check-host-down', 'check-failed:host', 'daily:07:30'],
      budget_wakes: 20, budget_tokens: 500_000, keep_awake: false,
      state: { version: 6, at: ago(3 * 60), by: 'agent-demo-host', body: checkHostState(now) },
      last_wake: { at: ago(4 * 60), agent_id: 'agent-demo-host', pane_id: `pane-${DEMO_CHECK_HOST_RUN}`, messages: ['msg-demo-host-check'], state_version: 5 },
    },
    {
      ...base, id: COORDINATOR, workspace_id: ACME, name: 'Coordinator', builtin: true, run_id: ACME_COORDINATOR_RUN,
      charter: 'Owns what no plan owns in acme.', subscriptions: ['plan-landed', 'brief-escalated'], budget_wakes: 40, budget_tokens: 1_500_000,
    },
  ];
}

/**
 * The role panes: the kept-awake Coordinator is live (the Roles group of
 * Terminals and its terminal-first role page show it, with the transcript of
 * demo-screens.ts); the Check host sleeps until a message or Wake.
 */
export const DEMO_ROLE_PANES = [
  { id: `pane-${DEMO_COORDINATOR_RUN}`, runId: DEMO_COORDINATOR_RUN, title: 'Coordinator' },
  { id: `pane-${DEMO_CHECK_HOST_RUN}`, runId: DEMO_CHECK_HOST_RUN, title: 'Check host' },
];

export function demoRoleMessages(ago: (seconds: number) => string): OrchestrationMessage[] {
  return [
    {
      id: 'msg-demo-routed', run_id: 'run-213', stage_id: 'st-contract', from: 'agent-demo-contract', to: COORDINATOR, message_type: 'bug',
      subject: 'POST /cases/:id/notes returns 400', body: 'The Tailwind v4 code rejects the new note shape. Endpoint sweep step 2 mocks it for now.',
      created_at: ago(29 * 60), delivered_at: ago(28 * 60),
      route: { routed_from: 'plan:run-211', reason: 'run-211 is archived', hops: 1 },
    },
    {
      id: 'msg-demo-coord-out', run_id: DEMO_COORDINATOR_RUN, from: COORDINATOR, to: 'run-215:orchestrator', message_type: 'message',
      subject: 'Set wait-for: Checkout redesign → WF Migration landed', body: 'Both change the cart handlers; Checkout redesign starts once WF Migration lands.', created_at: ago(5 * 86_400),
    },
    {
      id: 'msg-demo-coord-wait', run_id: 'run-214', from: 'orchestrator', to: COORDINATOR, message_type: 'message',
      subject: 'Final verification now?', body: 'All steps are done but the after-landing check of Fix loop is still red. Release now or wait?', created_at: ago(6 * 60),
    },
    {
      id: 'msg-demo-host-check', run_id: 'run-215', from: 'daemon', to: 'role:check-host', message_type: 'check_failed',
      subject: 'chk-121057 failed on aws-m7i', body: 'ng test hit the 16 GB memory limit on the host.', created_at: ago(5 * 60), delivered_at: ago(4 * 60),
    },
  ];
}

export function demoRoleBriefs(ago: (seconds: number) => string): Brief[] {
  const base = { to: 'user', source: 'journal', status: 'open' } as const;
  return [
    {
      ...base, id: 'brief-demo-role-bug', run_id: DEMO_COORDINATOR_RUN, from: 'agent-demo-coord', urgency: 'soon', answer_spec: 'choice',
      title: 'Bug report from Endpoint sweep → new plan?', created_at: ago(27 * 60), updated_at: ago(27 * 60),
      blocks: [
        { type: 'markdown', text: '**agent-demo-contract** (Endpoint sweep, step 2) sent a bug to **Tailwind v4 upgrade**, which is archived. Sambl routed it to the Coordinator.' },
        { type: 'choice', recommended: 'plan', options: [
          { id: 'plan', label: 'Create a proposed plan', description: 'Fix the note shape on its own' },
          { id: 'sweep', label: 'Add to Endpoint sweep', description: 'Asks its orchestrator for a step' },
          { id: 'dismiss', label: 'Dismiss', description: 'Logged only' },
        ] },
      ],
    },
  ];
}

export function demoReleases(ago: (seconds: number) => string): RepoRelease[] {
  return [
    {
      workspace_id: DEMO_ROLE_WORKSPACE, repo: '', base_branch: 'main', has_origin: true, ahead: 4, behind: 0,
      local_sha: '9a0298a7d7fe672aab90a11bb5504181e26d950d', origin_sha: '2d9d6a5c1b0e8f7a6d5c4b3a291807f6e5d4c3b2', computed_at: ago(60),
      commits: [
        { sha: '9a0298a7d7fe', subject: 'Fix loop: stop after maxTries' },
        { sha: 'e9957d8c1a2b', subject: 'Fix loop: regression tests' },
        { sha: '060dc55e4f3a', subject: 'Billing CSV export: stream rows' },
        { sha: 'cce4372b9d8e', subject: 'Prisma: add export_jobs table' },
      ],
      plans: [
        { run_id: 'run-212', title: 'Fix loop', landed_at: ago(3 * 3600), landed_to: '9a0298a7d7fe' },
        { run_id: 'run-218', title: 'Billing CSV export', landed_at: ago(26 * 3600), landed_to: '060dc55e4f3a' },
      ],
      checks: [
        { check_id: 'chk-demo-after-212', run_id: 'run-212', status: 'pass', commit: '9a0298a7d7fe', finished_at: ago(2 * 3600) },
        { check_id: 'chk-demo-after-218', run_id: 'run-218', status: 'running', commit: '060dc55e4f3a' },
      ],
      push_triggers: [
        { name: 'Deploy production', file: '.github/workflows/deploy.yml', class: 'deploy', evidence: '.github/workflows/deploy.yml:12: run: fly deploy --app shop-prod' },
        { name: 'CI', file: '.github/workflows/ci.yml', class: 'ci', evidence: '.github/workflows/ci.yml:3: on: push' },
      ],
      pending_migrations: [{ tool: 'prisma', path: 'prisma/migrations/20261104_export_jobs/migration.sql', applied_by: 'Deploy production (prisma migrate deploy)' }],
      warnings: ['A push deploys production (Deploy production).', 'The after-landing check of Billing CSV export still runs.'],
      last_push: { workspace_id: DEMO_ROLE_WORKSPACE, repo: '', base_branch: 'main', from: '5b4c3d2e1f0a', to: '2d9d6a5c1b0e', plans: ['run-210'], by: 'user', at: ago(3 * 86_400) },
      last_release: { workspace_id: DEMO_ROLE_WORKSPACE, repo: '', branch: 'main', from: '5b4c3d2e1f0a', commit: '2d9d6a5c1b0e', tree: '7f1e2d3c4b5a', at: ago(3 * 86_400), by: 'user', brief_id: 'brief-release-9', check_id: 'chk-demo-verify-210' },
    },
  ];
}

/** The demo's Coordinator log (`role-show --log`), oldest first. */
export function demoRoleLog(roleId: string, ago: (seconds: number) => string = (s) => String(Date.now() - s * 1000)): RoleLogEntry[] {
  if (roleId !== COORDINATOR) return [{ at: ago(9 * 86_400), by: 'user', what: 'created', text: 'Check host created' }];
  return [
    { at: ago(9 * 86_400), by: 'daemon', what: 'created', text: 'Coordinator created' },
    { at: ago(3 * 86_400), by: 'user', what: 'release-pushed', text: 'pushed main of the repo: 5b4c3d2..2d9d6a5 (1 plan)' },
    { at: ago(27 * 60), by: 'agent-demo-coord', what: 'state-saved', text: 'state version 23 saved' },
  ];
}

/** The demo's production config, runs and pushes (the Coordinator's Production tab). */
export function demoProduction(workspaceId: string): { show: ProdShow; log: ProdLog } {
  const at = (ago: number) => String(Date.now() - ago * 1000);
  const rows = { workspace_id: workspaceId, name: 'bookings-today', command: "psql \"$PROD_RO_URL\" -c 'select count(*) from bookings'", when: 'read' as const, by: 'agent-demo-coord', at: at(40 * 60), exit_code: 0, duration_ms: 1840, log: 'C:/Users/demo/AppData/Roaming/sambl/prod-logs/booking/bookings-today.log' };
  const credits = { workspace_id: workspaceId, name: 'netlify-credits', command: 'netlify status --json', when: 'pre-push' as const, by: 'user', brief_id: 'brief-release-9', at: at(3 * 86_400), exit_code: 0, duration_ms: 2310, log: 'C:/Users/demo/AppData/Roaming/sambl/prod-logs/booking/netlify-credits.log' };
  const ci = { workspace_id: workspaceId, name: 'app-ci', command: 'gh run watch --exit-status', when: 'post-push' as const, repo: 'web-app', by: 'user', brief_id: 'brief-release-9', at: at(3 * 86_400 - 120), duration_ms: 300_000, log: 'C:/Users/demo/AppData/Roaming/sambl/prod-logs/booking/app-ci.log', error: 'timed out after 5 min' };
  return {
    show: {
      workspace_id: workspaceId,
      config: {
        repos: [
          { repo: 'directus-do', release_branch: 'master', order: 1 },
          { repo: 'api', release_branch: 'master', order: 2 },
          { repo: 'web-app', release_branch: 'master', order: 3 },
        ],
        checks: [
          { name: 'bookings-today', command: rows.command, when: 'read', timeout_secs: 60, added_at: at(9 * 86_400) },
          { name: 'netlify-credits', command: credits.command, when: 'pre-push', timeout_secs: 60, added_at: at(9 * 86_400) },
          { name: 'app-ci', command: ci.command, when: 'post-push', repo: 'web-app', timeout_secs: 300, added_at: at(9 * 86_400) },
        ],
      },
      last_runs: [rows, credits, ci],
    },
    log: {
      runs: [credits, ci, rows],
      pushes: [
        { workspace_id: workspaceId, repo: 'directus-do', base_branch: 'master', target_branch: 'master', from: '5b4c3d2e1f00', to: '2d9d6a5b4c3d', plans: [], by: 'user', at: at(3 * 86_400 - 60), brief_id: 'brief-release-9' },
      ],
    },
  };
}

/** The demo's state history: the current version and one before it, with diffs. */
export function demoRoleHistory(roles: readonly Role[], workspaceId: string, roleId: string): RoleStateHistory | null {
  const role = roles.find((candidate) => candidate.workspace_id === workspaceId && candidate.id === roleId);
  if (!role?.state) return null;
  const body = role.state.body;
  const lines = body.split('\n');
  const decisions = lines.filter((line) => /^- \d{4}-/.test(line));
  const last = decisions[decisions.length - 1];
  const before = last ? body.replace(`${last}\n`, '') : body;
  return {
    workspace_id: workspaceId, role_id: roleId,
    versions: [
      { ...role.state, diff: last ? [{ kind: 'heading', text: '## Decisions' }, { kind: 'added', text: last }] : [] },
      { version: role.state.version - 1, at: String(Date.now() - 2 * 3600_000), by: role.state.by, body: before, diff: [{ kind: 'heading', text: '## Open items' }, { kind: 'removed', text: '- Ask the check host role about disk' }] },
    ],
  };
}

/** A role command applied to demo state (no daemon): saves, reverts and edits change the role in place; a release proposal raises its brief. */
export function demoRoleCommand(state: { roles: Role[]; briefs: Brief[]; releases: RepoRelease[] }, params: Record<string, unknown>): Partial<{ roles: Role[]; briefs: Brief[] }> {
  const kind = params.kind;
  const match = (role: Role) => role.workspace_id === params.workspace_id && role.id === params.role_id;
  const now = String(Date.now());
  if (kind === 'role-save' && typeof params.body === 'string') {
    const body = params.body;
    return { roles: state.roles.map((role) => match(role) ? { ...role, state: { version: (role.state?.version ?? 0) + 1, at: now, by: 'user', body } } : role) };
  }
  if (kind === 'role-revert' && typeof params.version === 'number') {
    const version = params.version;
    return { roles: state.roles.map((role) => match(role) && role.state ? { ...role, state: { ...role.state, version: role.state.version + 1, at: now, by: 'user', reverted_from: version } } : role) };
  }
  if (kind === 'role-edit') {
    return { roles: state.roles.map((role) => match(role) ? {
      ...role, updated_at: now,
      ...(typeof params.charter === 'string' ? { charter: params.charter } : {}),
      ...(typeof params.keep_awake === 'boolean' ? { keep_awake: params.keep_awake } : {}),
      ...(typeof params.memory_dir === 'string' ? { memory_dir: params.memory_dir } : {}),
      ...(Array.isArray(params.subscriptions) ? { subscriptions: params.subscriptions as string[] } : {}),
    } : role) };
  }
  if (kind === 'release-propose') {
    const release = state.releases.find((candidate) => candidate.workspace_id === params.workspace_id && (candidate.repo ?? '') === (params.repo ?? ''));
    const coordinator = state.roles.find((role) => role.workspace_id === params.workspace_id && role.id === COORDINATOR);
    if (!release || !coordinator?.run_id || state.briefs.some((brief) => brief.kind === 'release' && brief.status === 'open' && brief.run_id === coordinator.run_id)) return {};
    const range = `${(release.origin_sha ?? '').slice(0, 7)}..${(release.local_sha ?? '').slice(0, 7)}`;
    const brief: Brief = {
      id: `brief-demo-release-${Date.now()}`, run_id: coordinator.run_id, from: 'daemon', to: 'user', source: 'journal', status: 'open', urgency: 'soon',
      kind: 'release', answer_spec: 'action', created_at: now, updated_at: now,
      title: `Release ${release.repo || 'the repo'}: push ${release.base_branch} ${range}`,
      blocks: [{ type: 'markdown', text: `**${release.plans?.length ?? 0} landed plans**, ${release.ahead ?? 0} commits. ${(release.warnings ?? []).join(' ')}` }],
      actions: [{ id: 'push', label: `Push ${release.base_branch}` }, { id: 'not-yet', label: 'Not yet' }],
    };
    return { briefs: [...state.briefs, brief] };
  }
  return {};
}
