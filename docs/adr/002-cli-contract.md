# ADR-002: CLI as the only published contract

Status: accepted
Date: 2026-09-12

## Context
N agents, one human. Agents must drive the harness (create worktrees,
snapshots, send input) and the UI must reflect everything agents do.
Per-agent SDKs scale as O(agents); a bespoke GUI-only API leaves agents out.

## Decision
The `sambl` CLI over local IPC is the only published contract
(`worktree create|list|merge`, `snapshot`, `session send`,
`plan add|edit|move|remove|accept`). Human-readable output by default, `--json`
stable and SemVer'd. UI, agents, and scripts are all clients of it.

## Consequences
- Adding an agent is a profile file, never a code path (see ADR-004).
- Pretty output is unstable by design; machines pin `--json`.
- The wire protocol (`packages/wire`) is versioned with a capability
  handshake; additive changes only, one-minor deprecation.

## Addendum (2026-09-28): sessions

Plan-less sessions (`RunKind::Session`: an agent or terminal pane without
stages or workers) are driven with `sambl session`, next to the unchanged
`session send|tail`. `[common]` is `--project`, `--id`, `--trace`, `--json`.

```
sambl session new [--root <dir>] [--title <t>] [--agent omp|claude|terminal] [--mode worktree|main] [common]
sambl session list [--root <dir>] [common]
sambl session land --session <id> [common]
sambl session discard --session <id> [common]
sambl session promote [--session <id>] [--title <t>] [common]
```

- `new` sends `session-create`. `--root` defaults to the current directory
  and is stored absolute. No `--agent` (or `terminal`) opens a plain
  terminal pane. `--mode worktree` (the default) forks `sambl/session-<id>`
  from the workspace's resolved base branch into a worktree of its own;
  `--mode main` works in the root checkout itself. Plain output is the new
  session ID.
- `list` shows every session, open or ended; `--root` keeps one workspace.
  `dirty` and `ahead` are read with `git` in the session's folder, so they
  are `null` once a session ended or when that folder is not a Git checkout.
  `ahead` counts the session branch's commits not on its base (worktree mode
  only).
- `land` sends `session-land`: worktree mode only; it lands the session
  branch into its base locally (never pushing) at the tips as they are now,
  then closes the panes, removes the worktree and archives the session. A
  main-mode session is refused ("nothing to land").
- `discard` sends `session-discard`: closes the panes, removes the worktree
  and branch (unlanded work is lost) and archives the session. A main-mode
  checkout is left as it is.
- `promote` sends `session-promote`: the session becomes a plan with the
  same ID (see "Sessions" in `docs/plan-branches.md`). `--session` defaults
  to `$SAMBL_SESSION_ID`, so a session's own agent can promote itself;
  `--title` defaults to the session's title. The promoted run no longer
  shows in `session list`; `plan list` and the `plan` verbs apply to it.
  Plain output is `<id> promoted to plan "<title>" on <branch> <- <base>`
  (no branch part for a main-mode session).

