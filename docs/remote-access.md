# Remote access: a phone over Tailscale

Sambl can serve a paired phone over a private network. It is off by
default. When it is off, nothing changes: the daemon listens on
`127.0.0.1:4499` only, where the desktop shell, the CLI and loopback pages
use the per-install API token (docs/daemon-ops.md, "Security model"). That
token never opens the remote listener, and a device token never opens the
loopback one.

## How it works

- **A second listener.** With remote access on, the daemon also listens on
  `RemoteSettings.listen` (default `127.0.0.1:4500`). The setting is stored
  in the journal (`remote-settings-changed`). A daemon thread binds, rebinds
  or closes the listener within a second of a change. Because the setting is
  in the journal, it also applies after a restart and however the daemon was
  started: by the desktop shell, `sambl daemon start` or a supervisor.
- **Host and Origin checks.** On the remote listener, `Host` and `Origin`
  must name the host of the public address (`RemoteSettings.public_url`),
  the listen IP when it is a specific address, or loopback (for a local
  proxy). Any other host gets 403. The loopback listener keeps its own
  checks unchanged, so `tailscale serve` must point at the remote port, not
  at 4499.
- **Device tokens.** Every API request on the remote listener (`/snapshot`,
  `/stream`, `/cmd`, `/remote/whoami`, the app API's `/app/...` reads, and
  brief images at `/briefs/<brief id>/images/<n>`) needs a paired device's
  token. It can come as `Authorization: Bearer <token>` (a native app) or as
  the `sambl_device` cookie that pairing sets (`HttpOnly; SameSite=Strict`,
  plus `Secure` behind HTTPS); the header wins when both are sent. The
  journal stores only the token's SHA-256. Without a valid token the request
  gets 401, and the daemon log says why (no token, or an unknown or revoked
  one). `GET /app/capabilities` is the one API route open without a token.
  `/shutdown` is always refused on this listener.
- **No wait for the daemon lock.** The listener checks a device token, and
  follows the remote settings, through a copy of the paired devices the
  daemon keeps up to date (`remote::DeviceDirectory`), so a long command
  holding the daemon lock does not stall every phone request.
- **gzip.** Answers of 1 KiB or more (JSON, the UI bundle's scripts and
  styles) are gzipped for a client that sends `Accept-Encoding: gzip`, on
  this listener only. `/stream` is never compressed.
- **The UI bundle.** Any other `GET` on the remote listener serves the built
  UI (`packages/ui/dist`). The daemon looks for it in `SAMBL_UI_DIR`, then in
  `ui/` next to `sambld`, then in `packages/ui/dist` above it (a development
  build). The `index.html` it serves is marked, so the UI talks to the
  daemon that served it. If no bundle is found, Settings shows a warning and
  only the API is served.

## Set up with Tailscale

The phone reaches Sambl through Tailscale, from any network (mobile data,
another Wi-Fi): Tailscale carries the traffic between the phone and the
computer, and `tailscale serve` gives Sambl an HTTPS address on your tailnet.
For that:

- the phone needs the Tailscale app, signed in to the same tailnet as the
  computer, and connected;
- the computer must be on and awake, with Tailscale connected and Sambl
  running. Nothing is reachable from the open internet.

On the computer, open Settings, Remote access, Set up phone access, and click
**Set up with Tailscale** (or run `sambl remote setup-tailscale`). Sambl:

1. finds the Tailscale CLI (on `PATH`, in `%ProgramFiles%\Tailscale`, or the
   macOS app) and reads `tailscale status --json`: whether it is signed in
   and running, this machine's MagicDNS name (`Self.DNSName`), the tailnet,
   and whether HTTPS certificates are available (`CertDomains`);
2. reads `tailscale serve status --json`. When port 443 already proxies `/`
   to the listen address, it reuses that. When port 443 serves anything
   else, it stops and shows what is there: **Replace it** (or
   `sambl remote setup-tailscale --replace`) runs
   `tailscale serve --https=443 off` first. Sambl never replaces another serve
   config without that;
