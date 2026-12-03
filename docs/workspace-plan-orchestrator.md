# Workspace Plan Orchestrator

## Product shape

The main sidebar selects workspaces. In Orchestrator, a narrow plan rail sits immediately to its right and lists only plans for the selected workspace. The rail owns plan selection and archive/restore navigation; it is not a second stage list. The canvas renders the selected plan's pipeline and coordination state.

## Current data model

A workspace is identified by its canonical root path. A run is currently the durable plan record; runs with the same root are sibling plans. Runs with legacy empty roots remain isolated. Pipeline stages are the plan's ordered work items. This preserves existing journals while allowing multiple plans in one repository without exposing plans from other roots in the Orchestrator rail.

Plan archive state is persisted on the run projection and retained in the event journal. Archiving hides a plan from the active list; the archived view can restore it. It does not delete stages, attempts, artifacts, or terminal history.

## Interactions

- The sidebar selects a workspace root; selecting it opens that workspace's active plan.
- The Orchestrator rail switches only among plans sharing that root.
- Create a plan from the rail; it inherits the selected workspace root.
- The rail separates active and archived plans and provides archive/restore actions.
- Plan selection changes orchestrator context without restarting terminal sessions; remounted terminals replay the daemon's bounded output tail.
- The browser stores an explicitly selected run per daemon endpoint; reopening the window restores that run and binds its live orchestrator pane. Without a saved selection, it prefers a run with an existing orchestrator rather than launching another agent.
- Global attention remains in the existing queue; the rail does not duplicate it.

## Plan settings

The compact **Plan settings** control beside the selected plan title changes only that plan. Defaults are **Balanced** drafting, **Fresh worker** per step, **Automatic** start, and **Main checkout**; legacy plans inherit these values. The orchestrator automatically groups clearly independent proposed stages with the same `--parallel-group` value, inferred from each stage's purpose, specification, and dependency ordering. Dependent work remains sequential; ambiguous independence defaults to sequential. Groups form barriers, with a maximum of four active workers per plan. Existing plans without explicit groups remain sequential. Broad drafting asks for fewer cohesive stages without dropping acceptance criteria; focused drafting asks for narrower independently verifiable stages. A changed drafting preference is delivered to a live orchestrator and included in the system context of future sessions.

**Reuse worker** retains the same live OMP worker only across successful sequential stages, with a bounded worker-reported handover. Each stage still receives a distinct attempt ID and report; callbacks must use the new attempt ID because the retained process inherited the original environment. Parallel-group stages never share a retained worker, including when branches converge. **Manual** start prevents acceptance, scheduler reconciliation, and daemon restart from dispatching queued work; pressing Start on an accepted runnable stage is the explicit dispatch. Switching back to Automatic dispatches ready work.

**Worker checkout** can use the main checkout, always create an isolated Git worktree, or isolate only when another active Sambl-tracked worker has an attempt against the same canonical repository root. Another plan alone does not count as contention. Worktrees branch from committed Git state; uncommitted main-checkout changes are neither copied nor discarded. Isolated workers must commit their changes before reporting success. A clean completion merges into the currently checked-out main branch and removes the worktree; dirty checkouts and merge conflicts stop completion and preserve the worker branch/worktree for resolution.

Planned replacement: per-plan integration branches and an explicit landing step are designed in [plan-branches.md](plan-branches.md).

Planned: subplans (parent plans, plan-level waits), workspace display names and workspace knowledge are designed in [subplans-and-workspace-knowledge.md](subplans-and-workspace-knowledge.md).

## Worker lifecycle

With Automatic start, accepting a runnable stage dispatches an OMP worker in the selected plan checkout. With Manual start, the stage waits for Start. A successful attempt records its assigned agent; a startup failure is recorded on the attempt and leaves a retryable failed stage instead of a running stage with no worker. No manual worker picker exists until a selectable worker pool exists.

Workers launch OMP in interactive mode with the stage prompt as an initial CLI argument. OMP submits that prompt on startup and keeps its TUI visible in Terminal; `--print` mode is reserved for non-interactive output and must not be used for worker panes.