`--json` shapes. A session row (`list` prints an array of them; `new` prints
the new session's row plus the journal `seqs`):

```json
{
  "id": "session-3",
  "title": "fix login",
  "root": "C:\\work\\app",
  "mode": "worktree",
  "state": "open",
  "archived": false,
  "agent_cli": "claude",
  "cwd": "C:\\Users\\me\\AppData\\Local\\Sambl\\worktrees\\sambl-plans\\<instance>\\session-3",
  "branch": "sambl/session-3",
  "base_branch": "main",
  "worktree": "C:\\Users\\me\\AppData\\Local\\Sambl\\worktrees\\sambl-plans\\<instance>\\session-3",
  "live_panes": 1,
  "panes": [{"pane_id": "pane-session-3", "title": "claude", "agent_id": "agent-7", "live": true}],
  "dirty": false,
  "ahead": 2,
  "seqs": [41, 42]
}
```

`mode` is `worktree|main`, `state` is `open|landed|discarded`, `agent_cli`
is `omp|claude|null` (`null` = terminal). `branch`, `base_branch` and
`worktree` are `null` in main mode; a pane is `live` while an agent runs in
it. `land` and `discard` print `{"session_id": "session-3", "seqs": [...]}`.
`promote` prints the plan:

```json
{
  "run_id": "session-3",
  "kind": "plan",
  "title": "Checkout rework",
  "plan_branch": "sambl/session-3",
  "base_branch": "main",
  "orchestrator_pane": "pane-session-3",
  "seqs": [51, 52]
}
```

`plan_branch` and `base_branch` are `null` for a main-mode session until its
first stage forks `sambl/plan/<id>`; `orchestrator_pane` is `null` when the
session had no agent pane (a terminal session).
Daemon refusals exit 1 with the reason on stderr.

## Addendum (2026-09-28): the background daemon and its log

`sambl up` and `sambl daemon start` start `sambld serve-http` in the
background when nothing answers at `$SAMBL_DAEMON_URL` (default
`http://127.0.0.1:4499`; only a `127.0.0.1`/`localhost` address can be
started, on that port). Its stdout and stderr are appended to
`<data dir>/logs/sambld-<project key>.log` (`data_dir()` in
`packages/natives`: `%APPDATA%\sambl` on Windows, or `$SAMBL_DATA_DIR`; never
the project tree, a cloud-synced folder or `%TEMP%`). Before this, both went to the null
device and a crashed daemon left no trace.

```
sambl daemon start [--project <path>] [--json]
sambl daemon status [--project <path>] [--json]
sambl daemon log [--lines <n>] [--project <path>]
sambl daemon stop [--project <path>]
```

- `start` ensures the daemon is up, then prints what `status` prints. If it
  doesn't come up within about 3 s, it exits 1 with the log path and the
  log's last 20 lines on stderr.
- `status` prints whether the daemon answers, the log path and size, and
  the log's last start line with the shutdown or panic line after it. A
  start line with neither while the daemon is down reads "ended abruptly".
- `log` prints the last `--lines` lines (default 50), reaching into the
  previous file when the current one is shorter. It exits 1 when there is no
  log yet.
- `stop` sends `POST /shutdown`; the daemon logs a shutdown line and exits.
  It is refused from inside a Sambl pane (`$SAMBL_AGENT_ID` set), since that
  pane runs on the daemon it would stop, and for any request carrying
  `Origin`, so no browser page can stop the daemon.
- The log key is `--project` as given, like the journal's: a daemon
  started with `--project .` (the default) logs under the key of `.`.

`status --json`:

```json
{
  "url": "http://127.0.0.1:4499",
  "up": false,
  "log": "C:\Users\me\AppData\Roaming\sambl\logs\sambld-1a2b3c4d.log",
  "log_bytes": 48213,
  "last_start": "2026-09-28T15:40:02.114Z sambld: start pid=9120 version=0.1.0 commit=6178cf0982d6 mode=serve-http port=4499",
  "last_end": null,
  "ended_abruptly": true
}
```

`log_bytes`, `last_start` and `last_end` are `null` when there is no log or
no start line. Log format and crash forensics: `docs/daemon-ops.md`.

## Addendum (2026-09-28): a supervisor restarts a crashed daemon

`sambl up` and `sambl daemon start` now start `sambld supervise`, which runs
`sambld serve-http` as its child and starts it again after a crash (exit
code, abort, killed). A clean stop (`sambl daemon stop`, Ctrl-C, SIGTERM)
ends both. Backoff, give-up limit and what survives a restart:
`docs/daemon-ops.md`, "Restarts after a crash".

- If a supervisor for the same project and port already runs (between two
  restarts, for example), `start` waits up to about 70 s for its daemon
  instead of 3 s.
- `status` adds the supervisor's last log line (`supervisor  …`), and
  `status --json` adds `"last_supervisor"` (`null` without one).
- `sambl worker …` and every other command that reaches the daemon over
  HTTP retry a refused connection for up to 90 s when run inside a Sambl
  pane (`$SAMBL_AGENT_ID` set), printing one `retrying` line on stderr.
  Outside a pane they fail at once as before. `$SAMBL_DAEMON_RETRY_SECS`
  overrides both. Only the connect is retried, so no command runs twice.

## Addendum (2026-10-01): health checks, autostart, every start supervised

- The desktop window starts `sambld supervise` the way `sambl daemon start`
  does (same log), never a bare `serve-http`; see `docs/daemon-ops.md`,
  "Starting it".
- `GET /health` answers `{"service":"sambld","pid":N,"version":"…"}` under
  the daemon lock. The supervisor probes it and kills and restarts a daemon
  that stops answering; the window uses it to tell sambld from another
  program on the port.
- `sambl daemon autostart on|off|status [--project <path>] [--json]`: an
  opt-in start at sign-in (Windows) that runs `sambl daemon start`. Only this
  command writes it. Not in the public build (2026-12): `docs/autostart.md`,
  which the public export leaves out, has the details.
- The log's start line ends with `build=debug` or `build=release`.

## Addendum (2026-10-01): API token and protocol handshake

- Every HTTP request carries `Authorization: Bearer <token>` (from
  `$SAMBL_DAEMON_TOKEN`, else `<data dir>\daemon-token`) and
  `X-Sambl-Protocol: <PROTOCOL_VERSION>`. A refused token or another
  protocol version fails the command with the daemon's reason ("refused
  this CLI: wrong API token ...", "the daemon is too old ... restart the
  daemon ..."), never "bad rpc json". See `docs/daemon-ops.md`, "Security
  model" and "Version skew".
- `sambl daemon status` adds a `protocol` line; `--json` adds
  `protocol_version` (null for a daemon from before the handshake) and
  `protocol_problem` (null when the versions match).
- `sambl daemon ui-url` prints the UI dev server URL with the token
  (`http://localhost:5199/?[daemon=http://<addr>&]token=...`) for a browser
  tab.
## Plan editing rules (2026-09-28)
On 2026-09-28, plan edits on the live daemon silently changed the specs of
accepted stages. These rules keep a stage's content from being lost:

- `plan edit --stage` changes only the flags it is given. An omitted
  `--kind`, `--title`, `--spec`, `--parallel-group` or `--repos` keeps its
  current value, including values set by earlier edits and after a daemon
  restart. The daemon's replayed stage (used to fill omitted fields) and the
  `stages` projection apply stage events through one function
  (`sambl_journal::apply_stage_event`), so they cannot disagree.
- `--parallel-group ""` and `--repos ""` clear those fields. An empty or
  blank `--spec` is refused unless `--allow-empty-spec` is given, and a
  `--spec` without a value is an error. A script that read no spec cannot
  wipe one this way.
- `plan list --json` gives each stage its `id`, `kind`, `title`, `spec`,
  `parallel_group`, `repos`, `status`, `accepted` and `auto_accepted`, so a
  stage read there can be written back with `plan edit` unchanged.
  `snapshot --json` (`stages[]`) remains the full record.
- `plan move --run R --stage S (--after T | --before T | --to N)` reorders a
  queued or blocked stage and keeps its ID. `--after`/`--before` name another
  stage of the same plan; `--to` is the pipeline index with the stage taken
  out. Running, done and skipped stages cannot move. Use it to make the
  members of one parallel group adjacent instead of re-adding stages. The
  daemon refuses a move, `plan add --after` or `plan edit --parallel-group`
  that would put an unfinished stage before a started one outside its
  parallel group (it would start at once alongside it) or leave a parallel
  group's members apart; problems the plan already had are left alone. The
  wire command is `plan-move-stage` (`to`, `after`, `before`, exactly one),
  recorded as a `stage-moved` event. The UI's plan strip reorders by drag with
  the same command.

## Addendum (2026-09-30): testing levels

Testing values come from a chain: built-in -> global settings -> workspace
-> plan (-> stage, added later). Each layer stores only what it sets; an
unset value follows the layer above, and the most specific set value wins.
The built-in defaults live in one place, `sambl_wire::BUILT_IN_TESTING`, and
one resolver, `sambl_wire::effective_testing` (`resolve_testing` for any
list of layers), gives every effective value with its source.

| Flag | Values | Built-in |
| --- | --- | --- |
| `--test-level` | `hotfix`, `change-only`, `affected`, `full` | `change-only` |
| `--min-test-level` / `--max-test-level` | the same | `hotfix` / `full` |
| `--final-verification` | `none`, `full-suites`, `full-suites-e2e` | `full-suites-e2e` |
| `--final-verification-when` | `before-landing`, `after-landing` | `before-landing` |
| `--final-verification-scope` | `incremental` (a Verify plan run after a pass skips repos whose tree it tested), `full` | `incremental` |
| `--real-agent-checks` | `never`, `final-only`, `every-stage` | `final-only` |
| `--budget-hotfix`, `--budget-change-only`, `--budget-affected`, `--budget-full`, `--budget-final` | minutes, 1..600 | 5, 15, 30, 60, 120 |

Every flag also takes `inherit`, which clears the layer's own value.

- `sambl settings [flags]` sets the global layer inside the settings record
  (`settings-set`, every other value kept) and prints the global values
  resolved over the built-in ones. `--json` prints the settings record, whose
  `testing` holds the global layer (absent while nothing is set), with
  `effective` and `sources` added (see "every setting from the CLI").
- `sambl workspace testing [--root <dir> | --workspace <id>] [flags] [--json]`
  sets the workspace layer (`workspace-set-testing`, which replaces it) and
  prints the values resolved down to the workspace. The workspace defaults as
  for `workspace show`.
- `sambl plan testing --run R [flags] [--json]` sets the plan layer
  (`run-set-settings`, every other plan setting kept) and prints the plan's
  effective values, one per line: `test_level: affected (workspace)`. Sources
  are `built-in`, `settings`, `workspace` and `plan`. `--json` prints
  `{"run_id", "workspace_id", "testing": <plan layer>, "effective": {...}}`;
  each effective value is `{"value", "source"}`, and budgets sit under
  `effective.budgets` (`hotfix`, `change_only`, `affected`, `full`,
  `final_verification`).

Rules:

- Each layer is validated on its own, by the CLI and again by the daemon
  (`settings-set`, `workspace-set-testing`, `run-set-settings` are refused
  and nothing is journaled): `min_test_level <= max_test_level`,
  `test_level` between them, and budgets from 1 to 600 minutes.
- Across layers, a floor above the ceiling goes to the more specific layer:
  a plan's max `hotfix` beats a workspace's min `affected`. A `test_level`
  outside the resolved range becomes the bound it crossed, with that bound's
  source.
- Journals written before testing levels load with every layer unset, so
  all values are the built-in defaults. Unset layers are left out of the
  JSON (`testing` is absent), so older readers see the old shape.

### Per-stage testing levels

- `sambl plan add ... [--test-level <level> --test-reason '<one line>']` and
  `sambl plan edit --stage S [--test-level <level>|default] [--test-reason '...']`
  send `test_level`, `test_level_reason` (and on edit `clear_test_level` for
  `default`) with `plan-add-stage` / `plan-edit-stage`. The CLI sets `by`
  from `$SAMBL_AGENT_ID`; without it the command is the user's.
- Stages carry `test_level` (absent = the plan's effective default),
  `test_level_reason` (one line, at most 200 characters, whitespace
  collapsed) and `test_level_set_by` (`{"role":"user"}` or
  `{"role":"agent","agent_id":...}`), in the snapshot and in
  `sambl plan list --json` (null / `""` when unset).
- An agent's new level outside the plan's effective `min_test_level..=
  max_test_level`, or one without a reason, is refused ("ask the user");
  the user may choose any level. Keeping the current level is never refused.
- `StageEdited.test_level` replaces level, reason and setter together;
  absent (and on older events) it leaves them, so other edits never reset
  them. A new level without a reason drops the old reason.
- The level is fixed when an attempt starts: `AttemptStarted.test_level`
  (`{level, source, reason}`, source `stage` or the plan chain's) is
  journaled on the attempt (`StageAttempt.test_level`); later edits only
  affect the next attempt.
- The orchestrator's context explains the four levels, how to choose (raise
  for process launching, persistence and migrations, landing/merge,
  security; lower for docs-only or copy-only changes) and states the plan's
  default, min and max level with their sources.

### Risky paths

- Knowledge section `risky-paths`; entries, proposals and accept edits carry
  `risky: {"glob", "min_level"}` (required for that section, refused for
  any other). `knowledge-propose` and `knowledge-write` take `risky`;
  `knowledge-resolve`'s `edit.risky` replaces it while accepting.
- CLI: `workspace knowledge propose|add --section risky-paths --glob G
  --min-level L --body <why>` (`--title` optional, defaults to the glob);
  `edit <kn-id> [--glob G] [--min-level L]` and `accept <kp-id> [--glob G]
  [--min-level L]` keep what is not given; `show` prints `[glob, min level
  L]` (or `(min level L)` when the title is the glob).
- `workspace knowledge miss --run R --stage S --check C --file F...
  [--level L] [--glob G] [--min-level M] [--repo R]` sends
  `knowledge-propose-risky-miss`; it prints like `propose`.
- `plan risky --run R --attempt A --allow|--accept-risk` sends
  `attempt-risky-resolve` (`by` from `$SAMBL_AGENT_ID`, refused when set).
- Worker done can now fail with "Nothing was merged: your changes touch
  risky paths ..." (events journaled first: `attempt-test-level-raised`,
  a `risky_paths` message, a `risky-rerun`/`risky-ceiling` attention item
  with `test_level` and `risky` matches). `stage-risk-accepted` sets
  `Stage.risk_accepted`. See docs/subplans-and-workspace-knowledge.md,
  "Risky paths".

### Test commands and the testing brief

- Knowledge section `test-commands`; entries, proposals and accept edits
  carry `test_commands: {"hotfix", "change_only", "affected", "full",
  "e2e", "real_agent"}` (lists of one-line commands, empty ones left out;
  required for that section, refused for any other; the body, the notes,
  may be empty; the title defaults to "Test commands").
- CLI: `workspace knowledge propose|add --section test-commands
  [--hotfix C]... [--change-only C]... [--affected C]... [--full C]...
  [--e2e S]... [--real-agent S]... [--body <notes>]`; on `edit`, `accept`
  and `propose --replace` a list given replaces that list and the others
  are kept (`--full ''` clears one); any of these flags sends
  `test_commands`, so the daemon refuses them on other sections. `show`
  prints one indented line per list (`  change-only: `a`, `b``).
- Testing flags gain `--over-budget-multiple <n>|inherit` (1..20); `plan
  testing` / `workspace testing` print `over_budget_multiple: 3x (built-in)`.
- Attention kind `over-budget` (id `over-budget-<attempt>`, `test_level`
  set): dismissable with `attention-dismiss`.
- Worker briefs, reused-worker prompts and risky-path raise messages carry
  a generated "TESTING FOR THIS STAGE" section. See
  docs/subplans-and-workspace-knowledge.md, "Test commands and the worker
  testing brief".

### Plan presets

- `sambl plan create ... [--preset normal|hotfix|careful|release]` sends the
  preset's values as `run-create`'s new `testing` field (the plan layer,
  validated like `run-set-settings`; absent or empty = unset). An unknown
  preset is refused by the CLI before anything is sent. `--json` adds
  `"preset"` (null without `--preset`) and `"testing"` (the plan layer as
  stored, null when unset).
- Values (`sambl_wire::PlanPreset::testing`, mirrored by the UI's
  `PLAN_PRESETS`): normal writes nothing (follow the workspace and
  Settings); hotfix writes `test_level` and `max_test_level` hotfix,
  `final_verification` full-suites after-landing, `real_agent_checks` never
  and `budgets.hotfix` 5; careful writes `test_level` and `min_test_level`
  affected and `final_verification` full-suites-e2e before-landing; release
  writes `test_level`, `min_test_level` and `max_test_level` full,
  `final_verification` full-suites-e2e before-landing and
  `real_agent_checks` every-stage. The plan does not record the preset. User docs: docs/testing-levels.md.

## Addendum (2026-09-30): plan notes

- `Run.notes` (markdown, omitted when empty): standing instructions for
  every worker and the orchestrator of a plan. `run-set-notes {run_id,
  notes, by?}` replaces them (`""` clears; trimmed; at most 20000
  characters; secret-scanned like knowledge; refused for sessions and when
  `by` is a worker's agent) and journals `run-notes-changed {run_id, notes,
  at, by}` only when the text changed.
- CLI: `sambl plan notes --run R [--set <text> | --file <path> | --clear]
  [--json]`; without a flag it only prints them. `--json` prints `{run_id,
  title, notes, parent: {run_id, title, notes} | null}`; the text form
  prints `Plan notes of R:` (or `R has no plan notes.`) and a subplan's
  `From parent plan '<title>' (<id>):` part. `by` comes from
  `$SAMBL_AGENT_ID`.
- Worker briefs get a "Plan notes" section after the acceptance
  specification and before "TESTING FOR THIS STAGE", with the parent's
  notes of a subplan as "From parent plan" and the order of precedence
  (spec, plan notes, workspace knowledge; the testing section wins on
  testing); the orchestrator context gets the same section and is told to
  keep plan-wide rules there. A change sends one `plan_notes` message
  (from `daemon`) to each live worker and the orchestrator of the plan and
  of its subplans, except the orchestrator that made it.

## Addendum (2026-09-30): Sambl-run checks

- `Check` records (`sambl_wire::Check`): `{id, run_id, purpose:
  attempt|final-verification|after-landing, stage_id?, attempt_id?, level?,
  mode?, commands: [{repo?, command, dir, kind?: test|setup|merge}],
  skipped[], commit?, timeout_secs, memory_limit, log_path, started_at,
  started_by, status: running|pass|fail|timeout|cancelled|interrupted,
  finished_at?, duration_ms?, failing_command?, last_lines?,
  memory_limit_hit?, results: [{index, status, duration_ms, detail?}]}`.
  Events `check-started {check}` and `check-finished {check_id, status,
  finished_at, duration_ms, failing_command?, last_lines?, log_path,
  memory_limit_hit?, results}`; `Snapshot.checks`.
- Commands: `check-start {run_id, attempt_id, agent_id, level?,
  final_verification?, commands?, timeout_secs?}` → `{seqs, check_id,
  attached}` (the attempt's own agent only; the same commands while one
  runs attach; other commands are refused while one runs);
  `check-status {check_id? | attempt_id? | run_id?}` → `{check, progress:
  {step, steps, command, elapsed_ms, step_elapsed_ms, log_bytes, last_line}
  | null, summary}` and `check-log {check_id, after?, max_bytes?}` →
  `{check_id, text, start, end, size, running}` (both read-only);
  `check-cancel {check_id, by?}`; `check-rerun {check_id}` (Verify plan and
  after-landing checks); `check-propose-fix {check_id, target:
  this-plan|new-plan}` → `{seqs, run_id, stage_id}`.
- `Stage.auto_added` marks the daemon's Verify plan stage;
  `AttentionItem.check_id` the check of an `after-landing-check` item.
- CLI: `sambl check run [--level <l>] [--final] [--commands '<cmd>']...
  [--timeout <secs>] [--no-wait] [--json]` (worker identity from
  `$SAMBL_RUN_ID`, `$SAMBL_ATTEMPT_ID`, `$SAMBL_AGENT_ID`) prints `Started
  check <id>: N commands, time limit T. Log: <path>` (or `Attached to the
  running check`), then `[<id> i/N] <command>` per command and `[<id>] still
  running: ...` each minute, then the result: `<id> <status> after <d>`, one
  line per step, `not run:` lines, `Memory:`, the last lines unless it
  passed, and `Log: <path>`. Exit 0 only on pass. `--json` prints the final
  `Check`. `sambl check status [--check <id> | --run <id>] [--wait]
  [--json]`, `sambl check log [--check <id>] [--bytes <n>] [--follow]`,
  `sambl check cancel --check <id>`, `sambl check rerun --check <id> [--full]`,
  `sambl check fix --check <id> --target this-plan|new-plan`.
- See docs/daemon-ops.md, "Checks".

## Addendum (2026-10-01): plan slider groundwork

- `PlanSettings.max_workers` (1..8, omitted = no limit): the most workers
  of a plan running at once, set by the Parallel slider. `run-set-settings`
  refuses other values (`max workers N is outside 1..8`). Dispatch starts no
  worker while the plan's own running and starting attempts (those waiting
  for setup, disk space or the base branch included) reach it; values above
  `MAX_PARALLEL_STAGES` (4) act as 4. Lowering it stops nothing; already
  waiting attempts past it wait with "Waiting for a free worker slot (max
  workers N)", and a manual start past it is refused. Raising it starts
  queued stages at once. The orchestrator brief gains a `Max workers: N.`
  line when it is set. CLI: `sambl plan settings --run
  <id> --max-workers <1-8>|none` (none clears it); the text output gains
  `max_workers: N (plan)` or `max_workers: none (default)`, `--json` shows it
  under `settings`. Against a daemon that drops the field the CLI fails with
  "the daemon did not store --max-workers".
- `WorkspaceSettings.plan_slider_defaults` (omitted = none): where a new
  plan's four sliders start in the workspace, `{testing?, autonomy?, size?,
  parallel?}` by stop name: testing `hotfix|normal|careful|release`
  (`PlanPreset`), autonomy `ask-first|ask-on-changes|brief-me|full-auto`
  (`AutonomyStop`), size `broad|balanced|focused` (`PlanningGranularity`),
  parallel the stop's worker count `1..4`. An unset slider starts where the
  settings a new plan inherits put it. Only starting positions: nothing is
  written into plans, and plans store no slider position.
- `workspace-set-plan-slider-defaults {workspace_id, defaults?}` replaces
  them (absent, null or every slider unset clears them; a parallel stop
  outside 1..4 and unknown workspaces are refused); emits
  `workspace-settings-changed`. Terminal access over remote.
- CLI: `sambl workspace sliders [--root <dir> | --workspace <id>]
  [--testing <stop>] [--autonomy <stop>] [--size <stop>] [--parallel <stop>]
  [--json]`: each flag sets one slider, `none` unsets it, the others are
  kept; no flags prints them, one `<slider>: <stop>` line each (`none (from
  the settings a new plan inherits)` when unset). `--json` prints
  `{workspace_id, plan_slider_defaults}` (null when none).

## Addendum (2026-10-01): slider suggestions

- `Run.slider_suggestions` (omitted = none): the plan's open orchestrator
  suggestions to move a slider, `{slider, to, reason, created_at, by}` with
  `slider` `testing|autonomy|size|parallel`, `to` a stop name as in
  `plan_slider_defaults` (parallel as text, `"1"`..`"4"`), `reason` one line
  (whitespace collapsed, at most 400 characters), `created_at` epoch ms as
  text and `by` the orchestrator's agent ID. At most one per slider.
- `run-suggest-slider {run_id, slider, to, reason, by?}`: only an
  orchestrator of the plan or of its parent (`by`); the user, workers and
  other agents are refused, as are sessions, unknown stops and empty
  reasons. Replaces the open suggestion for that slider; emits
  `run-slider-suggested`. Desktop only over remote (an agent callback).
- `run-resolve-slider-suggestion {run_id, slider, apply, by?}`: the user
  only (`by` unset or `user`). `apply: true` first writes the stop's values
  into the plan settings exactly as `run-set-settings` does (so its notices
  and dispatch follow): testing replaces the plan's testing layer with the
  preset's (normal clears it); autonomy sets `start_policy`,
  `auto_accept_stages`, `auto_accept_knowledge`,
  `claude_skip_permissions` and `claude_permission_mode`; size sets `granularity`; parallel sets
  `max_workers` and `worktree_policy` (auto-when-busy for 1, isolated for
  2..4). Either way it emits `run-slider-suggestion-closed {run_id, slider,
  applied, at, by}`. Refused when no suggestion is open for the slider.
  Terminal access over remote.
- CLI: `sambl plan suggest --run R [--slider <s> --to <stop> --reason
  '<one line>' | --apply <s> | --dismiss <s>] [--json]` sends `by` from
  `$SAMBL_AGENT_ID`, then prints the open suggestions, one `<slider> ->
  <stop> (by <agent>): <reason>` line each under `Open slider suggestions
  of R:` (or `R has no open slider suggestions.`); `--json` prints `{run_id,
  slider_suggestions}`. Nothing is typed into panes for suggestions; the UI
  reads the snapshot.

## Addendum (2026-10-02): Claude Code permission mode per plan

- `PlanSettings.claude_permission_mode` and
  `GlobalSettings.claude_permission_mode` (omitted = none): a Claude Code
  permission mode Sambl pins with `--permission-mode <mode>`. The only value
  is `default` (`ClaudePermissionMode`). The plan value wins over the global
  one; with neither, no flag is passed and Claude Code starts in the user's
  own default mode, which can be "auto" (docs/daemon-ops.md, "Claude Code
  permission prompts"). Older records and snapshots load without it.
- The Autonomy slider (`PlanSlider::apply`, `run-resolve-slider-suggestion`
  with `apply`, the UI's stops) writes `default` for Ask first and Ask on
  changes and clears it for Brief me and Full auto. Full auto keeps
  `claude_skip_permissions` on, which wins: a session that skips
  permissions gets no mode.
- Launch: a Claude Code pane that does not skip permissions gets
  `--permission-mode <mode>` in front of its other lead flags, on a fresh
  launch and on `--resume` alike (a resume keeps no launch flags).
  Orchestrators and workers resolve the mode from the plan, then the global
  setting, at every launch and resume, so a change applies to panes
  launched or resumed after it. Ad-hoc agents use their own profile's mode
  first, like skip permissions. Nothing is typed into running panes; the
  existing plan-settings notice is the only message. The daemon records
  the mode it passed on the pane profile as `AgentProfile.permission_mode`
  (omitted = no flag).
- CLI: `sambl plan settings --run <id> --claude-permission-mode
  default|inherit` sets the plan's value (inherit clears it, so the plan
  follows the global value). `sambl settings --claude-permission-mode
  default|inherit` sets the global value (inherit clears it). Both are
  entries of the settings tables (addendum 2026-10-06 below): the text line
  is `claude_permission_mode: default (plan)`, `default (global)` or
  `inherit (default)` (no flag), followed by `; skip permissions wins` while
  the effective `claude_skip_permissions` is on; `--json` has
  `claude_permission_mode` (null = no flag) under `effective`. Against a
  daemon that drops the field, both fail with "the daemon did not store
  --claude-permission-mode".

## Addendum (2026-10-06): every setting from the CLI

Each settings struct has one table in `packages/cli/src/settings.rs`:
`PLAN_FIELDS` (`PlanSettings`), `GLOBAL_FIELDS` (`GlobalSettings`, nested
`notifications.*` included) and `WORKSPACE_FIELDS` (`WorkspaceSettings`). An
entry names the wire field, its flag, how the value parses (on/off, a wire
enum's names, a number, MiB or bytes with `8GiB` style sizes, a folder made
absolute, `HH:MM-HH:MM`), the word that clears an `Option` field (`inherit`
for an override of a global value; `auto`, `none`, `default` or `off`
otherwise) and the global field an override falls back to. Fields with
their own verb (`testing`, `base_branches`, `display_name`, `setup_commands`,
`plan_slider_defaults`) have an entry naming that verb instead of a flag. The
unit test `every_wire_field_has_a_table_entry` reads the wire structs'
JSON schema and fails for a field without an entry, an entry that is no
field, a choice list that differs from its enum, or an `Option` with no clear
word: a field added later needs exactly one entry.

- `sambl plan settings --run R [flags] [--json]` (`run-set-settings`, every
  other value kept), `sambl settings [flags] [testing flags] [--json]`
  (`settings-set`) and `sambl workspace settings [--root <dir> | --workspace
  <id>] [flags] [--json]` (`workspace-set-disk-settings` with the other disk
  value kept, `workspace-set-claude-trust`). With no flags they only read the
  snapshot.
- The text output has one line per field, `key: value (source)`, with
  source `plan`, `workspace`, `global` (stored in that layer) or `default`;
  fields with their own verb print `key: see <verb>`. `sambl settings` adds
  the memory caps the daemon applies and the testing values.
- `--json`: plan and workspace print `{"run_id"|"workspace_id", "settings":
  <stored record>, "effective": {key: value}, "sources": {key: source}}`;
  `sambl settings` prints the settings record with `effective` and `sources`
  added. Keys are wire names, `notifications.briefs` for nested ones; an
  unset value with no default (`memory_limit_mb` on auto) is `null`.
- After a change the CLI reads the record back and fails with "the daemon
  did not store --<flag>; restart it to update it" when an older daemon
  dropped a field.

## Addendum (2026-12-13): worker handovers

- `StageAttempt.handover` (omitted when none): a short note a worker leaves
  for the next steps (files that matter and why, decisions made, traps
  found, what the next step should check first). It is separate from the
  summary, which stays the report to the orchestrator and the user; there
  is no fallback to the summary. Worker-reported: shown as "verify before
  relying on it" and never treated as fact.
- `worker-done {..., handover?}`: trimmed, at most 1500 characters
  (`MAX_HANDOVER_CHARS`); a longer one is refused with its length and the
  limit, never cut, so the worker shortens it. It is journaled as
  `attempt-handover-set {attempt_id, handover?, by}` in the same batch as
  the attempt's finish (and kept in the pending-done record, so a restart
  that settles a merged done keeps it), and the orchestrator's
  `worker_done` message adds it after the summary under "Handover for the
  next steps (worker-reported; verify before relying on it):". A reused
  worker's next-stage prompt carries the handover instead of the first
  1200 characters of the summary. Old journals have no handover: every
  field defaults.
- A cloud session leaves it as `Sambl-Handover: <text>` trailers on its
  `done` status commit (repeated lines are joined); it is stored as soon
  as the commit is read. It cannot be sent back to shorten, so one over
  the limit is cut and marked "[cut by Sambl at the handover limit]".
- `plan-set-handover {run_id, stage_id, handover, by?}` replaces the
  handover of the stage's latest finished attempt (`""` clears; same
  limit; refused when the stage has no finished attempt and when `by` is a
  worker's agent) and journals `attempt-handover-set` only when the text
  changed. Briefs built after the change carry the new text.
- CLI: `sambl worker done ... [--handover <text> | --handover-file
  <path>]` (UTF-8, a BOM is dropped); `sambl plan handover --run R --stage
  S [--set <text> | --file <path> | --clear] [--json]`, which without a
  flag only prints it (`--json`: `{run_id, stage_id, title, attempt_id,
  handover}`). `sambl plan status` shows each stage's handover (its latest
  finished attempt's) as one line cut at 120 characters, in full with
  `--stage`; `--json` adds `handover` and `handover_attempt` per stage.
- The worker brief's finishing line (local and cloud) asks for the
  handover in one short sentence; the orchestrator context says handovers
  exist and can be trimmed with `plan handover`.
