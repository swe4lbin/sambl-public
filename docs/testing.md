# Testing

## Tests never run real agents

No test may launch a real agent CLI (`omp`, `claude`, `codex`). A real agent
costs tokens and about 800 MB of memory, and nothing stops it when the test
ends. On 2026-09-28 one `cargo test --workspace` left nine `omp --model
default` workers running under the test binary: a daemon unit test added a
stage to an auto-start plan, and dispatch launched the user's own `omp`.

Live checks with a real agent belong in the E2E scripts under
`packages/ui/scripts/` that say so (for example
`verify-session-fixes-e2e.mjs`), run by hand against their own daemon, never
in `cargo test`.

## How the daemon enforces it

Daemon test mode (`packages/daemon/src/test_mode.rs`) is on:

- in the daemon crate's unit tests (`cfg(test)`),
- in every cargo test binary (an executable in `target/<profile>/deps`),
- after `sambl_daemon::test_mode::enable(dir)`,
- in a `sambld` started with `SAMBL_TEST_MODE=1`.

While it is on:

1. **Fakes.** A profile that names an agent CLI by its bare name (`omp`,
   `claude`, `codex`) launches the fake of that name instead: the first
   `omp.exe`/`claude.exe`/`codex.exe` found in the fake folders
   (`SAMBL_TEST_FAKE_DIR`, PATH syntax, plus the folders passed to
   `enable`, plus `sambl_test_fakes::fake_bin_dir()` in unit tests). The
   profile, argv and journal still say `omp` or `claude`, so the tests cover
   the real launch logic. The fake (`packages/test-fakes/src/fake_agent.rs`)
   prints `sambl fake <name>: <n> args [...]`, echoes each stdin line as
   `fake <name> got: <line>`, exits when stdin closes, and exits on its own
   after `SAMBL_FAKE_AGENT_SECS` (default 600). When its working folder holds
   `sambl-fake-trust.txt` (`yes` or `no`, the preselected answer, plus
   `split` to print it in pieces), it first draws Claude Code's folder trust
   prompt, reads keys raw, and logs each key to `sambl-fake-trust-keys.txt`
   (`packages/daemon/src/trust_tests.rs`). `--alloc-mb <n>` commits and
   touches n MiB, prints `sambl fake alloc: <n> MB ok` or `sambl fake alloc:
   refused after <m> MB`, and exits 0 or 3: the runaway command of the pane
   memory-limit tests (`packages/daemon/src/memory_tests.rs`).
2. **Guard.** `spawn_session` resolves the program it is about to launch
   (PATH and PATHEXT as the child sees them), and for a shell (`cmd`,
   `powershell`, `sh`, ...) the program of each command in its command
   line. It panics when one of them is an `omp`, `claude` or `codex` that
   is not a test fake, wherever it lies (the temp dir is no exception), or
   when the launch names an agent CLI's npm package
   (`@anthropic-ai/claude-code`, `@openai/codex`). A test fake is a file
   holding `sambl_test_fakes::FAKE_AGENT_MARKER`. The panic names the
   test (`SAMBL_TEST_NAME`, else the thread name):
   ``sambl test guard: test `<name>` tried to launch the real agent CLI <path> ... Tests must never run real agents``.
   A test that needs an `omp` at a path of its own copies the fake there
   with `sambl_test_fakes::copy_fake_agent("omp", dir)`; a unix shell
   script standing in for one carries the marker in a comment. Never copy
   `cmd.exe` as `omp.exe` (the guard refuses it): orchestrator and agent
   panes get their context prompt as an argument, longer than cmd's
   8191-character command line, so the copy exits 1 with "The command line
   is too long." (unreadable on a non-English Windows, where the copy has
   no message resources beside it).
3. **Reaping.** Every process the daemon launches joins a kill-on-close job
   (`sambl_natives::job::ReapJob`; process groups on unix). Dropping the
   daemon kills them all and fails the test if any survives. If the test
   binary itself dies, Windows closes the job and kills them anyway.