3. otherwise runs `tailscale serve --bg --https=443 http://<listen address>`;
4. sets the public address to `https://<machine>.<tailnet>.ts.net` and turns
   remote access on.

The commands run without a console window and as your user; Sambl asks for no
admin rights (Tailscale itself may, see below). When something is missing,
Settings and the CLI list each thing with its fix:

| Missing | Fix |
| --- | --- |
| Tailscale not installed | Install it from <https://tailscale.com/download> or `winget install Tailscale.Tailscale` (macOS: `brew install --cask tailscale`), and the Tailscale app on the phone. |
| Not signed in | Sign in from the Tailscale app or `tailscale login`, with the account the phone uses. |
| Not running | Open the Tailscale app and connect, or `tailscale up`. |
| MagicDNS or HTTPS certificates off | Turn them on in the admin console, DNS page: <https://login.tailscale.com/admin/dns>. |
| Serve not enabled for the tailnet | `tailscale serve` prints a link to enable it; Settings shows it. |
| Serve not permitted | On macOS or Linux, `sudo tailscale set --operator=$USER`; on Windows, set up from the account signed in to Tailscale. |

When a command fails, its output is shown. `sambl remote tailscale` shows the
same state read-only, and `sambl remote check` (the **Check** button) fetches
`<public address>/remote/whoami` without a token: a 401 proves that the proxy
reaches Sambl's listener.

The status line in Remote access says "Reachable from your phone on any
network via https://<machine>.<tailnet>.ts.net" when the public address is
this machine's Tailscale name, `tailscale serve` forwards port 443 to the
listen address and the listener is up; otherwise it says what is wrong.

## Pairing

1. Set up with Tailscale (above). Or, by hand: turn on "Serve paired phones"
   and fill in the listen and public addresses
   (`sambl remote enable --url https://<machine>.<tailnet>.ts.net`).
2. Click **Pair a phone** (or run `sambl remote pair`). This shows a QR code
   for `<public address>/?pair=<code>`, along with the link and the code.
   The code works once, for 5 minutes. Starting a new pairing replaces the
   previous code, and 5 wrong guesses drop it.

   Pairing needs a public address a phone can open. When it is empty, or its
   host is `localhost`, `127.0.0.1`, `::1` or another address only this
   computer reaches (`0.0.0.0`, link-local), Settings shows no QR code but
   "Your phone can't reach this address. Set up Tailscale first" with the
   Set up button, `sambl remote pair` prints that warning instead of a link,
   and the daemon refuses `remote-pair-start`.
3. Scan the QR code on the phone. The page sends the code to `POST /pair`,
   gets the device cookie and removes the code from the address bar. You
   can also open the public address and type the code.

Settings lists paired devices with when they paired and when they were last
seen. Each device has an **Allow terminal input** switch and a **Revoke**
button. The CLI equivalents are `sambl remote [status]`,
`sambl remote input --device <id> --allow on|off` and
`sambl remote revoke --device <id>`. A revoked token stops working at once,
and its open streams close.

## What a phone may do

By default, a device has the phone role (`remote::access`, an exhaustive
match, so every new command must be classified before a phone can use it):

- **Read:** snapshot, stream, terminal output (`session-tail`), landing
  previews, branch tips and branch lists.
