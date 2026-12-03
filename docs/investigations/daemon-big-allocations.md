# sambld's big single allocations (run-350782, stage "Find the 128-217 MB single allocations")

Measured 2026-11-30 on a byte copy of the live journal `b7b5a760.db` (497 MB, latest seq 352710,
195 918 event rows) with a test-only counting allocator. Nothing ran against the live daemon.

**Fixed** by the stage "Stop the full snapshot answer from needing 128-337 MB": answers are
streamed, resends share one build, and CLI verbs read a lean view. The before/after table on a
copy from 2026-11-30 18:51 is in "After the fix" below.

## Result in one paragraph

Both big blocks come from the **full snapshot answer** (`Snapshot` over `POST /cmd`, which most
agent CLI verbs use, and `GET /snapshot?full=1`). The full snapshot serializes to **109.5 MB of
JSON** on the copy.

- **128 MiB (134217728).** `serde_json::to_string` grows its buffer by doubling, and for 64-128 MiB
  of JSON it ends at a 2^27 block.
- **~200 MB exact block (202583218 to 217269580).** `snapshot_rpc_answer` wraps that JSON in
  `format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{result}}}")`. `format!` first copies the
  JSON into an exact-size buffer (109493740 B). Pushing the closing `}` then doubles that buffer to
  **218987480 B = 2 × (JSON + 30 bytes)**.
- **Why the size grows.** The block is twice the snapshot JSON, so it grows with every stored
  check, message, brief and attempt.
  - The live aborts match: 217269580 / 2 = 108.6 MB of JSON on 11-29, against 109.5 MB on the copy
    taken three hours later.
  - From 11-25 to 11-29 the JSON grew from 101.3 to 108.6 MB, about 1.8 MB a day.
- **A third copy.** `respond_full` makes another exact copy (109.5 MB), so one CLI snapshot request
  peaks at **337 MiB** live.
- **Resends multiply it.** The CLI resends an unanswered `/cmd` every 8 s for up to 5 minutes. A
  read is never deduplicated, and one snapshot takes 9-10 s even on an idle copy. Two at once peak
  at **558 MiB**.
- **What the logs show.** Every recent abort is preceded by a run of `finish_snapshot_state` lock
  holds (`http.rs:1603` / `1597`, once every 1-2 s), which is exactly this request repeating.
- **Everything else is small.** No other measured path asks for more than 7 MB in one block.

## How it was measured

- **Allocator.** `packages/daemon/src/alloc_probe.rs` holds a counting `GlobalAlloc` over `System`.
  It records live bytes, peak, the largest single block (a grown `realloc` counts its new size,
  which is the size an OOM abort prints), and a stack for every block of 32 MiB or more.
- **Never in sambld.** It is compiled only into the lib test binary (`#[cfg(test)]`) and installed
  only with the `alloc-probe` feature.
- **The test.** `packages/daemon/src/alloc_probe_tests.rs`, `a_live_journal_copy_alloc_probe`
  (ignored), clones the copy and isolates it as `live_copy_tests.rs` does: folders point nowhere,
  plans are paused, agents are fakes.
- **What it measures.** Each operation, through the real HTTP handler where there is one. The
  client counts and drops answer bodies, so its own buffers do not show up.

Run it (copy the live `.db` and `-wal` into `SAMBL_SCRATCH_DIR` first), as a check:

```
sambl check run --commands "set SAMBL_LIVE_COPY=<scratch>\copy\b7b5a760.db&& cargo test -p sambl-daemon --lib --features alloc-probe -j 2 -- --ignored --nocapture --test-threads 1 a_live_journal_copy_alloc_probe"
```

Or from Git Bash: `SAMBL_LIVE_COPY=<scratch>/copy/b7b5a760.db cargo test -p sambl-daemon --lib --features alloc-probe -j 2 -- --ignored --nocapture a_live_journal_copy_alloc_probe`.
It needs about 0.6 GiB at its peak and takes about 2 min 20 s after the build (check-353010: build
6 min 36 s, run 2 min 19 s).

## Measured (check-353010, copy of 2026-11-29 23:38)

