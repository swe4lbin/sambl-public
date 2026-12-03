# ADR-004: Agents as declarative profiles

Status: accepted
Date: 2026-09-12

## Context
The harness must run omp today and any CLI agent tomorrow (Claude Code,
Codex, …). Hardcoding per-agent behavior makes each addition a code change
and risks leaking agent internals into projections.

## Decision
An agent is a declarative profile: binary, argv, `--profile` isolation,
auth/usage probes, output parse hints (`packages/harness-omp`). The daemon
spawns `profile.argv()` in a daemon-owned PTY and derives status from output.
Grounded in omp 18.1.17 (`omp [MESSAGES] --model= --profile=`).

## Consequences
- `harness-omp` is the sole adapter; `core` never names an agent.
- Context flows prompt-shaped (paths, diffs, file refs) plus namespaced URIs
  (`agent://`, `artifact://`, `pr://`); MCP/ACP arrive later as edge
  adapters, never as the internal model.
- Status parsing is heuristic per profile and must degrade to
  idle/working/failed without vendor cooperation.