- **Write, journaled:**
  - accept proposed stages; edit or reject (remove) a stage only while it is
    still proposed
  - dismiss attention items
  - send messages as `user` (not of the daemon's own `brief-answer` type,
    whose body is typed into the session without the message header)
  - type a line into a plan's live orchestrator (a non-raw `session-send` to
    it): plain text only, so no control characters (Enter, Esc, Ctrl+C would
    answer dialogs or interrupt) and no leading `!` (Claude Code's shell mode)
  - choose base branches
  - land a plan, only with the SHAs a landing preview showed (`expect`
    must not be empty)

With **Allow terminal input** on, the device can also:

- send raw input and resize terminals
- launch, kill, sleep and wake agents
- create plans and start, pause and resume them (`run-create`, `run-start`
  with the request, `run-set-notes`, `run-set-paused`): the app's New plan
  sheet; and open sessions (`session-create`)
- manage sessions, worktrees, workspaces, plans and knowledge

Creating and starting a plan is terminal-level on purpose: starting one
launches an agent on the computer, as launching one from the desktop does.
A device without the switch gets "turn on "Allow terminal input" for this
device" (`remote::tests::a_device_creates_and_starts_plans_only_with_terminal_input`).

Some commands never work over the remote listener, whatever the device:

- agents' own callbacks (worker reports, leases, knowledge proposals, and
  `brief-wait`, the asking CLI's long poll that takes the answer's delivery)
- global settings
- remote access itself
- `path-open` (a local path clicked in a brief, a step spec or a terminal
  opens on the computer); the phone shows such paths as plain text

Every remote write is journaled as `remote-write`: the device id, the
command kind, whether it was allowed, its error and its trace id. Refused
writes are journaled too. Reads are not.

Answering, withdrawing and escalating briefs are in the phone role. A
brief a paired device answers is recorded as answered by that device
(`answered_by: device`, `answered_by_id: <device id>`): the daemon sets both
from the device's token, whatever the request claims, so the inbox, the
desktop and "already answered by" name the device. A brief a device
escalates names the device id as `escalated_by` the same way.

## The phone app

Below 700px wide the UI switches to the phone layout; above it the desktop
layout is unchanged. A bottom tab bar has four tabs:

- **Briefs** (the default, with a badge): the Needs-you inbox, answered in
  place.
- **Plans**: the Home cards board in one column. Tapping a plan shows its
  steps with their status; proposed steps can be accepted, edited or
  rejected there, and Land opens the landing preview and its confirm.
  Tapping a session card opens its agent's terminal.
- **Agents**: every live agent across workspaces. Tapping one opens a live,
  read-only view of its terminal: the PTY's own size scaled to the screen's
  width, with pinch zoom, Follow (keep the newest output in view) and jump to
  bottom. The phone never resizes the PTY. With **Allow terminal input**, an
  input bar submits a typed line and sends Enter, Esc, Ctrl+C, the arrows,
  Tab, y and n.
- **Chat**: messages to a plan's orchestrator (or a session's agent), sent
  as `message-send` from `user`, and its replies to the user from the same
  message feed. Phone dictation works in the message box.

The header says when the phone is offline or reconnecting. A reconnect
reloads the snapshot and resumes the stream and the terminal from their
cursors. When the daemon refuses the device's token (revoked or expired),
the app goes back to the pairing screen.

The built UI is an installable PWA (`manifest.webmanifest`, icons in
`icons/`, made by `node scripts/make-icons.mjs`). Its service worker
(`sw.js`) caches the app shell only and never API responses, so offline the
app opens and shows its offline state. Browsers install it and run the
service worker only over HTTPS (or on localhost), which is why the
`tailscale serve` setup below is the way to use it.

## App API

The native iOS app (docs/adr/010-ios-app-stack.md, docs/mobile/app-design.md)
does not download the snapshot. It reads phone-sized views, keeps one
`/stream` open, and resumes it from a cursor. The web phone client still
uses `/snapshot`; nothing here changes what it gets, besides gzip and the
`id:` lines on stream frames. The wire types are in `sambl_wire::app`
(schema `packages/wire/schema/app.schema.json`, TS `src/wire/app.ts`).

### Capabilities

`GET /app/capabilities` (no token, on both listeners) answers
`AppCapabilities`: the protocol version (send it as `X-Sambl-Protocol`; a
mismatch gets 409), the app API version (`APP_API_VERSION`, now 1), the
daemon's version, its features and its limits. An app checks the features
it needs before it uses them, and shows "Update Sambl on <home>" for a
missing one. The features of this build:

