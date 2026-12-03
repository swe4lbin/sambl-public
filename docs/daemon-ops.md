# Daemon operations

How to tell how `sambld` is running and why it stopped. CLI surface:
`docs/adr/002-cli-contract.md` ("the background daemon and its log").

## Starting it

Every documented way starts `sambld supervise` (see "Restarts after a
crash"), never a bare `sambld serve-http`, so a crash or a hang is always
restarted and logged:

| How | What it runs |
|---|---|
| `sambl daemon start`, `sambl up` | `sambld supervise --project <p> --port <n>` in the background, then waits until it answers |
| the desktop window (`sambl-shell`) | the same for `--project . --port 4499`, unless `GET /health` says sambld already serves the port |
| `scripts/restart-sambl.cmd` | rebuilds the UI and the release binaries, stops the window and daemon, `sambl daemon start`, opens the window |
| `sambl daemon restart --yes` | that script, also from inside a Sambl pane (see "Restarting from a pane") |
| at sign-in, after `sambl daemon autostart on` | `sambl daemon start` (see "Start at sign-in") |

`sambld serve-http` by hand is for tests and debugging only: nothing
restarts it and its log is its own stderr. On 2026-09-30 the PC
hard-rebooted and the daemon came back as exactly that (a debug build, from
a desktop script), with no supervisor and no log file.

The window takes the port's answer to `GET /health` (`{"service":"sambld",
"pid":…}`), not just an open TCP port, as the daemon: another program on
`127.0.0.1:4499` gets an error dialog instead of a daemon that cannot bind.
A sambld from before `/health` (it answers 404) counts as the daemon too.
The UI's `?daemon=` override takes `http://127.0.0.1:<port>` and
`http://localhost:<port>` only, the hosts the window's CSP `connect-src`
allows (sambld never listens on `[::1]` or TLS), so a crafted link cannot
send the window's keystrokes and token elsewhere. See "Security model" for
what the HTTP API requires.

## Security model

The daemon's HTTP API (`127.0.0.1:<port>`, `packages/daemon/src/http.rs`)
can spawn agents, type into their panes, run Git and stop the daemon, so
every request must prove it comes from Sambl itself.

**What it is guarded by.**

| Layer | Stops |
|---|---|
| Loopback bind (`127.0.0.1` only) | other machines |
| `Host` must name loopback | DNS rebinding (a web page reaching the port under its own hostname) |
| `Origin` must be the app itself | other web pages, including loopback ones: the `ng serve` / vite dev servers workers run, whose dependency code runs in your browser |
| Per-install API token | any other local program, including sandboxed agents or containers that can reach `localhost`, and browser pages that pass the `Origin` check without being Sambl |

Allowed origins: the Tauri window (`tauri://localhost`,
`http://tauri.localhost`, `https://tauri.localhost`) and the UI dev server
(`http://localhost:5199`, `http://127.0.0.1:5199`, the shell's `devUrl`),
plus any in `SAMBL_ALLOWED_ORIGINS` (comma-separated, exact; e2e checks
serve the UI on ports of their own). CORS headers echo only an allowed
origin, never `*`. Requests without `Origin` (the CLI, scripts) pass this
check but still need the token. `POST /shutdown` is refused to every
browser.

**The token.** 32 random bytes from the OS generator, hex, in
`<data dir>\daemon-token` (`%APPDATA%\sambl\daemon-token`;
`$SAMBL_DATA_DIR` moves it with the data dir), one per install: every
daemon and project using that data dir shares it. It is created with a
protected DACL granting only the current user (mode 0600 elsewhere), by
whichever of the daemon, the desktop window or `sambl daemon ui-url` needs
it first; the daemon creates it before it binds its port, so anything that
can connect can also find it. Delete the file and restart the daemon (and
the window) to rotate it. Never paste it into knowledge, notes or issues.

Every route but `GET /health` (liveness and the version handshake, which
reveal only the pid and versions), `GET /brief-frame` (the static page the
desktop app frames an html brief in: no data, no effect, and asking it for
the token would hand the token to the agent-written html it runs) and CORS
preflights wants it, as
`Authorization: Bearer <token>` or, for browsers, a `token=` query
parameter (`EventSource` cannot send headers, and a header would need a
preflight that daemons from before the token refuse). A missing or wrong
token is a 401 saying where clients find it. In-process test daemons
(`http::serve_on` with `Daemon::in_memory()`) have no token unless the test
sets one (`Daemon::set_api_token`).

**How each client gets it.**

| Client | Source |
|---|---|
| `sambl` CLI | `$SAMBL_DAEMON_TOKEN`, else `<data dir>\daemon-token` |
| panes (workers, orchestrators, sessions) and everything they run | `SAMBL_DAEMON_TOKEN` in their environment, set by the daemon that started them, so a worker's `sambl worker done` works |
| desktop window | the shell reads (or creates) the file and sets `window.__SAMBL_DAEMON_TOKEN__` before the page's scripts run |
| browser tab on the dev server | a `?token=` link, kept for the tab's session: `sambl daemon ui-url` prints `http://localhost:5199/?token=...` |
| test children (`sambl_test_fakes::isolate`) | `SAMBL_DAEMON_TOKEN` removed, so they read the token of their own `SAMBL_DATA_DIR` |

**What it does not protect against.** Agents get the token on purpose:
they drive the daemon through the CLI. A program running as you can read
the file, or a pane's environment, so the token keeps out other users,
sandboxes without access to your profile, and browser pages, not malware
running as you. The named-pipe transport (`sambld serve-pipe`) has no
token; the daemon `sambl daemon start` and the window run serve HTTP only.

**The remote listener (opt-in).** Remote access (`docs/remote-access.md`)
is off by default; with it off the daemon listens on loopback only. Turned
on (Settings, or `sambl remote enable`; stored in the journal as
`RemoteSettings`), the daemon binds a second listener, by default
`127.0.0.1:4500`, for `tailscale serve` to put HTTPS in front of, so a
paired phone can reach it over a private network. It has its own rules, and
neither listener's credentials open the other:

| On the remote listener | |
|---|---|
| `Host` / `Origin` | must name the configured public host, the listen IP, or loopback (a local proxy); anything else is a 403. The page it serves has the listener itself as its origin, so `SAMBL_ALLOWED_ORIGINS` does not apply there |
| Auth | a paired device's token (`Authorization: Bearer`, or the `HttpOnly; SameSite=Strict` cookie `POST /pair` sets, `Secure` behind HTTPS), never the loopback API token; a missing, unknown or revoked one is a 401 |
| Open without a token | `POST /pair`, `/brief-frame` and the static UI bundle (`GET` of anything but `/snapshot`, `/stream`, `/remote/whoami`), all without data |
| Refused always | `POST /shutdown`, agents' own callbacks (worker reports, leases, knowledge proposals, `brief-wait`), global settings and remote access itself |
| Scope | the phone role reads, answers briefs, accepts proposed stages, sends plain-text lines to a live orchestrator and lands with a preview's SHAs; raw input, agents, sessions, worktrees and plans need the device's **Allow terminal input** (`remote::access`, exhaustive over commands) |
| Audit | every remote write, refused ones too, is journaled as `remote-write` with the device id |

Pairing: Settings' **Pair a phone** (or `sambl remote pair`, from the
desktop or CLI with the loopback token) starts a one-time code, valid 5
minutes; the phone's `POST /pair {code, name}` exchanges it for a device
token, of which the journal keeps only the SHA-256. `sambl remote revoke
--device <id>` (or Revoke in Settings) stops a token at once. Text a device
sends into a pane goes through the same path as local text: a non-raw line
is typed only into an idle, empty input box (`Daemon::submit`), and raw
input needs Allow terminal input.

## Version skew

A CLI, window and daemon from different builds can meet: the daemon keeps
running across rebuilds until it is restarted. `sambl_wire::PROTOCOL_VERSION`
(2 since the token) names the HTTP contract:

- `GET /health` answers `{"service":"sambld","pid":…,"version":…,
  "protocol_version":2,"features":["bearer-token","briefs","remote-access"],…}`,
  and every response
  carries `X-Sambl-Protocol: 2`.
- The CLI sends `X-Sambl-Protocol` on every request; the daemon refuses
  another version with a 409 that says which side is too old ("the daemon
  is too old ... restart the daemon so it runs the current build"). The
  window checks the header of every response and shows "⚠ version
  mismatch" with the same message.
- A command the daemon does not know (a newer client) is a 400 whose JSON
  body says the client is newer than the daemon and to restart it.
- A daemon from before the handshake (no header) is served as before: it
  ignores the token, so a new CLI or window keeps working against the
  running daemon until it is restarted. A command it rejects gets a hint
  that it predates the handshake and should be restarted.
- An old CLI or window against a new daemon sends no token and gets a 401
  saying a client from before the token sends none.
- `sambl daemon status` prints the running daemon's protocol next to the
  CLI's.

## Release build

Run the real daemon from a release build. A debug `sambld` is 10-30x
slower at JSON and terminal rendering, and every snapshot, stream and
`/cmd` pays for it.

```
cargo build --release -p sambl-daemon -p sambl-cli -p sambl-shell
target\release\sambl.exe daemon start
target\release\sambl-shell.exe
```

`scripts/restart-sambl.cmd` does this (plus `pnpm build` of the UI, which
the window embeds at compile time) and is what a desktop shortcut should
run. The daemon puts its own folder's `sambl` first on its panes' PATH, so
workers get the release CLI too. The start line in the log says which build
runs (`build=release` or `build=debug`), and `sambl daemon status` shows it.
Tests and worker checks keep using debug builds in their own target dirs.

### Restarting from a pane

The script refuses to run inside a Sambl pane (`$SAMBL_AGENT_ID` is set):
it stops the daemon the pane runs on, and a pane's job (which allows no
breakaway) and process tree die with it, the script included.
`sambl daemon restart --yes` runs the same script from outside them:

- an elevated caller (a pane of an elevated daemon) starts it through
  ShellExecute's `runas` (no prompt when already elevated), like the
  daemon was started; any other caller through WMI's
  `Win32_Process.Create`, which starts it with the user's own
  environment;
- no `SAMBL_*` variable reaches the script, nor the daemon it starts;
- its output goes to a new
  `%APPDATA%\sambl\logs\restart-sambl-run-<unix seconds>-<pid>.log` each
  run, printed by the command. Never reuse one name: the daemon and window
  a run starts inherit that log as their output and keep it open, so the
  next run cannot open it and ends at once (exit 1, nothing written).

The script is the one next to the `sambl.exe` that runs
(`<repo>\target\release`), else the first `scripts\restart-sambl.cmd` at
or above the current folder; `--script <path>` names another. `--dry-run`
prints the script, the log and the launcher without running them. Without
`--yes` it refuses: it restarts every pane (they resume), so an agent asks
the user first (`sambl brief ask --kind approval`) and passes `--yes` only
after they approved.

## Where the log is

A daemon that `sambl` starts in the background (`sambl up`,
`sambl daemon start`, the desktop window) appends its stdout and stderr to
`<data dir>/logs/sambld-<project key>.log`. The data dir is `%APPDATA%\sambl`
on Windows (`$SAMBL_DATA_DIR` overrides it), never the project tree,
a cloud-synced folder or `%TEMP%`. `sambl daemon status` prints the path;
`sambl daemon log [--lines N]` prints the tail.

The supervisor (`sambld supervise`, see "Restarts after a crash") and its
`serve-http` child share that log; only the supervisor rotates it.

A daemon started any other way (`sambld serve-http` in a terminal, a test
harness) logs to its own stderr as before.

## Size

The log is capped at about 10 MB, plus one previous file (`.log.1`), so at
most about 20 MB per project. `sambl` checks the size before it starts the
daemon, and the running daemon checks every 30 s (it learns the path from
`SAMBL_DAEMON_LOG`, which it removes from its environment so agents don't
inherit it). Rotation copies the log to `.log.1` and truncates it in place,
because the daemon holds the file as its stderr and cannot reopen it. Lines
written between the copy and the truncate are lost.

## What the log shows

Tracing output (`RUST_LOG`, default `sambld=info,sambl_daemon=info`), plus
three lifecycle lines, each prefixed with a UTC timestamp:

```
2026-09-28T15:40:02.114Z sambld: start pid=9120 version=0.1.0 commit=6178cf0982d6 mode=serve-http port=4499
2026-09-28T17:02:45.870Z sambld: shutdown pid=9120 reason=requested over http
2026-09-28T17:05:11.301Z sambld: panic pid=9544 thread 'sambl-worker' at packages\daemon\src\lib.rs:1234:9: <message>
backtrace:
   0: ...
```

- `start`: every `serve`, `serve-pipe` and `serve-http` start. `commit` is
  the short Git commit the binary was built from (`unknown` outside Git).
- `shutdown`: `sambl daemon stop` (`POST /shutdown`), or stdin closing for
  `sambld serve`.
- `panic`: written by a panic hook before Rust's default hook runs, with
  the thread name and a backtrace captured whether or not `RUST_BACKTRACE`
  is set. A panic on the main thread ends the daemon; a panic on another
  thread (one HTTP connection, a background poll) is logged and the daemon
  serves on.

`sambl daemon status` reads the last start line and what follows it:

| Log after the last start | Daemon | Meaning |
|---|---|---|
| shutdown line | down | stopped cleanly |
| panic line | down | crashed on a panic; the backtrace is below the line |
| nothing | up | running |
| nothing | down | ended abruptly: killed (Task Manager, `taskkill /F`, logoff) or aborted |

## Aborts: out of memory

Allocation failure does not panic. Rust aborts the process straight away,
so nothing reaches the log after the start line (at most Rust's own
`memory allocation of N bytes failed` line). `std::alloc::set_alloc_error_hook`
could log it, but it is still unstable, so `sambld` doesn't use it. On
Windows an abort is exit code `0xc0000409` (`STATUS_STACK_BUFFER_OVERRUN`,
fast-fail) with subcode 7 (`FAST_FAIL_FATAL_APP_EXIT`). To find one:

- Event Viewer, Windows Logs > Application, event ID 1000 (Application
  Error) for `sambld.exe`, exception code `0xc0000409`, at the time of the
  crash. System log event 2004 ("low virtual memory") shortly before it
  points to memory starvation, usually from a worker's test or build run.
- A crash dump at `%LOCALAPPDATA%\CrashDumps\sambld.exe.<pid>.dmp`, when
  Windows Error Reporting is set to keep dumps.

The `pid` in the start line matches the event and the dump.

## Pane memory limit

