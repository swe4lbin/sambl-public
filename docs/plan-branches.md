# Plan branches and landing

Status: partly implemented. Reviewed against `packages/daemon/src/lib.rs`
and `packages/daemon/src/worktrees.rs` at 7f03cc4. Line numbers below refer
to that commit.
Date: 2026-09-27
Verified end to end on Windows with two plans in one workspace, and in a
multi-repo workspace: see [Verification](#verification).

**Implemented** (single-repo only): `Run.branches`/`Run.base_branches`,
`AttemptWorktree.{forked_from, plan_branch}`, `RunSetBaseBranch` (with
`create_local`), `WorkspaceSetBaseBranch` (`sambl plan base`,
`sambl workspace base`), and the events `PlanBranchCreated`,
`RunBaseBranchSet`, `WorkspaceSettingsChanged` and `AttemptCheckoutPrepared`
(the per-attempt checkout, journaled before the worker launches). The plan
branch is created at the first dispatch from the base resolved as in
[Base branch choice](#base-branch-choice), including the safe-default rules
and deploy detection (`packages/daemon/src/deploy.rs`); without a safe default
the stage waits behind a `base-branch` attention item. Workers fork from the plan tip (`worktrees::create_from`), `WorkerDone`
merges into the plan worktree (`merge_branch_into`), Main/AutoWhenBusy use the
plan worktree one worker at a time (Main waits), and sweep/settle judge
"merged" against the plan branch (`*_into` helpers). Runs without a bound root,
non-Git roots, and plans with an active legacy worker stay on the legacy path.
Landing: `RunLandPreview { run_id }` (`sambl plan preview --run <id>`) returns
the [preview](#landing), and `RunLand { run_id, expect }`
(`sambl plan land --run <id> --base-sha <sha> --plan-sha <sha>`) runs steps 1–4
of the [algorithm](#landing) for the single repo, refusing when the confirmed
SHAs changed. It is refused while any attempt is Created/Running. On conflict it aborts, journals `RunLandFailed` (with the
base and plan SHAs), raises a `landing-conflict` attention item and sends the
plan orchestrator a `land_failed` message: plan, repo, base and plan branch
with their SHAs, plan worktree, every conflicting file, the reason, and the
`sambl plan resolve` command. A multi-repo landing that stops partway
(partially landed) sends `land_failed` too; plain refusals that change
nothing (SHAs moved, dirty base checkout, workers running) send nothing.
`RunAddResolutionStage { run_id, repo }` (`sambl plan resolve --run <id>
[--repo <rel>]`, the item's **Add resolution stage** button) appends an
accepted implementor stage "Resolve landing conflict: <base> into <plan
branch>" whose worker merges the base at the failed SHA, resolves the files,
runs the tests and commits. It is idempotent while that stage is unfinished,
and the item links to it (`stage_id`). Once the stage is done the item stays,
saying the conflict is resolved and to land again, until a landing succeeds.
Otherwise it records `RunLanded`, projected
as `PlanRepoBranch.landed { from, to, at }`, then removes the plan worktree
link-safely. If the worktree can't be removed yet, the sweep removes it later.
The plan branch stays, and the next dispatch re-attaches the worktree.
Disk usage (`packages/daemon/src/disk.rs`, see [Disk usage](#disk-usage)):
free-space check with `low-disk` items, worker checkout recycling, the
stale-worktree sweep with `stale-worktrees` items and `WorktreePrune`,
`WorkspaceSetDiskSettings { min_free_bytes, worktree_root }`, and archive
cleanup (`PlanBranchDeleted`).
Multi-repo workspaces (`packages/daemon/src/multirepo.rs`, see
[As implemented](#as-implemented-multi-repo)): discovery cached on the Run
(`Run.workspace_repos`, `RunReposDiscovered`, `no-repos` items),
`Stage.repos` (`sambl plan add|edit --repos`), per-repo plan branches and
the mirror layout, `WorkerRepoAdd` (`sambl worker repo add`), and landing
across repos (`RunLandPreview`/`RunLand { repos }`, `sambl plan land
--expect <repo>=<base>..<plan>`).
**Not yet:** retrying when the base moves, `RunLandStarted`/restart
reconciliation, conflict prediction in the preview, `RunDelete`.

## Goal

Every plan gets its own integration branch. Workers fork from it and merge back
into it, never into the branch the user has checked out. A finished plan lands
into a base branch (`main`, `dev`, ...) in one explicit, local-only step.

## Why: what the daemon does today

| Where | Behaviour | Consequence |
|---|---|---|
| `worktrees::create` (worktrees.rs:34) | `git worktree add <path> -b <branch>` with no start point, so the fork comes from the **HEAD of the user's checkout** | A worker forks from whatever branch the user happens to have checked out, including another plan's branch |
| `worktrees::merge_branch` (worktrees.rs:163) | `git merge --no-ff` run **in the user's checkout** | Work lands on whatever branch is checked out. run-17981's UI work landed on `sambl/run-4617/stage-9180`, which the main checkout still has checked out |
| `worktrees::merge` (worktrees.rs:69) | `_into` is ignored | `WorktreeMerge { into }` cannot pick a target |
| `check_main_checkout` (worktrees.rs:128) | Refuses when the user's checkout has staged changes or dirty files that overlap the branch | The user's own edits, or a Main-policy worker of *another* plan, block every isolated merge |
| `worktree_for_attempt` (lib.rs:2086) | "busy" means any active worker of *any* plan with the same canonical root | Plans contend with each other for one checkout |
| `prepare_worker_checkout` (lib.rs:2376) | Returns the user's checkout for Main policy; otherwise creates a worker worktree from the user's HEAD | Main-policy workers edit the user's files directly |
| `WorkerDone` (lib.rs:1370–1438) | Merges the worker branch into `cwd_for_run` = the user's checkout | Same as above |
| `settle_landed_attempt` (lib.rs:2312) / `merged_by_daemon` (worktrees.rs:188) | Looks for `merge <branch>` on **HEAD** of the user's checkout | Only holds while the user doesn't switch branches |
| `sweep_merged_worktrees` (lib.rs:2220) / `cleanup_merged` (worktrees.rs:231) | "merged" means ancestor of the user's HEAD | Same dependency on HEAD |
| `remove_checkout` (worktrees.rs:251) | `git worktree remove`, or `std::fs::remove_dir_all` for leftover files | Both recurse into ignored `node_modules`; see [Link-safe cleanup](#link-safe-cleanup) |
| `checkout_wait_reason` (lib.rs:3521) | A root that isn't a git repo, with a non-Main policy, waits for every other worker on that root; `worktrees::create` then fails with "not a git repository" | Multi-repo workspaces (like `acme/` below) can't be isolated, so workers improvised their own worktrees |
| `worker_brief` (lib.rs:3657–3658) | "The daemon merges into the current checkout" | Workers are told the old model |

## Branch model

- **Plan branch**: `sambl/plan/<instance-id>/<run-id>`, one per plan **per
  repo** the plan touches. It is created lazily at the first dispatch that
  needs that repo, from the repo's **base branch** (see
  [Base branch choice](#base-branch-choice)). The base commit is recorded
  (`PlanRepoBranch.forked_from`). The name is namespaced by journal instance
  like worker branches, because every journal numbers its plans from `run-1`:
  a second daemon on the same repo (an E2E daemon, a reset data dir) would
  otherwise find the other's `sambl/plan/run-1` and refuse it. The recorded
  name (`PlanRepoBranch.plan_branch`) is what the daemon uses afterwards, so
  plans created before the namespacing keep `sambl/plan/<run-id>` and still
  land; a plan that already has a recorded branch in one repo uses the same
  name for the repos it adds (`Daemon::plan_branch_name`). Elsewhere in this
  document, `sambl/plan/<run>` is short for the plan's branch.
- **Plan worktree**: `<worktree root>/sambl-plans/<instance-id>/<run-id>/<repo-rel>`,
  where `<repo-rel>` is the repo's path relative to the workspace root (empty
  for a single-repo workspace). The daemon owns it and keeps the plan branch
  checked out there for the plan's whole lifetime. It is namespaced by journal
  instance, like worker worktrees (`isolated_checkout`, lib.rs:2148), so an E2E
  daemon never touches a live daemon's checkouts. The worktree root is
  `%LOCALAPPDATA%\Sambl\worktrees` by default, never `%TEMP%` (see
  [Disk usage](#disk-usage)).
- **Worker branches** keep today's naming, `sambl/<instance-id>/<run>/<attempt>`,
  and live at `<worktree root>/sambl-worktrees/<instance-id>/<run>-<attempt>[/<repo-rel>]`.
  They fork from the **plan branch tip**, not the user's HEAD:
  `git worktree add -b <worker-branch> <path> <plan branch>`. The fork
  commit is recorded on the attempt (`AttemptWorktree.forked_from`), so a worker
  can check that it contains the previous stage's merge. This closes the
  "stage started before its base existed" gap.
- **Merge back**: `WorkerDone` runs `git merge --no-ff -m "merge <worker-branch>"`
  **in the plan worktree**. It never runs in the user's checkout. The message
  stays the same, so `merged_by_daemon` keeps working once it looks at the plan
  branch instead of HEAD.
- The user's checkout is touched only by an explicit landing, and only as a
  `--ff-only` update of a clean checkout.
- The user can't check out the plan branch in their own checkout while the
  plan worktree holds it (git forbids one branch in two worktrees). The UI
  offers **Open plan checkout**, which opens the plan worktree folder.

### How WorktreePolicy maps onto it

Contention is now counted **within one plan**. Other plans have their own
worktrees and never count.

| Policy | Worker runs in | Merge on done | When the plan worktree is busy |
|---|---|---|---|
| `Main` | the plan worktree, directly on the plan branch | none; the worker's commits are already on the plan branch | the stage waits (Queued with a wait reason) instead of failing (today it fails with "main checkout is already in use") |
| `Isolated` | its own worker worktree forked from the plan tip | `merge --no-ff` in the plan worktree | n/a |
| `AutoWhenBusy` | the plan worktree if no other worker of this plan is active and its stage has no unfinished parallel-group peer; otherwise isolated | as Main or Isolated, whichever applied | isolates |

Rules:
- A worker running in the plan worktree must leave it **clean** at
  `worker done`: it commits its work, and a dirty plan worktree is refused with
  the same message isolated workers get today. Today's Main workers may leave
  edits uncommitted. That no longer works, because the next isolated fork and
  the landing only see commits.
- An isolated merge into a plan worktree where another worker of the same plan
  is running uses today's `check_main_checkout` rules, scoped to the plan
  worktree: unrelated edits don't block, while staged or overlapping edits do.
  `explain_dirty_main` names the owner. Only workers of the same plan can be the
  owner now.
- Parallel-group stages isolate every worker under AutoWhenBusy (since
  2026-10-01): a group member that worked in the plan worktree would leave it
  dirty while its peers try to merge there, refusing every peer's `worker
  done` until it finished. A worker of a plan with another active attempt is
  isolated for the same reason; a lone sequential stage still works in the plan
  worktree directly. Legacy (no plan branch) attempts follow the same rule in
  the user's checkout.

## Multi-repo workspaces

The workspace root may not be a git repo. For example, `acme/` holds
`acme-booking/`, `acme-web/` and `local-dev/`, and each is its own repo.

**Discovery** (at plan creation and again at each dispatch, cached on the Run):
1. If `git -C <root> rev-parse --show-toplevel` succeeds, the workspace is
   **single-repo**. The repo is the toplevel. If the root is a subdirectory,
   worker cwd = worktree + the same relative subpath.
2. Otherwise the daemon scans children to depth 2 (configurable) for a `.git`
   directory or file. It doesn't descend into a found repo, so submodules and
   nested repos belong to their parent, and it skips `node_modules`, reparse
   points and hidden directories. Each hit is a **workspace repo**, identified
   by its path relative to the workspace root (`acme-web`, `acme-booking`).
3. If no repo is found, the plan runs in the root itself, with no plan branch
   (today's non-git behaviour). An attention item says so.

**Which repos a plan touches:**
- A stage may declare repos (`Stage.repos`, optional). The orchestrator fills it
  in when it plans the stage.
- A stage without a declaration gets every repo already in the plan. If the
  plan has none yet, it gets every discovered repo, but only after the base
  branch of each is settled.
- A running worker can add a repo with `sambl worker repo add <rel-path>`. The
  daemon creates that repo's plan branch and worktree, or asks for a base branch
  first, which blocks the worker with a question-style attention item. Workers
  never create worktrees or branches themselves. The brief says so explicitly.

**Layout.** The plan root `<worktree root>/sambl-plans/<inst>/<run>/` mirrors the
workspace:
- Repos in the plan get a plan worktree at their relative path.
- Repos **not** in the plan get a **junction/symlink to the user's checkout**, so
  relative references such as `file:../capacitor-plugin` or `../acme-web` still
  resolve and `npm ci` works.
- Those links are read-through by convention. The brief lists them as "outside
  this plan; do not edit". This is safe to remove only because cleanup is
  link-safe (next section). See the open questions.

Isolated workers get the same mirror under their worker root: worker worktrees
for the stage's repos, and links to the plan worktrees (or user checkouts) for
the rest. The worker's cwd is the mirror root, or the repo worktree when the
stage has exactly one repo.

**Per-repo state.** Each repo has its own base branch, plan branch, plan
worktree, fork commit and landing state (`Run.branches: Vec<PlanRepoBranch>`).

**Landing multiple repos.** By default all repos of a plan land together:
1. **Validate every repo first.** The base is resolvable, the base checkout is
   clean, bringing the base in merges cleanly, and there are no active attempts.
2. **Then land each repo.** Each repo's step is a single `--ff-only` or
   `update-ref` compare-and-swap.

Nothing moves if any validation fails. If a fast-forward still fails midway (a
race with the user), repos that already landed stay landed. The plan shows
**partially landed**, and landing again retries only the rest; landed bases are
never rolled back. `RunLand { repos: Some([...]) }` lands a subset explicitly.

### As implemented (multi-repo)

- **Discovery.** `RunCreate` records `Run.workspace_repos` for a root outside
  Git (`None` for a root inside a repo, which stays single-repo), and every
  dispatch scans again and journals `RunReposDiscovered` when the list
  changed. The scan (`worktrees::discover_repos`) is two levels deep
  (`REPO_SCAN_DEPTH`) and also skips `sambl-worktrees`/`sambl-plans`.
  Checkouts are deduplicated by their common Git dir: a linked worktree
  (a `.git` file) of a repo the scan already found is not a repo of its
  own, of several linked worktrees of a repo outside the root only the
  first counts, and a `.git` file whose Git dir is gone is skipped.
  With no repo found the plan stays on the legacy non-Git path, and a
  `no-repos` item (`no-repos-<run>`) says so until a repo appears.
  Each scan is bounded (`worktrees::ScanBudget`: 5,000 folders or 2 s). A
  scan that hits the budget keeps the repos found so far (plus those an
  earlier scan found), logs a warning and raises a `discovery-cut-short`
  item (`discovery-cut-short-<run>`) suggesting a smaller root or
  `plan add --repos`; the next complete scan clears it.
- **Which repos.** `Stage.repos` is validated against the discovery when a
  stage is added or edited (`--repos ""` clears it). The dispatch of a stage
  first raises a `base-branch` item for each of its repos without a plan
  branch whose base isn't settled (`base-branch-<run>-<repo>`); the stage
  waits until all are chosen. Plan branches are then created (or re-attached)
  for the stage's repos only.
- **Layout.** Plan worktrees live at `sambl-plans/<inst>/<run>/<repo>`. The
  other discovered repos are junctions (`mklink /J`, Windows) or symlinks to
  the user's checkout. A link standing where a repo's plan worktree goes is
  replaced (only the link is removed). An isolated worker's root
  `sambl-worktrees/<inst>/<run>-<attempt>` holds a worker worktree per stage
  repo, forked from each plan tip on the attempt's branch. The other plan repos
  are links to their plan worktrees, or to the user's checkout while the plan
  worktree is removed, and the remaining repos are links to the user's
  checkouts. `AttemptWorktree.repos` records each repo checkout and its fork
  commit. `path` is the mirror root, which is the plan root for a worker on
  the plan branches. The cwd is the mirror root, or the repo checkout when
  the stage has one repo.
- **Worker done.** A worker on the plan branches must leave every plan
  worktree clean. An isolated worker's checkouts are all checked for
  uncommitted changes first, then each one is merged into its plan branch in
  its plan worktree. A retry skips repos that are already merged.
- **`sambl worker repo add <rel>`** (`WorkerRepoAdd`) creates the repo's plan
  branch and plan worktree, and for an isolated worker also a worker worktree
  in its mirror. It relinks the repo in other running workers' mirrors to the
  plan worktree. Without a settled base the call is refused ("Waiting for a
  base branch …") and a `base-branch` item names the worker (`attempt_id`,
  `agent_id`). The CLI keeps retrying and heartbeating every 10 s until the
  base is chosen (`--no-wait` returns at once). The daemon runs the Git work,
  the disk check and any low-space sweep outside the daemon lock, holding
  the Git operations lock like a dispatch, so a resend or a second call waits
  for the first and then finds the repo added. The new checkout is reserved
  against sweeps and recycling while it is made, and it is recorded only
  once the attempt is checked again (one that ended meanwhile gets it
  recorded for the sweep and the call is refused).
- **Landing.** Without `repos`, the landing set is every plan repo, and repos
  with nothing to land are skipped. The landing runs in three steps:
  1. Every repo is validated: the preview's blocking reasons, the confirmed
     SHAs and the plan worktree. Any failure lists all reasons, prefixed with
     the repo, and nothing moves.
  2. Each base is brought into its plan branch. A conflict (or failure) in
     any repo resets the plan branches merged so far in this landing
     (`git reset --hard` to the confirmed plan SHA), records `RunLandFailed`,
     and raises `landing-conflict` with its `repo`.
  3. Each base is fast-forwarded or moved by compare-and-swap, and
     `RunLanded` is recorded per repo. A repo that fails here records
     `RunLandFailed` and the rejection says the plan is partially landed.
  `LandingPreview.partially_landed` is set when some repos have landed and
  others still have commits. Landing again lands only those. Repos the plan
  never changed get no `RunLanded`, so for a plan that landed in some repos
  the snapshot marks their branches `unchanged` (the plan branch is still at
  `forked_from`, read from ref files). The UI counts them as neither landed
  nor left to land, with or without a preview.
- **Sweep.** A finished isolated worker's mirror is removed once every repo
  checkout is clean and merged into its plan branch. The repo checkouts go
  through `remove_tree_link_safe` and the rest of the mirror through
  `remove_mirror_link_safe`, which unlinks links and never enters them.
  Archive removes the clean plan worktrees, then the plan root's remaining
  links the same way.
- **Recycling.** A finished worker mirror is recycled like a single-repo
  checkout (see [Disk usage](#as-implemented)) when the new stage has exactly
  the same repos: every repo checkout is switched with `git checkout -B` to
  the new branch at its plan tip, and the links to the other repos are made
  again (a plan worktree may have appeared since). The mirror keeps its first
  attempt's name, and the brief says it was recycled. The plan's recycle pool
  counts mirrors the same way; a mirror whose repo checkout is no longer
  registered (a removal already started) is removed, not kept.

## Base branch choice

A base is set per repo. It is resolved in this order:
1. The plan override (`Run.base_branches`).
2. The workspace setting (`WorkspaceSettings.base_branches`).
3. A default, allowed only when it is safe.

The default is the branch checked out in the user's checkout, **unless** any of
these holds:
- **A deploy trigger fires on push to it** (below).
- **HEAD is detached.**
- **It is itself a Sambl branch** (`sambl/...`), which is the case for today's
  battle checkout on `sambl/run-4617/stage-9180`.
- **It has no commits in common with `origin/HEAD`** when that ref exists.

In those cases the daemon creates no plan branch. The stage stays Queued with
"waiting for a base branch for acme-web", and an attention item
(`kind: "base-branch"`) offers candidates:
- `develop`/`dev`/`development`/`staging`, if one exists locally, marked
  recommended when the checked-out branch deploys.
- `origin/HEAD`'s branch.
- The checked-out branch, with the deploy warning shown.

The user answers with `RunSetBaseBranch` or `WorkspaceSetBaseBranch`. If a
chosen base exists only as `origin/<b>`, the daemon offers to create the local
branch from the remote-tracking ref. It never fetches.

Once a repo's plan branch exists, its record (`Run.branches`, with the base it
was created from) is what status, land preview, landing, Verify plan and new
worker checkouts read; the override and the workspace setting only pick the
base of a plan branch still to be created. So `RunSetBaseBranch` (`sambl plan
base --repo <r> --branch <b>`) for such a repo also switches the record: its
base becomes `<b>` and its fork point the merge-base of `<b>` and the plan
branch, journaled as a new `PlanBranchCreated` after the `RunBaseBranchSet`,
so a restart replays both. A later workspace setting never changes it. The
switch is refused, naming the repo, when the plan branch holds commits of its
old base that `<b>` lacks (up to the merge-base of the old base and the plan
branch, or the fork point when the old base is gone): landing into `<b>`
would carry them along. Typical case: a plan built on an earlier plan's
branch, which must land into `develop` first. `--repo` naming no repo of the
workspace, or any `--repo` on a single-repo plan, is refused too. The CLI
answers with the plan's base per repo as `plan status` shows it. Changing the
workspace setting (`WorkspaceSetBaseBranch`) does not switch existing plan
branches.

A base can also be chosen up front. `RepoBranches` (`sambl branches`) lists,
per repo of a folder, workspace or plan, the local branches with their tip and
commit date, the `origin/<b>` branches without a local one (`remote_only`),
the checked-out branch, detached HEAD and `origin/HEAD`, marking the branches
these rules recommend and the deploy workflows a push of each likely base
runs (the checked-out branch, `origin/HEAD`, main/master and the integration
branches; one `git for-each-ref` per repo, no fetch). `sambl/...` branches
come last. `RunCreate.base_branches` (`sambl plan create --base <b>` or
`--base <repo>=<b>`) sets the workspace's base branches when the plan starts a
new workspace; the CLI sets the plan's own base otherwise. They are validated
like `WorkspaceSetBaseBranch` either way, and one invalid base rejects the
create.

In the UI every base is chosen with one branch picker (`BranchPicker.tsx`),
fed by `RepoBranches`: recommended first, then local branches by last commit,
then origin-only ones (picking one sends `create_local`), then `sambl/...`
branches collapsed. It marks the checked-out branch and shows the deploy
warning with its evidence line. A branch whose `deploy_triggers` is null was
not checked, so it never looks deploy-free: highlighting or picking it says
"Deploy workflows were not checked for this branch". `RepoBranches` cannot be
asked about a single branch, so the picker does not check it on demand. The
picker is used in:
- New workspace: a Default base branch per discovered repo, preselected with
  the recommended branch and sent as `RunCreate.base_branches`. If the branches
  cannot be loaded, the field is optional and the dialog says why.
- Settings: the selected plan's workspace, with its default base per repo
  (`WorkspaceSetBaseBranch`).
- Plan settings: the first option is "Workspace default (<branch>)". The field
  is read-only once the plan branch exists. A plan's own base cannot be
  removed, so picking the default sets the plan base to the default's branch.
- The base-branch attention item.
`scripts/verify-branch-picker-e2e.mjs` checks all four against an isolated
daemon and writes docs/verification/branch-picker/.

**Deploy trigger detection** (GitHub Actions; no new dependencies — a small
line-based reader of `.github/workflows/*.yml|*.yaml`, read with
`git show <branch>:<file>`, so it reads the branch's own copy):
- **Triggered on push.** The workflow triggers on a push of branch `b` if `on:`
  is `push`, `[push, ...]`, or a `push:` map whose `branches` globs match `b`
  and whose `branches-ignore` globs don't. `tags`-only push filters don't count.
- **Looks like a deploy.** The file or workflow name, a job name, or a step
  contains `deploy|release|publish|production|prod`. Other signals:
  `environment: production`, or a step using a known deploy action or command
  (`appleboy/ssh-action`, `aws-actions/*`, `azure/webapps-deploy`, `vercel`,
  `netlify`, `firebase deploy`, `flyctl`, `railway`, `docker push`, `kubectl`,
  `ssh`/`scp`/`rsync`).
- **Unknown.** A push-triggered workflow the reader can't classify counts as a
  possible deploy.
- **Other CI config.** `vercel.json`, `netlify.toml`, `.gitlab-ci.yml`,
  `azure-pipelines.yml` and `bitbucket-pipelines.yml` are reported as "present,
  not analysed".

Example: `acme-web/.github/workflows/deploy.yml` runs on push to `master` and
deploys to production. `acme-web` in a plan therefore needs an explicit base, and
`dev` is recommended if it exists.

## Landing

Landing is **local only and never pushes**. `RunLandPreview` computes what
would happen. `RunLand` does it, and it carries the base and plan SHAs the
preview showed, so the user confirms exactly what they saw.

**Preview, per repo:**
- The base branch, the base SHA and the plan SHA.
- The commits and files the base would gain.
- Where the base is checked out, and whether that checkout is clean.
- Blocking reasons.
- **What a push of the base would trigger**: each workflow from the detection
  above, marked deploy, CI or unknown, with the evidence line.
- **Pending schema migrations the deploy doesn't run.** Prisma first: paths
  `**/prisma/migrations/<dir>/migration.sql` added in `base...plan`. The daemon
  then searches the triggered workflows, and the `package.json` scripts,
  `Dockerfile` and `Procfile` they invoke, for `prisma migrate deploy`.
  - Not found: warning "N new migrations (…); the deploy workflow has no prisma
    migrate step. Apply them to the target database yourself."
  - Found: the preview says where the migrations are applied.

  Other tools (Django, Rails, Alembic, Flyway, knex) plug into the same table
  later.

**Algorithm per repo** (after every repo in the landing set has passed step 1):
1. **Preconditions.**
   - No Created/Running attempt of the plan. The plan must be idle; pausing it
     is enough.
   - The plan worktree is clean and not mid-merge.
   - `base` exists.
   - The plan branch has commits not on `base`. If not, the repo is already
     landed.
   - The SHAs match the confirmed preview.
2. **Bring the base into the plan branch, in the plan worktree.** Skip this if
   `base` is already an ancestor of the plan branch. Otherwise run
   `git merge --no-ff -m "sambl: bring <base> into sambl/plan/<run>" <base>`.
   - On conflict: `merge --abort`, so the plan worktree is clean again. Record
     `RunLandFailed { conflict_files }` and raise an attention item
     (`kind: "landing-conflict"`, the files, and the plan worktree path). The
     item offers **Add resolution stage**, which appends a stage whose worker,
     forked from the plan tip, merges the base and resolves. The user's checkout isn't touched
     at any point.
3. **Fast-forward the base to the plan tip.** Where the base is checked out
   (`git worktree list`) decides how:
   - **In a user checkout.** That checkout must be clean: no staged changes, no
     modified tracked files, and no untracked files on paths the fast-forward
     writes. Unrelated untracked files are allowed. Then run
     `git -C <checkout> merge --ff-only sambl/plan/<run>`. `--ff-only` either
     updates cleanly or changes nothing, so a half-merged user checkout can't
     happen. A dirty checkout is a blocking reason in the preview, not a failed
     merge.
   - **Nowhere.** Run
     `git update-ref refs/heads/<base> <plan-tip> <base-sha-from-step-1>`.
     This is a compare-and-swap, so a concurrent commit to the base makes it
     fail rather than being overwritten.
   - **In a worker or plan worktree.** Refuse. Plan branches never check out a
     base, so this means something is misconfigured.

   If the base moved since step 2, repeat from step 2, at most twice. Then
   report.
4. Record `RunLanded { repo, base_branch, from, to }`. The plan branch stays.
   The plan can continue, and later commits make it "unlanded" again.

Nothing is pushed. The confirmation text says so, and it repeats the list of
push triggers: "Pushing `master` will run deploy.yml (production)."

## Link-safe cleanup

Incident (run-17464): a worker ran `git worktree remove --force`, which followed
a `node_modules` junction and deleted a sibling repo that was outside git.
The daemon's own paths carry the same risk:
- A **non-forced** `git worktree remove` also deletes ignored files such as
  `node_modules`, using git's recursive delete.
- The residue branch of `remove_checkout` uses `std::fs::remove_dir_all`.

**Rule: unlink, never recurse into, any link.** Every removal of a worker or
plan worktree goes through one function, `worktrees::remove_tree_link_safe`:
1. **Decide first whether removal is allowed at all.** This is unchanged:
   `git status --porcelain` is clean (or the path is unregistered residue), and
   the branch is merged into its target.
2. **Walk the tree depth-first, reading only the entry's own metadata**
   (`DirEntry::file_type` / `symlink_metadata`). On Windows, any entry with
   `FILE_ATTRIBUTE_REPARSE_POINT` (junction, directory or file symlink,
   whatever the tag) is a link.
   - For a link: remove the link itself (`remove_dir` for directory reparse
     points, `remove_file` otherwise) and **never descend**.
   - For an ordinary file or directory: delete it after its children.
   - If the root itself is a link, only the link is removed.

   `std::fs::remove_dir_all` and git's delete are not used for worktree
   contents.

   Before this walk deletes anything, a first pass
   (`worktrees::unlink_links_within`) unlinks every link in the tree, at
   any depth (npm and pnpm workspaces put links deep inside `node_modules`).
   A removal cut short (a file held open on Windows) therefore leaves no
   link behind for a later, less careful delete to follow.
3. Run `git worktree prune` to drop the registration.
4. Workers must never run `git worktree remove`. The brief says
   "ask the daemon", and `sambl worker` gets no removal command.
   `worktrees::remove(.., force: true)` stays test-only, and it refuses a
   checkout that still holds a link (`worktrees::find_link`).

Required tests (worktrees.rs):
- **`removing_a_worktree_unlinks_a_junction_and_leaves_its_target_untouched`**:
  1. Create a directory outside the repo with a file in it.
  2. Create a worktree, and in it `node_modules/dep` → that directory: a
     junction via `mklink /J` on Windows, a directory symlink on unix.
  3. Commit, merge, then `cleanup_merged`.
  4. Assert that the worktree is gone and the outside directory and its file
     are unchanged.
- The same check for unregistered residue, for a plan worktree removed on
  archive, and for a file symlink.
- `git_worktree_remove_is_refused_while_the_checkout_holds_a_link` and
  `nested_links_are_unlinked_before_anything_is_deleted`.

## Worktree setup commands

Workers used to start without dependencies (`node_modules` is ignored) and
improvised: several linked `node_modules` as a junction to the user's
checkout, one ran `npm ci` itself. A junction in a worktree is how a removal
once deleted a sibling folder. So Sambl prepares each checkout itself
(`packages/daemon/src/setup.rs`).

- **Setting.** `WorkspaceSettings.setup_commands`: one command per repo
  ("" = a single-repo workspace's repo) with an optional timeout (default
  15 minutes). Set with `WorkspaceSetSetupCommand` (an empty command removes
  it), `sambl workspace setup --repo <rel> --command "npm ci --prefer-offline"
  [--timeout <secs>]`, or Settings → This workspace → Worktree setup command.
  Only a configured command runs. The branch listing
  (`RepoBranchList.setup_suggestion`) suggests one per lockfile:
  `package-lock.json` → `npm ci --prefer-offline`, `pnpm-lock.yaml` →
  `pnpm install --frozen-lockfile --prefer-offline`, `yarn.lock` →
  `yarn install --frozen-lockfile`, `bun.lock(b)` → `bun install
  --frozen-lockfile`. There is no plan override: `PlanSettings` is a `Copy`
  record of flags. `sambl workspace show` prints `setup   NONE…` for a
  workspace without one, or for each repo with plan branches that has none
  (`repos_without_setup` in `--json`), so a missing install is obvious.
  The command runs with a worker's memory cap inside the daemon-wide
  budget (docs/daemon-ops.md, "Pane memory limit").
- **When it runs.** For plan-branch attempts only (legacy attempts have no
  recorded checkout):
  - after `prepare_worker_checkout` created (or recycled, or reused the plan
    worktree as) the attempt's checkout, in every repo checkout of the
    attempt, before the worker's session starts;
  - after `sambl worker repo add` created the repo's checkout. The call is
    refused with "Waiting for the setup command …" while it runs; the CLI
    asks again every 3 s.
- **Skipped** when the same command already finished (done or skipped) in
  the same checkout path with the same lockfile blobs
  (`checkout_lockfile_key`), and `node_modules` is a real folder there: a
  recycled checkout or a plan worktree shared by sequential workers.
- **How it runs.** `cmd /D /S /C "<command>"` on Windows (no console window),
  `sh -c` in its own process group elsewhere, in the repo's checkout, stdin
  closed, stdout and stderr in
  `<worktree root>/sambl-setup-logs/<daemon id>/<attempt>[-<repo>].log` (logs
  older than 14 days are deleted when a new one is written). The process
  joins a kill-on-close job, so a timeout kills its whole tree. A serving
  daemon runs each command on its own thread, outside the daemon lock, and
  `poll_exits` applies the outcome; direct callers (tests) run it inline.
  While it runs the attempt stays `created` without an agent, and its stage
  holds only itself: parallel peers still start.
- **Recorded on the attempt.** `StageAttempt.setup` (event
  `AttemptSetupUpdated`, one record per repo): command, checkout, status
  (`running`, `done`, `failed`, `skipped`), start, duration, error, log path,
  the last lines of output and the lockfile key. The step's details show it,
  and a "Setting up" badge marks a step whose checkout is being set up.
- **Failure or timeout** fails the attempt instead of starting the worker:
  "setup command `npm ci --prefer-offline` failed in `acme-booking`: exited
  with code 1 after 3 s. Log: …. The worker was not started; fix the setup
  command in Settings (this workspace) or the repo, then Retry". The other
  repos' commands of that attempt are stopped. A failed `worker repo add`
  setup is refused with the reason and the checkout kept; the worker keeps
  running. An attempt that stops while its setup runs (pause with stop
  workers) has the command killed on the next maintenance tick.
- **After a restart** a setup cut short is run again in the recorded
  checkout when the stage is dispatched; the checkout is not prepared twice.
- **Worker brief.** It names the commands Sambl ran ("Dependencies are
  installed by Sambl: it ran `npm ci --prefer-offline` (42 s) before you
  started") and always says never to link or junction `node_modules`, or any
  other folder, from another checkout.
- Tests (daemon lib): `setup_command_runs_in_the_new_checkout_before_the_worker_starts`,
  `failed_or_timed_out_setup_fails_the_attempt_instead_of_starting_the_worker`,
  `setup_is_skipped_in_a_checkout_already_set_up_with_the_same_lockfile`,
  `worker_repo_add_runs_the_repos_setup_before_handing_it_over`,
  `setup_commands_are_validated_and_removed_with_an_empty_command`; UI:
  `worktree-setup.test.tsx`; CLI: `workspace_rename_labels_plans_and_moves_nothing`.

## Disk usage

Each fresh worktree needs its own `npm ci`. During run-17464 the C: drive
reached 0 bytes free.

- **Reuse.** The plan worktree lives as long as the plan, so sequential stages
  under Main or AutoWhenBusy reuse one checkout and one dependency install.
  Isolated sequential stages **recycle** the previous worker's worktree of the
  same plan instead of deleting it:
  1. After its branch is merged: `git -C <wt> checkout -B <new-worker-branch> sambl/plan/<run>`.
     Ignored files (`node_modules`, build caches) survive this.
  2. The directory is renamed to the new attempt, or the attempt records the
     reused path.

  The plan keeps at most `max parallel width` worker worktrees. The brief says
  the checkout was recycled and to reinstall if the lockfile changed.
- **Free-space check before creating any worktree** (plan or worker), on the
  volume of the worktree root: `GetDiskFreeSpaceExW`, `statvfs` on unix.
  - The requirement is `estimate × 1.5 + reserve`:
    - The estimate is the tracked size (`git ls-tree -r -l HEAD`), plus the size
      of the dependency directories last measured for this repo. That is
      measured link-safely in a previous plan worktree, or in the user's
      checkout, and cached per lockfile hash. Plus the build caches a worker
      grows (see "Build caches" below): the smallest a plan worktree or the
      user's checkout holds.
    - `reserve` defaults to 5 GiB (`WorkspaceSettings.min_free_bytes`).
  - If the check fails, the daemon first sweeps stale worktrees that are safe
    to remove, then checks again.
  - If it still fails, nothing is created. The stage stays Queued with
    "waiting for disk space", and an attention item (`kind: "low-disk"`) shows
    free and needed space and the largest reclaimable worktrees.
  - While workers run, a periodic check below the reserve raises the same item
    and stops new dispatches.
- **Where worktrees live.** Never in `%TEMP%` by default: something on the
  user's machine removes empty folders there and follows junctions (see
  [Verification](#verification)), and plan worktrees live as long as their
  plan. `WorkspaceSettings.worktree_root` moves plan and worker worktrees to
  another drive. The mirror layout keeps relative references working
  wherever the root is.
- **Stale worktree cleanup.** This runs with `sweep_merged_worktrees`, on
  startup and after every worker completion. Removed automatically:
  - Worker worktrees of finished attempts whose branch is merged into the
    **plan branch** (not HEAD).
  - Worker worktrees beyond the recycle pool.
  - Plan worktrees of archived plans whose worktree is clean.

  Only **reported** (attention item `kind: "stale-worktrees"`, with a
  `WorktreePrune` command that removes the selected entries):
  - Kept worktrees (`AttemptWorktree`) of cancelled attempts whose stage later
    succeeded.
  - Folders under `sambl-worktrees/<inst>/` and `sambl-plans/<inst>/` that no
    journal record references.
  - Anything with unmerged commits or uncommitted changes.

### As implemented

- **Recycling.** A worker checkout is recyclable when no live attempt uses it,
  its last user wasn't cancelled, and it is registered, clean and has its
  `HEAD` merged into the plan branch. The attempt records the reused path with
  `AttemptWorktree.recycled = true`. The folder keeps its first attempt's name.
  The recycle pool is `max(1, widest parallel group)` (capped at
  `MAX_PARALLEL_STAGES`, or the plan's `max_workers` when lower) minus the plan's busy worker checkouts. It only
  applies while the plan isn't archived, has a stage that isn't Done/Skipped,
  and isn't on the Main policy. Otherwise merged, clean checkouts are removed.
  Merged checkouts of *failed* attempts count too, because nothing is lost.
  Multi-repo worker mirrors are recycled the same way when the new stage
  has the same repos. A folder pending removal (below) is never recycled:
  the next worker gets a fresh checkout.
- **Merged residue.** On Windows a process that still has a folder open
  (os error 32) cuts a removal short. `.git` goes first, so what is left is
  unregistered. A sweep that hits this for a merged worker checkout or
  mirror journals `AttemptCheckoutResidue { attempt_id, path, repo, branch,
  pending: true }`, which sets `AttemptWorktree.pending_removal`. Every
  later sweep, startup included, trusts that record: it removes the folder
  link-safely without asking Git again (the branch may be pruned by then)
  and journals `pending: false` once the folder is gone. A refused removal
  (a locked or dirty checkout) is not residue and is not recorded. An
  unregistered folder with no branch and no record is still only reported
  ("unmerged commits on …"). `WorktreeMerge` records its own deferred
  cleanup the same way when an attempt owns the path. Legacy checkouts keep
  their branch, so they need no record.
- **Free space.** Every dispatch first checks the reserve alone. This is how a
  low volume pauses new dispatches. Creating or re-attaching a plan worktree
  or a worker worktree checks `estimate × 1.5 + reserve`. The estimate adds
  the blob sizes from `git ls-tree -r -l <rev>`, the `node_modules` size,
  and the smallest build-cache total of those checkouts (a Cargo `target`
  of 4-8 GB dwarfs the rest; counting only tracked files and `node_modules`
  let low-disk fire late).
  That size is measured link-safely in a plan worktree of the same root or in
  the user's checkout whose lockfiles hash like those at `<rev>` (key:
  `<lockfile>=<blob sha>`). It is cached in memory for the daemon's lifetime.
  A checkout with other lockfiles is used as an uncached guess. On a
  shortage the attempt stays Created with the reason "Waiting for disk
  space …", and `low-disk-<run>` carries `free_bytes`, `needed_bytes` and
  the five largest worktrees not in use (`worktrees`, with `bytes` and
  `cache_bytes`, the part in build caches; the UI shows "N build caches").
  A sweep for space trims the build caches of every checkout not in use,
  idle or not, before the check is repeated.
  `poll_exits` runs the check every 60 s. The HTTP daemon also polls on its
  own every 5 s, so a stage waiting for space resumes with no client
  connected (before, only `/cmd` requests and open `/stream`s polled). For plans with running workers it
  raises the item below the reserve. For plans with an open item it
  re-dispatches the waiting stage, or clears the item once space is back.
  A successful dispatch clears it too. An unknown free space (the probe
  failed) never blocks. For end-to-end checks, `SAMBL_TEST_FREE_BYTES_FILE`
  names a file whose number replaces the probed free bytes on every probe
  (no number: the real probe).
- **Build caches.** Recycling keeps ignored files on purpose
  (`worktrees::recycle`), so caches grew without bound: Rust `target` dirs of
  8.4 and 4.1 GB in two plan worktrees, and an Angular worker's `.angular` of
  108 GB. `worktrees::build_caches` finds them up to three folders deep in a
  checkout (or a multi-repo mirror): folders named `target` (only with
  Cargo's `CACHEDIR.TAG`), `.angular`, `.next`, `.nuxt`, `.svelte-kit`,
  `.turbo` or `.parcel-cache` that are no link, that Git ignores and that
  hold no tracked file. Links, `.git` and `node_modules` are never entered.
  Every sweep (at least hourly while serving) deletes them, link-safely and
  logged per cache, in a plan worktree or worker checkout not in use once
  they hold more than `GlobalSettings.cache_trim_mb` (default 2048 MiB,
  0 = never): right away for a plan that is finished, landed or archived,
  otherwise once the checkout saw no Git activity (`HEAD`, `index`,
  `logs/HEAD` of its Git dir) for `cache_trim_idle_hours` (default 24). Each
  checkout is claimed while its caches go, so nothing recycles it
  meanwhile. Set in Settings ("Trim build caches above", "Trim caches of
  checkouts idle for") or with `sambl settings --cache-trim-mb <n|auto>
  --cache-trim-idle-hours <n|auto>`. The user's own checkout is never
  trimmed.
- **Pruning.** `WorktreePrune { paths }` (sent directly, or a
  stale-worktrees or low-disk brief's Remove answer) removes the paths the
  stored report lists, as the user saw them: it runs no sweep to select.
  A path the report does not list, or that is no longer stale (gone,
  being removed, worked in by an attempt in flight or a live agent, the
  plan worktree of a plan with work in flight, an unreferenced folder a
  record names now), is skipped and named in the answer
  ("removed 13 of 14 selected worktrees; <path> kept: <why>"); the rest
  go. Each path is checked again and claimed under the lock, then removed
  without it when serving. It refuses main and locked worktrees and removes
  the rest link-safely, uncommitted changes included. It deletes no
  branch, so pruned commits stay reachable. The report then lists what is
  left, and the sweep the prune owes runs on the maintenance thread. A
  sweep's report is applied without the entries that stopped being stale
  while it ran outside the lock.
- **Worker branches.** Every sweep deletes the branch of a settled worker
  attempt (not Created or Running, its agent gone) once it is fully merged
  into its plan branch and checked out in no worktree, with
  `update-ref -d refs/heads/<branch> <sha>` at the SHA just read, and logs
  it. Kept: a branch with a commit its plan branch lacks; one still checked
  out (its checkout waits for the merge, was kept after a cancel, or is
  dirty); a cancelled attempt's until a later attempt of its
  stage succeeded; a worker's on the plan branch itself; any whose plan
  branch is gone (plans archived before this existed keep theirs); and one
  whose checkout folder is still there unregistered without a residue
  record, because until it is recorded the branch is the sweep's only proof
  that the folder's work is merged. Branches
  are pruned before an archived plan's landed plan branch is deleted in the
  same sweep, so those go too.
- **Checkouts of other journals.** The sweep also looks under
  `sambl-worktrees/<other>/` and `sambl-plans/<other>/` of each base (not
  `%TEMP%`, and under test not the shared test root) for checkouts no
  repository knows any more: a `.git` file naming a Git dir that is gone,
  or a mirror or plan root whose repo checkouts all are, the `.git` at least
  an hour old (a live test daemon may be making or removing it). They are
  reported in `stale-worktrees` ("left by another Sambl journal (<id>)"),
  never removed by the sweep: `WorktreePrune` removes a selected one
  link-safely. A checkout another journal still has registered in Git is
  left alone.
- **Default worktree root.** `%LOCALAPPDATA%\Sambl\worktrees` on Windows,
  `$XDG_STATE_HOME/sambl/worktrees` (else `~/.local/state/sambl/worktrees`)
  on unix, with the `sambl-worktrees/<inst>/` and `sambl-plans/<inst>/`
  layout below it. `SAMBL_WORKTREE_ROOT` (an absolute path; relative values
  are ignored) overrides it for the whole daemon. A workspace's
  `worktree_root` still wins over both. `disk::default_worktree_root` reads
  this once when the daemon opens its journal. Unit tests use
  `%TEMP%/sambl-test-worktree-root/<pid>` (marked) unless they set a root themselves.
- **Worktree root.** `WorkspaceSetDiskSettings { workspace_id, min_free_bytes,
  worktree_root }` replaces both values (`None` resets to 5 GiB / the default
  root). A new root applies to worktrees created afterwards. The free-space
  check measures the volume of the root new worktrees go to.
- **Worktrees from before the move off `%TEMP%`.** Journaled paths are kept
  (`AttemptWorktree`, `PlanRepoBranch.worktree`). `%TEMP%` is the only place
  that still derives a worktree path from the temp dir
  (`disk::temp_worktree_base`). It is searched, like every configured root,
  by the sweep and the unreferenced-folder report (`worktree_bases`), by
  `attempt_checkout` for attempts started there, and by the landing check
  that refuses a base held by a daemon checkout. A plan keeps its plan root
  where a recorded plan worktree of it still exists. A plan worktree whose
  recorded path is gone is re-attached below the current root, and the new
  path is journaled (`PlanBranchCreated` replaces the record). For a
  multi-repo plan, what is left of the old plan root (links and empty
  folders) is then removed link-safely once none of its plan worktrees is
  there. Archive cleans the recorded plan root, not the current default.

## Archive and delete

- **Archive** (`RunSetArchived`, lib.rs:1712, which today only changes
  navigation) also cleans up:
  - Worker worktrees whose branches are merged are removed.
  - If every repo is landed (the plan branch is an ancestor of the base), the
    plan worktree is removed link-safely and the plan branch is deleted with
    `update-ref -d refs/heads/sambl/plan/<run> <sha>`. `git branch -d` isn't
    used, because it judges "merged" against HEAD.
  - If the plan is not landed, the plan branch stays and the plan worktree is
    removed only if it is clean, to free disk.

  Unarchiving recreates nothing. The next dispatch recreates the plan worktree
  from the branch. As implemented, archive runs the stale sweep. It skips
  plans with attempts in flight. A dirty plan worktree is reported, not
  removed. A deleted plan branch is journaled as `PlanBranchDeleted` and
  its `Run.branches` record dropped, so a later dispatch creates a new plan
  branch from the base.
- **Delete** (new `RunDelete { run_id, discard_unlanded }`) refuses while
  unlanded commits exist, unless `discard_unlanded` is set. It then removes all
  worktrees link-safely and deletes the plan branch and worker branches.
- **Workspace archive** stays navigation-only (open question 12).

## Forking a plan

`RunFork { run_id, title, include_unfinished, by }` (`sambl plan fork --run
<id> [--title <t>] [--done-only]`, `packages/daemon/src/fork.rs`) copies a plan
in its current state into a new plan; the source does not change.

- The fork gets the source's root, base branches, settings, notes, waits (kept
  releases included) and parent, so a fork of a subplan is its sibling and a
  fork of a parent copies only its own stages. Stages get new IDs in the same
  order: done (and skipped) stay so, running, blocked, failed and queued become
  queued, proposed stay proposed; `--done-only` copies only done stages. The
  auto-added Verify plan stage is never copied; the fork gets its own when its
  settings ask for one. Attempts, panes, briefs, messages, checks, slider
  suggestions and landing records are not copied.
- For each source plan branch the fork gets `sambl/plan/<journal id>/<fork>`
  and its plan worktree at the source plan branch tip, with the source's
  `forked_from` (base commit), so diffs, landing and the unchanged check work
  as usual. Unmerged worker results are not in it. A source without a plan
  branch gives a fork without one. The Git work runs outside the daemon lock,
  like landing; branches made for a fork that then fails to journal are
  removed again.
- The fork is journaled as one batch: `RunCreated` with
  `Run.forked_from: PlanForkOrigin { run_id, title, at, commits, done_stages }`
  (missing on older events = not a fork) and its `StageAdded` events. It
  starts paused. Its orchestrator context names the source and the stages done
  at fork time; `sambl plan list` shows "forked from run-N".
- Either plan lands first; the other then merges normally, as they share the
  copied commits.
- Knowledge pending on the source branch applies to the fork when the fork's
  copied tip contains its origin commit (`knowledge_sync::fork_carries`). If
  the source's branch goes unlanded, a fork that has the commit takes the
  entry over instead of it being retired.
- Sessions, archived plans (and subplans of an archived parent) and unknown
  run IDs are refused.

## Sessions

A plan-less agent or terminal session is a run with `kind: session`, no
stages and a `Run.session` record (`packages/daemon/src/sessions.rs`). Old
journals have no `kind`; their runs load as plans. Sessions are never
dispatched, so barriers and the four-worker cap don't apply to them.

- **`SessionCreate { root, title, agent_cli, mode, panes }`** creates
  `session-<n>` and spawns `panes` panes (1 to 4, default 1): `pane-session-<n>`,
  then `pane-session-<n>-2` and on. They run `agent_cli`, or a terminal when none
  is given, with `SAMBL_RUN_ID` and `SAMBL_SESSION_ID` set to the session id. If
  any pane can't start, the session is discarded.
  - **Worktree mode (daemon default).** The session branch `sambl/session-<n>` forks
    from the resolved base branch (plan override, workspace setting, safe
    checked-out branch), into `sambl-plans/<journal id>/session-<n>`. The
    branch is recorded in `Run.branches` like a plan branch. When no safe base
    exists, the session isn't created.
  - **Main mode.** The session runs in the root checkout, with no branch or
    worktree. The UI starts plain terminals in main mode and coding agents in
    worktree mode unless the user picks the other. Several panes launched
    together become one session, unless the user asks for separate sessions.
    An open main-mode session holds merges only while the root is dirty.
  - Later panes of the session (`AgentSpawn`) start in the same directory.
    Claude panes record their minted `NativeSessionRef`, so after a daemon
    restart (which puts them to sleep, see docs/c4.md) Wake resumes them with
    `--resume`.
- **`SessionLand { run_id }`** lands a worktree session through the plan
  landing path, at the current tips. A conflict raises the `landing-conflict`
  item and changes nothing. After a landing, the session's panes close, its
  worktree is removed and the session is archived. The archive sweep then
  deletes the landed branch.
- **`SessionDiscard { run_id }`** closes the panes, removes the worktree
  (dirty or not) and the branch, and archives the session. A main-mode
  session's checkout is left as it is.
- **`SessionPromote { run_id, title }`** turns an open session into a plan
  **in place**: the run keeps its ID and becomes `kind: plan` (titled `title`,
  or as before), its `Run.session` record stays with state `promoted`, and its
  panes keep running. Journaled as `SessionPromoted`.
  - **Why in place, not a linked plan.** A worktree session's branch is already
    recorded in `Run.branches` exactly like a plan branch, forked from the
    resolved base. Reusing it as the plan branch means stages fork their
    worktrees from `sambl/session-<n>` and `RunLand` merges it into the
    original base, with no second branch to land through, no ordering between
    two landings and no plan-to-session link to keep consistent. The run ID
    stays too, so `SAMBL_RUN_ID` in the live panes already names the plan.
  - **Uncommitted work.** Before anything else, whatever is uncommitted in the
    session worktree (untracked files included, ignored ones not) is committed
    to the session branch with hooks skipped (`SessionPromoted.commit`). Workers
    then fork from it, and their merges into the plan worktree find it clean.
    If the commit fails, nothing is promoted. The worktree itself carries
    forward as the plan worktree.
  - **Workers.** A promoted worktree session's plan checkout is where the
    conversation already works, so its `worktree_policy` becomes `isolated`:
    no worker runs in that checkout.
  - **Orchestrator pane.** The session's agent pane (its first pane, else
    another agent-CLI pane; live ones first) is retitled `orchestrator ·
    <cli>`. That title is what binds an orchestrator: `live_orchestrator`
    routes worker messages to it, the UI shows it as the plan's orchestrator,
    and a relaunch after a daemon restart gets the orchestrator role. The live
    agent is told in place, in one submitted line: it orchestrates the plan now,
    which branch it is on, and the orchestrator brief with its run ID for
    `sambl plan add`. A terminal session has no agent pane; the UI starts an
    orchestrator for the plan as for any plan without one.
  - **Main mode.** There is no session branch: the plan forks
    its plan branch from the base at its first stage, like a new plan. The
    user's checkout is left as it is, uncommitted changes included; a promoted
    session no longer holds merges into it.
  - New panes of the promoted run start at the plan root, like any plan's; the
    session verbs refuse it ("already promoted").
- **Held merges.** A main-mode session may leave the root checkout dirty while
  it is open (neither landed, discarded nor archived). While it does, two
  kinds of merge into that checkout are held rather than failed:
  - a legacy attempt's merge (`WorkerDone`);
  - a landing whose base is checked out there.

  The daemon raises `session-dirty-checkout-<plan>` (kind
  `session-dirty-checkout`), and the attempt stays running. The preview lists
  the hold as a blocking reason. When the session ends, the items it held are
  cleared, and each waiting worker is told to run `sambl worker done` again. A
  merge that later succeeds also clears its item.

## Migration of existing plans

- A Run with an empty `branches` list is **legacy**. Every existing attempt
  keeps the legacy path to the end:
  - It forked from the user's HEAD.
  - `WorkerDone` merges into the user's checkout with today's checks.
  - Sweeping and settling judge "merged" against HEAD.

  An attempt is plan-mode exactly when its `AttemptWorktree.forked_from` or
  `plan_branch` is set.
- **At the next dispatch** of a legacy plan with no legacy attempt still active,
  the daemon creates plan branches. The base choice follows the rules above.
  When the user's checkout is on a `sambl/...` branch (battle today), the
  explicit choice also offers "fork from the current branch (keeps the work
  already merged there)".
- **A legacy kept worktree** (a paused attempt from before the change) is merged
  into the plan branch at its done only if it brings no foreign commits: no
  commits in `plan..kept` other than those after its own fork point. Otherwise
  an attention item explains which commits it would bring and nothing is
  merged.

## Wire additions (sketch, not implemented)

`PlanSettings` is `Copy`, so string-valued settings go on `Run` or on a new
workspace settings record, not into `PlanSettings`.

```rust
/// Base branch chosen for one repo of a workspace. `repo` is the path relative
/// to the workspace root; "" is a single-repo workspace's own repo.
pub struct RepoBase { pub repo: String, pub base_branch: String }

pub struct WorkspaceSettings {
    pub workspace_id: String,              // same key as WorkspaceSetArchived
    #[serde(default)] pub base_branches: Vec<RepoBase>,
    #[serde(default)] pub worktree_root: Option<String>,
    #[serde(default)] pub min_free_bytes: Option<u64>,
}

// On Run (all #[serde(default)], empty = legacy):
pub base_branches: Vec<RepoBase>,          // plan override
pub branches: Vec<PlanRepoBranch>,

pub struct PlanRepoBranch {
    pub repo: String,
    pub base_branch: String,
    pub plan_branch: String,               // sambl/plan/<instance-id>/<run-id>
    pub worktree: String,                  // absolute plan worktree path
    pub forked_from: String,               // base SHA at creation
    pub landing: LandingState,
}

#[serde(tag = "state", rename_all = "kebab-case")]
pub enum LandingState {
    Unlanded,
    Landing { started_at: String },
    Landed { from: String, to: String, at: String },
    Conflict { files: Vec<String>, at: String },
    Blocked { reason: String },
}

// On AttemptWorktree: forked_from: Option<String>, plan_branch: Option<String>
// On Stage: #[serde(default)] repos: Vec<String>

// Commands
WorkspaceSetSettings { settings: WorkspaceSettings }
RunSetBaseBranch { run_id, repo: String, base_branch: String }
RunLandPreview { run_id, repos: Option<Vec<String>> }   // → LandingPreview, no events
RunLand { run_id, repos: Option<Vec<String>>, expect: Vec<LandExpectation> }
RunDelete { run_id, discard_unlanded: bool }
WorktreePrune { paths: Vec<String> }
// worker CLI: `sambl worker repo add <rel>`; user CLI: `sambl plan land`, `sambl plan base`

pub struct LandExpectation { pub repo: String, pub base_sha: String, pub plan_sha: String }
pub struct LandingPreview { pub repos: Vec<RepoLandingPreview> }
pub struct RepoLandingPreview {
    pub repo: String, pub base_branch: String, pub base_sha: String, pub plan_sha: String,
    pub commits: u32, pub files_changed: u32,
    pub base_checked_out_at: Option<String>, pub blocking: Vec<String>,
    pub push_triggers: Vec<PushTrigger>,
    pub pending_migrations: Vec<PendingMigration>,
}
pub struct PushTrigger { pub file: String, pub name: String, pub class: String /* deploy|ci|unknown */, pub evidence: String }
pub struct PendingMigration { pub tool: String, pub path: String, pub applied_by: Option<String> }

// Events
WorkspaceSettingsChanged { settings: WorkspaceSettings }
RunBaseBranchSet { run_id, repo, base_branch }
PlanBranchCreated { run_id, branch: PlanRepoBranch }
PlanBranchRemoved { run_id, repo }
RunLandStarted { run_id, repos: Vec<String>, at }
RunLanded { run_id, repo, base_branch, from, to, at }
RunLandFailed { run_id, repo, reason, conflict_files: Vec<String>, at,
                base_branch, base_sha, plan_branch, plan_sha }
```

New attention kinds: `base-branch`, `landing-conflict`, `low-disk`,
`stale-worktrees`.

## Changes per function (for the implementation stage)

- **`worktrees::create`**: add a start-point argument
  (`create_from(repo, path, branch, start)`).
- **`merge_branch`, `is_merged`, `merged_by_daemon`, `branch_changes`**: take the
  merge target (a worktree path plus a ref) instead of the implicit repo HEAD.
- **`merge`**: honours `into` by merging in the worktree that has `into` checked
  out.
- **`remove_checkout`, `cleanup_merged`**: use `remove_tree_link_safe`.
- **`prepare_worker_checkout`** (lib.rs:2376): runs `ensure_plan_branches(run, repos)`
  first, which may return "waiting for base branch" or "waiting for disk space"
  as a wait reason rather than an error. It then returns the plan worktree for
  in-plan workers, or creates (or recycles) a worker worktree from the plan
  tip.
- **`worktree_for_attempt`** (lib.rs:2086): busy means an active worker **of the
  same plan** in the plan worktree. Main + busy waits instead of erroring.
- **`WorkerDone`** (lib.rs:1407–1438):
  - Plan-mode attempts merge in the plan worktree, and "already merged" is
    judged against the plan branch.
  - Workers that ran in the plan worktree get a cleanliness check and no merge.
  - Legacy attempts keep the current code.
- **`settle_landed_attempt`** (lib.rs:2312): uses `merged_by_daemon(plan_worktree, plan_branch, ..)`.
  Without this, `recover_after_restart` would relaunch workers whose work is
  already on the plan branch.
- **`recover_after_restart`** (lib.rs:464): also reconciles plans:
  - **Interrupted landing** (`RunLandStarted` without an outcome): if the base
    already equals the plan tip, record `RunLanded`. If the plan worktree has
    `MERGE_HEAD`, run `merge --abort` and record `RunLandFailed("interrupted")`.
  - **Plan worktree missing but branch present**: `worktree prune`, then
    recreate at the next dispatch.
  - **Plan branch missing**: raise an attention item and never silently
    recreate it from the base.
- **`sweep_merged_worktrees`** (lib.rs:2220): judges merged against each
  attempt's own target. With plan branches, worker branches aren't in the
  user's HEAD until landing, so a HEAD-based sweep would never free them. That
  is a disk leak. The sweep also runs the stale-worktree report.
- **`explain_dirty_main`** (lib.rs:2256): counts only same-plan owners in the
  plan worktree.
- **`checkout_wait_reason`** (lib.rs:3521): a non-git root with discovered repos
  is a normal multi-repo plan root.
- **`worker_brief`** (lib.rs:3657–3658): names the plan branch, the worker
  branch, the repos and links, and says "the daemon merges into
  `sambl/plan/<run>`; never create or remove worktrees or branches yourself".
- **Pause with stop workers** (lib.rs:1926): the kept `AttemptWorktree` records
  `forked_from` and `plan_branch`.

## Tests to add with the implementation

- `worker_branch_forks_from_plan_branch_not_user_head`
- `worker_done_merges_into_plan_branch_and_leaves_user_checkout_untouched`
- `dirty_user_checkout_does_not_block_worker_merges`
- `two_plans_on_one_repo_never_share_commits_before_landing`
- `landing_fast_forwards_base_checked_out_in_clean_user_checkout`
- `landing_refuses_a_dirty_user_checkout_without_touching_it`
- `landing_conflict_aborts_in_plan_worktree_and_raises_attention`
- `landing_updates_an_unchecked_out_base_by_compare_and_swap`
- `landing_never_pushes` (bare remote's refs unchanged)
- `deploy_trigger_on_checked_out_branch_requires_explicit_base`
- `landing_preview_lists_deploy_workflow_and_unapplied_prisma_migrations`
- `multi_repo_workspace_creates_plan_branches_per_touched_repo`
- `multi_repo_landing_moves_nothing_when_one_repo_fails_validation`
- `legacy_plan_keeps_legacy_merge_until_next_dispatch`
- `sweep_removes_worker_worktrees_merged_into_plan_branch`
- `settle_landed_attempt_recognizes_merges_into_plan_branch`
- `low_free_space_defers_worktree_creation_with_attention`
- `sequential_stages_reuse_plan_worktree_and_recycle_worker_worktrees`
- `archive_of_landed_plan_removes_plan_worktree_and_branch`
- `removing_a_worktree_unlinks_a_junction_and_leaves_its_target_untouched`
  (and the variants in [Link-safe cleanup](#link-safe-cleanup))

## Open questions

1. ~~**Branch namespacing.**~~ Resolved: new plan branches are
   `sambl/plan/<instance-id>/<run-id>` (see [Branch model](#branch-model)).
   An existing plan branch the Run doesn't record is still never adopted
   (unless this daemon's own plan worktree has it checked out).
2. **User-checkout escape hatch.** Should `Main` keep a legacy "work in the
   user's checkout" variant, for plans that need the user's running dev server
   or IDE state?
3. **Committing in the plan worktree.** Is requiring workers in the plan
   worktree to commit before `worker done` acceptable, or should the daemon
   commit leftovers as "wip: <stage>"?
4. **Sibling repos outside the plan.** Link to the user's checkout (proposed;
   a worker could edit through it), give each a plan worktree (disk), or
   provide nothing (breaks `file:../x` installs)? *Implemented as proposed:
   links, listed in the brief as "do not edit".*
5. **Who declares a stage's repos.** The orchestrator via `Stage.repos`, the
   worker on demand, or both (proposed)? *Implemented as proposed: both.*
6. **Landing multiple repos.** Should all-repos-together remain the default
   when only one repo has changes? Should partially landed plans block new
   dispatches? *Implemented: all repos together stays the default, and repos
   without changes are skipped rather than blocking. A partially landed plan
   doesn't block dispatches.*
7. **History shape on the base.** Fast-forward keeps every worker merge commit
   on the base. Should there be a squash option (one commit per plan)? It would
   need a merge commit or rewrite on the base, not a fast-forward.
8. **Bringing the base in.** Merge (proposed) or rebase? And should a
   verification gate (a test command run in the plan worktree) be required
   before landing?
9. **Remote-only bases.** Should the daemon ever `git fetch` to check that the
   local base is current before landing? It never pushes, but fetching is
   read-only network access.
10. **Deploy detection beyond GitHub Actions.** Vercel/Netlify git
    integrations deploy from the provider's configured production branch,
    which isn't in the repo. Is "present, not analysed" enough?
11. **Migration tools beyond Prisma.** Which tools come next, and should an
    unapplied migration block landing or only warn (proposed: warn)?
12. **Workspace archive.** Should it also run each member plan's archive
    cleanup?
13. **Plan lifecycle after landing.** Close the plan automatically, or keep it
    open for follow-up stages (proposed: keep it open)?
14. **Disk defaults.** Is a 5 GiB reserve and a 1.5× estimate right? The
    default worktree root moved off `%TEMP%` to `%LOCALAPPDATA%\Sambl\worktrees`
    (`SAMBL_WORKTREE_ROOT` overrides it). That is still on C:. Should the
    default move to another fixed drive when that has more space?
15. **Submodules** in plan worktrees: `git worktree add` doesn't initialise
    them. Should the daemon run `submodule update --init`, or leave it to the
    worker?

## Verification

Date: 2026-09-27. Windows 11, a real daemon built from this branch
(`CARGO_TARGET_DIR=<scratch> cargo build -p sambl-daemon -p sambl-cli`),
never the live :4499 daemon. Script:
`packages/ui/scripts/verify-plan-branches-e2e.mjs`, run as
`SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-plan-branches-e2e.mjs`
from `packages/ui` (about 1 minute). It writes its results to
`docs/verification/plan-branches/e2e-results.json` (or `VERIFY_OUT`); the stale-worktree report
after the restart: `e2e-stale-after-restart.json`.

**Setup.** The script copies the binaries to `%TEMP%/sambl-plan-branches-e2e`,
makes a scratch repo on `main` (`README.md`, `shared.txt` = `base`), and
starts its own daemon on :4640 with the `SAMBL_*` variables unset,
`SAMBL_DATA_DIR` in the scratch folder, and a rustc-built fake agent as
`claude`/`omp`, so no real agent session starts. Plans use
`worktree_policy: isolated` and `start_policy: auto`. Workers are played by the
script: it commits in the worker's worktree, then sends `worker-done`. Before
any plan exists, the user's checkout gets work in progress, which stays
through the whole worker phase:
- `README.md` modified (plan A's worker changes the same file),
- `user-staged.txt` staged,
- `scratch-notes.txt` untracked.

**Steps and results** (34/34 checks pass):

| # | Step | Result |
|---|---|---|
| 1 | Create plans A and B on the same root, add one stage to each | Both workers run at the same time. `sambl/plan/<journal>/run-1` and `sambl/plan/<journal>/run-2` are created from `main`, with plan worktrees at `sambl-plans/<journal>/run-N`. The worker worktrees at `sambl-worktrees/<journal>/run-N-attempt-M` fork from their plan's tip. The user's checkout is unchanged (branch, HEAD, `git status`). |
| 2 | Worker A1 commits `a.txt`, `shared.txt`=`A` and a `README.md` change; `worker-done` | Accepted while the user's checkout has the modified, staged and untracked files, including the overlapping `README.md`. The work merges into `sambl/plan/<journal>/run-1` (`merge sambl/<journal>/run-1/attempt-4`). |
| 3 | While B1 still runs | `sambl/plan/<journal>/run-1` has `a.txt`. `sambl/plan/<journal>/run-2` and B1's worktree don't. `main` is still the initial commit. |
| 4 | Worker B1 commits `b.txt`, `shared.txt`=`B`; `worker-done` | Accepted. Plan A's branch has `a.txt` and not `b.txt`; plan B's has `b.txt` and not `a.txt`. `main` hasn't moved. The user's checkout is still on `main` without `a.txt` or `b.txt`, `README.md` is still the user's edit, and `git status` is unchanged. |
| 5 | Workers exit | Both worker worktree folders are removed. `git worktree list` shows only the user's checkout and the two plan worktrees. The merged worker branches stay (only the checkouts are removed). |
| 6 | Preview and land A while the user's edits are still there | The preview reports `base_checkout_clean: false` with the blocking reason "main is checked out in … with uncommitted changes; commit or stash them, then land again". `plan land` is refused with the same reason. `main` and the user's files are unchanged. Landing, unlike worker completion, needs a clean base checkout (see [Landing](#landing)). |
| 7 | The user commits the staged file (`main` moves) and drops the `README.md` edit; `scratch-notes.txt` stays untracked | — |
| 8 | Preview and land A | No blocking reasons. Landing merges `main` into the plan branch ("sambl: bring main into sambl/plan/<journal>/run-1"), then fast-forwards the user's checkout: `main` = plan A tip, `a.txt` present, `git status` only `?? scratch-notes.txt`. `landed` is recorded, the plan A worktree is removed, and `sambl/plan/<journal>/run-1` stays. |
| 9 | Land B | Refused: "Landing Plan B into main conflicts in shared.txt. Nothing was changed; merge main into sambl/plan/<journal>/run-2 in <plan worktree> and resolve, then land again." A `landing-conflict` item (`landing-conflict-run-2`) is raised with the same text. `main`, the user's checkout (HEAD, status), and plan B's branch are unchanged. The plan B worktree is clean and not mid-merge. |
| 10 | Add stage B2 to plan B; its worker merges `main`, resolves `shared.txt` to `A`+`B`, and finishes | B2 forks from the plan B tip and merges back. Landing B then succeeds: `main` has `a.txt`, `b.txt`, `user-staged.txt` and the resolved `shared.txt`. The conflict item clears. The plan B and B2 worktrees are removed, and `git worktree list` shows only the user's checkout. |
| 11 | Plan C1: while another process has its working directory inside C1's worktree, `worker-done` | Accepted and merged. The worktree is unregistered, but Windows can't delete the folder while a process is in it, so the folder is left behind. |
| 12 | Plan C2 running with an unmerged commit; a stray folder `sambl-worktrees/<journal>/run-15-attempt-999999` planted; the daemon killed (with its workers) and restarted | The startup sweep removes the leftover C1 folder. C2's attempt is still running, its session is relaunched, and its worktree with the unmerged commit is kept. The stray folder is reported in a `stale-worktrees` item ("not referenced by any journal record"), not deleted. |
| 13 | `worktree-prune` of the reported entries | The stray folder is removed, the item clears, and C2's worktree stays. |
| 14 | C2 finishes, plan C lands, the daemon restarts again | `sambl-worktrees/<journal>/` and `sambl-plans/<journal>/` are empty. `git worktree list` shows only the user's checkout, `git worktree prune --dry-run` finds nothing, and there is no `stale-worktrees` item. The user's checkout is on `main` with only `?? scratch-notes.txt`. |

**Fixed during the verification: slow detached daemon.** The first runs
failed because `sambl plan add` (and `plan preview`) hit the CLI's 8 s read
timeout. Dispatching a stage took 17–18 s, and every git call from the daemon
took 0.35–0.7 s. The cause: the daemon runs detached, without a console (the
script, and the CLI's own `ensure_http_daemon`, start it with
`DETACHED_PROCESS`), so Windows gave every console child (git, `cmd` for
`mklink`) a new console. Measured from a detached process, 10 `git rev-parse`
calls take 4.6 s without `CREATE_NO_WINDOW` and 0.45 s with it. The daemon's
git and `cmd` helpers now spawn with `CREATE_NO_WINDOW`
(`worktrees::quiet_command`, also used by `deploy.rs` and the
`checkout_wait_reason` probe). After the fix, adding a stage (which
dispatches its worker) takes 1.4–2.9 s. A daemon started from a terminal
already had a console, so it wasn't affected.

**Observed, not changed:**
- Plan branch names weren't namespaced per journal ([Open questions](#open-questions)
  1). A second daemon with a fresh journal on the same scratch repo failed its
  first dispatch with "branch sambl/plan/run-1 already exists but this plan
  never recorded it; it was left untouched". Fixed on run-29635: new plan
  branches are `sambl/plan/<journal>/run-N`
  (`two_journals_on_one_repo_get_separate_plan_branches`).
- Merged worker branches (`sambl/<journal>/run-N/attempt-M`) are never
  deleted; only their checkouts are.
- Unit tests: `cargo test -p sambl-daemon` and `pnpm --filter sambl-ui test`
  pass (run with `C:\Windows\system32` first on PATH; see the notes on GNU
  `timeout` in the daemon tests).

### Multi-repo workspace

Date: 2026-09-27. Windows 11, a daemon built from this branch into a scratch
`CARGO_TARGET_DIR` (deleted afterwards), never the live :4499 daemon.
Script: `packages/ui/scripts/verify-multirepo-e2e.mjs`, run as
`SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-multirepo-e2e.mjs`
from `packages/ui` (about 2.5 minutes, most of it waiting for the 60 s
free-space re-check). It writes its results to `docs/verification/multirepo/e2e-results.json` (or `VERIFY_OUT`),
and the landing preview: `e2e-preview.json`. `SAMBL_E2E_TRACE=1` adds
timestamps and a watcher process that logs when a guarded path disappears
(`watch.log` in the scratch folder).

**Setup.** The scratch folder is `%TEMP%/sambl-multirepo-e2e`. Its daemon runs
on :4645 with its own `SAMBL_DATA_DIR`, the `SAMBL_*` variables unset, a
rustc-built fake agent as `claude`/`omp`, and `SAMBL_TEST_FREE_BYTES_FILE`
(1 TiB unless a check sets it lower). The workspace root (a scratch `booking/`) is not a
Git repo and holds three repos:
- `acme-web`: `master` checked out, with `.github/workflows/deploy.yml`
  (push to `master` and `develop`, `environment: production`,
  `appleboy/ssh-action`, no prisma migrate step), a `develop` branch one
  commit ahead, and a bare `origin` remote holding both branches
  (`origin/HEAD` = `master`).
- `acme-booking`: `main`, depends on `"capacitor-lib": "file:../capacitor-lib"`.
  `npm install` in the user's checkout makes `node_modules/capacitor-lib` a
  junction to the sibling, and the script adds `node_modules/shared-cache`, a
  junction to `outside/shared-cache`, a folder outside every repo.
- `capacitor-lib`: `main`, the sibling.

Guarded throughout: a hash of every entry (content hash for files, target for
links, never followed) of `outside/shared-cache`, of all of `capacitor-lib`
(its `.git` included), and of the user's `acme-booking/node_modules`. The
workers' and plan worktrees' `acme-booking` get the same install: a real
`npm install --offline` (a junction to `../capacitor-lib` through the mirror)
plus the `shared-cache` junction. Workers are played by the script: it
commits in the worker's checkouts, then sends `worker-done`.

**Steps and results** (34/34 checks pass; five consecutive runs passed):

| # | Step | Result |
|---|---|---|
| 1 | Plan A (isolated), stage A1 on `acme-booking` and `acme-web` | Discovery finds the three repos. A1 waits: its attempt is Created with no worker, "Waiting for a base branch for acme-web: a push of master runs .github/workflows/deploy.yml (deploy; …)". Item `base-branch-run-1-acme-web` offers `develop` (recommended, with its own deploy warning) and `master` (with the warning). No plan branch is created in either repo. |
| 2 | `run-set-base-branch` acme-web = `develop` | A1 starts, and the item clears. `sambl/plan/<journal>/run-1` is created in `acme-web` from `develop` and in `acme-booking` from `main` (the safe default). `capacitor-lib` gets none, and `master` isn't touched. |
| 3 | Layout | The plan root `sambl-plans/<journal>/run-1` holds the `acme-web` and `acme-booking` plan worktrees and a `capacitor-lib` junction to the user's checkout. The worker mirror `sambl-worktrees/<journal>/run-1-attempt-3` has the same shape, with both repo checkouts on the attempt branch. `npm install` in the worker's and the plan's `acme-booking` resolves `file:../capacitor-lib` (`require('capacitor-lib')` works). |
| 4 | A1 commits a helper in `acme-booking`, and `prisma/migrations/20260927120000_booking_ref/migration.sql` plus a schema change in `acme-web`; stage A2 (same repos) is added; `worker-done` | Each repo merges into its own plan branch. `develop` and `main` don't move. |
| 5 | A2 dispatches | It **recycles** A1's mirror: same folder, `recycled: true`, each checkout switched to A2's branch at the new plan tips, the `node_modules` junctions kept. No second worker folder is created. |
| 6 | A2 commits and finishes (no stage left) | The mirror is removed, and its `node_modules` junctions are only unlinked. Guarded trees unchanged. |
| 7 | Landing preview | `acme-web` → `develop`: push trigger `.github/workflows/deploy.yml` (deploy); pending migration `prisma/migrations/20260927120000_booking_ref/migration.sql` with no `applied_by`; warning "1 new migration (20260927120000_booking_ref); the deploy workflow has no prisma migrate step. Apply them to the target database yourself." The confirmation says nothing is pushed, and "Pushing `develop` in acme-web will run deploy.yml (deploy)." `acme-booking` → `main`: no triggers. No blocking reasons. |
| 8 | `run-land` with the previewed SHAs | The only refs that change are `refs/heads/develop` in `acme-web` (moved by `update-ref`, since it isn't checked out) and `refs/heads/main` in `acme-booking` (the user's checkout is fast-forwarded and still clean). `master`, the remote-tracking refs and every `capacitor-lib` ref are unchanged, and the bare remote's refs are identical before and after. The user's `acme-web` checkout is still on `master` at the same commit, and clean. Both plan worktrees (the `acme-booking` one with its junctions) are removed; the plan root keeps only its `capacitor-lib` junction. Guarded trees unchanged. |
| 9 | Plan B (Main policy), stages B1 then B2 on `acme-booking` | Both run in the plan root, with the `acme-booking` plan worktree as cwd. The `node_modules` installed during B1 is still there for B2, and no worker folder is created. |
| 10 | Archive plan B (not landed) | The plan root (the `acme-booking` worktree with junctions, and the `acme-web` and `capacitor-lib` junctions to the user's checkouts) is removed; `sambl/plan/<journal>/run-10` is kept. Guarded trees unchanged. |
| 11 | Plan C (isolated): free space set to reserve + 100 bytes, stage C1 on `acme-booking` | Nothing is created: no plan branch, plan worktree or worker folder. The attempt waits with "Waiting for disk space: 5.0 GiB free …, 5.0 GiB needed", and `low-disk-run-19` shows free 5368709220 and needed 5368710320 bytes, plus one reclaimable worktree. |
| 12 | Free space set to 1 TiB | C1 starts 45–51 s later, at the next 60 s check, with no client connected, and the item clears. |
| 13 | C1 installs and commits; a process holds `acme-booking\held` in its mirror; `worker-done` | Merged. The removal stops at the held folder (after `.git` and `.gitignore`), so the mirror is left behind. Guarded trees unchanged. |
| 14 | Release the holder, kill the daemon and its workers, restart | The startup sweep finishes the removal: the mirror is gone, and there is no `stale-worktrees` item. Guarded trees unchanged. |
| 15 | Archive plan C (after the restart; its plan worktree has junctions), then plan A (landed) | Both plan roots are removed. Plan A's landed `sambl/plan/<journal>/run-1` is deleted in both repos. Guarded trees unchanged. |
| 16 | Restart again | `sambl-worktrees/<journal>/` and `sambl-plans/<journal>/` are empty, no repo has an extra worktree registered, and there is no `stale-worktrees` item. `outside/shared-cache`, `capacitor-lib` and the user's `acme-booking/node_modules` are byte-for-byte what they were at the start. All three user checkouts are clean. |

**Fixed during the verification:**
- **Isolated multi-repo stages didn't reuse checkouts.** Every stage created
  a new worker mirror, with fresh repo checkouts and a fresh install. Worker
  mirrors are now recycled like single-repo checkouts (see
  [As implemented (multi-repo)](#as-implemented-multi-repo)). Unit test:
  `sequential_multi_repo_stages_recycle_the_worker_mirror`.
- **A headless daemon never resumed a stage waiting for disk space.** The
  60 s re-check runs from `poll_exits`, and `serve-http` only polled on `/cmd`
  requests and open `/stream` connections. With no UI open and no worker
  calling in, the stage waited forever (the first run timed out after 90 s).
  The HTTP daemon now also polls every 5 s on its own thread.
- **A test hook for the free-space probe:** `SAMBL_TEST_FREE_BYTES_FILE`
  (see [Disk usage](#as-implemented)).

**Observed, not changed:**
- **Something else on this machine deletes empty folders in `%TEMP%`, and it
  follows junctions.** One run failed its "guarded trees unchanged" check. The
  user's `acme-booking/node_modules` lost both junctions (not their targets),
  and `capacitor-lib/.git` lost its empty `objects/info`, `objects/pack` and
  `refs/tags`. No file was deleted anywhere. About 20 unrelated repos in
  `%TEMP%` (`sambl-it-create-*`, `sambl-multi-*`, `sambl-29492-live/repo`)
  lost the same empty folders in the same second (14:22:46–47 local). The
  test daemon was idle then, and the script was only polling `/snapshot`.
  The daemon's removal code deletes files and stops at the first error, so it
  can't leave this pattern. It looks like a "remove empty folders" sweep
  (`rd` without `/s` on every folder, bottom-up), which removes a junction even
  when its target isn't empty. The next five full runs passed, one of them
  with a watcher polling the guarded paths every 50 ms. During the same
  session a generated file in this stage's scratch `CARGO_TARGET_DIR` under
  `%TEMP%` also disappeared. Since then, daemon worktrees default to
  `%LOCALAPPDATA%\Sambl\worktrees`, not `%TEMP%` (see
  [Disk usage](#as-implemented)).
- Merged worker branches and unlanded plan branches stay after archive, as
  designed.
- The scratch `acme-web` deploy workflow also triggers on `develop`, so that the
  landing preview (into `develop`) names it. With a `master`-only trigger,
  `develop` is offered as the recommended base without a warning, and its
  preview lists no push trigger.