| Feature | What it means |
| --- | --- |
| `app-reads` | the `/app/` reads below |
| `stream-resume` | `id:` on event frames; `Last-Event-ID` and `since=` resume; `event: reset` |
| `stream-slim` | `/stream?slim=1`: hint frames, `hello` and `ping` |
| `durable-request-replay` | a device's `/cmd` with a `request_id` is applied once, across restarts |
| `gzip` | gzipped answers for `Accept-Encoding: gzip` |
| `etag` | `/app/` reads carry an `ETag`; `If-None-Match` gets 304 |
| `agent-replies` | agents' turn-end replies are chat lines (`agent_reply` messages) |
| `pair-token` | `POST /pair` answers `{device_id, token}` in its body |
| `app-checks` | `GET /app/checks`, and a plan card's `now`, `stages_proposed` and `check_failed` |

### Reads

Each read answers JSON with `cursor`, the journal's newest seq as of the
read (all of it is read in one read transaction, so the rows and the cursor
agree). Reads run on a journal reader of their own, outside the daemon lock.

| Route | Answer | Size |
| --- | --- | --- |
| `GET /app/inbox` | `AppInbox`: open briefs to the user (most urgent, then newest first) and open attention items | at most 200 briefs (`inbox_max`), `more` counts the rest |
| `GET /app/conversations` | `AppConversations`: each workspace's Coordinator, then plans (to their orchestrator), then open sessions; each with its recipient, live agent, `working`, open briefs (`needs_you`) and newest line | one row per conversation |
| `GET /app/conversations/<run>/messages?before=<message id>&limit=<n>&with=<recipient>` | `AppMessagesPage`: one page, oldest first, and `more_before` | 50 lines by default, at most 200 |
| `GET /app/plans` | `AppPlans`: plans and open sessions that are not archived, as cards (status, stage counts, running attempts, open briefs, proposed stages, `now`: the step it is on with its worker and start, `check_failed`: the failing command of its newest check when that failed); `usage`: the snapshot's slim Claude usage, absent before a reading | one card per plan; usage: 8 accounts, 10 plan shares each |
| `GET /app/plans/<run>` | `AppPlanDetail`: the run, its stages, each stage's newest attempt and every active one, its newest checks, its open briefs to the user, its live agents | at most 10 checks; `omitted_attempts`, `omitted_checks` |
| `GET /app/agents` | `AppAgents`: live agents of plans, sessions and Coordinators, with pane title, role, agent CLI (`cli`, the pane binary's name), activity (`working`, `waiting`); then their sleeping panes (`sleeping: true`, `agent_id` = the pane id, `activity_since` = when it fell asleep), so a phone can find and wake them | one card per agent or sleeping pane |
| `GET /app/checks` | `AppChecks`: running checks of plans and sessions that are not archived (oldest first), then the newest finished ones, each with its plan's and stage's titles | at most 30 finished (`checks_max`) |

A chat line (`AppChatLine`) is a message from the user to the
conversation's partner (`with`, or any when not given) or any message to the
user, including agents' turn-end replies (`message_type: agent_reply`,
docs/daemon-ops.md, "Agent replies as chat lines"). The user's lines carry
their delivery state: `sent`, `queued` (`queued_for`), `delivered`
(`delivered_at`) or `undeliverable`. To page back, pass the first line's
message id as `before`. An unknown run is a 404.

Every read carries an `ETag` over its body without the cursor, so a read
that did not change answers `304 Not Modified` to `If-None-Match` even after
unrelated events.

Terminal output needs no new route: `session-tail` on `/cmd` gives a pane's
tail (`max_bytes`) and, with `after: <cursor>`, only what came since;
`/stream?pane=<key>.<cursor>.<agent id>` pushes it as it arrives.

### Stream

`GET /stream` keeps its routes and frames for the web client and the
desktop, and adds:

- **`id: <seq>`** on every event frame, and **`retry: 3000`** when it
  opens.
