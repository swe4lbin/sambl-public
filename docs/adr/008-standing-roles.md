# ADR-008: Standing roles next to plans

Status: accepted, stages 1-2 built (+ release train), amended
2026-11-15: the Coordinator is always awake (keep-awake roles) and its
role page is its terminal with the details in a drawer, both built in
plan run-297866, and (2026-11-21) it refreshes on conversation size with
turns as a backstop, built in plan run-311941; see "Amendment
(2026-11-15)" at the end. Amended 2026-11-21: roles run every Sambl
command but push, and do knowledge work and release a closed plan's
knowledge, built in plan run-307704; see the two 2026-11-21 amendments.
Amended 2026-11-21 (plan run-311959, approved in brief-316917 on
2026-11-22): a Coordinator that hears the user's decisions, keeps rules
and promises with no cap, releases closed plans' knowledge, runs the
production checks the user named and releases by SHA on the user's Push;
built in plan run-311959 with charter v2 (2026-11-22); see "Amendment
(2026-11-21): a Coordinator that works like the user's orchestrator". Accepted
2026-10-16; built in plan run-271546 (2026-11-05): rollout steps 1 and 2
(roles in the journal, schema 6; the Coordinator per workspace; the state
file with its checks and history; role panes with fresh wakes and
batching; routing of unowned messages to the Coordinator; the permission
allowlist; plan ownership with claims and attribution; proposed plans;
subscriptions but `check-host-down` and `paths-landed`), from step 3 the
escalation of unhandled role messages and a minimal loop guard, the CLI
of section 9 but `role propose`, `role wake` and `role sleep`, the UI of
section 8, and the release train (section 10: push only on the user's
Push). See "Built" below. Not yet: budgets (section 6: no meters or
enforcement, the role page shows the limits), path claims and path
reviews, roles proposed by agents (step 4), the check-host role.
End-to-end checks: `packages/ui/scripts/verify-roles-e2e.mjs`,
`packages/ui/scripts/verify-coordinator-terminal-e2e.mjs`,
`packages/ui/scripts/verify-coordinator-memory-e2e.mjs`.
Date: 2026-10-16

## Context

Everything an agent does in Sambl today belongs to a plan: a project with
stages that ends by landing and is then archived. Subplans nest projects in
projects (a parent's orchestrator owns its children's scope), and `wait-for`
orders sibling plans. Some work is not a project, though. It never finishes
and belongs to no single plan:

- **Coordination between plans.** Someone has to decide which plan goes
  first, which one waits for which, and where a finding belongs. A worker of
  run-92320 found a 400 bug in a site's contact form and had nobody to send it
  to, so it messaged that plan's archived orchestrator, where it sat unread
  (fixed in part by 127b20e: the sender is told now, but there is still no
  owner to send it to). Post-landing knowledge reviews go to the landed
  plan's orchestrator, often after the plan was archived.
- **Ownership of a resource.** The "scaleway" plan built the remote check
  host (ADR-007) and is the only agent that knows it, but a plan ends. After
  it lands, nobody owns the host's schedule, costs, disk or failures.
- **Ongoing duties.** The release train, bug triage, dependency updates.

Forcing these into plans fails both ways: a plan kept open forever to own
something blocks landing and collects stale context, and an archived plan's
orchestrator never wakes for messages (by design, see `sleep.rs`).

Keeping an agent alive as an owner is no answer either. A conversation is a
poor store for knowledge: it is compacted, costs RAM (about 0.3-0.5 GB per
Claude pane on a 14 GB PC) and tokens, and sometimes cannot be resumed at all
(see f4c72d8: a Claude pane without a transcript).

## Decision

### 1. Roles: a charter, a state file and an address

A **role** is a standing responsibility of a workspace. It has:

- an **ID and name** (`role:coordinator`, `role:check-host`), unique per
  workspace;
- a **charter**: a short text written by the user (or proposed by an agent
  and accepted like knowledge): what the role owns, what it decides, what it
  must ask the user about, and which paths and resources are its own;
- a **state file**: the role's memory, a versioned markdown document (section
  3);
- **subscriptions**: the events that wake it (section 4);
- a **budget** (section 6) and the **permissions** every role has
  (section 5).

A role is not a running agent. Its pane sleeps between turns, and every wake
starts a **fresh conversation** with the charter, the state file and the
waiting messages in its brief. The agent handles them, updates the state
file and ends its turn; the pane goes back to sleep after a short idle time
(not the orchestrator's 10 minutes). The role's history is its state file
and its message log, never the conversation.

Every workspace has one default role, the **Coordinator**, created with the
workspace and given a built-in charter. Other roles are created by the user,
or proposed by an agent (an orchestrator whose plan built something, such as
the check host) and accepted by the user.

### 2. Addressing and routing

- `sambl message send --to role:<id>` reaches a role of the sender's
  workspace. `--to coordinator` is short for `role:coordinator`.
  `role:<id>@<workspace>` (or `<id>@<workspace>`) reaches the role of
  another workspace from any pane (amendment of plan run-432005; see
  daemon-ops.md, "Roles of another workspace").
- Messages nobody else owns go to the Coordinator instead of being dropped
  or bounced: a message for a sleeping pane of an archived plan (today the
  sender gets `message_not_delivered`), a message for an unknown agent, and
  a stage ID with no plan. The sender is told where it went.
- Post-landing knowledge reviews (`knowledge_review.rs`) always go to the
  Coordinator: once a plan landed its orchestrator is done, and the review
  is about the whole workspace's knowledge. The review a plan's final
  verification opens before landing stays with that plan's orchestrator.
- A role's charter may claim paths (e.g. `docs/adr/007-*`,
  `packages/daemon/src/check_host*.rs`). When a plan touching them lands,
  the role gets a review message, like a knowledge review.

### 3. The state file

The state file lives in the journal, versioned like knowledge entries: every
save is an event (`RoleStateSaved { role_id, version, body, by }`), so the
UI can show each edit as a diff and the user can revert one. On each wake
the daemon writes the current version to
`<data>/roles/<workspace>/<role>.md` and tells the agent to edit that file;
when the agent's turn ends (Stop hook / idle) or it runs `sambl role save`,
the daemon reads the file back, validates it and journals a new version if
it changed.

It has a fixed structure, checked on save:

- **Facts**: one bullet each, with `verified: <date>` and an optional
  `verify: <command>` (for the check host mostly `sambl check-host status`).
  On each wake the agent re-verifies facts older than the role's
  `stale_after_days` that have a command, and the UI marks stale facts.
