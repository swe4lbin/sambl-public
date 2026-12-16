# Sambl

Sambl runs a team of coding agents on your own computer and keeps you in
charge of them. You describe the work; an orchestrator agent splits it into a
**plan** of **stages**; Sambl starts a **worker agent** for each stage in its
own Git checkout, keeps their terminals alive, runs their checks and lands
the result on a plan branch for you to merge. Whenever an agent needs a
decision it sends you a **brief**: a short question with choices, written to
be answered from a phone.

- **Plans and stages**: a plan has its own branch (`sambl/plan/...`), stages
  with acceptance specs and testing levels, plan notes every worker reads,
  and subplans.
- **Worker agents**: Claude Code or oh-my-pi (`omp`), each in a daemon-owned
  terminal. Idle agents sleep to free memory and resume their conversation
  when a message arrives.
- **Briefs**: questions, approvals and FYIs from agents, escalated from the
  plan's orchestrator to you.
- **Daemon + CLI + UI**: `sambld` owns all state (an SQLite journal) and the
  agent terminals; the `sambl` CLI and the desktop window are clients of the
  same local HTTP API, so you can close the window and the agents keep going.
- **Phone access**: the daemon can serve the same UI to a paired phone over
  Tailscale (off by default, see [docs/remote-access.md](docs/remote-access.md)).

## Platforms

- **Windows 10/11**: the primary platform. Everything is built and used
  daily here, including per-pane memory caps (Job Objects) and start at
  sign-in.
- **macOS**: the code has macOS paths throughout (PTYs, data directory
  `~/Library/Application Support/sambl`, Tailscale setup) and CI builds and
  tests it on `macos-latest`, but those CI legs are experimental and
  non-blocking (`continue-on-error`) until known macOS issues are fixed, for
  example temp paths compared as text (`/var/...` vs `/private/var/...`).
  It is not used day to day. Per-pane memory
  caps and `sambl daemon autostart` are Windows-only; `scripts/restart-sambl.cmd`
  is a Windows script.
- **Linux**: not built in CI and untested.

## Prerequisites

- [Rust](https://rustup.rs/) via rustup (on Windows the MSVC toolchain):
  `rust-toolchain.toml` pins Rust 1.95.0 with clippy and rustfmt, and rustup
  installs it on the first `cargo` run. CI uses the same pin, so a new stable
  cannot break `clippy -D warnings`; bump it on purpose.
- [Node.js](https://nodejs.org/) 22 and [pnpm](https://pnpm.io/) 10.33.2
- Git
- An agent CLI, signed in: [Claude Code](https://docs.anthropic.com/en/docs/claude-code)
  (`claude`) or oh-my-pi (`omp`), on `PATH`
- For the desktop window: WebView2 on Windows (preinstalled on Windows 11);
  see the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/)

## Build

```sh
git clone https://github.com/swe4lbin/sambl-public.git sambl
cd sambl

# The UI first: the desktop window embeds packages/ui/dist at compile time.
cd packages/ui
pnpm install --frozen-lockfile
pnpm build
cd ../..

# Daemon (sambld), CLI (sambl) and desktop window (sambl-shell).
cargo build --release -p sambl-daemon -p sambl-cli -p sambl-shell
```

Use a release build for real work: a debug daemon is many times slower at
JSON and terminal rendering. `cargo build` builds the whole workspace in
debug mode.

## Run

```sh
target/release/sambl daemon start   # starts sambld under its supervisor on 127.0.0.1:4499
target/release/sambl-shell          # opens the desktop window
```

The window also starts the daemon itself when none answers on port 4499.
On Windows, `scripts/restart-sambl.cmd` rebuilds the UI and the release
binaries, restarts the daemon and opens the window in one go.

Put `target/release` on your `PATH` to use the CLI:

```sh
sambl settings --default-cli claude   # agent CLI for new plans: omp (default) or claude
sambl up --root /path/to/your/repo --name "My first plan"
sambl plan list
sambl daemon status                   # is it up, which build, where it logs
sambl daemon log
sambl daemon stop
```

`sambl` with no arguments lists every command and its options. The daemon
keeps its journal, logs and API token in the OS app-data folder
(`%APPDATA%\sambl` on Windows), never in your repo.
See [docs/daemon-ops.md](docs/daemon-ops.md) for supervision, logs, the
security model and settings.

For UI development, `pnpm dev` in `packages/ui` serves the UI on
`http://localhost:5199`, which the desktop shell's dev mode loads.

## Test

```sh
cargo test --workspace --exclude sambl-shell
pnpm --filter sambl-ui test
```

Tests never start a real agent: in test mode the daemon launches the fakes
from `packages/test-fakes` and refuses any real `omp`, `claude` or `codex`.
The full daemon suite is heavy; on a machine with little memory add `-j 2`.
End-to-end scripts in `packages/ui/scripts/verify-*.mjs` run against their
own isolated daemon; the ones that say so drive a real agent and cost tokens.
See [docs/testing.md](docs/testing.md) and
[docs/testing-levels.md](docs/testing-levels.md).

CI (`.github/workflows/ci.yml`) also runs `cargo fmt --check`, `cargo clippy`,
the wire schema check (`cargo run -p sambl-wire --bin emit_schema -- --check`),
`tsc`, `oxlint` and the generated wire types check, on Windows (blocking) and
macOS (experimental, non-blocking), with the Rust 1.95.0 pinned in
`rust-toolchain.toml`.

## Repository layout

| Path | What it is |
|---|---|
| `packages/daemon` | `sambld`: the only writer. Plans, dispatch, agent terminals, checks, briefs, HTTP API |
| `packages/cli` | `sambl`: headless client over the same API as the UI |
| `packages/ui` | React + xterm.js UI, a pure view of the daemon's state |
| `packages/wire` | Protocol types (snapshot, events, commands) and their JSON Schema; the UI's TypeScript types are generated from it |
| `packages/journal` | Append-only event journal in SQLite (WAL) and its projections |
| `packages/natives` | OS-specific code: PTYs, process trees, paths, locks |
| `packages/harness-omp`, `packages/harness-claude` | Agent adapters: launch and resume arguments, session IDs, hooks |
| `packages/test-fakes` | Fake agent CLIs and helpers for tests (dev-dependency only) |
| `apps/shell` | Tauri desktop window around `packages/ui` |
| `docs` | Architecture, operations and design records |

## Documentation

- [docs/how-sambl-works.md](docs/how-sambl-works.md): how Sambl works and verifies work, start here
- [docs/c4.md](docs/c4.md): architecture overview (context and containers)
- [docs/adr](docs/adr): architecture decision records
- [docs/daemon-ops.md](docs/daemon-ops.md): running the daemon, logs, security model, checks
- [docs/plan-branches.md](docs/plan-branches.md): how plan and worker branches land
- [docs/remote-access.md](docs/remote-access.md): phone access over Tailscale
- [docs/testing.md](docs/testing.md) and [docs/testing-levels.md](docs/testing-levels.md): tests and testing levels

## Licence

Sambl is licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally
submitted for inclusion in the work by you, as defined in the Apache-2.0
license, shall be dual licensed as above, without any additional terms or
conditions.