| Path | Code | Largest single block | Peak live | Scales with | Fix |
|---|---|---|---|---|---|
| **`POST /cmd` Snapshot** (CLI: `plan list`, `settings`, check host, fork, most verbs that read state) | `http.rs:1650` `serde_json::to_string`; `http.rs:1651` `format!`; `http.rs:2713` `respond_full` | **218987480 B (208.8 MiB)** from `format!` (2 × JSON); also 128 MiB from `to_string` and 109.5 MB from `respond_full` | 337 MiB | 2 × full snapshot JSON (109.5 MB) | Stream the answer: write the head, then `serde_json::to_writer` into a `BufWriter` over the socket with chunked encoding, or write `{"jsonrpc":..,"result":` + body + `}` as three writes with a precomputed length. At the least, use `String::with_capacity(json.len() + 64)` and `push_str` so there is no doubling, and write head and body separately. Better still: CLI verbs should ask for what they need (plans, settings, one run) instead of the whole dump. |
| 2 × `POST /cmd` Snapshot at once (one CLI resend) | same | 218987480 B | **558 MiB** | × concurrent requests | Answer a resent `Snapshot` from the run already under way (`replay::once` keyed by request id, as `runs_git` reads are), or let one snapshot build at a time and have the others wait for it. Also drop the work when the client has hung up (`peer_closed` before serializing). |
| **`GET /snapshot?full=1`** (CLI `sambl snapshot`, `fetch_snapshot`) | `http.rs:755` `to_string`; `http.rs:2713` `respond_full` | **134217728 B (128 MiB)**, from `to_string` doubling (32 → 64 → 128 MiB) | 265 MiB | full snapshot JSON; becomes 256 MiB once the JSON passes 128 MiB | Stream it with `to_writer` (chunked), never build one `String`. |
| Remote device `/cmd` Snapshot (`handle_rpc` → `serde_json::Value` tree → `to_string`) | `lib.rs:7678`, `http.rs:882` | 134217728 B (128 MiB) | **401 MiB** (the JSON tree) | full snapshot | Same path as the local one: `snapshot_rpc_answer`, streamed. |
| `serde_json::to_string(full snapshot)` alone | | 134217728 B | 128 MiB | JSON size | (see above) |
| `Journal::snapshot` (full, decoded) | `journal/src/lib.rs:1554` | 6815744 B | 137 MiB | rows of every table | Page or drop full reads; the decode is many small blocks. |
| `GET /snapshot` (recent; the UI polls it) | `http.rs:755` | 67108864 B (64 MiB) from `to_string` | 119 MiB | recent JSON, 37.9 MB | Stream, as above. Next to cross: 128 MiB once the recent JSON passes 64 MiB. |
| `Journal::recent_snapshot` (decoded) | `journal/src/lib.rs:1572` | 6619136 B | 68 MiB | | |
| open + replay (`Daemon::open_http`) | `lib.rs:1876` | 6815744 B | 55 MiB | | none needed |
| `/stream?cursor=0` catch-up | `http.rs:2560-2600` (`REPLAY_BATCH` 2000) | 6068241 B | 18 MiB | one batch of 2000 events | none needed (batched) |
| `MessageList`, busiest plan, all messages | `messages.rs:189` | 6619136 B | 38 MiB | messages of one plan (2.98 MB answer) | `limit` by default |
| `Journal::messages` (every message) | `journal/src/lib.rs:1263` | 6815744 B | 35 MiB | all 16 034 messages | |
| `CheckStatus` (plan) | `checks.rs:2705` | 368640 B | 1.8 MiB | | none |
| `CheckLog` default tail / `max_bytes` 1 GiB on the 123.6 MB log (check-320792) | `checks.rs:2741` (`LOG_READ_MAX` 1 MiB) | 131072 B / 2097152 B | 0.3 / 4 MiB | capped at 1 MiB | none (already capped) |
| `journal.checks()` scan (`interrupt_checks` on open) | `checks.rs:2388` | 4915200 B | 40 MiB | 7 212 checks | read only running checks (`running_checks`) |
| `Journal::lean_snapshot` (knowledge, family checks) | `journal/src/lib.rs:1752` | 3538944 B | 35 MiB | | |
| `tick_briefs` incl. `sync_plans` (2 rounds) | `briefs.rs:1795` | 51712 B | 0.3 MiB | | none |
| `check_stalls` | `stall.rs:358` | 0 | 0 | | none |
| `poll_exits` | `lib.rs:7208` | 1867776 B | 18 MiB | | none |
| `maintain_journal` (dead panes, compaction, WAL checkpoint) | `upkeep.rs:17` | 425984 B | 3.8 MiB | | none |
| `read_after(0, 2000)` | `journal/src/lib.rs:644` | 1785856 B | 2.3 MiB | | none |