- **Decisions**: an append-only dated log (a save that changes or removes an
  older line is refused).
- **Open items**: what the role still has to do or watch.

A size cap (like knowledge's per-entry cap; 32 KiB) forces pruning:
a save over the cap is refused with a message to shorten Facts and Open
items. The secret scan of knowledge proposals runs on every save.
The cap was raised from 8 KiB on 2026-11-21 because append-only Decisions filled it.
Since the amendment of 2026-11-21 (plan run-311959) it counts Facts and
Open items only: Rules and promises and Decisions are not capped, and
Decisions past 60 move to an append-only archive at the next wake.

The state file is not workspace knowledge. Knowledge is a set of short,
shared recipes every agent reads; the state file is one role's working
memory, read by that role (and by the user). A role proposes knowledge like
any agent when something is useful to everyone.

### 4. Wakes: subscriptions and batching

A role wakes only for:

- messages addressed to it (section 2);
- the events its subscriptions name, from a fixed list: `plan-landed`,
  `plan-created`, `plan-archived`, `check-failed` (optionally only
  after-landing or only a host), `check-host-down`, `paths-landed`,
  `brief-escalated` (a plan's brief nobody answered), `daily` (a time of
  day).

Daemon notices (`plan_paused`, `plan_notes`, `daemon_restarted`, ...) never
wake a role unless subscribed. Waiting messages are **batched**: a role
wakes at most once per `batch_minutes` (default 5) with everything that
collected, unless a message is urgent (a brief, `check-host-down`, a message
the sender marks `--urgent`).

Only one agent per role runs at a time; what arrives meanwhile waits for the
next turn (the existing pane queue).

### 5. Permissions: roles route and decide, plans do the work

Amended 2026-11-21 (see "Amendment (2026-11-21): roles run every Sambl
command" below): a role runs every command but a push. Enforced by the
daemon, not the prompt, the way it already refuses workers that change
plan notes or pick a test level outside the plan's range:

- A role's pane has **no writable checkout**: it starts in a scratch
  directory of its own, not a worktree, and reads code in the workspace's
  main checkout. Code changes go through plans: a role never edits files
  or commits. If a role ever leaves files changed, stage 2 gives roles a
  detached checkout of the base, refreshed per wake and thrown away,
  instead.
- **Allowed commands**: every Sambl command (since 2026-11-21): plans
  (`plan create`, `plan start`, `plan add`/`edit`/`accept`/`update`/
  `archive`, `plan pause --stop-workers`, `plan land`, plan settings),
  worker and session commands, settings, workspace knowledge, `check run`,
  `release status --fetch` and the rest. Until 2026-11-21 it was an
  allowlist: `plan create` (always as a proposed plan, see below), `plan
  edit --wait-for`/order, `plan pause`/`resume`, `plan status`, `message
  send`, `brief ask`, `workspace knowledge propose`, `check-host` status
  and power, `role save`.
- **Refused**: a push (`sambl release push`, a raw `release-push`, any
  path that runs `git push` to a remote that deploys), because a push
  runs production deploys and migrations: only the user's Push answer to
  a release brief pushes. The CLI checks `SAMBL_ROLE_ID` and the daemon
  checks the caller's pane role, so a role cannot bypass the CLI. Until
  2026-11-21 also refused: `plan add`/`edit` of stages in plans it does
  not own, `worker ...`, `plan update --status`, `land`, `session ...`,
  settings.
- **Ownership**: every plan has one owner: its parent plan if it is a
  subplan, else the Coordinator. Inside a plan its orchestrator decides. A
  role orders, waits and pauses only plans it owns, and every change a
  role makes is attributed (`set_by: role:coordinator`, as
  `test_level_set_by` is today), shown in the UI and sent to that plan's
  orchestrator: since 2026-11-21 this covers every command it may now run
  (stage edits, accepts, landing, worker and session commands, plan
  settings), not only plan-level fields.
- **Proposals, then actions**: a plan a role creates is proposed
  (`ownership.proposed_by`); its stages in that plan are proposed, and the
  plan's Autonomy slider (or the workspace's) decides whether they start,
  exactly like `--proposed` stages and `auto_accept_stages`. Since
  2026-11-21 the role may also start the plan (`sambl plan start`, which
  launches its orchestrator so a plan with no stages gets them planned)
  and accept its stages itself; it asks the user first where its charter
  says so.

### 6. Cost controls

- A per-role **budget**: wakes per day and tokens per day (from the
  transcript, as `turn_duration` is read today). Going over raises a
  needs-you item ("Coordinator over budget: 41 wakes today"), like
  `over-budget` for workers, and further wakes wait for the user.
- Small context: a fresh conversation per wake, holding only the charter,
  the state file and the batch.
- A role may run a cheaper model (setting per role). The Coordinator
  defaults to the workspace's agent CLI and model, since its decisions
  steer plans; other roles default to a smaller model (Sonnet).
- Default budgets: Coordinator 40 wakes and 1.5M tokens a day, other roles
  20 wakes and 0.5M tokens; both editable per role.
- The role page shows wakes, tokens and the last turns.

### 7. Failure handling

- **Escalation**: a message to a role that is not handled within
  `brief_escalation_minutes` (or the role is broken, cannot start or is over
  budget) goes to the user as a brief, the same path briefs take from
  orchestrators today. The Coordinator is never a single point of failure:
  the user is always behind it.
- **Loops**: messages carry a hop count; a message forwarded more than 3
  times, or more than N messages between the same two roles in an hour,
  stops and raises an item.
- **Drift**: section 3 (verified dates, verify commands, path reviews after
  landing, history and revert).

### 8. UI

- **Sidebar and Overview**: each workspace has a small "Roles" group above
  its plans, one line per role: name, asleep/awake, unread count, last
  action. A plan row may show "reports to Coordinator" (its owner).
- **Role page**: the charter, the state file (rendered; Facts with
  verified-age chips and stale marks, Decisions, Open items; edit, history
  and diffs), the inbox and outbox (including routed messages), the
  subscriptions, the permissions, the budget meters, and the pane while
  awake.
- **Needs you**: a role's briefs and items show like a plan's, named after
  the role ("Coordinator: bug report from onboarding v2 → new plan?").
- **Routing moments**: where a message was rerouted, the sender's view
  shows "routed to Coordinator".

### 9. CLI

```
sambl role list [--workspace <id>] [--json]
sambl role show --role <id> [--state | --log] [--json]
sambl role create --role <id> --name <n> --charter-file <f> [--subscribe <event>,...] [--budget-wakes <n>] [--budget-tokens <n>]
sambl role edit --role <id> [--charter-file <f>] [--subscribe ...] [--budget-...]
sambl role propose --role <id> --name <n> --charter-file <f>   (from an agent; the user accepts)
sambl role save                                                 (from the role's pane: read the state file back now)
sambl role wake --role <id> | sleep --role <id>
sambl message send --to role:<id> | coordinator [--urgent]
```

### 10. Release duty (the release train)

Added by the stage "Release train" of plan run-271546 (2026-11-05); the
Coordinator owns it.

- **Release state** per workspace repo and base branch: the base's
  commits not on `origin/<base>` (read without network, as last fetched;
  a fetch only when the user asks), the landed plans among them, what a
  push would trigger (the landing preview's reader: workflows by trigger
  class including production deploys, other CI configs, pending Prisma
  migrations) and the latest after-landing check of each of those plans.
  `sambl release status [--repo <rel>] [--json]` prints it; the snapshot
  carries it for the UI, computed off the daemon lock and cached per base
  tip.
- **When to propose** (the charter): the landed work is verified, no
  after-landing check of it failed or still runs, nothing landed in the
  last 30 minutes, or on the daily wake when work has waited. When
  verification is missing the Coordinator first proposes a release plan
  (`--preset release`). After the user's Not yet it does not propose the
  same tips again.
- **Release brief**: the Coordinator (`sambl release propose`) or the user
  from the UI raises "Release <repo>: push <base> <old>..<new>" for the
  user, listing the landed plans, commits, triggered workflows and
  deploys, migrations and checks, with Push / Not yet.
- **Push only on the user's Push**: the daemon re-checks that the local
  base and `origin/<base>` are still what the brief showed (else it
  refuses and withdraws the brief with the reason), runs `git push origin
  <base>` off the lock, journals `ReleasePushed { repo, from, to, plans,
  by }` and routes a failure to the Coordinator and the user. Never a
  force-push, never anything but the base branch, never an agent's or a
  role's answer.
- **After a push**, a failing after-landing check of the pushed work
  reaches the Coordinator (`check-failed`, argument `pushed`) whatever it
  subscribed to.

## Rollout

1. **Check-host role**, by hand: roles in the journal, the state file with
   its versioning and checks, `--to role:<id>`, wake on message with a fresh
   conversation, permissions (allowlist and the read-only start directory),
   the role page. Seeded from ADR-007 and the scaleway plan's notes.
2. **Coordinator**: created per workspace, routing of unowned messages
   (replacing the `message_not_delivered` bounce of 127b20e), plan ownership
   and attribution, proposed plans, subscriptions and batching.
3. **Budgets, escalation and loop guards**; knowledge reviews and path
   reviews for roles.
4. **Roles proposed by agents** (an orchestrator hands over what its plan
   built before it lands).

## Alternatives considered

- **A long-lived "master plan"** that never lands: blocks landing, collects
  stale context, and keeps an expensive pane alive; a plan's stages are the
  wrong shape for open-ended duties.
- **A parent plan over everything**: parents own their children's scope and
  end with them; cross-plan concerns span unrelated plans and outlive them.
- **Knowledge entries only** (no agent): knowledge is passive. Nothing reads
  a bug report, powers off the host or orders plans.
- **A permanent agent per role**: the conversation as memory; see Context.

## Consequences

- A second kind of agent pane with its own rules (no worktree, allowlist,
  short idle sleep, fresh conversation per wake).
- New journal events (roles, state versions, budgets) and a schema bump.
- Messages always have an owner; nothing sits unread in an archived plan.
- The user gets one place per duty to see what is known and decided, and
  can correct it by editing the state file.

## Decided (2026-10-16)

The user left these to the author:

- All post-landing knowledge reviews go to the Coordinator (section 2);
  final-verification reviews before landing stay with the plan.
- The Coordinator orders and pauses plans, not queued checks: the heavy
  slot's turns stay the daemon's (`checks.rs`), and pausing a plan is
  enough to let another one go first. The check-host role owns the host's
  power, schedule, disk and failures, not the queue.
- Stage 1 keeps the main checkout read-only by brief and allowlist; an
  enforced throwaway checkout comes only if a role ever writes (section 5).
- Default budgets and models as in section 6.

Decided after the UI mockup (2026-10-16):

- **One owner per plan, recorded.** A plan's owner is its parent plan if
  it is a subplan, else a role: the Coordinator unless a role claims the
  plan (`sambl role claim --plan <run>`, user-approved). Only the owner
  changes plan-level fields (order, waits, pause); another role asks the
  owner by message. The UI tags a plan with its owner only when the owner
  is not the default Coordinator.
- **"Add to an existing plan"** never edits that plan: the role sends its
  orchestrator a request ("add a step for ..."), which that orchestrator
  turns into a proposed stage. No exception to section 5.
- **Over budget**: messages for the role go to the user as briefs at once
  (the role will not wake anyway); they are not held for the escalation
  time.
- **Stale facts**: on a wake, stale facts with a verify command that is a
  read-only `sambl` command (`check-host status`, `plan status`, ...) are
  re-verified automatically; other stale facts are only flagged, and the
  role lists them under Open items. `stale_after_days` is 7 per role, with
  a per-fact override (`stale: 30d`).
- **User edits** of the state file may change Facts and Open items and
  append Decisions, never rewrite them (revert a whole version instead).
  They do not wake the role; its next wake brief shows the diff as "the user
  edited your state file".
- **Urgency**: a fixed batch window per role (`batch_minutes`). A message is
  urgent when the sender says so (`--urgent`) or it is a brief, a
  `check-host-down` or a loop-guard hold; urgent ones wake the role at once.
- **Awake role panes** show in Terminals, in a "Roles" group, and on the
  role page.
- **Loop-guard holds** go to the user as a brief with the held message
  (and show in both roles' logs).
- **The Needs-you strip** shows at most four cards and a "+N" for the rest;
  role cards share it with plan cards, ordered by urgency, not by source.

## Built

Stage "Roles core" of plan run-271546 (2026-11-05):

- **Journal** (schema 6): `RoleCreated`, `RoleEdited` (the whole
  definition), `RoleStateSaved { workspace_id, role_id, version, body, by,
  at, reverted_from }`; tables `roles` (latest state) and `role_states`
  (history). The snapshot carries every role with its latest state only;
  `RoleStateHistory` gives every version with its diff on demand.
- **Role IDs** are `role:<slug>` (lowercase letters, digits, dashes); the
  CLI and commands also take the bare slug. Subscriptions are the event
  names of section 4, with `daily:<HH:MM>` and an optional
  `check-failed:<after-landing|host>`. Defaults: batch 5 minutes, facts
  stale after 7 days, budgets as in section 6; `model` unset means the
  section 6 default.
- **The Coordinator** is created with a workspace's first plan or session,
  or for an older workspace on first need. Its built-in charter
  (`COORDINATOR_CHARTER` in `packages/daemon/src/roles.rs`) covers routing,
  plan order and pausing, proposed plans, knowledge reviews after landing
  and the release train, and lists what it must ask the user about.
- **State file format.** Facts are bullets with indented `verified:
  YYYY-MM-DD`, optional `verify: <command>` and `stale: <n>d` lines;
  Decisions start with their date (`- YYYY-MM-DD [HH:MM] · ...`); Open
  items are bullets. An optional `# title` line may come first. The same
  rules hold for the user and the role: the user, too, may change Facts
  and Open items and only append Decisions, and reverts a whole version
  (`sambl role revert`, user only) to drop one. Decisions only grow; since
  plan run-311959 they do not count toward the cap, and past 60 the
  oldest move to an append-only archive at the next wake.
- **Who may change roles:** create, edit and revert are the user's; a
  state save is open to agents (the role pane's own check comes with the
  permissions of section 5).
- **CLI:** `sambl role list|show [--state|--log]|create|edit|save [--file]|
  state [--history]|revert --version <n>`, each with `--json`. `--log`
  lists definition changes and state saves; the role's messages join it
  with routing (rollout step 2).

Stage "Role panes and routing" of plan run-271546 (2026-11-05), sections
2, 4 (messages only), 5 and the loop guard of 7:

- **Role panes.** One pane per role, `pane-role-<slug>-<hash>`, with the
  synthetic run ID `role-<slug>-<hash>`: a role is in no run list, but its
  pane, its messages and its briefs carry that ID where a run's would go
  (`SAMBL_RUN_ID` in its pane, beside `SAMBL_ROLE_ID`,
  `SAMBL_WORKSPACE_ID` and `SAMBL_WORKSPACE_ROOT`). Every wake is a fresh
  conversation in the role's own folder beside its state file (not a
  worktree), with the global agent CLI and the role's model (roles other
  than the Coordinator default to Sonnet on Claude Code). Its first prompt
  is the charter, the state file with its path, the user's edits since the
  last wake as a diff, and the batch of waiting messages, which count as
  delivered with it; `RoleWoke` journals the wake (`Role.last_wake`). The
  pane sleeps after `idle_minutes` (new per-role setting, default 2) and
  is never resumed, also not after a restart. The state file is read back
  at each turn end (Stop hook) and before the pane sleeps; a refused save
  is told to the role once.