- **Resume.** `Last-Event-ID: <seq>` (sent by a browser's own reconnect, or
  by the app) wins over `since=<seq>`, which is the same as `cursor=<seq>`.
  The stream replays exactly the events after it.
- **Reset.** A cursor past the journal's head (another or a restored
  journal) gets `event: reset` with `StreamReset {reason: "ahead", cursor,
  head}` and goes on from the head; before, such a client silently got
  nothing. A slim stream more than 2000 events behind (`stream_resume_max_gap`)
  gets `reason: "gap"` instead of a replay. Either way the client refetches
  its `/app/` reads.
- **Slim frames** (`slim=1`): each event becomes a `StreamHint` with its
  `seq`, `kind`, `scope` (`inbox`, `chat`, `plans`, `agents`, `other`), and
  the run, row and agent ids it names: about 100 bytes instead of up to
  11 KB. The client refetches only the read the scope names. The stream
  opens with `event: hello` (`StreamHello`: cursor, head, heartbeat).
- **Heartbeats.** A quiet stream writes one every 15 s, `heartbeat=<secs>`
  picks 5 to 60: `: keepalive` on a full stream, `event: ping`
  (`StreamPing {head}`) on a slim one. `tailscale serve` does not close an
  active stream, so heartbeats are for the client: no frame for about two
  heartbeats means a dead link, and the client reopens with
  `Last-Event-ID`.

A revoked device's stream ends within a quarter second, whether or not the
daemon lock is free.

### Sends and answers

Every `/cmd` the app sends carries a fresh `request_id` per user action
(an outbox resend reuses it). The daemon applies a request id once: a
resend gets the first answer, re-addressed to its own `id`. For a paired
device the answer is also kept in the journal (`journal_meta`,
`request-replay:<device>:<request id>`) for 24 hours
(`request_replay_keep_secs`), so a resend after a daemon restart or crash
is answered too and never sends a second message or a second answer. Only
answers without an error are kept: a refused command may be sent again.

### Push

Native push (APNs) needs the paid Apple Developer Program
(docs/adr/010-ios-app-stack.md, section 5). The user chose the free path
(free Apple ID builds, no APNs; decision dec-357770), so the app API has no
push registration. The app shows in-app banners from `/stream` while it is
open; notifications stay Web Push to the PWA. The web app's "Open in the app"
link tells the app which paired device is the web app on the same phone;
while the app is in front it sends `push-presence` with that `web_device_id`,
and the daemon holds that device's push back, so the phone is not notified
twice (docs/mobile/notifications.md).

### Logs

The daemon logs, with the device id: remote requests refused for their
token, stream opens (asked cursor, start cursor, head, slim, resumed) and
closes (why, seconds, events sent), snapshot reads (bytes, ms), and remote
commands that failed or took a second or more.

## Notifications on the phone (Web Push)

The phone gets a push notification when a brief needs you, even with Sambl
closed. Turn it on in the phone app: the bell in the header, "Notifications on
this phone". The first time, the browser asks for permission and subscribes
with the daemon's VAPID key. On iPhone, add Sambl to the Home Screen first
(iOS 16.4 or later) and open it from there.

- **Keys and subscriptions.** The daemon makes its VAPID key pair once and
  keeps it, and each device's subscription, in the journal's `journal_meta`
  table, outside the event log, so neither ever appears in a snapshot or an
  event stream. Payloads are encrypted for the phone (RFC 8291, aes128gcm)
  with the `web-push-native` crate and sent over HTTPS. A subscription is
  dropped when the device is revoked, when it unsubscribes, or when the push
  service answers 404 or 410.
- **What is pushed.** Briefs routed to you, following the desktop
  notifications' rules: blocking and soon briefs after a 3 s grace (one
  answered at once never buzzes), never a waiting agent's projection nor a
  Claude Code dialog linked to its permission brief. fyi briefs only come as a
  digest (Settings, Notifications, "Phone digest of fyi briefs": off, hourly,
  or when their plan is done).