4. **Isolation.** Panes of a test daemon call back to
   `http://127.0.0.1:1` (nothing listens there) until it serves HTTP,
   never the live daemon's `127.0.0.1:4499`. A test daemon reads a scratch
   Claude config (never `~/.claude/projects`), and its worktree root is
   never `%LOCALAPPDATA%\Sambl\worktrees`: unit tests use
   `%TEMP%\sambl-test-worktree-root\<pid>` (marked), integration tests and test `sambld`s
   `SAMBL_WORKTREE_ROOT` (set by `isolate`) or such a folder. Panes get
   the `sambl` CLI built into the test's own target dir and never one from
   PATH (that may be stale, or the live daemon's); the two daemon tests
   whose panes run `sambl`
   (`worker_shell_still_finds_cli_and_inherits_attempt_identity`,
   `orchestrator_shell_can_target_another_plan_by_run_id`) fail with
   "this test runs the sambl CLI" until it is built (`cargo build -p
   sambl-cli`; a workspace test run builds it).

## Writing tests

- Daemon unit tests: `Daemon::in_memory()` and `Daemon::open(..)` are
  already in test mode. Give agent profiles bare names (`omp`, `claude`) and
  you get the fake; a test that needs a shell uses `cmd`/`sh` directly.
- Integration tests that run a `Daemon` in-process (`packages/*/tests`)
  call `sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir())`
  before creating it.
- Tests that start `sambl` or `sambld` as a child use
  `sambl_test_fakes::command(..)` or `sambl_test_fakes::isolate(&mut cmd)`,
  which sets `SAMBL_TEST_MODE`, `SAMBL_TEST_FAKE_DIR`, `SAMBL_TEST_NAME`,
  `SAMBL_CLAUDE_BIN`, puts the fakes first on PATH, gives the child a
  `SAMBL_DATA_DIR` and `SAMBL_WORKTREE_ROOT` of the test's own
  (`sambl_test_fakes::scratch_dir()`, under the cargo target dir), a
  `SAMBL_AUTOSTART_KEY` under `HKEY_CURRENT_USER\Software\SamblTest` (so
  `sambl daemon autostart` never writes the real sign-in list), and
  removes a worker pane's variables (`SAMBL_DAEMON_URL`,
  `SAMBL_DAEMON_TOKEN`, `SAMBL_RUN_ID`, ...; `sambl_test_fakes::PANE_ENV`). Variables the test sets on the
  command itself win. Before 2026-09-26 `cmd_roundtrip.rs` kept an
  inherited `SAMBL_DAEMON_URL`, so runs from a worker pane put 26
  "integration-run" and "sambl-it @ ..." plans into the live journal.
- A test `sambld serve-http` wants the API token of its data dir
  (`<SAMBL_DATA_DIR>\daemon-token`, docs/daemon-ops.md "Security model"):
  a `sambl` with the same `SAMBL_DATA_DIR` finds it; raw HTTP clients and
  e2e scripts read the file (`packages/ui/scripts/lib/daemon-auth.mjs`) and
  send `Authorization: Bearer`, or `token=` in a page URL. A script that
  serves the UI on a port of its own gives the daemon that origin in
  `SAMBL_ALLOWED_ORIGINS`. In-process daemons (`http::serve_on`) need no
  token unless the test sets one with `Daemon::set_api_token`.
- A test that needs `sambld` takes `sambl_test_fakes::sambld()`: it builds
  it into the test's target dir once per test binary (a no-op when fresh),
  so no test skips or runs a stale one.
- A test that starts a daemon on a port of its own takes
  `sambl_test_fakes::free_port()` (20000..32000, outside the OS's
  ephemeral ranges) or keeps the bound listener and hands it over
  (`http::serve_on`); never bind port 0 and release it.
- Every test folder goes through `sambl_natives::scratch::TempGuard`:
  `TempGuard::new("tag")` makes `%TEMP%\sambl-tag-<pid>` (`unique` adds a
  counter: use it in helpers several tests call, since tests of one binary
  share the pid; `repo` when the folder itself becomes a Git repository).
  It holds a `.sambl-scratch` test marker and is removed on drop, so keep
  the guard alive as long as anything uses the folder (declare it before a
  daemon or child process). If the test dies first, the daemon's janitor
  removes it once the process is gone and a day passed. Files (journal
  `.db`s) go inside a guard folder, never loose in `%TEMP%`. Never
  `remove_dir_all` a guard's folder and recreate it: that drops the
  marker. E2E scripts create theirs with `markE2eScratch`
  (`packages/ui/scripts/lib/e2e-isolation.mjs`). An unmarked folder is
  never removed automatically (docs/daemon-ops.md, "Scratch").