### Not measured, and why

- **Pane scrollback and screens.** The copy has no live PTYs (agents are fakes and nothing is
  woken). The code bounds them: each ring is `RING_CAP` = 256 KiB (`lib.rs:1230`), stream deltas
  come from that ring, and `SessionTail` reads it.
- **Replay cache.** It keeps up to 4096 answers for 10 min (`replay.rs:19-21`), counted in answers
  rather than bytes, and only for changes and the three Git reads. `Snapshot` is never kept
  (http.rs:840-845), so the cache holds no snapshot.
- **Knowledge and Git output.** The maintenance-thread jobs (origin sync, land previews, release
  states, sweep, sizing) run Git or touch real folders, so they were left out of an isolated copy.
  Their snapshots are `lean_snapshot` (3.4 MB largest block, above).
- **HTTP request bodies.** These are capped at `MAX_BODY` = 8 MiB (`http.rs:412`), and attachments
  stream to disk.
- **Live dump (optional step 3).** Not taken: C: is 96 % full (41.5 GB free) and the dump is about
  400 MB. The copy reproduces both blocks exactly, so it was not needed.

## The abort sizes explained

| Abort | Size | Path |
|---|---|---|
| 11-25 20:13, 11-27 10:48, 11-29 12:41, 11-29 20:48, 11-30 15:59, 11-30 16:09 | 202583218, 207107770, 212379326, 217269580, 221533722, 221597240 | `format!` in `snapshot_rpc_answer` (`http.rs:1651`): 2 × (full snapshot JSON + ~30 B) |
| 11-29 08:49, 11-29 12:29 | 134217728 | `serde_json::to_string` of the full snapshot (`http.rs:1650` or `http.rs:755`). The JSON was 64-128 MiB. |
| 11-24 08:48 | 33554432 | Probably the same doubling buffer at 32 MiB: the recent snapshot's `to_string` while it was 16-32 MB, or an earlier step of a full one. Not proven: no stack was kept. |
| 11-25 6815744 | 6815744 | The exact largest block of the journal decodes (`Journal::snapshot`, `messages`, open). Plain commit exhaustion, covered by stage 2. |
| 1769472, 3309568 | | Small blocks: commit exhaustion, covered by stage 2. |

While this stage ran, the live daemon aborted three more times (11-30 15:51, 15:59, 16:09). The
15:59 and 16:09 aborts asked for 221533722 and 221597240 B: 2 × 110.8 MB of JSON, the same
`format!` block. Each followed a burst of 5-8 snapshot lock holds (`http.rs:1603`). The
journal was 507 MB by then.

The ~5 MB per two days growth of the series is twice the growth of the full snapshot JSON. Its
largest parts are the stored projection rows: checks 35.5 MB, messages 32.6 MB, briefs 14.7 MB,
attempts 10.5 MB, stages 5.2 MB, role states 5.3 MB, knowledge reviews 5.0 MB and proposals
4.8 MB (119 MB of payload in all).

## Fixes, in order of effect

Status: 1, 2, 3 and 5 are done (see "After the fix" below); 4 is not.

1. **Stream the full snapshot.** Use `serde_json::to_writer` straight into the socket for
   `/cmd` Snapshot and `GET /snapshot`. That removes all three ≥ 100 MB blocks, with peak live
   down to the decoded snapshot (137 MiB). If streaming is too big a change: size the buffer once
   (`with_capacity`), never `format!` around it, and write head and body separately. That leaves
   one 109 MB block instead of 128 MiB + 209 MiB + 104 MiB.