- **Grouping.** Each plan has one notification (its tag). Briefs of a plan
  within 30 s of its notification collapse into it ("3 agents need you"): a
  blocking one alerts again, a soon one updates it quietly. A later brief
  replaces it and alerts, still counting what is open. Tapping it opens the
  most urgent brief.
- **Payload.** The title, who asks, the plan, the brief ids and the deep link
  `/brief/<id>`. Never a brief's body, a diff or a secret: the app fetches the
  rest over its authenticated connection. A choice of at most two options, or
  at most two daemon actions, gets answer buttons (Android shows them; iOS
  does not); a button answers through the device's own API, as the device,
  and opens the brief when that fails (already answered, needs terminal
  input).
- **When not.** Nothing while the device has notifications off, or while the
  app is in front on it (the app says so every minute while visible; the
  service worker also skips a notification while an app window is visible),
  or while the Sambl iPhone app linked to it is in front on the same phone
  (docs/mobile/notifications.md).
  Quiet hours (Settings, Notifications, in the phone's local time) hold soon
  briefs, and blocking ones unless "Blocking briefs break through on the
  phone" is on; held briefs go out when the quiet hours end. "Notify on
  briefs" off turns phone push off too.
- **Resolved.** A brief answered anywhere, withdrawn or expired updates its
  notification, or closes it when none of its briefs is open. (Chrome may show
  its own "updated in the background" note if it ever judges such a closing
  push silent too often.)
- **Test.** "Send a test notification" in the phone's sheet, or "Test
  notification" by the device in Settings, Remote access, on the computer.

### Manual check on a real phone

Over `tailscale serve` (below), with a phone paired:

1. In the phone app, tap the bell, turn notifications on and allow them. The
   computer's device list shows "notifications on".
2. "Send a test notification": it arrives within seconds.
3. Close the app (swipe it away). Raise a blocking brief for the user, e.g.
   `sambl brief ask --to user --urgency blocking --title "Ship it?" --choice yes --choice no`
   from a plan's worker or a session. The phone shows "Ship it?" with who
   asks; on Android, Yes/No buttons.
4. Tap Yes on Android: the brief shows answered by the phone on the computer.
   Raise another and tap the notification itself: the app opens on that brief.
5. Raise three briefs in one plan within 30 s: one notification, "3 agents
   need you". Answer one on the computer: it counts 2; answer the rest: it
   disappears from the phone.
6. Open the app in front and raise a brief: no notification. Set quiet hours
   around now: a soon brief waits, a blocking one arrives only with "Blocking
   briefs break through on the phone" on.
7. Revoke the device on the computer: no more pushes (its subscription is
   gone from the journal's `journal_meta`).

## Running behind `tailscale serve` (manual)

**Set up with Tailscale** does these steps for you. By hand: a PWA and Web
Push need HTTPS, which Tailscale provides:

1. Install Tailscale on the computer and the phone, and sign in to the same
   tailnet. Turn on HTTPS certificates for the tailnet in the admin console
   (DNS, HTTPS Certificates).
2. In Sambl, turn on remote access with listen address `127.0.0.1:4500` (the
   default) and public address `https://<machine>.<tailnet>.ts.net`.
3. On the computer, run:

   ```
   tailscale serve --bg --https=443 http://127.0.0.1:4500
   ```

   `tailscale serve status` shows the address. `tailscale serve --https=443 off`
   stops it. The daemon checks the `Host` header that Tailscale forwards.
   It marks the device cookie `Secure` when the pairing request has an
   `https://` origin or `X-Forwarded-Proto: https`.
4. Pair the phone as described above.

Without HTTPS, you can bind the listen address to the machine's Tailscale IP
(for example `100.101.102.103:4500`), set the public address to
`http://100.101.102.103:4500` and open it on the phone. This works for a quick check, but browsers allow neither PWA
installation nor push over plain HTTP. Avoid `0.0.0.0`: it also exposes the
listener on every other network the machine is on. Tokens are still required
there, but nothing encrypts the traffic.