- **Wakes.** Messages only (subscriptions come later): at most once per
  `batch_minutes`, counted from the last wake, unless a message is urgent:
  `message send --urgent`, or of type `brief`, `brief_escalated`,
  `check_host_down` or `loop_guard_hold`. One agent per role: what arrives
  while it is awake is typed in by the pane queue.
- **Addressing and routing.** `--to role:<slug>` and `--to coordinator`
  reach a role of the run's workspace; an unknown role is refused. Routed
  to the Coordinator, with `route.routed_from` and `route.reason`, and
  reported by `message send` as "routed to Coordinator": an agent's
  message for a sleeping pane of an archived plan (replacing the
  `message_not_delivered` bounce of 127b20e; the user's own messages still
  wait there), an agent ID that exists nowhere, and a stage ID of no plan.
  An agent or stage of another plan, a name that is no address, and any
  mistake of a role itself are refused, not routed. Knowledge reviews after
  landing go to the Coordinator; the final verification's review stays
  with the plan.
- **Permissions.** The allowlist of section 5 plus reads, briefs follow-ups
  and knowledge review/mark. `plan pause --stop-workers` and renaming a plan
  are refused. The daemon checks the caller by the CLI's agent header and
  by the command's own `by`/`from`/`agent_id`, the CLI by `SAMBL_ROLE_ID`.
  `plan create` from a role is allowed; with no stages of its own, its plan
  starts nothing until someone adds and accepts stages (ownership and the
  Autonomy rule come with rollout step 2). Replaced on 2026-11-21: see
  "Amendment (2026-11-21): roles run every Sambl command".
