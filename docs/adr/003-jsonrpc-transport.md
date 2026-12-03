# ADR-003: JSON-RPC 2.0 over local transport

Status: accepted
Date: 2026-09-12

## Context
Daemon, UI, CLI, and (later) relay/mobile need one framing for commands and
events. Candidates: REST/OpenAPI, gRPC, custom binary, JSON-RPC 2.0.

## Decision
JSON-RPC 2.0. Transports: named pipe (Windows), unix socket (mac/Linux),
stdio (CLI). One `Transport` trait, three impls. Control channel
(snapshot/stream/cmd) stays separate from the binary PTY channel.

## Consequences
- Rejected REST: inherits auth/CORS/port-collision problems for zero benefit
  on localhost. Rejected gRPC: protoc in the build, hostile to agents that
  only have `bash`. Rejected custom framing: everything to debug, nothing
  to gain.
- Every agent-adjacent protocol in this space (MCP, ACP, LSP, DAP) already
  speaks JSON-RPC, so framing conventions and mental models are free.
- Remote later = new `Transport` impl, not a rewrite.
