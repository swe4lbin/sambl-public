# ADR-007: Checks on a remote Linux host over SSH

Status: stages 1, 2, 3 and 4 implemented (plan "scaleway"), plus the
fallback policy (section 6a, 2026-10-14). Stage 4 closed
the two deviations of stage 1 below: a remote command's `VERIFY_OUT` is
copied back, and upkeep trims the box (section 3); it differs from this
design in: the maintenance thread trims hourly (not the `disk.rs` pass),
only while the daemon saw the host up and it is not powered off; a remote
checkout goes when the local checkout the host noted for it
(`<ws>/state/<key>/local`) no longer exists or after 14 days unused (also
the shared after-landing one); under 5 GiB free, whole remote checkouts go,
least recently used first (not their build caches); package cache files go
after 14 days unused at any free space; there is no `git gc` step (pushes
run `receive.autogc`); a `VERIFY_OUT` over 1 GiB is not copied at all (not
cut), and a cancelled command's is only removed; `sambl check-host` shows
the remote disk (`CheckHostPower::disk`).
Stage 3 made the
host machine-wide (section 1a, which replaces section 1's per-workspace
setting): every new workspace needed hand setup before.
Stage 2 differs from
section 7 in: `PowerOn::Auto` is the default (the user does not want a brief
for every power-on; `Ask` stays an option); a stage starting in the
workspace powers the box on too, and power-off also waits while a plan of a
workspace naming the host is running; `idle` returns the state it left the
server in; the state the user sees is off, starting, up, stopping or error
(`WorkspaceCheckHostPower`, the CLI's `check-host power` and the UI's
settings group); the CLI writes the token file itself (an RPC never carries
the token).
Stage 1 differs from this design in (the first two closed by stage 4):
remote `VERIFY_OUT` is not copied back; remote trim in upkeep is left for
later; with no power control an unreachable host falls back at
once (no boot wait); a check probes and syncs while it holds the slot it
started with; known_hosts files name the host by `HostKeyAlias=sambl-<host
id>`; and the testing section of a worker brief in a workspace with a host
tells workers to run builds and tests through `sambl check run`.
Date: 2026-10-12

## Context

Checks (`packages/daemon/src/checks.rs`) run a worker's `sambl check run`,
the daemon's "Verify plan" stage and the after-landing checks on this Windows
PC, one heavy job at a time (`GlobalSettings::max_heavy_jobs`, default 1),
each command in a memory-capped job. acme-booking's `ng test` and builds need
16-29 GB and take minutes, so acme-booking plans queue behind each other for the
one slot and load the PC that also runs every agent and the daemon (see the
daemon OOM history in `memory.rs`).

Goal: a workspace can name a rented Linux box (Scaleway). Its heavy check
commands run there over SSH, in slots of their own. Agents and the daemon
stay on this PC; only check commands run on the box. Windows-only commands
stay local. When the box is off or broken, checks still run, locally, and
say so.

What a check is does not change: the same `Check` record, the same
commands from the workspace's test-commands knowledge, the same log file,
time limit, cancel and `VERIFY_OUT`. Only where a step runs changes.

## Decision

### 1a. One check host for the machine (stage 3)

The host is `GlobalSettings::check_host: Option<CheckHost>`, set only with
`Command::SetCheckHost { host }` (`SettingsSet` keeps the stored one).
`CheckHost` keeps destination, port, pinned host key, base folder, slots,
memory cap, boot wait, identity file, `enabled` (off for every workspace)
and power; `local_commands` and `setup_commands` moved to the workspace.
Every workspace uses the host by default.
`WorkspaceSettings::check_host` is now the workspace's override,
`Option<WorkspaceCheckHost { enabled, local_commands, setup_commands }>`,
set with `WorkspaceSetCheckHost`: `enabled: false` runs every check of the
workspace here (a Windows-only workspace such as sambl itself), the lists
add commands that stay here and setup commands for the box. An override
that says nothing (`is_default`) is stored as `None`.
`WorkspaceSettings::active_check_host(&global)` is the one rule: the
machine's host while it is on, unless the workspace turned it off.

Slots and power are per host, so all workspaces share one pool and one
power state (`Pool::Host(host_id)`, the power book keyed by host id). Power
stays on while a plan runs in any workspace that uses the host. The
`check-host-key` and `check-host-power` attention items and the `Ask`
power-on brief are one each, not one per workspace.
`CheckHostTest`, `CheckHostKey` and `CheckHostPower` act on the machine's
host (no workspace); `WorkspaceCheckHostPower` stays only so the Power on
action of an older brief still works. The remote layout keeps a folder per
workspace (`<base>/<ws>/...`): mirrors and checkouts are still per
workspace, only the box is shared.

Migration: a journal from stages 1 and 2 holds the whole host inside a
workspace's settings. `WorkspaceCheckHost` reads that shape
(`StoredWorkspaceCheckHost`) and keeps the host in `legacy_host` (never in
the schema). When the daemon opens the journal
(`migrate_workspace_check_hosts`, before restart recovery), the first such
host becomes the machine's when it has none, with the old `enabled`; the
workspace keeps its local and setup commands as its override; old
per-workspace attention items are cleared. A second workspace naming
another host loses it (a startup problem says so). Every other workspace
then uses the host too: the user turns a Windows-only one off by hand
(decided 2026-10-12: plain migration).

Sambl stays a simple pipe: commands run on the box in a Linux shell as they
are. Workspaces are made Linux-friendly themselves; Sambl adds no command
translation or guessing. The testing section of a worker brief in a
workspace that uses the host says so in one sentence: commands must be
POSIX (no cmd syntax, no Windows paths).

CLI: `sambl check-host [set|key|test|pin|power|clear]` for the machine's
host; with `--root` or `--workspace` (and as `sambl workspace check-host`)
`show|on|off|set|clear` for the override (`set --local ... --clear-local
--setup ... --repo ... --on|--off`); `key`, `test`, `pin` and `power`
always act on the machine's host. UI: the "Remote check host" group is in
the global Settings; the workspace section shows on, off or override, with
the switch and the local commands.

Rejected: keeping a host per workspace with a "copy to all" action (every
new workspace still needs it); a global host without a workspace off switch
(sambl itself must stay local).

### 1. Settings: a check host per workspace (stages 1 and 2; replaced by 1a)

New field `WorkspaceSettings::check_host: Option<CheckHost>` in
`packages/wire/src/lib.rs`, set with a new command
`Command::WorkspaceSetCheckHost { workspace_id, host: Option<CheckHost> }`
(`None` removes it; emits `WorkspaceSettingsChanged`):