On 2026-09-28 a worker's `npx ng test` (Karma + webpack) grew one
`node.exe` to 16-29 GB of commit on a 13.9 GB machine (commit limit
~40.7 GB). Windows logged event 2004 and `sambld` aborted 14 s later.
`NODE_OPTIONS=--max-old-space-size` did not stop it. So on Windows each
pane's process tree gets a commit cap:

- **What is capped**: every process the daemon starts for a worker, an
  orchestrator or a session pane, and everything it starts (shells, npm,
  node, chrome), together. Each pane launch gets its own Job Object with
  `JOB_OBJECT_LIMIT_JOB_MEMORY`. The child is created suspended, joins the
  job, and only then runs (`sambl_natives::conpty`), so nothing escapes.
  Nested jobs (a daemon started from a terminal that uses jobs, or test
  daemons' kill-on-close job) work on Windows 8 and later.
- **The default**: half the machine's commit limit, and no more than its
  RAM (on the machine above: 13.9 GiB), for orchestrators, sessions and
  terminals. Workers run the builds and tests, so their default is lower:
  a quarter of the commit limit, at most the RAM, and never more than a
  pane cap set in Settings (on the machine above: 10.2 GiB). The checks
  Sambl runs (`sambl check run`, final verification) and worktree setup
  commands get a worker's cap too; before 2026-10-01 setup commands ran
  uncapped. A setup command that fails after reaching its cap says so.
- **The budget**: per-pane caps alone did not stop three runaway `ng test`
  runs at 13.9 GiB each from exhausting the 40.7 GiB commit limit. Every
  pane, check and setup command therefore first joins one daemon-wide
  budget job (`JOB_OBJECT_LIMIT_JOB_MEMORY` over all of them), and its own
  job nests inside it. The default budget is three quarters of the commit
  limit (30.5 GiB above). The allocation that would cross it is refused in
  whichever tree made it; the daemon finds the pane or check whose job holds
  that process (`IsProcessInJob`) and reports it like a cap hit, saying it
  was the shared budget. A setup command's budget hit is only logged (its
  failure says enough).
- **The settings**: Settings > "Memory limit per pane" (`memory_limit_mb` in
  `GlobalSettings`, in MiB; unset = the default above, 0 = no limit),
  "Memory limit per worker" (`worker_memory_limit_mb`) and "Memory budget
  for all panes" (`memory_budget_mb`), each showing what Automatic is on
  this machine and what is in effect (the snapshot's `memory`:
  `MemoryLimits`). Plan settings > "Memory limit per pane"
  (`PlanSettings.memory_limit_mb`; unset = follow Settings) applies to all
  of that plan's panes, workers included. From a shell: `sambl settings
  [--memory-limit-mb <n|auto>] [--worker-memory-limit-mb <n|auto>]
  [--memory-budget-mb <n|auto>]` sets them and prints the caps in effect.
  A change also applies to panes that are already running, and to the
  budget. Processes keep what they already committed.
- **When a tree hits it**: Windows refuses the allocation in the process
  that made it, which then usually fails with an out-of-memory error. The
  daemon reads `JOB_OBJECT_MSG_JOB_MEMORY_LIMIT` from the job's completion
  port and then:
  - adds a `memory-limit` attention item on the attempt (or on the pane's
    agent, outside a plan), for example "`node.exe` (pid 1234) hit the
    13.9 GiB memory limit of attempt attempt-7 (peak commit 13.9 GiB)". The
    peak includes the refused request. The user dismisses it.
  - sends the agent a `memory_limit` message from `daemon`, telling it the
    command exceeded the memory limit and to run a narrower one (one test
    file or project, no watch mode or coverage, fewer workers). The message
    is typed into agent CLI panes only: a plain terminal would run it as a
    command.
  - fails and kills nothing. The attempt goes on and the agent decides what
    to do next. Each process is reported once.
- **No kill-on-close**: closing the job handle, or the daemon dying, leaves
  the tree running, so panes behave across a restart as described under
  "Restarts after a crash". The one exception is the launch itself: the
  child is created suspended, joins its jobs, and runs only once resumed.
  Until then it also sits in a launch-guard job with kill-on-close, which is
  cleared right after the resume. A daemon that dies mid-launch therefore
  takes the suspended child with it instead of leaving it suspended for
  good, holding its folder (seen in the final verification of run-29635).
- **The budget outlives a crash**: the budget job nests in a job named
  after the journal instance, `Local\sambl-budget-<journal id>`
  (`Local\sambl-test-budget-<id>` for test daemons, so they never open the
  live one). Trees a crashed daemon left running stay in that job. Windows
  drops a job's name with its last handle even while its processes run, so
  the daemon gives each process that joins the budget a query-only,
  non-inheritable handle to the named job, which closes when that process
  exits. The next daemon opens the job again at start instead of making a
  new one. Their commit counts in `budget_used`
  and comes off the cap of the new daemon's own trees. The new daemon's
  watched budget job nests inside the reopened one, because Windows ties a
  job to one completion port for good, and the old port died with the old
  daemon. Before this (up to 2026-11-30) the budget job had no name, so a
  restarted daemon could not see what the old one left running (crash
  pairs 7-20 minutes apart on 2026-11-24, 25 and 29). Resumed panes start
  new trees, which join the reopened job like any other.
- **The start log** shows the free commit, the caps, and what the budget
  job held when it was opened:
  `sambld: memory ram=13.9 GiB commit_limit=40.7 GiB commit_free=22.3 GiB pane_limit=13.9 GiB worker_limit=10.2 GiB budget=30.5 GiB budget_job=reopened (3 processes, 2.1 GiB committed)`
  (`budget_job=new` when nothing was left behind). The daemon reserves
  nothing for itself.
- **macOS and Linux**: not capped. A per-pane cgroup needs systemd
  delegation, which a user daemon cannot count on, so the setting is
  Windows-only. `pane_limit` in the start log is then just the computed
  value.

## Heavy jobs and memory-aware dispatch

Caps and the budget refuse an allocation once memory is short; they do not
stop Sambl from starting more work than fits. Two rules keep it from doing
so (`memory.rs`, `checks.rs`):

- **Memory-aware dispatch**: before a queued stage's worker is started (its
  checkout prepared, its setup commands run), dispatch reads the free memory:
  the free commit (`GlobalMemoryStatusEx`; `/proc` figures elsewhere), and no
  more than the room left in the budget (the budget job's current commit).
  Below the reserve plus what a worker needs, the stage stays queued behind
  its attempt with "Waiting for memory, 3.1 GiB free, 12.0 GiB needed (2.0
  GiB reserve + 10.0 GiB for a worker)"; `sambl plan status` shows
  "waiting: memory, ..." and the plan's pipeline shows it. The maintenance
  thread dispatches it again once a worker fits (the reason keeps the
  figures of the first look). With no worker or check of Sambl running it
  starts anyway (logged): nothing Sambl does would free memory. Settings:
  "Memory kept free when starting a worker" (`dispatch_memory_reserve_mb`,
  default 2048 MiB, 0 = off; Plan settings override it per plan, `sambl plan
  settings --dispatch-memory-reserve-mb`) and "Memory a starting worker
  needs" (`worker_memory_estimate_mb`; unset = 4 GiB, at most a worker's
  memory cap: heavy commands run one at a time as checks, so a worker
  rarely uses its cap). Available RAM only has to stay above half the
  reserve (1 GiB by default): Windows pages, commit is the real limit.
- **One heavy job at a time**: every check (`sambl check run`, its
  `--final` and `--commands` forms, Verify plan, after landing) takes a
  heavy-job slot before its commands run; Settings > "Heavy jobs at once"
  (`max_heavy_jobs`, default 1, 0 = no limit; `sambl settings
  --max-heavy-jobs`). A check started while every slot is taken is journaled
  as running with `waiting_for` ("the heavy-job slot held by check-12 (stage
  'Build' (stage-3) of plan "Shop" (run-7))") and queued, first come first
  served. `sambl check run` prints `[check-13] queued: waiting for ...` and
  blocks on; `sambl plan status` shows the stage "check check-13 waits for
  the heavy-job slot held by ..."; the plan's Checks list shows it as
  Queued. Its time limit starts when it runs. A running check gives its
  slot up between two commands while another check waits, and queues again
  at the back (its log says `N/M commands done; ... gives its slot up`), so
  a short check never waits out a whole suite; while it waits it shows
  `waiting_for` again and its time limit stands still. The slot is freed
  when the check exits, when its attempt ends (the running command is stopped; a
  waiting check ends as cancelled without running) and on a daemon restart
  (slots live in memory only; running and waiting checks end as
  interrupted). Workers are told to run heavy commands (ng test, full
  builds, a full cargo test, e2e scripts) through `sambl check run`, not in
  their own shell. `packages/ui/scripts/verify-heavy-jobs-e2e.mjs` checks
  three fake workers' heavy commands never overlap.

## Stalled workers

A worker's process being alive says nothing about whether it works: an
agent can sit at a question, a permission or trust prompt, or behind a
hung command for hours. The daemon therefore tracks what each running
attempt's worker actually does (`packages/daemon/src/stall.rs`, in memory,
checked every 15 s from the poll):

- **Output**: new words on its pane (runs of letters; escape sequences and
  digits don't count). A spinner, a timer, a redraw of what is already on
  screen, or a word cut by a line wrap brings no new words, so it is not
  progress. A build or test run that keeps printing new lines is.
- **Typed input** into its pane (from the UI or `sambl session send`).
- **A commit or branch switch** in its checkout(s): each repo checkout's
  `HEAD` commit, read from Git's files (`worktrees::head_tip_from_files`,
  the reader behind `run-branch-tips`), never by running git under the
  daemon lock.
- **Worker commands**: `sambl worker heartbeat`, `progress` and `repo add`,
  and any message the worker sends.
- **CPU use** of its whole process tree, from the pane's job (see "Pane
  memory limit"): at least a quarter of a core between two checks, so a
  build or test run that prints nothing is still working. Windows only.

A worker with an open question (`sambl worker ask`, a `question` item) is
waiting on someone else and is never stalled.

When none of these moved for the plan's **stall minutes** (Settings >
"Stalled worker after", `GlobalSettings.worker_stall_minutes`, default 10;
Plan settings override it with `PlanSettings.worker_stall_minutes`; 0 = off):

1. The worker is **nudged once**. A `stall_nudge` message from `daemon` goes
   through the normal message path (typed and submitted the way its CLI
   needs, or queued while it can't take one): "You have made no visible
   progress for N minutes. If you are blocked, say what you need with sambl
   message send --to orchestrator. If you are done, report with sambl worker
   done. Otherwise continue." Its echo on the pane is not progress. The
   attempt gets `stalled_since` (when its progress last moved, epoch ms),
   which the UI shows as a **Stalled** badge on the Home agents list, the
   All agents cards, the plan's step and the worker attempts list.
2. **Still stalled N minutes after the nudge**, it gets a `worker-stalled`
   attention item (`worker-stalled-<attempt>`) with the last lines of its
   screen (`screen_lines`), and the plan's orchestrator gets a
   `worker_stalled` message with the same lines. The item offers **Last
   screen**, **Open pane**, **Nudge again** (`attempt-nudge`: the nudge
   once more; the item stays) and **Restart attempt** (`attempt-restart`,
   after a confirming second click). There is no second automatic nudge.
3. **Nothing is killed or failed automatically.** Restart attempt is the
   user's call: it stops the worker's process tree, cancels the attempt
   ("restarted on request"; a cancelled attempt uses up no retry), keeps its
   checkout, and dispatches the step again at once, even under manual start
   (a paused plan leaves it queued). The new worker's brief tells it to
   continue from the kept work.
4. **As soon as any signal moves**, `stalled_since` is cleared and the item
   goes: at once for input and worker commands, at the next check (15 s) for
   output, commits and CPU. The next stall starts over with a nudge. An
   attempt that ends, a worker that is not live (asleep, relaunching) and a
   daemon restart clear it too.

Workers of a paused plan that keep running are checked like any other:
nothing expires, so a pause needs no exception.

**`deadline_at` is gone.** Attempts used to get `deadline_at` = creation +
5 minutes, which nothing enforced (found by the pause verification,
follow-up 1). This mechanism replaces it: `StageAttempt.deadline_at` was
removed from the wire and the journal, older records that still carry it
decode without it, and the attempts list shows the Stalled badge instead.

Limits: the words heuristic can be fooled both ways. A TUI that cycles
through status texts with new words (some agents rotate tips) looks
busy, and a message typed into the worker (from the orchestrator, say)
counts, because the agent echoes and usually answers it. A quiet command
that uses little CPU (waiting on the network) is stalled after N minutes,
which is the point. Off Windows there is no CPU signal.

## Agents waiting for a reply

An agent that finished its turn and is back at its prompt waits on the
user, and agents often ask in plain chat (orchestrators especially). The
daemon raises one `waiting` attention item per agent for that
(`packages/daemon/src/waiting.rs`), seen as a "Waiting for your reply" brief
(the agent's summary, a text reply typed into the session, urgency `soon`
for a question and `fyi` for a plain reply):

- **Claude Code** panes Sambl launched get two hooks through
  `--settings <json>` on every launch and resume
  (`sambl_harness_claude::session_hooks_settings`; only when `sambl` is on
  the pane's PATH): `Stop` and `Notification` with the `idle_prompt`
  matcher, both running `sambl agent waiting --event stop|idle`. The
  settings are that session's own: nothing is written to the user's
  `~/.claude/settings.json`, and the user's own hooks still run. The command
  reads the hook JSON from stdin, takes `last_assistant_message` (Stop) or
  the newest assistant text of the transcript, and sends `agent-waiting` to
  `$SAMBL_DAEMON_URL`. It never retries, never starts a daemon and always
  exits 0. The hook contract checked against Claude Code 2.1.283 is in the
  harness's doc comment.
- **Other agent CLIs** (omp, custom ad-hoc agents; never a terminal pane's
  shell): the pane printed new words (as for stalls: spinners and redraws
  don't count, nor the echo of what is typed) and then printed nothing for
  20 s. The message is the `TL;DR:` line printed last on screen with the
  lines it wraps onto (up to a blank line, a rule or box edge, or a
  prompt), when at most 3 lines of other text (a status bar) follow it;
  else the screen's last lines.

Every agent prompt (orchestrator, plan and plan-less sessions, workers)
asks the agent to end a turn-ending reply with one line `TL;DR: <one or two
plain sentences>` (`TURN_SUMMARY` in `packages/daemon/src/lib.rs`).

The item (`waiting-<agent>`) has as its label that summary: the last
`TL;DR:` line outside code blocks (any case, `TLDR`, `-` or a dash for the
colon, markdown emphasis, a bullet or a quote around it) with the lines it
wraps onto up to a blank line, joined, without emphasis, at most 600
characters. Without one, the label is an excerpt of the last message: whole
when it fits in about 300 characters, else its last paragraphs that fit
(kept apart by a blank line), else the end of its last paragraph, starting
at a sentence when one ends in the first half of that end; a code block the
cut opened is opened again. It has `pane_id`, and `waiting`: `question` when
the end of the message or the summary asks something (ends with "?",
"Should I", "Do you want", "Would you like", "which ... ?", two or more
numbered questions), else `replied`. The UI counts Question toward "needs
you"; Replied shows but does not count. Reply opens that agent's own
terminal.

Scope: orchestrators and session or ad-hoc agents always. Workers only with
a question and while their attempt is open; their other turn ends are left
to the stall detection. Nothing is raised while the pane shows a Claude Code
dialog or trust prompt, the worker has an open `question` item, or the
agent asked a brief (`sambl brief ask`) during the turn that just ended and
it is still open (that brief says it already). "During the turn" is after
the agent's previous turn end (or after the daemon started watching it); the
idle notice repeats a turn end and is not a new turn. A brief from an earlier
turn does not hold back a later turn's item.

It clears on typed input into the pane (terminal chatter such as focus
reports, arrow keys or Enter alone does not count), a message typed into the
pane, new words on the pane more than 3 s after the turn end (a new turn),
the attempt ending, the agent ending (its pane going to sleep, or exiting),
a dialog, question item or brief of the agent opening, and a daemon
restart.

### Agent replies as chat lines

Agents answer the user in their terminal, so the phone Chat stayed
one-sided. At a turn end the daemon also journals the agent's reply as a
message (`packages/daemon/src/agent_replies.rs`): `message_type`
`agent_reply` (`AGENT_REPLY_MESSAGE`), from the agent's ID to `user`, with
its run (and, for a worker, its stage and attempt), the subject its `TL;DR`
(else its first line, at most 80 characters) and the body the whole reply,
cut at 8000 characters with a "… (cut at 8000 characters; the whole reply
is in its terminal)" note. It is delivered when it is created
(`delivered_at`): never typed into a pane, never queued, never a question,
need-you or push of its own. The waiting item of the same turn end is
raised exactly as before.

- **Claude Code**: the Stop hook's `last_assistant_message`; the idle
  notice carries no reply and makes no line.
- **omp and other agent CLIs**: they have no hook text, so the line is the
  `TL;DR:` the waiting fallback reads off the screen; a turn end without one
  makes no line (the screen's last lines are mostly its prompt and status
  bar).
- **Scope**: orchestrators and session or ad-hoc agents always. A worker
  only while its attempt is open and after the user wrote it a message (to
  its agent ID, an earlier agent of its pane, or its stage), so workers'
  progress stays out of the chat. A turn started by the daemon's notice
  about open briefs (below) is the daemon's: no line. A reply to the
  restart notice is a line like any other.
- **Duplicates**: the Stop hook can fire again for the same turn, and a pane
  resumed after a restart has a new agent ID: a reply equal to the last
  `agent_reply` of any agent of the same pane within 10 minutes is not
  journaled again, unless a prompt was submitted in the pane since that
  reply (Claude Code's UserPromptSubmit hook, which runs `sambl agent
  digest`): then it answers a new turn and is a line of its own, so a
  repeated answer such as "Done." never leaves the user's line unanswered.
  An empty reply is none.
- **No reply footer for the user**: a typed message from another agent
  ends with how to answer it (`Reply: sambl message send ... --to
  "<sender>"`); a message from the user (phone Chat, desktop message box)
  and a daemon notice end without one. The agent answers the user in its
  turn, and that answer is the chat line; every agent prompt says so
  (`TURN_SUMMARY`).
- **Answered already**: an agent that wrote to the user itself during the
  turn (any message from an agent of its pane to
  `user` since the turn began: its first prompt, else the turn end before
  it) has answered in the chat; its reply makes no second line.

The phone Chat (`chatFeed`) shows them on the agent's side, without the
subject (the body ends with the same TL;DR). The desktop Messages tab of a
plan and a step's message history leave them out (`deskMessages`): the
agent's terminal shows the reply already, and one line per turn would
flood them. No new fields: older journals load unchanged. The recent
snapshot (`GET /snapshot`) keeps a plan's newest 100 agent replies apart
from its newest 100 other messages, so a chatty orchestrator does not push
the step history out of it.

### Briefs answered in chat

Users often answer a brief by writing to the agent in its terminal, which
leaves the brief open. Every agent prompt says: when the user writes to you
while you have open briefs, check them (`sambl brief list --mine`: the
briefs `$SAMBL_AGENT_ID` asked, or its pane asked before a relaunch) and
withdraw each one the message answered with `sambl brief withdraw <id>
--reason 'Answered in chat: <the answer>'`. As a reminder
(`packages/daemon/src/chat_answers.rs`): a real reply typed into the pane
(`session-send`, not terminal chatter) remembers the agent's open briefs
(never the daemon's own or permission briefs). At the agent's next turn end
the ones still open go to it in one `open-briefs` message naming each id
and title, with the withdraw command and "Leave it open if the message did
not answer it". It is typed like any message once the input box is idle,
never mid-turn, and names each brief once per reply. Briefs answered,
withdrawn or dismissed meanwhile are left out, and brief answers or notices
the daemon types in never count as the user typing. The turn the notice
starts ends as the turn before it did: the waiting item shows that turn's
summary, so the notice raises no item of its own.

### Briefs whose asker is gone

Archiving a plan or session (landing or discarding a session archives it)
expires its open briefs, the daemon's own included (land, proposed stages,
done reports), with the reason "the plan was archived", "the session was
landed", "the session was discarded" or "the session was archived". Its
base-branch, waiting, landing-conflict, low-disk, no-repos,
discovery-cut-short, worker-stalled and over-budget items clear; messages
waiting for its sleeping panes and a failed check after landing stay. The
workspace knowledge brief belongs to the workspace and stays. Closing a pane
(`pane-close`) expires the briefs asked from it ("its pane was closed").
A crash or restart closes no pane: panes asleep after a restart keep their
briefs. Daemon start sweeps what an older daemon left (briefs of archived
plans, of closed panes). Restoring a plan reopens nothing.

### Brief images and local links

`sambl brief ask --attach shot.png` sends an image block with a `file://`
URI, usually into the agent's scratch folder, which Sambl removes when the
pane ends. So when a brief is created the daemon copies each image block
that names a local image file (`file://` URI or absolute path; `.png`,
`.jpg`, `.jpeg`, `.gif`, `.webp`, `.svg`; at most `attachment_max_mb`) to
`<data dir>\brief-files\<brief id>\<block index>.<ext>` and journals the
copy's URI instead. A missing, oversized or non-image file stays as it was
(over HTTP the copy runs outside the daemon lock). Nothing removes these
folders yet.

