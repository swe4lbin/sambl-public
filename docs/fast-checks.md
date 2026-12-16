# Fast checks for sambl (run-397822)

Goal: a check runs only what a change can reach, and a Verify plan check after `main` moved
reruns only the commands whose inputs moved, without dropping coverage at the full level. The
model is another workspace's fast checks (a path guard script, related-test selection and a
measured design doc); this doc applies it to sambl's own test commands (kn-79372 for the
workspace, kn-357720 for `apps/mobile`).

Stages of this plan and what each one builds: section 7. The measured before/after: section 13. The "before" numbers in section 1 are
what stage 5 (stage-397841) measures against: keep them unchanged.

## 1. Before: measured (stage-397834, 2026-12-05)

**Sources.** The check logs in `%APPDATA%\sambl\journals\check-logs` (each step is `$ <command>`
... `# exited with code N (<duration>)`; cargo prints `Compiling`/`Checking` per crate and
`Finished ... in Ns`) and `sambl check status --check <id> --json` (`started_at`, `finished_at`,
`duration_ms`, `results`, `memory_limit_hit`). Queue wait = `finished_at - started_at -
duration_ms` (time spent waiting for the heavy-job slot, `max_heavy_jobs 1`, incl. waiting for a
slot again). Every local check from check-328000 to check-397773 whose commands are sambl's
(489 logs parsed, 248 of them from check-360000 on). "Compile" is the sum of cargo's `Finished
... in` lines of the step; "run" is the step's wall time minus that.

**Window for medians.** Verify numbers use the green steps of check-366000 and later: the daemon
unit-test binary grew from about 6-8 minutes (November) to 22 minutes, so older medians
understate today. Older maxima are named where they matter.

### 1.1 Per command, Verify plan and `--final` checks

Green runs only (exit 0). n = green runs since check-366000. "Reused" = steps that passed as
"unchanged since check-N" in any sambl check: none.

| Command (list) | n | Median | Max (check) | Compile median / max | Reused |
|---|---|---|---|---|---|
| `pnpm --dir packages/ui install --frozen-lockfile --prefer-offline` (setup + full) | 37 | 1 s | 2 s (check-366347) | - | 0 |
| `cargo check --workspace --all-targets --exclude sambl-shell` (change-only) | 22 | 40 s | 2 min 31 s (check-366813) | 40 s / 2 min 30 s | 0 |
| `cargo fmt --all -- --check` (change-only) | 25 | 6 s | 20 s (check-383395) | - | 0 |
| `cargo clippy --workspace --all-targets --exclude sambl-shell` (affected, full) | 20 | 41 s | 2 min 17 s (check-366813) | 41 s / 2 min 16 s | 0 |
| `pnpm --filter sambl-ui build` (affected, full) | 21 | 54 s | 1 min 39 s (check-383395) | - | 0 |
| `cargo test -p sambl-wire` (affected) | 19 | 16 s | 2 min 14 s (check-397539) | 5 s / 2 min 4 s | 0 |
| `cargo build -p sambl-cli` (full) | 19 | 18 s | 2 min 4 s (check-366813) | 18 s / 2 min 4 s | 0 |
| `cargo test --workspace --exclude sambl-shell -j 2` (full) | 9 | **28 min 34 s** | **38 min 36 s (check-382840)** | 2 min 29 s / 5 min 40 s (9 min 28 s cold in failed check-397316) | 0 |
| `pnpm --filter sambl-ui test` (full) | 7 | 1 min 4 s | 1 min 18 s (check-371279) | - | 0 |
| `node scripts/public-export/export.mjs --dry-run --source HEAD` (full) | 3 | 16 s | 18 s (check-382894) | - | 0 |
| `node --test scripts/public-export/export.test.mjs` (full) | 8 | 22 s | 32 s (check-371279) | - | 0 |
| `cd packages/ui && node scripts/verify-briefs-loop-e2e.mjs` (e2e) | 9 | 4 min 23 s | 4 min 43 s (check-382894) | - | 0 |
| `cd packages/ui && node scripts/verify-home-cards.mjs` (e2e) | 10 | 29 s | 42 s (check-371440) | - | 0 |
| `cd packages/ui && node scripts/verify-pwa.mjs` (e2e) | 10 | 3 s | 5 s (check-371440) | - | 0 |
| `cd packages/ui && node scripts/verify-coordinator-memory-e2e.mjs` (e2e) | 10 | 3 min 44 s | 3 min 54 s (check-397512) | - | 0 |
| `cd packages/ui && node scripts/verify-permission-briefs-e2e.mjs` (real-agent) | 10 | 1 min 53 s | 2 min 7 s (check-370529) | - | 0 |
| `cd packages/ui && node scripts/verify-coordinator-memory-e2e.mjs --real-claude` (real-agent) | 10 | 4 min 53 s | 5 min 36 s (check-371560) | - | 0 |
| `pnpm --dir apps/mobile install --frozen-lockfile --prefer-offline` (kn-357720 full) | 10 | 56 s | 1 min 24 s (check-366643) | - | 0 |
| `pnpm --dir apps/mobile typecheck` | 10 | 11 s | 18 s (check-366643) | - | 0 |
| `pnpm --dir apps/mobile exec jest -w 2` | 10 | 1 min 25 s | 2 min 33 s (check-366643) | - | 0 |
| `pnpm --dir apps/mobile lint` | 10 | 0 s | 2 s (check-394541) | - | 0 |
| `pnpm --dir apps/mobile gen:wire && git diff --exit-code -- apps/mobile/src/wire` | 10 | 32 s | 1 min 1 s (check-366643) | - | 0 |
| `cargo build -p sambl-daemon -j 2 && pnpm --dir apps/mobile web:export && node apps/mobile/scripts/verify-mobile-web-e2e.mjs` (kn-357720 e2e) | 10 | 2 min 10 s | 3 min 35 s (check-366643) | 57 s / 1 min 53 s | 0 |

Sum of the medians: **53 min 52 s** of commands for a full Verify (25 steps incl. the merge and
setup), close to the last green daemon-run Verify with every list, check-371560 (56 min 7 s).
`cargo test --workspace` is 53% of it, the six e2e scripts 29%, everything else 18%.

Older outliers: `cargo check` 240 min 11 s in check-333669 (no cargo output in between, the PC was
most likely asleep) and `cargo test --workspace` 1234 min in timed-out check-329071.

**Inside `cargo test --workspace`** (per test binary, `test result: ... finished in`, green
checks 366643, 371534, 371560, 382840, 394513): the `sambl_daemon` unit-test binary
(`packages/daemon/src/lib.rs`) has a median of 21 min 43 s (max 30 min 50 s). Next come
`snapshot_alloc` 45 s, `cmd_roundtrip` 41 s, `daemon_cli` 29 s, `supervise` 13 s, and each other
binary under 12 s. Compile is 2-6 minutes of the step when the target is warm and 9.5 minutes when
it is cold (check-397316: 146 crates).

### 1.2 Green Verify plan checks

The last 9 green daemon-run Verify plan checks since check-328000, plus the 3 newest green
`--final` reruns by an orchestrator (those ran only the steps left after a failure). Columns are
summed wall times per group. "Rust" = cargo check, fmt, clippy, `test -p sambl-wire` and
`build -p sambl-cli`. "UI" = install, build, test. "e2e" = the four fake e2e scripts. "Real" = the
two real-Claude commands.

| Check | Steps | Total | Queue wait | `cargo test --workspace` (compile / run) | Rust | UI | e2e | Real | Mobile | Phone e2e | Leak gate |
|---|---|---|---|---|---|---|---|---|---|---|---|
| check-328459 | 15 | 21 min 6 s | 5 min 36 s | 8 min 41 s (2 min 48 s / 5 min 53 s) | 3 min 17 s | 2 min 42 s | 4 min 31 s | 1 min 48 s | - | - | - |
| check-328782 | 15 | 26 min 47 s | 11 min 36 s | 13 min 32 s (6 min 4 s / 7 min 28 s) | 4 min 42 s | 1 min 54 s | 4 min 43 s | 1 min 49 s | - | - | - |
| check-328907 | 15 | 22 min 39 s | 1 s | 11 min 43 s (3 min 17 s / 8 min 26 s) | 1 min 1 s | 2 min 20 s | 5 min 27 s | 2 min 2 s | - | - | - |
| check-333734 | 15 | 16 min 40 s | 21 min 51 s | 7 min 43 s (1 min 10 s / 6 min 33 s) | 44 s | 1 min 40 s | 4 min 39 s | 1 min 46 s | - | - | - |
| check-333737 | 15 | 29 min 23 s | 39 min 14 s | 15 min 45 s (6 min 52 s / 8 min 53 s) | 5 min 5 s | 1 min 49 s | 4 min 45 s | 1 min 55 s | - | - | - |
| check-333969 | 15 | 21 min 12 s | 0 s | 9 min 50 s (1 min 50 s / 8 min) | 2 min 13 s | 2 min 3 s | 5 min 8 s | 1 min 50 s | - | - | - |
| check-338088 | 17 | 32 min 37 s | 0 s | 15 min 11 s (1 min 11 s / 14 min) | 1 min 1 s | 1 min 43 s | 8 min 16 s | 6 min 19 s | - | - | - |
| check-357480 | 17 | 42 min 20 s | 117 min 24 s | 14 min 15 s (6 min 9 s / 8 min 6 s) | 9 min 56 s | 3 min 2 s | 8 min 32 s | 6 min 26 s | - | - | - |
| check-371560 | 25 | 56 min 7 s | 25 min 21 s | 29 min 6 s (3 min 25 s / 25 min 41 s) | 3 min 33 s | 1 min 38 s | 8 min 33 s | 7 min 27 s | 2 min 6 s | 2 min 59 s | 32 s |
| check-382894 (`--final` rerun) | 14 | 22 min 13 s | 5 s | - | - | - | 9 min | 7 min 25 s | 3 min 4 s | 1 min 52 s | 44 s |
| check-394541 (`--final` rerun) | 16 | 24 min 12 s | 1 min 40 s | - | 4 s | - | 8 min 52 s | 6 min 46 s | 4 min 19 s | 2 min 27 s | 28 s |
| check-397512 (`--final` rerun) | 15 | 21 min 29 s | 3 min 19 s | - | - | 1 min 15 s | 9 min 4 s | 6 min 21 s | 2 min 6 s | 1 min 57 s | 37 s |

(Before check-357480 the lists had no mobile entry, no leak gate and fewer e2e scripts.)

**Outcomes.** 52 daemon-run Verify plan checks since check-328000: 9 passed, 24 failed, 14
interrupted (daemon restarts), 3 timed out, 1 was cancelled, 1 was still running. 15 of the 24
failures were in `cargo test --workspace`, mostly load flakes that pass alone (latest:
`tests::worker_shell_still_finds_cli_and_inherits_attempt_identity` in check-397316 and
check-397539; before that `memory_tests::a_restarted_daemon_reopens_its_budget_job...`
check-394463, `check_host_tests::remote_checks_run_while_the_local_heavy_slot_is_busy`
check-371282, `cmdline_tests::cmdline_omp_orchestrator_context_loses_knowledge_bodies_not_the_index`
check-357823). Since check-357823 only check-371560 passed on its first run. A Verify stops at its
first failing command, so the commands after `cargo test --workspace` (UI test, leak gate, every
e2e, the whole mobile entry) ran only in the orchestrator's `--final --commands` rerun. The leak
gate, at step 11, failed late twice (check-382880, check-394513).

### 1.3 Queue wait (heavy-job slot)

186 sambl checks since check-366000: median 4 s, p90 20 min 5 s, max 63 min 6 s; 71 waited over
a minute. The 14 newest stage checks (check-397415 to check-397697) waited a median of 9 min 46 s
(range 1 min 21 s to 29 min). One Verify holds the only slot for 30-56 minutes, so every minute
cut from a Verify also comes off the other plans' waits. A check whose commands are all reused
takes no slot. A check with only light commands (fmt, leak gate) still takes it
(since stage-397920 it no longer does once they are marked light: section 12).

### 1.4 Worker stage checks

Stage checks from check-370000 on, commands normalised (a worker fills the placeholders):

| Command shape | Runs (green) | Median | Max (check) | Compile median / max |
|---|---|---|---|---|
| `cargo test -p sambl-daemon --lib [-j 2] -- <filter>` | 43 (28) | 1 min 23 s | 7 min 13 s (check-397441, cold; 435 min in check-392992, a hung test) | 1 min 4 s / 7 min 3 s |
| `cargo test -p sambl-cli ...` | 32 (26) | 2 min 41 s | 8 min 26 s (check-382353) | 1 min 21 s / 7 min 16 s |
| `cargo test -p sambl-wire` / `-p sambl-journal` | 29 (26) | 1 min | 3 min 7 s (check-370398) | 57 s / 2 min 59 s |
| `cargo check --workspace --all-targets --exclude sambl-shell` | 26 (18) | 1 min 17 s | 4 min 41 s (check-394344) | 1 min 19 s / 4 min 40 s |
| `cargo clippy ...` | 26 (24) | 1 min 32 s | 3 min 14 s (check-370398) | 1 min 30 s / 3 min 13 s |
| `cargo fmt --all -- --check` | 32 (28) | 6 s | 26 s (check-397270) | - |
| `pnpm --filter sambl-ui build` | 16 (16) | 52 s | 1 min 22 s (check-392956) | - |
| `pnpm --filter sambl-ui exec vitest run <files>` | 12 (11) | 15 s | 30 s (check-383038) | - |
| `cargo test -p sambl-daemon` (all targets) | 11 (5) | 20 min 3 s | 32 min 16 s (check-382792) | 25 s / 1 min 35 s |
| `cargo build -p ...` | 5 (5) | 24 s | 6 min 9 s (check-397697, cold) | 24 s / 6 min 9 s |

**Cold compiles.** 16 of 301 cargo steps in stage checks compiled 150 or more crates (a fresh
checkout or a trimmed target): 1 min 17 s to 7 min 18 s each at `-j 2`. The full graph is 203
crates. Compile is most of a warm change-only step too: in a daemon `--lib` filter run, 1 min 4 s
of 1 min 23 s is compiling.

### 1.5 The cases from the request

- **check-397773** (Verify of run-397391, running while this was written). The earlier Verify
  check-397539 passed steps 1-9, then failed in `cargo test --workspace` (load flake
  `worker_shell_still_finds_cli...`). The plan fixed that test (3556ce04, 4 lines in
  `packages/daemon/src/lib.rs`). Main moved fe4e096..a31f349 (59 files: 26 in `packages/ui`, 33
  in `docs/`, none in Rust or `apps/mobile`), and the retry merged it. The only key is the whole
  tree ("the merge of main brought changes"), so all 23 commands and 25 steps run again. The
  plan's own change is 7 files in `packages/daemon`. Here is what per-command inputs would have
  skipped, checked with `git rev-parse <commit>:<path>`. Main's tree a31f349 is exactly the tree of
  the landed plan's check-397512 (3f7871b), and `packages/ui`, `apps/shell`, `apps/mobile` and
  `packages/wire` are equal there and in check-397773's merge commit a5c6b588. So `pnpm --filter
  sambl-ui test` (1 min 15 s), home cards (31 s), PWA (3 s) and `export.test.mjs` (21 s) are
  reusable from check-397512, and `cargo test -p sambl-wire` (12 s) from check-397539
  (`packages/wire` and `Cargo.lock` unchanged). With choice B the mobile suite (2 min 6 s) is
  reusable from check-397512 too. Everything that reads the daemon must run: fmt, check, clippy,
  the bins, `cargo test --workspace`, the UI build (a producer for briefs-loop), the leak gate
  (whole tree), every daemon e2e and the phone e2e. That is about 2.5 minutes saved (4.5 with B)
  out of about 50.
- **check-397441** (worker change-only, run-397391, after a 5 min 56 s queue wait). `cargo test -p
  sambl-daemon --lib -j 2 -- app_api role_panes_tests chat_file` took 7 min 13 s, of which 7 min
  3 s was compiling 203 crates (cold target). Then `cargo check --workspace --all-targets` checked
  115 crates for 33 s and failed with 41 nonsense `E0425` errors in `simd-adler32` and
  `ed25519-compact`. `memory_limit_hit`: "`rustc.exe` (pid 16628) hit the check's 15.6 GiB memory
  cap (peak commit 166 MiB); Windows refused the allocation". So the machine-wide commit ran out,
  not this rustc. Total 7 min 48 s of run, red for no code reason. That check re-checked the whole
  dependency graph in check mode right after `cargo test` had built it in test mode: the two
  profiles share nothing.
- **Worker change-only checks of about 7 minutes**: check-397697 (run-397624, `cargo build -p
  sambl-daemon -p sambl-cli -j 2`: 6 min 9 s, all of it compiling 203 crates, + `pnpm --filter
  sambl-ui build` 54 s, after a 26 min 52 s queue wait) and check-397441 above. Warm, the same
  shape takes about 1.5 minutes (check-397683: 13 s + 1 min 17 s; check-397457: 14 s + 1 min
  11 s).

### 1.6 Reuse today

kn-394706's reuse by tree is live, but no sambl step has been reused yet. sambl is one repo, so
every command's key is the whole tree. A stage check hashes its work tree, which differs after
every edit. A Verify after any merge of main gets a new tree. The 19 sambl checks that print the
reuse header all say "no earlier pass at tree ..." or "the merge of main brought changes". The
incremental Verify scope (`final_verification_scope incremental`) is per repo, so for sambl it
is all or nothing.

## 2. Inputs per command

What each command really reads, in repo paths. **Rust inputs** below means `Cargo.toml`,
`Cargo.lock`, `rust-toolchain.toml`, `packages/{wire,journal,natives,test-fakes,daemon,harness-omp,harness-claude,cli}/`
and `packages/ui/src/knowledge-secrets.fixture.json` (hidden: the daemon includes it with
`include_str!`, `packages/daemon/src/knowledge.rs`). `apps/shell` is excluded everywhere
(`--exclude sambl-shell`). Every command also reads things the tree does not show: the Rust
toolchain install, node/pnpm, the pnpm store and the Playwright Chromium. The real-agent commands
also read the installed Claude Code and its login. Reuse already accepts those within 14 days
(kn-394706).

| Command | Inputs | Produces / needs |
|---|---|---|
| `pnpm --dir packages/ui install ...` | `packages/ui/package.json`, `packages/ui/pnpm-lock.yaml` | produces `packages/ui/node_modules` |
| `cargo check --workspace --all-targets ...` | Rust inputs | check-mode metadata in `target/` |
| `cargo fmt --all -- --check` | `**/*.rs` of every workspace member incl. `apps/shell` (this command has no `--exclude`; there is no `rustfmt.toml`), `rust-toolchain.toml` | - |
| `cargo clippy --workspace --all-targets ...` | Rust inputs | - |
| `pnpm --filter sambl-ui build` | `packages/ui/` (src, public, index.html, vite/ts config, package.json, lock); `apps/mobile/src/plans/order.ts` (imported by a test, type-checked by `tsc --noEmit`) | produces `packages/ui/dist`; needs UI `node_modules` |
| `cargo test -p sambl-wire` | `packages/wire/` (incl. `schema/*.json`, which the test compares with `emit_schema`), `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml` | - |
| `cargo build -p sambl-cli` | Rust inputs except `test-fakes` | produces `target/debug/sambl.exe` |
| `cargo test --workspace --exclude sambl-shell -j 2` | Rust inputs | produces `target/debug/sambld.exe` (the daemon's integration tests build it). Hidden consumers: every e2e below |
| `pnpm --filter sambl-ui test` | `packages/ui/`; `apps/shell/tauri.conf.json` (`daemon-override.test.ts`); `apps/mobile/src/plans/order.ts` (`mobile-plan-order.test.ts`) | needs UI `node_modules` |
| `node scripts/public-export/export.mjs --dry-run --source HEAD` | every tracked file at HEAD; `scripts/public-export/*` (deny list, private paths, reviewed secrets) | - |
| `node --test scripts/public-export/export.test.mjs` | `scripts/public-export/` | - |
| `verify-briefs-loop-e2e.mjs` | Rust inputs (sambld + sambl drive briefs, dispatch with fake agents, escalation, push, pairing, remote listener); `packages/ui/` (desktop UI and phone PWA from `dist`); `packages/ui/scripts/verify-briefs-loop-e2e.mjs` + `scripts/lib/`; `rustc` builds its fake agent | needs `dist`, `sambl.exe`, `sambld.exe` |
| `verify-home-cards.mjs` | `packages/ui/` (Overview in demo mode, no daemon); `docs/mockups/v4/*.html` | needs `dist` |
| `verify-pwa.mjs` | `packages/ui/` (manifest, service worker, phone layout, demo data, no daemon) | needs `dist` |
| `verify-coordinator-memory-e2e.mjs` | Rust inputs (Coordinator decisions, lasting memory, knowledge digest, role panes, user briefs; no browser); the script + `scripts/lib/`; `rustc` fake agents | needs `sambl.exe`, `sambld.exe` |
| `verify-permission-briefs-e2e.mjs` (real Claude) | Rust inputs (Claude Code permission prompts become briefs: harness-claude, panes, briefs; no browser); the script; real Claude Code | needs `sambl.exe`, `sambld.exe` |
| `verify-coordinator-memory-e2e.mjs --real-claude` | as the fake run, plus real Claude Code | needs `sambl.exe`, `sambld.exe` |
| `pnpm --dir apps/mobile install ...` | `apps/mobile/package.json`, `apps/mobile/pnpm-lock.yaml`; `packages/ui/package.json` (`gen-terminal-page.mjs`, run by `web:export`, checks the xterm pin) | produces `apps/mobile/node_modules` |
| `pnpm --dir apps/mobile typecheck` / `exec jest -w 2` / `lint` | `apps/mobile/`; jest also `packages/wire/src/lib.rs` (`protocol.test.ts`) and `packages/ui/src/Logo.tsx` (`components.test.tsx`) | need mobile `node_modules` |
| `pnpm --dir apps/mobile gen:wire && git diff ...` | `packages/wire/schema/*.json`, `apps/mobile/src/wire/`, `apps/mobile/scripts/gen-wire.mjs`; npx `json-schema-to-typescript@16.0.0` (pinned, from the npm cache or the registry) | - |
| phone e2e (`cargo build -p sambl-daemon -j 2 && ... web:export && verify-mobile-web-e2e.mjs`) | Rust inputs except `cli` and `test-fakes` (pairing, remote listener, `/app/` API); `apps/mobile/`; `packages/ui/package.json`; `packages/ui/scripts/lib/{daemon-auth,e2e-isolation}.mjs` | builds sambld again (hidden), produces `apps/mobile/dist-web` |

Hidden inputs worth repeating:

- The phone e2e builds sambld itself, so it reads the daemon crates. Building sambld for
  `-p sambl-daemon` alone recompiles 5 crates (57 s median) after `cargo test --workspace`
  already built it.
- Every daemon e2e script copies `target/debug/sambl.exe` and `sambld.exe`. No e2e command
  builds them. They come from `cargo build -p sambl-cli` and from `cargo test --workspace` earlier
  in the same check. So the e2e steps silently need those steps to have run in this checkout,
  which is a trap for any reuse that skips a step but runs a later one.
- The UI e2e scripts serve `packages/ui/dist` from `pnpm --filter sambl-ui build` (same trap).
- UI tests read `apps/mobile` and `apps/shell` files, mobile tests read `packages/wire` and
  `packages/ui` files, and the daemon compiles in a `packages/ui` fixture.

## 3. Options and decisions

Savings use the medians of section 1. "Where" is test-command text or a script (knowledge,
proposed with `sambl workspace knowledge propose --replace`), workspace knowledge, or daemon
code.

### a. Path guards (skip-if-untouched)

A guard script, `scripts/skip-if-untouched.mjs`, written for sambl with the same contract as the
other workspace's: `node scripts/skip-if-untouched.mjs --area=<name>[,<name>] [--not-at=<level>] || <command>`.
Exit 0 means skip and prints why. Anything unexpected (no level, no base, a git error, the script
missing on an older branch) exits non-zero, so the command runs: the guard can only drop work,
never a failure. Base: `SAMBL_STAGE_BASE` first (what this stage changed), else `SAMBL_BASE`.
Changes count when they are committed, uncommitted or untracked. The areas are the input sets of
section 2, kept in one file (`scripts/check-areas.json`: `rust`, `ui`, `mobile`, `wire-schema`,
`leak-gate`, ...) that option b reads too, so guards and reuse cannot disagree. It runs under
cmd.exe (`||` works there), adds about 50 characters per command (limit 2000), and its own unit
tests run with `node --test`.

- **Decision: below full only.** At change-only and affected a command is skipped when none of
  its areas changed since the stage base. Example: `cargo clippy` and the daemon tests are skipped
  in a stage that changed only `packages/ui`. At full (Verify, `--final`, after landing) every
  guard runs its command, so the only skipping at full is option b's proof-based reuse. The e2e and
  real-agent lists run only at full today, so no e2e is guarded by area. Whether full may also
  skip by plan diff without an earlier pass is the user's choice (option D of brief-397877, section
  6).
- **Saving:** a worker check skips whole areas it did not touch. For a UI-only stage at affected:
  `cargo clippy` 1 min 32 s and `cargo test -p sambl-wire` 1 min. For a daemon-only stage:
  `pnpm --filter sambl-ui build` 52 s.
- **Risk:** a missing area path skips a command that should run. The section 2 map and a guard
  unit test with a real git repo cover it, and full never skips.
- **Where:** script + kn-79372/kn-357720 text. **Stage 2** (stage-397838).

### b. Per-command input paths for reuse

Today's key is the trees of every repo a command reads: for sambl, the whole tree. New key: the
Git tree ids of the command's own input paths (section 2), for example `HEAD:packages/ui` plus
`HEAD:apps/shell/tauri.conf.json` plus `HEAD:apps/mobile/src/plans/order.ts`. They are read from
the tree the check already hashes (Verify: HEAD after the merge; stage check: the work-tree tree
of `work_tree::work_tree`), with `git ls-tree`/`rev-parse <tree>:<path>`, so there is no
extra hashing. The command declares its inputs in its own leading tag, as
`[sambl no-output=..]` does today: `[sambl inputs=area:ui]` or explicit paths, resolved through
`scripts/check-areas.json`. A command with no tag keeps today's whole-tree key. Evidence stays as
strict as kn-394706: same command text, same test-commands version, same or higher level, a step
that ran and passed, within 14 days.

Producers: a step tagged `[sambl build]` (`pnpm --filter sambl-ui build`, the shared bins build
of option d) runs whenever a later step of the same check runs, so `dist/` and `target/debug` are
never stale. It is reused only when every step after it is reused. The setup step already follows
this rule ("a setup step is skipped only when no command that runs needs its repo").

- **Decision:** build it. This is the option that shortens Verify without dropping coverage: at
  full a command is skipped only when the same command already passed at the same inputs.
  Applying it to the real-Claude e2e and the phone suite/e2e at full is the user's choice
  (brief-397877, section 6). By the plan notes they keep today's whole-tree key unless the user
  says otherwise.
- **Saving (Verify):** for a UI-only plan, `cargo test --workspace` (28 min 34 s), cargo check,
  clippy, `test -p sambl-wire` and the bins build reuse the landed plan's Verify, which passed at
  main's Rust inputs. That is about 31 minutes, but only if `cargo test --workspace` really passed
  in full at main's Rust inputs. Today a flake is often settled by rerunning the one failing test
  (run-200960: check-397316 failed, check-397457 reran one test, check-397512 the remaining
  steps), and that leaves no full pass at a31f349's Rust inputs. The first UI-only Verify after
  such a landing still runs the 28 minutes. The flakes are worth fixing for this reason too
  (section 8). The fake Coordinator e2e (3 min 44 s, daemon only)
  is reused too. For a daemon-only plan, UI test (1 min 4 s), home cards and PWA (32 s), and
  `test -p sambl-wire` when `packages/wire` is unchanged. A Verify after main moved reruns only
  what main's change reached. The landed plan's checks stand for main's areas: check-397773 would
  have skipped about 2.5 minutes, or 4.5 with choice B (section 1.5).
- **Risk:** an input missing from the map makes a stale pass stand in. Mitigations: the section 2
  map (with its hidden inputs), a unit test per command shape, `--no-reuse` and `rerun --full` stay
  as they are, and the producer rule.
- **Where:** daemon code (`verify_reuse.rs` key, command tag parsing, producer rule) + knowledge
  text (tags). **Stage 3** (stage-397839). It touches check code: run-392877 (memory admission)
  must be on main first, and run-371960's branch must be read (plan notes).

### c. Warm Rust builds

Measured: a cold target costs 6-7 minutes at `-j 2` (203 crates: check-397441, check-397697) and
happened in 16 of 301 stage cargo steps; in a Verify, cold `cargo test --workspace` compiles for
9.5 minutes (check-397316). Disk: a plan checkout's `target` is 2.5 GB after one build
(run-397624) and over 13 GB after a full Verify (run-397391: `debug/deps` 7.3 GB, `debug/incremental`
5.6 GB). C: has 45 GB free (96% used).

- **sccache as `RUSTC_WRAPPER`** (chosen). It caches the compiled dependencies (about 195 crates.io
  crates of the 203, compiled from the same `~/.cargo/registry` paths in every checkout, so hits work across
  checkouts). It does not cache the incremental workspace crates, which stay per checkout. It is
  not installed (`which sccache`: none; no `cargo-binstall`). Install the prebuilt Windows release
  binary into `~/.cargo/bin` rather than `cargo install sccache` (a heavy compile on a tight-memory
  PC). Cost: cache capped with `SCCACHE_CACHE_SIZE` on C: (5 GiB default since stage 5); the server takes tens of MB; a hit
  starts no rustc, which lowers peak commit (check-397441 died of commit exhaustion). Risk: if the
  wrapper is set but missing, cargo fails, so the daemon sets `RUSTC_WRAPPER` for check commands
  only when the binary exists and logs it (`# RUSTC_WRAPPER=sccache`), else leaves it unset. Where:
  a daemon setting for check environments (stage 4). Until then a user environment variable
  works, live only after the daemon restarts, which is the user's call.
- **A kept per-workspace check target dir** outside the checkouts (trim-on-settle, run-83813,
  never sees it): rejected as the first choice. The e2e scripts default to the checkout's
  `target\debug` and would need `SAMBL_E2E_BIN`. Parallel plans would rebuild each other's
  workspace crates (other source paths, other fingerprints) in one 15-20 GB folder. kn-80948
  ("sambl check runs cargo in the checkout's own target dir") would change. Fallback if sccache
  gets no cross-checkout hits.
- **Reusing the Verify checkout's target:** in-place workers already share the plan checkout's
  target with the Verify. Copying 13 GB into each isolated worker checkout costs more than it
  saves. Rejected.
- **Saving:** cold change-only check 7-8.5 min down to an expected 2.5-3 min. Cold Verify compile
  down about 6 minutes. Warm builds are unchanged.
- **Where:** daemon setting + the install (the user's machine). **Stage 4** (stage-397840).

### d. Building sambld once

Today sambld is built three ways in one Verify: `cargo test --workspace` (test feature set),
`cargo build -p sambl-cli` (sambl.exe), and the phone e2e's `cargo build -p sambl-daemon -j 2`
(5 crates again, 57 s median).

- **Decision:** replace `cargo build -p sambl-cli` in the full list with one
  `[sambl build] cargo build -p sambl-daemon -p sambl-cli -j 2`, ordered right before the e2e
  group. Every e2e script and the phone e2e use those binaries (their default `target\debug`).
  The phone e2e command keeps its own `cargo build -p sambl-daemon -j 2` (it also runs alone with
  `--commands`). Stage 2 measures whether that build is a no-op after the shared one; if the
  feature sets differ, the phone command drops its build prefix. That is a text change, and the
  phone e2e still runs exactly as today. A side benefit: the e2e scripts then test a plain build of
  sambld, not the one feature-unified for tests.
- **Saving:** about 1 min 15 s per Verify (57 s + the 18 s cli build folded in).
- **Risk:** none to coverage. The bins step is a producer under option b.
- **Where:** kn-79372 (and kn-357720 if the prefix goes). **Stage 2**.

### e. Smaller worker change-only checks

- **Rust:** keep `cargo test -p {changed_packages} --lib -j 2 -- {test_filter}`. Replace `cargo
  check --workspace --all-targets --exclude sambl-shell` with `cargo check -p <changed crates and
  their dependents> --all-targets -j 2`. A crate that neither changed nor depends on a changed one
  cannot break, so coverage stays the same. The dependents come from a small helper over `cargo
  metadata --offline --no-deps` (`scripts/rust-affected.mjs`; `wire` reaches everything, `daemon`
  reaches `cli`). The list text also gets the `-j 2` the plan notes ask for, which kn-79372's
  change-only `cargo check` lacks today. Guarded by area `rust` (option a).
- **UI:** `pnpm --filter sambl-ui exec vitest related --run {changed_files}` instead of `vitest run
  {changed_files}`. `vitest related` runs the specs that import a changed file as well as the
  changed specs, which is more coverage, not less (the other workspace's test-changed idea, built
  into vitest). A change to the test setup (`vite.config.ts`, `package.json`, the lock file, test
  setup files) runs the whole suite. Guarded by area `ui`.
- **Saving:** for a daemon-only stage, the change-only `cargo check` covers 2 crates in place of 8
  (most of the 1 min 17 s median was check-mode compiling of the dependency graph, which `cargo
  test` had already built in test mode). Most of the time saved comes from option c.
- **Where:** kn-79372 text + `scripts/rust-affected.mjs`. **Stage 2.**

### f. Order: fast, likely-to-fail first

Today a Verify runs setup, the change-only, affected and full lists, then the e2e and real-agent
lists of kn-79372, then all of kn-357720. Failures that take seconds to find run late:
the leak gate at step 11 after 28 minutes of tests (check-382880, check-394513), the UI test
after `cargo test --workspace`, and mobile typecheck/jest after every e2e.

- **Decision:** new order (setup first, then):
  1. leak gate dry run, fmt
  2. cargo check, clippy, `test -p sambl-wire`
  3. UI build, UI test
  4. mobile install, typecheck, lint, jest, gen:wire
  5. bins build
  6. `cargo test --workspace`
  7. the fake e2e scripts
  8. phone e2e
  9. real-agent
  
  Within knowledge, the leak gate dry run (16 s) moves into the change-only list, so every
  worker check catches a real repo name, which kn-394654 says only the final verification saw. That
  adds coverage (16 s per worker check), it does not drop any. Interleaving kn-357720's commands
  before kn-79372's full-level tests needs the daemon to order by list kind across entries (all
  change-only, then affected, full, e2e, real-agent): stage 3.
- **Saving:** a red Verify from fmt, check, clippy, the leak gate, the UI or mobile fails in at
  most about 7 minutes instead of 30-50. Green time is unchanged.
- **Risk:** none to coverage.
- **Where:** kn-79372 text (stage 2) + daemon command order across entries (stage 3).

### g. Check host

Not set up. The sambl suite is Windows-specific: job objects, ConPTY, `cmd.exe` command texts,
and Windows APIs in `natives`. The host is a Mac (run-328909), so the Rust suite
and the daemon e2e must stay on this PC. The mobile suite, `pnpm --filter sambl-ui build/test`
and the leak gate are portable (about 5 minutes per Verify) and would free the PC's slot and
memory for that time. What it would take:

- `sambl workspace check-host on` for sambl, with `--local` patterns for every cargo, e2e and
  real-agent command
- host setup: node 24 + pnpm and the Playwright Chromium (`gen:wire` needs no Rust: its schema
  files are committed)
- the sync of one repo
- `cmd.exe`-only syntax checked in the moved commands

Decision: not in this plan. Revisit after stage 5 if queue waits stay around 10 minutes.

## 4. What stays exactly as today

- The real-Claude e2e (`verify-permission-briefs-e2e.mjs`, `verify-coordinator-memory-e2e.mjs
  --real-claude`) and the phone suite and e2e (all of kn-357720) run at full and at release level,
  as today. Path guards may skip them only below full, and only when their area is untouched.
  Whether input reuse may stand in for them at full is choice B of brief-397877 (section 6).
- Every command of every list runs at full unless the same command passed at the same inputs (b).
- `sambl check run --no-reuse`, `sambl check rerun --check <id> --full`, `final_verification_scope
  full`, the 14-day limit and "failed, interrupted, cancelled, timed-out and memory-cap results
  never count" stay as they are.
- Check scheduling, admission, slots and `max_heavy_jobs`: unchanged by this plan before run-392877
  landed. After it landed, stage-397920 (section 12) lets checks of light commands only skip the
  heavy-job slot; memory admission, the slot for every other check and `max_heavy_jobs` stay.
- `cargo ... -j 2` everywhere and the memory cap per check.

## 5. Expected times after

From the medians in section 1. The bins build is about 1 minute warm and about 6 minutes cold
before option c.

| Case | Before | After (choice A) | After (choice B) |
|---|---|---|---|
| Daemon-only plan Verify (only `packages/daemon` changed) | 53 min 52 s | about 52 min (fmt, check, clippy, bins, `cargo test --workspace` 28.5 min, UI build as producer, leak gate, briefs-loop, fake Coordinator, real-agent, mobile suite, phone e2e run; UI test, home cards, PWA, wire test reused) | about 49 min (mobile suite reused too) |
| UI-only plan Verify (only `packages/ui` changed) | 53 min 52 s | about 21 min warm / 26 min cold bins (UI install/build/test, leak gate, briefs-loop, home cards, PWA, real-agent, mobile suite, phone e2e run; every Rust command and the fake Coordinator e2e reused, given a full pass of them at main's Rust inputs; otherwise +31 min) | about 9-14 min (real-agent, mobile and phone e2e reused too) |
| Daemon-only worker change-only check | cold 7 min 48 s (check-397441), warm about 2 min 45 s (1 min 23 s + 1 min 17 s + 6 s) | about 2.5-3 min cold (sccache), about 2 min 15 s warm; UI commands skipped by guard | same |
| Red Verify from fmt, check, clippy, leak gate, UI or mobile | 30-50 min to the failure | at most about 7 min | same |

Queue wait comes on top. It shrinks as Verify holds the slot for less time; stage 5 measures it.
A daemon-only Verify stays long because `cargo test --workspace` stays (section 8).

## 6. Coverage choices (the user's answers)

Brief brief-397877 asked which coverage changes later stages may make:

- **A** (recommended): input reuse at full for every command except the real-Claude e2e and the
  phone suite/e2e (whole-tree reuse as today, per the plan notes); guards below full only.
- **B**: A, plus input reuse at full for the real-Claude and phone commands.
- **C**: guards below full only; full keeps whole-tree reuse.
- **D**: also skip at full by plan diff without an earlier pass.

**Answer (the user, 2026-12-05): A.** What that means for the later stages:

- Stage 2: path guards skip commands only below full (change-only, affected). At full every
  guarded command runs.
- Stage 3: the per-command input key (`[sambl inputs=...]`) goes on every command of kn-79372 and
  kn-357720 except `verify-permission-briefs-e2e.mjs`, `verify-coordinator-memory-e2e.mjs
  --real-claude` and every kn-357720 command (the mobile install, typecheck, jest, lint, gen:wire
  and the phone e2e). Those keep today's whole-tree key.
- Nothing is skipped at full by plan diff alone (D was not chosen).
- Section 5's column A holds: daemon-only Verify about 52 min, UI-only about 21-26 min.

## 7. Stage by stage

| Stage | Builds | Options |
|---|---|---|
| 1. stage-397834 (this doc) | measurements, input map, decisions | - |
| 2. stage-397838 Path guards and reordered lists (done: section 9) | `scripts/skip-if-untouched.mjs` + unit tests, `scripts/check-areas.json`, `scripts/rust-affected.mjs`; kn-79372/kn-357720 proposals: guards below full, `cargo check -p` changed+dependents with `-j 2`, `vitest related`, leak gate dry run in change-only, the new order within kn-79372, the shared `cargo build -p sambl-daemon -p sambl-cli -j 2`; measure whether the phone e2e's build becomes a no-op | a, d, e, f (knowledge part) |
| 3. stage-397839 Reuse by per-command input paths (done: section 10) | `verify_reuse.rs` key from `[sambl inputs=...]` tags and `scripts/check-areas.json` (`check_inputs.rs`); producers stay untagged instead of a `[sambl build]` rule; order by list kind not built; the knowledge text is ready in 10.3, proposed after landing and restart | b |
| 4. stage-397840 Warm Rust build (done: section 11) | daemon side built: `RUSTC_WRAPPER=sccache` for local check commands when sccache is found, a server per command, a capped cache the sweep keeps in bounds (`warm_build_mb`, `warm_build_dir`); the install is the user's (approval) | c |
| stage-397920 Light commands skip the heavy-job slot (after run-392877; done: section 12) | `[sambl light]` mark; a check whose commands that run are all light and run here takes no heavy-job slot, only memory admission; knowledge text ready in 12.3 | 1.3 |
| 5. stage-397841 Measure before/after, settle knowledge (done: section 13) | the cases of section 5 against section 1's numbers (13.1), coverage (13.2), the final kn-79372/kn-357720 text against v18 (13.3), the warm build (13.4) | all |
| 6. stage-397835 Verify plan | - | - |

## 8. The daemon unit-test binary (stage-397919, attempt-398156)

The binary of section 1.1 (`packages/daemon/src/lib.rs` tests, 1047 `#[test]`s, 1033 run, 4
ignored) measured per test, its cause found, the flakes of section 1.2 fixed. Result: **not
halved**; see 8.3 for why and 8.6 for what could.

### 8.1 How it was measured

libtest's `--report-time --format json` is nightly-only, but the test binary accepts `-Z
unstable-options` when `RUSTC_BOOTSTRAP=1` is set for the test process alone (so cargo's
fingerprints stay as they are). A wrapper in the worker's scratch folder ran `cargo test -p
sambl-daemon --lib -j 2 --no-run --message-format=json`, then the binary from `packages/daemon`
with `-Z unstable-options --report-time --format json`, stamped each line with the time since
start, and sampled free RAM, CPU busy and per-process CPU (`Win32_PerfFormattedData_PerfProc_Process`,
about every 2 s) meanwhile. All runs went through `sambl check run --where local --no-reuse` with
`cargo build -p sambl-cli -j 2` first (kn-80948), 16 test threads (the PC's 16 logical CPUs).

| Run | Check | Commit | Test wall | Summed test time | Failed | CPU busy (avg) | Free RAM (avg) |
|---|---|---|---|---|---|---|---|
| before | check-398159 | 58e0e0c7 | 36 min 45 s, of it 16 min 31 s asleep: **20 min 15 s awake** | 19 293 s (awake) | 5 (all `check_host`, the sleep) | 84% | 1.0 GiB |
| after | check-398250 | 60492513 without its `check_host` bounds | **21 min 22 s** | 20 354 s | 0 | 81% | 1.4 GiB |
| after, 32 threads | check-398419 | 456b9c0 | 20 min 55 s | 39 348 s | 2 (timing, see 8.5) | 72% | 1.6 GiB |

The PC suspended from 18:47:11 to 19:03:42 during the before run (Kernel-Power 42/107): every
test running then counts that time (`Instant` counts suspend on Windows), so 14 `check_host`
tests have 990 s taken off below, marked (*), and 5 of them failed by their own deadlines. No
suspend fell into check-371282, check-394463, check-397316 or check-397539 of section 1.2
(System event log): those were load failures.

### 8.2 Per module and slowest 20

Summed test seconds (each test's wall time, 16 at once):

| Module | Tests | Before | After |
|---|---|---|---|
| `tests` | 244 | 5778 s (30%) | 7624 s (37%) |
| `check_host_tests` | 34 | 4316 s (22%) | 3303 s (16%) |
| `cloud_tests` | 44 | 2891 s (15%) | 2860 s (14%) |
| `checks_tests` | 42 | 1185 s (6%) | 1132 s (6%) |
| `plan_base_tests` | 3 | 523 s (3%) | 629 s (3%) |
| `knowledge_sync_tests` | 11 | 495 s (3%) | 541 s (3%) |
| `knowledge_scope_tests` | 7 | 444 s (2%) | 398 s (2%) |
| `risky_tests` | 13 | 405 s (2%) | 444 s (2%) |
| `check_reuse_tests` | 5 | 392 s (2%) | 358 s (2%) |
| `knowledge_orphaned_tests` | 4 | 313 s (2%) | 298 s (1%) |
| `worktrees::tests` | 25 | 306 s (2%) | 365 s (2%) |
| `release_tests` | 6 | 231 s (1%) | 290 s (1%) |
| `prod_tests` | 5 | 221 s (1%) | 272 s (1%) |
| `fork_tests` | 6 | 208 s (1%) | 235 s (1%) |
| all | 1033 | 19293 s | 20354 s |

Slowest 20, before (with the same test's time after):

| # | Test | Before | After |
|---|---|---|---|
| 1 | `check_host_tests::a_check_on_a_mac_streams_output_and_exit_code_and_its_soft_memory_cap_kills_the_group` | 378 s (*) | 286 s |
| 2 | `check_host_tests::remote_setup_runs_once_and_again_only_when_the_lockfile_changes` | 336 s (*) | 278 s |
| 3 | `check_host_tests::a_remote_check_sees_uncommitted_and_untracked_files_and_leaves_the_checkout_alone` | 249 s (*) | 173 s |
| 4 | `check_host_tests::a_printing_remote_command_outlives_the_watchdog_but_not_its_own_limit` | 242 s (*) failed | 183 s |
| 5 | `check_host_tests::every_remote_setup_command_gets_the_checks_level` | 239 s (*) | 171 s |
| 6 | `plan_base_tests::switching_a_base_taken_from_another_plan_reaches_status_preview_land_and_a_restart` | 229 s | 273 s |
| 7 | `check_host_tests::remote_commands_get_the_checks_level_over_the_hosts_env_sh` | 186 s (*) | 149 s |
| 8 | `check_host_tests::a_check_switching_to_the_host_goes_before_checks_that_have_not_started` | 176 s (*) failed | 186 s |
| 9 | `check_host_tests::remote_commands_get_each_repos_stage_base_over_the_hosts_env_sh` | 171 s (*) | 122 s |
| 10 | `check_host_tests::upkeep_trims_remote_checkouts_of_gone_local_ones_and_old_caches_only_while_the_host_is_up` | 169 s | 148 s |
| 11 | `check_host_tests::remote_commands_get_each_repos_plan_base_and_can_diff_against_it` | 168 s (*) | 116 s |
| 12 | `check_host_tests::checks_after_landing_run_on_the_host_in_a_shared_remote_checkout` | 161 s (*) | 93 s |
| 13 | `plan_base_tests::plan_base_through_the_cli_switches_status_preview_and_land_or_refuses` | 158 s | 198 s |
| 14 | `cloud_tests::a_conflict_changes_nothing_and_the_session_merges_the_new_plan_tip` | 145 s | 144 s |
| 15 | `fork_tests::the_fork_and_its_source_land_one_after_the_other_in_either_order` | 143 s | 154 s |
| 16 | `check_host_tests::a_verify_plan_check_waits_for_the_host_and_runs_there_once_it_answers` | 142 s | 91 s |
| 17 | `check_host_tests::a_timeout_or_a_cancel_kills_the_remote_command` | 142 s | 90 s |
| 18 | `check_host_tests::a_command_killed_at_the_memory_cap_is_reported_as_a_cap_hit_not_as_exit_143` | 138 s | 92 s |
| 19 | `check_host_tests::remote_commands_get_the_released_commit_when_the_host_has_it` | 137 s (*) | 102 s |
| 20 | `cloud_tests::a_failing_intake_check_goes_back_for_a_second_round_that_passes` | 137 s | 131 s |

Slowest 20, after (with the same test's time before):

| # | Test | After | Before |
|---|---|---|---|
| 1 | `check_host_tests::a_check_on_a_mac_streams_output_and_exit_code_and_its_soft_memory_cap_kills_the_group` | 286 s | 378 s |
| 2 | `check_host_tests::remote_setup_runs_once_and_again_only_when_the_lockfile_changes` | 278 s | 336 s |
| 3 | `plan_base_tests::switching_a_base_taken_from_another_plan_reaches_status_preview_land_and_a_restart` | 273 s | 229 s |
| 4 | `plan_base_tests::plan_base_through_the_cli_switches_status_preview_and_land_or_refuses` | 198 s | 158 s |
| 5 | `check_host_tests::a_check_switching_to_the_host_goes_before_checks_that_have_not_started` | 186 s | 176 s |
| 6 | `check_host_tests::a_printing_remote_command_outlives_the_watchdog_but_not_its_own_limit` | 183 s | 242 s |
| 7 | `check_host_tests::a_remote_check_sees_uncommitted_and_untracked_files_and_leaves_the_checkout_alone` | 173 s | 249 s |
| 8 | `check_host_tests::every_remote_setup_command_gets_the_checks_level` | 171 s | 239 s |
| 9 | `tests::partially_landed_plan_retries_only_remaining_repos` | 162 s | 105 s |
| 10 | `tests::landing_refuses_when_preview_shas_changed` | 161 s | 105 s |
| 11 | `plan_base_tests::a_base_switch_that_would_carry_the_old_base_along_is_refused` | 157 s | 136 s |
| 12 | `fork_tests::the_fork_and_its_source_land_one_after_the_other_in_either_order` | 154 s | 143 s |
| 13 | `tests::refused_landing_sends_no_message` | 153 s | 106 s |
| 14 | `tests::landing_never_pushes` | 153 s | 102 s |
| 15 | `check_host_tests::remote_commands_get_the_checks_level_over_the_hosts_env_sh` | 149 s | 186 s |
| 16 | `check_host_tests::upkeep_trims_remote_checkouts_of_gone_local_ones_and_old_caches_only_while_the_host_is_up` | 148 s | 169 s |
| 17 | `tests::max_workers_caps_a_parallel_group_and_keeps_its_barrier` | 147 s | 97 s |
| 18 | `tests::multi_repo_landing_moves_nothing_when_one_repo_fails_validation` | 146 s | 94 s |
| 19 | `cloud_tests::a_conflict_changes_nothing_and_the_session_merges_the_new_plan_tip` | 144 s | 145 s |
| 20 | `tests::resolution_stage_then_land_succeeds` | 137 s | 96 s |

Run to run, a test's time moves by about 30% either way with the machine's load (`tests::` 5778
s then 7624 s with no change to it); the sums are the measure, single tests are not.

### 8.3 What grew since November, and why it is slow

- **The 16 threads are full from the first minute to the last**: the wall time is the summed test
  time over 16 (19 293 s / 16 = 20 min). No long tail, no global test mutex, no few slow tests
  holding the end: what matters is the work of all of them.
- **More and heavier tests**: 721 `#[test]`s on 2026-11-01, 792 on 11-25, 997 on 12-01, 1047 now.
  The new ones are mostly whole-flow integration tests: `check_host_tests` (34, fake ssh + Git for
  Windows `sh` running the real runner script; each 90-380 s here), `cloud_tests` (44, 50-145 s),
  `check_reuse_tests`, `plan_base_tests` (3 tests, 520-630 s together).
- **The cost is git processes the daemon code starts, under Defender.** A git shim on PATH counted
  per test (alone): `landing_never_pushes` 163 git calls, `stale_sweep_reports...` 179,
  `snapshot_marks_repos_a_landed_plan_never_changed` 233, `cloud_tests::a_conflict...` 186,
  `checks_tests::a_verification_after_a_pass...` 153, the two `check_host` tests measured 178 and
  195 (+ their `sh` processes). Almost all from the code under test (`rev-parse --show-toplevel`
  24-52 per test, `status`, `worktree list`, `rev-parse --verify`, `merge-base`), a few from the
  fixtures (`init`, `config`, `add`, `commit`). About 130 ms per git call on this PC.
- **Where the CPU goes** (after run, per-process samples over its 21 min, in cores): Defender
  `MsMpEng` **2.74**, the cloud file-sync client 1.65, browsers/webviews 1.3, Claude Code panes
  0.6, the test binary itself 0.55, git 0.53 (short-lived processes are undercounted by sampling),
  System 0.41, sambld 0.34, Spotify 0.4. With one test alone, Defender added about 10 core-s and
  System 7 for git's own 3 (`landing_never_pushes`, 163 git calls). The test code is cheap; each
  process start and each file a test writes under `%TEMP%` is scanned.
- **Load decides the rest.** The same binary ran in 574 s in check-394513 and 1850 s in
  check-382840 (section 1.1's 5 checks); November's 5-8 minutes were 786-929 tests on a quieter PC.
  CPU stayed at 72-93% busy here; other plans' builds, file sync and agents share it.

### 8.4 Changed (test-only, commit 60492513)

- **PowerShell panes -> `cmd.exe`.** `worker_shell_still_finds_cli_and_inherits_attempt_identity`
  (red in check-397316 and check-397539: the pane showed only PowerShell's title after 30 s),
  `orchestrator_shell_can_target_another_plan_by_run_id` and `ordinary_pane_in_any_directory_can_call_sambl`
  start `cmd.exe /d /c` (PowerShell's start alone costs about 2 s of CPU on an idle PC). cmd puts
  the command it runs into the window title, so these tests read the pane without its titles
  (`without_titles`); limits 60, 60 and 30 s (failure bounds only). The long-lived panes of six
  `tests::` tests and of `plan_notes_tests` are `ping -n 61` under cmd instead of `Start-Sleep 60`.
- **Fake ssh** (`packages/test-fakes/src/fake_ssh.rs`): finds Git for Windows' `sh.exe` beside the
  `git.exe` on PATH instead of running `git --exec-path` on every call (29-31 git processes per
  `check_host` test; `git --exec-path` stays the fallback).
- **`check_host_tests` bounds**: `settle_long` 180 -> 600 s, `wait_for` 60 -> 180 s. Failure
  bounds only: a passing run waits as before. `remote_checks_run_while_the_local_heavy_slot_is_busy`
  timed out at 180 s in check-371282 (35-minute lib run, no suspend), three remote checks queued on
  two slots with each fake sync taking 28-41 s under load (kn-144198).
- **Already fixed before this stage**, checked: `memory_tests::a_restarted_daemon_reopens_its_budget_job...`
  (89fd3a61, compares two live commit reads within 64 KiB), `cmdline_tests::cmdline_omp_orchestrator_context_loses_knowledge_bodies_not_the_index`
  (8a2e7264, 500 chars of headroom). Both passed in both runs.
- No test removed or ignored; no product code changed.

### 8.5 Not changed, and why

- **Test threads**: 32 threads (`-- --test-threads 32`, check-398419) ran in 20 min 55 s against 21 min 22 s
  at 16: each test took twice as long (39 348 s summed), CPU stayed at 72% busy, and two timing
  tests failed (`check_host_tests::a_printing_remote_command_outlives_the_watchdog_but_not_its_own_limit`,
  `checks_tests::a_child_holding_the_output_open_does_not_hold_up_a_finished_local_command`, 12.5
  s). The limit is not CPU but how fast this PC starts and scans processes and files (Defender's
  2.45 cores); more threads only queue there. Kept at the default 16.
- **Sleeps and polls**: the tests' own waits are 50-100 ms polls and a few `sleep 2-4`/`sleep 10`
  commands that are what the test checks (watchdog, peak memory sample). With every thread busy
  and process starts the limit (32 threads gained nothing), idle waits are not what fills the 20
  minutes.
- **The daemon's git calls** (e.g. `rev-parse --show-toplevel` 24-52 times per test): fewer would
  be a product change, outside this stage (spec item 5).
- **Fixture repos from a template** instead of `init`/`config`/`add`/`commit`: 5-6 of 150-230 git
  calls per test, not worth the churn.
- **Splitting `check_host`/`cloud` into their own binary**: cargo runs test binaries one after the
  other, and the work stays the same.

### 8.6 What could halve it (untested; for the Coordinator, brief-398244)

1. **Defender exclusions** for the test scratch (`%TEMP%\sambl-*`) and the checkouts' `target`
   folders, perhaps `git.exe`/`sh.exe` as processes: Defender is the largest single CPU user of a
   run. The user's machine and a security trade-off; admin rights.
2. **A plan for fewer git calls in the daemon**: cache `toplevel` per path for a command, read
   refs from files as `branch_tip_from_files` already does, batch `rev-parse --verify`. Speeds up
   the live daemon as well.
3. Ambient load during checks (file sync 1.65 cores, browsers, other agents) is not the
   suite's: pausing file sync during a Verify would give that back.

Other open item:

- **Light commands take the heavy-job slot** (fmt, the leak gate, lint). Admission code, after
  run-392877.

## 9. Applied in stage 2 (stage-397838)

**Scripts** (all Node, no dependencies, `node --test` tests on a scratch git repo):

- `scripts/check-areas.json`: the input areas of section 2. `rust` (the Rust inputs incl. the
  `knowledge-secrets.fixture.json` the daemon includes), `rust-fmt` (`**/*.rs`, toolchain, rustfmt
  config), `wire` (`packages/wire/` + the workspace Cargo files), `ui` (`packages/ui/`,
  `packages/wire/` for `daemon-auth.test.ts`, `apps/shell/tauri.conf.json`,
  `apps/mobile/src/plans/order.ts`), `mobile`, `checks` (the guard scripts) and `export`. Stage 3
  reads the same file.
- `scripts/skip-if-untouched.mjs`: the contract of section 3a, `node scripts/skip-if-untouched.mjs
  --area=<a>[,<b>] [--paths=<glob>,...] [--not-at=<level>,...] || <command>`. It skips (exit 0)
  only at `hotfix`, `change-only` or `affected` when no file of the areas changed since
  `SAMBL_STAGE_BASE` (else `SAMBL_BASE`), committed, uncommitted and untracked files counted
  (`git diff --name-only --no-renames <base>` plus `git ls-files --others --exclude-standard`, run
  in the repo's top folder, so `cd packages/ui && ...` sees the same paths). It prints one line,
  `skip-if-untouched: skipped: none of rust changed since a66eaac22d (SAMBL_STAGE_BASE), level
  change-only`, or the first changed file and `runs`. Full, `release`, any other or no level, no
  base, an unknown base commit, an unknown area or argument and any exception exit 1: the command
  runs. Where this differs from the stage spec, the doc won: `--area` + `||` instead of `--paths
  ... -- <command>`, and the file sits in `scripts/`, as section 3a and 7 name it.
- `scripts/rust-affected.mjs <cargo subcommand> [args]` (option e): below full, `cargo <sub> -p
  <changed crates> -p <their dependents> [args]` from `cargo metadata --no-deps --offline`
  (dev-dependencies count; `sambl-shell` never). Nothing of `rust` changed: prints `skipped: ...`
  and exits 0. A changed file of `rust` outside the crates (`Cargo.toml`, `Cargo.lock`,
  `rust-toolchain.toml`, the daemon's fixture in `packages/ui`), full, no base or any error: `cargo
  <sub> --workspace --exclude sambl-shell [args]`, today's command. Measured on this checkout's
  graph: `packages/daemon` -> daemon, cli; `packages/cli` -> cli; `packages/journal` -> journal,
  daemon, cli; `packages/wire` -> wire, journal, daemon, harness-omp, cli; `packages/natives` ->
  natives, journal, test-fakes, daemon, harness-claude, cli.

**kn-79372** (kp-397967, then kp-398130 on top of v14 from run-397624 after it landed; auto-accepted, pending landing on this plan). `G(a)` = `node
scripts/skip-if-untouched.mjs --area=a ||`:

| List | Commands, in order |
|---|---|
| change-only | `G(rust-fmt) cargo fmt --all -- --check`; `node scripts/public-export/export.mjs --dry-run --source HEAD`; `if exist scripts\rust-affected.test.mjs (G(checks) node --test scripts/skip-if-untouched.test.mjs scripts/rust-affected.test.mjs)`; `G(ui) pnpm --filter sambl-ui exec vitest related --run {changed_files}`; `if exist scripts\rust-affected.mjs (node scripts\rust-affected.mjs check --all-targets -j 2) else (cargo check --workspace --all-targets --exclude sambl-shell -j 2)`; `G(rust) cargo test -p {changed_packages} --lib -j 2 -- {test_filter}` |
| affected | `G(wire) cargo test -p sambl-wire -j 2`; `G(ui) pnpm --filter sambl-ui build`; `G(rust) cargo clippy --workspace --all-targets --exclude sambl-shell -j 2`; `G(rust) cargo test -p {changed_packages} -j 2` |
| full | `pnpm --dir packages/ui install --frozen-lockfile --prefer-offline`; `pnpm --filter sambl-ui test`; `node --test scripts/public-export/export.test.mjs`; `cargo test --workspace --exclude sambl-shell -j 2`; `cargo build -p sambl-daemon -p sambl-cli -j 2` |
| e2e | unchanged, no guards: briefs-loop, home cards, PWA, fake Coordinator, and v14's `verify-phone-v6-shots.mjs` and `verify-phone-chat-shots.mjs` |
| real-agent | unchanged, no guards: permission briefs, Coordinator memory `--real-claude`, and v14's `verify-agent-replies-e2e.mjs` (with its `set "VERIFY_OUT=..."`) |

**kn-357720** (kp-398132): only the phone e2e changes, to `cargo build -p sambl-daemon -p sambl-cli -j 2 && pnpm --dir apps/mobile web:export && node apps/mobile/scripts/verify-mobile-web-e2e.mjs`: the same build command as kn-79372's bins step, so the same feature unification.

Choices made while applying it:

- **Full runs every command.** A full check runs change-only + affected + full (`runs_at`), so
  the guarded fmt, cargo check, clippy, wire test and UI build run there with their guards
  answering `runs`. The full list no longer repeats clippy and the UI build (their unguarded copies
  would run twice at full), and `cargo build -p sambl-cli` is gone (folded into the bins build).
- **No guards on e2e, real-agent or kn-357720.** Those lists run only at full, where a guard
  always runs its command, so a guard there would cost characters and change nothing. The
  real-Claude e2e and the phone suite and e2e run exactly as before.
- **Branches without the scripts** (open plans that have not merged `main` yet): a missing guard
  makes `node` exit 1, so `||` runs the command. A missing `rust-affected.mjs` or test file is
  caught by `if exist ... else (...)`, which falls back to today's `cargo check --workspace`.
  Checked under `cmd.exe /d /s /c` as the daemon runs commands.
- **Bins build after `cargo test --workspace`** (option d's "right before the e2e group", not
  option f's items 5/6). `cargo test --workspace` already builds `target/debug/sambl.exe` for the
  daemon tests (`packages/cli` has integration tests, so cargo builds its binary before any test
  runs), and the e2e scripts then copy the plain build, not the test-feature one.
- **`vitest related`**: vitest resolves `related` paths against its root, `packages/ui`, so
  `{changed_files}` must be `src/x.tsx`, as workers already wrote them for `vitest run`. A changed
  `package.json`, `vite.config.ts` or setup file is a `forceRerunTriggers` match and runs the whole
  suite. No `--passWithNoTests`: a repo-relative path would then pass with zero tests unseen.
- **`-j 2`** is now on every cargo command of the lists (plan notes); clippy stays
  workspace-wide (section 3 chose `rust-affected` for `cargo check` only).
- **Leak gate in change-only** (option f): 16 s in every worker check.

**Measured** (stage checks of this attempt, both through `sambl check run --level change-only` with
the change-only list's placeholders filled in):

- **check-397981, docs-only edit** (scripts committed since the stage base, `docs/` uncommitted;
  65 min queue wait first). The guarded fmt, `vitest related`, `rust-affected` cargo check and
  `cargo test -p sambl-daemon --lib` each printed `skipped: none of <area> changed since
  a66eaac22d (SAMBL_STAGE_BASE), level change-only` and passed in 0-1 s. The leak gate ran (32 s),
  and the guard tests ran (13 s) because their own area changed. Before, the same list would have
  run a cold `cargo check --workspace` plus a cold `cargo test --lib` (7-8 minutes, section 1.5).
- **check-398135, after merging `main`** (27293f67 brought 7 files in `packages/daemon` and 6 in
  `packages/ui/scripts`). Every guard answered `runs`: fmt 19 s, `vitest related` 1 min 32 s,
  `rust-affected` chose `cargo check -p sambl-daemon -p sambl-cli --all-targets -j 2` (1 min 49 s),
  and `cargo test -p sambl-daemon --lib` took 4 min 2 s. The same guard with
  `SAMBL_CHECK_LEVEL=full` printed `level full: runs`. A merge of `main` inside a stage counts as
  that stage's change, as it should: it can break the stage's code.
- **Option d.** After `cargo build -p sambl-daemon -p sambl-cli -j 2` (8 min 56 s cold),
  `cargo build -p sambl-daemon -j 2` (today's phone e2e prefix) recompiled for 40 s: building
  sambl-daemon alone unifies features differently. Repeating the same `-p sambl-daemon -p
  sambl-cli` build took 1.5 s (check-398135). So the phone e2e keeps its own build prefix, with the
  bins step's package set: a no-op after the bins step, and a real build when it runs alone or
  after reuse skipped the bins step.
- **`vitest related` on a central module** (`src/briefs-model.ts`) ran 97 test files, most of the
  suite: 5 min 23 s with `--maxWorkers=2` on a busy PC (check-397981) and 1 min 32 s in check-398135.
  For a leaf file it runs a few specs. It never runs fewer specs than `vitest run` with the same
  files.

## 10. Applied in stage 3 (stage-397839, attempt-398481)

### 10.1 What the daemon does now

Option b as built (details: docs/daemon-ops.md, "Reuse by inputs"):

- **Syntax.** A test command declares its inputs in its own annotation: `[sambl
  inputs=area:rust,scripts/rust-affected.mjs] <command>`, next to `no-output=` and
  `command-limit=` if it has them. Paths are repo-relative with forward slashes (`dir/`, a file,
  a `*`/`?`/`**` pattern, read like `scripts/check-areas.json`), or `area:<name>` from the repo's
  `scripts/check-areas.json`, the file the guards read. An unknown key in the annotation is
  still an error (a typo never silently drops the limit or the inputs).
- **Key.** The Git ids of those paths in the tree the check already hashes (stage check: the work
  tree with uncommitted and untracked files; Verify: HEAD after the merge), from one `git ls-tree
  -r -t` per repo (outside the lock for a stage check). A folder is its tree id, a file its blob
  id, a pattern a SHA-256 of the files it matches, a missing path `-`. The ids are stored on the
  step (`CheckCommand::inputs`, a new wire field), so later checks and a restarted daemon compare
  with them. Same command text, entry version, level rule, 14 days, evidence rules, `--no-reuse`
  and `rerun --full` as before; a full run still records the ids, so it counts as evidence later.
- **What a reader sees.** The step: `unchanged since check-N: packages/wire, Cargo.lock (passed at
  full, 2 h ago)` in the log (`# not run: ...`), `sambl check status` and the Checks view (the
  step's detail, no UI change needed). The repo line: `the merge of main brought changes; 3
  commands are not run: their own inputs are unchanged since an earlier pass`, and a Verify log
  says `its other commands run`.
- **Fallbacks to the whole tree:** no `inputs=`; an area the file does not give (the log names
  the command); a tree Git cannot list. `sambl check run --commands '<cmd>'` takes the inputs of
  the entry that lists the same bare command.
- **Producers stay untagged** instead of the `[sambl build]` rule of option b: the UI install,
  `pnpm --filter sambl-ui build` and `cargo build -p sambl-daemon -p sambl-cli -j 2` keep the
  whole-tree key, so they run whenever anything changed and `dist/` and `target/debug` are never
  stale for the e2e steps after them. The rule would only save them when every later step is
  reused too (a docs-only change); left for later. Ordering by list kind (option f, daemon part)
  is not built either.
- **Known limit below full:** a guarded command that its guard skipped exits 0, so it is
  recorded as a pass at its input ids, at change-only or affected. A later check below full
  with the same ids reuses it even where its own guard would have run it (its stage base differs).
  The same holds for the whole-tree key today, only rarer. Full never guard-skips, so evidence
  at full (Verify, `--final`, after landing) is always a real run. A fix for later: the daemon
  could leave out a step whose output says `skip-if-untouched: skipped`.

### 10.2 Tests

`check_inputs` (unit: patterns, ids, area resolution, multi-repo paths), `check_reuse_tests`
`a_command_with_inputs_is_reused_while_its_inputs_are_unchanged` (docs-only commit: every tagged
command reused, the untagged one runs; uncommitted UI change: only the UI command runs; daemon
change: the UI command is reused; an untracked file under `packages/wire`, a changed `Cargo.lock`,
a new entry version, a higher level and `--no-reuse` all run it) and
`an_unknown_area_keys_on_the_whole_tree_and_given_commands_take_the_listed_inputs`, and
`checks_tests` `a_verification_after_the_base_moved_runs_only_commands_whose_inputs_changed` (case
3 of the stage: a Verify retry after main moved in docs, then in `packages/ui`, then in
`packages/daemon`). The test repo uses this repo's real `scripts/check-areas.json`. They passed
in check-398528 (42 tests incl. every `verify_reuse` and `check_reuse_tests` test, 7 min 56 s,
plus `cargo test -p sambl-wire`), and the whole full list (16 commands incl. `cargo test
--workspace` 45 min 44 s, the UI and phone suites after the wire change) passed in check-398568
(61 min 40 s).

The acceptance, as corrected by the orchestrator (message-398500): under answer A the kn-357720
(apps/mobile) commands keep the whole-tree key, so a `packages/ui`-only commit reruns them at
full. What is shown instead: after a `packages/ui`-only change the Rust commands are reused and
the UI ones run; after a `packages/daemon`-only change the UI ones are reused and the Rust ones
run (the tests above, in test daemons; not on the live daemon, which runs this code only after
`scripts\restart-sambl.cmd`).

### 10.3 Ready text for kn-79372 and kn-357720 (superseded by 13.3, which is written against v18)

The live daemon before this plan treats `inputs=` as an unknown limit: it refuses the write or
skips the command. So the orchestrator proposes this after the plan landed and the daemon was
restarted (plan notes). kn-79372, on top of v16, with `sambl workspace knowledge propose --section
test-commands --replace kn-79372` and the lists below, one `--<list>` flag per command (`G(a)` =
`node scripts/skip-if-untouched.mjs --area=a ||`, written out in full):

| List | Commands, in order |
|---|---|
| change-only | `[sambl inputs=area:rust-fmt,Cargo.toml] G(rust-fmt) cargo fmt --all -- --check`; `node scripts/public-export/export.mjs --dry-run --source HEAD`; `[sambl inputs=area:checks] if exist scripts\rust-affected.test.mjs (G(checks) node --test scripts/skip-if-untouched.test.mjs scripts/rust-affected.test.mjs)`; `G(ui) pnpm --filter sambl-ui exec vitest related --run {changed_files}`; `[sambl inputs=area:rust,scripts/rust-affected.mjs] if exist scripts\rust-affected.mjs (node scripts\rust-affected.mjs check --all-targets -j 2) else (cargo check --workspace --all-targets --exclude sambl-shell -j 2)`; `G(rust) cargo test -p {changed_packages} --lib -j 2 -- {test_filter}` |
| affected | `[sambl inputs=area:wire] G(wire) cargo test -p sambl-wire -j 2`; `G(ui) pnpm --filter sambl-ui build`; `[sambl inputs=area:rust] G(rust) cargo clippy --workspace --all-targets --exclude sambl-shell -j 2`; `G(rust) cargo test -p {changed_packages} -j 2` |
| full | `pnpm --dir packages/ui install --frozen-lockfile --prefer-offline`; `[sambl inputs=area:ui] pnpm --filter sambl-ui test`; `[sambl inputs=area:export] node --test scripts/public-export/export.test.mjs`; `[sambl inputs=area:rust] cargo test --workspace --exclude sambl-shell -j 2`; `cargo build -p sambl-daemon -p sambl-cli -j 2` |
| e2e | `[sambl inputs=area:rust,area:ui] cd packages/ui && node scripts/verify-briefs-loop-e2e.mjs`; `[sambl inputs=area:ui,docs/mockups/v4/] cd packages/ui && node scripts/verify-home-cards.mjs`; `[sambl inputs=area:ui] cd packages/ui && node scripts/verify-pwa.mjs`; `[sambl inputs=area:rust,packages/ui/scripts/,packages/ui/package.json] cd packages/ui && node scripts/verify-coordinator-memory-e2e.mjs`; `[sambl inputs=area:ui] cd packages/ui && node scripts/verify-phone-v6-shots.mjs`; `[sambl inputs=area:ui] cd packages/ui && node scripts/verify-phone-chat-shots.mjs` |
| real-agent | unchanged, no inputs (answer A): permission briefs, Coordinator memory `--real-claude`, agent replies |

Why each is untagged where it is: the leak gate reads every tracked file; the commands with
`{placeholders}` only run as a worker's filled-in `--commands`, which never match the listing;
the UI install, UI build and bins build are producers (10.1); the real-agent ones keep the
whole tree by answer A. The guard prefix is part of the command text, so the tagged guarded
commands keep the same key text at every level.

**kn-357720: no change** (answer A: the phone install, typecheck, jest, lint, gen:wire and phone
e2e keep the whole-tree key). The body of kn-79372 gets one more sentence: "Commands with
`[sambl inputs=...]` are reused at any level while the Git ids of those paths (areas from
scripts/check-areas.json) are unchanged since an earlier pass (docs/daemon-ops.md, Reuse by
inputs); producers (installs, builds) and the leak gate keep the whole-tree key."

Expected effect (section 5, column A) once proposed: a UI-only plan's Verify reuses fmt, cargo
check, clippy, `cargo test --workspace`, the wire test and the fake Coordinator e2e from a full
pass at main's Rust inputs; a daemon-only plan's Verify reuses the UI test, home cards, PWA, the
two phone shot scripts and the export test. The first check after the proposal runs everything
(new entry version).

## 11. Applied in stage 4 (stage-397840, attempt-398620)

### 11.1 What the daemon does now

Option c as chosen in 3c: **sccache as `RUSTC_WRAPPER`** for check commands
run on this PC (`packages/daemon/src/warm_build.rs`; operations:
docs/daemon-ops.md, "Warm Rust build").

- **Env per command** (`run_step`, local commands only): `RUSTC_WRAPPER=<sccache>`,
  `SCCACHE_DIR=<cache>`, `SCCACHE_CACHE_SIZE=<cap>M`, `SCCACHE_SERVER_PORT=<a port
  free at the command's start>`. No `CARGO_TARGET_DIR`: the target stays the
  checkout's own, so kn-80948 (sambl-cli beside the daemon test binary), the
  e2e scripts' `target\debug` and trim-on-settle are unchanged.
