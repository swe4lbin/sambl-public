# ADR-006: Tauri shell deferred to scaffold, WebView2 present

Status: accepted
Date: 2026-09-12

## Context
Step 6 calls for a Tauri wrap around `packages/ui` with a `<TitleBar>`
drag slot. The build was deferred for missing toolchain proof; the machine
has since shown MSVC link tools (stable-msvc rustc links) and WebView2
runtime 152.x under `C:\Program Files (x86)\Microsoft\EdgeWebView`.

## Decision
Scaffold `apps/shell` now (frameless window, `bundle.active: false`,
`frontendDist: ../../packages/ui/dist`); prove `cargo check` + `tauri dev`
locally before any installer/bundle work. No release pipeline yet.

## Consequences
- `packages/ui` stays host-agnostic: `TitleBar` drag region is inert data
  attributes until hosted.
- Bundling/icons/signing remain open; installer is explicitly out of v1
  scope until the shell runs green locally.