The UI (desktop and phone) loads such images from
`GET /briefs/<brief id>/images/<n>` (block `n`), with the same auth as
`/snapshot`: the token parameter on loopback, a paired device's token or
cookie on the remote listener. It serves only an image block whose `file://`
artifact names an existing image file, typed by extension, with
`X-Content-Type-Options: nosniff` (SVG also gets `Content-Security-Policy:
default-src 'none'; style-src 'unsafe-inline'`); anything else is 404. An
image that does not load shows its path with "image not found".

Paths in brief text, step specs and terminals are links on the desktop:
`file://` URIs, Windows paths and relative paths with a slash and an
extension (`docs/adr/001-rust-core.md`, `src/a.rs:120`). A click
sends `path-open` (relative paths against the brief's pane folder or plan
root, a step's plan root, a terminal's folder; a trailing `:line[:col]` is
dropped); in a terminal it takes Ctrl+click. The daemon opens folders in
Explorer and files with a safe extension (html, images, pdf, md, txt, json,
log, csv, diff, patch) with their default app; anything else (programs,
scripts, shortcuts, ...) and every Shift+click is only shown selected in its
folder. Explorer is started directly, never through a shell. `path-open` is
refused over the remote listener; the phone shows paths as plain text.

## Claude Code permission prompts

Claude Code panes Sambl launched (with `sambl` on PATH and without
skip-permissions) also get a `PermissionRequest` hook in the same
`--settings` JSON: `sambl brief permission --timeout <secs>`, Claude Code's
own hook timeout 60 s longer. Settings: `claude_permission_minutes`
(default 10, 0 = no hook; `sambl settings --claude-permission-minutes N`),
read at each launch and resume. A session with
`--dangerously-skip-permissions` gets no hook and no permission briefs.

A permission brief only appears when Claude Code itself would prompt: the
hook runs where its terminal dialog would. Commands Claude Code allows on its
own run without a brief, i.e. commands its allowlist covers (`Bash(sambl:*)`,
the pane's "Always allow" rules, the user's own `permissions.allow`) and,
in Claude Code's "auto" permission mode, every command its classifier
approves. Claude Code 2.1.283 can make "auto" the user's default without
anything in `~/.claude/settings.json` (on this machine `~/.claude.json` has
`hasResetAutoModeOptInForDefaultOffer`). Its footer then reads "⏵⏵ auto mode
on" instead of "⏸ manual mode on" (the default mode), and the transcript's
`permission-mode` entry says `auto`.