```rust
pub struct CheckHost {
    /// `user@address` (an IP, a DNS or Tailscale name). Not an ssh_config
    /// alias: the daemon reads no ssh config (`-F none`).
    pub destination: String,
    /// `None` = 22.
    pub port: Option<u16>,
    /// The pinned host key, one known_hosts key ("ssh-ed25519 AAAA...").
    /// Public. `None` = not pinned yet: nothing runs remotely.
    pub host_key: Option<String>,
    /// Absolute POSIX folder that holds everything Sambl keeps on the box,
    /// e.g. `/srv/sambl`.
    pub base_dir: String,
    /// Remote commands at once on this host. `None` = 1.
    pub slots: Option<u32>,
    /// Memory cap of each remote command in MiB. `None` = (box RAM - 1 GiB)
    /// / slots, read by the probe; 0 = none.
    pub memory_limit_mb: Option<u64>,
    /// Commands that always run on this PC: exact command text, or a
    /// pattern with `*` (`node scripts/verify-*-e2e.mjs`). Empty = every
    /// command of the workspace may run remotely.
    pub local_commands: Vec<String>,
    /// Setup command per repo on the box, when the workspace's own
    /// (`setup_commands`) is Windows-only. Same `RepoSetup` type.
    pub setup_commands: Vec<RepoSetup>,
    /// Seconds a check waits for an unreachable or booting host before
    /// its commands run here. `None` = 300.
    pub boot_wait_secs: Option<u32>,
    /// Private key file; `None` = the key Sambl generated for this host
    /// (section 8). A path only, never key material.
    pub identity_file: Option<String>,
    /// Off keeps the settings but runs every check here.
    pub enabled: bool,
    // Stage 2 adds: pub power: Option<PowerSettings> (section 7).
}
```

Default placement: with a host set and enabled, every command of the
workspace's checks runs remotely, except those matching `local_commands`.
The Verify step's merge always stays here (it is git on the plan
checkout). The host is identified by `host_id` = the first 12 hex of
SHA-256 over destination, port and base_dir; checks of two workspaces that
name the same host share its slots (section 5).

Per check, the worker can override: `sambl check run --where auto|local|remote`
(`auto` default; `local` keeps every step here; `remote` fails instead of
falling back, for trying a host out).

CLI: a new verb `sambl workspace check-host` in `packages/cli/src/main.rs`
(next to `sambl workspace setup`):

- `sambl workspace check-host [--workspace <id>]` shows the setting, the
  host's last probe and the key's public half;
- `... set --destination sambl@1.2.3.4 --base-dir /srv/sambl [--port N]
  [--slots N] [--memory-limit 12GiB] [--local '<cmd>']... [--boot-wait 5m]
  [--identity-file <path>] [--off|--on]`;
- `... key --generate` makes the host's key (section 8) and prints the
  `authorized_keys` line;
- `... test` probes the host now; with no pinned key it prints the offered
  key's SHA256 fingerprint and pins it only with
  `... pin --fingerprint SHA256:...`, which the user compares with the
  fingerprint the Scaleway console shows;
- `... clear` removes it.

`sambl workspace settings` lists the field as
`elsewhere("check_host", "sambl workspace check-host")`
(`packages/cli/src/settings.rs`).

UI: Settings, the workspace section (`WorkspaceBases` in
`packages/ui/src/SettingsModal.tsx`), gets a "Remote check host" group in a
new `packages/ui/src/CheckHostSettings.tsx`: destination, base folder,
slots, memory cap, local-only commands, on/off, "Test connection" with the
fingerprint to pin, and the public key to copy. `ChecksView.tsx` shows where
each step ran and the fallback reason.

Rejected:
- A global host in `GlobalSettings`: the caches, mirrors and opt-outs are
  per workspace, and the sambl workspace itself must stay local (its tests
  need Windows: ConPTY, jobs). (Stage 3 did it after all, section 1a:
  mirrors and opt-outs stay per workspace, and a workspace can turn the
  host off.)
- A per-plan host: plans of one workspace would each warm their own
  mirrors and `node_modules` on the box. Plans choose with `--where`.
- Guessing Windows-only commands (`.cmd`, `cmd /C`, backslashes): a wrong
  guess either breaks a check or silently loads the PC. The list is
  explicit; a command that fails remotely for Windows reasons is the cue
  to add it.
- The opt-out inside the test-commands knowledge entries: it would make
  knowledge proposals the way to change a machine setting, and plans see
  different knowledge versions.

### 2. Code sync: git over SSH into a mirror, a worktree per checkout

Layout on the box (`<base>` = `base_dir`, `<ws>` = a slug of the workspace
id plus 8 hex of its hash):

```
<base>/bin/sambl-remote-<sha8>.sh          the runner (section 4), by content hash
<base>/cache/                              shared package caches (section 3)
<base>/<ws>/mirrors/<repo-slug>.git        bare mirror per workspace repo
<base>/<ws>/checkouts/<checkout-key>/<repo rel>/   worktree of that mirror
<base>/<ws>/state/<checkout-key>/<repo-slug>.setup  last setup: command + lockfile key
<base>/<ws>/out/<instance>/<check-id>/<index>/      VERIFY_OUT, removed after copy back
```

`<repo-slug>` is the repo's relative path with `/` as `--` (`_root` for a
single-repo workspace). `<checkout-key>` names the local checkout: its last
folder name plus 8 hex of its path hash (`attempt-130841-1a2b3c4d`), so a
worker's checks reuse one remote checkout and its `node_modules`. All
after-landing checks of a workspace share `after-landing-<ws>`, since their
local checkouts are new each time.