The Terminal view classifies active attempt panes as Agents even though worker panes have no restart profile. It shows the active attempt's terminal only; prior failed or completed attempts remain in the Orchestrator attempt history rather than appearing as unbound terminal duplicates.

## Backend contract

The daemon remains the sole writer. `Run.root` scopes sibling plans; `Run.archived` is durable and defaults to false for older journal events. `Run.settings` likewise defaults to balanced/fresh/auto for older events. `RunSetSettings` emits `RunSettingsChanged`, which updates the run projection and survives journal replay. Stage attempt creation, worker spawn or safe reuse, and stage status updates must converge through daemon events before clients treat work as running.

Orchestrators and attempt workers inherit `SAMBL_RUN_ID`, `SAMBL_AGENT_ID`, and `SAMBL_DAEMON_URL`; workers also inherit `SAMBL_ATTEMPT_ID`. The daemon adds the directory containing the `sambl` CLI to their inherited `PATH`, checking `SAMBL_CLI_BIN` first (an explicit path to `sambl`/`sambl.exe`), then a sibling of the daemon executable (or Cargo's parent of `deps`), then inherited `PATH`. If none is available, spawning fails with instructions to build `sambl-cli`, install it on `PATH`, or set `SAMBL_CLI_BIN`. Packaged installations with separate CLI and daemon directories should set `SAMBL_CLI_BIN`.

## Managing other plans

The CLI reads and creates plans from the daemon snapshot:

- `sambl plan list [--root <dir>] [--json]` lists every run: ID, title, root, status, archived flag, stage count, a per-status stage tally, and how many stages are still proposed. `--root` keeps only runs bound to that workspace; paths compare regardless of separators, trailing slashes and (on Windows) case. `--json` prints an array of `{id, title, root, status, archived, stage_count, stage_statuses, proposed, stages: [{id, title, status, accepted}]}`.
- `sambl plan create --title <t> [--root <dir>] [--json]` sends the existing `run-create` command and prints the new run ID; `--json` prints `{run_id, title, root, seqs}`. Without `--root`, the root is that of the plan named by `SAMBL_RUN_ID` (so an orchestrator's new plan is a sibling in its own workspace), else the current directory. Relative roots are made absolute.
- Subplans ([design](subplans-and-workspace-knowledge.md)): `sambl plan create --title <t> --parent <run> [--wait-for <run>[,<run>]] [--wait-until done|landed]` creates a plan under a top-level parent (its root defaults to the parent's). `sambl plan edit --run <id> [--title <t>] [--parent <run>|""] [--wait-for <run>,...|""] [--wait-until done|landed]` (no `--stage`) sends `run-edit`: `--parent ""` makes the plan top-level, `--wait-for ""` clears its waits. Plans nest two deep, wait only for siblings (same workspace and parent), and wait cycles are refused. A waiting plan starts no stage, even with start policy auto, until the plans it waits for have every approved stage done or skipped; the daemon then latches the release, notifies the plan's orchestrator (`plan_wait_released`) and, under auto, starts its stages. Manual Start is refused while the wait holds. Archived plans, and the subplans of an archived parent (whose own flags stay unchanged), dispatch nothing; archiving an unfinished plan others wait for raises a `plan-wait` attention item instead of releasing them.
- `sambl plan list` prints a tree: subplans indented under their parent, whose line ends with the group's step-weighted progress (`2 subplans · 3/6 steps, 50% (running, 1 running, 1 waiting)`); the status column is the derived `plan_status` (`done`, `ready`, `running`, `waiting`, `paused`, `needs-approval`, `failed`, `blocked`), not the journal's `Run.status`, and a waiting plan names what it waits for. `--flat` prints one line per plan. `--json` rows add `plan_status`, `steps`, `parent`, `children`, `waits: [{run_id, until, released}]`, `waiting`, `group_archived` and, for parents, `aggregate: {status, done, total, percent, children, running, waiting, finished}`. Rows also carry `workspace_name` (the display name, else the folder name) and `workspace_display_name` (`null` until renamed); the text line of a renamed workspace's plan reads `root <folder> (workspace "<name>")`.
- Workspace display names ([design](subplans-and-workspace-knowledge.md#workspace-display-name)): `sambl workspace rename [--root <dir> | --workspace <id>] --name <n>` sends `workspace-rename`. The name is trimmed, at most 80 characters, and need not be unique; `--name ""` restores the folder name. Only the label changes: the folder, the workspace id, plan roots, plan branches and worktree paths stay. Without `--root`/`--workspace` it renames the `SAMBL_RUN_ID` plan's workspace, else the current directory's. `sambl workspace show [--root|--workspace] [--json]` prints the id, the name, the folder, the base branches and the plans. In the UI, the workspace row's pencil (Enter saves, Escape cancels, empty resets), Settings' Workspace name field and the palette's "Rename workspace…" do the same.
- Workspace knowledge ([design](subplans-and-workspace-knowledge.md#knowledge-write-flow)): accepted operational know-how (setup, run, test, screenshots, environment, git, planning, other) is injected into every orchestrator context and worker brief of the workspace, capped at 10,000 and 6,000 characters. Agents propose with `sambl workspace knowledge propose --section <s> --title '...' --body '...' --reason '...'` (`--replace`/`--retire <kn-id>`); a proposal becomes active once the user, or the orchestrator of the proposing plan or its parent, accepts it (`accept <kp-id>`, `reject <kp-id>`); an orchestrator's own proposals need the user. The user writes directly with `add`, `edit <kn-id>` and `retire <kn-id>`; anyone may `verify <kn-id>` or `flag <kn-id> --reason '...'`. `sambl workspace knowledge show [--pending] [--all] [--json]` lists it. Titles, bodies and reasons that look like credentials are refused before they reach the journal. In the UI, the workspace row's Knowledge button opens the knowledge panel.

Orchestrators are told that their own run is the default target: unless the user names another plan, every `sambl plan` and `sambl message send` command passes `--run` with the orchestrator's own run ID (the value of `SAMBL_RUN_ID`, written out literally so Claude Code's `Bash(sambl:*)` pre-approval still applies). Only when the user explicitly asks may an orchestrator create a new plan, or add, edit, accept, or message stages in another existing plan by passing that plan's exact run ID from `sambl plan list`. It never touches another plan unprompted, keeps every stage it adds as `--proposed`, and names the target plan (title and run ID) in each reply. Running orchestrators keep the prompt they were launched with; they only pick up these rules after a fresh, non-resumed launch.

After daemon restart, OMP panes created with private journal-scoped session storage resume the single verified session for their original workspace. A pane with no conversation yet may start fresh; failed or ambiguous resumes leave it unbound without blocking the daemon. Older panes created before scoped session storage have no reliable OMP session ID and remain unbound rather than launching a different conversation. The Orchestrator view offers an explicit action to start a new conversation.

## Frontend architecture

Mount the plan rail inside the Orchestrator view, beside the canvas and to the right of the main `Sidebar`. The store reconciles orchestrator identity from explicit profile names or pane titles, excluding attempt workers; an OMP executable alone does not identify an orchestrator. Only the active surface owns its xterm: `OrchView` in Orchestrator, otherwise `Board`. Remounting replays the daemon's bounded output tail without restarting the session. Worker terminals remain mounted across view switches; finished workers leave the active terminal grid. Plan creation and archive edits reconcile from the daemon snapshot; offline mode disables writes. Demo/offline presentation must not silently substitute demo data for a live workspace.

## Acceptance criteria

A plan rail in Orchestrator lists only plans whose root matches the selected workspace, supports creating a sibling plan, and separates archived plans from active plans. Archive/restore survives daemon restart and retains plan history. Selecting a plan updates its stages, attempts, messages, and artifacts without losing terminal sessions. Starting an accepted or queued stage either records a worker assignment or surfaces a durable, retryable startup failure.
