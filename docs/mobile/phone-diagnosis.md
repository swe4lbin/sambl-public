# Why the web phone client is slow and unreliable

Diagnosis of today's phone client: the web UI the daemon's remote listener
serves (packages/ui `PhoneApp.tsx`, `PhoneTermScreen.tsx`, `phone-model.ts`,
`live-stream.ts`, `daemon-auth.ts`, `public/sw.js`), reached over Tailscale
through `tailscale serve`. Measured on 2026-11-30 against an isolated daemon
serving a sanitized byte copy of the live journal; no product code changed.

Every cause below has an owner:

- **daemon/API**: fixed by the API stage of this plan (run-350916).
- **native app by design**: the iOS app in `apps/mobile` avoids it by how it
  is built; the web client keeps it.
- **cheap web-client fix**: a small change in packages/ui would fix it for the
  web client. The diagnosis changed no code; a later stage of this plan
  made these fixes (see "After the cheap web-client fixes").

## Summary

The phone is slow because, after every journal event, it downloads the whole
"recent" snapshot again: 39.4 MB of uncompressed JSON on a realistic journal.
On a phone link (10 Mbit/s) one download takes about 31 s, and events arrive
faster than that, so the phone downloads all the time and its data is always
30 s or more behind. The phone is unreliable because:

- a connection that dies without a reset (iOS suspending the page, a network
  switch) is never noticed: the header keeps saying live and nothing updates;
- every reconnect downloads the 39 MB snapshot again;
- every remote request waits for the daemon lock, which is often held for
  seconds;
- the daemon crashed from out-of-memory 13 times in 8 days, and each crash
  drops every phone connection;
- opening the app while Tailscale is not connected yet shows the pairing
  screen, as if the phone had been unpaired.

## Ranked causes

| # | Cause | Impact | Owner |
|---|---|---|---|
| 1 | The whole recent snapshot (39.4 MB) is downloaded again after every event | 39.6 s to first load on a phone link, up to 893 MB/min of downloads, data 2.7 s stale on loopback and 30 s or more on a phone | daemon/API |
| 2 | A dead connection is never noticed | The phone says live but shows nothing new for good (over 90 s in the test, no end) | cheap web-client fix (done); native app by design |
| 3 | Every reconnect and resume downloads the full snapshot again | Each drop or resume costs the 31 s download again | daemon/API |
| 4 | The daemon lock is often busy, and the daemon crashes from out-of-memory | Remote requests and stream events stall for seconds; 13 crashes in 8 days drop every phone | daemon/API |
| 5 | The remote listener compresses nothing | Snapshot 4.5x (gzip) to 7.6x (brotli) too large; bundle 3.5x too large | daemon/API |
| 6 | Each snapshot costs the phone heavy CPU and memory | 345 of 358 components re-render per snapshot; 72% of the main thread is busy at phone CPU speed; 157 MB JS heap | daemon/API, then cheap web-client fix |
| 7 | A failed check at launch shows the pairing screen | A paired phone looks unpaired when Tailscale is still connecting | cheap web-client fix (done) |
| 8 | The service worker waits for the network on launch with no timeout | Launch hangs on a bad link instead of falling back to the cached shell | cheap web-client fix (done) |
| 9 | "Load older messages" can switch the phone to the 112 MB full snapshot for good | 112 MB per event (code evidence only) | cheap web-client fix (done); daemon/API |
| 10 | The device cookie lives in a per-app cookie jar on iOS | Possible second pairing after Add to Home Screen; no expiry problem found | native app by design |
| 11 | Bundle size and first load | 1.19 MB entry (339 KB gzip), small next to the snapshot | cheap web-client fix; native app by design |
| 12 | Stream frames carry whole events the client ignores | About 1.1 KB/s; idle events up to 11 KB each | daemon/API |
| 13 | Terminal streaming | Cheap: 88 KB first tail, 0.4 to 0.7 s to first output | none needed |
| 14 | Idle timeout behind `tailscale serve` | Not a cause: keepalive every 15 s | none needed |
| 15 | The remote listener logs almost nothing | Phone failures cannot be diagnosed from the logs | daemon/API |

### 1. The whole recent snapshot is downloaded again after every event (daemon/API)

**What happens.** In the store's `connect` (`packages/ui/src/store.ts:1902`),
every `/stream` event triggers a refresh (`store.ts:1962`, `onEvent: refresher.trigger`).
That refresh re-fetches `GET /snapshot` whole (`daemon.ts:75`). The refreshes
are coalesced: at most one runs at a time, 250 ms after the last event and at
least once a second (`coalesce.ts:15`). The stream frames' contents are
ignored; only their `seq` is read (`live-stream.ts:203`).

The "recent" snapshot (`packages/journal/src/lib.rs:1572`) leaves out only
archived plans' details and messages beyond 100 per plan
(`RECENT_MESSAGES_PER_RUN`). Everything else of every plan that is not
archived is in it.

**Size and time.** Measured on the journal copy: 512 MB, 200,031 events, 329
plans.

