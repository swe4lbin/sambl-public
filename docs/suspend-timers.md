# Timers across a PC suspend

On Windows `Instant` and `SystemTime` both count straight through a suspend, so
a limit measured with them fires the moment the PC wakes from a night asleep.
Three suspend-safe ways to measure exist; new limits that fail, kill, give up or
hand work on use one of them:

- `AwakeClock` / `Deadline` (`packages/natives/src/awake.rs`, over
  `awake_millis` = QueryUnbiasedInterruptTime), shared by the daemon
  (`crate::awake`, `Daemon.checks.awake`) and the CLI. Tests inject
  `AwakeClock::fake`.
- The daemon clock through `Daemon::elapsed_since` / `Daemon::deadline_passed`
  (`sleep.rs`, `clock.rs`): spans count from the last resume, so a limit that
  fell while the PC slept gets its whole span again after the wake. Tests use
  `Daemon::set_clock` and `Daemon::note_clock_gap`. The resume is known only to
  the daemon process that saw it: a daemon restarted after the wake judges older
  stamps by plain clock time again.
- Plain `self.now()` subtraction is **not** suspend-safe; keep it for throttles.

Times shown to people stay wall time (`Stopwatch::elapsed`).

## Audit (run-346602, 2026-11-30)

Every deadline in sambl-daemon and sambl-cli, and what a multi-hour suspend does
to it. "Throttle" = only paces, retries or rate-limits: firing early after a
wake is harmless.

### Fixed in this stage (awake time now)

| Where | What it limits | On firing |
|---|---|---|
| daemon `briefs.rs:1796` `brief_due` (used :1912, :1777) | brief `--timeout` (default answer); permission brief timeout | default answer applied / prompt dropped to the terminal |
| daemon `briefs.rs:1821` `lease_over` (used :1541, :1786) | permission hook / waiting CLI lease (15 s) | `PERMISSION_HOOK_GONE`; answer typed into the session |
| daemon `briefs.rs:1813` `escalation_due` (used :1929, :1961) | orchestrator window for briefs and attention items (3 min default) | handed to the user, phone push |
| daemon `brief_daemon.rs:748` | orchestrator review window for a worker's knowledge proposal | listed in the user's knowledge brief |
| daemon `deliver.rs:880` `CONFIRM_GIVE_UP_MS` | confirming submit key waiting under a dialog (10 min) | confirm given up |
| daemon `deliver.rs:895` `submit_seen_grace_ms` | grace for Claude to show a taken prompt | text typed again |
| daemon `deliver.rs:336` `turn_end_settle_ms` | hold typing while a turn ends | typing allowed mid-turn-end |
| daemon `replay.rs:148` `KEEP` (10 min) | answers kept for CLI resends | resend applied a second time |
| daemon `repo_watch.rs:107` `REPO_DEADLINE` (120 s) | landing check/preview Git per repo | landing check fails |
| daemon `supervise.rs:449` probe `grace` (5 min) | startup time before missed health probes count | daemon killed and restarted mid-start |
| daemon `disk.rs:334,358` sizing pass time | `took` (sizing rests 9x it) and the 5 s walk budget | a pass across a 3 h sleep rested sizing about 27 h (low-disk sizes stale) |
| cli `brief.rs:262` `wait_on` | `brief ask --wait`, `worker ask --wait`, permission hook wait | gives up / prompt back to the terminal |
| cli `main.rs:595` `cmd_patience` (300 s) | resends of a `/cmd` whose answer was lost | CLI fails while the daemon applied it |
| cli `main.rs:832` `connect_daemon_within` (90 s in panes) | refused connects while the daemon restarts | worker report lost |
| cli `main.rs:1046` `wait_for_start` (60 / 70 s) | `sambl daemon start` / `up` waiting for `/health` | "daemon http did not come up" |

Already on awake time before this stage (263e486 and earlier): check job and
step limits, paused/slot bookkeeping, remote step limits, host boot/approval
wait, every `ssh::call` and its pipe waits, setup commands, release `git_timed`,
tailscale `run_cli`; stall nudges and worker-stalled (`stall.rs`
`elapsed_since`), idle sleep and wake readiness (`sleep.rs`), trust watch,
held-text auto-resume and input-held items (`deliver.rs` :701-721), the
supervisor's daemon `/health` stalled list (`background.rs` beats on
`awake_millis`, 2b2e542).

### Fine as they are