Per check, before the first remote step, for each repo the check runs in
(on the check's own thread, outside the daemon lock):

1. Snapshot the local work tree without touching it. With a temporary index
   (`GIT_INDEX_FILE=<scratch>/<check>-<repo>.index`):
   `git read-tree HEAD`, `git add -A`, `git write-tree`, and if the tree
   differs from `HEAD^{tree}`,
   `git commit-tree <tree> -p HEAD -m "sambl <check>: work tree of <checkout>"`.
   `git update-ref refs/sambl/check-snapshots/<check>` keeps it from `gc`
   until the push is done, then is deleted. This carries modified, deleted,
   renamed and untracked-not-ignored files; it never touches the real
   index, HEAD, the branch, the reflog or a file. `git add` applies the
   repo's `.gitattributes` and `core.autocrlf`, so the box gets the
   normalized (LF) content Git would commit. A clean checkout pushes HEAD
   itself.
2. Push: `git push --force --no-verify ssh://<dest>:<port>/<base>/<ws>/mirrors/<repo-slug>.git <sha>:refs/sambl/checks/<instance>/<check>`,
   with `GIT_SSH_COMMAND` set to the daemon's ssh line (section 4). The
   mirror also keeps `refs/sambl/last/<checkout-key>` (the checkout's last
   pushed commit) and the plan's base tip, so later pushes send only new
   objects. The runner's `prepare` verb makes the bare mirror on first use.
3. Check out: the runner `git worktree add --detach`s the remote checkout
   the first time, else `git checkout --detach --force <sha>` then
   `git clean -ffd` (not `-x`: ignored `node_modules`, `.angular` and
   `target` stay warm). It deletes the per-check ref afterwards.

Multi-repo workspaces (acme-booking): each repo of the check
(`CheckCommand::repo`, the plan's `run.branches` or the attempt's
`checkout.repos`) has its own mirror, and its remote worktree sits at the
same relative path under `<checkout-key>/`, so cross-repo relative paths
(`../acme-booking-api`) work as they do locally. Files of a non-Git workspace root
that belong to no repo do not travel. Each step's `dir` maps to the remote
checkout by its path relative to the local checkout root, with `/`.

What does not travel: files Git ignores (`.env` files, generated sources a
test expects), Git LFS content, submodule contents. A command that needs
them is a `local_commands` entry, or the remote setup command makes them.

Two checks of the same local checkout never sync at once: the daemon keeps
a set of busy remote checkouts, and a second check waits for the first one's
remote steps (as it already waits for a slot).

Rejected:
- `rsync`/`scp` of the work tree: no rsync on Windows by default, it would
  copy `node_modules` and `target` across, and CRLF files arrive as CRLF.
- A patch (`git diff`) applied on the box: binary files, untracked files and
  apply failures; it still needs the base commit there.
- `git stash create`: leaves untracked files out, and the stash stack is
  shared with every worktree of the repo.
- A real temporary commit on the checkout's branch: it moves HEAD and the
  reflog under a worker that is editing.
- The box cloning from GitHub: unpushed commits (plan branches stay local)
  are not there, and the box would need GitHub credentials.
- The box pulling from this PC: the PC is not reachable from outside.
- SSHFS or SMB mounts: far too slow for `node_modules` and builds.

### 3. Dependencies on the box

A remote checkout lacks dependencies, and a Windows `node_modules` is no use
on Linux. So when a check places a step of repo R on the box, the daemon puts
R's setup step before it (`CheckStepKind::Setup`): `CheckHost::setup_commands`
for R, else `WorkspaceSettings::setup_commands` for R. A worker's attempt
check, which has no setup step locally, gets one too.

The step is skipped when nothing changed: the lockfile key of the pushed
commit (`git rev-parse <sha>:<lockfile>` for each name in
`worktrees::LOCKFILES`, joined like `worktrees::checkout_lockfile_key`)
and the command equal what `<ws>/state/<checkout-key>/<repo-slug>.setup`
holds. The runner writes that file only after the command exits 0. A skipped
step is a result `pass` with detail "dependencies unchanged since check-N",
so the log shows why nothing ran.

Caches: shared package caches live in `<base>/cache/` (the runner sets
`XDG_CACHE_HOME`, `npm_config_cache`, `npm_config_store_dir` for pnpm and
`YARN_CACHE_FOLDER` under it), so a new checkout installs from the box's
cache. Build caches (`node_modules`, `.angular`, `target`, ...) stay per
remote checkout, like local ones.

Trim, from the upkeep pass in `disk.rs`, only while the host is up (upkeep
never wakes the box), through the runner's `trim` verb:
- a remote checkout whose local checkout is gone (attempt settled and its
  worktree removed, plan landed or archived) is deleted with its state file,
  then `git worktree prune` in the mirror;
- build caches of an idle remote checkout go under the same rules and
  sizes as local ones (`cache_trim_mb`, `cache_trim_idle_hours`), with the
  cache folder names `disk.rs` already uses;
- below 5 GiB free on the base volume (the probe reports it): caches of
  the least recently used checkouts first, then whole idle checkouts, then
  files in `<base>/cache` unused for 14 days, then `git gc --auto` in the
  mirrors. Still below it: checks fall back to this PC (section 6) with
  "the remote disk has under 5 GiB free".

Everything on the box is a cache: a lost or new box costs one full push, one
install and cold build caches, nothing else.

Rejected: running the setup command before every remote check (`npm ci`
takes minutes and wipes `node_modules`); copying the Windows
`node_modules`; one shared `node_modules` per workspace (plans have
different lockfiles).

### 4. Execution

**SSH.** The daemon finds ssh at `SAMBL_SSH` (tests point it at the fake),
else `%SystemRoot%\System32\OpenSSH\ssh.exe` (in Windows 10 and 11), else
PATH. Every connection uses:

```
ssh -F none -T -o BatchMode=yes -o StrictHostKeyChecking=yes
    -o UserKnownHostsFile=<data dir>/check-hosts/<host-id>/known_hosts
    -o GlobalKnownHostsFile=none -o IdentitiesOnly=yes -o IdentityFile=<key>
    -o ForwardAgent=no -o ClearAllForwardings=yes -o ConnectTimeout=10
    -o ServerAliveInterval=15 -o ServerAliveCountMax=4 -p <port> <dest> <runner> <verb>
```

The `known_hosts` file is written from `CheckHost::host_key`; a changed host
key fails the connection (section 6). Git gets the same line as
`GIT_SSH_COMMAND`. `-F none` and no agent make the daemon independent of
`~/.ssh/config` (ControlMaster, ForwardAgent) and of what an ssh agent holds.

**The runner.** One POSIX sh script, `packages/daemon/src/check_host/runner.sh`,
embedded with `include_str!` and installed as `<base>/bin/sambl-remote-<sha8>.sh`
when the probe does not find it (by content hash, so daemons of two
versions never clash). Verbs: `probe` (runner present, git, systemd user
manager, RAM, free disk, the box's boot id; on macOS section 10), `prepare` (mirror, worktree,
checkout), `run`, `kill <unit>`, `reap <instance>`, `fetch-out`, `list`,
`trim`. The daemon passes nothing but fixed verbs and checked ids on
the ssh command line; the command text goes over stdin, so no quoting of
user commands through two shells.

**Memory cap.** `run` starts the command as
`systemd-run --user --scope --quiet --collect --unit=sambl-<instance>-<check>-<index> -p MemoryMax=<cap> -p MemorySwapMax=0 -p RuntimeMaxSec=<rest + 60> -- sh -c '<command>'`
in the mapped dir. The whole process tree is in that scope's cgroup: capped
together, killed together. Needs systemd with cgroup v2 and the user's
manager running without a login (`loginctl enable-linger <user>`); the probe
tries `systemd-run --user --scope -p MemoryMax=64M true` and reports the fix
when it fails. After the command exits, the runner reads the scope's
`memory.events` (`oom_kill`) and `memory.peak` and reports them, which the
daemon turns into `Check::memory_limit_hit` as it does for local caps.

**Environment.** Remote commands get none of the daemon's environment
(no `SAMBL_DAEMON_TOKEN`, no `SAMBL_*`, no provider token): only the box
user's login environment, `SAMBL_CHECK_ID`, `VERIFY_OUT`, the cache
variables of section 3 and the plan base variables. Commands run through
`sh -c`, not `cmd /C`.

**Plan base (added 2026-10-20).** A remote checkout has no branches, so a
change-only script cannot find its base there. Each `run` gets
`plan_base=<name> <sha> <rel>` lines: per repo `SAMBL_BASE_<REPO>` (the
repo's workspace-relative path upper-cased, other characters as `_`), and
`SAMBL_BASE` for a check with one repo or a command in one repo. The daemon
computes `<sha>` locally as the merge-base of the synced snapshot commit and
the plan's base branch (after landing: the base before the landing); being
an ancestor of the pushed commit, it is in the mirror. The runner exports
each only when `git cat-file -e <sha>^{commit}` succeeds in that repo's
remote checkout, else prints why it is unset. Local commands get the same
variables (`checks.rs`, `check_base.rs`).

**Output and exit code.** `run` writes the command's stdout and stderr,
merged, to its stdout; the daemon's step thread copies that pipe into the
check log as it arrives (header `$ <command>` / `# on <dest> in <dir>`), so
`sambl check log`, the progress lines and the last lines work as now. The
runner's own lines go to stderr with a `SAMBL-REMOTE ` prefix (`unit ...`,
`exit <code>`, `oom <n> peak <bytes>`); other stderr lines (ssh's own) go to
the log as `# ssh: ...`. The step's result is the `exit` line's code
("exited with code 3 on sambl@1.2.3.4"). No `exit` line and ssh exiting 255
means the connection broke: the step fails with "lost the connection to
<dest> after 4 min: <ssh's last line>", and the host is marked down for
later checks. It is not rerun here: the command may have had effects, and a
flaky link must show.

**Timeout, cancel, daemon exit.** The deadline counts as for local steps
(slot and boot waits excluded). On timeout or cancel the daemon runs
`kill <unit>` over a second connection (`systemctl --user kill -s KILL`,
the whole cgroup), then ends its local ssh. The daemon keeps the `run`
connection's stdin open as a lifeline: the runner's watchdog reads it and,
at EOF, kills the unit. So when the daemon dies, its kill-on-close job
(`ReapJob`) ends `ssh.exe`, the connection closes, and the remote tree goes
with it. Backstops: the scope's `RuntimeMaxSec`, sshd's
`ClientAliveInterval` (in the setup notes for the box), and on daemon start
`interrupt_checks` also runs `reap <instance>` once the host is up, stopping
any leftover `sambl-<instance>-*` unit.

**Step limits: no output, command limit (2026-11-30).** check-350892 hung
at Karma test 5542 of 10605 and held the shared host four more hours, until
the connection broke: the check's deadline is budget x over-budget multiple,
far too late for one stuck command. Each remote step has two limits of its
own (`check_host::watch::StepLimits`, carried on `CheckJob` and
`RemoteStep`):
- no output: any byte of the command's stdout, or of ssh's stderr that is
  not a `SAMBL-REMOTE` line, restarts a stopwatch; when it passes the limit
  the step is stopped with "no output for 20 min in <command>". Default
  20 min.
- command limit: the step ends at the earlier of the check's deadline and
  its start plus this limit, with "<command> ran past its N min limit" (the
  check's deadline keeps its own text). Default off. The `runtime` the
  runner enforces on the host is the time left until that earlier limit,
  plus a minute.

Both count this PC's awake time (`AwakeClock`, like the deadline), so a PC
that slept does not stop a command it could not watch. A stopped step takes
the deadline's kill path (`kill <unit>` over a second connection, the
lifeline dropped, the local ssh tree ended) and ends `Timeout`, which the UI
and the phone show as "Timed out", like a command stopped at the deadline.
For all three the log gets the command's last 20 lines as they were when it
was stopped (`# last output before it was stopped:`, escape sequences taken
out, a `\r` overwrites the line as a terminal does), and the step's detail
ends with "; last output: <its last non-empty line>", so `sambl check
status` and the phone name the hung test without the log. The commands after
it do not run, as after any failed step. The runner needs no change.

**Setting the step limits (2026-11-30, plan run-353164).** Both are testing
settings (`TestingSettings::no_output_minutes`, default 20, and
`command_limit_minutes`, default 0; 0 = off, at most 1440), layered
built-in -> Settings -> workspace -> plan like the budgets and shown with
their source by `sambl ... testing` and the testing settings screens.
`start_check` resolves them once per check from the plan's effective
testing into `CheckJob::limits`; a step's own (`CheckCommand::limits`) go
on top (`CheckJob::step_limits`, `StepLimits::with_own`), for remote and
local steps and Verify plan alike. Per command:
- a test-commands entry's command takes a leading `[sambl
  no-output=<minutes> command-limit=<minutes>]`; `place_commands` strips it
  once, so the shell, the runner, the log, the setup-state key and the
  placeholders only ever see the bare command. A bad annotation is refused
  when the entry is written (`TestCommands::normalized`), so the proposer
  sees it; one that still fails to parse at check time (written before the
  check existed) leaves the command out with the reason in `skipped`.
- `sambl check run --no-output-minutes/--command-limit-minutes` give its
  `--commands` their own (`CheckStart::limits`); an annotation on one of
  them beats the flags, and the flags without `--commands` are refused.
Precedence: the command's own > plan > workspace > Settings > built-in. The
check log's header names the limits and their sources (`# step limits: ...`)
and each command with its own; the stopped step's detail names the minutes.

Steps that run on this PC (`checks::run_step`) take the same two limits,
texts and log tail (a local step stopped at the check's deadline keeps its
plain "timed out after N min", as before). Their output used to go straight into the log file; it
now comes through pipes that copier threads write into the log, stamping the
same `Watch`. A stopped local step ends its job-object tree as at the
deadline. Whatever way the command ends, the tree is ended before the
copiers are joined, so a background child that inherited the pipes cannot
hold up a finished step; anything outside the tree that still holds them
after 10 s is left behind with a log line.

**VERIFY_OUT.** Remote `VERIFY_OUT` is `<ws>/out/<instance>/<check>/<index>`.
After the step, `fetch-out` streams it as tar to
`%SystemRoot%\System32\tar.exe -x` into the local `CheckJob::out_dir/<index>`
(at most 1 GiB, else the log says it was cut), then removes it remotely, so
screenshots and e2e results end up where local runs leave them.

**Checkout guard.** Remote steps cannot change the local checkout, so
`checkout_guard` snapshots and settles only around local steps. Files remote
commands changed in the remote checkout are named in `checkout_changes`
as "remote checkout, reset at the next sync".

Rejected:
- `ssh -tt` and SIGHUP for the kill: a pty mangles output (CRLF, colours,
  progress bars) and a half-open TCP connection never hangs up.
- `ulimit -v` / `prlimit --as` as the cap: V8 and Chrome reserve far more
  address space than they use, so tests fail for nothing; it caps each
  process, not the tree.
- Docker or Podman on the box: another daemon to run and update, and
  cgroups are what we need from it; systemd scopes give them directly.
- SSH multiplexing (ControlMaster): Windows OpenSSH does not support it.
  Each step opens its own connection, under a second, against commands of
  minutes.
- The user's own ssh config and agent: not reproducible, and agent
  forwarding would hand the box the user's keys.

### 5. Slots

`CheckRunner` gets one pool per place: `Pool::Local`, sized by
`max_heavy_jobs` as now, and `Pool::Host(host_id)`, sized by the host's
`slots` (the smallest of the workspaces naming it). Each pool has its own
`holding` and `waiting` queue and contended flag; today's fields become
the local pool's.

A check queues for the pool of its next step. Between two steps it keeps
its slot when the next step is in the same pool (and nobody waits, as
now); when the next step is in the other pool, it gives the slot up and
queues for the other one through the existing `give_turn`/`Gate` mechanism,
told which pool. So a check of remote builds plus one local-only e2e script
holds a remote slot, then a local one, never both, and remote checks never
wait for local ones. `waiting_for` names the pool: "the remote slot of
sambl@1.2.3.4 held by check-12 (...)".

The dispatch memory gate in `memory.rs` is unchanged: `running_any` keeps
counting only the local pool's holders, the checks that hold memory on this
PC. A remote step runs no capped job here: its local processes are `ssh`
and `git`, inside the daemon-wide budget job like everything else.

Rejected: remote checks inside `max_heavy_jobs` (they would wait for local
ones, the problem this solves); one slot pool per workspace on a shared box
(two workspaces would overload it).

### 6. Fallback

The daemon keeps each host's state in memory: `Unknown`, `Waking { since }`,
`Up { probe, at }`, `Down { reason, until }`. Before a check's first remote
step its thread needs the host `Up` with a probe under a minute old; else it
probes. A failed probe (connection refused or timed out) calls the power
provider's `ensure_up` (section 7) and moves to `Waking`, probing every 10 s
until `boot_wait_secs` after `since`. Checks arriving while it wakes wait
only the rest of that time, without holding a slot.

The remote steps of a check then run here (queued for the local pool as an
ordinary check) when:
- the host is still unreachable or booting past `boot_wait_secs`;
- the pinned host key does not match (also an attention item `check-host-key`
  on the workspace; the key is never re-pinned by the daemon);
- the probe fails (no systemd user manager, no git, runner cannot be
  installed);
- the remote disk is under 5 GiB free after trimming;
- the sync fails (push refused, checkout fails);
- the host is turned off, has no pinned key, or `Down` within its back-off
  (2 min, so a burst of checks does not each wait for a dead host).

A connection that breaks during a step fails that step (section 4); it does
not fall back. `--where remote` fails the check instead of falling back.

The record says where and why, in `packages/wire/src/checks.rs`:

```rust
pub struct Check {
    // ...
    /// Set when the workspace has a check host: where it ran, and why
    /// steps placed there ran here instead.
    pub remote: Option<CheckRemote>,
}
pub struct CheckRemote {
    /// `CheckHost::destination`, e.g. "sambl@51.15.1.2".
    pub host: String,
    /// "sambl@51.15.1.2 still booting after 5 min: ran here".
    pub fallback: Option<String>,
}
pub struct CheckStepResult {
    // ...
    /// Where it ran; `None` = this PC.
    pub host: Option<String>,
}
```

`CheckStarted` is journaled again when the placement changes, as it is for
`waiting_for`; the log, `sambl check status`, `summary_line`/`report`, the
worker's progress lines and the Checks view show it.

### 6a. Fallback policy: wait for the host (2026-10-14)

User decision 2026-10-14: a box with a fixed schedule (say, a host that is off
23:00-08:00, with no power control) must not push heavy checks onto this
14 GB PC. `CheckHost` gets two fields (old journals read as today):

```rust
/// What a check placed on the host does while the host cannot be used.
pub fallback: CheckHostFallback,        // Local (default) | Wait
/// With Wait: the highest testing level that still runs here at once.
pub local_up_to: Option<TestLevel>,     // None = hotfix
```

With `Wait`, a check waits (`CheckHost::waits_for(level)`) when it was
started with `--where auto` and its level is above `local_up_to`; Verify
plan and after-landing checks have no level and always wait (they are
heavy). Checks at or below `local_up_to`, `--where local`, commands of a
workspace's `local_commands` and workspaces that turn the host off run here
at once, as before; `--where remote` still fails at once (it is for trying a
host out).

How it waits (`checks::run_job`, on the check's thread): the check is
queued for the host's pool even when the host is known down (it holds a
remote slot while it waits, never the local heavy-job slot; a check whose
first commands run here gives the local slot up before it waits). When the
probe, the power-on or the sync fails, it does not fall back: it posts
`Check::host_wait { host, reason, down_since, probe_every_secs }` (and
`waiting_for` = "the check host <host> (<reason>)"), sleeps
`check_host::WAIT_POLL` (2 min), or less when another check finds the host
up, then probes again past the 2-minute back-off (`ensure_up(.., again)`).
Every failure waits, not only an unreachable host (a changed host key also
raises its `check-host-key` item): the point is to keep the PC free, and
the status names the reason. A host that is not set up (no pinned key, no
ssh program) is not waited for: it falls back as today. The time it waits
is no run time (it counts as `paused`, the log's last line says "plus N
waiting for the check host"); once the host answers it syncs and runs
there. A cancel ends it at once ("cancelled while waiting for the check
host"). Checks queued behind it in the host's pool name it: "the remote slot
of <host> held by check-N (...), which waits for the check host: <reason>".
With power control each probe also powers the box on (`Auto`) or asks
(`Ask`), as before.

CLI: `sambl check-host set --fallback local|wait [--local-up-to <level>]`;
`sambl check-host` shows the policy; `sambl check run` prints "queued:
waiting for the check host <host>: <reason>, down for N min; probing it
every 2 min" like other queue waits. UI: Settings > Remote check host >
"When the host is down" and "Still run here up to"; a waiting check in the
Checks view says "Waiting for the check host ..., down since 23:04".

Sambl stays a simple pipe: the policy is generic (a level threshold), with
no workspace-specific rule. Rejected: a per-workspace policy (one box, one
schedule); waiting only for unreachable hosts (a misconfigured box would
still load this PC overnight); a separate "waiting" pool outside the host's
slots (every waiting check would probe the host).

### 7. Power control

`packages/daemon/src/check_host/power.rs`:

```rust
pub(crate) enum PowerState { Running, Starting, Stopped, Stopping, Unknown(String) }

pub(crate) trait PowerControl: Send + Sync {
    /// Start the host if it is off. Returns at once; the caller probes.
    fn ensure_up(&self) -> Result<PowerState, String>;
    /// No check used the host for its idle time: power it down (or not);
    /// the state it left it in.
    fn idle(&self) -> Result<PowerState, String>;
    fn state(&self) -> Result<PowerState, String>;
}
```

Stage 1 ships `NoPower` (a host with no provider: `ensure_up` reports
"no power control: start it yourself", `idle` does nothing). Calls run
off the daemon lock: `ensure_up` on the check's thread, `idle` from upkeep
once the host's pool had no holder and no waiter for `idle_minutes`. A
check that arrives meanwhile cancels a pending idle; `idle` is never called
while a remote step runs.

Stage 2 adds `CheckHost::power: Option<PowerSettings>`:

```rust
pub struct PowerSettings {
    pub provider: PowerProvider,          // Scaleway { zone, server_id }
    pub power_on: PowerOn,                // Auto (default) | Ask
    pub idle_minutes: Option<u32>,        // None = 30; 0 = never power off
}
```

and `check_host/scaleway.rs` on the Instance API v1 with `ureq` (already a
daemon dependency): `GET /instance/v1/zones/{zone}/servers/{server_id}` for
the state, `POST .../servers/{server_id}/action` with `poweron` /
`poweroff`, header `X-Auth-Token`, base URL `https://api.scaleway.com`
unless `SAMBL_SCALEWAY_API_URL` points at the fake. It reads the state
before acting, so it never sends `poweron` to a server already running or
starting. It only
powers the configured server on and off: it never creates, deletes or
resizes servers or volumes. `PowerOn::Auto`, the default, is the user's
standing approval: the daemon powers the box on when a stage of a plan in
the workspace starts or a remote check is queued, with no brief.
`PowerOn::Ask`, chosen from the CLI or the UI, sends an approval brief to
the user ("Power on <server> for check-N of plan X?") whose wait counts
against `boot_wait_secs`; no answer means the check runs here. Power-off
waits for the idle time with no remote check queued or running there and no
running plan in a workspace naming the host. An API error makes the check
run here and raises one `check-host-power` attention item per workspace
until a call works again.

Verified on Scaleway's documentation ("How to power off your Instance",
2026-10-12): `poweroff` moves local volumes to a volume store, leaves
attached Block Storage volumes intact, bills only the volumes and a reserved
flexible IP while off, and keeps the flexible IP. So the box uses a Block
Storage volume and a flexible IP as its destination. Any real power action
during development needs an approval brief first (plan notes).

Rejected: provider CLIs (`scw`) as the interface (one more install, and
output parsing); Terraform or creating instances on demand (minutes of
provisioning per check, and spending decisions the daemon must not make);
powering off right after each check (boot time on every check).

### 8. Security

- **SSH key.** `sambl workspace check-host key --generate` runs
  `ssh-keygen -t ed25519 -N "" -C sambl-checks@<computer>` into
  `<data dir>/check-hosts/<host-id>/id_ed25519`, made readable by the user
  only with the DACL helper of `packages/natives/src/token.rs` (generalized
  to a `private_file` function), and prints the public line to add to the
  box's `authorized_keys` with `restrict` in front (no pty, no forwarding).
  Or `identity_file` names a key the user has. Settings, journal and logs
  hold the path, never the key.
- **Host key.** Pinned in the settings (public), written to the per-host
  `known_hosts`; the daemon never accepts a new key by itself (section 1,
  `pin`).
- **Scaleway token** (stage 2): `<data dir>/check-hosts/scaleway-token`,
  user-only like the key, else `SCW_SECRET_KEY` in the daemon's environment.
  Set with `sambl workspace check-host power --token-file <path>` or
  `--token-stdin`, never as an argument (process lists and shell history).
  The journal records only that a token is set. Use an IAM API key limited
  to the one project's instances.
- **Nothing secret in journal, logs or briefs.** ssh lines are logged with
  the key's path; Scaleway requests are logged without headers, and error
  bodies are scrubbed of the token. Check logs hold only command output, and
  remote commands get none of the daemon's environment (section 4).
- **The box.** Check commands are code from worker checkouts, as trusted
  as they are here. The box user has no sudo, the box holds no secrets
  (no production credentials ever go there), and losing it loses
  only caches.
- **Limit.** Agents run as the same Windows user and could read the key and
  token files, as they could `daemon-token`. The key reaches only the box's
  unprivileged user, and the token only power actions on one project's
  instances.

Rejected: Windows Credential Manager (DPAPI) for the key: `ssh.exe` needs a
file. It stays an option for the token later.

### 9. Test strategy

- **Fake ssh** (`packages/test-fakes/src/fake_ssh.rs`, built by `build.rs`
  next to the fake agents as `ssh.exe`, `sambl_test_fakes::fake_ssh()`;
  `isolate()` sets `SAMBL_SSH` to it, and in test mode the daemon refuses an
  ssh without the fake marker, like the agent guard). It requires and
  records the options (`BatchMode=yes`, `StrictHostKeyChecking=yes`, the
  `known_hosts` and key paths), maps the destination's host to a folder
  under `SAMBL_FAKE_REMOTE_ROOT` and remote absolute paths into it, and
  runs the remote command locally with `sh` (Git for Windows' `sh.exe` on
  Windows). So the real runner script runs in the tests, and git push over
  `GIT_SSH_COMMAND` reaches a local `git-receive-pack`. Fake `systemd-run`
  and `systemctl` scripts on the fake remote's PATH record the properties
  (`MemoryMax`), run the command in its own process group and kill it by
  unit. Marker files in the host folder: `unreachable`, `boot-after-probes-N`,
  `host-key` (the offered key), `drop-after-bytes-N`, `no-systemd-user`,
  `oom` and `disk-free-mb-N`.
- **Fake provider API** (`packages/test-fakes/src/fake_scaleway.rs`, stage 2): a
  std `TcpListener` HTTP server on a free port serving the two endpoints, a
  state machine (stopped, starting, running after N reads) that removes the
  fake host's `unreachable` marker once running, and a request record that
  asserts the token header without storing it. The daemon reaches it through
  `SAMBL_SCALEWAY_API_URL`; in test mode it refuses `api.scaleway.com`.
- **Daemon tests** (`packages/daemon/src/check_host_tests.rs`, more in
  `checks_tests.rs`): the snapshot leaves index bytes, HEAD, the reflog and
  `git status --porcelain=v2` unchanged (modified, deleted, renamed,
  untracked and CRLF files) and the remote checkout equals the work tree;
  multi-repo placement by relative path; the setup step runs once, then
  skips until a lockfile changes; a `local_commands` step runs here within a
  remote check; a remote check starts while a local check holds the only
  heavy-job slot; a second remote check waits with `waiting_for` naming the
  remote slot; fallback with the reason in `Check::remote` for an
  unreachable host, a boot past the limit (test clock), a changed host key
  (plus its attention item) and a full remote disk; timeout and cancel kill
  the remote tree; `stop_all` plus the ended ssh kill it through the
  lifeline; `oom` becomes `memory_limit_hit`; `VERIFY_OUT` files land in
  the local out dir; exit codes; and a test that a known key and token
  value appear in no journal file, check log, daemon log or snapshot.
  Stage 2: `ensure_up` on a stopped server, `Ask` sends the brief, idle
  power-off after `idle_minutes`, never during a step.
- **Wire/CLI/UI**: `sambl-wire` schema check after regenerating
  (`emit_schema`, `gen-wire.mjs`); CLI parsing of `sambl workspace
  check-host`; vitest for `CheckHostSettings.tsx` and the Checks view's
  host and fallback line; an e2e `packages/ui/scripts/verify-check-host-e2e.mjs`
  on an isolated daemon with the fake ssh (stage 2 adds the fake provider).
- **A real box** only by hand, after an approval brief (it spends credit):
  an `#[ignore]` test reading `SAMBL_REAL_CHECK_HOST`.
- **macOS** (section 10): the `darwin` marker makes the fake host's own
  `uname`, `ps` and `sysctl` (shims on its PATH) answer as a Mac does; the
  runner trusts no override, it only asks those tools. Process groups are
  real (Git for Windows' sh and perl start them, `kill -KILL -<pgid>` kills
  them); RSS is not: Git for Windows' ps has no `-o`, so the fake ps lists
  the real pids and groups and gives each process the host's `rss-kb`
  (default 1000). Tests: the probe passes without systemd and reports the
  case sensitivity (NTFS: insensitive); a check streams its output and exit
  code; `kill`, the lifeline's EOF, the runner's time limit and `reap` kill
  the group, a child of the command too (it stops writing a ticks file), and
  a `kill` before the start keeps the command from starting; `rss-kb` over
  the cap kills the group and the check shows `memory_limit_hit`; a cancel
  sends `kill`.

### 10. macOS hosts (2026-11-24)

A Mac (the Mac mini: Apple M4, 16 GB, macOS 15) can be the check host. It
has no systemd, no cgroups, no `setsid` binary and no Docker, and its
`/bin/sh` is bash 3.2, so the runner takes a second path when `uname -s`
says `Darwin`. Every other system keeps the systemd path of section 4,
unchanged; the daemon's side is the same for both (verbs, unit names, the
`SAMBL-REMOTE` lines, its own deadline).

**Process group.** `run` starts the command as the leader of a new session
(`perl -MPOSIX -e 'POSIX::setsid(); exec ...'`; macOS ships `/usr/bin/perl`;
without perl, the shell's job control, `set -m`), so it and every child it
forks share one process group whose id is the leader's pid. The runner
writes it to `<base>/units/<unit>.pgid`: that maps the daemon's unit name to
the group for `kill <unit>` and `reap <instance>` (every
`sambl-<instance>-*.pgid`). Killing a unit is `kill -KILL -<pgid>`, then each
process `ps` still lists in the group. A `kill` writes `<unit>.killed`
first; `run` looks for it after writing `.pgid`, so a kill that arrives
before the command started still stops it. The lifeline (section 4) works as
on Linux and kills the group at EOF. When the command exits, what it left
running in its group is killed at once (a Linux scope keeps it until
`RuntimeMaxSec`).

**Time limit.** A guard process of the runner enforces `runtime` (the
daemon's rest + 60 s, as `RuntimeMaxSec`): past it, it kills the group and
the runner says `SAMBL-REMOTE error the time limit of N s on the host was
reached`. The daemon's own deadline is unchanged and usually fires first.

**Soft memory cap.** The same guard samples the group once a second with one
`ps -A -o pgid=,rss=`, sums the RSS of the group's processes, keeps the
peak, and above `mem` MiB kills the group. The runner then prints the same
`SAMBL-REMOTE oom <processes killed> peak <bytes>` line as Linux, plus
`SAMBL-REMOTE cap soft-rss`, so the daemon sets `Check::memory_limit_hit`
("2 process(es) of `ng test` were killed at the 7.5 GiB memory cap on
albin@mac (peak 8.1 GiB; the soft macOS cap: the RSS of its process group,
sampled each second)") and the step "was killed at its soft memory cap".
Its limits, unlike a cgroup:
- the sampling gap: a process can grow past the cap for up to a second (and
  a fork bomb or a fast allocation can make the Mac swap before it is seen);
- a process that leaves the group (`setsid`, a daemonizing tool, a launchd
  job) escapes the cap and the kill;
- swap cannot be disabled per process (Linux sets `MemorySwapMax=0`): macOS
  compresses and swaps instead of failing, so a command over the Mac's RAM
  slows down rather than dying until the guard sees it; RSS also leaves out
  compressed memory.
The guard outlives a runner that died with its connection, and removes the
`.pgid` file once the group is empty, so no later `kill` or `reap` can hit a
reused group id.

**Probe.** On a Mac it reports `os=darwin`, git, `ps=ok` (BSD `ps -A -o
pgid=,rss=` works), `group=setsid|job-control` (a `sleep` started in a group
of its own really got one), `mem_mb` from `sysctl hw.memsize`, `free_mb`
(`df -Pk`), `case_sensitive=yes|no` for the base folder (a file created in
lower case, looked up in upper case) and the boot time as `boot_id`. It does
not ask for systemd. `Probe::problem` names everything missing with its fix
(`brew install git`, or `xcode-select --install`; a working ps; perl or job
control). A case-insensitive base folder is no error but a warning in
`sambl check-host test` and the settings page: checks there miss file-name
case errors (`import './Foo'` for `foo.ts`) that Linux and Netlify catch.
`check-host test` prints the host OS and, on a Mac, the mode (process group,
soft RSS cap, swap not disabled per process), the case sensitivity and what
is missing (`CheckHostProbe::os`, `case_sensitive`, `missing`).

**Other macOS differences in the runner.** A login over ssh gets
`/usr/bin:/bin:/usr/sbin:/sbin`, so on Darwin the runner puts
`/opt/homebrew/bin` and `/usr/local/bin` first (Homebrew's git and node);
`list` falls back to BSD `stat -f %m`; `fetch-out` sets `COPYFILE_DISABLE=1`
so macOS's tar adds no `._*` files. Everything else (`df -Pk`, `find`,
`sed`, `date +%s`, bash 3.2) behaves the same; the real-Mac smoke test of
this stage ran probe, run, kill, the cap, the time limit, the lifeline, reap,
list and trim by hand over `ssh` as the daemon calls them.

**Host environment.** A Linux box gives every ssh login `/etc/environment`
(the AWS box sets `CHROME_BIN` and `NODE_OPTIONS` there); macOS reads no
such file. So the runner, on every system, sources `<base>/env.sh` when it
exists, before it reads the request: a file kept by hand on the host, for
example `export PATH=/opt/homebrew/opt/node@24/bin:$PATH` to give checks
another node than the Mac's default. Its output is dropped, an unset
variable in it is no error, and a file `sh -n` rejects is left out with a
`SAMBL-REMOTE error` line in the check log (sourcing it would end the
runner).

**Peak memory in the log.** Every remote command's log ends with `# remote:
peak memory <size> of <cap> on <host>` (the cgroup's `memory.peak` on Linux,
the guard's peak group RSS on a Mac), so a passing check shows how close it
came to the cap, not only a capped one.

**The first real run (2026-11-25, plan run-328909).** Booking's full check
(check-181246's commands) on the Mac mini, through an isolated daemon:
- With the AWS box's settings (3 slots, auto cap) the cap is (16 - 1) / 3 =
  5 GiB, and `ng build --configuration production` was killed at it after
  1 min 8 s. Peaks with a 15 GiB cap (1 slot): production build 6.1-7.2 GiB
  (group RSS: the node process with a 6 GiB heap plus esbuild), Karma specs
  7.1 GiB, `npm test` of acme-web 2.7 GiB. A 16 GB Mac takes 1 slot with the
  auto cap (or 2 with `--memory-limit 7.5GiB`, at the risk of swapping when
  two builds meet).
- Node 23 (Homebrew's `node` there) registers `require.extensions['.ts']`
  for its type stripping, so a project hook that installs only `if
  (!require.extensions['.ts'])` (acme-booking's `agent-coverage-report.cjs`)
  never runs and extensionless imports fail; Node 22 and 24 have no such
  entry. Checks on the Mac use `brew install node@24` (keg-only, the Mac's
  default node unchanged) through `env.sh`.
- Node's default heap on a 16 GB Mac is about 4 GB: booking's `ng test
  --configuration slow` died with "JavaScript heap out of memory" after
  25 s. The AWS box has `NODE_OPTIONS=--max-old-space-size=6144` in
  `/etc/environment`; the Mac gets it from `env.sh`.
- `os.tmpdir()` is `/var/folders/...`, but `process.cwd()` after a `chdir`
  there says `/private/var/folders/...`: code comparing the two paths
  fails on a Mac only (acme-web's cron marker test).

**Setting up a Mac host** (by hand; nothing in Sambl does it):
1. A case-sensitive APFS volume for the base folder, in the existing
   container (no repartitioning): `diskutil apfs list` shows the container
   (for example `disk3`), then `diskutil apfs addVolume disk3
   "Case-sensitive APFS" sambl-checks`; it mounts at `/Volumes/sambl-checks`,
   the host's base folder (`sambl check-host set --base-dir
   /Volumes/sambl-checks`).
2. Remote Login on (System Settings, General, Sharing, Remote Login), for
   the user that runs checks only.
3. The daemon's key in that user's `~/.ssh/authorized_keys` with `restrict`
   (`sambl check-host key` prints the line).
4. Homebrew, then `brew install git node` (and pnpm or yarn as the
   workspace needs); Chrome for Karma: `brew install --cask google-chrome`.
   When the workspace needs another node than Homebrew's current one (an
   LTS like the Linux box's): `brew install node@24` and `<base>/env.sh`
   with `export PATH=/opt/homebrew/opt/node@24/bin:$PATH`; put what the
   Linux box has in `/etc/environment` there too (booking:
   `export NODE_OPTIONS=--max-old-space-size=6144`). Turn Spotlight
   off on the volume: `sudo mdutil -i off /Volumes/sambl-checks`.
5. Energy settings so it does not sleep while it is the check host: System
   Settings, Energy, "Prevent automatic sleeping when the display is off"
   on (or `sudo pmset -a sleep 0 disksleep 0`), and "Start up automatically
   after a power failure".
6. `sambl check-host test`: OS macOS, case-sensitive base folder, nothing
   missing. Power control (section 7) does not apply: the Mac stays on.

Rejected:
- Docker Desktop or a Linux VM on the Mac for cgroups: another daemon and
  several GB of RAM taken from the 16 GB, for checks that run fine natively.
- `ulimit -v` / `launchctl limit`: per process and on address space, as on
  Linux (section 4); macOS ignores `RLIMIT_RSS`.
- A `setsid` binary: macOS has none; perl's `POSIX::setsid` comes with the
  system.
- An environment override for the OS in the runner (to test it): production
  must not trust one; the fake host's own `uname` says Darwin instead.

## Implementation stages and the files they change

**Stage 1: remote checks over SSH** (sections 1-6, 8 without the token, 9
without the provider):
- `packages/wire/src/lib.rs`: `CheckHost`, `WorkspaceSettings::check_host`,
  `Command::WorkspaceSetCheckHost`, a probe command and its reply, the
  `check-host-key` attention kind.
- `packages/wire/src/checks.rs`: `Check::remote`, `CheckRemote`,
  `CheckStepResult::host`.
- `packages/wire/schema/`, `packages/ui/src/wire/`: regenerated.
- `packages/daemon/src/check_host/` (new): `mod.rs` (host state, probe,
  placement, remote step), `ssh.rs` (ssh path and argument line),
  `sync.rs` (snapshot commit, push, remote checkout, setup skip),
  `runner.sh`, `power.rs` (`PowerControl`, `NoPower`).
- `packages/daemon/src/checks.rs`: per-step placement, pools in
  `CheckRunner`, `give_turn` across pools, remote `run_step`, fallback,
  `VERIFY_OUT` copy back, remote reap in `interrupt_checks`, `remote` in
  the record, `summary_line` and `report`.
- `packages/daemon/src/worktrees.rs`: `snapshot_commit`, the lockfile key
  of a commit (`LOCKFILES` shared with it).
- `packages/daemon/src/disk.rs`: remote trim in upkeep.
- `packages/daemon/src/lib.rs`: the module, host states on `Daemon`,
  dispatch of the new commands; `http.rs`: the probe runs outside the lock.
- `packages/natives/src/token.rs`: `private_file` for the key.
- `packages/cli/src/main.rs`: `sambl workspace check-host`,
  `sambl check run --where`; `packages/cli/src/settings.rs`: the
  `elsewhere` line.
- `packages/ui/src/CheckHostSettings.tsx` (new), `SettingsModal.tsx`,
  `ChecksView.tsx`, the store action.
- `packages/test-fakes/build.rs`, `src/lib.rs`, `src/fake_ssh.rs`,
  `src/fake_remote/` (systemd-run and systemctl scripts).
- `packages/daemon/src/check_host_tests.rs`, `checks_tests.rs`,
  `packages/ui/scripts/verify-check-host-e2e.mjs`.
- `docs/daemon-ops.md` ("Remote check host": box setup, `enable-linger`,
  `ClientAliveInterval`, `restrict`), `docs/testing.md` (the fake ssh).
- `memory.rs` is not changed.

**Stage 2: power control with Scaleway** (section 7, the token in 8, the
fake provider in 9):
- `packages/wire/src/lib.rs`: `PowerSettings`, `PowerProvider`, `PowerOn`,
  the token-set flag, the command that sets them.
- `packages/daemon/src/check_host/power.rs`: provider choice, idle timer;
  `check_host/scaleway.rs` (new); `check_host/mod.rs`: `Ask` brief in the
  wake path; `briefs.rs` or `brief_daemon.rs` for the approval brief;
  `disk.rs` or `upkeep.rs` for the idle hook.
- `packages/natives/src/token.rs`: the token file.
- `packages/cli/src/main.rs`: `sambl workspace check-host power ...`.
- `packages/ui/src/CheckHostSettings.tsx`: the power fields.
- `packages/test-fakes/src/fake_scaleway.rs`, tests in
  `check_host_tests.rs`, the e2e script with the fake provider.
- `docs/daemon-ops.md`: Scaleway setup (volume type, flexible IP, IAM key).

**Stage 3: one check host for the machine** (section 1a):
- `packages/wire/src/lib.rs`: `GlobalSettings::check_host`,
  `WorkspaceCheckHost` (reads the old shape), `active_check_host`,
  `SetCheckHost`, `CheckHostTest`/`Key`/`Power`; `GlobalSettings` is no
  longer `Copy`.
- `packages/daemon/src/check_host/mod.rs`: `check_host_target` resolves the
  machine's host, `set_check_host`, `set_workspace_check_host`,
  `migrate_workspace_check_hosts` (called from `Daemon::open`);
  `power_daemon.rs`: one powered host, kept on by plans of every workspace
  that uses it; `checks.rs`: the workspace's local and setup commands;
  `testing_brief.rs`: the POSIX sentence.
- `packages/cli/src/check_host.rs` (moved out of `main.rs`): `sambl
  check-host` and `sambl workspace check-host`.
- `packages/ui/src/CheckHostSettings.tsx`: `CheckHostSettings` (global) and
  `WorkspaceCheckHostSettings`.

**Stage 4: VERIFY_OUT copy back and remote trim** (sections 3 and 4):
- `packages/daemon/src/check_host/runner.sh`: `fetch-out`, `list`, `trim`;
  `checkout` notes the local checkout; `run` keeps `VERIFY_OUT`.
- `packages/daemon/src/check_host/out.rs` (new): the copy back after each
  remote step, into the step's local `VERIFY_OUT` with Windows' `tar.exe`.
- `packages/daemon/src/check_host/trim.rs` (new): what goes, the trim job,
  `Daemon::check_host_trim`; `http.rs`: the maintenance thread runs it off
  the lock; `mod.rs`: the disk per host, `try_claim`.
- `packages/wire/src/lib.rs`: `CheckHostDisk`, `CheckHostPower::disk`;
  `packages/cli/src/check_host.rs`: the `remote disk` line.
- Tests in `check_host_tests.rs` and `check_host/trim.rs`.

## Consequences

- acme-booking checks stop queuing behind each other on this PC's one slot and
  stop loading it; the box's slots and memory cap decide their pace.
- Remote checks add a sync per check (a push of new objects and a checkout,
  seconds) and the first check of a checkout pays a full install.
- Check results now depend on a second OS: a command that passes here can
  fail on Linux (paths, line endings, case-sensitive file names). That is
  the opt-out's job, and the record says where every step ran.
- Ignored files, LFS and submodules do not travel (section 2).
- The box is cache only: it can be rebuilt or replaced without losing
  anything but time.