- No fixed sleeps before asserts: poll for the state with a deadline, or
  prove it another way (an exit code, an echo round trip).
- A test that starts a process it does not hand to a daemon spawns it
  through `sambl_test_fakes::TestProcesses` (or `adopt`s it). Dropping that
  kills the process and all it started, and fails the test if one survives.
  On Windows `spawn` starts the process suspended and joins it to the job
  before it runs; `adopt` joins a process that already runs.
- Never set `SAMBL_TEST_FAKE_DIR` to a folder holding real agents.
- Check hosts (docs/adr/007-remote-check-host.md) are reached through the
  fake ssh only: `sambl_test_fakes::fake_ssh()` (`src/fake_ssh.rs`, built
  beside the fake agents; `isolate` sets `SAMBL_SSH` to it, and in-process
  daemons take it in `daemon.checks.ssh`). In test mode the daemon refuses
  an ssh without `FAKE_SSH_MARKER`. The fake insists on the daemon's safe
  options, records calls in `<host>/ssh-calls.log`, and runs the remote
  command locally with Git for Windows' `sh` (no Git system config, so no
  CRLF) in the host's folder: `<fake bin dir>/../fake-remote/<host>`, or the
  folder a `<host>.dir` file there names (tests point it at a `TempGuard`).
  Give the host a base folder below it as `sh` sees it
  (`sambl_test_fakes::sh_path`), so the real runner script runs and pushes
  reach a local `git-receive-pack`. Fake `systemd-run` and `systemctl`
  (`src/fake_remote/`) record units in `<host>/units` and
  `<host>/systemctl.log` and kill a unit's process group. Marker files in
  the host's folder: `unreachable`, `host-key` (the offered key; default
  `FAKE_HOST_KEY`), `refuse-login`, `no-systemd-user`. Each remote command
  starts several `sh` processes, slow on a loaded machine: give waits for
  remote checks minutes, not seconds (`check_host_tests.rs`).
- Check host power is tested against `sambl_test_fakes::FakeScaleway`
  (`src/fake_scaleway.rs`): an HTTP server on a free port with one server
  that starts after a few state reads and stops on `poweroff`; tied to a fake
  host (`with_host`), it keeps that host's `unreachable` marker while the
  server does not run. It records requests and whether they carried the
  right token, never the token. In-process daemons take its URL in
  `daemon.checks.scaleway_api` (a `sambld` in `SAMBL_SCALEWAY_API_URL`) and a
  short `daemon.checks.boot_poll`; tests drive the idle power-off with
  `power_jobs_at(<a later Instant>)` instead of waiting. In test mode the
  daemon calls no real Scaleway API.

`sambl-test-fakes` is a dev-dependency only. Its build script compiles the
fake with the same `rustc`, so nothing extra needs to be installed.

## Running the suites on Windows

From a Sambl worker pane or Git Bash:

```sh
env -u SAMBL_DAEMON_URL -u SAMBL_RUN_ID -u SAMBL_AGENT_ID -u SAMBL_ATTEMPT_ID \
    -u SAMBL_TRACE_ID -u SAMBL_ROLE -u SAMBL_SESSION_ID \
    SAMBL_DATA_DIR=<scratch dir> \
    cargo test --workspace --no-fail-fast
```

- `SAMBL_DATA_DIR` keeps a test `sambld` off the live daemon's lock and
  journals.
- System32 first on PATH is no longer needed for the daemon tests: they
  run `%SystemRoot%\System32\timeout.exe` by its full path. With it first,
  call Git's `/usr/bin/timeout` and `/usr/bin/sort` explicitly.
- A fresh worktree needs `packages/ui/dist` to exist (`mkdir`) for the
  Tauri shell to compile.

To check that a run starts no real agents, list `omp.exe`, `claude.exe`
and `codex.exe` processes with their executable path and parent while it
runs (for example `Get-CimInstance Win32_Process`). Test-launched ones must
all be the fakes under `target/<profile>/build/sambl-test-fakes-*/out/fakebin`.