| | Recent `/snapshot` | Full `/snapshot?full=1` |
|---|---|---|
| Bytes | 39,361,232 | 112,137,421 |
| gzip (level 6) | 8,692,548 | 24,142,470 |
| brotli (quality 5) | 5,213,154 | 14,561,837 |
| Time on loopback, 10 fetches (p50 / p95) | 2,429 / 6,685 ms | 2,324 / 2,972 ms |
| Time to first byte (p50 / p95) | 2,211 / 6,227 ms | 1,381 / 2,058 ms |

In an earlier run of the same tool, the recent snapshot took 2,871 to 3,492 ms
at p50 and up to 13.6 s at p95. Times vary with what else the machine does.

**What fills the recent snapshot:**

| Field | Bytes | Rows |
|---|---|---|
| `messages` | 10.3 MB (bodies alone 9.0 MB) | 4,149 |
| `checks` | 6.1 MB | 1,192 |
| `briefs` | 5.9 MB | 1,943 |
| `knowledge_reviews` | 5.3 MB (33 KB a row) | 161 |
| `attempts` | 4.3 MB | 768 |
| `panes` | 2.6 MB | 920 |
| `knowledge` | 1.9 MB | |
| `stages` | 1.7 MB | |

The phone shows a fraction of this: open briefs, plan cards and live agents.

**On the phone (Chromium, 390x844, measured through a proxy in place of `tailscale serve`).**

| | Time to live | Downloaded |
|---|---|---|
| Cold load, unthrottled | 3,025 ms | 40.6 MB |
| Cold load, "phone over Tailscale" (100 ms RTT, 10/3 Mbit/s, 4x CPU slowdown) | **39,625 ms** | 40.6 MB |
| Warm reload (service worker, cached assets) | 2,577 ms | still 39.4 MB |

Steady state on the Briefs tab, with one event every 2 s (a working daemon
journals heartbeats, progress and messages at least that often):

- **Downloads:** 12 snapshots in 31.8 s, 473 MB in total, which is
  **893 MB/min** on loopback.
- **Staleness on loopback:** an event shows on the page after 2,740 ms at p50
  and 5,393 ms at p95.
- **At 4x CPU slowdown:** 6,805 ms at p50.
- **On a 10 Mbit/s link:** one snapshot alone takes about 31 s. The phone
  would download without pause, at about 75 MB/min, which is about 4.5 GB an
  hour of mobile data, and its view would always be 30 s or more behind.

**Fix (API stage):** a phone-sized initial state (only what the phone
screens show), then deltas over the stream instead of re-reading the
snapshot after each event. Also compression (cause 5) and a conditional
`ETag` so an unchanged snapshot is not sent again.

### 2. A dead connection is never noticed (cheap web-client fix; native app by design)

**What the tool did.** It put a TCP proxy between the page and the remote
listener, in place of `tailscale serve`. Then it made the open connections go
silent without a reset (`dead_link`), as a network switch, NAT timeout or
iOS suspend can. Next it froze the page for 30 s, as Safari does to a
backgrounded tab or PWA, while the links went dead (`freeze_dead`).

| Scenario | Fresh again | Header said |
|---|---|---|
| `dead_link` | **not within 90 s** | live throughout |
| `freeze_dead` | **not within 90 s** | live throughout (15 snapshot fetches started; none finished) |
| `drop` (connections reset) | 2,980 ms | "Reconnecting…", then live at 3,331 ms |
| `freeze_reset` (frozen 30 s, then reset) | 2,005 ms | "Reconnecting…", then live at 2,068 ms |

**Why.**

- Only an `EventSource` `error` event starts a reconnect (`live-stream.ts:236`,
  `store.ts:1967`). A silent socket never fires one.
- The daemon writes `: keepalive` every 15 s (`packages/daemon/src/http.rs:2453`;
  the longest gap measured was 15,111 ms), but the client never checks that
  it arrives.
- `fetchSnapshot` has no timeout or abort (`daemon.ts:77`). A fetch sent on a
  dead pooled keep-alive socket hangs, and the coalescer then never starts
  another (`coalesce.ts`: one run in flight).
- Nothing listens for `visibilitychange`, `pageshow` or `online` to check the
  connection on resume. `push.ts:84` only reports presence. `useOnline`
  (`PhoneApp.tsx:137`) only changes the banner.

**Fix (cheap):** a watchdog that reconnects when no frame arrived for about
2x the keepalive interval, an abort timeout on `/snapshot`, and a reconnect
on `visibilitychange` (visible) and `online`. A native app does this by
design: it ties reconnects to app lifecycle and network-path changes.

### 3. Every reconnect and resume downloads the full snapshot again (daemon/API)

**Stream resume works.** A reopen at the last seq delivered exactly the 5
events posted while it was closed, with no duplicates.

**The client does not rely on it.**

- On any stream error, `scheduleReconnect` closes the `EventSource`
  (`store.ts:1934`), which also prevents the browser's own retry. It then
  downloads the whole snapshot again before reopening the stream
  (`store.ts:1955`, `force: true`).