2. **One snapshot at a time.** A resent `Snapshot` waits for the one under way: key it in
   `replay::once` like `RunLandPreview`, or keep a single in-flight build that others share. Skip
   the work if the client already closed.
3. **CLI verbs ask for less.** Most callers of `{"kind":"snapshot"}` (`packages/cli/src/main.rs`,
   `settings.rs:672`, `check_host.rs`, `fork.rs`, `brief.rs:559`) need plans, settings or one run,
   not 16 k messages and 7 k checks.
4. **Cap what a full snapshot carries.** Old checks, messages and briefs of archived plans could go
   to paged reads (`?full=1` is already "everything").
5. **Bound the recent view.** It now needs a 64 MiB block (37.9 MB JSON) every time the UI polls.

## After the fix (stage "Stop the full snapshot answer from needing 128-337 MB")

Fixes 1, 2, 3 and 5 below are done; fix 4 is not (see "What still makes it big").

### What changed

- **Streamed answers** (`http.rs` `respond_json`). Every JSON answer of `/cmd` and `GET /snapshot`
  is serialized twice: once into a counting writer, for `Content-Length`, and once through a
  64 KiB `BufWriter` straight into the socket.
  - No `to_string`, no `format!` and no response copy remain. The RPC envelope is a small struct
    (`RpcResult`) serialized around the borrowed snapshot, and its bytes are the same as before.
  - A small answer still goes out in one write. A bigger one turns off Nagle, as `/stream`
    already does.
  - The wire format is unchanged. The bytes are the same, and so is `Content-Length` (the CLI
    reads up to it and does not decode chunked bodies, so chunked encoding was not an option).
  - `respond_full` no longer copies a body over 64 KiB behind its head.
- **One build per view, shared** (`snapshot_flight.rs`). There are four views: full, recent, lean,
  and lean with briefs.
  - A request joins the build under way when it is a resend (same `request_id`) or when the
    journal is still at the seq where that build began.
  - A finished build answers resends of its own request for 10 s, longer than the CLI's 8 s
    resend. After that a timer drops it.
  - Every other request waits for the build under way, then reads its own. So one view never
    has two builds at once, and a new request never gets daemon state (memory, releases) older
    than itself.
  - Remote devices allowed to read (`remote_permits`) now take the same streamed path instead of
    the `serde_json::Value` tree.
- **CLI verbs ask for less** (new read-only command `snapshot-lean`, `Command::SnapshotLean
  { briefs }`, `Journal::lean_view`).
  - It carries everything the full snapshot does except messages, artifacts and finished checks.
    Running checks stay, because stage waits read them. Briefs come only with `briefs: true`.
  - The CLI's `lean_snapshot` helper (`packages/cli/src/main.rs`) sends it. If an older daemon
    answers "unknown variant `snapshot-lean`", the helper falls back to the full `snapshot`.
  - These verbs moved to it:
    - `plan list`, `plan status`, `plan base`, `plan create`, `plan fork`, `plan notes`,
      `plan settings`, `plan testing`, `plan suggest`
    - `session new`, `session list`, `session promote`
    - `workspace knowledge …` (and `knowledge add`), `workspace setup`, `workspace rename`,
      `workspace show`, `workspace settings`, `workspace testing`, `workspace sliders`,
      `workspace check-host …`, `check-host …`
    - `settings`
    - the role, release, decision and prod verbs' workspace lookup (`roles.rs` `role_workspace`)
    - `brief list`, with `briefs: true`
  - None of these verbs reads messages, artifacts or finished checks from the snapshot.
    - `plan status` reads `stage_waits`, and the lean view computes them from the stages,
      attempts and running checks it carries.
    - `message list/show`, `check status/log` and `brief answer` have commands of their own and
      never used the snapshot.
  - Only `sambl snapshot` (`GET /snapshot?full=1`) and `sambl cmd '{"kind":"snapshot"}'` still
    ask for everything.