- **Loop guard (minimal).** `message send --forward <message id>` and each
  routing add a hop; more than 3 hops, or more than 20 messages between the
  same two roles within an hour (counted in memory, so a restart resets
  it), hold the message (archived as undeliverable) and raise a `role-loop`
  item for the user, not yet a brief.

Stage "Coordinator duties" of plan run-271546 (2026-11-05), sections 4,
5 and 7 and "Decided after the UI mockup":

- **Ownership.** `Run.ownership` (`PlanOwnership`): `owner` (a claiming
  role; unset = the Coordinator), `owner_set_by`, `waits_set_by`,
  `resumed_by` and `proposed_by`; `Run::owner()` gives `plan:<parent>`
  for a subplan. New event `RunOwnerSet`; `RunWaitsSet` gained `by`, and
  `RunCreate`, `RunEdit` gained `by` (all serde defaults, no schema
  bump). A role changes waits, parent and pause only of plans it owns;
  each change is attributed `role:<slug>` and messaged to the plan's
  orchestrator. `sambl role claim --plan <run>` from a role raises a
  `role-claim` approval brief; the user's claim applies at once.
- **Proposed plans.** A role's plan records `proposed_by`, starts at the
  workspace's Autonomy default, and takes stages only from that role and
  only as proposed stages, which `auto_accept_stages` decides on. A role
  never creates a subplan or adds stages to a plan it did not propose.
- **Subscriptions** become daemon messages (`plan_created`,
  `plan_landed`, `plan_archived`, `check_failed`, `brief_escalated`,
  `role_daily`) batched like any message; `daily:HH:MM` is local time,
  once a day, first on the day after the role is first seen. The
  Coordinator's defaults are now `plan-landed`,
  `check-failed:after-landing`, `brief-escalated` and `daily:08:00`.
  `check-host-down` and `paths-landed` are accepted but nothing emits
  them yet.
- **Escalation.** A role message not handed to the role within
  `brief_escalation_minutes` after the role's batch window, and the
  waiting messages of a role that cannot start, go to the user as a
  `role-escalation` brief (kept in memory which went, so a restart may
  ask again). Over-budget escalation comes with budgets.