- **A sccache server per command.** sccache's server, not its client, starts
  rustc. A server started by the command lives in the command's kill-on-close
  job, under the check's memory cap and the daemon budget, and dies with the
  command (`ReapJob::terminate`), so rustc can never run outside the check
  that asked for it, and no check's server compiles for another (its own
  port). Admission (run-392877) keeps sizing per command from its last 5
  peaks: those peaks now include the server; warm runs peak lower (a hit
  starts no rustc), and a run after the cache was deleted is still capped by
  `-j 2` and the check's memory cap.
- **Cache folder and cap**: `<worktree root>\sambl-warm-build\<journal id>`,
  5 GiB (`warm_build_dir`, `warm_build_mb`; 0 = off; 8 GiB until message-406071 lowered it for this PC's free commit and C: space). sccache evicts least
  recently used entries to stay under the cap. The sweep deletes the folder
  when the warm build is off, when free space ran short (the low-space sweep
  of run-83813), or above its cap by a quarter; never while any check runs
  (sweep skips, `claim_removal` refuses), and a check that starts while it is
  being deleted runs without the warm build. Per-checkout trim on settle
  never touches it (it is outside every checkout).
- **Off** (commands run exactly as before) when sccache is not on the
  daemon's PATH or in `~/.cargo/bin`, when the daemon has its own
  `RUSTC_WRAPPER`, with `warm_build_mb 0`, and in test daemons unless a test
  sets a wrapper. A check with a command naming cargo logs which it is.
- **Check host**: local only; remote commands get none of it.
- **Not cached by sccache**: the workspace crates (incremental), build
  scripts and proc-macro crates (linked). They compile in every fresh
  checkout; everything else of the ~200 crates comes from the cache.
- **Rejected on the way**: a kept per-workspace `CARGO_TARGET_DIR`. Besides
  3c's reasons, cargo names workspace crates' artifacts by their path
  relative to the workspace root, so every checkout of one workspace shares
  the same artifact files and fingerprints; freshness is by mtime, so a
  checkout whose sources are older than another checkout's last build would
  take that build's crates as fresh and test the wrong code.

### 11.2 Tests

`warm_build::tests` (on/off for each reason, the env a command gets and no
`CARGO_TARGET_DIR`, sccache found on PATH before `CARGO_HOME\bin`, the trim
reasons) and `warm_build_tests`:
`a_check_command_gets_the_warm_build_and_keeps_the_checkouts_target_dir`,
`a_check_without_the_warm_build_runs_as_before` (test daemon default, no
sccache, `warm_build_mb 0`, no cargo command: inherited env and no log line),
`the_sweep_keeps_the_warm_cache_in_bounds_and_never_takes_it_from_a_running_check`.
Passed in check-405570 with the other `checks_tests`/trim tests, `sambl-wire`,
`sambl-journal` and the CLI settings tests.

### 11.3 Steps for stage 5 (stage-397841; measured in 13.4)

The measurement of this stage's acceptance moved to stage 5: on 2026-12-06
sccache was not installed (approval brief-398624 open) and the PC was near
its commit floor (the full list failed twice in `cargo check` with rustc
refused memory: check-405592, check-405637). Steps, once sccache is in
`~/.cargo/bin`:

1. **Daemon.** Best after this plan landed and `scripts\restart-sambl.cmd`
   ran (the user's call): the check log then shows `# warm Rust build:
   RUSTC_WRAPPER=...`. Before that, the live daemon sets nothing, so put the
   variables in front of each command yourself (cmd.exe, no space before
   `&&`): `set RUSTC_WRAPPER=%USERPROFILE%\.cargo\bin\sccache.exe&& set
   SCCACHE_DIR=<SAMBL_SCRATCH_DIR>\sccache&& set SCCACHE_CACHE_SIZE=5120M&&
   set SCCACHE_SERVER_PORT=4231&& <command>`.
2. **Two fresh checkouts** of the same commit (the plan branch tip), as plain
   clones in `SAMBL_SCRATCH_DIR` (no worktrees, no `target`): `git clone -q
   <plan checkout> %SAMBL_SCRATCH_DIR%\warm-a` and the same into `warm-b`.
   Both use the same registry sources, so the second can only win through the
   cache.
3. **Run in each, A first, then B** (each a check, `-j 2`, no reuse):
   `sambl check run --where local --no-reuse --commands "cd /d <clone> &&
   cargo test -p sambl-daemon --lib -j 2 -- warm_build && cargo check -p
   sambl-daemon -p sambl-cli --all-targets -j 2 && sccache --show-stats"`
   (the change-only daemon shape of section 1.5; `--show-stats` reaches the
   command's own server while it is still up).
4. **Compare**, per clone: the step's wall time and cargo's `Finished ... in`
   lines; the `Compiling` and `Checking` line counts (`findstr /c:"Compiling"
   <log> | find /c /v ""`); sccache's `Cache hits` and `Cache misses` for
   Rust. Against section 1.5's before: check-397441, 7 min 13 s, of it 7 min
   3 s compiling 203 crates, then `cargo check` 115 crates in 33 s. cargo still
   prints a `Compiling` line for a crate sccache served, so the real
   compiles are the misses: B should miss only the workspace crates (8),
   build scripts and proc-macro crates; A fills the cache (all misses).
5. **Also note**: the step's peak commit (`sambl check status --check <id>
   --json`, `results[].peak_commit`) A against B, and the cache folder's
   size after A. Then delete both clones (scratch) and leave the cache.

If B misses most dependencies too (absolute paths in some crates' hashes),
say which (`SCCACHE_LOG=debug`), and consider 3c's fallback.

## 12. Applied: light commands skip the heavy-job slot (stage-397920, attempt-405785)

Section 1.3's queue wait (median 9 min 46 s, p90 20 min for the newest stage checks) also held
back checks that run only seconds of fmt or the leak gate. Built after run-392877 landed, inside
its admission model (operations: docs/daemon-ops.md, "Light commands take no slot"), and fitted
into run-405641's heavy-check queue when main was merged (12.4).

### 12.1 What the daemon does now

- **How a command is known to be light: a per-command mark**, `[sambl light] <command>`, in the
  same annotation as `inputs=` and the limits (`[sambl light inputs=area:export] ...`): a bare
  word, not `light=yes`. Chosen over a built-in list matched on the command text, because the list
  would guess: a lint or a typecheck is light here and heavy in another workspace. The mark is
  explicit, per workspace, and parsed where `inputs=` already is. A `--commands` text takes the
  mark of the test-commands entry that lists the same bare command (as with its inputs), or
  carries its own. It is recorded on `CheckCommand::light` (a new wire field).
- **Whole check, not split.** A check takes no heavy-job slot when every command that runs is
  light and runs on this PC, and it has no setup step to run (one light by its expected peak
  counts, 12.4). "Runs" excludes reused commands and the Verify merge step. Such a check goes to
  the pool `Pool::Light` (`checks.rs`). That covers
  both cases of the goal: a check of only fmt and the leak gate, and a reused check with only
  those left (its heavy commands unchanged since an earlier pass). A check that mixes light and
  heavy commands takes the slot as a whole, in its order, as before. That is the simpler choice.
  Splitting would run the leading light commands before queueing, and a check started that way
  would jump the queue: a check that gave its slot up queues ahead of every check that has not
  started. A light command between two heavy ones would also make a started check give up its
  slot, bringing back the 56-minute wait of 2026-12-04.
- **Still memory admission, at the commit floor (run-392877, run-405641; 12.4).** The light
  pool has no slots, but each light check waits for memory (`start_light_memory_hold`): the
  commit floor plus its estimate, "starts anyway" only short of RAM when nothing of Sambl that
  could free memory runs, the settle time, and the `memory-wait` brief. A marked command's
  estimate is its known peak's, else at most 1 GiB (`memory::LIGHT_COMMAND_PEAK`, less when its
  kind says so); `check_memory_estimate_mb` does not raise it. A light check's job keeps its cap
  (no heavy share), and a running one counts as running for the "could free memory" rule
  (`running_any`). Light checks start each on its own memory, not in turn. A later command and an
  out-of-memory retry ask for their memory like any started check's (`answer_memory_asks`, light
  rule).
- **The check host** (run-409886 on main: battle's override sends cargo check, clippy and the
  cargo suites to the host and keeps fmt, the leak gate, node tests and pnpm here): what counts is
  the commands that run here. When those are all light, they run in `Pool::Light` (no heavy-job
  slot, still memory admission, whose estimate then covers only them) and the others on the host
  in its remote slot, as before; `no_slot` says "its one command that runs here is light ([sambl
  light]): here it takes no heavy-job slot and only waits for memory; the other N run on the check
  host in its slot". A light command placed on the host runs there in the remote slot. A remote
  step that runs here after a fallback (host down) is not light: the check queues for the
  heavy-job slot before it (`local_pool` in `checks.rs`). A host already known down when the
  check is placed (`Placement::falls_back`) makes its remote commands count as commands here, so
  such a check takes the slot as a whole from the start instead of starting slotless and jumping
  the slot queue as a started check later. A heavy command kept here makes the
  check take the slot as before. Battle's level checks keep pnpm installs and filtered cargo tests
  here, so they still take the slot; the gain is for `--commands` checks of light commands and
  reused checks. (Added by attempt-432402 after merging run-409886.)
- **Texts.** `Check::no_slot` (a new wire field) says why it took none: "its 2 commands that run
  are all light ([sambl light]): it takes no heavy-job slot and only waits for memory", with "(the
  other N are unchanged since an earlier pass)" for a reused check, and "(expected to commit at
  most 1.0 GiB)" (or "([sambl light] or expected to commit at most 1.0 GiB)") when history or kind
  made its commands light. It is the check log's line after the step limits, `light: ...` in
  `sambl check run` and `sambl check status`, and "Light: ..." in the Checks view. A light check
  waiting for memory shows "waiting: memory, X free, Y needed (F commit floor + E for a light
  check); it starts by itself once that is free", and behind a held reserve "waiting: the reserve
  of check-12, which waits for memory: ...". The memory text starts with "waiting: memory", so the
  Checks view says "Queued: waiting for memory, ..." and `sambl plan status` says "check
  check-13 is queued: waiting: memory, ...; it starts by itself", and the phone's step line says
  "Its check waits for memory" instead of "... a check slot". The CLI no longer says "Checks
  take turns ... when a slot is free" or "still queued for a heavy-job slot" for a memory wait;
  that text was wrong for heavy checks held for memory too. The heavy-job slot texts are
  unchanged.
- **run-371960 (queued-stage wait reasons, not landed yet)**: its texts are about dispatch (worker
  cap, checkout preparation, dead ends). A check's wait still reaches plan status through
  `waits::heavy_wait` with the check's own `waiting_for`, so those texts stay right.
- **What it does not do:** a worker's level check stays mixed (change-only has fmt, the leak gate,
  `vitest related`, `rust-affected.mjs check` and a `cargo test`). A guarded command
  (`skip-if-untouched || cargo ...`) is not light even when its guard skips it. For a fast answer
  without the slot, a worker can run the light ones on their own first: `sambl check run
  --commands "<fmt command>" --commands "<leak gate command>"`, written as the entry lists them,
  so they take its mark.

### 12.2 Tests

- `light_checks_tests::a_light_only_check_runs_while_a_long_check_holds_the_slot`: a light-only
  check runs at once and passes while the holder still runs. A heavy check and a mixed one wait
  for the slot, with the usual text and plan status. The mark comes from the entry at a level and
  for the same bare `--commands`. The affected level, which is mixed, waits.
- `light_checks_tests::light_checks_still_wait_for_memory_at_the_commit_floor`: with 2 GiB free
  and `check_memory_estimate_mb` 4096 (not applied), a marked check waits for 1.5 GiB commit floor
  + 1.0 GiB with its numbers and plan status; a second waits on its own numbers, not behind it.
  Both start once memory is free, with the long check still holding the slot.
- `light_checks_tests::a_light_check_runs_beside_the_heavy_queue_and_its_reserve_and_still_waits_for_memory`
  (12.4): a heavy check waits for memory in run-405641's queue; a long light check starts at once
  beside it (no "ahead of" pass, the heavy check keeps its reason); a second light check waits for
  its own memory; once the heavy check holds the reserve, the running light check runs on while
  new ones wait behind the reserve; memory frees and all pass.
- `checks_tests::a_light_check_takes_no_heavy_slot_and_waits_only_for_the_commit_floor`
  (run-405641's, light by history) now also reads the `no_slot` line in the log.
- `memory::tests::light_or_heavy_follows_the_known_peak_then_the_kind`: `step_light` by peak and by
  mark (a marked command keeps its peak's estimate, else at most 1 GiB; a remote step's mark does
  not count).
- `check_host_tests::a_light_command_placed_on_the_host_runs_there_and_one_kept_here_takes_no_slot`.
- `check_host_tests::light_commands_kept_here_by_the_override_take_no_local_slot`: with the
  override keeping `echo local-*` here, `[sambl light] echo local-fmt` plus a remote suite runs at
  once while the local slot is held (fmt here, the suite on the fake host, no "queueing for a
  heavy-job slot" in its log); the same check with a heavy command kept here waits for the slot
  and passes after the holder is cancelled.
- `check_host_tests::light_commands_kept_here_take_the_slot_when_the_host_is_down`: once a check
  found the fake host unreachable, the same light-here check has no `no_slot`, waits for the
  local slot and then runs every command here.
- Full level, attempt-432402: check-432503 passed all 18 commands (fmt, leak gate, clippy, the
  package and workspace suites, natives, the Windows daemon modules, UI and phone suites, phone
  web e2e); `verify-heavy-jobs-e2e.mjs` on an isolated daemon (:4727) passed (check-432484: the
  fmt-only check passed in 2.5 s while a 20 s check held the slot).
- Wire: `a_command_is_marked_light_by_a_bare_light_in_its_annotation`.
- CLI: `a_check_of_light_commands_says_it_takes_no_slot_and_waits_only_for_memory`.
- UI: the Checks view test "says a light check takes no slot and waits for memory at the commit
  floor".
- E2e (isolated daemon, fake agents): `verify-heavy-jobs-e2e.mjs` runs `[sambl light] cargo fmt
  --all -- --check` on a tiny crate while a 20 s check holds the slot and a heavy one waits behind
  it.

### 12.3 Ready text for kn-79372 and kn-357720 (superseded by 13.3, which is written against v18)

The live daemon from before this plan treats `light` as an unknown limit and refuses or skips the
command. So, as in 10.3, the orchestrator proposes this after the plan has landed and
`scripts\restart-sambl.cmd` has run. On top of 10.3's lists, add `light` to these commands'
annotation (`G(a)` as in 10.3):

| Entry, list | Command with the mark |
|---|---|
| kn-79372 change-only | `[sambl light inputs=area:rust-fmt,Cargo.toml] G(rust-fmt) cargo fmt --all -- --check` |
| kn-79372 change-only | `[sambl light] node scripts/public-export/export.mjs --dry-run --source HEAD` |
| kn-79372 change-only | `[sambl light inputs=area:checks] node -e "process.exit(require('fs').existsSync('scripts/rust-affected.test.mjs')?1:0)" \|\| G(checks) node --test scripts/skip-if-untouched.test.mjs scripts/rust-affected.test.mjs` |
| kn-79372 full | `[sambl light inputs=area:export] node --test scripts/public-export/export.test.mjs` |
| kn-357720 | `[sambl light] pnpm --dir apps/mobile typecheck`; `[sambl light] pnpm --dir apps/mobile lint`; `[sambl light] pnpm --dir apps/mobile gen:wire && git diff --exit-code -- apps/mobile/src/wire` |

These are written against kn-79372 v17 (v16 made portable for the check host: `node -e
"...existsSync..."` instead of `if exist`; 10.3's `if exist` forms map the same way). Put the mark
in front of the command text exactly as the entry then lists it. With battle's check-host override
these commands all stay on the PC, so the mark takes effect there.

Not light: the installs (setup, disk and network), `vitest related`, the builds, every cargo
command except fmt, the jest suite, and the e2e and real-agent scripts. kn-357720's commands keep
the whole-tree key (answer A): `light` adds no `inputs=`. One sentence for kn-79372's body:
"Commands marked `[sambl light]` (fmt, the leak gate and its tests) take no heavy-job slot when a
check runs only them (sambl check run --commands with just those, or a reused check with only
those left); they still wait for memory (docs/daemon-ops.md, Light commands take no slot)."


### 12.4 Merged with run-405641's heavy-check queue (attempt-438984)

Main gained run-405641 (heavy-check queue with backfill and a reserve, `grant_slots` and
`queue_turns`; memory gates that count pagefile growth; `check_reserve_minutes`) and, with it, a
light rule of its own: a command expected to commit at most 1 GiB is light, and a check of such
commands only takes no heavy-job slot and waits for the commit floor only (`checks.light`,
`start_light_checks`). Two light queues would have been two rules, so the merge keeps one:

- **One notion of light.** A command is light by the `[sambl light]` mark (this plan) or by its
  expected peak (run-405641), `Daemon::step_light` with `memory::LightBy`. A light check is one
  whose every command that runs here is light; it goes to `Pool::Light` whichever made it light,
  and `checks.light` marks its job (cap kept, no heavy share).
- **One queue rule.** `Pool::Light` has no slots and is not part of `grant_slots`;
  `start_light_checks` serves it with run-405641's rule: each new light check starts as soon as
  its own memory fits at the commit floor (`start_light_memory_hold`), in no order. This replaces
  this plan's earlier "in turn, behind the first held one" and its heavy floor. A started light
  check coming back from the check host carries on at once (it holds no slot); its next command
  asks for memory like any started check's.
- **Backfill.** A light check is outside the slot queue: it neither passes a heavy check (no
  "starting ahead of ..." line) nor counts as the first check waiting for memory, so it never
  holds the reserve, and a heavy check waiting for memory never waits for it.
- **The reserve.** Light checks never take the memory a reserved check waits for: while a reserve
  holds, no new light check starts (run-405641's rule, kept), each shows "waiting: the reserve of
  check-12, ...". Light checks already running run on, as started heavy checks do.
- **Fallback stays heavy.** A remote command run here after a fallback is not light (the mark
  does not count there), so it still queues for the heavy-job slot, in `Pool::Local`.

## 13. Measured before/after (stage 5, stage-397841, attempt-432586, 2026-12-11)

**What could be measured where.** The live daemon (:4499) runs the code from before this plan. It
has the path guards and `rust-affected.mjs` (scripts of this branch, named in kn-79372 v18) but not
input reuse (`inputs=`), the light mark or the warm build: those are daemon code, live only after
landing and `scripts\restart-sambl.cmd`. So:

- the **change-only** cases ran as real checks on the live daemon, with throwaway uncommitted edits
  that were reverted afterwards (13.1);
- **input reuse** ran on an isolated daemon built from this branch
  (`packages/ui/scripts/measure-fast-checks-reuse.mjs`, port 4741, fake agents): the ready text of
  13.3, then the same annotations with stand-in command bodies, `--final` checks after a
  daemon-only, a UI-only and a docs-only edit. The Verify times "after" are **projected**: each
  command's measured time (check-430068, check-432503, check-432261) for the commands that daemon
  ran;
- the **warm build** ran as two real checks with the sccache variables set by hand in each command
  (what the new daemon sets by itself, 11.1), in two fresh clones (13.4).

**Check host.** Battle's check-host override is **off** since 2026-12-10 (kn-430189; `sambl
check-host show`: "off (every check runs on this PC)"); the orchestrator asked to keep it so
(brief-432596). Every number below is this PC's. The host's share is a separate column from
run-409886's measurements (docs/investigations/2026-12-sambl-checks-on-mac-vm.md, stage 3: `cargo
test --workspace` 3 min 51 s on the VM, clippy 16 s, `test -p sambl-wire` 15 s, `cargo check` 8-28
s), **not measured by this stage**, and before any wait for the host's one slot, which it shares
with the other workspace (typically 5-12 min, same doc). The PC slept from 02:42 to 08:49 UTC; the
timed checks ran before or after that, and only run durations are used (no queue or sleep).

### 13.1 Results

Before: section 1 (Verify sum of medians 53 min 52 s; worker change-only 7 min 48 s cold or about 2
min 45 s warm). Today's lists without reuse: the last green Verify with the old lists, check-430068
(run-410768, 2026-12-10, all on this PC), took **48 min 46 s**; v18's 29 Verify commands at today's
times sum to 53 min 34 s. The goal: a daemon-only or UI-only Verify in well under half of 40-45
minutes, i.e. clearly under 20 minutes.

| Case | Before | After, live daemon (measured) | After, with input reuse (after restart; Verify projected) | Saving | Host share (not measured here) | Goal |
|---|---|---|---|---|---|---|
| Daemon-only, change-only | 7 min 48 s cold (check-397441), about 2 min 45 s warm (1.4 medians) | **5 min 32 s**, check-432630 (warm target): fmt 18 s, leak gate 30 s, guard tests and `vitest related` skipped, `rust-affected` chose `cargo check -p sambl-daemon -p sambl-cli` 2 min 6 s, `cargo test -p sambl-daemon --lib -- warm_build` 2 min 34 s | same: every command ran because its inputs changed | 2 min 16 s against cold; slower than the old warm median (the daemon crate grew since November, 8.3, and the PC was loaded) | `cargo check` 2 min 6 s -> 8-28 s (the only remote command here) | - |
| Daemon-only, Verify | 53 min 52 s / 48 min 46 s | as before: at full every guard runs its command (check-432503, a worker full check of v18's lists, ran all 18 in 62 min 51 s, 26 min of it the two worker-filled tests a Verify skips) | **49 min 25 s**: 21 of 29 run; reused: guard tests, wire test, UI test, export test, home cards, PWA, both phone shot scripts (check-18) | 4 min 9 s | -19 min 10 s (check, wire, clippy, `cargo test --workspace` on the VM): about 30 min plus the slot wait | **missed** |
| UI-only, change-only | as daemon-only: before the guards every Rust command ran for any change | **1 min 4 s**, check-432710: `vitest related --run src/ReleaseTrain.tsx` 41 s (6 test files), leak gate 18 s; fmt, guard tests, `rust-affected` and the daemon test printed `skipped` | same (fmt and cargo check would also be reused at an unchanged Rust tree) | about 1 min 40 s against warm (2 min 45 s + about 15 s of `vitest run`), 6 min 45 s against cold | none | met |
| UI-only, Verify | 53 min 52 s / 48 min 46 s | as before (full runs everything) | **22 min 19 s**: 19 run; reused: fmt, guard tests, cargo check, wire test, clippy, export test, `cargo test --workspace`, natives, the 12 Windows daemon modules, the fake Coordinator e2e (check-19) | 31 min 15 s | none: every remote command is reused | **missed**: about half, not well under |
| Docs-only, change-only | as daemon-only (7 min 48 s cold) | **22 s**, check-432669: every guard and `rust-affected` printed `skipped`, the leak gate ran (17 s) | 0 s of commands: all 4 reused (check-21); the light mark lets the leak gate skip the slot | 7 min 26 s | none | met |
| Docs-only, Verify | 53 min 52 s / 48 min 46 s | as before | 15 min 44 s: 13 run (UI install and build, bins build, leak gate, the 3 real-agent and the 6 phone commands; check-20) | 37 min 50 s | none | - |

Ids: live checks check-432630 (daemon-only), check-432710 (UI-only), check-432669 (docs-only),
check-432503 (worker full), check-430068 (Verify before); isolated daemon check-17 (base: all 29
run), check-18 (daemon-only `--final`), check-19 (UI-only `--final`), check-20 (docs-only
`--final`), check-21 (docs-only change-only); warm build check-432602 (cold) and check-432605
(warm).

**What missed the goal, and why.**

- **Daemon-only Verify (49 min 25 s here; about 30 min with the host).** A daemon change reaches
  `cargo test --workspace` (20 min 35 s in check-430068, 42% of what is left), both daemon e2e
  scripts (8 min), the bins build, the Windows half, and every command answer A keeps on the whole
  tree: the three real-agent checks (7 min 26 s) and the phone suite and e2e (5 min 14 s). Input
  reuse cannot skip any of them without dropping coverage. What would help: the check host (19
  min; switched off for its outages, kn-430189) and halving the daemon unit-test binary (8.6). The
  warm build does not help a Verify: its checkout target is warm.
- **UI-only Verify (22 min 19 s).** More than half of it is what answer A keeps on the whole-tree
  key, the real-agent checks (7 min 26 s) and the phone install, suite and e2e (5 min 14 s), plus
  the producers that always run (UI install and build, bins build: 2 min 52 s) and the briefs-loop
  e2e (4 min 14 s, it reads the UI). With choice B (input reuse for the real-agent and phone
  commands, section 6) a UI change that leaves `packages/ui/package.json` and `Logo.tsx` alone
  would reuse those too: about 8.5 minutes. That is the user's choice; this plan keeps answer A.
- **The first UI-only Verify after a flaky landing** still runs `cargo test --workspace`: reuse
  needs a full pass at main's Rust inputs (3b). The projection assumes one.
- **Daemon-only change-only (5 min 32 s)** is compile-bound: the daemon crate in check mode and in
  test mode. The guards save only the UI commands here, and the warm build saves only dependency
  compiles (13.4).
- **Queue wait** comes on top of every number (1.3): the UI-only case waited for run-371696's
  Verify. A Verify that holds the slot 22 instead of 49 minutes shortens every other plan's wait by
  as much.

### 13.2 Coverage at full (item 2 of the stage)

- **Phone suite and e2e at full: ran.** Live: check-432503 (level full) ran all six kn-357720
  commands (install 12 s, typecheck 18 s, jest 2 min 31 s, lint 1 s, gen:wire 1 min 0 s, phone e2e
  with v3's build 2 min 13 s, all pass). With reuse: they ran in check-18, check-19 and check-20,
  i.e. after daemon-only, UI-only and docs-only changes (whole-tree key, answer A).
- **Real-Claude e2e at full: ran.** They are in the real-agent list, which only a Verify (`--final`)
  runs, never a level check. Live: check-430068 ran `verify-permission-briefs-e2e.mjs` (1 min 48 s)
  and `verify-coordinator-memory-e2e.mjs --real-claude` (4 min 23 s), check-432261
  `verify-agent-replies-e2e.mjs` (1 min 15 s), all pass. With reuse: all three ran in check-18,
  check-19 and check-20. Not run by this stage (they cost money).
- **Every command that was skipped or reused, with its reason line** (isolated daemon; the stand-in
  text is shown as the real command):
  - In every Verify: `pnpm ... vitest related --run {changed_files}`, `cargo test -p
    {changed_packages} --lib -j 2 -- {test_filter}` and `(cargo build -p sambl-cli -j 2 && cargo
    test -p {changed_packages} -j 2)`: `not run: ... (uses {changed_files}, which only a worker can
    fill in)` (`{changed_packages}` for the other two). Same as before this plan.
  - check-18 (daemon-only): guard tests `unchanged since check-17: scripts/check-areas.json,
    scripts/skip-if-untouched*.mjs, scripts/rust-affected*.mjs (passed at full, ...)`; wire test
    `... Cargo.toml, Cargo.lock, rust-toolchain.toml, .cargo, packages/wire`; UI test, PWA, both
    phone shot scripts `... packages/ui, packages/wire, apps/shell/tauri.conf.json,
    apps/mobile/src/plans/order.ts`; home cards the same plus `docs/mockups/v4`; export test
    `... scripts/public-export`.
  - check-19 (UI-only): fmt `unchanged since check-17: **/*.rs, rust-toolchain.toml, rustfmt.toml,
    .rustfmt.toml, Cargo.toml`; guard tests as above; cargo check `... Cargo.toml, Cargo.lock,
    rust-toolchain.toml, .cargo, packages/wire, packages/journal and 8 more`; wire test as above;
    clippy, `cargo test --workspace`, natives and the Windows modules `... and 7 more`; the fake
    Coordinator e2e `... and 9 more`; export test as above.
  - check-20 (docs-only): those of check-19 plus the UI test and the five UI e2e scripts.
  - Live change-only: the guards' `skip-if-untouched: skipped: none of <area> changed since
    c19b5c3f76 (SAMBL_STAGE_BASE), level change-only` and `rust-affected: skipped: no file of the
    rust area changed since c19b5c3f76 (SAMBL_STAGE_BASE), level change-only` (check-432669,
    check-432630, check-432710); at full `skip-if-untouched: level full: runs` (check-432503).
- One artefact of the order: check-21 reused the leak gate from check-20 (whole-tree key, the same
  docs-only tree). A real worker check after a docs edit runs it (17-30 s).
### 13.3 Ready text for kn-79372 and kn-357720, against v18 (propose only after landing and the restart)

This replaces the lists of 10.3 and 12.3, which were written against v16 and v17: v18 (run-409886)
added `[sambl command-limit=N]` to five commands, the Windows half of full (`cargo test -p
sambl-natives -j 2` and the 12 Windows-only daemon modules) and `cargo build -p sambl-cli -j 2 &&`
in the affected package line. A command's limit, inputs and light mark share one annotation. The
isolated daemon built from this branch accepted exactly this text
(`measure-fast-checks-reuse.mjs`, results `ready-text-accepted` and `mobile-ready-text-accepted`),
and the check-host override's local patterns match the command without its annotation
(`check_host::runs_locally` gets the bare command), so `cd packages/ui && *` and the other
patterns still keep these here.

The orchestrator proposes it after the plan landed and `scripts\restart-sambl.cmd` ran (an older
daemon skips a command with an unknown mark): `sambl workspace knowledge propose --section
test-commands --replace kn-79372`, one `--<list>` flag per command, on top of whatever version is
live then (keep its other lines). `G(a)` = `node scripts/skip-if-untouched.mjs --area=a ||`;
`E(f)` = `node -e "process.exit(require('fs').existsSync('f')?1:0)"`; write both out in full.

| List | Commands, in order (v18 text with the annotation in front) |
|---|---|
| change-only | `[sambl light inputs=area:rust-fmt,Cargo.toml] G(rust-fmt) cargo fmt --all -- --check`; `[sambl light] node scripts/public-export/export.mjs --dry-run --source HEAD`; `[sambl light inputs=area:checks] E(scripts/rust-affected.test.mjs) \|\| G(checks) node --test scripts/skip-if-untouched.test.mjs scripts/rust-affected.test.mjs`; `G(ui) pnpm --filter sambl-ui exec vitest related --run {changed_files}`; `[sambl command-limit=20 inputs=area:rust,scripts/rust-affected.mjs] E(scripts/rust-affected.mjs) && cargo check --workspace --all-targets --exclude sambl-shell -j 2 \|\| node scripts/rust-affected.mjs check --all-targets -j 2`; `G(rust) cargo test -p {changed_packages} --lib -j 2 -- {test_filter}` |
| affected | `[sambl command-limit=15 inputs=area:wire] G(wire) cargo test -p sambl-wire -j 2`; `G(ui) pnpm --filter sambl-ui build`; `[sambl command-limit=20 inputs=area:rust] G(rust) cargo clippy --workspace --all-targets --exclude sambl-shell -j 2`; `[sambl command-limit=45] G(rust) (cargo build -p sambl-cli -j 2 && cargo test -p {changed_packages} -j 2)` |
| full | `pnpm --dir packages/ui install --frozen-lockfile --prefer-offline`; `[sambl inputs=area:ui] pnpm --filter sambl-ui test`; `[sambl light inputs=area:export] node --test scripts/public-export/export.test.mjs`; `[sambl command-limit=60 inputs=area:rust] cargo test --workspace --exclude sambl-shell -j 2`; `cargo build -p sambl-daemon -p sambl-cli -j 2`; `[sambl inputs=area:rust] cargo test -p sambl-natives -j 2`; `[sambl command-limit=30 inputs=area:rust] cargo test -p sambl-daemon --lib -j 2 -- agent_replies_tests briefs_tests chat_answers_tests dialog_tests kill_tests knowledge_digest_tests memory_tests permission_mode_tests sleep_tests stall_tests trust_tests waiting_tests` |
| e2e | `[sambl inputs=area:rust,area:ui] cd packages/ui && node scripts/verify-briefs-loop-e2e.mjs`; `[sambl inputs=area:ui,docs/mockups/v4/] cd packages/ui && node scripts/verify-home-cards.mjs`; `[sambl inputs=area:ui] cd packages/ui && node scripts/verify-pwa.mjs`; `[sambl inputs=area:rust,packages/ui/scripts/,packages/ui/package.json] cd packages/ui && node scripts/verify-coordinator-memory-e2e.mjs`; `[sambl inputs=area:ui] cd packages/ui && node scripts/verify-phone-v6-shots.mjs`; `[sambl inputs=area:ui] cd packages/ui && node scripts/verify-phone-chat-shots.mjs` |
| real-agent | unchanged, no marks (answer A): permission briefs, Coordinator memory `--real-claude`, agent replies (with its `set "VERIFY_OUT=..."`) |

**kn-357720** (`--replace kn-357720`): `[sambl light]` in front of `pnpm --dir apps/mobile
typecheck`, `pnpm --dir apps/mobile lint` and `pnpm --dir apps/mobile gen:wire && git diff
--exit-code -- apps/mobile/src/wire`; nothing else changes (whole-tree key, answer A).

**Body sentence for kn-79372**, appended: "Commands with [sambl inputs=...] are reused at any level
while the Git ids of those paths (areas from scripts/check-areas.json) are unchanged since an
earlier pass (docs/daemon-ops.md, Reuse by inputs); producers (installs, builds), the leak gate,
the real-agent checks and the apps/mobile entry keep the whole-tree key. Commands marked [sambl
light] (fmt, the leak gate and its tests, mobile typecheck/lint/gen:wire) take no heavy-job slot
when a check runs only light commands here; they still wait for memory."

The natives and Windows-module lines read only Rust inputs, so they take `area:rust` like
`cargo test --workspace`. The commands with `{placeholders}` stay untagged: only a worker's
filled-in text runs them, and that never matches the listed text. A Verify skips them ("uses
{changed_files}, which only a worker can fill in").

### 13.4 Warm build (sccache), measured

**Install.** sccache v0.21.0, the official `sccache-v0.21.0-x86_64-pc-windows-msvc.zip` from the
mozilla/sccache release page; its sha256 `1a2b19e6...241a34` matched the published `.zip.sha256`
and GitHub's asset digest. `sccache.exe` is in `~/.cargo/bin`; `sccache --version`: `sccache
0.21.0`. The live daemon sets no `RUSTC_WRAPPER`, so nothing changed for other checks.

**Cap and place.** `warm_build_mb` defaults to **5120** (5 GiB; was 8192) since this stage
(message-406071: C: had about 33 GiB free and free commit was often under 3 GiB):
`DEFAULT_WARM_BUILD_MB` in `packages/wire/src/lib.rs`, the CLI's `--warm-build-mb` default text,
docs/daemon-ops.md, kn-405780. The cache sits under the worktree root,
`%LOCALAPPDATA%\Sambl\worktrees\sambl-warm-build\6074148603`, never in a cloud-synced folder. The two checks
below used that folder, so it already holds the whole dependency graph for the daemon once it is
restarted.

**Steps** (11.3): two fresh clones of the plan tip c19b5c3f in `SAMBL_SCRATCH_DIR`, each a
`sambl check run --where local --no-reuse` of three local Rust commands with the variables set
in front (`set RUSTC_WRAPPER=...&& set SCCACHE_DIR=...&& set SCCACHE_CACHE_SIZE=5120M&& set
SCCACHE_SERVER_PORT=...&&`) and `&& sccache --show-stats`. These are the Rust commands that stay on
the PC under the check-host split: a filtered daemon lib test, the e2e bins build and the natives
suite.

| Step | A: cold cache (check-432602) | B: warm cache, other clone (check-432605) | Before (no sccache) |
|---|---|---|---|
| `cargo test -p sambl-daemon --lib -j 2 -- warm_build` | 8 min 17 s; 203 `Compiling` lines; sccache 0 hits, 192 misses; peak commit 3,422 MiB | **6 min 3 s**; 203 `Compiling` lines; **182 hits, 10 misses (94.8%)**; peak commit 3,435 MiB | 7 min 13 s cold (check-397441, 203 crates) |
| `cargo build -p sambl-daemon -p sambl-cli -j 2` (after it) | 2 min 23 s; 3 requests, none cacheable (2 bins, 1 incremental) | 2 min 14 s; same | 6 min 9 s cold alone (check-397697) |
| `cargo test -p sambl-natives -j 2` | 38 s; 10 misses | 22 s; 10 hits | 21 s warm (check-432503) |
| Whole check | 11 min 18 s | **8 min 40 s** | - |

- **Saving: 2 min 38 s (23%) on a fresh checkout**, about 2 min 15 s of it in the first cargo step.
  The goal of 3c (cold change-only 7-8.5 min down to 2.5-3 min) is **missed**: sccache serves the
  ~190 crates.io dependencies, but the time goes into what it cannot cache, the workspace crates
  (incremental, 7 calls: sambl-daemon's lib in test mode is most of the 6 minutes), 30 build
  scripts and 6 proc-macro crates. cargo prints `Compiling` for hits too, so the line count does not
  change.
- **Peak commit unchanged** (3.4 GiB): the peak is the daemon crate's own rustc, not the
  dependencies. The warm build does not lower the memory a check needs.
- **sccache server**: at most **50 MiB working set, 27 MiB private** (sampled every 2 s by process
  name during check A; the B sampler was stopped by a low-memory reaper of the session before the
  check started, so B has no sample).
- **Cache size on disk after A: 143 MiB** (sccache: 132 MiB after the first command), **160 MiB**
  after B (`du`). Far under the 5 GiB cap: the whole dependency graph in dev and test profile fits
  in about 0.2 GB compressed.
- **10 misses in B's first step**: 10 of the 192 compiles A's first step cached missed again in the
  other clone, most likely crates whose compiler arguments hold the checkout path. Not investigated
  further (`SCCACHE_LOG=debug` would name them); they cost seconds, not the minutes above.
- **Warm targets gain nothing**: in a checkout whose `target` is already built, cargo compiles only
  the changed workspace crates, which sccache does not cache. Verify checks and in-place workers
  therefore see no change; isolated workers' first check gains about 2 minutes.
- **After restart** the daemon sets the same variables by itself and a check log says `# warm Rust
  build: RUSTC_WRAPPER=... with its cache in ... (at most 5120 MiB)`: not seen yet (projected).

### 13.5 Knowledge settled

- **kn-79372**: v18 (run-409886) is live; this plan had no older pending version that would replace
  it. v19 proposed on top of v18 (pending landing on this plan): every v18 list line unchanged
  (change-only 6, affected 4, full 7, e2e 6, real-agent 3); the body's out-of-date "v17 = v16
  (run-397822, pending) made portable; live was v12" is gone, it says the check-host split holds
  only while battle's override is on (off since kn-430189), names the new skip/reuse entry and that
  the inputs/light marks wait for landing and the restart (13.3). Evidence: check-432630 and
  check-432669 (the change-only list, guards and rust-affected), check-432503 (full list).
- **kn-357720**: this plan's v3 (phone e2e builds `-p sambl-daemon -p sambl-cli`) verified with
  check-432503; the light marks go in with 13.3 after the restart.
- **kn-405780** (plan-scoped): replaced with the 5120 default, the install, the place under
  `%LOCALAPPDATA%` and this section's numbers.
- **New test entry kn-432697** "How sambl checks skip and reuse: reading skipped/unchanged lines,
  forcing a full run": the guard and rust-affected lines quoted from check-432630 and check-432669,
  the reuse lines (kn-394706, and with inputs after the restart), the placeholder skip, and how to
  force a run. kn-394706 stays: it covers reuse by tree.
- **Not proposed** (plan notes): the `inputs=` and `light` marks. 13.3 holds the text for the
  orchestrator, checked on the isolated daemon.

### 13.6 What still needs `scripts\restart-sambl.cmd` (after landing)

- Input reuse (`[sambl inputs=...]`), the light mark and the warm build: daemon code of this plan.
  Until then the live daemon skips any command that carries a new mark. So the orchestrator
  proposes 13.3 only after the restart.
- The first check after the restart shows `# warm Rust build: RUSTC_WRAPPER=...`; the cache already
  holds the dependency graph (160 MiB).
- The guards and `rust-affected.mjs` work as soon as the plan lands (they are scripts; kn-79372 v18
  already names them; until then main lacks them and every guarded command runs, which is what the
  STALE marks on kn-79372 say).