- **UI.** The UI behaves the same. It uses `GET /snapshot` and `?full=1`, which are streamed and
  shared but otherwise unchanged. The UI never sent `/cmd` Snapshot. The generated wire types gain
  the `snapshot-lean` command.
- **No `try_reserve` was needed.** After these changes no path measured below asks for a block
  over 6.5 MiB: the decoded journal rows, the same as before. There is no big block left to
  reserve. The one exception is the stdio and pipe transport (`sambld serve`, `serve-pipe`; see
  below), which the HTTP daemon does not use.

### Regression tests (`packages/daemon/tests/snapshot_alloc.rs`)

The test binary installs the counting allocator for itself only. It runs in the normal
`cargo test -p sambl-daemon` and needs no feature flag.
- **Data.** Each daemon serves an in-memory journal (`Daemon::over_journal`) of 10 000 messages
  of 4 000 bytes, about 41 MB of snapshot JSON. Nothing comes from live data, and no files are
  left behind. (A first version used a journal file under `%TEMP%`. The daemon thread never
  closes it, so its folder could not be removed.)
- **Before.** The "before" column below is the old answer path (`to_string`, then `format!`,
  then `respond_full`) put back into this code for one run.
- **Earlier version.** With a journal file, the same tests failed on the plan branch at 1496d08:
  79.9 MiB, and 266.2 MiB against 146.3 MiB.

| Test | Before (old answer path) | After |
|---|---|---|
| `a_full_snapshot_over_cmd_never_needs_a_block_as_big_as_its_json`: one `/cmd` Snapshot, largest block < 32 MiB | **fails**: 83789694 B (79.9 MiB, `format!`) | passes: 6815744 B (6.5 MiB) |
| `a_resent_snapshot_does_not_double_the_peak`: a request and its resend (same request id), both sent before either is answered; the pair must peak below 1.25 × one request | **fails**: 224.7 MiB against 152.8 MiB | passes: 45.4 MiB against 90.4 MiB (two runs, the same) |

The first test also checks two things:
- The `/cmd` answer is byte for byte `{"jsonrpc":"2.0","id":7,"result":` + the `GET /snapshot?full=1`
  body + `}`, apart from the `memory` object, which changes between two reads.
- `snapshot-lean` leaves the messages out.

The other tests:
- `snapshot_flight::tests` covers joining, a failed build and a panicking build.
- `http::tests::a_snapshot_resend_shares_its_answer_and_a_new_request_reads_afresh` replaces
  `a_snapshot_is_answered_fresh_each_time_and_never_kept_for_resends`. A resend (same request id)
  now gets the first answer while it is kept; a new request still reads afresh.

### Live journal copy, before and after (check-357526)

The copy was taken 2026-11-30 18:51: 510 MB plus its WAL, seq 357821, full snapshot JSON
111 438 776 B. The probe test has two new rows:
- A "before" row rebuilds the old `/cmd` Snapshot answer (`to_string`, then `format!`, then the
  response copy) on the same copy.
- The two-at-once row now sends one request id, as a CLI resend does.

The "before" figure for two requests at once comes from check-353010, on the 11-29 copy (109.5 MB
of JSON). The code that measured it no longer exists.

**About the times.** All times are from a debug test build on a loaded machine (another plan's
builds were running), so compare them only within this table. The streamed answer serializes
twice: one pass counts the bytes, the other writes them. In this debug build that adds several
seconds to a full answer. No release build was measured.