- The daemon sends no `id:` lines and no `retry:` field, and ignores
  `Last-Event-ID` (`http.rs:2584`).
- A browser retry of the original URL would reopen at the original cursor.
  The tool measured that: 8 events delivered, 3 of them duplicates.

So each drop, Safari resume or daemon restart costs the 39 MB download again
(`drop`: 2.98 s on loopback, about 31 s on a phone link) and a fresh render of
everything.

**Fix (API stage):** `id:` on event frames plus `Last-Event-ID` or cursor
resume, with deltas from the cursor. A full state only when the cursor is too
old.

### 4. The daemon lock is often busy, and the daemon crashes from out-of-memory (daemon/API)

**The remote listener waits for the lock everywhere.**

- Every authenticated remote request first takes the daemon lock with a
  blocking wait, to look up the device (`http.rs:711`, `remote_grant`).
- `/snapshot` takes it twice more: for the journal path, and for
  `finish_snapshot_state`.
- A device `/cmd` takes it 2 to 4 times (permits, dispatch, audit).
- The accept thread reads the remote settings under the lock every second.
- The stream's event tick skips its turn whenever the lock is busy
  (`http.rs:2527`, `try_lock`), so events reach the phone late.

**From the daemon logs** (%APPDATA%\sambl\logs, 2026-11-22 to 11-30, read
only):

- **Long lock holds:** 19,160 "the daemon lock was held long" lines (500 ms or
  more). Median 925 ms, p95 5.6 s. 1,131 were 5 s or more and 172 were 30 s
  or more.
- **The snapshot's own hold:** `finish_snapshot_state` (`http.rs:1603`) held
  it for 1,011 ms at the median and 3,172 ms at p95, 145 times on 11-29 and
  11-30.
- **The biggest holders:** the wake pump (median 677 ms), `maintain()`,
  `WorkerDone` (median 22 s) and `WorkerRepoAdd` (median 56 s).
- **Crashes:** 13 in 8 days, each `exit code 0xC0000409` right after
  `memory allocation of N bytes failed`. 8 of them failed asking for
  128 to 222 MB at once, which matches serializing a full snapshot (112 MB of
  JSON on this copy). On 11-30 there were three within 17 minutes.
- **A hang:** the supervisor killed one hung daemon (11-24, no answer for 3
  minutes).
- **Every crash drops every phone stream:** the phone reconnects and
  downloads the snapshot again (cause 3).
- **Resends:** CLI resends answered from replay rose from 18 to 135 a day to
  536 (11-29) and 337 (11-30), a sign that requests timed out.

**Fix (API stage):** look up device grants without the main lock (a
read-mostly map), build phone state off the lock, and keep the
phone path away from full-snapshot serialization. Plan run-350782 (running) works
on the daemon aborting on 128 to 217 MB allocations.

### 5. The remote listener compresses nothing (daemon/API)

`respond` (`http.rs:2704`) and `serve_static` send no `Content-Encoding`,
whatever the `Accept-Encoding`. `tailscale serve` is a Go reverse proxy and
passes the body through as it is; we know of no compression it adds.

| | Raw | gzip | brotli |
|---|---|---|---|
| Recent snapshot | 39.4 MB | 8.7 MB (4.5x smaller) | 5.2 MB (7.6x smaller) |
| Entry bundle (`index-*.js` + `.css`) | 1,188,633 B | 338,841 B (3.5x smaller) | 313,329 B |

**Other static gaps:**

- `index.html` and `sw.js` are sent with `no-cache` but no `ETag` or
  `Last-Modified`, so every revalidation downloads them again. They are small
  (1.5 KB and 7 KB).
- Hashed assets are `immutable` for a year, which is fine.

**Fix (API stage):** gzip or brotli for `/snapshot`, `/cmd` responses and
static files. Keep `/stream` uncompressed or flush per frame. Done with gzip
(see "API stage results").

### 6. Each snapshot costs the phone heavy CPU and memory (daemon/API, then cheap web-client fix)

**Per snapshot on the Briefs tab** (Chromium, production build):

