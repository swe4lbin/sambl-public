# ADR-005: ConPTY on Win11 build 26200 — handshake, pumps, and a deadlock

Status: accepted (resolved for interactive sessions; one-shot `/c` still suspect)
Date: 2026-09-12

## Symptoms (all observed, `portable-pty` 0.9, rustc 1.95)
- `RealPty::spawn` succeeds; child PID exists; exactly `ESC[6n` + console
  init arrives, then silence. `wait()` blocks, `try_wait()` None.
- `kill()` + `wait()` work. Plain `std::process` spawn of the same
  binaries exits immediately with correct codes.
- `portable-pty` 0.5 does not compile on rustc 1.95 (winapi `c_void`
  mismatch); 0.9 is the floor.

## Finding 1: the CPR handshake is mandatory
New headless conhost emits `ESC[6n` and withholds output until the terminal
answers `ESC[{row};{col}R`. `RealPty::read` (and the daemon pump) answer
`1;1` and strip the request, split-boundary safe. Without this, every
agent pane hangs silently with zero output and no error.

## Finding 2: split locks prevent read/send deadlock; CPR must wait for writer
The first pump held one mutex across blocking reads while `SessionSend`
needed the same lock: sends parked forever behind silent reads. `SupervisedPty`
splits reader/writer/child/master behind separate locks, and the pump releases
the reader lock before taking the writer lock. A `try_lock` on the writer
silently lost CPR replies when a sender held it, leaving ConPTY stalled.
The pump now waits for the sender, writes the reply, then resumes reading;
the contention regression verifies a held writer delays (not drops) the reply.

## Open
- One-shot `cmd /c …` children never progress on this host; interactive
  shells run to completion (the product path — agents are interactive).
  Revisit on CI/a real machine before claiming `/c` support.
- The real OMP worker startup regression is opt-in (`--ignored`) because it
  requires a configured provider and spends model quota. It uses an isolated
  HTTP endpoint; it must not call back into a workstation daemon.