| Path | Largest single block before | after | Peak live before | after | Time before | after |
|---|---|---|---|---|---|---|
| **`POST /cmd` Snapshot** (full) | **222889644 B (212.6 MiB)**, plus 128 MiB and 2 × 106.3 MiB | **6815744 B (6.5 MiB)** | **340.6 MiB** | **138.7 MiB** (the decoded snapshot) | 19.9 s (read + build, no socket) | 33.3 s (read + 2 passes + socket) |
| 2 × `POST /cmd` Snapshot at once, one request id (a CLI resend) | 218987480 B (check-353010) | 6815744 B (6.5 MiB) | 558 MiB (check-353010) | **138.8 MiB** (one shared build) | n/a | 37.1 s |
| `GET /snapshot?full=1` | 134217728 B (128 MiB, `to_string`) | 6815744 B (6.5 MiB) | 265 MiB (check-353010) | 138.7 MiB | n/a | 36.1 s |
| `GET /snapshot` (recent, UI poll; 38.8 MB) | 67108864 B (64 MiB, check-353010) | 6619136 B (6.3 MiB) | 119 MiB (check-353010) | 70.6 MiB | n/a | 15.3 s |
| `POST /cmd` SnapshotLean (CLI verbs; 27.0 MB) | (was the full snapshot: see row 1) | 3538944 B (3.4 MiB) | (340.6 MiB) | 35.6 MiB | (19.9 s) | 9.4 s |
| `POST /cmd` SnapshotLean with briefs (`brief list`; 42.0 MB) | (was the full snapshot) | 6619136 B (6.3 MiB) | (340.6 MiB) | 62.6 MiB | | 12.7 s |
| `POST /cmd` MessageList (busiest plan, 3.0 MB) | 6619136 B | 6619136 B | 38 MiB (check-353010) | 12.8 MiB | | 9.0 s |
| `handle_rpc` Snapshot (stdio and pipe transport only, not HTTP) | 134217728 B | 134217728 B (unchanged) | 401 MiB | 407.7 MiB | | 29.6 s |

The other rows of the first table (open, stream catch-up, check reads, upkeep) are unchanged:
they all stay under 7 MB per block.

### What still makes it big

- **The decoded full snapshot (138.7 MiB live) is still read whole** for `?full=1` and `/cmd`
  Snapshot. Its largest blocks are 6.5 MiB, but every request that does not share a build needs
  the whole of it while it streams.
  - Its JSON is 111.4 MB. The largest parts are the same as above: checks 35.5 MB, messages
    32.6 MB, briefs 14.7 MB and attempts 10.5 MB, and they grow about 1.8 MB a day.
  - Fix 4 (paging archived plans' old checks, messages and briefs out of `?full=1`) was not done.
    The UI's full-history view (`store.ts` `wantsFullSnapshot`) shows all of them, so it would
    change what the UI shows.
- **The lean view is 27 MB**, mostly attempts (10.5 MB), stages, role states, knowledge reviews
  and proposals. It is streamed, and its largest block is 3.4 MiB.
- **The stdio and pipe transport** (`sambld serve`, `serve-pipe`, `Daemon::handle_rpc`) still
  builds a `serde_json::Value` tree and `to_string`s it, giving 128 MiB and 408 MiB for a full
  snapshot.
  - The CLI uses that transport only when `SAMBL_DAEMON_URL` is unset and no HTTP daemon runs.
    Agents and the live daemon always have HTTP.
  - CLI verbs now send `snapshot-lean` there too.
- **Each streamed answer is serialized twice** (one counting pass). This costs CPU, not memory.

## Outside settings that would help (none changed)

Read on 2026-11-30:

- RAM: 14.5 GB visible, 0.66 GB free.
- Commit limit: 58.5 GB, 17.4 GB free.
- Pagefile: one, `C:\pagefile.sys`, system-managed (`AutomaticManagedPagefile` true), allocated
  42.9 GB, peak use 13.3 GB.
- Disk: C: is the only fixed drive, 41.5 GB free (96 % used).

What would help:

- **Fixed-size pagefile** (initial = maximum, e.g. 48-64 GB) instead of system-managed. A
  system-managed pagefile grows on demand. A burst of 100-200 MB requests, plus Angular and cargo
  builds, can hit the current commit limit before it grows, and then the allocation fails even
  though disk is free.
- **More free space on C:.** With 41.5 GB free the pagefile cannot grow much further. The trim
  limits (`sambl-disk-hogs`) and the 8.9 GB of `%TEMP%` test folders are the cheap wins.
- **A pagefile on a second disk,** if one is ever added. There is none now, so this does not apply
  today.
- **Fewer heavy jobs at once** (`max_heavy_jobs` 1 already). Booking `ng test` at 16-29 GB is what
  uses up the commit limit. The daemon's 300-550 MiB snapshot bursts are what fails when it runs
  out.
