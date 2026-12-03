# ADR-001: Rust core with thin TypeScript shell

Status: accepted
Date: 2026-09-12

## Context
sambl needs process supervision (PTYs, kill-trees, file watching) on Windows
first and macOS second, plus a terminal-dense UI. The team runs Node 20 +
pnpm; Bun is present but not required.

## Decision
Rust workspace (`packages/*`) owns session, worktree, journal, policy, and
all OS interfacing. TypeScript (`packages/ui`, `packages/cli`) is a pure
client of the wire protocol. No Node runtime in the daemon path.

## Consequences
- In-process ripgrep/glob/shell later, zero fork/exec — the reason omp works
  on Windows without WSL, and why we mirror the split.
- UI holds no privileged state; the CLI proves it by sharing the same API.
- Cost: two toolchains (cargo + pnpm) and generated TS types from Rust schema.