Plans pin the mode by their Autonomy slider (`claude_permission_mode`):
**Ask first** and **Ask on changes** launch the plan's Claude panes
(orchestrator and workers) with `--permission-mode default`, so Claude Code
asks, and its prompts become permission briefs, even where the user's own
default is auto. **Brief me** passes no flag: the pane starts in the user's
own default mode, which may be auto. **Full auto** passes
`--dangerously-skip-permissions`, which wins over any mode. Ad-hoc agents
and sessions follow their own profile, then the plan's value, then
`sambl settings --claude-permission-mode default|inherit` (default
inherit: no flag). Set a plan's value directly with `sambl plan settings
--run <id> --claude-permission-mode default|inherit`. The flag is passed again
on every resume, and a change applies to panes launched or resumed after it;
nothing is typed into running panes. Checked on 2.1.283 with a startup-only
probe on an isolated daemon: without the flag the footer read "⏵⏵ auto mode
on (shift+tab to cycle)", with `--permission-mode default` it read "⏸ manual
mode on · ? for shortcuts" (Claude Code's help lists `manual`, but it takes
`default`).

A project's `.claude/settings.json` with
`{"permissions":{"defaultMode":"default"}}` also overrides auto for sessions
in that checkout (checked on 2.1.283). The real-agent check `packages/ui/scripts/verify-permission-briefs-e2e.mjs`
commits one to its scratch repo and fails fast, naming the mode, when the
pane is still not in default mode.

The command reads the hook JSON (`tool_name`, `tool_input`,
`permission_suggestions`), raises a blocking `permission` brief (title
"Allow Bash: <command>?", the command or file path, a short diff for
Edit/MultiEdit/Write, choices Allow once / Always allow this rule / Deny,
and a note sent back with Deny), waits for it, and prints the decision
JSON. Only the user or a paired device answers it; the answer is never typed
into the session. "Always allow" returns Claude Code's own suggested rules
(else the exact command, or the tool name) as `updatedPermissions` with
destination `session`, and the daemon adds them to the pane's
`AgentProfile::allowed_tools` (`PaneToolsAllowed`), which every resume passes
after `Bash(sambl:*)` in `--allowedTools`. Nothing reaches the user's Claude
settings files; a fresh conversation starts with an empty list.

No answer within the timeout: the brief expires ("no answer in time: answer
in terminal") and the command prints nothing, which leaves the prompt to
Claude Code's terminal dialog. The dialog can be answered there meanwhile;
Claude Code then cancels the hook, and once no hook has polled the brief for
15 s it expires too. While the dialog is on screen the daemon's
`claude-dialog-<pane>` item shows it, and snapshots link the two briefs
(`Brief.linked`). `AskUserQuestion` prompts are left to the terminal. omp
has no permission hook (see the TODO in `packages/harness-omp`).

Desktop notifications for these items are the UI's
(`packages/ui/src/notify.ts`, Settings > Notifications, `sambl settings
--notify-questions on|off --notify-replies on|off`): only while the window
is unfocused or the agent's pane is not on screen, none for items cleared
within 3 s or while a claude-dialog item for the pane is open, bursts
coalesced into one. A click opens the agent's terminal (Windows toasts via
the shell's `notify_agent`).

Manual checks (deferred to the final verify stage of run-18001; isolated
daemon, never the live :4499 one, real Claude login; never press Enter or
"s" in Claude Code's /model picker):

1. Start an isolated daemon, create a plan and open its Claude Code
   orchestrator. Ask it something it answers with a question ("Ask me
   which of two names to use"). Within a second of its answer a Question
   item with the question as its label shows on Home, in the sidebar count
   and in the needs-you strip. Reply focuses the orchestrator terminal with
   the cursor in it; typing a letter clears the item.
2. Let it answer something plain: a Replied item shows and does not count.
3. Open /model in the pane (raw "/model", then "\r"): no waiting item while
   the picker is up; close it with Esc.
4. With the Sambl window unfocused, make the orchestrator finish a turn: a
   toast "Orchestrator of <plan> · Question" appears once; clicking it
   focuses Sambl and opens that terminal with the cursor in it.

## Restarts after a crash

Every way of starting the daemon (see "Starting it") starts `sambld
supervise --project <p> --port <n>`, which runs `sambld serve-http` as its
child, waits on it and probes it.

| Child exit | Supervisor |
|---|---|
| 0 (`sambl daemon stop`), Ctrl-C/Ctrl-Break (`0xC000013A`), SIGINT, SIGTERM | logs "stopped cleanly" and exits 0 |
| 2 (another daemon owns the journal) | logs it and exits 2 |
| anything else: an abort (`0xC0000409`), `taskkill /F` or Task Manager (1), a panic (101), another signal | logs the crash and starts it again |
| none: it runs but stopped answering (see "Health checks") | kills it, logs "hung", and starts it again like a crash |

Restarts wait 1 s, 2 s, 5 s, 10 s, 30 s, then 60 s each; a daemon that ran
for 10 minutes resets the delay to 1 s. The fifth crash or hang within 10
minutes ends the supervisor (exit 4) and leaves the daemon down, since
something is killing it faster than it helps to restart it. Before it exits
it writes a `daemon-restarted` attention item into the journal ("The daemon
supervisor gave up at … after 5 crashes in 10 minutes (last: …). The daemon
stayed down until it was started again. Log: …"), taking the journal lock
first so no daemon writes at the same time. Nobody serves the UI while the
daemon is down, so the item shows as soon as a daemon serves the journal
again. Its supervisor lines:

```
2026-09-28T21:36:00.896Z sambld: supervisor start pid=26224 port=4499 project=C:\repo
2026-09-28T21:36:00.904Z sambld: supervisor daemon pid=24824 started
2026-09-28T21:36:11.627Z sambld: supervisor daemon pid=24824 crashed (exit code 0xC0000409 (abort: stack buffer overrun or Rust abort, e.g. out of memory)) at 2026-09-28T21:36:11.627Z after 10s up; restarting in 1s (crash 1 of 5 within 10m)
2026-09-28T21:36:12.633Z sambld: supervisor daemon pid=35500 started
…
2026-09-28T21:37:02.101Z sambld: supervisor daemon pid=36112 crashed (exit code 1) at … after 3s up. Giving up: 5 crashes within 10m. The daemon stays down; read the lines above for the cause, then run `sambl daemon start`
2026-09-28T21:37:02.190Z sambld: supervisor left a daemon-restarted attention item in the journal; the UI shows it once a daemon serves it again
```

`sambl daemon status` shows the last of them (`supervisor  …`). After giving
up, find the cause (usually memory, see "Aborts: out of memory") and run
`sambl daemon start`.

After a restart:

- **The journal**: the restarted daemon opens it and recovers as after any
  restart (`recover_after_restart`). Nothing the old daemon committed is
  lost.
- **Panes**: agent and terminal processes are ConPTY children of the daemon.
  Their only job is the pane's memory-limit job, which has no kill-on-close
  (see "Pane memory limit"; only test daemons add a kill-on-close job), so
  the supervisor never kills them. They still end with the daemon, because
  their pseudoconsole closes when it dies (checked 2026-09-28: a `ping -t`
  pane ended with a `taskkill /F`ed daemon). The panes themselves survive:
  a running attempt keeps its attempt, pane and conversation, comes back
  asleep and is woken right away, relaunched with `--resume` into the same
  attempt. Other agent panes come back asleep; plain terminals start a fresh
  shell.
- **Workers**: `sambl worker heartbeat|progress|done|ask` inside a pane retry
  a refused connection for up to 90 s (`$SAMBL_DAEMON_RETRY_SECS`), which
  covers the longest backoff.
- **The UI** keeps retrying (every 0.5-8 s) and, if it was connected before,
  shows "↻ reconnecting" instead of "○ offline" until the daemon is back.
- **Attention**: each restart adds a `daemon-restarted` item ("The daemon
  crashed (exit code …) at … and was restarted", with `exit_code` and
  `log_path`), so repeated crashes stay visible. The supervisor hands the
  crash to the new daemon in `SAMBLD_RESTART_INFO` (removed before any agent
  starts). Dismiss in the UI (`attention-dismiss`) clears one.

A daemon without a supervisor (`sambld serve-http` by hand) is for tests and
debugging only.
Tests: `packages/daemon/tests/supervise.rs`; debug builds read
`SAMBLD_SUPERVISE_BACKOFF_MS` (comma-separated delays) so a test need not
wait out the real backoff. Live check: `packages/ui/scripts/verify-supervisor-e2e.mjs`.

### Health checks

A daemon can be alive and useless: a deadlock, or a thread that holds the
daemon lock and never lets go. Every request needs that lock, so the UI
and the workers' `sambl` calls just hang. The supervisor therefore asks the
daemon `GET /health` every 20 s, with a 10 s timeout. The daemon answers
`{"service":"sambld","pid":…,"version":…}` under its lock, so a stuck lock
means no answer. After 6 misses in a row (about three minutes without an
answer) it kills the daemon (`TerminateProcess`, SIGKILL) and restarts it
like a crash:

```
… sambld: supervisor daemon pid=4242 gave no answer to 6 health checks in a row (3m 2s without an answer); killing it
… sambld: supervisor daemon pid=4242 hung (no answer to health checks for 3m 2s; killed by the supervisor, exit code 1) at … after 2h 3m up; restarting in 1s (crash 1 of 5 within 10m)
```

The panes end with it and come back as after a crash (see "After a
restart"), and the new daemon's `daemon-restarted` item reads "The daemon
stopped answering (…)". The limit is generous on purpose: a slow answer
under heavy load must not cost every pane a restart.

The answer also lists the background threads (`threads`: the wake pump,
which delivers messages, wakes panes, answers trust prompts, holds text for
dialogs and idle-sleeps panes, and the maintenance thread, which polls
exits and sweeps worktrees) with their last heartbeat (`beat_at`,
`beat_ms_ago`) and how many of their rounds panicked. A panicking round is
logged ("background thread round panicked; it goes on") and the thread
goes on. A thread with no finished round for 2 minutes (pump) or 30
minutes (maintenance) is listed under `stalled`; the supervisor counts such
an answer as a miss, and the restart reads "background thread wake-pump
stopped for …".

Misses count only once the daemon answered, or 5 minutes after its start
(opening the journal and resuming panes comes first). An answer from
another pid (another program or daemon on the port) is a miss. Debug builds
read `SAMBLD_SUPERVISE_PROBE_MS=interval,timeout,failures,grace` (ms, except
failures) so tests need not wait, and `SAMBLD_DEBUG_HANG=<file>` makes a
daemon that finds the file delete it and hang
(`packages/daemon/tests/supervise.rs`).

### Lock files

- **One daemon per journal folder**: `<data dir>/journals/daemon.lock`.
  `serve-http` exits 2 when another daemon holds it.
- **One supervisor per project and port**:
  `<data dir>/journals/supervisor-<project key>-<port>.lock`. A second
  `sambld supervise` exits 3.
- **Held by the OS, not by a pid** (`sambl_natives::lock`, since
  2026-10-01): the owner keeps the file open with `LockFileEx` (`flock` off
  Windows), and the OS drops the lock when the owner ends, however it ends.
  Before, the pid written into the file was the lock: after the reboot of
  2026-09-30 the supervisor lock still named the dead supervisor (pid
  30124), and once a new process gets such a pid the lock looks live and
  nothing starts. Two starters could also both reclaim a stale file, and a
  dropped lock deleted the file even if someone else owned it by then.
- The file still holds the owner's pid (the Windows lock covers a byte far
  past it, so it stays readable) and is emptied, never deleted, when the
  owner lets go. Don't delete a lock file by hand while a daemon runs.
- A file written by an older build, which held no OS lock, still counts
  while its pid runs a process that already ran when the file was written;
  a pid reused by a process started later does not.

## Start at sign-in

Nothing starts the supervisor after a reboot unless you ask for it:

```
target\release\sambl.exe daemon autostart on      # add the entry
target\release\sambl.exe daemon autostart status  # show it
target\release\sambl.exe daemon autostart off     # remove it
```

`on` writes the value `Sambl daemon` under
`HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run`:
`"<this sambl.exe>" daemon start --project .` (another `--project` gets a
value of its own, `Sambl daemon <project key>`). At sign-in Windows runs it,
which starts the supervisor as `sambl daemon start` always does; a console
window shows for the few seconds that takes. Only this command writes or
removes the entry; nothing adds it silently. Run it from the release build:
the entry names the `sambl.exe` that wrote it, and that one starts the
`sambld` next to it (a debug build warns). The entry does not carry
`SAMBL_DAEMON_URL` or `SAMBL_DATA_DIR`, so it starts the default daemon
(`127.0.0.1:4499`, the default data dir); `on` warns when they are set.
Test children (`sambl_test_fakes::isolate`) get `SAMBL_AUTOSTART_KEY`, a
scratch key under `HKEY_CURRENT_USER\Software\SamblTest`, so a test never
touches the real list.

On Linux use a systemd user unit (`ExecStart=<path>/sambl daemon start`,
`Type=oneshot`, `RemainAfterExit=yes`, `WantedBy=default.target`); on macOS
a launchd agent with `RunAtLoad`. `sambl daemon autostart` says it is
Windows-only there.

## Checks

Long test runs are daemon jobs (`checks.rs`), not agents that sleep and
poll: the final verify worker of run-29635 was idle 22 of 24 hours. A check
runs a list of commands one after another in a checkout, through `cmd /D /S
/C` (`sh -c` elsewhere), on a thread outside the daemon lock. Each command's
tree runs in a memory job capped like a pane's (the plan's
`memory_limit_mb`, else the global one) and in a kill-on-close job, so a
timeout, a cancel or the daemon's exit kills it. A cap hit fails the command
and is recorded on the check (`memory_limit_hit`), with no pane attention
item.

- **Time limit**: the testing budget times the plan's over-budget multiple
  (a worker's check: its level's budget, default change-only 15 x 3 = 45
  minutes; Verify plan and after landing: the final verification budget,
  default 120 x 3 minutes). `--timeout` may lower it, never raise it.
- **Log**: `<data dir>/check-logs/<check id>.log` (the folder of the
  journal; `%TEMP%\sambl-check-logs\<journal id>` for in-memory daemons),
  deleted after 14 days. Each step starts with `$ <command>` and `# in
  <dir>` and ends with `# exited with code N (<duration>)`.
- **Output folder**: each command gets `VERIFY_OUT=<worktree
  base>\sambl-checks\<journal id>\<check id>-out\<command index>`, outside
  the checkout and removed when the check ends (or by the restart that
  interrupts it), so the e2e scripts in `packages/ui/scripts` leave their
  screenshots and results.json there instead of in `docs/verification`.