| Where | What | Why fine |
|---|---|---|
| daemon `lib.rs:800,816,7140` `LAUNCH_GRACE` (500 ms) | worker launch readiness | a sleep can only end it early, counting the launch as started; a later exit is still caught by `poll_exits` |
| daemon `lib.rs:7235` stale ready checks (5 s) | forget pending launch checks | the exit is then judged by `poll_exits` (still a recorded failure) |
| daemon `lib.rs:1062,6371` `STOP_WAIT` (5 s) | stopped agent's exit | the agent is being stopped anyway |
| daemon `lib.rs:1151`, `lib.rs:1261` heartbeat journaling, `lib.rs:7217` `last_poll`, disk/sweep/knowledge-sync/upkeep periods (`lib.rs:685-778`) | output burst, journal writes, poll sharing, periodic jobs | throttle |
| daemon `supervise.rs:443,481` probe interval, natives `health.rs:40` probe timeout | one probe | kill counts 6 failed probes (about 2 awake minutes), not time |
| daemon `supervise.rs:199-209,325,392` crash window, backoff reset, backoff | restart pacing | a sleep only makes it more lenient |
| daemon `http.rs:415,427,2450,285` socket timeouts, `:1376` `/health` lock wait, `:1835` brief-wait long poll, `:2453` keepalive, poll periods | connections and long polls | close/answer "busy"/answer "still open"; the client retries |
| daemon `briefs.rs:1441` `resume_routes` | re-arm when a paused plan resumes | only adds time |
| daemon `brief_daemon.rs:305,510` `SYNC_EVERY_MS`, `:585` `SETTLE_MS` | daemon brief sync and settle | throttle / at most 15 s early |
| daemon `deliver.rs:558,818,848,1119` delivery gap, confirm pause, key hold | typing pace | throttle; the screen is checked before acting |
| daemon `replay.rs:28` `RESEND_WAIT` (5 s) | a resend waiting for the first try | answers "still running"; the CLI asks again |
| daemon `keep_awake.rs:357,407` `START_GRACE_MS` | role pane crash counting | a sleep can only reset the failure count (gives up later, not sooner) |
| daemon `disk.rs` free-space interval, sweep period, size/estimate cache ages, slow-pass log | sizing and sweeps | throttle / measure again sooner |
| daemon `disk.rs:2732` orphan checkout age | report only | never deletes |
| daemon `upkeep.rs:18`, `knowledge_sync.rs:481`, `release.rs:792`, `check_host/trim.rs:215`, `check_host/power_daemon.rs:176-220` rounds | periodic work | throttle |
| daemon `worktrees.rs:1643` discovery scan (2 s) | repo discovery | cut short, finished next scan |
| daemon `checks.rs:646`, `check_host/mod.rs:531,562,621` host down-cache and probe freshness | host probes | probes sooner, which is right after a wake |
| daemon `check_host/mod.rs:912` remote runtime limit | host-side unit limit | the host does not sleep with the PC |
| daemon `check_host/scaleway.rs:109`, `tailscale.rs:618` HTTP timeouts | one API call | retried later / started by the user |
| cli `main.rs:555` `READ_TIMEOUT`, `remote` read timeouts, `prod.rs:265` | one request | `/cmd` is resent within the awake patience |
| cli `main.rs:718,655,1643` replay probe, `daemon_state`, `post_quietly` | one short probe or best-effort hook | wording only / best effort; a sleep inside a 4-8 s window |
| cli `brief.rs:274`, `check.rs:213,238`, `main.rs:592-633` messages | anti-spin, "still running" lines | not limits |
| cli `check.rs` waits, `main.rs` `worker repo add` | wait for a check / base | no deadline at all |
| cli `scratch/legacy_clean.rs:157` size budget | measuring only | ends early, reports "unmeasured" |

### Left as they are on purpose (real time)

| Where | What | Why |
|---|---|---|
| daemon `disk.rs:2044` cache trim after `cache_trim_idle_hours` | deletes build caches of checkouts idle 24 h by Git activity | a retention rule in calendar time; in-use checkouts are excluded and caches rebuild |
| daemon `check_host/power_daemon.rs:209` idle power-off | powers the cloud host off after `idle_minutes` unused | the host really sat idle (and billed); kept on by queued or running remote checks and active attempts |
| daemon `check_host/power.rs:185,404` power-on approval (30 min) | consent to start a paid host | consent is given in real time; lapsing only asks again |
| daemon `check_host/trim.rs:36,39` remote checkout and package caches (14 days) | deleted on the host | host clock, real retention |
| daemon `knowledge_sync.rs:812` Coordinator release decision (7 days) | retires entries (reversible) | journaled real-time window |
| daemon `setup.rs:300` setup logs (14 days), `scratch.rs:342` `%TEMP%` test folders (24 h, process gone) | log and test-folder retention | real retention; nothing alive uses them |
| daemon `scratch.rs:104` worker scratch kept 2 h after its attempt settles | deletes the settled attempt's scratch | **ambiguous**: an attempt settled just before a sleep loses its scratch at the first sweep after the wake. Scratch is documented as gone 2 h after settling, and a follow-up worker gets a fresh one; kept on wall time, listed for a decision |
| cli `scratch/legacy_clean.rs:119` `--older-than` | file age | calendar time by definition |
| daemon `usage_limit.rs` `check_usage_limits` | a pane's Claude usage-limit hit (and its stall-nudge hold) ends at `resets_at` | the reset is Anthropic's wall-clock instant; a sleep does not move it |

### Added later (awake time)

| Where | What it limits | On firing |
|---|---|---|
| daemon `cloud_push_retry.rs` `retry_cloud_pushes` (run-444338) | next try of a cloud push that failed transiently (1, 2, 5, 10, 20, then every 30 min) | the step is dispatched again and pushes; `deadline_passed`, so a try due while the PC slept waits its whole delay after the wake. The "next try at" time shown is wall time |

### Display wrinkle of the awake-time brief timeout

A brief's `due_at` (the UI's ⏱ time) is still the wall-clock moment set when it
was raised. After a sleep through it the brief stays open for its whole timeout
counted from the wake, while the card shows a time already past.

Why a brief `--timeout` counts awake time although it reads like a deadline:
agents set it (`--timeout --default` "only when going ahead with the default is
safe") to give a person time to answer, and nobody can answer while the PC
sleeps, phones included (they reach briefs through this daemon). Counted in
wall time, a sleep through it applied the default the person never saw. No
timer here is a wall-clock time a person set for an outside event; such a
deadline would need its own field.