Stage "Release train" of plan run-271546 (2026-11-05), section 10:

- **Daemon** `packages/daemon/src/release.rs`. Repos are those of the
  workspace's plan branches and every `RunLanded` (so archived plans,
  whose branch records are dropped, still count). The maintenance thread
  reads both tips from ref files every 10 s and recomputes a repo when
  they moved or a landing, a finished check or a push was journaled;
  Git runs off the lock. `ReleaseStatus` computes at once (`--fetch`, the
  user's only, fetches `origin <base>` first).
- **Commands**: `ReleaseStatus`, `ReleasePropose` (allowed to roles: a
  brief for the user) and `ReleasePush` (only as the Push action of an
  open `release` brief, answered by the user; refused on its own, from an
  agent or a role, and stepwise under the Git operations lock like a
  landing). Event `ReleasePushed { workspace_id, repo, base_branch, from,
  to, plans, by, at }` (serde defaults; no table and no schema bump:
  `Journal::release_pushes` reads it by kind). Snapshot `releases`.
- **Messages to the Coordinator**: `release_pushed`,
  `release_push_failed` (tips moved or the push failed; a failure also
  raises a `release-failed` brief for the user), `release_declined` (Not
  yet), and `check_failed` with `pushed` for pushed work. The daily
  summary lists repos with landed work not pushed.
- **CLI**: `sambl release status [--repo <rel>] [--fetch] [--json]`,
  `sambl release propose [--repo <rel>] [--json]`. The Coordinator's
  built-in charter covers when to propose (Coordinators already created
  keep the charter they were created with: `sambl role edit
  --charter-file`).

Stage "UI: Roles in the sidebar, the role page, the release train" of
plan run-271546 (2026-11-05), section 8 and the UI of section 10:

- **Sidebar and Overview**: a Roles group per workspace (name, asleep or
  awake, open briefs, waiting messages, last action); a plan row shows its
  owner only when a role other than the Coordinator claimed it.
- **Role page**: charter (editable), the state file rendered (Facts with
  verified-age chips and stale marks, Decisions, Open items) with edit,
  history with diffs and revert; the log of messages in and out (routed
  ones say "routed to Coordinator", as the sender's plan does) with the
  role's definition changes, saves and release pushes; subscriptions;
  permissions; the pane while awake. Awake role panes show in Terminals
  in a Roles group. Budget meters wait for budgets (section 6); the page
  shows the limits only.
- **Release train** (a tab of the Coordinator's page, where the spec
  extends section 8): per repo the unpushed landed plans and commits,
  what a push triggers (production deploys and migrations highlighted),
  each plan's after-landing check, the last push, and Propose release,
  which raises the release brief; the brief renders there and in Needs
  you with Push / Not yet. `ReleasePushed` shows in the Coordinator's log.
- **Needs you**: role briefs and items are role cards named after the
  role, sharing the list (and its order by urgency) with plan cards.
- **Wire**: snapshot roles carry `run_id` (filled when served, never
  journaled), so clients find a role's pane, outbox and briefs.

Stage "Docs, end-to-end check and ADR status" of plan run-271546
(2026-11-05): `packages/ui/scripts/verify-roles-e2e.mjs` runs the whole
path against an isolated daemon with fake agents: a plan lands, the
Coordinator wakes with the `plan_landed` batch, an agent's message for an
archived plan's orchestrator is routed to it, and a release brief for a
repo with a bare `origin` is refused after main moved, refused as an
agent's answer and pushed on the user's Push (`ReleasePushed`).

### Where the build differs from the decision

- **The state file** lives under the daemon's data folder
  (`<data>/journals/roles/<workspace folder>/<slug>.md`), not
  `<data>/roles/...`; `sambl role show` prints the path.
- **Idle sleep** is a per-role `idle_minutes` (default 2), not a fixed
  short time.
- **`role wake` and `role sleep`** are not separate verbs: `sambl pane
  wake` on a role pane wakes it fresh, and a role sleeps on its own after
  `idle_minutes`. **`role propose`** (step 4) is not built.
- **Loop-guard holds** raise a `role-loop` attention item, not yet a
  brief with the held message.
- **Path claims** (section 2, `paths-landed`) and **budgets** (section 6)
  are accepted in a role's definition but not acted on; over-budget
  escalation waits for budgets.
- **The release train** (section 10) was added by this plan; the
  Coordinator's charter and its subscriptions grew with it, and a failing
  after-landing check of pushed work reaches it whatever it subscribed to.

## Amendment (2026-11-15): an always-awake Coordinator

Decided by the user on 2026-11-15 (brief-297811), built in plan
run-297866. The decision text above stays as it was; where this section
differs, this section holds.

**Why.** A Coordinator that sleeps after 2 idle minutes and wakes at most
every 5 minutes is slow to answer and has no terminal to look at: the user
chats with it in its pane, and every wake re-reads its brief. One live pane
per workspace answers at once and is its role page.

**What changes.**

- A role setting `keep_awake` (`sambl role edit --keep-awake on|off`): on
  for the Coordinator, off for other roles by default. Roles journaled
  before it have none, which means on for `role:coordinator` and off for
  any other role; the journal fills it in when it reads a role, so old
  journals need no migration.
- A keep-awake role pane is started fresh (the normal wake brief: charter,
  state file, the user's edits since its last wake, waiting messages) once
  the daemon serves after startup (never inline before it serves), when a
  workspace gets its Coordinator, when `keep_awake` is switched on, and
  after its agent exits or crashes, with a backoff of 10 s, 1 min and
  5 min. After 3 failed starts in a row (an error, or an agent gone within
  a minute) it raises `role-wake-failed` and stops until the user wakes
  it (`sambl pane wake`) or edits the role. A workspace whose plans and
  sessions are all archived keeps no pane awake.
- It never sleeps for `idle_minutes` or the global idle sleep, and
  messages to it are typed into its live pane at once by the pane queue
  (no batch window). The loop guard, escalation and allowlist are
  unchanged. With `keep_awake` off it sleeps by the idle rule again.
- **Refreshes keep the context small.** At `refresh_at` each day (local
  time, default 04:00), once its conversation reached `refresh_tokens`
  (default 100 000) and after `refresh_turns` turns of unknown size
  (default 40) the pane is replaced by a fresh conversation: its state
  file is read back first, then it gets a new wake brief. Only while it
  sits idle at an empty input box with nothing held and no turn running;
  else at the next idle moment. The state file stays its memory, so the
  prompts tell it to keep the file current at every turn end.
- **Conversation size, turns as a backstop** (decided 2026-11-21,
  brief-311854; built in plan run-311941). Turns only roughly measure a
  conversation: a turn that reads long sambl output fills more than a
  quick reply. So the Stop hook (`sambl agent waiting`, outside the
  daemon) reads the size from the Claude Code transcript: the usage of
  its newest main-chain assistant entry (input, cache creation, cache
  read and output tokens), and reports it as `AgentWaiting.context_tokens`.
  A turn that reports a size only updates the pane's size; a turn that
  reports none (omp has no such hook, or the transcript could not be
  read) counts towards `refresh_turns`. Both are kept in memory per
  conversation and start from nothing at each start or refresh, like the
  turn count before. `sambl role edit --refresh-tokens <n>` (30 000 to
  10 000 000: a fresh conversation starts near 20k) sets the size; roles journaled before it get the default.
- **Budget.** Each start and refresh is a `RoleWoke` with a reason
  (`started`, `restarted-after-exit`, `daily-refresh`, `size-refresh`,
  `turn-refresh`, `user-wake`) and counts against `budget_wakes` of its local day. With
  the day's wakes used up a refresh is skipped (the pane stays as it is)
  and an exit is not restarted until the next day or a user wake, with a
  `role-wake-failed` item saying so.
- **Waking plans.** A role's message to the orchestrator or a stage of a
  live plan wakes that pane like any message; the Coordinator's charter
  says so. Messages for archived plans still go to the Coordinator.

**UI: the role page is its terminal** (replaces the page layout of
section 8; built in plan run-297866, stage "UI: terminal-first role page,
details in a drawer").

- While the role's pane is live, its terminal fills the main area of the
  role page like a step or session terminal: the same terminal component,
  focused when the page opens, typing goes to the agent. Above it one
  compact header row: the role's glyph, name, state (Awake, Starting,
  Refreshing, Asleep, Wake failed), what it waits on (open briefs, a click
  opens them in the drawer; queued messages) and Details.
- Details opens a right-side drawer, closed by default and its open tab
  remembered per role, with the former page content unchanged in
  behaviour: Charter (with the Keep awake on/off setting next to it, and
  Message), State file (edit, history and revert), Subscriptions,
  Permissions, Log (open briefs on top) and, for the Coordinator, Release
  train (Propose release; the release brief's Push / Not yet answer the
  brief, nothing else pushes). Role briefs keep showing in Needs you.
- Without a live pane the terminal area says why: a keep-awake role
  starting or refreshing shows a quiet placeholder ("Starting the
  Coordinator…") until its pane is live; a sleeping role shows "Asleep,
  woke <time>" with Wake (`pane-wake`); a `role-wake-failed` item shows
  its text with Wake.
- The sidebar's Roles group and the Roles group of Terminals stay as they
  were: awake means the pane is live.
- What the user types into a role's terminal is the user's input, not a
  command of the role: the permission check of section 5 reads the
  `agent_id` of session input, resize, tail and kill as the agent acted
  on, and only the role pane's own agent header makes them the role's.

**Cost.** One Claude Code pane per workspace with live plans, about
0.3-0.5 GB of RAM each, plus the tokens of the refresh briefs (at most
`budget_wakes` a day). Other roles keep sleeping by default, so their RAM
is spent only while they work.

**Not changed.** Roles still route and decide while plans do the work;
a role pane has no writable checkout and never commits, merges, lands or
pushes.
(Since the 2026-11-21 amendment below a role may land; it still never
commits or pushes.)

## Amendment (2026-11-21): roles run every Sambl command

Decided by the user on 2026-11-21, built in plan run-307704 (stage
"Roles run every Sambl command"). Where this section differs from the
decision text and the amendments above, this section holds.

**Why.** The allowlist of section 5 kept work from moving: a role could
not start a plan, and a plan a role created with no stages had no
orchestrator and never started. This plan itself sat unstarted for two
days because of it.

**What changes.**

- **Permissions.** A standing role (the Coordinator and every
  `role:<slug>` pane) runs every Sambl command: plan create, start, add,
  edit (stages too), accept, update, archive, pause `--stop-workers`,
  land, settings; stage, worker and session commands; settings; workspace
  knowledge (every verb); `check run`; `release status --fetch`; the rest.
  What every agent is refused stays refused (answering a release brief,
  creating roles), and the ownership rule (a role orders, waits and
  pauses only plans it owns) is unchanged.
- **Refused: pushing.** `sambl release push` (and a raw `release-push`
  command, or any path that would run `git push` to production) is
  refused for a role, early by the CLI with a clear message and by the
  daemon (`role_command_refusal`), because a push runs production deploys
  and migrations. Only the user's Push answer to a release brief pushes;
  a role proposes one (`sambl release propose`).
- **No writable checkout.** Unchanged: a role pane gets no worktree, runs
  in its own folder and changes code through plans.
- **Attribution.** Every change from a role pane is attributed to
  `role:<slug>` and told to the affected plan's orchestrator
  (`plan_changed_by_role`), for the newly allowed commands too: stage
  adds, edits, accepts, moves, removals and status changes, landing,
  archiving, plan settings, worker and attempt commands. A role's stage
  is `proposed_by: agent`, never the user's.
- **Starting plans.** `sambl plan start --run <id> [--request '...']`
  (new command `RunStart`) launches the plan's orchestrator (or wakes it)
  and tells it who started the plan and what to plan, so a plan with no
  stages gets them planned; the user can start a plan from the CLI the
  same way.
- **Prompts.** The role context prompt and the Coordinator's built-in
  charter say: every command is allowed, Sambl attributes each change and
  tells the plan's orchestrator, never push without the user's Push
  answer, no writable checkout. A Coordinator still holding the previous
  built-in charter gets the new one.

**Not changed.** The loop guard, wakes, keep-awake, budgets and the
release train's Push brief. The Coordinator's charter still asks the
user before a push or release, a plan that is not an obvious follow-up,
long pauses, archiving, anything costly and charter changes.

## Amendment (2026-11-21): role knowledge work, releasing a closed plan's knowledge

Built in plan run-307704 (stage "Knowledge from a role pane"). Details in
docs/subplans-and-workspace-knowledge.md ("Knowledge write flow",
"Releasing a closed plan's knowledge").

**Role knowledge work.** A role pane's `SAMBL_RUN_ID` is
`role-<slug>-<hash>`, no plan, so knowledge commands from it failed with
"unknown run" unless `--run <plan>` was passed. Now every knowledge verb
works from a role pane without `--run`, and the daemon attributes it to the
role: a new author kind `role` with `role_id: "role:<slug>"`, shown as
`role:coordinator` (proposals, accepts, rejects, verifies, flags and the
closer of a knowledge review: "Closed ... by role:coordinator", never "by
an agent"). A role's proposal is workspace-wide in its role's workspace
(`--run <plan>` makes it from that plan's checkout, `--plan <run>` scopes
it to any plan of the workspace); it reads like the user (every plan's
scoped entries); `review` without `--run` takes the workspace's open
review; `show kp-<id>` shows proposals from any pane. A role accepts or
rejects proposals of its workspace except its own (those need the user),
and accepts a scope change only for a closed plan.

**Release rule.** `sambl workspace knowledge release <kn-id>... --reason
<r> [--retire]` makes an entry scoped to a plan, or pending its landing,
workspace-wide once that plan is closed (every stage done, archived,
landed or discarded); an open plan's is refused with its state. The user,
any role of the workspace and the orchestrator of that plan or a plan
above it may; workers may not. Who, when and why are journaled on the
entry (`released`), shown by `show` and named in the knowledge digest.

**Close trigger.** A plan that closes without landing (archived unlanded,
its branch deleted unlanded, a session discarded) no longer has its scoped
and pending-landing knowledge retired silently: the Coordinator gets a
`knowledge_orphaned` message listing each entry with the commands to
release or retire it (one digest for the plans closed within 3 minutes,
run-311959), and the entries stay hidden from other plans until it
decides. Its daily wake also lists plans done but unlanded for 24 hours
that hold such entries, and entries still undecided. Undecided after 7
days (`KNOWLEDGE_RELEASE_WAIT_DAYS`), each is retired as the close would have retired it (or the version it replaced
comes back), with a reason saying nobody decided; it stays listed with
`show --all` and a release still brings it back. Landed plans keep their
landing review and `on_land: retire` entries.

## Amendment (2026-11-21): a Coordinator that works like the user's orchestrator

Status: built in plan run-311959 (design 2026-11-21, build 2026-11-21 to
2026-11-22). The user approved the charter changes, the memory folder
(part 3) and both production parts (part 5) in brief-316917 on
2026-11-22. Parts 1 to 5 and charter v2 are built; see each part and
"Where the build differs" below. Detail, risks, tests and stages:
`docs/coordinator-like-orchestrator.md`. The decision text above stays
as it was; where this section differs, this section holds.

**Why.** The user asked (2026-11-21) that the Coordinator work like the
plan orchestrator he talks to every day: it hears his decisions, keeps
memory with no cap, routes work, and runs production checks and
releases on his go. Today it hears only its subscriptions and messages,
its state file is capped at 8 KiB with facts that go stale after 7 days
(his standing rules included), and its charter forbids all production
work.

**Builds on.** run-297866 (keep-awake, terminal-first role page),
run-311941 (refresh on conversation size), run-307704 (roles run every
Sambl command except push; knowledge from role panes; release of a
closed plan's scoped knowledge). run-311927 (state cap 32 KiB) is
replaced by part 3.

**What changes.**

1. **Direct chat.** The Coordinator is the user's main chat: its role
   page terminal on the desktop and, new, the first target of the
   phone's Chat tab (`message-send` from `user` to `role:coordinator`).
   Its charter says to save every decision into the state file and run
   `sambl role save` before answering. A refresh brief carries the last
   exchanges with the user (about 4 KB from the old transcript), so a
   daily or size refresh does not cut a conversation. Chat and the
   carried-over conversation built in plan run-311959 (stage "Direct
   chat", 2026-11-22): the Chat tab opens on the Coordinator (Back shows
   the conversation list of plan run-200960; a
   conversation picked there still wins), lists one per workspace with a
   plan or session on the list and feeds it by the role's run ID; the
   block is also added after a restart, and the state file of an agent
   that exits is read back when the exit is noticed (no Stop hook runs).
   The save-at-once charter line comes with the charter stage.
2. **Decision capture.** New event `DecisionRecorded { id: dec-<seq>,
   workspace_id, run_id, kind: rule|priority|promise|decision, text,
   quote, source, origin: brief-answer|agent|user, by, adds_to, at }`
   (serde defaults, read by kind, no schema bump). The daemon records
   every brief answered by the user or a paired device, except
   permission, credentials, login, attention-item and release briefs; an
   agent's answer is never the user's decision. Any agent records what
   the user tells it in chat with `sambl decision record --kind ...
   --text ... [--quote ...] [--source <brief|message id>]` (one sentence
   in every agent's context). Each record reaches the workspace's
   Coordinator as a `user_decision` message whatever it subscribes to,
   not urgent; the Coordinator's own briefs are recorded but not sent
   back to it. Dedupe: one per brief; a record with an already recorded
   source is kept as `adds_to`; else the same source and kind, or the
   same normalized text and kind, within 30 days is "already recorded".
   `sambl decision list` reads them. The daemon does not read terminal
   chat itself. Built in plan run-311959 (stage "Decision capture",
   2026-11-21); also not recorded: timeouts and dismissed defaults,
   answers with no choice, checked item or text; a free text that looks
   like a secret is left out of the record; the Coordinator's own
   `decision record` is journaled, not sent; other roles get the
   sentence, the Coordinator does not.
3. **Lasting memory.** The state file gets an optional first section
   `## Rules and promises`: items `rule ·`, `priority ·` or `promise ·`
   with `since:`, optional `source:` and `due:`; never stale; changeable,
   but a save that changes or drops one must append a dated Decision
   saying why. `ROLE_STATE_MAX` counts Facts and Open items only; Rules
   and promises have no cap (a hint above 16 KiB). Decisions keep their
   append-only rule but past 60 live entries the oldest move to an
   append-only archive (`RoleDecisionsArchived`) at the next wake, shown
   by `sambl role state --decisions` and the History tab; nothing is
   dropped. Sharing the Claude Code auto-memory folder of the workspace
   (role setting `memory_dir`, Claude's `autoMemoryDirectory` through
   `--settings`) is the user's decision; the state file stays the source
   of truth for rules, and rules every agent must follow go into
   workspace knowledge. Built in plan run-311959 (stage "Lasting memory",
   2026-11-21), but the memory folder: an archive leaves the newest 40
   live Decisions and a daemon-owned first item counting the archived
   ones; the first wake of a role without the section says once to move
   rules, priorities and promises there; the daily wake lists overdue
   promises.
4. **Knowledge.** As run-307704 builds it, plus: when a plan is archived
   without landing with plan-scoped or pending-landing entries, the
   Coordinator gets a `knowledge_orphaned` message (one digest for
   many), and the daily wake lists done-but-unlanded plans holding such
   entries. The Coordinator releases what holds on the base, retires the
   rest, and asks the user when unsure; release is offered, never
   automatic.
5. **Production, only with the user's separate yes.** Per-workspace
   production config, edited by the user only: each repo's release
   branch and order, and named commands `--when
   read|pre-push|deploy|post-push`. `sambl prod check run <name>` runs a
   named read command as a daemon job for the user, roles and
   orchestrators, never workers, never an ad-hoc command.
   `sambl release propose --repo <rel> --sha <sha>` raises a release of
   pinned SHAs; on the user's Push the daemon checks fast-forward
   against `origin/<release-branch>`, runs pre-push checks, pushes
   `<sha>:refs/heads/<release-branch>` per repo in order (never `+` or
   `--force`), runs the deploy and post-push commands, stops at the
   first failure and reports. Audit: `ProdCommandRan` and
   `ReleasePushed` with `target_branch` and `brief_id`, `sambl prod log`
   and a Production tab. A Claude Code role pane gets `--settings` deny
   rules for `git push` and `--force` as defense in depth, not a
   sandbox. The user approved both production parts in brief-316917
   (2026-11-22; brief-312001 expired unanswered). Built in plan
   run-311959 (stage "Production on the user's go", 2026-11-22); where
   the build differs:
   - Config edits are refused from any agent by the command's issuer and
     the CLI's agent header, and never over the remote listener (desk
     only). A command holding what the knowledge secret scan reads as a
     credential is refused too.
   - A command with `--repo` runs in that repo's step of a release;
     without it in the workspace root, and a release-wide pre-push command
     runs before the first repo, deploy and post-push ones after the last.
   - A release by SHA is proposed by the user, the Coordinator (other
     roles not) or the orchestrator of a release plan, which is a plan
     whose testing layer is the `release` preset's. Its brief is kind
     `release`, so every guard of the release train applies: only the
     user answers it, `ReleasePushSha` on its own is refused, a role's
     pane is refused it. The propose fetches each release branch and is
     refused when a SHA is not a fast-forward or already there.
   - On Push the fast-forward is checked again after a fresh fetch; a
     remote at the SHA already counts as a failure (nothing pushed,
     stop). The push argument is built by one function that refuses
     anything but a full SHA and a plain branch name.
   - A stop withdraws the brief, tells the Coordinator
     (`release_push_failed`) and raises a `release-failed` brief for the
     user listing what was and was not done; success tells the
     Coordinator (`release_pushed`).
   - What agents see of a run is the log's last 4000 characters with
     each line the knowledge secret scan flags replaced; the log under
     `<data>/prod-logs/` has all of it. The journal holds the log's path,
     never the output.
   - The deny rules are `Bash(git push *)`, `Bash(git * push *)`,
     `Bash(* push -f*)` and `Bash(* --force*)`, in the role's
     `claude-settings.json` beside `autoMemoryDirectory`, merged into the
     pane's one `--settings`. Claude Code 2.1.283 applies a deny rule to
     every subcommand of a compound command (`cd x && git push`,
     `$(...)`, a loop body) and a space before `*` is a word boundary;
     its docs say a rule covers the usual invocation, not the program:
     `sh -c '...'`, a script or an alias pass. omp panes have no such
     setting.
   - The charter's production block is part of charter v2 (below).

**Charter.** The new lines are in the design doc ("Charter changes").
Coordinators whose charter still equals an older built-in text get the
new one; an edited charter is kept and the user is offered the new
lines in a brief. Section 5's "never lands or pushes" follows run-307704
(every command but push); "never edits code, commits or merges" stays,
and pushing happens only as the user's Push answer, now also by SHA.
Built in plan run-311959 (stage "Charter v2", 2026-11-22) with the lines
as approved in brief-316917 (no note), the production block included.

**Where the build differs** (charter v2 and the amendment as a whole):
- The approved first-paragraph sentence replaces only the end of the
  last sentence: "It may run every Sambl command (...), but it has no
  writable checkout." stays in front of "It never edits code, commits or
  merges; code changes go through plans. It never pushes except as
  below."
- The decisions line is the first item under "It owns", the knowledge
  line follows "Knowledge reviews after landing", and the Production
  block (dated 2026-11-22) stands between "It owns" and "It asks the
  user".
- The state file sentence also carries the shared memory guards of
  part 3 (the state file wins for rules, promises and decisions; a rule
  every agent must follow goes into workspace knowledge; never delete
  another agent's memory file without the user), until then only in the
  wake brief's "Shared memory" section.
- Charter v2 is about 4.8 KB: the charter cap (`ROLE_CHARTER_MAX`, section
  1) is 8 KiB, was 4 KiB.
- Three older built-in texts count as never edited (2026-11-05 with the
  release train, 2026-11-18 with keep-awake, 2026-11-21 with every
  command), compared ignoring whitespace and line ends. The 2026-11-05
  one was missing before: Coordinators created between 2026-11-05 and
  2026-11-18 counted as edited and never got the 2026-11-21 text.
- The brief for an edited charter (kind `role-charter`, to the user) lists
  only the charter v2 lines the user's charter lacks. Apply replaces the
  whole charter with charter v2, so the user's own edits go (there is no
  merge); Keep mine is final for that built-in text. A charter the user
  edited from charter v2 itself is never offered anything.
- The Coordinator's system context says each new duty in one sentence
  (save decisions at once, knowledge rights, production on the user's
  go); other roles' context is unchanged.
- A live keep-awake pane keeps the charter it started with until its
  next fresh conversation (daily or size refresh, restart).
- E2E: `packages/ui/scripts/verify-coordinator-memory-e2e.mjs` (isolated
  daemon, fake agents: a brief answer and an orchestrator's `decision
  record` reach the Coordinator as `user_decision`, once; a Rules and
  promises save; `knowledge_orphaned` after an unlanded archive; charter
  v2; the Coordinator's one merged `--settings`) with a real-Claude mode
  (`--real-claude`: the merged `--settings`, the Stop hook,
  `git push` and `cd x && git push` held by the deny rules or refused
  under the charter), run in
  the plan's final verification.

**Not changed.** A role pane has no writable checkout; code changes go
through plans. Workers never touch production. Never `--force`, never
rotating secrets; money, credentials and deletes need the user.