- **Plan base** (`check_base.rs`): each command also gets, per repo of the
  check, `SAMBL_BASE_<REPO>`: the merge-base of the checked commit and the
  plan's base branch for that repo (its plan branch's base, else the
  configured one). `<REPO>` is the repo's workspace-relative path in upper
  case with anything but letters and digits as `_` (`acme-booking` ->
  `SAMBL_BASE_ACME_BOOKING`, `acme-site` -> `SAMBL_BASE_ACME_SITE`).
  `SAMBL_BASE` holds the same commit when the check has a single repo, or
  for a command that runs in one repo (its test-commands entry names it,
  or its folder is inside it); a command at the root of a multi-repo
  checkout gets only the per-repo ones. So a change-only script can run
  `git diff $SAMBL_BASE_<REPO>..HEAD` with no branch to look for. A worker's
  check compares its HEAD; a Verify plan check its HEAD after the merge (the
  base tip, so only the plan's own changes); an after-landing check the
  landed tip with the base from before the landing. A base Sambl does not
  know (no plan branch and no configured base, or Git cannot answer) leaves
  its variable unset, never empty; the check log names each value or why it
  is unset (`# SAMBL_BASE_ACME_WEB=<sha> (merge-base of acme-web's HEAD and
  main)`). Variables of these names in the daemon's own environment never
  reach a check command.
- **Checkout guard** (`checkout_guard.rs`): before the first command the
  check records `git status` of the checkouts it runs in, with a
  fingerprint of each already-dirty file, and compares afterwards. A Verify
  plan check puts tracked files its commands changed back to HEAD (which
  holds its merge commit, never undone) and removes the untracked files they
  created, so Land does not refuse the plan checkout. A worker's check
  touches nothing: the worker's own edits may be there. Either way the check
  says what it found in `checkout_changes` ("restored 2 files the check
  commands changed: ..."; `Checkout:` in `sambl check status` and briefs).
  After-landing checks run in checkouts of their own and are not guarded.
- **Journal**: `check-started {check}` and `check-finished {check_id,
  status, finished_at, duration_ms, failing_command, last_lines, log_path,
  memory_limit_hit, checkout_changes, results}`; status is pass, fail,
  timeout, cancelled or interrupted. The snapshot carries `checks`; the recent `GET /snapshot`
  keeps the running ones and the newest 20 per live plan.
- **Restart**: a running check dies with the daemon (its kill-on-close job
  closes) and the next daemon ends it as `interrupted`, removes its
  after-landing checkouts and puts a Verify plan stage it was running back
  in the queue, so it runs again. `sambl check rerun` runs an interrupted
  Verify plan or after-landing check again; a worker runs `sambl check run`
  again.
- **Worker checks**: `sambl check run [--level l] [--final] [--commands c]`
  from a worker pane blocks, printing `[check-7 2/3] <command>` when a
  command starts and a `still running` line (plus a worker heartbeat) each
  minute. The level's commands come from the workspace's test-commands
  knowledge; commands with `{placeholders}` must be given filled in. The
  same commands again while it runs attach to it. A running check counts as
  progress for stall detection.
- **Verify plan stage**: added at the end of a plan with unfinished stages
  when its final verification runs before landing and the workspace has test
  commands for it (`Stage::auto_added`, kind verify). Stages added later go
  before it while it is queued; removed by the user, it is not added again.
  Its dispatch merges the base into the plan branch in the plan worktree
  (the merge is the check's first step), runs the setup commands and the
  final checks: pass = done with no agent; a conflict or a failure starts an
  agent whose brief carries the check, its log and the rules (bisect, fix
  small failures with a test, propose fix stages, `sambl workspace knowledge
  miss` for misses). Landing is refused while its checks run; the landing
  preview lists that as a plan-wide blocking reason.
- **Stale verification**: a check records the commit it ran on (`commit`;
  per repo in `repo_commits` for a multi-repo plan). The latest passing
  final verification is a pass of the Verify plan stage's own checks or of
  `sambl check run --final` by the agent it started. When the plan branch
  gets commits after it (a stage added or accepted later and merged, a
  retried stage, a `sambl plan resolve` stage, a hand commit), the
  verification is stale: at the next dispatch of the plan the daemon puts
  the Done Verify plan stage back in the queue, moves it last and tells the
  orchestrator (`verify_requeued`), so it runs again once the other stages
  are done. Stale means: the tip's tree differs from the verified commit's,
  and the tip has commits that neither the verified commit nor the base
  has (so an empty merge or a landing, which brings the base in, is not
  stale). It is decided from the plan tips, not from stage events. A
  removed Verify plan stage is never added back, a skipped one stays
  skipped, a plan whose final verification is none or after landing is
  left alone, and a tip where the stage's checks already failed and its
  agent finished the stage is not queued again until a new commit lands.
- **Landing a stale verification**: `RunLandPreview` carries
  `verification {check_id, verified_sha, commits_since}` per repo;
  `sambl plan preview` prints `warning: the final verification is stale:
  verified at <sha>, N commits since (<check id>)`, `sambl plan land`
  prints the same warning before it lands, and the Land dialog shows it as
  a warning. Land is not refused for it (the user decides); a landing past
  it sends the orchestrator a `land_unverified` message.
- **After landing**: with final verification after landing, Land checks out
  each landed base tip detached under `<worktree base>\sambl-checks\<journal
  id>\<check id>`, runs the setup commands and the final checks there, and
  removes the checkouts. A failure raises an `after-landing-check` item; the
  user chooses Fix in this plan or Fix in a new plan (`check-propose-fix`),
  which adds a proposed fix stage there. Nothing is reverted.

## Remote check host

The machine can run check commands on one rented Linux box over SSH
(`GlobalSettings::check_host`, docs/adr/007-remote-check-host.md), so heavy
checks (an Angular app's `ng test`, builds) stop queuing for this PC's heavy-job slot
and stop loading it. Only check commands run there: agents and the daemon
stay on this PC. Worker checks (`sambl check run`), the Verify plan stage and
after-landing checks all use it. Every workspace uses the host by default; a
workspace can turn it off, keep commands here or add setup commands for the
box (its override, `WorkspaceSettings::check_host`). With no host, the host
turned off, or a workspace that turned it off, every check runs here, exactly
as before.

Sambl stays a simple pipe: commands run on the box in a Linux shell as they
are, with no translation and no guessing. A workspace that uses the host
keeps its test commands POSIX (no `cmd` syntax, no Windows paths); commands
that need Windows go into its `--local` list, and a workspace whose tests
need Windows altogether (sambl itself: ConPTY, jobs) turns the host off:

```
sambl workspace check-host off --root <workspace folder>    # or --workspace <id>
sambl workspace check-host on --root <workspace folder>     # uses the host again
sambl workspace check-host --root <workspace folder>        # on, off or override
```

**Setting it up** (CLI, or Settings > Remote check host):

1. On the box (Ubuntu 22.04 or later; systemd with cgroup v2): a user
   without sudo, `git`, and its systemd user manager running without a login:
   `sudo loginctl enable-linger <user>`. In `/etc/ssh/sshd_config` set
   `ClientAliveInterval 30` and `ClientAliveCountMax 4`, so a connection
   that dies half-open ends and its command with it.
2. `sambl check-host set --destination sambl@1.2.3.4 --base-dir /srv/sambl`
   (`--port`, `--slots N` remote commands at once for all workspaces
   together (default 1), `--memory-limit 12GiB` per command (default: the
   box's RAM minus 1 GiB, split over the slots; 0 = none), `--boot-wait 5m`,
   `--identity-file <path>` for a key of your own, `--off`/`--on` for every
   workspace at once). The destination is `user@address`: an IP, a DNS or
   Tailscale name that stays valid when the box restarts; no ssh_config alias
   (the daemon reads no ssh config).
3. `sambl check-host key --generate` makes Sambl's key for the host
   (`<data dir>\check-hosts\<host id>\id_ed25519`, readable by you only) and
   prints the line for the box user's `~/.ssh/authorized_keys`; it starts
   with `restrict` (no pty, no forwarding).
4. `sambl check-host test` connects and prints the host key's SHA256
   fingerprint. Compare it with the one the provider's console shows, then
   `sambl check-host pin --fingerprint SHA256:...`. Nothing runs on a host
   without a pinned key, and the daemon never pins one by itself. `test`
   again shows git, systemd, memory and free disk.
5. Per workspace, when needed (`sambl workspace check-host set`, or
   `sambl check-host set --root <dir>`; Settings > the workspace > Remote
   check host): `--local '<cmd>'` (repeatable) for commands that must stay
   on this PC (exact text or a `*` pattern, e.g.
   `--local 'node scripts/verify-*-e2e.mjs'`), `--clear-local`,
   `--setup '<cmd>' [--repo <rel>]` for a setup command on the box when the
   workspace's own is Windows-only, `--off`/`--on`; `clear` drops the
   override.

`sambl check-host` shows the host, the key, its power and the workspaces with
an override; `clear` removes the host. `sambl workspace check-host` (no verb)
shows the workspace's on, off or override. `key`, `test`, `pin` and `power`
always act on the machine's host, also under `sambl workspace check-host`.
The settings hold no secret: the key is a file path and the host key is
public.

**From a per-workspace host.** Before 2026-10-12 the host was a workspace
setting. A journal that still has one is moved when the daemon
opens it: the host becomes the machine's when it has none, and the
workspace keeps its local and setup commands as its override. Another
workspace naming another host loses it (the daemon log says so); its checks
use the machine's.

**How a check uses it.** Test commands go to the host unless they match the
workspace's `--local`; the Verify step's merge always stays here. Before the first remote
command the check's thread probes the host (at most once a minute) and syncs
the checkout: each repo's work tree becomes a commit made with a temporary
index (modified, deleted and untracked-not-ignored files included; the local
checkout, its index, HEAD and reflog are not touched), pushed with
`git push` over the same ssh line into `<base>/<ws>/mirrors/<repo>.git`, and
checked out in `<base>/<ws>/checkouts/<checkout key>`, one per local checkout
(after-landing checks of a workspace share one). Files Git ignores (`.env`),
LFS content and submodules do not travel. Commands run through
`<base>/bin/sambl-remote-<hash>.sh` (installed by the probe) as `sh -c` in a
`systemd-run --user --scope` unit with `MemoryMax`, `MemorySwapMax=0` and
`RuntimeMaxSec`, with none of the daemon's environment (`SAMBL_CHECK_ID`,
`VERIFY_OUT`, the plan base variables and package cache variables under
`<base>/cache` only). Their output streams into the check log under `# on
<host> in <dir>`.

- **Plan base on the host**: each repo there is a detached snapshot commit
  in a mirror with no branches, so the daemon works the base out here:
  `SAMBL_BASE_<REPO>` (and `SAMBL_BASE`, as for local commands) is the
  merge-base of the synced snapshot commit and the plan's base branch. That
  commit is an ancestor of the pushed snapshot, so the push brought it into
  the mirror and `git merge-base` / `git diff $SAMBL_BASE_<REPO>..HEAD` work
  in the remote checkout; the diff includes the uncommitted files the
  snapshot carries. The runner exports a variable only when its commit is in
  that repo there (`git cat-file -e`); otherwise it prints `# SAMBL_BASE_X is
  not set: commit ... is not in <repo> on this host` and leaves it unset.

- **Setup**: when a repo has remote commands, its setup step (the host's
  `--setup` for the workspace, else the workspace's setup command) runs on the host first, and
  is skipped ("dependencies unchanged since check-N") while the lockfiles of
  the synced commit and the command are what the last passing setup there
  had (`<base>/<ws>/state/<checkout key>/<repo>.setup`).
- **Slots**: remote commands take turns on the host's own slots, never on
  this PC's heavy-job slot; all workspaces share them (one pool per host). A check gives its slot up between commands when the
  next one runs in the other place. `waiting_for` names "the remote slot of
  <host> held by check-N".
- **Timeout, cancel, daemon exit**: the unit is killed over a second
  connection (`systemctl --user kill`); the `run` connection's stdin is a
  lifeline, so when ssh dies with the daemon the runner kills the unit too;
  `RuntimeMaxSec` is the backstop, and the next daemon start stops leftover
  units of its interrupted checks (`reap`).
- **Fallback**: an unreachable host, a host key other than the pinned one
  (also a `check-host-key` attention item), no pinned key, a failed probe (no
  git, no systemd user manager, under 5 GiB free) or a failed sync makes the
  remote commands run here, and the check says why (`Check::remote.fallback`,
  "... : ran here"; `sambl check status`, the Checks view, briefs). A failed
  host is skipped for 2 minutes. A connection that breaks during a command
  fails that command instead. `sambl check run --where local` keeps every
  command here; `--where remote` fails the check instead of falling back.
- **Fallback wait** (ADR-007 section 6a): for a box that is off at times
  with no power control (say, a host that is off from 23:00 to 08:00),
  `sambl check-host set --fallback wait [--local-up-to <level>]` (Settings >
  Remote check host > When the host is down) makes heavy checks wait for the
  host instead of running here. A check above `--local-up-to` (default
  hotfix), and every Verify plan and after-landing check, stays queued while
  the host cannot be used: `waiting_for` says "the check host <host>
  (<reason>)", `Check::host_wait` carries the reason, since when it is down
  and the probe interval (2 min); `sambl check run` prints "queued: waiting
  for the check host ..." and the Checks view "Waiting for the check host
  ..., down since 23:04". It holds a remote slot (never the local one), its
  time limit does not run, a probe that succeeds lets it sync and run there,
  and `sambl check cancel` ends it at once. Checks at or below the level,
  `--where local` and `--local` commands still run here at once. A host with
  no pinned key or no ssh still falls back. `--fallback local` (the default)
  is the behaviour above; `sambl check-host` shows which is set.
- **Where it ran**: `Check::remote {host, fallback}` and each step result's
  `host` (`None` = this PC).
- **Workers**: in a workspace that uses the host, the testing section of a
  worker's brief says to run builds and tests through `sambl check run`
  (`--commands '<cmd>'` for one) instead of in their shell, and that they
  run in a Linux shell there, so commands must be POSIX.

### Powering the box on and off (Scaleway)

With power control the daemon starts and stops the box itself
(`check_host/power.rs`, `scaleway.rs`, `power_daemon.rs`):

```
sambl check-host power --scaleway nl-ams-1/<server id> --token-file <file>
sambl check-host power            # state: off, starting, up, stopping or error
sambl check-host power on|off     # now
sambl check-host power --ask      # each power-on waits for a brief; --auto again to stop
sambl check-host power --idle 45m # 0 = never power off; default 30 min
sambl check-host power --none     # no power control
```

- **Power on** (default `auto`): when a stage of a plan in a workspace that
  uses the host starts, and when a remote check is queued (it boots while the check waits
  for its slot). A check whose host does not answer powers it on and probes
  it every 10 s up to `boot_wait` (default 5 min), else its commands run
  here ("still booting after ..."). The daemon reads the server's state
  first, so a server already starting gets no second `poweron`. With
  `--ask` a check that needs the box raises a "Power on <host> for check-N?"
  brief to the user; no answer within the boot wait runs it here.
- **Power off**: after the idle time with no remote check queued or running
  there and no running plan (an active attempt) in a workspace that uses the
  host, from the maintenance thread (every 15 s). A check queued meanwhile
  cancels a pending power-off. `poweroff` keeps the server's volumes:
  Block Storage (SBS) volumes stay as they are, and while off only the
  volumes and the flexible IP are billed (Scaleway docs, "How to power off
  your Instance", checked 2026-10-12). Use Block Storage, not a local
  volume (power-off moves local volumes to a volume store and back), and a
  flexible IP, which stays across power cycles, as the destination.
- **Errors**: an API failure makes the check run here ("powering it on
  failed: the Scaleway API answered 403 ...") and raises one
  `check-host-power` attention item, cleared once a call works
  again; a failed host is skipped for 2 minutes.
- **The token**: an IAM API key allowed to power the project's instances, in
  `<data dir>/check-hosts/scaleway-token` (readable by you only; `--token-file`
  takes a file holding the key alone or a `SCW_SECRET_KEY=` line, such as
  `scaleway.env`; `--token-stdin` reads it from stdin; never an argument),
  else `SCW_SECRET_KEY` in the daemon's environment. It goes only into the
  `X-Auth-Token` header; API requests are logged without headers and error
  texts are scrubbed of it. `SAMBL_SCALEWAY_API_URL` points the daemon at
  another API (the tests' fake); in test mode it refuses the real one.
- It never creates, deletes or resizes servers or volumes: the only actions
  sent are `poweron` and `poweroff`.

**`VERIFY_OUT`**: after a remote command, its `VERIFY_OUT` comes back as tar
over the same ssh line into the step's local `VERIFY_OUT` (Windows'
`tar.exe` extracts it), so screenshots and reports land where local runs
leave them; the log says "VERIFY_OUT copied back from ...". A failed copy
is a "could not copy VERIFY_OUT back" line and leaves the step's result as
it was; over 1 GiB is not copied; a cancelled command's is only removed.

**Trim**: the maintenance thread trims the box hourly, only while the
daemon saw it up (a check probed it) and it is not powered off; it never
powers it on for that. It removes a remote checkout whose local checkout
is gone (each remote checkout notes its local one in
`<base>/<ws>/state/<key>/local`; checkouts made before stage 4 have no
note and go only by age) or that no check used for 14 days, package cache
files under `<base>/cache` unused for 14 days, and `VERIFY_OUT` folders an
interrupted check left two days ago; while the volume has under 5 GiB
free, it removes the other remote checkouts too, least recently used
first, until it has. A remote checkout a check holds is never touched.
`sambl check-host` shows the remote disk: what Sambl keeps under the base
folder, what is free, and what the last trim removed.

## Roles

Standing roles (`docs/adr/008-standing-roles.md`) are journaled since
journal schema 6: `RoleCreated` and `RoleEdited` carry a role's definition
(name, charter, subscriptions, batch minutes, model, budgets, stale days),
`RoleStateSaved` each version of its state file. The `roles` table holds
each role with its latest state (what every snapshot carries), and
`role_states` every version (`sambl role state --history`). Opening an
older journal adds both tables and projects any role events already in the
log; a schema 5 journal is not compacted or vacuumed again.

- **The Coordinator.** Every workspace has `role:coordinator` with a
  built-in charter (`packages/daemon/src/roles.rs`, `COORDINATOR_CHARTER`).
  The daemon creates it with a workspace's first plan or session, and for a
  workspace from before roles the first time a role command needs it
  (`sambl role list`, `show`, `save`, ...). It can be edited like any role,
  never created or removed by hand.
- **Charter v2 (2026-11-22, plan run-311959, approved in brief-316917).**
  The built-in charter adds the user's decisions (saved at once under
  Rules and promises or Decisions, then `sambl role save`), knowledge
  rights (propose, edit, verify, retire, review others' proposals; release
  or retire a closed plan's scoped knowledge), the state file sentence with
  Rules and promises and the shared memory guards, "never edits code,
  commits or merges; never pushes except as below", and a Production
  block (named read checks, releases by SHA on the user's Push only). It
  is about 4.8 KB, so the charter cap (`ROLE_CHARTER_MAX`) is 8 KiB. The
  Coordinator's context says each new duty in one sentence
  (`role_panes::COORDINATOR_DUTIES`, other roles not). Older built-in
  texts are kept as constants (`OLD_COORDINATOR_CHARTERS`: 2026-11-05,
  -18 and -21) and compared ignoring whitespace and line ends: a
  Coordinator holding one gets charter v2 from `ensure_coordinator` (also
  before its keep-awake start), a `RoleEdited` its role log names "built-in
  charter updated" by `daemon`. A charter the user edited from an older
  text is kept, and the user gets one `role-charter` brief ("Coordinator:
  take the new built-in charter lines?") listing the lines theirs lacks:
  **Apply** replaces their charter with charter v2 (their own edits go),
  **Keep mine** keeps it. It is asked once per built-in text: not again
  after either answer, nor after a restart (the daemon looks for an
  earlier `role-charter` brief offering the same text, once per role
  version and daemon run). A charter the user edited from charter v2
  itself is never offered anything. A live pane keeps the charter it
  started with until its next fresh conversation (refresh or restart).
- **Who changes what.** Roles are created, edited and reverted by the user
  only (an agent's `--by` is refused). A state save is open to the user
  and agents alike, under the same rules.
- **The state file.** An optional first `## Rules and promises` (since
  plan run-311959, ADR-008 amendment of 2026-11-21: items
  `- rule · ...`, `- priority · ...` or `- promise · ...`, each with an
  indented `since: YYYY-MM-DD`, optionally `source: <id>` and
  `due: YYYY-MM-DD`; no `verified:`, they never go stale; a save that
  changes or drops one must append a Decision too, for the user as well),
  `## Facts` (each bullet with an indented
  `verified: YYYY-MM-DD`, optionally `verify: <command>` and `stale: <n>d`),
  `## Decisions` (`- YYYY-MM-DD [HH:MM] · ...`, append-only: a save that
  changes or drops an earlier decision is refused; `sambl role revert` is
  the one way back) and `## Open items`, in that order. Older
  three-section files and versions stay valid. A save whose Facts and Open
  items together pass `ROLE_STATE_MAX`, 32 KiB (Rules and promises and Decisions
  do not count; the role page hints when Rules and promises pass 16 KiB),
  or one the knowledge secret scan flags, is refused; an unchanged one
  journals nothing. Lines are normalized (LF, no trailing spaces) first.
- **The Decisions archive.** When a role wakes with more than 60 live
  Decisions, the daemon first moves all but the newest 40 into a
  `RoleDecisionsArchived { workspace_id, role_id, lines, at }` event
  (append-only, read from the log by kind: no table, no schema change)
  and saves a state version by `daemon` whose first Decisions item is
  `- (N earlier decisions: sambl role state --decisions)`. That item is
  the daemon's: a save that drops or changes it is refused, and the
  append-only check runs on the live window after it. Nothing is dropped:
  `sambl role state --decisions` prints the archive and then the live
  Decisions, oldest first, and the role page's History shows the archive.
  After a revert to a version from before an archive, the next wake
  archives nothing twice (decisions already in the archive are skipped).
- **The upgrade note.** The first wake of a role whose state file has no
  Rules and promises says once: "Your state file has a new section Rules
  and promises: move standing rules, priorities and promises there from
  Facts." (`RoleWake.rules_note` remembers it was said.) The daemon moves
  no text itself.
- **Promises in the daily wake.** A `daily:` subscription's summary ends
  with the role's overdue promises (any Rules and promises item with a
  `due:` before today) and those due today.
- **Where the file lives.** For a wake the daemon writes the current
  version (a template before the first save) to
  `<data dir>/journals/roles/<workspace folder>-<hash>/<slug>.md`
  (`sambl role show` prints the path) and reads it back on `sambl role
  save` without `--file`, at the role's turn end (its Stop hook) and
  before its pane sleeps. A refused save is told to the role once, as a
  `role_state_refused` message; the untouched template saves nothing.

### Role panes and wakes

Each role has one pane, `pane-role-<slug>-<hash>`, whose run ID is the
synthetic `role-<slug>-<hash>` (`packages/daemon/src/role_panes.rs`): in
no run list, so no plan view shows it. Its pane carries `SAMBL_RUN_ID`
(that role run), `SAMBL_ROLE_ID`, `SAMBL_WORKSPACE_ID` and
`SAMBL_WORKSPACE_ROOT`; `plan create` from it defaults to the workspace
root. The UI shows an awake role pane on the role page and in the
Terminals tab's Roles group (see "Roles in the UI").

- **Wake.** A message to `role:<slug>` or `coordinator` waits in the role
  pane's queue. A sleeping role wakes at most once per `batch_minutes`
  (default 5, from its last wake) unless a message is urgent (`--urgent`,
  or of type `brief`, `brief_escalated`, `check_host_down`,
  `loop_guard_hold`). Every wake is a fresh conversation (never a resume)
  in `<data dir>/journals/roles/<workspace folder>/<slug>/`, not a
  worktree, with the global agent CLI (Claude Code by default) and the
  role's `model` (other roles than the Coordinator default to `sonnet` on
  Claude Code). Its first prompt (also written to `wake-brief.md` there)
  holds the charter, the state file and its path, the user's edits since
  the last wake as a diff, and the batch of waiting messages, which count
  as delivered with it. `RoleWoke` journals each wake (`Role.last_wake`).
  One agent per role: what arrives while it is awake is typed in by the
  pane queue. It sleeps after `idle_minutes` (default 2, `sambl role edit
  --idle-minutes`); a daemon restart never resumes it, and queued
  messages wake it again (fresh) once its window allows. `sambl pane wake`
  on a role pane wakes it fresh even with nothing waiting. The roles
  folder is in the Claude Code trust scope.
- **Keep awake** (`packages/daemon/src/keep_awake.rs`, ADR-008 amendment
  of 2026-11-15). A role with `keep_awake` (on for the Coordinator, off
  for other roles; roles journaled without it read as that) keeps one live
  pane. The wake pump starts it fresh with the normal wake brief once the
  daemon serves (`arm_keep_awake` in `http.rs`, never during startup),
  when a workspace gets its Coordinator, when `--keep-awake on` is set and
  after its agent exits or crashes, after 10 s, 1 min, then 5 min for
  starts that failed in a row (an error, or gone within 60 s). After 3
  failed starts it raises `role-wake-failed` and stops until `sambl pane
  wake` or a `role edit`. A workspace whose plans and sessions are all
  archived keeps none awake; a pane the user slept (`sambl pane sleep`)
  stays asleep until a message or wake. It never idle-sleeps, and messages
  to it are typed in at once by the pane queue (no batch window). At
  `--refresh-at` each day (local, default 04:00), once its conversation
  reached `--refresh-tokens` (default 100000) and after `--refresh-turns`
  turns of unknown size (default 40, the backstop) it is replaced by a
  fresh conversation, only while idle at an empty box with nothing held:
  the state file is read back first. The size comes with the turn end:
  `sambl agent waiting` (the Claude Code Stop hook) reads the newest
  main-chain `usage` of the transcript's last 512 KiB (input + cache
  creation + cache read + output tokens) and sends it as
  `AgentWaiting.context_tokens`; a turn end without it (omp's screen-seen
  turn ends, an unreadable transcript) counts a turn instead. Size and
  turns are in memory per conversation and logged with the refresh
  ("refreshing a keep-awake role pane" with `turns` and `tokens`).
  `RoleWoke.wake.reason` says why (`started`, `restarted-after-exit`,
  `daily-refresh`, `size-refresh`, `turn-refresh`, `user-wake`; none for a
  message wake) and `day`/`day_wakes` count the
  local day's wakes against `budget_wakes`: past it a refresh is skipped
  and an exit not restarted until the next day or a user wake, with a
  `role-wake-failed` item saying so. The supervision state is in memory: a
  daemon restart starts the pane fresh again. A test daemon (test mode)
  starts none unless `SAMBL_TEST_KEEP_AWAKE` is set; the e2e scripts run
  outside test mode and get it.
- **Recent conversation over a refresh** (`packages/daemon/src/recent_chat.rs`,
  plan run-311959 part 1). A refresh or start that replaces an earlier
  conversation (daily, size, turn backstop, restart after an exit, the
  first start after a daemon restart) adds "## Recent conversation with
  the user (a copy, not memory: save what matters to your state file)" to
  the new wake brief: the user's prompts (typed, queued, brief answers
  typed in, Sambl messages `from user` such as the phone Chat) and the
  agent's last text of each such turn, from the last 1 MiB of the old
  Claude Code transcript (the pane's restart-profile session ID) or the
  newest omp session file in the pane's session folder, newest last,
  each line flattened and cut to 1200 characters, at most 4 KiB. The wake
  brief, messages from plans and the daemon and their replies are left
  out; nothing is added without a transcript or without such exchanges.
  The keep-awake pump only asks for the read; the wake pump thread runs it
  without the daemon lock and the pane is replaced at the next look with
  it (a read older than 10 s is asked again; one that never comes back is
  given up after 60 s and the pane is replaced without it).
- **An exit saves the state file.** An agent that exits runs no Stop hook:
  the keep-awake pump reads its state file back when it notices the exit,
  as at a turn end, so a decision written mid-turn survives the restart
  (which writes the file afresh from the last saved version).
- **Shared Claude Code memory** (`packages/daemon/src/role_memory.rs`,
  option A of brief-316917, 2026-11-22). A role's `memory_dir` is `auto`
  (the Coordinator's default; journals from before it read as auto for
  the Coordinator, off for other roles), `off` or an absolute path. Auto
  is Claude Code's own folder for the workspace root,
  `<claude config>/projects/<key>/memory`: `<key>` is the path of the git
  repo's main worktree holding the root (a linked worktree's `.git` file
  leads there), else the root, with every character but ASCII letters and
  digits as `-` (`C--work-booking`). A Claude
  Code role pane starts with `--settings <role folder>/claude-settings.json`
  holding `{"autoMemoryDirectory": "<folder>"}`; the spawn merges that file
  into the pane's hooks settings, since Claude Code (2.1.283) keeps only
  the last `--settings` (`with_session_hooks`). Every wake brief gets a
  "## Shared memory" section naming the folder and the guards (the state
  file wins for rules, promises and decisions; rules for every agent go to
  workspace knowledge; never delete another agent's memory file without
  the user); an omp pane's also carries the first 200 lines of `MEMORY.md`.
  Every 10 minutes the duty pump raises `role-memory-index-large` while
  `MEMORY.md` has more than 180 lines or 24 KB (Claude Code loads 200
  lines or 25 KB) and clears it below both, and once a day copies the
  folder to `<role folder>/memory-copies/<YYYY-MM-DD>` (kept 14 days).
  `sambl role show` prints `Shared memory: auto · <folder>`.
- **Routing.** Messages nobody owns go to the Coordinator, with
  `route.routed_from` and `route.reason`: an agent's message for a
  sleeping pane of an archived plan (the old `message_not_delivered`
  bounce is gone; the user's own messages still wait there), an agent ID
  that exists nowhere, a stage ID of no plan. `message send` prints
  "routed to Coordinator: <id> (<why>)". Agents and stages of another
  plan, and names that are no address, are still refused; a role's own
  mistakes are refused, not routed. Knowledge reviews opened after landing
  go to the Coordinator (with the plan's run ID); the final verification's
  review before landing stays with the plan's orchestrator.
- **Permissions** (amended 2026-11-21, plan run-307704). A role pane's
  agent runs every command: plans (`plan create`, `plan start`, `plan
  add`/`edit`/`accept`/`update`/`archive`, `plan pause --stop-workers`,
  `plan land`, `plan settings`), worker and session commands, `settings`,
  workspace knowledge (every verb), `check run`, `release status
  --fetch` and the rest. The one refusal left is a push: `ReleasePush`
  from a role pane is refused (`role_command_refusal`) when the CLI's
  `X-Sambl-Agent` header or the command's own `by`/`from`/`agent_id`
  names an agent in a role pane (`http::role_refusal`), and the CLI
  refuses `release push` and a raw `cmd` of a release push early when
  `SAMBL_ROLE_ID` is set; only the user's Push answer to a release brief
  pushes. What every agent is refused stays refused for roles too
  (answering a release brief, creating roles). The role pane still has no
  writable checkout: it runs in its own folder, never gets a worktree,
  and code changes go through plans. Before 2026-11-21 a role ran an
  allowlist (reads, `plan create`, waits and pause of plans it owns,
  messages, briefs, knowledge proposals, check host, release propose,
  `role save`), which kept a role-created plan from ever starting. The
  `agent_id` of `session-send`, `session-resize`, `session-tail`,
  `agent-kill` and `input-type-anyway` names the agent acted on, not the
  issuer, so the user typing into a role's terminal (its role page, a
  Terminals tile) is the user's input, not the role's. A role's messages
  come from its role ID, not its passing agent ID; its briefs go to the
  user.
- **Loop guard.** `--forward <message id>` (and every routing) adds a hop;
  a message with more than 3 hops, or the 21st between the same two roles
  within an hour (counted in memory), is held: archived as `held by the
  loop guard: ...` with a `role-loop` attention item. A role that cannot
  start for waiting messages raises `role-wake-failed`.

### Plan ownership, proposals, subscriptions and escalation

`packages/daemon/src/role_duties.rs` (ADR-008 sections 4, 5 and 7):

- **Ownership.** `Run::owner()`: a subplan's owner is `plan:<parent>`, a
  top-level plan's the role in `ownership.owner`, else
  `role:coordinator`. A role pauses, resumes, sets waits or moves only
  plans it owns (`check_plan_owner`, in the handlers and in
  `check_role_caller`); the user and plan agents are not limited by it.
  Each change by a role is attributed (`paused_by`,
  `ownership.resumed_by`, `ownership.waits_set_by` from `RunWaitsSet.by`,
  all `role:<slug>`) and messaged to the plan's orchestrator
  (`plan_changed_by_role`). `sambl role claim --plan <run>` from a role's
  pane raises a `role-claim` approval brief for the user; the user's own
  claim (`--role <slug>`, `--role coordinator` to give it back) journals
  `RunOwnerSet` and tells the orchestrator (`plan_owner_changed`).
- **Attribution of the caller.** `http` stamps the agent of the
  `X-Sambl-Agent` header into the `by` of `RunCreate`, `RunStart`,
  `RunEdit`, `RunFork`, `RunSetNotes`, `RunSetPaused`, `RoleClaimPlan`,
  `ReleasePropose`, `ReleaseStatus`, `DecisionRecord`, `CheckCancel`, `PlanAddStage` and
  `PlanEditStage` when the agent is a role pane's and `by` is missing
  (`stamp_role_caller`), so a role cannot shed its rules by leaving `by`
  out. After any other command of a role pane succeeds, `http` tells the
  plan it changed (its `run_id`, or its `attempt_id`'s plan) through
  `plan_changed_by_role` ("Coordinator (role:coordinator) accepted stage
  stage-12."; `Daemon::role_command_done`): stage adds, edits, accepts,
  moves, removals and status changes, landing, archiving, plan settings
  and base branch, agent spawns, worker and attempt commands. Commands
  that tell on their own (`plan create`, `plan start`, `plan edit` of the
  plan itself, pause, notes, claims, messages, briefs, knowledge) and
  changes to no plan (global settings, sessions; logged as "role pane
  changed what no plan owns") are not told again. A role's stage is
  `proposed_by: agent` even when it adds it accepted, and plan notes it
  sets are by `role:<slug>`.
- **Starting a plan.** `sambl plan start --run <id> [--request '<text>']`
  (`RunStart`, `plan_start.rs`) launches the plan's orchestrator as the
  window does when the user opens a plan (the plan's agent CLI, pane
  titled `orchestrator · <cli>`), wakes a sleeping one, or leaves a live
  one, then tells it in a `plan_started` notice who started the plan, that
  it has no stages yet when so (plan them with `plan add`) and the
  request, and starts the plan's runnable stages. Refused for sessions and
  archived or paused plans. Before, a plan nobody opened in the window
  (a role's plan with no stages) had no orchestrator and never started.
- **Proposed plans.** A role's `plan create` sets `ownership.proposed_by`
  and starts the plan's sliders at the workspace's Autonomy default (when
  one is set); a role may not create a subplan (it asks the parent's
  orchestrator). Stages it adds to its own proposal are proposed, which
  `auto_accept_stages` accepts or leaves for the user's proposed-stages
  brief as for any `--proposed` stage, and the role may accept them
  itself (`plan accept`). Stages it adds to any other plan are as asked
  (`--proposed` or not). The Coordinator's built-in charter says so since
  2026-11-21; a Coordinator still holding an older built-in charter gets
  the current one (see "Charter v2" above).
- **Subscriptions.** Events become `from: daemon` messages in the role's
  queue, batched like any message: `plan_created` (`RunCreate`; not to the
  proposing role), `plan_landed` (`run_land`), `plan_archived`
  (`archive::set_archived`), `check_failed` (`after_check`, Fail or
  Timeout; `check-failed:after-landing` / `:host` narrow it),
  `brief_escalated` (a plan's brief escalated to the user by timeout; this
  type wakes at once) and `role_daily` (`daily:HH:MM`, local time from
  `local_utc_offset_minutes`, at most once a local day; a role whose first
  daily has not fired yet starts the next day). The Coordinator subscribes
  to `plan-landed`, `check-failed:after-landing`, `brief-escalated` and
  `daily:08:00` (Coordinators created before 2026-11-05 on this plan
  branch keep their list; `sambl role edit --subscribe`).
- **User decisions** (`decisions.rs`, design part 2). Whatever it
  subscribes to, the Coordinator gets a `user_decision` message (not
  urgent) for each `DecisionRecorded`: the daemon records the answer of
  the user or a paired device to any brief of a plan, session or role of
  the workspace (`record_answer`; title, option picked and whether it was
  the recommendation, checked items, free text, a secret-looking free
  text left out), never an agent's, the orchestrator's, a timeout's or a
  dismissed default's answer, nor permission, credentials, login, daemon
  (`from: daemon`) or release briefs. Agents (workers too) and the user
  record with `sambl decision record` (`DecisionRecord`; the knowledge
  secret scan refuses text or quote). A source that already has a
  brief-answer record makes an addendum (`adds_to`); the same source and
  kind, or the same kind and normalized text, within 30 days in the
  workspace answers `already` and sends nothing. The Coordinator's own
  brief or record is journaled only (`message_id` empty). The message's
  run is the plan or session, else the Coordinator's role run. Records
  are read by kind (`Journal::decisions`, no table); `sambl decision
  list` shows them. Every prompt but the Coordinator's says to record
  (`DECISION_RECORDING`, next to `BRIEF_WRITING`).
- **Escalation.** Every 30 s the wake pump looks at queued role messages:
  one not handed to its role within `brief_escalation_minutes` after it
  was first seen or after the role's batch window ends (whichever is
  later) goes to the user in a `role-escalation` brief, one per role and
  pass, each message once per daemon run. A role that cannot wake
  (`role_wake_failed`) sends its waiting messages the same way at once,
  besides the `role-wake-failed` item. The messages stay queued.

### Release train

`packages/daemon/src/release.rs` (ADR-008, "Release duty"). Sambl never
pushes on its own.

- **State** per workspace repo and base branch (the repos and bases of the
  workspace's plan branches and of every `RunLanded`, so archived plans
  count too): `origin/<base>..<base>` as last fetched (`ahead`, `behind`,
  up to 50 commits), the plans whose latest landing is in that range, the
  workflows a push of the base runs (`deploy.rs`: deploy / CI / unknown,
  read at the local tip), other CI configs, Prisma migrations added in the
  range and where a push applies them, the latest after-landing check of
  each plan (matched by its landed tip; multi-repo after-landing checks
  record every repo's tip in `repo_commits` now), warnings and the last
  `ReleasePushed`. Nothing touches the network: `sambl release status
  --fetch` (the user's only; refused for agents and roles) fetches
  `origin <base>` first, with no prompts and a 3-minute limit.
- **Off the lock, cached.** The maintenance thread looks every 10 s: the
  base and `origin/<base>` tips are read from ref files under the lock
  (`ref_tip_from_files`), and a repo is recomputed only when they moved
  (the Git part) or a `run-landed`, `check-finished` or `release-pushed`
  event was journaled since (the journal part). Git runs without the
  lock; the snapshot's `releases` is the cache (empty until the first
  round). `ReleaseStatus` (`sambl release status`) computes the asked
  repos at once the same way, between looks.
- **Briefs.** `ReleasePropose` (`sambl release propose [--repo <rel>]`,
  the Coordinator's or another role's pane of that workspace, or the
  user; workers and orchestrators are refused) raises one `release` brief
  per repo with work to push, for the user, in the Coordinator's role run:
  "Release <repo>: push <base> <old>..<new>" with the plans, commits,
  triggered workflows and deploys, migrations, checks and warnings, and
  the actions Push and Not yet. The same tips are asked once; a newer
  proposal withdraws a repo's older open brief. After Not yet a role's
  proposal of the same tips is refused (the user may still ask). Nothing
  to push (not ahead, behind origin, no `origin`) refuses the proposal
  with the reason per repo.
- **Push.** `ReleasePush` is only the Push action of an open release
  brief: sent on its own (`/cmd`, `/rpc`) it is refused, an answer from an
  agent (`by_id` / the agent header, also a role's) is refused, and a
  release brief has no default or timeout. On the user's Push it runs
  stepwise like a landing (under the Git operations lock, before the
  answer is recorded): both tips are read again with Git; if either moved
  since the brief it is refused, the brief withdrawn with the reason and
  the Coordinator told (`release_push_failed`). Else `git push origin
  refs/heads/<base>:refs/heads/<base>` (never forced, nothing else) with
  no prompts and a 3-minute limit, then `ReleasePushed { workspace_id,
  repo, base_branch, from, to, plans, by, at }` and a `release_pushed`
  message for the Coordinator. A failed push withdraws the brief, tells
  the Coordinator and raises a `release-failed` brief for the user. Not
  yet tells the Coordinator (`release_declined`).
- **After the push.** A failing after-landing check of a pushed plan
  (`ReleasePushed.plans`) is a `check-failed` with the argument `pushed`
  and goes to the Coordinator whatever it subscribed to. The daily summary
  lists repos with landed work not pushed.
- **Journal.** `ReleasePushed` has no table: `Journal::release_pushes`
  reads the events by kind (indexed), so old journals need no migration.
  `sambl role show --role coordinator --log` (and the role page) lists
  each push of the workspace as a `release-pushed` entry.

### Production

`packages/daemon/src/prod.rs` (ADR-008 amendment of 2026-11-21, part 5;
approved by the user in brief-316917 on 2026-11-22). Production work runs
only through what the user configured, and a push only on the user's Push.

- **Config** (`WorkspaceSettings.production`, a `WorkspaceSettingsChanged`):
  the repos a release by SHA pushes to (`release_branch`, `order`, lowest
  first) and named commands, each `read`, `pre-push`, `deploy` or
  `post-push`, with an optional repo and a time limit (default 5 min, at
  most 3 h). Only the user edits it: the daemon refuses it when the
  command names an agent (`by`) or the CLI's agent header is set, so from
  every agent pane, the Coordinator's included (`role_panes::
  is_prod_config`), and the remote listener refuses it (desk only). A
  command that looks like a write (`prod_write_findings`: `DELETE`, `DROP`,
  `TRUNCATE`, `UPDATE`, `INSERT`, `rm`, `--force`, `+refs`, `rotate`) needs
  `--confirm-write` and is shown as "a write you confirmed". A command
  holding what the knowledge secret scan reads as a credential is refused:
  Sambl stores none; commands use what they find (the gh login, a
  read-only DB URL in the user's environment).
- **Read checks.** `ProdCheckRun` (`sambl prod check run <name>`) runs a
  named `read` command through the shell (`cmd /D /S /C`, like setup
  commands) in the workspace root, or its repo with `--repo`, as a job off
  the daemon lock: no checkout, its time limit (the whole process tree is
  killed past it), output to `<data>/prod-logs/<workspace>/<at>-<name>-
  <id>.log` (logs older than 14 days are deleted when a new one is
  written there; the audit keeps the path). Allowed for the user, a role of the workspace and an
  orchestrator of one of its plans (`Daemon::prod_caller`); refused for
  workers and unknown agents, for names not in the config (no ad-hoc
  command can be sent: the command takes a name) and for non-read
  commands. The answer carries the run and the log's last 4000
  characters, each line the knowledge secret scan flags replaced by
  `[line hidden: looks like a ...]`. The CLI waits the time limit plus a
  minute over HTTP and exits 1 when the run failed.
- **Release by SHA.** `ReleaseProposeSha` (`sambl release propose --repo
  <rel> --sha <sha> [...]`, `--sha` alone in a single-repo workspace) from
  the user, the Coordinator or a release plan's orchestrator (a plan whose
  testing layer is the `release` preset's); workers, other roles and other
  orchestrators are refused. Off the lock, per pinned repo: the SHA is
  resolved, `git fetch origin <release-branch>` (no prompts, 3 min), and
  the proposal is refused when the SHA is already there or is not a
  fast-forward of `origin/<release-branch>` (`merge-base --is-ancestor`).
  It raises one `release` brief for the user, "Release: push <branch>
  <old>..<new>, ...", listing per repo in config order the range and its
  commits, the fast-forward check, the pre-push and deploy commands with
  their last results, what the push triggers (`deploy.rs`) and the
  post-push commands, plus the release-wide ones; Push and Not yet. The
  same SHAs are asked once; a newer proposal withdraws the open one; after
  Not yet an agent's proposal of the same SHAs is refused.
- **Push.** `ReleasePushSha` is only that brief's Push action: refused on
  its own, refused as any agent's or role's answer, refused from a role
  pane; it runs stepwise under the Git operations lock like `ReleasePush`.
  Order: the release-wide pre-push commands, then per repo its pre-push
  commands, a fresh fetch and the fast-forward check (refused when origin
  moved to something the SHA lacks, or is at it already), `git push
  origin <sha>:refs/heads/<branch>` (`prod::push_args`: a full SHA and a
  plain branch only, never `+`, never `--force`), `ReleasePushed`, its
  deploy and post-push commands; then the release-wide deploy and
  post-push commands. It stops at the first failure: the brief is
  withdrawn, the Coordinator told (`release_push_failed`) and the user
  gets a `release-failed` brief listing what was done and what was not.
  Nothing is rolled back: a rollback is another release. A full run tells
  the Coordinator (`release_pushed`). A changed config (another release
  branch) refuses the Push. The base-branch release train is unchanged.
- **Audit.** Every run journals `ProdCommandRan { workspace_id, name,
  command, when, repo, by, brief_id, at, exit_code, duration_ms, log,
  error }` (no table: `Journal::prod_runs` reads by kind); a push by SHA
  journals `ReleasePushed` with `target_branch` and `brief_id` (also set
  for base-branch pushes now; `base_branch` is the release branch).
  Output stays in the log file: never in the journal, a message or the
  snapshot. `sambl prod log [--workspace <id>] [--json]` lists runs and
  pushes; `sambl workspace prod show` the config with each command's last
  run; the Coordinator's drawer has a Production tab (read-only) next to
  Release train.
- **Role pane guard.** A Claude Code role pane starts with deny rules in
  its `claude-settings.json` (`role_memory::ROLE_DENY_RULES`: `Bash(git
  push *)`, `Bash(git * push *)`, `Bash(* push -f*)`, `Bash(* --force*)`),
  merged into the pane's one `--settings` (Claude Code keeps only the
  last). Defense in depth, not a sandbox: Claude Code 2.1.283 applies a
  deny rule to every subcommand of a compound command (`cd x && git
  push`, `$(...)`, a loop body), but its docs say a rule covers the usual
  invocation, not the program, so `sh -c 'git push'`, a script or an
  alias pass. omp panes have no such setting (the prompt says never
  push). The real guard: every push goes through the daemon on the user's
  Push, every production command through a name the user added. The gh,
  ssh and DB logins on this PC stay reachable from any pane.
- **Workers** never touch production: the daemon refuses their prod
  checks and release proposals; worker prompts are unchanged.

### Roles in the UI

ADR-008 section 8, from the stage "UI: Roles in the sidebar, the role
page, the release train" of plan run-271546:

- **Run IDs.** Each snapshot role carries `run_id`, its synthetic
  `role-<slug>-<hash>` (set when the snapshot is served, never journaled):
  the UI finds the role's pane (`pane-<run id>`), its outbox and its
  briefs by it. Messages to a role are those with `to` = its ID from runs
  of its workspace; a routed one keeps the sender's run and shows
  "routed to Coordinator" in that plan's and step's message lists.
- **Where roles show.** A Roles group above each workspace's plans in the
  sidebar and one Roles line under its Overview header (awake or asleep,
  open briefs, messages waiting for the next wake, the last thing it did);
  a plan row tags its owner only when a role other than the Coordinator
  claimed it. Role briefs and items join the needs-you list as role
  cards, named after the role; awake role panes form a Roles group in the
  Overview's Terminals tab.
- **The role page** (`view: role`) is terminal-first since plan
  run-297866 (ADR-008 amendment of 2026-11-15): while the role's pane is
  live its terminal fills the main area like a step or session terminal
  (the same terminal component, focused when the page opens, typing goes
  to the agent). Above it one header row: the role's glyph, name and state
  (Awake, Starting, Refreshing, Asleep, Wake failed), what it waits on
  (its open briefs, a click opens them in the drawer; messages not yet
  delivered) and Details. Without a live pane the terminal area says why:
  a keep-awake role shows "Starting the Coordinator…" (or Refreshing,
  when its last wake was a daily, size or turn refresh) until its pane is live;
  a sleeping role shows "Asleep, woke <time>" with Wake (`pane-wake`); a
  `role-wake-failed` item shows its text with Wake. A keep-awake role the
  user put to sleep, or one in a workspace whose plans are all archived,
  shows Asleep.
- **The details drawer** (Details; closed by default, the open tab
  remembered per role in the browser's `localStorage`, key
  `sambl.roleDrawer`): Charter (address, charter edit via `role-edit`, the
  Keep awake on/off setting via `role-edit keep_awake`, the Shared memory
  setting via `role-edit memory_dir`, limits), State file
  (verified-age chips and stale marks, edit via `role-save`, history with
  diffs via `role-state-history` and revert via `role-revert`),
  Subscriptions, Permissions, Log (its open briefs on top, messages in and
  out merged with `role-show --log`) and, for the Coordinator, Release
  train: per repo the landed plans and commits not on `origin`, what a
  push triggers (deploys and migrations highlighted), each plan's
  after-landing check, the last push and Propose release
  (`release-propose`), with the open release brief and its Push / Not yet
  in place (Push answers the brief; the UI never pushes on its own).
  Message (`message-send` as the user) sits in the drawer's header. Role
  briefs still show in Needs you.
- **Demo and shots.** `?demo=1` has two roles in repo-a: the kept-awake
  Coordinator, live, with a fake Claude Code transcript as its terminal,
  and a sleeping Check host; plus a release.
  `packages/ui/scripts/verify-roles-shots.mjs` screenshots them against
  the Vite dev server (the terminal-first Coordinator, the drawer on each
  tab, the release brief in the drawer, the sleeping Check host with
  Wake) and fails when the terminal is not the main area or the drawer is
  open by default.
- **End-to-end check of the page.**
  `packages/ui/scripts/verify-coordinator-terminal-e2e.mjs` (isolated
  daemon on :4783 with its own data dir, worktree root and token,
  `SAMBL_ALLOWED_ORIGINS` set to the UI server it starts on `dist/`, fake
  agents, about 3 minutes): after `pnpm build` and `cargo build -p
  sambl-daemon -p sambl-cli`, run `SAMBL_E2E_BIN=<target dir> node
  scripts/verify-coordinator-terminal-e2e.mjs` from `packages/ui`
  (output in `docs/verification/coordinator-terminal/` or `VERIFY_OUT`).
  It checks that the Coordinator pane is up once the daemon serves, its
  role page shows its terminal (drawer closed, focused), a typed line
  reaches the fake agent, and after the agent exits the page shows
  Starting and then the terminal again.

### Role and release commands

| Command | Who | What |
|---|---|---|
| `sambl role list` / `show [--state \| --log]` / `state [--history \| --decisions]` | anyone | roles of the workspace (`--workspace`, `--root`, else `$SAMBL_WORKSPACE_ID`, the plan of `$SAMBL_RUN_ID`, the current folder); `--log` lists definition changes, state saves, decision archives and release pushes; `--decisions` every decision, archived ones first |
| `sambl role create` / `edit` / `revert --version <n>` | the user | define a role (charter, `--subscribe`, `--batch-minutes`, `--idle-minutes`, `--model`, budgets; `edit --keep-awake on\|off`, `--refresh-at HH:MM`, `--refresh-tokens <n>`, `--refresh-turns <n>`, `--memory-dir auto\|off\|<path>`) or bring back a state version |
| `sambl role save [--file <f>]` | the role, the user | save the state file as the next version (refusals say why) |
| `sambl role claim --plan <run> [--role <id>]` | a role (asks the user), the user (at once) | plan ownership; `--role coordinator` gives a plan back |
| `sambl message send --to coordinator \| role:<slug> [--urgent] [--forward <id>]` | anyone | reach a role; `--urgent` skips the batch window |
| `sambl pane wake --pane pane-role-<slug>-<hash>` | the user | wake a role fresh now, even with nothing waiting; a keep-awake role that gave up or ran out of wakes starts again |
| `sambl decision record --kind rule\|priority\|promise\|decision --text '...' [--quote ...] [--source <brief\|message id>] [--run <id> \| --workspace <id>]` | any agent, the user | record what the user decided; sent to the Coordinator as `user_decision` |
| `sambl decision list [--since 7d] [--all]` | anyone | recorded decisions of the workspace, oldest first |
| `sambl release status [--repo <rel>] [--fetch]` | anyone (`--fetch` the user's only) | landed work not on `origin`, what a push runs, the checks |
| `sambl release propose [--repo <rel>]` | a role, the user | raise the release brief (Push / Not yet) for the user |
| `sambl release propose --repo <rel> --sha <sha> [...]` | the Coordinator, a release plan's orchestrator, the user | a release by SHA to the configured release branches (see "Production") |
| `sambl workspace prod set --repo <rel> --release-branch <b> [--order <n>]` / `--remove` | the user | a repo's release branch and push order |
| `sambl workspace prod check add --name <n> --command '...' --when read\|pre-push\|deploy\|post-push [--repo <rel>] [--timeout 5m] [--confirm-write]` / `remove --name <n>` | the user | named production commands |
| `sambl workspace prod show [--json]` | anyone | the config and each command's last run |
| `sambl prod check run <name>` | the user, roles, orchestrators | a named read check as a daemon job, output masked |
| `sambl prod log [--workspace <id>] [--json]` | anyone | production runs and pushes |
| `sambl brief answer <id> --action push` | the user | the only way anything is pushed |

### Troubleshooting roles and releases

- **The Coordinator is not awake.** `sambl role show --role coordinator`
  prints `Keep awake: on|off` and the last wake with its reason. It starts
  only once the daemon serves and only in a workspace with an unarchived
  plan or session (read again every 30 s, and at the pump's next look,
  within about 2 s, after a plan or session is created or (un)archived;
  plan run-297866); a `role-wake-failed` item means it failed 3 starts in a
  row or used all of today's `budget_wakes` (the item says which): `sambl
  pane wake --pane <its pane>` starts it now, `sambl role edit
  --budget-wakes <n>` raises the budget. A pane the user put to sleep
  stays asleep until a message or a wake.

- **A role does not wake.** Look at `sambl role show --role <id> --json`:
  `last_wake.at` plus `batch_minutes` is the earliest next wake for a
  message that is not urgent, so a message right after a wake waits up to
  the window (5 minutes by default); `--urgent` or a lower
  `--batch-minutes` wakes it sooner. Messages that wait show under the
  role in the sidebar and with `queued_for` = its pane in the snapshot's
  messages. A `role-wake-failed` item means the agent CLI did not start (the
  log says "role did not wake" with the error: a missing `claude`/`omp`,
  a model the CLI refuses, the roles folder not writable); its messages
  stay queued and went to the user in a `role-escalation` brief.
  Subscriptions only wake a role for the events they name: a Coordinator
  created before its defaults changed keeps its older list (`sambl role
  edit --role coordinator --subscribe plan-landed,...`). Daemon notices
  for an archived plan's panes are dropped, not routed. A message held by
  the loop guard (`role-loop` item, `held by the loop guard` in its
  `undeliverable`) never wakes anyone: send it again without `--forward`
  once the loop is broken.
- **A role awake but not answering.** Its pane is a normal agent pane:
  open it from the role page or Terminals. Messages typed into an awake
  role wait for its input box like any agent's (`input-held` after a
  minute).
- **A refused push.** The brief says why it was withdrawn, and the
  Coordinator got `release_push_failed`:
  - "the tips moved since the brief": the local base or `origin/<base>`
    is not what the brief showed (something landed, the user committed,
    or a fetch moved `origin/<base>`). Propose again (`sambl release
    propose`) and answer the new brief.
  - "only the user answers it": an agent or a role answered; only the
    user's own answer pushes, and a release brief never times out to a
    default.
  - "a release is pushed only by the user's Push answer ...": a raw
    `release-push` command was sent; raise a brief instead.
  - "git push origin <base> failed: ...": Git's own error (rejected as
    non-fast-forward because `origin` moved since the last fetch, no
    credentials without a prompt, the 3-minute limit). A
    `release-failed` brief for the user carries it; `sambl release
    status --fetch` shows where `origin` really is.
  - "nothing to release: ...": not ahead, behind `origin/<base>` (fetch
    and land or merge first), no `origin` remote, or (for a role) the
    user said Not yet to these tips.
- **End-to-end check.** `packages/ui/scripts/verify-roles-e2e.mjs`
  (isolated daemon on :4781, fake agents, a bare `origin`, about 2
  minutes; `SAMBL_E2E_BIN=<target dir>`, output in
  `docs/verification/roles-e2e/` or `VERIFY_OUT`) walks a landing, the
  Coordinator's wake, routing from an archived plan and a refused and an
  accepted Push.

## Clock, suspend and resume

Idle sleep, stall detection, wake readiness, held-text attention and the
trust watch measure time on the daemon clock (`packages/daemon/src/clock.rs`):
epoch milliseconds that advance with a monotonic clock, never run backwards
(a wall clock set back neither rewinds nor stalls timers) and step forward
when the wall clock runs more than 2 s ahead. While the daemon serves, its
wake pump reads the clock every half second, so a gap of 30 s or more
between two readings is a suspend and resume (or a daemon stuck that
long). The daemon logs "daemon clock jumped …" and its timers count from
the resume: after a night with the lid closed no worker is nudged as
stalled and no pane is put to sleep as idle until a full window passed
after the resume.

## Scratch

Scratch always has an owner, a known location, a visible size and an end of
life.

- **Where.** Every agent pane (worker, orchestrator, session, ad-hoc agent)
  gets `<worktree root>/sambl-scratch/<journal id>/<pane id>/`, exported as
  `SAMBL_SCRATCH_DIR`; subagents inherit it. It sits next to
  `sambl-worktrees/` and `sambl-plans/` on the worktree volume (never the
  roaming `%APPDATA%`), so the free-space check and the low-disk item see
  it. Briefs tell agents to put repo copies, extra build targets and
  investigation files there, never in `%TEMP%` itself, the repo or the
  worktree root, and workers list in `sambl worker done` anything they left
  outside it.
- **Marker.** Each scratch folder holds `.sambl-scratch` (owner, kind,
  created, pid, run, attempt). Test folders under `%TEMP%` carry one too
  (`sambl_natives::scratch::TempGuard`, `mark_test_dir`; e2e scripts
  `lib/e2e-isolation.mjs` `markE2eScratch`).
- **End of life.** The janitor runs with every worktree sweep (startup,
  worker completions, hourly). A pane's folder goes once the pane is closed,
  its plan archived, its session landed or discarded, or its worker attempt
  settled more than 2 h ago with no agent running; a sleeping pane keeps it.
  Under `%TEMP%` only `sambl-*` folders (and the per-process folders in
  `sambl-test-worktree-root`) with a test marker whose process is gone and
  that are at least 24 h old are removed. Unmarked `%TEMP%\sambl-*` folders
  are only reported (`sambl scratch list --temp`), never removed
  automatically.
- **Legacy cleanup.** Folders from before markers (stage-77644 counted
  6,008, among them worker cargo targets of 7-9 GiB) go only when the user
  runs `sambl scratch clean --temp --legacy [--older-than <days>]
  [--size-limit <s>] [--list] [--apply]`; it works without the daemon.
  The dry run lists and sizes, per kind, the top-level `%TEMP%` folders
  (and `sambl-test-worktree-root\<pid>` folders) that qualify: a known Sambl
  test or worker name (`sambl_natives::scratch::legacy::FAMILIES`, taken
  from the test code and scripts: `sambl-wt-*`, `sambl-it-*`,
  `sambl-pane-cli-*`, `sambl-orch-restart-*`, `sambl-cli-*`,
  `sambl-<n>-target`, `sambl-target-<n>`, `sambl-*-e2e*`,
  `sambl-<n>-chrome-*`, ...; a test name must hold a number, its pid), no
  marker (marked folders follow the janitor's rules), not a link, no
  number in the name that is a running process, nothing changed in its top
  three levels for `--older-than` days (default 2), no `.git` in it that is
  a registered worktree of a repository still existing outside these
  folders, and no link in the temp folder or in a folder that stays
  pointing into it. Sizes stop after `--size-limit` seconds (default 120)
  and are then marked partial. Whether a process has its working folder or
  a file open there is not checked beyond the pid and the age; a file in
  use fails that one removal, which is reported. `--apply` removes them
  through `remove_owned` with the `legacy-temp` proof, which re-checks every
  rule, logs each removal to `removals.log` and prints the freed bytes.
  Names like `sambl-worktrees`, `sambl-plans` (worktree roots from before
  they left `%TEMP%`), `sambl-scratch` or an agent's `sambl-inv-*` are never
  candidates.
- **Removal.** Everything goes through
  `sambl_natives::scratch::remove_owned`: below an allowed root only, the
  marker (or a journal record) must name the owner, never a drive root,
  the home, temp, data or `%LOCALAPPDATA%` folder or anything holding a
  workspace root or plan checkout, never a Git repository unless the marker
  says `test-repo`, links unlinked and never followed. Each removal is
  logged to the daemon log and to `<worktree root>/sambl-scratch/removals.log`.
- **Seeing it.** `sambl scratch list [--temp]` shows each folder's owner,
  size and fate; `sambl scratch clean [--owner <pane>] [--temp]` is a dry
  run of what the janitor would remove unless `--apply`. Settings → Scratch
  folders shows the per-owner sizes; the low-disk item lists the biggest.
- **Tests.** Every test folder under `%TEMP%` comes from
  `sambl_natives::scratch::TempGuard` (marked, removed on drop; see
  docs/testing.md). Unit-test daemons use `%TEMP%\sambl-test-worktree-root\<pid>`,
  marked per test process. E2E scripts that start a daemon call
  `assertIsolatedDaemonEnv`, which refuses a missing or live
  `SAMBL_WORKTREE_ROOT` / `SAMBL_DATA_DIR`.