- **Store work:** `sambl:apply-snapshot` (the store's `applySnapshot`, `store.ts`)
  takes 117 ms at p50 and 146 ms at p95 on this PC.
- **Main thread:** 215 ms busy per second (21%), with 24 long tasks in 32 s
  (up to 229 ms). That is about 570 ms of main-thread work per snapshot.
- **At 4x CPU slowdown:** 720 ms busy per second (72%), and 285 ms of script
  per snapshot.
- **Memory:** the JS heap is 157 MB. Each response is a 39 MB string, then
  parsed objects, then the store's copy. On an iPhone, Safari reloads pages
  that use too much memory, and that would look like "works only sometimes".
  This was not measured on a device.

**React, counted through React's DevTools hook** (`react_briefs` in the JSON):

- **345 of the 358 mounted components re-render on every applied snapshot**
  (p95 351), in about 3 commits per snapshot.
- The commit comes 13 ms after the apply ends.
- The store keeps unchanged arrays (`share`, `reuse`), but the selectors and
  components still re-render almost everything. Examples: `AgentsTab` reads
  five whole collections (`PhoneApp.tsx:369`), `ChatTab` reads every message,
  and `AgentCardView` re-renders every 5 s (`useNow`).

**Fix:** smaller state and deltas (causes 1 and 3) remove most of the cost.
After that, narrower selectors and memoized rows are a cheap web-client fix.
A native app renders only the visible list cells by design.

### 7. A failed check at launch shows the pairing screen (cheap web-client fix)

`RemoteGate` checks `/remote/whoami` once at launch
(`packages/ui/src/RemoteGate.tsx:23`). If that fetch fails for any reason (no
network, Tailscale on the phone still connecting, the daemon restarting, a
5xx), the catch shows the pairing form (`RemoteGate.tsx:31`) with the browser's
error, and never retries.

This is likely a large part of "only works sometimes". iOS often opens a Home
Screen app before Tailscale's VPN is up again, and the user then sees "Pair
this phone with Sambl" on a phone that is still paired. Only a 401 means
unpaired. This is code evidence; the tool does not run it.

**Fix:** keep the app shell, show "Can't reach Sambl", and retry on
`online` and `visibilitychange`.

### 8. The service worker waits for the network on launch with no timeout (cheap web-client fix)

Page loads go to the network first (`public/sw.js:61`), with no timeout. The
cached shell is used only when that fetch fails. On a link that hangs instead
of failing (Tailscale up but the computer asleep, a captive Wi-Fi), the launch
shows a blank screen until the browser gives up, which can take tens of
seconds. This is code evidence; the tool does not run it.

**Fix:** use the cached shell when the network has not answered within about
2 s, then update it in the background.

### 9. "Load older messages" can switch the phone to the full snapshot (cheap web-client fix; daemon/API)

How the phone gets there:

1. Opening a plan on the phone calls `selectRun(runId, 'orch')`
   (`PhoneApp.tsx:284`), so the store's view stays `'orch'` after going back.
2. Chat's "Load older messages" (`PhoneApp.tsx:570`) calls `loadFullHistory`
   (`store.ts:2217`).
3. With the view `'orch'`, `wantsFullSnapshot` (`store.ts:1029`) is then true
   for good, because only the desktop's `OrchView` ever calls
   `closeFullHistory`.
4. From then on every event downloads the **112 MB** full snapshot.

Without a plan opened first, the button does nothing, because the refresh
stays recent. The tool has a scenario for this. On this copy the
Coordinator chat had no older messages, so the button never showed and the
scenario could not run (`load_older_button_shown: false`). This is code
evidence.

**Fix:** a cheap fix keeps phone views away from `'orch'` and closes the full
history when Chat is left. The API stage should page old messages per
conversation instead.

### 10. The device cookie lives in a per-app cookie jar on iOS (native app by design)

What pairing sets (measured): `sambl_device=…; Path=/; Max-Age=34560000; HttpOnly; SameSite=Strict`,
plus `; Secure` behind HTTPS (`http.rs:1157`).

**What is not a cause:**

- **Expiry:** Max-Age is 400 days (the browser cap), and the token never
  expires on the daemon. It ends only when the device is revoked.
- **SameSite=Strict:** cookies are still sent on the page's own
  `fetch`/`EventSource` (same origin). A cross-site launch (from a
  notification, or a link opened from another app) does not send the cookie
  on the page load itself, but `index.html` needs none.
- **Safari's 7-day storage purge:** it does not apply to Home Screen apps.

**What may be a cause, not tested on a device:**

- iOS gives a Home Screen web app its own storage, apart from Safari. A phone
  paired in Safari may have to pair again inside the installed app, depending
  on the iOS version.
- The pairing QR code opens in Safari, not in the installed app.
- A `token=` query parameter does not work on the remote listener
  (`http.rs:587`), so there is no fallback when the cookie jar is empty.

The native app keeps the device token in the Keychain and sends
`Authorization: Bearer`, which the listener already accepts.

### 11. Bundle size and first load (cheap web-client fix; native app by design)

- **Entry:** `index-*.js` is 946,693 B (295,530 B gzip) and the CSS is
  241,940 B (43,311 B gzip).
- **Whole build:** 73 JS files, 4.9 MB. Mermaid, KaTeX, cytoscape and xterm
  are lazy chunks.
- **Requests:** a cold load makes 6, and fetches the snapshot once.
- **Share of the cold load:** on the phone-network profile the entry costs
  about 1 s of the 39.6 s. The rest is the snapshot (cause 1).
- **Desktop code:** the entry carries the whole desktop UI (Overview, settings
  and so on), which the phone layout does not use.

**Fix:** a phone-only entry would help a little. The native app ships its own
bundle.

### 12. Stream frames carry whole events the client ignores (daemon/API)

Each event frame is the full `SequencedEvent` JSON (`http.rs:2584`), but the
client reads only `seq`.

- **Steady state:** 19 events in 30 s, 34.6 KB, about 1.1 KB/s.
- **Idle:** 3 events in 40 s still carried 23 KB (up to 11 KB each).

This is small next to the snapshots it triggers. It will matter once the
stream carries deltas (cause 1): those must be phone-shaped.

### 13. Terminal streaming (none needed)

- **Opening a terminal:** one `session-tail` of up to 256 KiB (88 KB in the
  browser, 36 KB from the CLI-style client). The first output appears in
  423 to 679 ms.
- **Streaming:** the busy test terminal (a line every 200 ms) costs about
  1 KB/s of `output` frames and 17 ms of script per second.
- **Reopens:** opening or leaving a terminal reopens `/stream` once
  (subscribing a pane), which costs no snapshot.

The terminal path is not a cause. It suffers only from causes 2 to 4, like
the rest of the app.

### 14. Idle timeout behind `tailscale serve` (none needed)

- **Keepalive:** the daemon writes one every 15 s, and the longest silence
  measured on an idle stream was 15,111 ms.
- **The proxy:** `tailscale serve` is Go's `httputil.ReverseProxy`. It flushes
  `text/event-stream` responses at once and has no timeout on an active
  response. Its upstream idle timeout of 90 s applies to idle keep-alive
  connections only.
- **A known bug:** tailscale/tailscale issue 21894 says the proxy can cut a
  streamed response for an HTTP/1 client when the backend flushes before the
  proxy has finished sending the request body. `/stream` is a GET with no
  body, and the phone talks HTTP/2 to `tailscale serve`.

So no idle timeout explains drops. This was not measured through a real
`tailscale serve`, because the live listener is off limits for this stage.
The proxy in the tool stands in for it.

### 15. The remote listener logs almost nothing (daemon/API)

In 8 days of logs (137,781 lines) the remote listener logged only its 23
start lines ("remote listener on …") and 3 phone image uploads. Nothing
records 401s, failed pairings, stream opens and closes, write timeouts or
snapshot times (`http.rs`; the audit only journals remote writes). That is
why the phone's failures left no trace.

**Fix (API stage):** log stream lifecycle, 401s and slow phone requests,
with the device id.

## After the cheap web-client fixes

The stage "Cheap fixes to the web phone client" (run-350916) changed only
packages/ui. The daemon serves what it served before.

Measured on 2026-11-30 with the same tool and a fresh sanitized copy of the
live journal (513 MB, 200,602 events), browser phase only:
`phone-after-web-fixes.json`. "Leaves live" is when the header stopped
saying live; "fresh" is when an event posted at the start was on the page.

| Scenario | Before: fresh again | After: leaves live | After: fresh again | After: live again |
|---|---|---|---|---|
| `dead_link` | not within 90 s, said live throughout | 31.8 s | 36.5 s | 36.8 s |
| `freeze_dead` (after the 30 s freeze) | not within 90 s, said live throughout | 33.7 s | 39.0 s | 39.2 s |
| `drop` | 3.0 s | 0.2 s | 2.4 s | 3.0 s |
| `freeze_reset` | 2.0 s | 0.5 s | 2.3 s | 2.9 s |

- **Detection:** both dead-link scenarios now leave live within the 35 s the
  watchdog promises (32 s of silence, checked every 3 s).
- **`freeze_dead`:** the proxy kills the links when the page resumes, and
  the bytes that arrived during the freeze reach the page right after the
  resume. So the stream had just spoken and the resume check rightly kept
  it; the watchdog found it dead 33.7 s later.
- **The probe matters:** a first run without it (log only, its JSON was
  lost) recovered `dead_link` in 58.3 s. The reconnect's snapshot went out
  on a dead idle keep-alive connection and waited out the 30 s deadline.
- **Unchanged, as expected:** the cold load on the phone network took 40.9 s
  and steady state 1.24 GB/min on loopback (events every 2 s, fresh p50
  2.1 s). The snapshot size is the API stage's. "Load older messages" again
  had no older messages to show on this copy.

**What changed:**

- **Dead connections (cause 2).** `/stream` is now read with `fetch`
  (`FetchEventSource` in `live-stream.ts`) instead of `EventSource`, because
  `EventSource` hides the daemon's `: keepalive` comments from the page.
  - **Watchdog:** a stream that sent no byte for 32 s (two keepalives and
    2 s) is dropped. It looks every 3 s, so a dead link is noticed within
    35 s.
  - **Resume:** when the page comes back (`visibilitychange` to visible,
    `pageshow`, the Page Lifecycle `resume`, `online`), a stream silent for
    20 s (one keepalive and 5 s) is dropped. It first waits 1.5 s for bytes
    the frozen page had buffered. A watchdog tick that ran far too late
    counts as a resume.
  - **Reconnect:** a dropped stream goes through the store's reconnect, as a
    reset did. The header says "Reconnecting to Sambl…", now with Retry. A
    reconnect that is waiting out its backoff goes at once on resume or
    `online`.
- **`/snapshot` deadlines.** On a remote page a snapshot gives up after 30 s
  without an answer, or 15 s without body bytes (`fetchWithDeadlines` in
  `daemon.ts`). A big body that keeps arriving is never cut. The desktop
  waits as before, so a busy daemon is not asked twice for the same 39 to
  112 MB.
- **Dead keep-alive sockets.** The browser sends a new request on an idle
  keep-alive connection, and after a dead link those are dead too. Before
  each remote snapshot the page sends `HEAD /manifest.webmanifest`, which the
  remote listener answers without the daemon lock, up to 6 times with a 3 s
  deadline (`probeLink`). Each try that gets no answer is aborted, which
  closes its connection. A refresh that fails after a later reconnect no
  longer tears down the new connection.
- **Launch check (cause 7).** `RemoteGate` shows the pairing form only on a
  401 from `/remote/whoami`. No answer (a network error, 20 s without an
  answer, a 5xx) shows "Can't reach Sambl" with the reason and a countdown.
  It retries after 2, 4, 8 and up to 30 s, and at once on `online`,
  `pageshow` or `visibilitychange`.
- **Service worker (cause 8).** A page load gets the cached shell when the
  network has not answered within 2 s. A late answer still refreshes the
  cache for the next launch. With no shell cached yet, it waits for the
  network.
- **Load older messages (cause 9).** The full history is held only while
  the phone's Chat shows that conversation: leaving Chat or switching
  conversation closes it. The button now works outside the Plan view too
  (`wantsFullSnapshot` honours `fullHistory` in any view; the desktop's
  `OrchView` already closes it when its Messages tab goes). While it is
  open, every event still fetches the 112 MB full snapshot: paging old
  messages is the API stage's.

**What is left:**

- **Every reconnect still downloads the whole snapshot** (cause 3), now also
  after a detected dead link: the API stage.
- **Re-render cost** (cause 6): narrower selectors pay off only once the API
  stage's deltas remove most of the work. Left to that stage.
- **A phone-only entry** (cause 11): about 1 s of the 39.6 s cold load, and
  the offline shell caches only the entry `index.html` names. Not done.
- **HTTP/2 on a real phone:** the phone talks HTTP/2 to `tailscale serve`,
  one connection for every request. Aborting a request does not close it,
  so if that connection died silently, recovery waits for the browser to
  notice; the probe and the deadlines then keep failing fast and the header
  says "Reconnecting…". Measured only through the HTTP/1.1 proxy.
- **Not tested on an iPhone:** Safari's resume events and `fetch` streaming
  in a Home Screen app.

**Tests:** vitest `live-stream-dead-link`, `resume-reconnect`,
`snapshot-deadlines`, `remote-gate`, `sw-push` and `phone`. Shots of the
unreachable gate, the pairing form after a 401 and the reconnecting header:
`SHOTS=<dir> node packages/ui/scripts/verify-phone-reconnect-shots.mjs` on
the Vite dev server.

## What plan run-200960 tried

Branch `sambl/plan/6074148603/run-200960` was read only. It is unlanded, with
8 commits from 2026-10-26 on merge base `c9c7059`.

**What it built:** a phone Chat that works like a messenger.

- **Agent replies as messages:** at each turn end the daemon saves the
  agent's reply as an `agent_reply` message (`agent_replies.rs`).
- **Its own cap:** the recent snapshot keeps a plan's newest 100 replies
  apart from its other messages.
- **New phone screens:** a conversation list, bubbles, "working…", a new plan
  screen, and plan rows in the v6 style.
- **Tests:** a real-Claude e2e (9/9) and layout checks.

**What it did not touch:** performance. It recorded no payload or timing
numbers, and did not change the snapshot, the stream, reconnects or auth.

**Why it never landed:** the branch says nothing about it. Main later took
another design for the phone Chat (the Coordinator first, 71b5386 and
cd7cef6), and the branch now conflicts in `wire`, `waiting.rs`, `PhoneApp.tsx`
and `phone-model.ts`.

**What is still useful:** the `agent_reply` duplicate rules and its idea of
separate message caps, both for the native app's chat. Its added messages
would make cause 1 worse.

**Ported (2026-11-30):** the API stage of run-350916 ported run-200960's
daemon part (`agent_replies.rs`, the turn-end hooks in `waiting.rs`, the
`AgentDigest` prompt mark, the own recent cap, no `Reply:` footer on the
user's messages) with its names and wire shapes unchanged. run-200960 now
only needs its UI part, so landing it later is a small conflict.

## API stage results (run-350916)

The API stage built the app API (docs/remote-access.md, "App API"). Every
daemon/API cause above is fixed or deferred:

| # | Cause | Status |
| --- | --- | --- |
| 1 | Whole snapshot after every event | **Fixed for the app:** phone-sized reads (`/app/inbox`, `/app/conversations`, paged messages, `/app/plans`, `/app/plans/<run>`, `/app/agents`) and slim stream hints whose `scope` names the one read to refetch; an unchanged read answers 304. **Web client:** its snapshot now comes gzipped (below); moving it to the `/app/` reads is web-client work, left to a later stage. Deltas over the stream were not built: hints plus small scoped reads give the app the same result with one code path for first load and refresh. |
| 3 | Every reconnect downloads the snapshot | **Fixed:** `id:` on event frames, resume from `Last-Event-ID` or `since=`, `retry:`; `event: reset` tells a client its cursor cannot be resumed (past the head, or a slim stream more than 2000 events behind). The app refetches only its open reads. A browser's own `EventSource` retry no longer duplicates events. |
| 4 | Lock waits and out-of-memory crashes | **Fixed on the remote path:** device tokens, remote settings, `/app/` reads and stream events no longer take the daemon lock (`DeviceDirectory`, `app_api::OffLock`, events read off the stream's own journal reader on every tick); a test holds the lock 4 s and still gets reads and events. **Deferred:** the web client's `/snapshot` still takes the lock for `finish_snapshot_state` (web-client path, gone once it uses `/app/` reads); the crashes are plan run-350782's (the 128-337 MB snapshot allocations). |
| 5 | No compression | **Fixed:** gzip on the remote listener for `Accept-Encoding: gzip`, JSON and the UI bundle; ETags and 304 for `index.html`, `sw.js` and assets. Bodies above 1 MiB (the snapshot) use the fastest level: 3.1x instead of level 6's 4.5x, at a fraction of the CPU. Brotli deferred: gzip was in the dependency tree already, and brotli would add a crate to shrink the snapshot, which the app no longer downloads. |
| 6 | Phone CPU and memory per snapshot | **Fixed for the app by design** (small reads, native lists). The web client's re-render cost is web-client work. |
| 9 | "Load older" switches to the full snapshot | **API part fixed:** paged history per conversation (`before`, `limit`, `with`), 50 lines a page, at most 200. The web client's switch is a cheap web-client fix. |
| 12 | Stream frames carry whole events | **Fixed:** `slim=1` frames carry `seq`, `kind`, `scope` and ids only. |
| 15 | The remote listener logs almost nothing | **Fixed:** refused tokens (why), stream opens and closes (cursor, head, slim, resumed, why closed, events sent), snapshot reads (bytes, ms) and failed or slow remote commands, each with the device id. |
| 2, 7, 8 | Dead link, pairing screen on a failed check, service worker without timeout | Web-client causes; the API now offers heartbeats (`event: ping`, `heartbeat=` 5-60 s) for a watchdog. |
| 10, 11 | Cookie jar, bundle size | Native app by design: Bearer header (all routes), `POST /pair` returns the token. |

Also new for the app: `GET /app/capabilities` (version and feature checks,
open without a token), each chat line's delivery state, and request ids
applied once across daemon restarts (kept 24 h in `journal_meta`), so an
outbox resend never sends a message or an answer twice. No push
registration: APNs needs the paid program, and the user chose the free path
(dec-357770), so notifications stay Web Push to the PWA.

### Before and after (measure-phone)

`phone-after.json` was measured on 2026-11-30 with the same tool on a fresh
byte copy of the same live journal (514 MB, 201,091 events), with a release
`sambld` built at the API stage's tip. The web client was unchanged, so its
numbers show only what the API changed underneath it. Times on loopback vary
with the machine's load: the check slot was shared with other plans' checks.

**The app's reads** (new; wire bytes are gzipped, p50 of 10 on loopback):

| Read | Rows | Bytes | Wire | p50 |
| --- | --- | --- | --- | --- |
| `/app/inbox` | 63 briefs, 35 attention items | 223,581 | 50,562 | 12 ms |
| `/app/conversations` | 133 conversations | 47,881 | 9,935 | 107 ms |
| `/app/plans` | 133 cards | 43,556 | 6,655 | 54 ms |
| `/app/agents` | 11 agents | 3,883 | 1,297 | 25 ms |
| `/app/conversations/<run>/messages` | one page | 1,207 | 633 | 2 ms |
| `/app/plans/<run>`, the largest plan | 81 stages, 84 attempts (21 left out), 10 checks (447 left out) | 688,426 | 190,360 | 84 ms |

- **First screen:** inbox, conversations and plans together are 67 KB on the
  wire, where the web client downloads the 12.6 MB gzipped snapshot (39.3 MB
  before). At 10 Mbit/s that is about 0.05 s instead of 31 s.
- **Unchanged reads:** an `If-None-Match` revalidation answered 304.
- **The largest read** is a plan's detail, because of its stages' specs: 0.19
  MB on the wire for an 81-stage plan. Trimming specs out of it is a possible
  next step if the app needs it.

**The stream:**

| | Before | After |
| --- | --- | --- |
| Event frames, steady load (1 event per 2 s plus journal traffic) | 1,146 B/s | 1,284 B/s full; **55 B/s slim** (`slim=1`) |
| `id:` and `retry:` | not sent | sent |
| Reopen with `Last-Event-ID` after 5 events missed | not supported (a browser retry: 8 events, 3 duplicates) | **5 events, 0 duplicates** |
| Slim reopen 50,000 events behind | | `event: reset` (`gap`) in 16 ms, nothing replayed |
| Longest idle gap (heartbeat) | 15,111 ms | 16,136 ms |

**What the unchanged web client gained** (gzip, ETags):

| | Before | After |
| --- | --- | --- |
| Recent snapshot on the wire | 39,361,232 B | **12,622,966 B** (gzip at the fastest level) |
| Full snapshot on the wire | 112,137,421 B | 35,670,598 B |
| Entry bundle on the wire | 1,188,633 B | 337,588 B |
| `index.html` revalidation | no ETag, downloaded again | 304 |
| Cold load, "phone over Tailscale" | 39,625 ms, 40.6 MB | **14,414 ms**, 13.0 MB |
| Cold load, unthrottled | 3,025 ms | 1,960 ms |
| Steady state, downloads | 893 MB/min | 393 MB/min |
| Steady state, event to fresh page (p50 / p95) | 2,740 / 5,393 ms | 2,040 / 3,435 ms |
| Steady state at 4x CPU, event to fresh page (p50) | 6,805 ms | 4,114 ms |
| `drop` (connections reset) | fresh after 2,980 ms | 2,248 ms |
| `dead_link`, `freeze_dead` | never fresh within 90 s | never fresh within 90 s (web-client watchdog, cause 2) |

The API stage's web-client numbers predate the cheap web-client fixes, which
landed on the plan branch beside it (their own numbers, `dead_link` and
`freeze_dead` included, are in `phone-after-web-fixes.json`). The web client
still downloads the whole snapshot after every event (393 MB/min on
loopback); moving it to the `/app/` reads and the slim stream is left for
later. The native app uses the reads from the start.

## How to measure (before and after)

`packages/ui/scripts/measure-phone.mjs` measures all of the above against an
isolated daemon and writes `docs/mobile/measurements/phone-<label>.json`. The
results above are in `phone-before.json`, the API stage's in
`phone-after.json`; the numbers after the cheap
web-client fixes are in `phone-after-web-fixes.json` (browser phase only:
`--skip static,snapshot,stream,terminal`). Inside a `sambl check run` the
tool writes to the check's own output folder, which is removed when the
check ends: set `VERIFY_OUT` to a folder of yours in the same command.

```
pnpm --filter sambl-ui build
cargo build --release -p sambl-daemon --bin sambld        # or a sambld.exe built at the commit to measure
node packages/ui/scripts/measure-phone.mjs --bin target/release --label before
# after the API stage's changes, same journal copy source:
node packages/ui/scripts/measure-phone.mjs --bin target/release --label after
```

Through `sambl check run` the commands run in cmd.exe, and the check sets
`VERIFY_OUT` to an output folder it deletes afterwards: keep the JSON with
`--commands 'set "VERIFY_OUT=docs\mobile\measurements" && node packages/ui/scripts/measure-phone.mjs --bin target\release --label after'`.
The `app` phase (`--skip app` leaves it out) measures the app API on a daemon
that has it, and records `supported: false` on one that does not.

**What the tool does:**

- **Journal:** it copies the bytes of the newest journal in
  %APPDATA%\sambl\journals (or `--source <dir>`) into `SAMBL_SCRATCH_DIR`.
  It never opens the live file as a database.
- **Sanitizing the copy** (`packages/ui/scripts/lib/journal-copy.mjs`): it
  pauses every plan, points every path at a folder that does not exist, drops
  the push keys, and moves remote access to a free loopback port with the
  placeholder public URL `https://phone.example.net`.
- **Daemon:** it runs `sambld serve-http` in test mode with compiled fake
  agents on `--port` (default 4790). It refuses 4499 and 4500.
- **Pairing:** it pairs a device the way a phone does, then measures only
  through the remote listener, with the cookie.
- **Output:** only numbers, hashed asset names and key names go into the JSON.

A full run took about 11 minutes on this PC (2026-11-30).

**Options:**

- `--skip static,snapshot,stream,terminal,browser` leaves phases out.
- `--browser none` skips the page.
- `--seconds` and `--event-every-ms` set the load.
- `SAMBL_E2E_KEEP=1` keeps the scratch folder.

It needs Chrome at the default path, or Playwright's Chromium.
`--browser webkit` needs the WebKit build that matches playwright-core 1.63
(`webkit-2359`). That build is not installed on this PC (only `webkit-2370`),
so no WebKit numbers were taken.

**Limits of these numbers:**

- The phone is desktop Chromium with phone emulation, not an iPhone.
- The "phone network" is DevTools throttling. The proxy stands in for
  `tailscale serve`.
- Chromium's page freeze (`Page.setWebLifecycleState`) stands in for iOS
  suspension.
- Times on loopback depend on the machine's load (two runs gave recent
  snapshot p50 2.4 s and 3.5 s).
- Live-device checks left for the native app's verification: Safari's own
  EventSource behaviour on resume, the Home Screen cookie jar, and memory
  kills.
