# Subplans, workspace display names and workspace knowledge

Status: subplans (a) implemented in the backend and CLI (wire, journal, daemon
gating, `plan create --parent`, `plan edit`, tree `plan list`), the UI (sidebar
tree with group progress, waiting state and New subplan; Home parent cards;
Plan header family line and `Parent › Child` crumb; Plan settings Parent plan
and Wait for fields) and the orchestrator context (a "Plan family" block with
parent, siblings, subplans and waits, plus the subplan rules). Workspace rename
(b) is implemented: `WorkspaceSettings.display_name`, the `workspace-rename`
command, `sambl workspace rename|show`, `workspace_name` in `plan list`, and
in the UI the workspace row's Rename, Settings' Workspace name field, the
palette's "Rename workspace…" and display-name labels (sidebar, Home, crumb,
Settings). Duplicate names are allowed (the folder path stays in the
tooltip). `RunCreate.workspace_name` names a new workspace only (an
existing one is never renamed by `run-create` or `sambl up`); `sambl up
--name` titles the plan and names a new workspace, and `up` now honours
`SAMBL_DAEMON_URL` (and `SAMBL_OMP_BIN` for its agent binary) like the other
verbs. The UI's CreateWorkspace Name sends `workspace_name`; plans are renamed
from the Plan header (pencil) or Plan settings' "Plan name" field via
`run-edit`, empty titles refused with the reason shown; the palette has "New
subplan…" for the current top-level plan. The orchestrator's
"Workspace:" line is implemented (`PlanContext.workspace`).
Knowledge (c) is implemented: wire types, events and commands; journal
tables `knowledge`/`knowledge_proposals` (schema 3); `daemon/src/knowledge.rs`
(validation, secret scan, role resolution, propose/resolve/write/mark, the
`knowledge:<workspace>` attention item, `knowledge_proposed` notices, live
knowledge digests (`knowledge_digest.rs`), `render` with the size cap); injection into
orchestrator contexts, worker briefs (single- and multi-repo), reused
workers (entries written since launch) and ad-hoc agents; the orchestrator
prompt rules; `sambl workspace knowledge show|search|preview|propose|accept|reject|add|edit|retire|verify|flag`
and knowledge counts in `workspace show`; the UI's knowledge panel.
Deviation: every worker brief carries the one-line propose instruction,
also in a workspace without knowledge, since that is where knowledge has to
start; the knowledge block itself only appears once an entry is active.
Verification: `packages/ui/scripts/verify-subplans.mjs` (demo mode); end to
end against an isolated daemon, `packages/ui/scripts/verify-subplans-knowledge-e2e.mjs`,
and for existing flat plans in a real journal (read-only), `verify-flat-journal.mjs`,
which write results and screenshots to `docs/verification/` (or `VERIFY_OUT`).
Reviewed against 384a8f3 (`sambl/plan/run-29657`). Line numbers below refer to
that commit.
Date: 2026-09-28
Keeping knowledge in step with the base branch (origins, anchors, the landing
review) was added on 2026-09-30; see
[Knowledge and the base branch](#knowledge-and-the-base-branch).

Three features, decided by the user:

- **(a) Subplans** = grouping plus gating. A plan can have a parent plan
  (`Acme Admin` > `A`, `B`, `C`). A child plan can wait for a sibling plan
  to finish before its stages start. The parent shows the combined progress of
  its children.
- **(b) Workspace rename** = display name only. The folder on disk, the
  workspace id and every plan's `root` stay unchanged.
- **(c) Workspace knowledge**: per-workspace operational knowledge that agents
  discover (how to start the local stack, run unit and e2e tests, take
  screenshots, known environment gaps, branching/worktree rules), injected into
  every orchestrator and worker session in that workspace so later plans do
  not rediscover it. Motivating case: in the acme-booking workspace several workers
  each rediscovered the Docker restart, `local-dev/dev.cjs`, the ports, the
  headless Karma command and the screenshot setup.

Contents: [Code map](#code-map-what-exists-today) ·
[Data model](#data-model) · [Persistence and migration](#persistence-and-migration) ·
[Nesting and cycle rules](#nesting-depth-and-cycle-rules) ·
[Gating](#gating-waits-start_policy-pause-archive-and-restore) ·
[Aggregated progress](#aggregated-progress) ·
[Knowledge write flow](#knowledge-write-flow) ·
[Knowledge injection](#knowledge-injection) ·
[Knowledge and the base branch](#knowledge-and-the-base-branch) · [Secrets](#secrets-policy) ·
[CLI](#cli-surface) · [Protocol and snapshot](#protocol-and-snapshot-changes) ·
[UI](#ui-changes) · [Orchestrator context](#orchestrator-context-changes) ·
[Implementation stages](#implementation-file-by-file-per-stage) ·
[Tests](#tests-to-add) · [Open questions](#open-questions)

## Code map: what exists today

| Area | Where | Relevant today |
|---|---|---|
| Wire types | `packages/wire/src/lib.rs` | `Run` (583) has `id, title, status, pipeline, root, archived, settings, paused*, base_branches, branches, workspace_repos`; no parent or dependency. `Workspace` (1336) is only `{id, archived}`. `WorkspaceSettings` (214) is keyed by `workspace_key` (≈237: `root:<lowercased />-separated root>` or `run:<id>`) and holds base branches and disk settings. `Snapshot` (1317). `Event` (818) and `Command` (1025); `RunCreate { name, root, base_branches }` (1194). |
| Schema / TS | `packages/wire/src/bin/emit_schema.rs` → `packages/wire/schema/*.schema.json` → `packages/ui/scripts/gen-wire.mjs` → `packages/ui/src/wire/*.ts` | Every wire change regenerates both. |
| Journal | `packages/journal/src/lib.rs` | SQLite: append-only `events` plus projection tables created with `CREATE TABLE IF NOT EXISTS` in `open` (28) and `open_in_memory` (108); `rebuild_projections` (131) replays all events; `schema_version` is `2`. `project` (567) applies one event; `patch_run` (1019) read-modify-writes a `Run`; `event_kind` (1043) names events. `WorkspaceSettingsChanged` is stored in `settings` under `workspace:<id>` (657). `workspace_settings` (474), `snapshot` (484). |
| Daemon commands | `packages/daemon/src/lib.rs` `Daemon::execute` (872) | `RunCreate` (1746: validates root, title defaults to the folder basename, bases for a *new* workspace only), `RunSetArchived` (1830: archive is navigation-only, plus `sweep_merged_worktrees`), `WorkspaceSetArchived` (1845), `RunSetSettings` (1973: delivers a granularity change to a live orchestrator with `submit_prompt`, reconciles on `Auto`), `RunSetPaused` (2023: journals a daemon notice `MessageCreated { from: "daemon" }` and `deliver_message`s it), `PlanAcceptProposed` (1684), `PlanUpdateStage` (1144: manual Start / Retry, refused while paused), `WorkerDone` (1427: ends with `reconcile_all_runnable_stages`, 1629). `set_disk_settings` in `disk.rs` (1285) is the model for workspace-setting commands. |
| Scheduling | `lib.rs` | `reconcile_runnable_stage` (5655) returns early for `paused` or `StartPolicy::Manual`, re-dispatches waiting attempts, then loops `next_runnable_stage` (5074) up to `MAX_PARALLEL_STAGES`. `reconcile_all_runnable_stages` (5642). `dispatch_stage` (5501). Archived plans are **not** skipped today. `Run.status` is always `Running`; "done" is derived by the UI only (`plan-status.ts` says so). |
| Prompts | `lib.rs` | `ORCHESTRATOR_SYSTEM_PROMPT` (252), `orchestrator_context_prompt(run_id, title, workspace_root, settings)` (267), `agent_context_prompt` (330) for ad-hoc agents, `agent_cli_argv` (340) puts the context into `--system-prompt` / `--append-system-prompt`. `spawn_session` (4561) builds the context at ≈4606 for non-resumed orchestrators/agents. `worker_brief(attempt, stage)` (5439) is the worker's first prompt, passed **as a CLI argument** (≈5598) and rebuilt on restart in `recover_after_restart` (570); `multi_repo_brief` in `multirepo.rs` (772). `reuse_worker` (5369) types a follow-up prompt into a retained worker. `live_orchestrator(run_id)` (4199), `deliver_message` (4291). |
| CLI | `packages/cli/src/main.rs` | Usage (10–58). `cmd_up` (151): `--name` becomes the **plan title** of the run it creates; the workspace has no name of its own. `cmd_plan` (802): `plan edit` always requires `--stage`. `cmd_plan_list` (1167) → `plan_rows` (1356) / `format_plan_rows` (1400), flat. `cmd_plan_create` (1184). `cmd_workspace` (1035) only knows `base`. `workspace_id_for_root` (1162). `cmd_worker` (535) reads `SAMBL_RUN_ID/AGENT_ID/ATTEMPT_ID`. |
| UI | `packages/ui/src` | `runs-model.ts`: `RunSummary`, `workspaceKey`, `groupRunsByWorkspace`, **`workspaceLabel(root, fallback)` (92) = folder basename** (used by `Sidebar.tsx` 228/344, `Home.tsx` 50, `SettingsModal.tsx` 66, `TopBar.tsx` 69). `plan-status.ts` `planStatus` (46) is the one status/progress derivation. `store.ts` `applySnapshot` (580) maps wire runs to `RunSummary` (≈668); actions `createRun` (1195), `archivePlan`, `archiveWorkspace` (768), `setPlanSettings` (778); `usePlanStatus` (1228). `Sidebar.tsx`: flat `planRow` (≈135) per workspace group (≈225), `PlanItemBody` (46). `Home.tsx` `PlanCard` (112). `PlanSettingsPanel.tsx` (182). |

Two facts shape the design:

1. **The workspace "name" does not exist yet.** `sambl up --name` names the
   first plan; every surface shows the folder basename. (b) therefore adds a
   name rather than changing one.
2. **Prompts travel through argv.** Worker briefs and orchestrator system
   prompts are command-line arguments. Windows limits a command line to 32,767
   UTF-16 units, so injected knowledge needs a hard size cap.

## Data model

All new fields are optional or defaulted (`#[serde(default)]`), following the
wire rule "additive changes only".

### Plans (in `packages/wire/src/lib.rs`)

```rust
pub struct Run {
    // ...existing fields...
    /// Parent plan in the same workspace. `None` = top-level plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<RunId>,
    /// Sibling plans this plan waits for before any of its stages start.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waits: Vec<PlanWait>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanWait {
    /// The sibling plan waited for.
    pub run_id: RunId,
    #[serde(default)]
    pub until: WaitUntil,
    /// Set once the condition held (epoch ms). Latched: the plan never waits
    /// again for this entry, even if the sibling later gets new stages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released_at: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum WaitUntil {
    /// Every approved stage of the sibling is done or skipped (see Gating).
    #[default]
    Done,
    /// Done, and every plan branch of the sibling has landed.
    Landed,
}

/// Max plans one plan may wait for.
pub const MAX_PLAN_WAITS: usize = 4;
```

- **Parent run id**: `Run.parent`. Children are derived (`runs.filter(parent ==
  id)`); no child list is stored, so there is one source of truth.
- **Plan-level wait-for**: `Run.waits`, a list so "C waits for A and B" is
  expressible; the CLI and UI make the single-sibling case the easy one.
- `Run.status` stays unused. Nothing here writes it.

### Workspace display name

```rust
pub struct WorkspaceSettings {
    // ...existing fields...
    /// Display name. `None` = the root folder's basename (today's label).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}
```

It lives in `WorkspaceSettings`, not `Workspace`: settings already have one
record per workspace id, JSON payloads (no SQL column migration), the
read-modify-write pattern of `set_disk_settings`, and are in the snapshot as
`workspace_settings`. `Workspace` rows only exist for workspaces that were once
archived. The key stays `workspace_key(root, run_id)`, so renaming changes no
folder, id, root, plan branch or worktree path.

### Workspace knowledge

```rust
id!(KnowledgeId);          // "kn-<n>" (Daemon::fresh_id)
id!(KnowledgeProposalId);  // "kp-<n>"

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum KnowledgeSection {
    /// Install, bootstrap, services to restart (e.g. Docker).
    Setup,
    /// Starting the local stack: scripts, ports, URLs, seed users (no passwords).
    Run,
    /// Unit, integration and e2e commands, headless flags, known flaky suites.
    Test,
    /// Screenshot and visual-check setup.
    Screenshots,
    /// Known environment gaps and workarounds (missing tools, OS quirks).
    Environment,
    /// Branching and worktree rules, e.g. base each stage on the previous
    /// stage's tip branch.
    Git,
    /// How to split and order work in this workspace. Orchestrators only.
    Planning,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum KnowledgeRole { User, Orchestrator, Worker, Agent }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgeAuthor {
    pub role: KnowledgeRole,
    /// Agent that wrote it; `None` for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<AgentId>,
}

/// Where a piece of knowledge was discovered.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgeSource {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_id: Option<StageId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StaleMark {
    pub reason: String,
    pub at: String,
    pub by: KnowledgeAuthor,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum KnowledgeStatus { #[default] Active, Retired }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgeEntry {
    pub id: KnowledgeId,
    pub workspace_id: String,
    pub section: KnowledgeSection,
    /// One line, ≤ 100 chars.
    pub title: String,
    /// Markdown, ≤ 1,500 chars. Commands, paths, ports; never secret values.
    pub body: String,
    /// Workspace-relative files the entry depends on (`local-dev/dev.cjs`).
    /// A missing one marks the entry stale at injection time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// Multi-repo workspaces: repos the entry applies to; empty = all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<String>,
    pub status: KnowledgeStatus,
    /// Increments on every write; proposals to edit name the version they saw.
    pub version: u32,
    /// Last writer (the accepted proposal's author, or the user).
    pub author: KnowledgeAuthor,
    /// Who accepted the content (`None` for direct user writes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_by: Option<KnowledgeAuthor>,
    pub source: KnowledgeSource,
    pub created_at: String,
    pub updated_at: String,
    /// Last time someone confirmed it still works (write, accept or verify).
    pub verified_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale: Option<StaleMark>,
    /// Plan-scoped knowledge (see "Plan-scoped knowledge"); `None` =
    /// workspace-wide, as every entry written before scopes existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<KnowledgeScope>, // { run_id, on_land: retire | review (default) }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ProposalStatus { #[default] Pending, Accepted, Rejected, Superseded }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgeProposal {
    pub id: KnowledgeProposalId,
    pub workspace_id: String,
    /// `None` = a new entry; `Some` = replace this entry's content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<KnowledgeId>,
    /// The target's `version` when proposed; accept is refused if it moved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_version: Option<u32>,
    /// `true` = propose retiring the target instead of editing it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retire: bool,
    pub section: KnowledgeSection,
    pub title: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<String>,
    /// Why: what the proposer had to discover, and how it was verified.
    pub reason: String,
    pub author: KnowledgeAuthor,
    pub source: KnowledgeSource,
    pub proposed_at: String,
    pub status: ProposalStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<KnowledgeAuthor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution_note: Option<String>,
}
```

Limits (constants in `sambl-wire`, enforced by the daemon, mirrored by the UI):
`KNOWLEDGE_TITLE_MAX = 100`, `KNOWLEDGE_BODY_MAX = 1_500` chars,
no cap on active workspace-wide entries (the 60-entry cap was removed
2026-10-12; the lint's soft limits and the index keep large pools usable),
`KNOWLEDGE_PENDING_MAX = 30` pending proposals per workspace (proposing more is
refused with "resolve pending proposals first"), `KNOWLEDGE_STALE_DAYS = 30`.

## Persistence and migration

The journal is the only store; projections are rebuilt from it.

- **Existing plans need no migration.** `Run.parent`/`Run.waits` and
  `WorkspaceSettings.display_name` default when absent, exactly like
  `archived`, `settings`, `paused` and `branches` before them (see
  `journal` test `plan_settings_survive_replay_and_legacy_events_use_defaults`).
  An old `RunCreated` replays as a top-level plan with no waits; every
  existing workspace keeps its basename label until renamed.
- **New events update projections in `Journal::project`** via `patch_run`
  (`RunParentSet`, `RunWaitsSet`, `RunWaitReleased`, `RunRetitled`) or the
  settings row (`WorkspaceSettingsChanged` carries `display_name`, no new
  event).
- **Knowledge gets two projection tables**, added to the `CREATE TABLE IF NOT
  EXISTS` batch in `Journal::open` and to `open_in_memory`:
  `knowledge (id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL, payload TEXT NOT NULL)`
  and `knowledge_proposals (id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL, payload TEXT NOT NULL)`.
  Both join the table list in `rebuild_projections`. `schema_version` goes
  from `2` to `3`. An existing journal gets empty tables on open, which is
  correct because it has no knowledge events; no rebuild is needed.
- New readers `Journal::knowledge()` (all entries, retired included) and
  `Journal::knowledge_proposals(pending_only: bool)`; `Journal::snapshot` fills
  the new snapshot fields.
- **Downgrade** is unsupported once a new event kind is written. An older
  daemon's `rebuild_projections` would fail to parse it, the same as for every
  earlier event addition.
- Resolved proposals stay in the projection (for "who accepted what" in the
  UI's history) but only pending ones go into the snapshot.

## Nesting depth and cycle rules

**Max depth 2**: a top-level plan and its children. Children cannot have
children. Deeper nesting is not trivial in this code: `Sidebar.tsx` renders a
flat `planRow` list per workspace, `plan_rows`/`format_plan_rows` are flat,
`planStatus` is per plan, archive derivation and aggregation would become
recursive, and the orchestrator context would have to bound a tree.
`Run.parent` is a plain pointer, so raising the limit later needs no data
migration.

Validated by a new `Daemon::validate_plan_family(runs, run_id, parent, waits)`
against the **final** state of a `RunCreate` or `RunEdit`, so one edit can
move a plan and clear its waits together:

Parent rules:
1. The parent exists, is not the plan itself, and has the same
   `workspace_key` (legacy `run:<id>` plans can't nest).
2. The parent has no parent (depth), and the plan being moved has no children
   (a parent can't become a child).
3. The parent is not archived ("restore it first").
4. Parent cycles are impossible under rules 1–2. The check still walks the
   parent chain with a visited set, so a corrupt journal can't hang the
   daemon.

Wait rules:
1. Each target exists, is not the plan itself, and is a **sibling**: same
   `workspace_key` and same `parent` (two children of `Acme Admin`, or two
   top-level plans of one workspace). A plan can't wait for its parent or its
   child: the parent's progress includes the child, so that would deadlock.
2. At most `MAX_PLAN_WAITS`, no duplicates.
3. **No cycles** among siblings: DFS over `waits` edges including the
   proposed ones (`A→B→C→A` is refused, naming the cycle). Released waits
   still count as edges; the check is structural.
4. The target is not archived unless it is already finished (an archived,
   unfinished plan would never release the wait).
5. Moving a plan to another parent (or detaching it) is refused while it keeps
   waits that would no longer be siblings, and while siblings wait for it.
   The error lists them; the same `RunEdit` can clear them.

## Gating: waits, start_policy, pause, archive and restore

### When a wait holds

`Daemon::plan_finished(snapshot, run_id) -> bool`, a new function beside
`next_runnable_stage`:

- a plan with stages is finished when it has at least one **approved** stage,
  every approved stage is `Done` or `Skipped`, and no attempt of the run is
  `Created` or `Running`. Proposed (unapproved) stages don't count, matching
  `planStatus`. An empty plan is **not** finished, so a wait on a plan still
  being drafted doesn't release at once.
- a parent is finished when it is finished by the rule above, or has no stages
  of its own, **and** every child that is not itself archived is finished.

`WaitUntil::Landed` also requires every `PlanRepoBranch` in
`Run.branches` to have `landed`, and no attempt of the plan to have finished
after the latest `landed.at`.

A wait **releases once**. The daemon journals
`RunWaitReleased { run_id, wait_for, at }`, which sets `PlanWait.released_at`.
After that, new stages in the sibling don't re-block the plan. Only editing
`waits` resets the latch: a kept entry keeps its `released_at`, a new entry
starts unreleased.

`Daemon::plan_wait_reason(run) -> Option<String>`: `None` when every wait is
released, else e.g. `waits for plan "A" (run-11) to finish`.

### Where it is evaluated

- New `Daemon::release_plan_waits(&mut self) -> Result<Vec<u64>>`: for every
  run with unreleased waits whose condition now holds, append
  `RunWaitReleased`, post a daemon notice to that plan's orchestrator
  (`message_type: "plan_wait_released"`, same shape as the pause notice in
  `RunSetPaused`), and return the seqs.
- It runs **at the start of `reconcile_runnable_stage`, before the
  `paused || Manual` early return**, so the latch and notice happen whatever
  the start policy is. `reconcile_all_runnable_stages` calls it once, then
  visits runs.
- After the policy check, `reconcile_runnable_stage` returns without
  dispatching while `plan_wait_reason(run).is_some()`. **No attempt is
  created** for a plan-level wait (unlike base-branch or checkout waits), so
  `stage_waits`, the waiting-attempt redispatch loop and the attempt history
  stay unchanged.
- Triggers that can finish a sibling already reconcile, or must start to:
  - `WorkerDone` already calls `reconcile_all_runnable_stages` (1629).
  - `PlanUpdateStage` to `Done`/`Skipped` (the user marking a stage done)
    reconciles only its own run (≈1309). Change it to also call
    `reconcile_dependents(&run_id)`: reconcile every run whose `waits` name
    this run, plus that run's parent's dependents.
  - `RunLanded` (in `land_run`) → `reconcile_dependents` for `Landed` waits.
  - `PlanRemoveStage`: removing a sibling's last unfinished stage can finish
    it, so `reconcile_dependents` there too.
  - `recover_after_restart` already reconciles every run (865), so a release
    missed while the daemon was down happens at the next start.

### start_policy Auto vs Manual

- **Auto**: once released, the plan's approved queued stages dispatch in the
  same reconcile pass. Accepting stages while waiting is allowed and
  encouraged: the plan is ready the moment its sibling finishes.
- **Manual**: the release is still journaled and notified. Stages start only
  on the user's Start. While a wait holds, Start (`PlanUpdateStage` to
  `Running`) is **refused** with `plan waits for "A" (run-11); clear the wait
  to start now`, next to the existing "plan is paused; resume it first" check
  (≈1172). A gate that manual Start could bypass silently would not be a gate;
  clearing it is one explicit `plan edit --wait-for ""`.
- Switching Manual → Auto (`RunSetSettings`) reconciles, which respects the
  wait.

### Pause

Independent of waits, as pause is of `start_policy`. A paused plan still
records its release; nothing dispatches until it is resumed. Pausing a parent
doesn't pause its children in this version. The UI's aggregate reads
"paused" only when every unfinished member is paused.

### Archive and restore

Archive stays navigation-first, but gating needs three rules:

1. **Archived plans don't dispatch.** New check in `reconcile_runnable_stage`:
   return after `release_plan_waits` when the run is *effectively archived*
   (its own `archived`, or its parent's). Today an archived plan with accepted
   queued stages would still dispatch. With waits, a release could wake a plan
   the user put away, so this is now a deliberate rule. Running attempts are
   untouched. Restoring (`RunSetArchived { archived: false }`) calls
   `reconcile_runnable_stage` for the plan and, for a parent, its children.
2. **Archiving a parent hides the whole group** without touching the
   children's own `archived` flags. This is derived in the UI and CLI, the
   same way `workspaceArchived` is independent of plan archive state.
   Restoring the parent brings the group back exactly as it was. Children
   archived individually stay archived.
3. **Archiving an unfinished dependency** doesn't release its dependents
   (archiving isn't finishing). The daemon raises one attention item per
   waiting plan: `plan-wait:<run>`, kind `plan-wait`, label
   `"B" waits for archived plan "A"; restore A or clear the wait`. Restoring A,
   A finishing, or the wait being cleared removes it. Clearing happens in
   `release_plan_waits` via `clear_attention`. A dependency archived *after*
   finishing has already released (or releases on the next reconcile), so
   archive doesn't matter there.

Deleting plans doesn't exist (`RunDelete` is listed as "not yet" in
`plan-branches.md`). If it is added, it must refuse while other plans wait
for, or are children of, the plan.

### Branches

A wait gates **start**, not **content**. B's plan branch is still created at
its first dispatch from the base `resolve_base` (3568) picks. With
`until: landed`, that base already contains A's work. With `until: done` it
doesn't, unless B's base is set to A's plan branch
(`sambl plan base --run B --branch sambl/plan/A`; an explicit plan base wins
in `resolve_base`). The release notice says which applies:
`"A" finished but has not landed; this plan's base does not include its commits`.
The orchestrator context repeats the stacking recipe. The daemon doesn't
rebase B automatically.

## Aggregated progress

One derivation, like `planStatus`, in `plan-status.ts`
(`groupStatus(parent, children)`), mirrored in the CLI (`plan_rows`) for
`plan list`:

- **Members** = the parent's own stages plus the stages of every child that is
  not itself archived. Proposed stages count as "needs approval" and are
  excluded from done/total, as today.
- **Progress is step-weighted**: `done = Σ done`, `total = Σ approved`,
  `percent = round(done / total × 100)`. A child with 10 steps weighs more
  than one with 2. The sidebar segments and the `3/12` count reflect that.
- **Status precedence** (most urgent first) extends `planStatus`: `failed`
  (any member failed) > `blocked` > `needs-approval` > `paused` (every
  unfinished member paused) > `running` (any member running) > **`waiting`**
  (some member has an unreleased wait and nothing runs) > `done` (every
  member finished and total > 0) > `ready`.
- `waiting` is also a per-plan status: `planStatus(stages, { paused, waiting })`
  where `waiting` = unreleased waits and approved queued stages. Label:
  `Waiting for A`.
- **Needs-you** counts on the parent row are the sum over the members
  (`needsYouCount` per member), shown only while the group is collapsed.
- Also shown: a per-child breakdown ("3 subplans · 1 running · 1 waiting ·
  1 done"), in the parent row's tooltip and on the Home parent card.

## Knowledge write flow

Recommended and designed: **propose → accept**, like stage proposals, plus
direct user editing.

1. **Propose.** A worker, orchestrator or ad-hoc agent runs
   `sambl workspace knowledge propose ...` for a new entry, `--replace <kn-id>`
   for an edit, or `--retire <kn-id>`. The CLI fills `agent_id`, `run_id` and
   `attempt_id` from `SAMBL_AGENT_ID/RUN_ID/ATTEMPT_ID`. Command
   `KnowledgePropose`.
2. **Validate** (`knowledge.rs::validate_proposal`): workspace from the run
   (`workspace_key(run.root, run.id)`); section known; title/body limits;
   `paths` relative, inside the root, no `..`; `repos` among
   `Run.workspace_repos`; target exists and is active; pending cap; **secret
   scan** (see [Secrets](#secrets-policy)). A refused proposal is **never
   journaled**.
3. **Author and source.** The daemon, not the caller, sets
   `KnowledgeAuthor.role`: `Worker` when `agent_id` owns an attempt (the
   `worker_attempt` lookup), `Orchestrator` when it is the run's orchestrator
   (the `live_orchestrator` pane test, not requiring liveness), `Agent`
   otherwise, `User` without an agent id. `source` is `{run_id, stage_id,
   attempt_id}` of the attempt, or `{run_id}` for orchestrators.
4. **Journal** `KnowledgeProposed { proposal }`. Then:
   - post a daemon notice (`message_type: "knowledge_proposed"`) to the source
     plan's orchestrator: `Worker attempt-46468 proposed knowledge kp-7 (test:
     "Headless Karma"). Review: sambl workspace knowledge show --pending`;
   - upsert one attention item per workspace, `knowledge:<workspace_id>`,
     kind `knowledge-proposals`, label `3 knowledge proposals in acme-booking`
     (a "needs you" row that opens the knowledge view). It is cleared when
     none are pending.

   **Duplicate hints** (`knowledge_lint.rs`). Before journaling, a new entry
   or a replacement (not a retirement) is compared with the active entries
   the proposer can see (its plan's versions and scope rules,
   `run_knowledge`), its target left out. Similarity is the Jaccard index of
   the word sets of title and body (`knowledge_rank::words`: lowercased words
   of 3+ characters, no stopwords or numbers, simple plurals folded, see
   [Relevance order](#relevance-order)): a possible duplicate scores at
   least `KNOWLEDGE_DUPLICATE_MIN_PCT` (22%) **and** shares at least
   `KNOWLEDGE_DUPLICATE_MIN_SHARED` (3) words, so one-line notes sharing a
   word are not. Tuned on the acme-booking fixture with plurals folded: its known
   duplicates score 22 to 29% (kn-77691/kn-77723/kn-77741 type_cards home,
   kn-74492/kn-77612 worktree app against local-dev, kn-77892/kn-79328
   OnboardStep 99, kn-74493/kn-77565 headless screenshots, kn-77699/kn-77733
   plan acme-web on 3002/3003; also kn-74500/kn-77805 admin checks at 22%), the
   next pairs 21 and 20% (kn-77612 with kn-77724 and kn-77847, kn-77843 with
   kn-77847: distinct local-stack procedures that the old threshold of 20
   would chain into one group of five), the CRLF warning kn-77908 at most
   8%. Without folding the known ones scored 21 to 27% and 20 was the
   threshold. Candidates agree with `knowledge lint`'s grouping: an entry
   lint groups with a candidate (or with a replacement's target) is listed
   too, with its own overlap, however low. Measured: the near copy of
   kn-77741 from the acme-booking e2e (first sentence reworded, seed facts
   dropped, 1,331 chars) overlaps kn-77741 87%, kn-77691 31% and kn-77723
   only 18%, which is why the report found kn-77723 missing although lint
   grouped it (through kn-77741 at 24%); it is now listed. The most similar
   `KNOWLEDGE_DUPLICATES_MAX` (5) are recorded on the proposal as
   `possible_duplicates` (serde default empty). The propose result (`hints`,
   printed by the CLI) names them with titles and overlap. Only candidates
   at `KNOWLEDGE_RETIRE_HINT_MIN_PCT` (50%) or more get "propose `--replace
   <kn-id>` with the merged text instead" (with several: "and `--retire` the
   others listed here"; for a replacement: "propose `--retire` for each");
   lower ones get a check-only line, "Possibly similar to ... (or: Also
   check ...): check whether it covers the same thing; at under 50% overlap
   it may be a different procedure, so retire nothing for the overlap
   alone". Tuned on the same fixture: a twin (the near copy, 87%; an exact
   copy, 100%) passes, kn-77691 (a different procedure for the same home,
   31% with the copy, 29% with kn-77741) and every pair of distinct entries
   (29% at most) do not. **Auto-accept never accepts a new
   entry with possible duplicates**: it stays pending for the orchestrator or
   the user, the result says so (`Not auto-accepted: ...`), the
   orchestrator's `knowledge_proposed` notice names the candidates, and the
   user's knowledge brief lists it (unchecked) even when the plan
   auto-accepts. A `--replace` or `--retire` is auto-accepted as before.
   `show --pending`, the `accept` output and the UI proposal card
   (`KnowledgePanel.tsx`, "Possible duplicate of" / "Also similar to") show
   the candidates. Also a hint, never a refusal: a body over
   `KNOWLEDGE_LONG_BODY` (1,000 chars) gets "shorter entries are more likely
   to be shown in full".
5. **Accept or reject** with `KnowledgeResolve { proposal_id, accept, by,
   edit?, note? }`. Who may resolve:
   - the **user** (no agent id: the UI, or a CLI outside an agent session):
     any proposal;
   - an **orchestrator**: proposals whose `source.run_id` is its own run or
     one of its child plans, and **not its own proposals** (those need the
     user, as stage proposals do);
   - a **role** of the proposal's workspace (ADR-008: the Coordinator from
     its pane): any proposal of the workspace but **its own** (those need
     the user); a scope change only when the scoped plan is closed;
   - workers and ad-hoc agents: never.
   A command from a role's pane (`SAMBL_RUN_ID` = `role-<slug>-<hash>`, no
   plan) is the role's: `author` / `accepted_by` / `resolved_by` /
   `verified_by` / `stale.by` / a review's `closed_by` are `{role: role,
   role_id: "role:<slug>", agent_id}`, shown as `role:coordinator`. A
   role's proposal is workspace-wide and in its role's workspace; with
   `--run <plan>` it comes from that plan's checkout (pending landing like
   that plan's agents'), with `--plan <run>` it is scoped to any plan of the
   workspace. A role reads like the user (every plan's scoped entries);
   `review` without `--run` takes the workspace's open review.
   `edit` lets the resolver fix the wording while accepting ("edit & accept").
   Accepting an edit is refused when the target's `version` no longer equals
   `base_version` (`entry kn-3 changed since kp-7 was proposed; propose
   again`). Accepting a new entry that would exceed
   `KNOWLEDGE_PLAN_ACTIVE_MAX` (entries scoped to that plan) is refused;
   workspace-wide entries have no cap. A replacement that changes a plan-scoped
   entry's scope (widening it with `--plan ''`) is accepted only by the user
   or the orchestrator of the scoped plan or a plan above it
   ([Plan-scoped knowledge](#plan-scoped-knowledge)). Accepting journals
   `KnowledgeProposalResolved { ..., status: Accepted }` and
   `KnowledgeEntryWritten { entry }` (`version + 1`,
   `verified_at = updated_at = now`, `stale = None`, `author` = proposer,
   `accepted_by` = resolver). Other pending proposals for the same target
   become `Superseded` in the same command. Rejecting journals only the
   resolution.
6. **Direct edits** (`KnowledgeWrite { workspace_id, entry_id?, section, title,
   body, paths, repos, retire, by }`) are **user-only**: the daemon refuses
   them from an agent id with "agents propose; use `sambl workspace knowledge
   propose`". The same validation and secret scan apply. `scope` on the
   command is a patch: absent keeps the entry's, `null` makes it
   workspace-wide, a scope limits it to that plan (any plan of the
   workspace).
7. **Verify / flag stale** (`KnowledgeMark { entry_id, verify | stale_reason,
   by }`) is allowed to anyone, agents included. It changes no content: verify
   sets `verified_at = now`, `verified_by` (shown as `verified <date> by
   <who>`) and clears `stale`; flag sets `stale` (with `by`). It journals
   `KnowledgeEntryWritten` with the same `version`, since content is
   unchanged.
8. **Pin** (`KnowledgePin { entry_id, pinned, by }`) is **user-only**: the
   daemon refuses it from an agent id ("only the user pins knowledge; name
   the entry id in your stage spec or plan notes instead"). A pinned entry
   goes in full into every brief, before every other entry ([Relevance
   order](#relevance-order)). Like a mark it changes no content: it journals
   `KnowledgeEntryWritten` with the same `version`, `updated_at` and
   `verified_at`, `pinned` (serde default `false`) flipped, and nothing when
   the pin is already as asked; live orchestrators are not told. Retired
   entries cannot be pinned; edits and accepted replacements keep the pin.
   CLI: `sambl workspace knowledge add ... --pin`, `edit <kn-id> --pin` or
   `--unpin` (alone, only the pin changes; with content flags the CLI writes
   the content, then pins). UI: the Pin / Unpin button on an entry card and a
   `pinned` badge (`KnowledgePanel.tsx`).
9. **Reading.** Agents see entries in full in their block or by id in its
   index; `sambl workspace knowledge show <kn-id|kp-id>...` prints those in
   full (retired entries and resolved proposals too, with who resolved
   them; read-only `KnowledgeShow { ids }`, from any caller), and `sambl workspace knowledge preview` shows what a
   brief gets ([Preview](#preview)).
10. **Live sessions.** A knowledge change is never typed into a pane as a
   turn of its own. (Until 2026-10 each accepted, written, retired or expired
   entry typed a "Workspace knowledge updated" line into every live
   orchestrator: accepting 20 proposals started 20 agent turns in each, whose
   replies pushed the user's conversation out of view and raised waiting
   items, and whose typing held up real messages.) Instead the daemon notes
   the changed entry in a pending digest of each live orchestrator of the
   workspace, and of each live agent of a plan-less session there
   (`daemon/src/knowledge_digest.rs`; a plan-scoped entry only in its plan's
   family). An entry changed again is named once, as it is now. The digest
   lives in memory: lost with a restart, when agents read knowledge afresh
   anyway. It is one line, e.g. `[Sambl knowledge] 2 workspace knowledge
   entries changed: [kn-3] Start the local stack, [kn-4] Old seed (retired).
   Read them with sambl workspace knowledge show <kn-id>... when they matter to
   your work. Context only: no reply needed.` (the first 8 named, then
   "and N more"), and is taken once, by whichever comes first:
   - Claude Code panes: the UserPromptSubmit hook Sambl passes with
     `--settings` (`sambl_harness_claude::session_hooks_settings`) runs
     `sambl agent digest`, which takes it (`AgentDigest`) and prints
     `{"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":"..."}}`:
     the model reads it as context of the prompt, not as a user turn. No
     PostToolUse hook: a process per tool call, and the next point covers
     an agent at work.
   - The agent's next `sambl` command: its CLI sends `X-Sambl-Agent:
     <SAMBL_AGENT_ID>` on `POST /cmd`, the daemon answers with
     `X-Sambl-Notice: <digest>`, and the CLI prints `sambl: <digest>` to
     stderr (stdout and `--json` stay as they were). Hook commands send no
     agent header.
   - omp panes: the next text the daemon types into the pane for another
     reason (a message, a notice, a typed line) starts with it, on the same
     line.
   The orchestrator prompt says a `[Sambl knowledge]` line needs no reply
   to the user and nothing to wait for. Running workers are not told. A
   retained worker (`reuse_worker`) gets, with its
   next-stage prompt, the entries new to it: written since its launch, and
   those pinned, referenced or linked for the new stage (tiers 1 to 3 of the
   [Relevance order](#relevance-order)) that none of its earlier briefs
   carried in full. Each brief records what it carried in full
   (`AttemptKnowledgeBriefed { attempt_id, entries }`, projected into
   `StageAttempt.briefed_knowledge`, serde default empty): at launch for a
   fresh worker, with the prompt for a reused one. Attempts from before this
   record count as having carried nothing, so such a worker may get a
   relevant entry twice. The block is headed `Workspace knowledge new to
   you: ...` and left out when nothing is new.

The orchestrator is told how to judge a proposal: accept when the worker's
report shows the procedure worked, merge near-duplicates into the existing
entry (`--replace`), reject guesses and one-off facts. Workers are told to
propose only what they **had to discover** and **verified**, as commands, file
paths and ports.

## Knowledge injection

### Audiences

| Section | Orchestrator | Worker (and ad-hoc agent) |
|---|---|---|
| `git` | full | full |
| `environment` | full | full |
| `setup` | full | full |
| `run` | full | full |
| `test` | full | full |
| `test-commands` | full | — (the brief's testing section instead) |
| `risky-paths` | full | full |
| `screenshots` | full | full |
| `planning` | full | — |
| `other` | full | full |

Orchestrators get everything: they write acceptance criteria ("verify with
the headless Karma command") and choose stage boundaries. Workers get
everything except `planning`. In a multi-repo workspace a worker gets entries
whose `repos` is empty or intersects the stage's repos (`Stage.repos`, else the
plan's repos). Retired entries are never injected. Entries scoped to a plan
reach only that plan and its subplans (`knowledge_sync::version_for`, which
also decides what the brief's testing section, the checks and the risky-path
hold read: `knowledge::run_knowledge`).

### Where

- **Orchestrators**: `orchestrator_context_prompt` gains a `knowledge: &str`
  parameter, built in `spawn_session` (≈4606) by
  `knowledge::render(entries, Audience::Orchestrator, root, cap)` and appended
  after the plan-family block (see
  [Orchestrator context](#orchestrator-context-changes)). As today it is fixed
  for the session's life; resumed sessions don't get it again
  (`wants_system_context`). Hence the live notices above.
- **Workers**: `worker_brief` (and `multi_repo_brief`) inserts the worker block
  after `Acceptance specification`, followed by a fixed line: `If you had to
  discover how to set up, run, test or screenshot something that is missing
  or wrong above, propose it: sambl workspace knowledge propose --section
  <s> --title '...' --body '...' --reason '...'. Never include secret values.`
  Workers relaunched in `recover_after_restart` get the current knowledge,
  since the brief is rebuilt.
- **Ad-hoc agents**: `agent_context_prompt` gets the worker block.

### Format

The block has two parts: entries in full (the bodies), then an index of
every other applicable entry, one line each. The index is the
orchestrator's only: a worker block (workers, ad-hoc agents, cloud steps)
ends with one line instead, since on a 500-entry workspace the index was
about 17,000 of a 41,000-char brief and told a worker little (run-466980):

```
4 more entries: sambl workspace knowledge search <words>... [--section <s>], then show <kn-id>...
```

Which entries go in full does not change (the same tiers and bodies cap).
A cloud brief, which cannot run `sambl`, gets the same block with that line
reading `4 more entries are not available here: the entries above are all
you get.` (`cloud::cloud_knowledge`). An orchestrator block:

```
Workspace knowledge for acme-booking (accepted by the user or orchestrators; 7 entries). Never include secret values in knowledge.
## run
- [kn-3] Start the local stack: `docker compose restart db`, then `node local-dev/dev.cjs`; web :4200, API :5001. (verified 2026-09-20)
## test
- [kn-5] Unit tests headless: `npx ng test --watch=false --browsers=ChromeHeadless` in `web/`. (verified 2026-09-22)
Index of the other 3 entries (not shown in full above; id, section and title):
- [kn-9] setup: Seed users
- [kn-11] run: PENDING LANDING: Prisma migrations
- [kn-7] screenshots: STALE: Screenshots
Read entries in full: sambl workspace knowledge show <kn-id>... (several ids at once; retired ones too)
```

Index lines carry the same marks as bodies, as tags: `PLAN run-N` (a
plan-scoped entry; its body line reads `PLAN run-N (only that plan and its
subplans see it; retired|reviewed when it lands): ...`), `PENDING LANDING`,
`NEEDS REVIEW`, `STALE` (`PENDING LANDING, STALE` when both apply; an
"unverified for N days" entry has no tag). Entries shown in full are **not
repeated** in the index, so every applicable entry appears exactly once.
When everything fits in full there is no index. `sambl workspace knowledge
show <kn-id>...` prints the named entries in full, retired ones included,
from any workspace. `sambl workspace knowledge search <words>... [--section
<s>] [--limit <n>]` finds active entries by the words of their title, body
and paths, best first (the word weighting of the similar tier, the query
in place of the stage; default 10 hits): id, section, title and the first
line of the body. It sees what `show` sees: an agent's plan its own
plan-scoped and pending-landing entries, the user and roles workspace-wide
ones. Read-only, served off the daemon lock over the journal's own read
connection.

### Size cap

Hard caps on the bodies part (header included): **worker 6,000 chars,
orchestrator 10,000 chars** (`KNOWLEDGE_WORKER_CAP`,
`KNOWLEDGE_ORCHESTRATOR_CAP`). The orchestrator's index has its own budget,
`KNOWLEDGE_INDEX_CAP` (9,000 chars), sized so 60 lines fit with titles
shortened to `KNOWLEDGE_INDEX_TITLE_MAX` (80 chars, ending in `...`), the
longest section name and both tags. Should the lines not fit, titles are
shortened to 40, then 20 chars. Workspace-wide entries have no cap, so with
a few hundred of them even 20-char lines pass `KNOWLEDGE_INDEX_CAP`; the
index is then cut: the first entries in fill order that fit, titles at 30
chars, then `... and <n> more not listed; find them: sambl workspace
knowledge search <words>... [--section <s>]`. Every line keeps a title (an
entry without one shows its first body line): before 2026-12-13 a big
index dropped every title instead, leaving lines like `- [kn-77847]
environment:`. Plan-scoped entries have a cap,
`KNOWLEDGE_PLAN_ACTIVE_MAX` (15 active per plan): they expire with their
plan, and a plan's notes for itself should not crowd out what every plan
needs. Reasons for the caps: the Windows
32,767-char command line (the brief is an argv element, and the
orchestrator's system prompt is already ≈13,000 chars before knowledge with
plan context), and keeping briefs readable.

**Command-line limit** (`packages/daemon/src/cmdline.rs`). The caps alone
do not bound a launch: plan notes (up to 20,000 chars per plan, the
parent's included in a subplan's), the plan family and a long index can
still push an orchestrator context or a worker brief past
32,767. `spawn_session` therefore measures the full command line (program
and every argument, quoted the way `CreateProcessW` gets it, in UTF-16
units) of every agent launch, and when it passes `COMMAND_LINE_SAFE_MAX`
(30,000; the margin covers the resolved executable path) it fits it, logs
what it did (a `warn` line: before and after, each file with its chars, the
entries cut) and never fails silently:

1. **A file the CLI reads.** Claude Code: `--append-system-prompt <text>`
   becomes `--append-system-prompt-file <file>` (in Claude Code 2.1.283's
   own option list, used for interactive Remote Control sessions too). omp:
   `--append-system-prompt <file>` ("text or file contents") and a worker
   brief as an `@<file>` first message (omp's "include files in initial
   message"). The files go to `<SAMBL_SCRATCH_DIR>/sambl-prompts/` of the
   pane (a temp folder without one).
2. **Shorter knowledge bodies.** Where the CLI takes no file (a Claude Code
   worker brief, the first prompt; omp's `--system-prompt` of an
   orchestrator) the launch's knowledge block is rendered again with a
   smaller bodies cap (`render_knowledge_capped`) and swapped in place,
   until it fits: the entries dropped move to the index (an
   orchestrator's, which stays complete) or the worker block's count of
   entries to search, and the log names them.
3. **A file to read.** When not even dropping every body would fit (long
   notes), nothing is cut: the whole text goes to a file and the argument
   becomes "Your Sambl context/brief is N characters, more than a Windows
   command line holds: read the file ... in full now". A launch that still
   does not fit fails with the numbers (a worker attempt fails unlaunched).

Measured on the acme-booking fixture with notes of 6,000 chars in a plan and its
parent: the omp orchestrator context drops a few bodies and keeps all 40
ids; the Claude Code one moves whole to a file. Tests: `cmdline_tests.rs`. Entries compete for the bodies cap in the
[Relevance order](#relevance-order) of the stage (`knowledge::ranked`); the
index follows the same order.

Bodies are packed **skip-and-continue**: in fill order, an entry whose line
(plus its section heading, if new) does not fit what is left of the cap is
skipped and goes to the index, and later, smaller entries still go in. The
bodies are shown grouped by section, sections in the stage kind's order
(below), entries within a section in fill order.

**Soft limit and size warning.** Workspace-wide active entries over
`KNOWLEDGE_SOFT_ENTRIES` (25), or their bodies over `KNOWLEDGE_SOFT_CHARS`
(18,000 chars, 3 x `KNOWLEDGE_WORKER_CAP`), raise one attention item per
workspace, `knowledge-size:<workspace_id>`, kind `knowledge-size`
(`ATTENTION_KNOWLEDGE_SIZE`): `acme-booking knowledge has outgrown worker briefs:
40 active entries, 41,230 characters (soft limits ...); a worker brief holds
6,000 characters of entries, the rest only by search. Run sambl
workspace knowledge lint ...`. Plan-scoped entries do not count (they expire
with their plan). It is refreshed after every knowledge write (propose,
accept, reject, user write, expiry on landing) and on the periodic knowledge
sync (so a pool already over the limit at startup shows up within two
minutes), and cleared once back under both limits. It is an FYI brief;
dismissing it hides it until it clears (its dismiss key ignores the counts).
UI: the needs-you card offers Open knowledge and Dismiss (`NeedsDrawer.tsx`).

**Lint.** `sambl workspace knowledge lint [--root|--workspace] [--json]`
(`KnowledgeLint { workspace_id }`, read-only, `KnowledgeLintReport`) lists
what to merge, shorten, fix or retire among the active entries: groups of
likely duplicates (pairs at the duplicate threshold, linked into groups);
likely dated entries (naming plan ids `run-NNN`, a plan letter such as
`plan C` together with lands/landed, branch names such as `sambl/...` or
`feature/...`, or `YYYY-MM-DD` dates more than `KNOWLEDGE_DATED_DAYS` (7)
old); bodies over 1,000 chars; run, setup and test entries without a path or
anchor; entries flagged stale and still active; entries no worker brief
of an open plan (not archived, landed or done; one brief per unfinished
stage, built with the relevance order above) would show in full; and, in a
multi-repo workspace, entries without repos whose title names a workspace
repo (`missing_repos`, "title names acme-web: add --repos acme-web"; such
entries are linked only for stages that name that repo, see
[Relevance order](#relevance-order)). The text output says the never-shown
advice ("shorten each, pin it, merge it or name its id in the stage or plan
notes that need it") once in that section's heading instead of on each
line; `--json` keeps each item's `detail`. On the acme-booking e2e's lint
output (25 never-shown lines) that takes the text from 13,699 to 10,636 chars; the new
missing-`--repos` section adds about 1,500 chars there (11 entries name
acme-booking or acme-web).

`knowledge::render_parts` is a pure function with unit tests for packing,
the complete index at 60 entries, the tags and the audience
filter, and a test built from the acme-booking workspace's 40 entries (export of
2026-10-01, `packages/daemon/src/knowledge_booking.fixture.json`): a worker
brief holds 5 bodies in full and the other 34 worker entries in the index
(5,736 of 6,000 and 3,160 of 9,000 chars), where before 19 of them were
only counted.

End to end, `packages/ui/scripts/verify-knowledge-booking-e2e.mjs`
(`E2E_MODE=before|after`, scratch daemon, fake agents) imports the same 40
entries into an acme-booking-shaped workspace and dispatches three stages
(acme-booking Karma, admin calendar verify, acme-web Prisma). Measured
2026-10-05 against main at e729475: 5 environment bodies, 1 title and 33
counted for every stage before; 5 or 6 stage-relevant bodies (5,543 to 5,996
chars) and a complete index (about 2,950 chars) after, each equal to
`knowledge preview`.

### Relevance order

Which entries go in full is decided per brief by deterministic relevance
tiers (`packages/daemon/src/knowledge_rank.rs`: plain text matching, no LLM,
no network). Tiers, highest first (`KnowledgeTier`):

1. **pinned**: `pinned` set by the user ([write flow](#knowledge-write-flow)).
   Pinned entries go in full for every audience, before everything else,
   stale ones too (labelled STALE).
2. **referenced**: the entry's id (`kn-123`, as a whole word, any case)
   appears in the stage title or spec, the plan's notes or its parent plan's
   notes.
3. **linked**: a declared path is equal to or under a file or directory the
   stage spec (or title) names, an anchor (`--cli` verb, `--setting` key,
   `--command`) appears in it as a whole phrase, or (multi-repo) one of the
   entry's `repos` is one of the stage's, or an entry **without repos**
   names the stage's repo in its title **and the stage title or spec names
   it too** (`knowledge_rank::title_repos`: the repo's folder name as a
   whole word, case-insensitive, `-` and `_` part of the word, so `booking`
   does not name `acme-booking`). The second condition was chosen on the
   acme-booking fixture (orchestrator decision): the stage's repo alone linked
   all five acme-booking-titled entries (Karma, specs, scrolled screenshots)
   for the admin calendar verify stage, which filled its budget and pushed
   its similar entries (local-dev lock kn-77847, kn-77765, kn-77722) to the
   index. Within the tier, path and anchor links come first, then declared
   repos, then title repos, each by similarity score. A spec names a path with a word
   containing `/` or `\` (`packages/ui/`, `acme-booking/karma.conf.js`), or
   a file name with a 2 to 5 character extension (`karma.conf.js`, which
   matches a path ending in that file); bare words (`packages`, `src`)
   never do. Compared lowercased, with `/` for `\`.
4. **similar**: the entry's words overlap the stage's at or above
   `SIMILAR_MIN_SCORE` (0.10). Words: lowercased runs of letters and digits
   of 3+ characters (so `acme-booking` is `acme` and `booking`), no numbers,
   minus a small stopword list, **simple plurals folded**
   (`knowledge_rank::singular`, a fixed rule: `-ies` to `-y` from 5
   letters, else a final `-s` dropped; never under 4 letters or after `ss`,
   `us`, `is`: tests/test, specs/spec, screenshots/screenshot,
   entries/entry). The same `words` is used by the duplicate check. Score: the cosine of the entry's words
   (title and body) and the stage's (title and spec), each word weighted by
   its rarity among the applicable entries, `ln(1 + entries / entries with
   the word)`, the entry's title words doubled; stage words no entry has are
   left out. So words every acme-booking entry shares (`booking`, `local`)
   count little and `karma` much, and neither a long entry nor a long spec
   matches everything. Measured on the acme-booking fixture: a short spec's best
   matches score 0.10 to 0.35, unrelated entries 0.04 to 0.08; with plurals
   folded the three report stages' best matches score 0.21 to 0.25 and the
   threshold stays 0.10. Folding alone does not lift kn-77795 ("Run acme-web
   npm test") for "run the acme-web tests" (0.056: `test`, `run` and `acme-web`
   are in many entries); the title-repo link does. A minimum of two shared
   words for this tier was measured and **not adopted**: kn-77617 (count
   backend calls per home view), first for the calendar verify stage, shares
   `view`, `phone` and `desktop` with it, so the rule would not remove it.
5. **order**: everything else.

Within a tier: fresh (and unverified) before needs review; linked entries
by link kind (paths and anchors, declared repos, title repos); linked and
similar entries by score, highest first; then sections in the stage kind's order; then
`verified_at`, newest first (then id). Stale entries go after every other
entry, except pinned ones; within them the same order applies.

Section order by stage kind (`knowledge_rank::section_order`), sections not
named following in `KnowledgeSection::ORDER` (`git, environment, setup, run,
test, test-commands, risky-paths, screenshots, planning, other`):

| Stage kind | Order |
|---|---|
| `verify`, `browser-test` | run, screenshots, environment, test, then git, setup, test-commands, risky-paths, planning, other |
| `implementor` and every other kind | environment, setup, test, run, then git, test-commands, risky-paths, screenshots, planning, other |

Orchestrator contexts (`plan_context`) and ad-hoc agents have no stage:
they use tier 1, tier 2 from the plan notes only, and tier 5 in the
implementor order. The preview without `--stage` does the same.

Tests (`knowledge_rank_tests.rs`): one per tier, the stale and section
orders, and two on the acme-booking fixture. A stage spec mentioning acme-booking
unit tests and Karma puts kn-74498 (the Karma command) first and in full
(similar), where the stage-less order leaves it in the index behind the
environment entries. A verify stage mentioning screenshots fills every
screenshot entry before any environment entry. The three stages of the
acme-booking e2e report (`REPORT_STAGES`, in the acme-booking/acme-web workspace)
measured with this stage's changes, entries in full:

| Stage | In full |
|---|---|
| karma (acme-booking, names it) | kn-74498, kn-77759, kn-79391, kn-77607, kn-77826 (linked: title names acme-booking), kn-77197 (similar) |
| calendar verify (acme-booking, names no repo) | kn-77617, kn-77847, kn-77765, kn-77805, kn-77722 (similar) and one smaller entry further down; kn-74493 and kn-77687 are similar but did not fit |
| prisma (acme-web, names it) | kn-77197, kn-77733, kn-77699, kn-77795, kn-77908 (linked: title names acme-web), kn-77722 (order, fits after them) |

Before (report, a072ea1) prisma had kn-74498 (acme-booking Karma) and
kn-77829 in full and kn-77795 and the CRLF warning kn-77908 in the index.

### Preview

`sambl workspace knowledge preview --run <id> [--stage <id>] [--audience
worker|orchestrator] [--json]` (read-only command `KnowledgePreview`,
answer `KnowledgeBlockPreview`) prints exactly the knowledge text that
brief would get now: for a worker, the block of `worker_knowledge` (the
stage's repos in a multi-repo workspace, each entry in the version the plan
sees via `knowledge_sync::version_for`) and the propose line; for the
orchestrator, `plan_context`'s block. A stats line follows: entries in
full, entries index-only, and the chars used of the bodies cap and of the
index cap (a worker block: entries by search only and the chars of its
search line; `index_cap` is 0). Then every applicable entry in fill order with its tier, and for
each entry in full the reason: pinned, its id in the stage or plan notes,
the matching link (`path <p>`, `cli <a>`, `repo <r>`, `title names repo
<r>`) or the similarity score with its top 3 matching words
(`KnowledgeBlockPreview.entries`: id, section, title, tier, full, stale,
and, serde default, `reason`, `score` and `words`, which `--json` carries
for every entry):

```
-- fill order (tier: pinned, referenced, linked, similar or order; why, for entries in full):
kn-79410 full  pinned: other (pinned by the user)
kn-77908 full  linked: other (title names repo acme-web)
kn-74498 full  similar: test (score 0.21: karma, report, headless)
kn-74499 index order, stale: environment
```

`--run` defaults to `$SAMBL_RUN_ID`, `--audience` to worker.

### Staleness

An entry is stale for injection and in the UI when:

- **flagged**: `stale` is set (`sambl workspace knowledge flag kn-7 --reason
  "dev.cjs moved to tools/"`, or the UI);
- **path missing**: one of `paths` doesn't exist under the workspace root
  (`Path::exists`, evaluated when rendering, never journaled);
- **unverified**: `verified_at` older than `KNOWLEDGE_STALE_DAYS` (30). This
  is shown as "unverified for 41 days": a softer label than STALE, sorted
  like fresh entries.

Stale entries are still injected, labelled, sorted last (after every
unpinned entry, whatever its tier) and the first to go to the index (tagged
`STALE`) when the bodies cap is reached. Verifying or rewriting clears the flag.

Two more marks come from [Knowledge and the base
branch](#knowledge-and-the-base-branch):

- **needs review**: a closed landing review left the entry unreviewed. It is
  labelled `NEEDS REVIEW (since plan "A" landed)` and sorted after fresh
  entries, before stale ones.
- **pending landing**: the entry was proposed on a plan branch that has not
  landed. Only that plan and its subplans get it, labelled `PENDING LANDING`.

## Knowledge and the base branch

Added 2026-09-30 (plan run-74510). Seen on plan run-29635: workers proposed
knowledge that described behavior existing only on the plan branch
(namespaced plan branches, the claude-dialog hold). Accepted as-is, it told
plans based on `main` something false. The opposite also happened: after a
plan landed, older entries still described replaced behavior (heartbeats,
test agents, branch names, workarounds for fixed bugs) and were still
marked fresh. Three mechanisms keep knowledge in step with the code:
knowledge follows its code until it lands, entries declare what they depend
on, and every landing reviews all knowledge.

Code: `packages/wire/src/knowledge_sync.rs` (types),
`packages/daemon/src/knowledge_sync.rs` (origin, visibility, settling),
`packages/daemon/src/knowledge_review.rs` (link matching, the review),
`packages/daemon/src/knowledge_sync_tests.rs` (temp-repo tests); the UI's
`KnowledgeReview.tsx`, `knowledge-model.ts` and `KnowledgePanel.tsx`.

### Knowledge follows its code

`KnowledgePropose` records the proposal's **origin** when the proposer's
checkout has commits that its plan's base does not contain yet:

```rust
pub struct KnowledgeOrigin {
    pub run_id: RunId,
    pub repo: String,              // multi-repo: the repo of `commit`; "" otherwise
    pub commit: String,            // the proposer's checkout HEAD when it proposed
    pub landed_at: Option<String>, // set when the plan landed it
}
```

- The checkout is the attempt's worktree (a multi-repo attempt's checkout of
  each repo), else the plan worktree (orchestrators, ad-hoc agents). The first
  repo whose HEAD is not an ancestor of its plan branch's base gives the
  origin.
- Some proposals have **no origin** and behave as before: user writes,
  proposals from the root checkout (legacy plans without plan branches,
  main-mode sessions), and proposals whose checkout the base already
  contains.
- Accepting copies the origin to the entry (`KnowledgeEntry.origin`). An
  origin that has landed by the time it is accepted gets `landed_at` at once.

**Who sees an entry whose origin is pending** (no `landed_at`)
(`knowledge_sync::versions_for`). The same rule applies to every reader of a
plan: `knowledge_block`, the generated testing section of worker briefs
(`test-commands`), the commands `sambl check` and the Verify plan stage run,
and the risky-path minimum levels worker done checks. Each origin commit's
ancestry is checked at most once per call, and the plans are only read when
some entry is pending:

| Plan | Sees |
|---|---|
| the origin plan and its subplans (any depth) | the entry, marked `PENDING LANDING (proposed on the branch of plan run-N; only that plan and its subplans see it until it lands)` |
| a plan whose base contains `commit` (`git merge-base --is-ancestor commit <its base>`, e.g. merged by hand) | the entry, unmarked |
| every other plan | `landed_version`, else nothing |

`landed_version` keeps the entry as it was before a replacement or
retirement proposed on the plan branch. That way, a plan based on `main`
keeps the "Install" entry while plan A's branch rewrites it. It is `None`
for new entries.

**Landing.** After `RunLand` (and `SessionLand`),
`sync_knowledge_origins` checks every pending origin. If the base of the
origin plan's top-level plan contains the commit, the daemon journals
`KnowledgeEntryWritten` with `landed_at` set and `landed_version` cleared.
The entry is then workspace-wide, and live orchestrators get it in their
knowledge digest (Live sessions, above).

**Discarding.** The same sync runs after `SessionDiscard` and, every two
minutes, from `poll_exits` while any origin is pending. An origin can never
land when:

- its plan is gone;
- its plan is a discarded session;
- its plan branch record is gone (`PlanBranchDeleted`);
- or the branch no longer exists in Git (deleted by hand) and neither does
  the plan worktree.

Since 2026-11-21 (run-307704) such an entry, and one whose plan was
archived unlanded (branch kept), first goes to the workspace's Coordinator
for a decision ([Releasing a closed plan's
knowledge](#releasing-a-closed-plans-knowledge)). Undecided after
`KNOWLEDGE_RELEASE_WAIT_DAYS` (7), the entry of a plan that can never land
is retired with `retired_reason` (`the branch of plan "A" (run-7) was
deleted before it landed; the Coordinator made no release decision within 7
days ...`); if it had a `landed_version`, that version comes back for
everyone instead. An archived plan's entry whose branch is still there
stays pending landing (the plan may still land).

User writes and retirements clear `origin` and `landed_version`: the user's
decision holds for every plan. A later replacement from a plan based on
`main` (no origin) also makes the content workspace-wide.

### Declared links

Entries get structured **anchors** besides `paths`:

```rust
pub struct KnowledgeAnchors {
    pub cli: Vec<String>,      // CLI verbs: "sambl plan edit"
    pub settings: Vec<String>, // setting keys: "memory_limit_mb"
    pub commands: Vec<String>, // scripts and commands: "pnpm --dir packages/ui install"
}
```

- They are on `KnowledgeEntry`, `KnowledgeProposal`, `KnowledgeEdit` and the
  `knowledge-propose` and `knowledge-write` commands.
- Anchors are trimmed, deduplicated, one line and at most 200 characters
  each, and secret-scanned like the body.
- **Proposals** for `setup`, `run` and `test` must declare at least one path
  or anchor (`KNOWLEDGE_LINKED_SECTIONS`). Otherwise they are refused with a
  hint: `a run proposal must declare what it depends on, so a landing that
  changes it asks for re-verification: --path <file it uses> (repeatable), or
  an anchor: --cli '<sambl verb, e.g. sambl plan edit>', --setting <key, e.g.
  memory_limit_mb> or --command '<script or command, e.g. pnpm --dir
  packages/ui install>'. Links are never read from the body.`
- Retire proposals keep the target's links. The user's direct writes are not
  held to the rule.
- Links are **never inferred** from the title or body.

### Landing review

**When.** After `RunLand` (plans, not sessions), Sambl opens one review of
all knowledge per landing. When the plan's final verification runs before
landing, its passing Verify plan check opens the review instead, against the
plan tip (`knowledge_after_final_verification`). A later landing of the same
plan tips then opens no second review. Nothing opens when the workspace has
no active entry the plan can see. Entries still pending on another plan's
branch are not reviewed.

**What is assembled** (`KnowledgeReview`, `kr-N`):

- the reviewed commits (`RunLanded` `from..to` per repo, or merge base to
  plan tip);
- the changed files (workspace-relative, the first 200 kept, the total
  counted);
- the changed lines (`git diff -U0`, up to 200,000 lines, only used for
  matching);
- a short changed-symbols list: identifiers declared with `fn`, `struct`,
  `enum`, `trait`, `function`, `interface`, `class`, `type`; `pub` fields;
  `--flags` on changed lines, at most 40. This is the "simple changed-symbols
  list"; there is no special parsing of `packages/cli` usage text or of the
  wire settings types. Their changed lines are matched like any other.
- the plan's `worker_done` reports (shown by `review --run`);
- every active entry.

**Groups** (`knowledge_review::link_matches`, declared links only):

| Link | Matches when |
|---|---|
| `paths` | a changed file is the path or lies below it |
| `anchors.cli` | a changed line contains the verb (`sambl plan edit`) |
| `anchors.settings` | a changed line contains the key as a whole identifier (`memory_limit_mb`, not `memory_limit_mb_max`) |
| `anchors.commands`, test commands | a changed line contains the command, or a token of it names a changed file (`node scripts/shots.mjs` ↔ `packages/ui/scripts/shots.mjs`) |
| `risky.glob` | a changed file matches the glob |

- Entries with a match are **re-verify**: the reviewer must actually run the
  entry's command or check on the landed code. Each item says why (`matched:
  path src/app.js, cli sambl plan edit`).
- All other entries are **read and judge**.
- Entries scoped to the reviewed plan with `on_land: review` form a third
  group, **plan-scoped** (last): promote to the workspace or retire
  ([Plan-scoped knowledge](#plan-scoped-knowledge)). Entries scoped to other
  plans are not reviewed; `on_land: retire` ones of this plan were retired
  when it landed.
- Workspace-wide entries **proposed on this plan's branch** (their origin is
  the plan or a subplan) are marked `proposed_here` (`(proposed on this
  plan's branch)` in the task, "from this plan" in the UI). The task asks
  whether each is still useful to other plans after landing and gives the
  retire command (`--reason 'only plan run-N needed it'`), so plan-specific
  entries stop turning workspace-wide silently. Retiring one records
  `retired` as usual.

**Scale fallback.** Above `KNOWLEDGE_REVIEW_READ_ALL_MAX` (100) active
entries, the read group keeps only the sections the plan touched: the
sections of its link matches, of entries it wrote or proposed, and of its
pending proposals. `skipped` counts the rest.

**The task.** The review is journaled as `KnowledgeReviewOpened { review }`.
The plan's orchestrator then gets one `knowledge_review` daemon notice
(delivered through the message path, which wakes a sleeping pane) with:

- both groups;
- the commands for each outcome;
- the changed files and symbols;
- the close command.

For each entry the orchestrator records one outcome with the usual
commands:

| Outcome | Recorded by |
|---|---|
| unchanged | `sambl workspace knowledge verify <kn-id>` |
| re-verified | `sambl workspace knowledge verify <kn-id> --evidence '<what you ran and what it showed>'` |
| updated | `sambl workspace knowledge propose --replace <kn-id> ...` |
| retired | `sambl workspace knowledge propose --retire <kn-id> --reason '...'` (or the user retires it) |
| promoted (plan-scoped group) | `sambl workspace knowledge propose --replace <kn-id> --plan '' --reason '...'` (content kept unless given; accepted by the user) |

While a review is open, an agent verifying one of its re-verify entries
without `--evidence` is refused. The evidence is kept on the entry
(`verified_evidence`).

**Closing.** The orchestrator lists the workarounds the plan made obsolete
and closes the review: `sambl workspace knowledge review --run R --done
[--obsolete '...']...`. Workers cannot close it. Outcomes are derived from
the journal since the review opened (`knowledge_review::outcome_of`), in this
order:

1. a pending or accepted retire proposal for the entry, or a retirement:
   retired;
2. a replace proposal, or a new version: updated (promoted for a
   plan-scoped item whose replacement has no scope);
3. a verification with evidence: re-verified;
4. a verification without evidence: unchanged;
5. otherwise: unreviewed.

Closing journals **one** `KnowledgeReviewed { review }` event with the
per-entry outcomes, notes, `closed_by` and `obsolete_workarounds`. Its
projection sets `needs_review { run_id, plan_title, review_id, since }` on
every unreviewed entry. Plan-scoped items neither promoted nor retired are
recorded as retired (`not promoted when the landing review of plan "A"
(run-N) closed`) and their entries retired with that reason, one
`KnowledgeEntryWritten` each after the review event
(`knowledge_review::expire_unpromoted`).

**Needs review.** `freshness()` returns `NeedsReview(plan)` for such
entries: `- [kn-5] NEEDS REVIEW (since plan "A" landed): ...`. They are
filled after fresh and unverified entries and before stale ones. Verifying
or rewriting the entry clears the mark.

`sambl workspace knowledge review --run R` shows the review:

- the groups, with the outcomes so far;
- the bodies of the listed entries;
- the worker reports.

`--reopen` re-opens the review (same id, same commits, outcomes reset) and
sends the task again. For a landed plan without a review, it opens one from
the plan's recorded landings.

**Journal.** `knowledge_reviews` (one row per plan, the latest review;
`CREATE TABLE IF NOT EXISTS`, no migration) and
`Snapshot.knowledge_reviews`.

**UI.** The knowledge panel marks entries "Pending landing · from
<plan>" (tooltip: only that plan and its subplans see it until it lands) and
"Needs review since <plan>". It also shows anchors, the verification
evidence and the retired reason, and sorts needs-review entries after fresh
ones. The plan view shows the landing summary under the branch line
(`KnowledgeReviewSummary`):

- whether the review is open or closed;
- the re-verify and read counts, and the outcome counts;
- the obsolete workarounds;
- a per-entry list with group, matched links, outcome and note;
- a Reopen button.

## Plan-scoped knowledge

Added 2026-10-02 (plan run-79406). Some knowledge only matters to one plan:
how to mock an endpoint that exists only on its branch, how to walk a
feature that plan builds, notes valid until it lands. Made workspace-wide,
it fills every other plan's brief and goes stale the day the plan lands.
Such entries carry a **scope**:

```rust
pub struct KnowledgeScope {
    pub run_id: RunId,
    #[serde(default)]
    pub on_land: KnowledgeOnLand, // retire | review (default)
}
```

`KnowledgeEntry.scope` and `KnowledgeProposal.scope` are serde-default
`None` (workspace-wide), so every journal written before loads unchanged
(`knowledge_without_scope_round_trips_and_scoped_entries_survive_rebuild`
in `packages/journal`, from the acme-booking export). Code:
`packages/wire/src/knowledge_sync.rs` (types), `knowledge_sync.rs`
(`scope_visible`, `version_for`, `scope_end`, settling),
`knowledge.rs` (`checked_scope`, `check_active_cap`, `can_rescope`),
`knowledge_review.rs` (the plan-scoped group), tests in
`knowledge_scope_tests.rs`.

**Visibility.** A scoped entry is seen by its plan and its subplans (the
same family walk as pending landing, `in_origin_family`), never by the
parent or a sibling: in briefs (labelled `PLAN run-N`, see
[Format](#format)), the preview, the testing section, the Verify plan and
after-landing checks, the risky-path hold, `knowledge show` (labelled
`PLAN <run-id>`; an agent sees other plans' only with `--all`) and the UI
(a "Plan · <title>" badge and a plan filter in `KnowledgePanel.tsx`).

**Writing.**

- `sambl workspace knowledge propose ... --plan <run> [--on-land retire|review]`.
  Agents scope only to their own plan (the source plan of the proposal) or
  a plan above it; the user (`add --plan`, `edit --plan`) to any plan of
  the workspace. A proposal never narrows a workspace-wide entry (only the
  user does, with `edit --plan <run>`), and another plan's agents can't
  replace or retire a scoped entry they don't see.
- `--replace` without `--plan` keeps the target's scope; `--plan ''`
  widens it to the workspace. Accepting a scope change takes the user, or
  the orchestrator of the scoped plan or a plan above it (through accept:
  the orchestrator's own proposal still needs the user). The user widens
  directly with `edit <kn-id> --plan ''` or the UI's "Make workspace-wide".
- On the wire `scope` is a patch on `KnowledgePropose` and `KnowledgeWrite`
  (`Option<Option<KnowledgeScope>>`): absent keeps, `null` widens.
- Cap: `KNOWLEDGE_PLAN_ACTIVE_MAX` = 15 active entries per plan;
  workspace-wide entries have none ([Size cap](#size-cap)).

**Expiry.** `sync_knowledge_origins` (after `RunLand`, `SessionLand`,
`SessionDiscard`, `RunSetArchived` and every two minutes while a scoped
entry is active) looks at each active scoped entry's plan
(`knowledge_sync::scope_end`):

| The scoped plan | `on_land: retire` | `on_land: review` |
|---|---|---|
| landed: every plan branch landed (or unchanged), or a session landed | retired | listed in the plan's landing review (sessions have none: retired) |
| archived (itself or its parent) before landing, discarded, or gone | to the Coordinator; undecided after 7 days, retired | same |
| open | kept | kept |

Retiring journals `KnowledgeEntryWritten` with `retired_reason` (`scoped to
plan "A" (run-7) until it landed (on-land retire)`, `scoped to plan run-7,
which ended unlanded: plan "A" (run-7) was archived before it landed`), and
clears `origin`/`landed_version` so the retirement holds for every plan. A
plan restored after archiving, before the Coordinator decided, keeps its
entries (the question is dropped); an entry retired undecided comes back
with `release`.

### Releasing a closed plan's knowledge

Added 2026-11-21 (plan run-307704, asked for by acme-booking's Coordinator:
acme-booking's kn-311943, kn-298243 and kn-169376 were pending landing on
run-107723, done with 81/81 stages and never landed, so no other plan saw
them). Code: `knowledge_release.rs`, the close trigger in
`knowledge_sync.rs` (`release_step`), the Coordinator digest in
`knowledge_orphaned.rs`, tests in `knowledge_release_tests.rs` and
`knowledge_orphaned_tests.rs`.

**Release.** `sambl workspace knowledge release <kn-id>... --reason '<why
other plans need it>' [--retire]` (`KnowledgeRelease { entry_ids, reason,
retire, by }`) makes entries scoped to a plan, or pending its landing,
workspace-wide: it clears `scope`, `origin`, `landed_version` and
`release_asked` (version + 1), so the origin sync no longer hides or
retires them, and records `released: { by, at, reason, run_id }`.
`--retire` instead does what the plan's close would have done: retire the
entry (`retired_reason` names who, the plan and the reason), or bring back
the version it replaced. Rules, checked for every entry before any is
written:

- **The plan must be closed** (`plan_open_state`): every accepted stage
  done or skipped, archived (itself or its parent), landed everywhere, a
  landed or discarded session, or gone. An open plan is refused with its
  state (`plan "A" is open: 3/5 stages done, not archived, not landed`).
  An entry scoped to one plan and pending landing on another needs both
  closed.
- **Who:** the user; any role of the entry's workspace (the Coordinator);
  the orchestrator of that plan or a plan above it. Workers and other
  agents never.
- The reason is secret-scanned; the entry's content is unchanged, so its
  own scan is not repeated.
- An entry retired undecided (still `release_asked`) is brought back by a
  release; anything else retired stays retired.

`sambl workspace knowledge show` prints `released workspace-wide <date> by
<who> (plan <run> closed): <reason>`, and the knowledge digest names it
`(released workspace-wide by role:coordinator)`. The user can still widen
any entry directly with `edit <kn-id> --plan ''`; `release` is the way for
roles and orchestrators, and keeps the record.

**Close trigger.** When a plan closes without landing (archived unlanded,
its plan branch deleted unlanded, a session discarded), the origin sync no
longer retires its scoped and pending-landing entries at once. It marks
each `release_asked: { run_id, reason, at }`. Three minutes after the
first mark (`ORPHANED_DIGEST_WAIT_MS`, so plans archived by the dozen make
one digest) `role:coordinator` gets one `knowledge_orphaned` message
(`knowledge_orphaned.rs`, on the Coordinator's role run) grouped by plan:
the plan's state (why it closed, stages done) and each entry's id, section
and title, with the commands to read, release or retire them. The newest
digest's time is the cut-off, so each mark is listed once; after a daemon
restart the first duty pump sends what waited. The Coordinator's daily
wake adds plans whose stages are all done, unlanded and unarchived 24
hours after their last attempt finished, that hold scoped or
pending-landing entries (run-107723's case), and the entries still
waiting for a decision. A landed plan sends nothing, also once archived:
archiving drops its landed plan branch records, and the origin sync puts
them back from the journal's `RunLanded` events (`sync_snapshot`), so its
`on_land: review` entries stay with its landing review. The entries stay hidden from other plans meanwhile (scope and
origin unchanged); `show` labels them `RELEASE DECISION`. Nothing is lost
silently: undecided after `KNOWLEDGE_RELEASE_WAIT_DAYS` (7) days, each is
retired (or gets its replaced version back) with a reason saying nobody
decided, stays listed with `show --all`, and a release still brings it
back. A plan opened again (restored from archive) drops the question.
Entries with `on_land: retire` of a plan that landed retire as before, and
landed plans keep their landing review.

**Landing review.** `on_land: review` entries of the landed plan form the
plan-scoped group ([Landing review](#landing-review)): promote
(`propose --replace <kn-id> --plan ''`, outcome `promoted`) or retire;
left unreviewed they are retired when the review closes.

**Briefs.** `knowledge::WORKER_PROPOSE_LINE` and the orchestrator system
prompt carry one rule: `--plan <this plan's run id>` for what only holds on this
plan's branch until it lands (`--on-land retire` if useless after landing),
workspace-wide for what holds on the base for every plan. Plan notes stay
what the orchestrator writes for its own workers; scoped knowledge is what
workers learn.

**Unlanded test commands (fixed with this stage).** `testing_brief.rs`
(`test_command_entries`), `checks.rs` (`test_command_sets`) and `risky.rs`
(`risky_entries`) read the workspace's entries without
`knowledge_sync::version_for`, so another plan's unlanded `test-commands`
entry (acme-booking's kn-79357, pending landing on run-29524) reached every
plan's workers and checks, and its risky paths held their merges. They read
`knowledge::run_knowledge` now
(`another_plans_unlanded_or_scoped_test_commands_never_reach_a_brief`).

## Risky paths

Added 2026-09-30 with testing levels. A `risky-paths` knowledge entry names a
repo-relative glob and the minimum testing level a change to it needs; its
body says why. The daemon enforces it when a worker finishes, from the
attempt's actual diff, whatever level the orchestrator chose.

```rust
pub struct RiskyPath {
    pub glob: String,          // repo-relative, `/`-separated
    pub min_level: TestLevel,  // change-only, affected or full
}
// KnowledgeEntry / KnowledgeProposal / KnowledgeEdit gain
//   risky: Option<RiskyPath>   (set exactly on section `risky-paths`)
// Multi-repo workspaces: the entry's `repos` limit it (empty = every repo).
```

Globs: `*` and `?` match within one path segment, `**` any number of
segments, and a pattern also covers everything below a directory it names
(`packages/journal` = `packages/journal/**`). Globs are anchored at the repo
root: `**/migrations/*.sql` for any depth. The title defaults to the glob.
`hotfix` is refused as a minimum (it would hold nothing back). Nothing is
seeded; entries go through the usual propose/accept flow or the user's
direct writes.

Examples for this repository (battle):

| Glob | Min level | Why |
| --- | --- | --- |
| `packages/journal` | full | Journal schema and migrations: every older journal must still load and replay (schema 5 today). |
| `packages/natives/src/conpty.rs` | full | ConPTY: every agent and terminal pane launches through it; a hang here stalls panes (ADR-005). |
| `packages/daemon/src/lib.rs` | affected | Pane launch, worker done, merging and landing live here. |
| `packages/daemon/src/worktrees.rs` | affected | Merge, landing and checkout removal (link-safe deletes). |
| `packages/daemon/src/multirepo.rs` | affected | Multi-repo landing and merges. |

```sh
sambl workspace knowledge add --section risky-paths --glob packages/journal \
  --min-level full --body "Journal schema and migrations: every older journal must still load and replay."
sambl workspace knowledge propose --section risky-paths \
  --glob packages/natives/src/conpty.rs --min-level full \
  --body "Every pane launches through ConPTY; a hang stalls panes (ADR-005)." \
  --reason "..."
```

### Enforcement at worker done

1. Before anything merges, the daemon lists the files the attempt changed
   against its fork base: `git diff --name-only --no-renames <fork>...HEAD`
   in each checkout (the plan-branch tip recorded at dispatch; per repo in a
   multi-repo attempt; a legacy attempt diffs its branch against the user's
   checkout). Serving, this runs before the daemon lock is taken; the diff
   is only taken when the workspace has risky paths. A failing diff is
   logged and does not hold the merge.
2. Each changed file is matched against the active risky paths of the
   workspace whose minimum is above the attempt's level (and above a level
   the user accepted for the stage, `Stage::risk_accepted`). No match: the
   merge goes ahead as before.
3. A match within the plan's max level: nothing merges; the attempt's level
   is raised to the highest minimum (`AttemptTestLevelRaised`, source
   `risky-paths`, with each file, glob, level and reason). A live worker
   gets a `risky_paths` message (which files, the new level and what to run
   for it) and worker done fails with the same text; the worker tests at the
   new level and calls worker done again, which then merges. The
   orchestrator gets a notice.
4. A match above the plan's max level (hotfix plans: max level hotfix): the
   level is not raised. A `risky-ceiling` attention item on the step asks
   the user to allow the level for this step or accept the risk; the worker
   is told to wait for the answer.
5. The worker has exited (at done, or later while held): the attempt is
   cancelled with its checkout kept, the step is blocked (so it never reruns
   at the old level), and a `risky-rerun` item offers "Rerun at level X".

The user answers either item with `AttemptRiskyResolve` (UI buttons, or
`sambl plan risky --run R --attempt A --allow|--accept-risk`; agents are
refused):

- allow / rerun: the step's level becomes X (`StageEdited`, set by the
  user, reason `risky paths: <globs>`); a live worker is raised and told to
  test and finish again, otherwise the step is queued and dispatched again,
  continuing from the kept checkout;
- accept the risk: `StageRiskAccepted` records X on the step; a live worker
  is told to finish again, otherwise the step reruns at its level. Risky
  paths up to X no longer hold that step.

### Recording misses

`KnowledgeProposeRiskyMiss` (`sambl workspace knowledge miss --run R --stage S
--check '<failing check>' --file <rel>... [--level L] [--glob G] [--min-level
M] [--repo R]`) is for final verification: a failure traced to a step run at
a low level becomes a normal `risky-paths` proposal. Defaults: the level the
step's newest attempt ran at, the files' deepest common directory (`dir/**`,
or the file itself), and the next level up; a step that ran at full is
refused. The user (or the plan's orchestrator) accepts it like any proposal.

## Test commands and the worker testing brief

Added 2026-09-30 with testing levels. A `test-commands` knowledge entry says
what to run at each testing level in this workspace; every worker brief gets
a generated "Testing for this stage" section from it and the stage's level.
Stage specs no longer need hand-written testing paragraphs; when a spec has
one anyway, the section says it wins.

```rust
pub struct TestCommands {     // wire: packages/wire/src/testing.rs
    pub hotfix: Vec<String>,
    pub change_only: Vec<String>,
    pub affected: Vec<String>,  // added on top of change_only
    pub full: Vec<String>,      // added on top of affected
    pub e2e: Vec<String>,       // run at full when relevant, else deferred
    pub real_agent: Vec<String>,// run as the plan's real-agent rule says
}
// KnowledgeEntry / KnowledgeProposal / KnowledgeEdit gain
//   test_commands: Option<TestCommands>  (set exactly on `test-commands`)
// The body holds the notes and may be empty; the title defaults to
// "Test commands". Multi-repo: `repos` limits an entry to some repos.
```

Each list is the level's own additions: a stage at `affected` runs
`change_only` and `affected`, at `full` also `full`; `hotfix` runs only its
own list. Commands are one line each, at most 12 per list and 2000 characters
each (as for `sambl check run --commands`; it was 300 until 2026-12-05, only
to keep briefs short), secret-scanned like bodies. Briefs and the
orchestrator's knowledge block show a command over 300 characters cut, with
"cut here from N characters"; what runs is always the whole command, and
`sambl workspace knowledge show --section test-commands` shows it. Placeholders the worker fills in:
`{changed_files}`, `{changed_packages}`, `{test_filter}`; the brief explains
the ones its commands use.

A command can carry its own check limits, beating the testing settings'
no-output and command limits (see testing-levels.md, Check command limits):
a leading `[sambl no-output=<minutes> command-limit=<minutes>]`, either or
both, whole minutes, 0 = off, for example
`[sambl no-output=60] node scripts/verify-silent-e2e.mjs` or
`[sambl command-limit=60] npx ng test --watch=false`. The daemon takes it
off where it turns the entry into check steps (`checks::place_commands`), so
the shell, the check host, the log, the setup-state key and placeholders see
the bare command; the step keeps the limits (`CheckCommand::limits`). An
unclosed or empty annotation, an unknown limit, a repeated one or a value
that is not whole minutes (0..1440) refuses the write or proposal with the
command and the reason (`split_command_limits`, run by
`TestCommands::normalized`), never a limit silently ignored. A command
without one behaves as before.

Workers don't see `test-commands` entries in their knowledge block (the
generated section has them); orchestrators do, as one line per entry.

### Check environment: SAMBL_CHECK_LEVEL, SAMBL_BASE, SAMBL_STAGE_BASE and SAMBL_RELEASED

Every check command, here and on a check host, gets:

- `SAMBL_CHECK_LEVEL`: the level the check runs at, `hotfix`,
  `change-only`, `affected` or `full`. A worker's check: its `--level`, else
  the stage's level. Verify plan, `--final` and after-landing checks run the
  full level and get `full`; so does a check with no level. The check log
  shows it as `# SAMBL_CHECK_LEVEL=<level>`. Setup commands a check runs
  get it too: the workspace's setup command in a Verify plan or
  after-landing checkout, and the setup step on a check host (the
  workspace's setup command or the host's `--setup`). A setup the host
  skips ("dependencies unchanged since check-N") runs nothing.
- `SAMBL_BASE` / `SAMBL_BASE_<REPO>`: the plan base to diff against
  (daemon-ops.md, Checks). It is the merge-base with the plan's base
  branch, so a repo an earlier stage of the plan changed counts as changed
  in every later stage.
- `SAMBL_STAGE_BASE` / `SAMBL_STAGE_BASE_<REPO>` (named like the bases),
  for checks of a stage attempt only: the commit the attempt started from
  in that repo (its checkout's HEAD when the attempt began; for a reused
  worker, when this attempt began). `git diff --quiet
  "$SAMBL_STAGE_BASE_<REPO>" HEAD` tells whether this stage touched the
  repo. Unset for Verify plan, after-landing and checks without an attempt,
  for a repo the attempt has no start commit for, and on a check host
  without that commit. The check log shows `# SAMBL_STAGE_BASE_<REPO>=<sha>
  (start of attempt-N)` or why it is not set.
- `SAMBL_RELEASED` / `SAMBL_RELEASED_<REPO>` (named like the bases): the
  commit of the repo's last release that went through, a Push whose push
  and every step after it passed (`sambl release last`). Unset for a repo
  never released; on a check host only set when that commit is in the repo
  there. The check log shows `# SAMBL_RELEASED_<REPO>=<sha> (last release,
  brief-N, 2 days ago)`. A release train script can skip a repo whose tree
  is still the released one:
  `[ "$(git rev-parse HEAD^{tree})" = "$(git rev-parse "$SAMBL_RELEASED^{tree}")" ] && exit 0`.
  Sambl does the same for check reuse on its own: a repo at its released
  tree counts as passed at full for the commands of that repo that passed
  in the check that released it ("unchanged since release brief-N
  (check-N)", daemon-ops.md, Checks).
- `SAMBL_CHECK_ID` and `VERIFY_OUT` (the command's output folder).

Values of these in the daemon's environment, or in a check host's
`env.sh`, never reach a command. The level lets one script stand in for a
changed-tests command and its whole-suite fallback without running the
suite twice: put it in the `change_only` list (it then runs at every level
from change-only up) and leave `npm test` out of `affected` and `full`:

```sh
#!/bin/sh
# scripts/test-level.sh: related tests at change-only, the whole suite above.
case "${SAMBL_CHECK_LEVEL:-full}" in
affected | full) exec npm test ;;
esac
files=$(git diff --name-only "${SAMBL_BASE:-origin/main}" -- 'src/*.ts')
[ -n "$files" ] || { echo "no changed source files: nothing to test"; exit 0; }
exec npx jest --findRelatedTests $files
```

A check host runs it as is. Local checks on Windows run commands through
`cmd.exe`, where `bash` may reach WSL: there the same logic goes in a node
script (`process.env.SAMBL_CHECK_LEVEL`) or a `.cmd` (`%SAMBL_CHECK_LEVEL%`).

### The generated section

`testing_brief::testing_section` (`packages/daemon/src/testing_brief.rs`)
builds it from the attempt's level (`AttemptTestLevel`: level, source,
reason, risky matches), the plan's effective testing values and the
workspace's command sets:

- the level and why: its source (`set for this stage`, `from plan`, ...) and
  the stage's one-line reason; after a risky-path raise, every file, glob,
  level and reason that raised it;
- Run: the commands for the level (bare, with their own limits in plain
  words: "own limits: stopped after 60 min without output", and a line on
  keeping them with `--commands`), plus ONE reproducing test at hotfix and
  the workspace's e2e scripts "relevant to this stage" at full, and one
  line that `sambl check run` gives each command
  `SAMBL_CHECK_LEVEL=<level>`. Without
  commands for the level, the generic description of the level
  (`TestLevel::what_to_run`) and a line asking the worker to propose the
  workspace's commands;
- Do not run: the higher levels' commands, `TestLevel::what_not_to_run`, the
  e2e scripts below full ("write the e2e script the stage needs, but leave
  running it to the final verification"), and no sleep-polling of long runs;
- the real-agent rule of the plan (never / final-only / every-stage) with
  the workspace's real-agent checks;
- the notes of the entries;
- the time budget of the level with its source, and the over-budget
  multiple;
- "list every check you did not run ... under Deferred to final
  verification in your `sambl worker done` summary".

It goes into the first brief after the specification, into the prompt of a
reused worker's next stage, and, regenerated at the new level, into the
`risky_paths` message (and the worker done refusal) when risky paths raise
an attempt's level or the user allows a higher level.

### Over budget

The stall check (every 15 s) also compares each live running attempt's age
(`started_at`) with its level's budget times the plan's
`over_budget_multiple` (testing setting, default 3, 1..20, same chain as the
budgets). Past it, and not stalled (stalled workers get `worker-stalled`
instead), the attempt gets an `over-budget` attention item. Nothing is ever
stopped. The item is raised once per level: it clears when the attempt ends
or its level is raised past it, and the user can dismiss it
(`attention-dismiss`).

### Example: this repository (battle)

```sh
sambl workspace knowledge propose --section test-commands \
  --hotfix 'cargo build -p {changed_packages}' \
  --hotfix 'cargo test -p {changed_packages} {test_filter}' \
  --change-only 'cargo build' \
  --change-only 'cargo fmt --all -- --check' \
  --change-only 'cargo clippy -p {changed_packages} --all-targets' \
  --change-only 'cargo test -p {changed_packages} --lib -- {test_filter}' \
  --change-only 'npx tsc --noEmit -p . (from packages/ui, when the UI changed)' \
  --change-only 'npx vitest run {changed_files} (from packages/ui: the changed and related test files)' \
  --affected 'cargo test -p {changed_packages}' \
  --affected 'npx vitest run (from packages/ui, when the UI changed)' \
  --full 'cargo test --workspace' \
  --full 'npm test (from packages/ui)' \
  --e2e 'node packages/ui/scripts/verify-<feature>-e2e.mjs (isolated daemon, own port)' \
  --real-agent 'node packages/ui/scripts/verify-session-fixes-e2e.mjs (real Claude login, about 2 min)' \
  --body '...' --reason '...'
```

## Secrets policy

**Never store credentials. Store where they live.** Allowed: "the dev DB
password is in `.env.local` (`DB_PASSWORD`), copied from 1Password item
'Acme dev'". Refused: the password.

- **Daemon-side scan, before append.** The journal is append-only, so a
  secret that reached it can't be removed by editing the entry. That makes
  the pre-append check the control that matters. `knowledge::secret_findings(text)
  -> Vec<&'static str>` runs over title, body and reason of every
  `KnowledgePropose`, `KnowledgeResolve { edit }` and `KnowledgeWrite`, without
  new dependencies (plain string scanning; the daemon has no `regex` crate).
  It refuses:
  - PEM blocks (`-----BEGIN ` … `PRIVATE KEY-----`);
  - known token shapes: `AKIA`/`ASIA` + 16 uppercase alphanumerics, `ghp_`,
    `gho_`, `github_pat_`, `glpat-`, `xox[abprs]-`, `sk-`/`sk_live_`/`rk_live_`
    followed by ≥ 20 token characters, `AIza` + 35;
  - JWTs (three dot-separated base64url parts, the first two starting `eyJ`);
  - URLs with inline credentials (`scheme://user:pass@host`);
  - `KEY=value` / `key: value` where the key contains `PASSWORD`, `PASSWD`,
    `SECRET`, `TOKEN`, `API_KEY`, `APIKEY`, `PRIVATE_KEY` or `CONNECTION_STRING`
    and the value is ≥ 6 characters and not a placeholder (`$VAR`, `${VAR}`,
    `%VAR%`, `<...>`, `***`, `...`, `changeme`, `example`).
- The refusal says why and what to write instead: `knowledge looks like it
  contains a secret (API token). Describe where it lives (file and variable
  name, vault item) instead of its value.`
- **Prompts** (worker brief line and orchestrator block header) repeat the
  rule.
- **UI**: the editor runs the same checks (`knowledge-model.ts
  secretFindings`, kept in sync by a shared test fixture of strings) to warn
  while typing. The daemon's refusal is authoritative.
- **Accidents**: if a secret slips past the scan, editing the entry hides it
  from snapshots and prompts, but the event keeps it. The only remedy is to
  rotate the credential. The knowledge view says so next to the Retire
  action. Journal rewriting is out of scope. The journal lives in OS app data,
  never in a synced tree (`c4.md`).
- Knowledge isn't exported anywhere. It stays in the local journal and the
  local snapshot endpoint.

## CLI surface

Additions to `packages/cli/src/main.rs` and its usage text.

Plans:

```
sambl plan create --title <t> [--root <dir>] [--parent <run>] [--wait-for <run>[,<run>]] [--wait-until done|landed] [...existing]
    --parent defaults the root to the parent's root.
sambl plan edit --run <id> [--title <t>] [--parent <run>|""] [--wait-for <run>,...|""] [--wait-until done|landed] [common]
    Without --stage it edits the plan (new `run-edit`); with --stage it edits a stage as today.
    --parent "" makes the plan top-level; --wait-for "" clears its waits.
sambl plan list [--root <dir>] [--flat] [--json] [common]
```

`plan list` text output becomes a tree. Children are indented under their
parent, ordered by creation; each parent line shows the aggregate:

```
run-10  running   "Acme Admin"  root C:/src/acme  3 subplans · 4/11 steps (1 running, 1 waiting)
  run-11  running   "A"  3 stages (2 done, 1 running)
  run-12  waiting   "B"  waits for run-11 (done)  4 stages (4 queued)
  run-13  ready     "C"  4 stages (4 queued)
run-14  done      "Hotfix"  root C:/src/acme  2 stages (2 done)
```

`--flat` keeps today's lines. `--json` stays a flat array (compatible) with
added fields: `parent`, `children` (ids), `waits` (`[{run_id, until,
released}]`), `waiting` (bool), `workspace_name`, and for parents `aggregate`
(`{status, done, total, percent, children}`).

Workspace:

```
sambl workspace rename [--root <dir> | --workspace <id>] --name <n> [common]   (--name "" restores the folder name)
sambl workspace show [--root <dir> | --workspace <id>] [--json] [common]         (id, display name, root, plans, base branches, knowledge counts)
```

`sambl up --name <n>` keeps naming the plan and, when the workspace is new,
also sets the workspace display name. `RunCreate` gains `workspace_name`,
applied only to a new workspace, like `base_branches`.

Knowledge. The workspace defaults to the `$SAMBL_RUN_ID` plan's workspace,
else `$SAMBL_WORKSPACE_ID` (a role's pane), else the current directory (as
`plan create`'s root):

```
sambl workspace knowledge show [--root|--workspace] [--section <s>] [--plan <run> | --plan ''] [--run <id>] [--pending] [--all] [--json]
    --pending: pending proposals; --all: include retired, and entries scoped to plans outside the
    viewer's family. Text output is the injected rendering, uncapped; scoped entries are labelled
    PLAN <run-id>. The viewer is $SAMBL_RUN_ID or --run; without one (the user, a role's pane) every plan's show.
sambl workspace knowledge show <kn-id|kp-id>... [--json]
    Entries and proposals in full, retired and resolved ones too, from any pane.
sambl workspace knowledge propose --section <s> --title <t> --body <b> --reason <r> [--path <p>]... [--cli <verb>]... [--setting <key>]... [--command <cmd>]... [--repos <rel>,<rel>] [--plan <run> [--on-land retire|review]] [--replace <kn-id> | --retire <kn-id>]
    Prints the proposal id. Author/source come from SAMBL_AGENT_ID/RUN_ID/ATTEMPT_ID. With --replace,
    what is not given is kept (section, title, body, paths, repos, anchors, scope); --plan '' widens.
sambl workspace knowledge accept <kp-id> [--title <t>] [--body <b>] [--section <s>] [--note <n>]
sambl workspace knowledge reject <kp-id> [--note <n>]
sambl workspace knowledge add --section <s> --title <t> --body <b> [--path <p>]... [--repos ...] [--plan <run> [--on-land retire|review]] [--pin]   (user only)
sambl workspace knowledge edit <kn-id> [--section <s>] [--title <t>] [--body <b>] [--path <p>]... [--plan <run> | --plan ''] [--on-land retire|review] [--pin | --unpin]  (user only)
sambl workspace knowledge retire <kn-id>                                                          (user only)
sambl workspace knowledge verify <kn-id> [--evidence <what you ran and saw>]
sambl workspace knowledge review [--run <id>] [--reopen | --done [--obsolete <workaround>]...] [--json]
    The plan's landing review: groups, outcomes so far, worker reports; --reopen sends the task again; --done closes it.
    From a role's pane without --run: the workspace's open review; its closer shows as role:<slug>.
sambl workspace knowledge release <kn-id>... --reason <r> [--retire]
    A closed plan's scoped or pending-landing entries become workspace-wide (--retire: retired as its close would);
    the user, a role of the workspace or the orchestrator of that plan or a plan above it.
sambl workspace knowledge flag <kn-id> --reason <r>
sambl workspace knowledge lint [--root|--workspace] [--json]
    Read-only: duplicate groups, dated, long, unlinked, stale and never-shown entries (see Size cap).
```

`--body -` reads the body from stdin, since multi-line bodies are awkward as
literal arguments, and Claude Code's `Bash(sambl:*)` pre-approval forbids
shell expansion (`SAMBL_LITERAL_ARGS`). `accept`, `reject`, `add`, `edit` and
`retire` send `by` = `SAMBL_AGENT_ID` when set. The daemon then applies the
role rules, so an orchestrator's `accept` of its own proposal is refused with
"needs the user".

## Protocol and snapshot changes

All in `packages/wire/src/lib.rs`, then `emit_schema` and `npm run gen:wire`.

Commands:

| Command | Fields | Notes |
|---|---|---|
| `RunCreate` (extended) | `+ parent: Option<RunId>`, `+ waits: Vec<PlanWaitSpec>`, `+ workspace_name: Option<String>` | All `#[serde(default)]`. The family is validated before anything is appended. |
| `RunEdit` (new) | `run_id`, `title: Option<String>`, `parent: Option<String>` (`""` = top-level), `waits: Option<Vec<PlanWaitSpec>>` | `None` = unchanged. Validates the final state, then emits only the events for what changed. |
| `WorkspaceRename` (new) | `workspace_id`, `name` | Trimmed, ≤ 80 chars, `""` = reset. Emits `WorkspaceSettingsChanged`. Unknown workspace refused as in `set_disk_settings`. |
| `KnowledgePropose` (new) | `run_id`, `agent_id: Option`, `attempt_id: Option`, `target: Option<KnowledgeId>`, `retire: bool`, `section`, `title`, `body`, `paths`, `repos`, `reason` | See the write flow. |
| `KnowledgeResolve` (new) | `proposal_id`, `accept: bool`, `by: Option<AgentId>`, `edit: Option<KnowledgeEdit>`, `note: Option<String>` | `KnowledgeEdit { section, title, body, paths, repos }`, all optional. |
| `KnowledgeWrite` (new) | `workspace_id`, `entry_id: Option`, `section`, `title`, `body`, `paths`, `repos`, `retire: bool`, `by: Option<AgentId>` | User only. |
| `KnowledgeMark` (new) | `entry_id`, `verify: bool`, `stale_reason: Option<String>`, `by: Option<AgentId>` | |
| `KnowledgePin` (new) | `entry_id`, `pinned: bool`, `by: Option<AgentId>` | user only; content unchanged |

`PlanWaitSpec { run_id, until: WaitUntil }` is the input form of `PlanWait`,
without the latch.

Events (each gets an `event_kind` name and a `Journal::project` arm):

| Event | Projection |
|---|---|
| `RunRetitled { run_id, title }` | `patch_run` title |
| `RunParentSet { run_id, parent: Option<RunId> }` | `patch_run` parent |
| `RunWaitsSet { run_id, waits: Vec<PlanWait> }` | `patch_run` waits (kept entries carry their `released_at`) |
| `RunWaitReleased { run_id, wait_for, at }` | `patch_run` sets `released_at` on the matching entry |
| `KnowledgeProposed { proposal }` | insert into `knowledge_proposals` |
| `KnowledgeProposalResolved { workspace_id, proposal_id, status, by, at, note }` | patch the proposal |
| `KnowledgeEntryWritten { entry }` | upsert into `knowledge`; replaces the previous record |

`WorkspaceSettingsChanged` is reused for renames. `RunCreated` carries
`parent`/`waits` inside `Run`.

Snapshot:

```rust
pub struct Snapshot {
    // ...existing...
    #[serde(default)]
    pub knowledge: Vec<KnowledgeEntry>,            // active and retired
    #[serde(default)]
    pub knowledge_proposals: Vec<KnowledgeProposal>, // pending only
}
```

Runs carry `parent` and `waits`; `workspace_settings` carries
`display_name`. Snapshots from older daemons deserialize with defaults.
Attention kinds added: `plan-wait`, `knowledge-proposals`. Message types
added: `plan_wait_released`, `child_plan_finished` (to the parent's
orchestrator when a child finishes), `knowledge_proposed`.

## UI changes

- **`runs-model.ts`**: `RunSummary` gains `parent?: string | null`,
  `waits?: PlanWait[]`, `workspaceName?: string` (display name) and
  `groupArchived?: boolean` (parent archived). `workspaceLabel(root, fallback,
  displayName?)` returns the display name first. New `planTree(group):
  { run, children }[]` (top-level plans in snapshot order, children under
  them), `effectivelyArchived(run)`, `siblingsOf(runs, runId)`.
  `activePlanOrder`/`cyclePlanId` walk the tree order, so Mod+Alt+↑/↓ follows
  what the sidebar shows.
- **`plan-status.ts`**: `PlanStatus` gains `'waiting'` (`PLAN_STATUS_LABEL`:
  `Waiting`), `planStatus(stages, { paused, waiting })`, new
  `groupStatus(parentStages, children)` per [Aggregated
  progress](#aggregated-progress), `waitLabel(run, runs)` ("Waiting for A").
- **`store.ts`**: `applySnapshot` maps `parent`, `waits`, workspace display
  names (`workspaceNames` from `workspace_settings`), `knowledge` and
  `knowledgeProposals`; new `useGroupStatus(runId)` beside `usePlanStatus`.
  Actions: `createRun(name, root, baseBranches?, parent?)`, `editPlan(runId,
  { title?, parent?, waits? })` (`run-edit`), `renameWorkspace(workspaceId,
  name)`, `openKnowledge(workspaceId | null)`, `resolveKnowledge(id, accept,
  edit?, note?)`, `writeKnowledge(...)`, `markKnowledge(...)`, each with an
  error slot like `planSettingsErrors`. Offline disables writes; demo data
  (`loadDemo`) gets one parent with three children and a few knowledge entries
  and proposals.
- **`Sidebar.tsx`**: nested plan tree. `planRow` renders top-level plans; a
  parent has a caret and its children in an indented `role="group"`
  (`aria-label="Subplans of …"`). Its `PlanItemBody` uses `useGroupStatus`
  and shows the aggregate segments, `done/total` and a "3 subplans" tooltip.
  Waiting children show a clock dot and `waits for A`. The plan row menu adds
  **New subplan** (on top-level plans, the same inline form as "New plan",
  passing `parent`). The workspace row adds **Rename** (pencil, inline
  input; Enter saves, Escape cancels, empty resets) and **Knowledge** (book
  icon with a pending-proposal badge). Labels use the display name
  everywhere, and the folder path stays in the `title` tooltip.
- **`PlanSettingsPanel.tsx`**: new "Group" field: **Parent plan** select
  (top-level plans of the workspace without a parent, or "None"; disabled
  for plans that have children) and **Wait for** (multi-select of siblings)
  with **Until** `Done | Landed`. Errors from `run-edit` (cycle, depth) show
  in the field. Plans can't be renamed today; the panel header's title
  becomes an input that sends `run-edit` with `title`.
- **New `KnowledgePanel.tsx`** (dialog, mounted in `App.tsx` beside
  `SettingsModal`), plus **`knowledge-model.ts`** (grouping by section, sort,
  stale derivation from `verified_at`/`stale`, `secretFindings`, limits):
  - header: workspace display name, entry count, rendered size vs the worker
    cap ("4.1 / 6 KB injected into workers");
  - **Pending proposals** first: author role and agent, source plan and stage
    (links via `openStage`), reason, and for edits a before/after diff
    against the current entry. Actions: **Accept**, **Edit & accept**
    (inline editor), **Reject** (optional note);
  - entries grouped by section, with a badge for stale / unverified N days,
    `updated 2026-09-20 by worker attempt-46468 (plan "Acme UI", stage
    "Screenshots")`. Actions: **Edit** (inline editor, live secret warning),
    **Verify**, **Flag stale**, **Retire** (with the secret-rotation
    reminder);
  - **Add entry** button; "Show retired" toggle.
- **`Home.tsx`**: `workspaceHeading` uses the display name. Parent plans
  render one `PlanCard` with the aggregate and a compact child list.
  "Needs you" includes `knowledge-proposals` and `plan-wait` attention (via
  `attention-model.ts`), opening the knowledge panel / plan settings.
- **`TopBar.tsx`**: crumb shows the display name and, for a child,
  `Parent › Child`.
- **`SettingsModal.tsx`**: `WorkspaceBases` label uses the display name; a
  "Workspace name" field there too.
- **`Palette.tsx`**: "Rename workspace…", "Workspace knowledge", "New
  subplan".
- **`CreateWorkspace.tsx`**: optional "Name" field → `run-create.workspace_name`.

## Orchestrator context changes

`orchestrator_context_prompt` becomes
`orchestrator_context_prompt(run: &Run, ctx: &PlanContext, settings)`. It
takes a `PlanContext { workspace_name, family: String, knowledge: String }`
built in `spawn_session` by the new `Daemon::plan_context(run, audience)`.
Existing tests keep their assertions on run id, title, root and granularity.

Added lines (each list capped at 12 plans, then `…and N more`):

```
Workspace: acme-booking (display name; folder C:/src/acme-booking)
Parent plan: "Acme Admin" (run-10) — running, 4/11 steps.
Sibling plans (same parent):
- run-11 "A" — running, 2/3 steps
- run-13 "C" — ready, 0/4 steps
This plan waits for: run-11 "A" until done — not released; its stages will not start before that.
Child plans: none.
Plans and statuses change: refresh with `sambl plan list --root C:/src/acme-booking`.
```

For a top-level plan, "Sibling plans" lists the other top-level plans of the
workspace, with their children counted. For a parent it lists children with
their waits. Archived plans are left out.

Rules added to the orchestrator prompt text:

- It may **read** any plan of the workspace at any time (`plan list`); the
  existing rule still applies to **writes**: other plans only when the user
  asks.
- When the user asks to split work into subplans:
  `sambl plan create --title '...' --parent <own run id>`, and
  `--wait-for <sibling>` where one subplan needs another's result. It says
  whether the dependency needs the sibling **landed**, or the stacking
  recipe (`sambl plan base --run <child> --branch sambl/plan/<sibling>`).
- While its plan waits, it may draft and propose stages; they start when the
  wait releases (Auto) or when the user starts them (Manual).
- Knowledge: review `knowledge_proposed` notices for its own and child plans
  (accept, edit & accept, reject). Propose its own discoveries (the user
  accepts those). Never include secret values.

Live notices keep a long-lived orchestrator current without relaunching:
`plan_wait_released`, `child_plan_finished` (to the parent's orchestrator:
`Subplan "A" (run-11) finished: 3/3 steps. Group: 4/11`) and
`knowledge_proposed`; changed knowledge arrives as a digest, never typed as a
turn of its own (Live sessions).

## Implementation file by file, per stage

The stages are sequential except where marked. Stages 2–4 each touch
`packages/daemon/src/lib.rs` heavily, so they must not run in parallel.

### Stage 2: Wire, journal and migration

- `packages/wire/src/lib.rs`: `Run.parent`, `Run.waits`, `PlanWait`,
  `PlanWaitSpec`, `WaitUntil`, `MAX_PLAN_WAITS`;
  `WorkspaceSettings.display_name`; knowledge ids, enums, structs and limit
  constants; `Command::{RunEdit, WorkspaceRename, KnowledgePropose,
  KnowledgeResolve, KnowledgeWrite, KnowledgeMark}`, `RunCreate` fields;
  `Event::{RunRetitled, RunParentSet, RunWaitsSet, RunWaitReleased,
  KnowledgeProposed, KnowledgeProposalResolved, KnowledgeEntryWritten}`;
  `Snapshot.{knowledge, knowledge_proposals}`. Every `Run { .. }` literal in
  the daemon, CLI tests and journal tests gets `parent: None, waits: vec![]`
  (or `..` defaults via a `Run::new` helper if that is less churn).
- `packages/wire/tests/*`: schema round-trip of old JSON (no new fields)
  into the new types.
- `packages/wire/schema/*.schema.json` regenerated (`cargo run -p sambl-wire
  --bin emit_schema`); `packages/ui/src/wire/*.ts` regenerated (`npm run
  gen:wire`); `packages/ui/src/wire-types.test.ts` updated.
- `packages/journal/src/lib.rs`: tables `knowledge`, `knowledge_proposals` in
  `open`, `open_in_memory` and `rebuild_projections`; `schema_version` `3`;
  `project` arms for all seven events (`patch_run` for the run ones);
  `event_kind` names; `knowledge()`, `knowledge_proposals(pending_only)`;
  `snapshot()` fills the new fields. Tests: legacy `RunCreated` replays with
  `parent: None`; the latch survives `rebuild_projections`; knowledge
  write/resolve/replace survive rebuild; `WorkspaceSettingsChanged` with and
  without `display_name`.
- No behaviour change: the daemon rejects the new commands with "not yet
  implemented" until stages 3–4.

### Stage 3: Daemon, subplans and gating

- `packages/daemon/src/lib.rs`:
  - `execute`: `RunCreate` validates `parent`/`waits`
    (`validate_plan_family`), defaults the root to the parent's, and sets
    `workspace_name` for a new workspace; `RunEdit` (new arm), emitting
    `RunRetitled`/`RunParentSet`/`RunWaitsSet`, then
    `reconcile_runnable_stage`.
  - New `validate_plan_family`, `plan_finished`, `plan_landed`,
    `plan_wait_reason`, `release_plan_waits`, `reconcile_dependents`,
    `effectively_archived`.
  - `reconcile_runnable_stage`: `release_plan_waits` first, then the
    archived and wait checks after the pause/Manual check.
  - `PlanUpdateStage`: refuse Start while waiting; `reconcile_dependents`
    after `Done`/`Skipped`. `PlanRemoveStage`: `reconcile_dependents`.
  - `RunSetArchived`: on archive, raise `plan-wait` items for dependents of an
    unfinished plan; on restore, reconcile the plan and its children and clear
    those items.
  - `land_run` (2121): `reconcile_dependents` after `RunLanded` (appended
    at 2343).
  - `WorkerDone`: `child_plan_finished` notice when the finishing run is a
    child and now `plan_finished`.
  - Daemon notices: a helper `daemon_notice(run_id, message_type, subject,
    body)`, extracted from the `RunSetPaused` code (≈2060), used for all new
    notices.
- `packages/daemon/tests/http_roundtrip.rs`: `run-edit` over HTTP.
- Tests in `lib.rs` (`mod tests`), listed under [Tests](#tests-to-add).

### Stage 4: Daemon, workspace rename, knowledge and prompts

- New `packages/daemon/src/knowledge.rs` (`mod knowledge;` in `lib.rs`):
  `validate_proposal`, `validate_entry_fields`, `secret_findings`,
  `author_for(agent_id, run)` (role resolution using the journal),
  `can_resolve(author, proposal, runs)`, `render(entries, audience, root,
  repos, cap) -> String`, `stale_reason(entry, root, now)`, and the
  `impl Daemon` handlers `propose_knowledge`, `resolve_knowledge`,
  `write_knowledge`, `mark_knowledge`, `knowledge_attention`. It mirrors how
  `disk.rs` and `multirepo.rs` hold their feature's handlers.
- `packages/daemon/src/disk.rs` pattern → `lib.rs` `execute` arm
  `WorkspaceRename` (read-modify-write `WorkspaceSettings`, like
  `set_disk_settings`).
- `lib.rs` prompts: `ORCHESTRATOR_SYSTEM_PROMPT` gains the subplan and
  knowledge rules; `orchestrator_context_prompt` takes `PlanContext`; new
  `Daemon::plan_context` (family block + knowledge); `agent_context_prompt`
  gets the worker knowledge block; `spawn_session` (≈4606) builds both;
  `worker_brief` inserts the worker block and the propose line;
  `reuse_worker` appends knowledge written since the worker's first attempt.
- `packages/daemon/src/multirepo.rs` `multi_repo_brief`: the same insertion,
  repo-filtered.
- Live notice to orchestrators on `KnowledgeEntryWritten` via `submit_prompt`
  (the `RunSetSettings` granularity path), coalesced per command.

### Stage 5a: CLI (parallel with 5b)

- `packages/cli/src/main.rs`: usage lines; `cmd_plan_create` `--parent`,
  `--wait-for`, `--wait-until` (parent's root as default root);
  `cmd_plan` `edit` without `--stage` → `run-edit`; `plan_rows` adds
  `parent`, `children`, `waits`, `waiting`, `workspace_name`, `aggregate`;
  new `format_plan_tree` (default) with `--flat` falling back to
  `format_plan_rows`; `cmd_up` passes `workspace_name`; `cmd_workspace`
  gains `rename`, `show` and `knowledge`; new `cmd_workspace_knowledge`,
  `default_workspace_id(common)` (the `$SAMBL_RUN_ID` run's workspace, else
  cwd via `workspace_id_for_root`), `read_body` (`--body -` from stdin),
  `format_knowledge`.
- `packages/cli/tests/plan_cli.rs`: tree output, `--flat`, JSON fields,
  `plan edit --parent/--wait-for`, refusal messages for cycles and depth.
- New `packages/cli/tests/knowledge_cli.rs`: propose from a fake worker env
  → show `--pending` → accept → show; secret refusal; orchestrator
  self-accept refused; `workspace rename` then `plan list` shows the name.
- `docs/workspace-plan-orchestrator.md`: "Managing other plans" gains the new
  verbs; link this doc.

### Stage 5b: UI (parallel with 5a)

- `packages/ui/src/runs-model.ts`, `plan-status.ts`, `store.ts`,
  `Sidebar.tsx`, `PlanSettingsPanel.tsx`, `Home.tsx`, `TopBar.tsx`,
  `SettingsModal.tsx`, `Palette.tsx`, `CreateWorkspace.tsx`,
  `attention-model.ts`, `App.tsx` as in [UI changes](#ui-changes); new
  `KnowledgePanel.tsx`, `knowledge-model.ts`; styles in `app.css` (tree indent,
  waiting dot, knowledge panel) using `tokens.css` variables.
- Tests: `runs-model.test.ts` (`planTree`, display-name label, cycle order),
  `plan-status.test.ts` (`waiting`, `groupStatus` precedence and step
  weighting), `sidebar-plans.test.tsx` (nested rows, New subplan, rename),
  `sidebar-archive.test.tsx` (parent archive hides group, restore restores
  it), `plan-settings-panel.test.tsx` (parent/wait fields, error display), new
  `knowledge-panel.test.tsx` (pending first, accept/edit&accept/reject,
  stale badges, secret warning), `home.test.tsx` (parent card aggregate).

### Stage 6: End-to-end verification

- New `packages/ui/scripts/verify-subplans-knowledge-e2e.mjs` against an
  isolated daemon (not the live `:4499` one) with fake agent binaries, as the
  existing `verify-*-e2e.mjs` scripts do. Flow: create a parent plus
  children A and B, with B waiting for A (Auto); A's worker finishes → B
  dispatches; the worker proposes knowledge → the orchestrator notice and
  attention appear → accept in the UI → the next worker's brief contains the
  entry; rename the workspace → the sidebar label changes, the folder and
  roots don't; the script saves screenshots.

## Tests to add

Daemon (`packages/daemon/src/lib.rs` `mod tests`, and `knowledge.rs` unit
tests):

- `plan_family_rejects_depth_cycles_and_cross_workspace` (child of child,
  parent with children moved under another, `A→B→A` wait, wait on parent or
  child, other workspace).
- `waiting_plan_starts_when_sibling_finishes_under_auto`: B waits for A;
  B's accepted stages have no attempt until A's `WorkerDone`, then B
  dispatches in the same `reconcile_all_runnable_stages`.
- `manual_waiting_plan_records_release_but_start_is_refused_until_released`.
- `wait_release_is_latched_and_survives_restart`: A gets a new stage after
  release; B is not re-blocked; `rebuild_projections` keeps `released_at`.
- `empty_or_proposed_only_sibling_does_not_release`.
- `wait_until_landed_releases_after_run_landed`.
- `archived_unfinished_dependency_raises_plan_wait_attention_and_restore_clears_it`.
- `archived_plan_does_not_dispatch_and_restore_reconciles`.
- `paused_waiting_plan_releases_but_dispatches_after_resume`.
- `workspace_rename_changes_settings_only` (roots, plan branch names and
  worktree paths unchanged).
- `knowledge_proposal_flow_accept_edit_reject_supersede_and_version_conflict`.
- `orchestrator_cannot_accept_own_or_foreign_plan_proposals_worker_cannot_resolve`.
- `secret_findings_catch_tokens_and_allow_locations` (table-driven, shared
  fixture with `knowledge-model.test.ts`).
- `knowledge_render_respects_audience_repos_stale_order_and_cap` (block ≤ cap,
  `Also:` line, `planning` absent for workers).
- `worker_brief_and_orchestrator_context_include_workspace_knowledge`, and
  the existing prompt tests extended with family lines.

## Open questions

1. **Group landing.** Should a parent offer "Land all children in order"?
   Not asked; each child lands on its own. With `until: landed` the order
   falls out of the waits.
2. **Pause cascade.** Should pausing a parent pause its children? This design
   says no (pause stays per plan). A "Pause group" action could fan out
   `RunSetPaused` later without data changes.
3. **Knowledge across workspaces.** Machine-wide knowledge (e.g. "Docker
   Desktop needs a restart after sleep") would need a `global` scope. It is
   left out: sections and keys are per workspace, and a `global:` workspace
   id could be added later.
4. **Automatic verification.** Workers could `verify` entries they used
   successfully. The prompt encourages it; making it automatic (for example
   from worker-reported commands) is out of scope.

