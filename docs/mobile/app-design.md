# Sambl for iPhone: app design

Status: proposed (run-350916, design stage). The research behind it is in
[orca-study.md](orca-study.md). The stack decision is left to
`docs/adr/010-ios-app-stack.md`, so this document describes behaviour, not
code. Wireframes are ASCII and mermaid below, plus
[wireframes.svg](wireframes.svg) for the four main screens in the v6 look
(drawn for a phone with "Allow terminal input" on, so the terminal's key row
and the plan's Pause show; without it they are hidden).

## What the app is for

Sambl runs plans of coding agents on the user's computers. The phone app is the
remote for that work. On a phone the user:

1. answers what blocks agents (briefs: choices, free text, approvals, land and
   release);
2. talks to the Coordinator and to plan orchestrators like in a messenger;
3. sees how plans, steps, agents and checks are doing, and looks at or types
   into a live terminal when needed;
4. gets a notification when something needs them, blocking briefs first;
5. does this for several homes: each computer that runs a Sambl daemon, for
   example the Windows PC and the Mac mini.

Writing plans, editing settings, knowledge and remote access stay on the
desktop. Every action on the phone goes through the remote listener with
the device's role (docs/remote-access.md, "What a phone may do"). The app never
gets more rights than the web phone client.

## Principles

- **Blocking first.** Whatever blocks an agent comes first on every screen
  where it fits: the tab badge, the top of Inbox, the top of a plan, the
  notification's interruption level. A blocking brief is never more than one
  tap from launch.
- **Instant.** The app opens on the last snapshot it saw, at once, with a
  marker saying how old it is, then catches up from the stream. Sends,
  answers and accepts show at once (optimistic) and reconcile with the
  journal. No spinners on navigation. Lists are virtualised; terminals render
  only what is on screen.
- **Calm, v6.** Near-black canvas, grey text in four steps, hairlines, flat
  rows, one desaturated accent for selection and focus only. Colour only as
  small status marks: amber (`--want`, #d39a5b) for needs you or blocked,
  muted red (`--bad`, #d06b68) for failed; everything else is grey. Weights
  400 and 500; 600 only for screen titles and the wordmark. The Sambl mark
  ("Segmented S", `packages/ui/src/Logo.tsx`) in a white chip with the
  `sambl` wordmark. No Orca assets, names or icons.
- **Native feel.** System navigation (large-title stacks, swipe back,
  sheets with detents), system keyboard and dictation, haptics on send and
  answer, Dynamic Type, VoiceOver labels on every mark ("Blocking",
  "Failed").
- **Safe on a small screen.** Irreversible actions (Land, Release push,
  kill agent) always go through a preview and a confirm; raw terminal keys
  only with "Allow terminal input" on for the device.
- **Same data as the desktop.** The app reads `/snapshot` and `/stream` and
  writes `/cmd`. Wire types are generated from `packages/wire/schema`. A brief
  answered on the phone is answered everywhere (`answered_by: device`).

## Type and spacing on the phone

The desktop's 13 px base is too small for a phone. The app keeps the v6
colours, lines and corners and scales type and touch targets:

| Token | Desktop (v6) | Phone |
| --- | --- | --- |
| Body | 13 px | 16 px (SF Pro / Inter), Dynamic Type |
| Secondary | 12 px | 14 px |
| Meta, mono | 11-12 px | 13 px SF Mono / JetBrains Mono |
| Screen title | 18 px 600 | 28 px 600 large title, 17 px 600 inline |
| Row | 28 px | 56 px list rows, 44 px minimum target |
| Corners | 4-6 px | 6 px rows and bubbles, 10 px sheets (system) |
| Inputs | 13 px | 16 px (no zoom, readable) |

Surfaces: `--bg` #0a0a0b canvas, `--bg-1` #0f0f10 screens, `--bg-2` #141415
raised rows and other people's bubbles, `--bg-3` #19191b the user's bubbles
and pressed rows. The primary button is the light grey solid (`--text` on
`--on-light`), as on the desktop. Light mode is not in the first version.

## Homes: several computers

A **home** is one Sambl daemon the phone is paired with: its public address
(the tailnet HTTPS name), its device token and a name the user can edit
("Windows PC", "Mac mini"). The app keeps a list of homes; each has its own
connection, snapshot cache, notifications and badge.

- **All homes at once.** Inbox, Plans and Agents merge every home's items,
  each row carrying a small home label when more than one home is paired.
  Chat lists conversations of all homes. A filter chip row at the top of
  Plans and Agents (`All`, `Windows PC`, `Mac mini`) narrows to one; Chat's
  filter is a plan instead, picked in a sheet that lists the plans per home.
- **Home switcher.** The header's home pill shows the state of all homes:
  one dot per home (grey live, amber reconnecting, hollow offline). Tapping it
  opens the Homes sheet.
- **Same workspace in two homes** is two workspaces: Sambl state is per
  daemon, and nothing is merged across homes.
- **Tokens** live in the Keychain (this device only, after first unlock),
  never in backups or logs. Revoking the device on the computer sends the
  app back to that home's pairing screen; other homes stay.

```
Homes sheet (from the header pill)
+------------------------------------------+
|  Homes                             Done  |
|------------------------------------------|
|  o  Windows PC              Live    >    |
|     desk.tail1234.ts.net · 14 plans      |
|  o  Mac mini         Reconnecting…  >    |
|     studio.tail1234.ts.net · retry 4 s   |
|------------------------------------------|
|  +  Pair another computer                |
+------------------------------------------+
```

## Information architecture

Four tabs, as in the web phone client, with Chat moved next to Inbox because
it is the second most used, and Checks living inside Agents:

```mermaid
flowchart TD
  Launch([Launch]) --> HasHome{Paired with any home?}
  HasHome -- no --> Pair[Pairing]
  HasHome -- yes --> Tabs
  Pair --> Tabs
  subgraph Tabs[Tab bar]
    Inbox[Inbox<br/>badge: open briefs, amber if any blocks]
    Chat[Chat<br/>badge: unread replies]
    Plans[Plans]
    Agents[Agents · Checks]
  end
  Inbox --> Brief[Brief sheet]
  Brief --> Land[Land preview]
  Brief --> Release[Release preview]
  Brief --> Term
  Chat --> Conv[Conversation]
  Plans --> Plan[Plan]
  Plan --> Step[Step]
  Plan --> PlanChecks[Plan checks]
  Plan --> Conv
  Plan --> Land
  Step --> Term[Terminal]
  Agents --> Term
  Agents --> Check[Check run]
  Header[Header: Coordinator button, home pill] --> Homes[Homes sheet]
  Header --> Coords[Coordinator chooser]
  Header --> Conv
  Coords --> Conv
  Homes --> Pair
  Homes --> Settings[Home settings: notifications, quiet hours, unpair]
  Notif([Notification tap]) --> Brief
  Notif --> Conv
```

| Tab | Shows | Badge |
| --- | --- | --- |
| **Inbox** (default) | Briefs routed to the user, blocking first; Updates (fyi) behind a segment | open briefs; amber when any is blocking |
| **Chat** | Conversations: every home's Coordinators pinned in their own section on top under any filter, then plan orchestrators and sessions, most recent first; a plan filter (button + search sheet) narrows that list to one plan | unread replies (grey count) |
| **Plans** | Plans by workspace and home in the PC's order, needs-you count on each; opening one shows steps, agents, checks | none |
| **Agents** | Segment **Agents**: every live agent, grouped by plan, with its activity; segment **Checks**: running and queued check jobs, then recent results | failed checks since last look (red count) |

Deep links: `sambl://<home>/brief/<id>`, `/chat/<run id or role:coordinator>`,
`/plan/<run id>`, `/plan/<run id>/step/<stage id>`, `/pane/<pane id>`,
`/check/<check id>`. Notifications carry these. The web client's
`/brief/<id>` keeps working on the web side.

The header on every tab root: the Sambl mark and wordmark on the left (large
title below it on scroll-to-top), the Coordinator button and the home pill on
the right (see "Coordinators everywhere" below).

### Coordinators everywhere

User feedback (2026-12-02, iPhone build of 8a1344b): "I cant find the
Coordinators in the iOS app, at least not easily." Two causes:

1. **They were not in the data.** The daemon's `/app/conversations` dropped
   every Coordinator and `/app/agents` every Coordinator pane: the journal
   stores a role without its run ID (`/snapshot` fills it in, the app reads
   did not), and a role's run has no Run record. Fixed in
   packages/daemon/src/app_api.rs (run-350916, attempt-366865); the wire shape
   is unchanged, the phone sees them once the daemon runs that build.
2. **They were only in two places**: the top of Plans, and the top of Chat
   under `All` (gone under a plan filter).

Now the Coordinator is one tap away from anywhere:

```
+------------------------------------------+
| [S] sambl                 [S]  ● Windows PC|   <- Coordinator button, home pill
| Inbox                                    |
```

- **Header button on every tab** (Inbox, Chat, Plans, Agents): the Sambl mark
  in its white chip, the same mark as the Coordinator's avatar in Chat, so it
  reads as "the Coordinator" without a word; a grey count for unread replies,
  an amber dot when a Coordinator needs the user. One Coordinator (one
  workspace, one home): a tap opens its chat. Several: a tap opens the
  **chooser** (a sheet, the Plans tab's Coordinator rows: state, "Coordinator
  · workspace", unread, needs you), whose row opens that chat in its place.
  Hidden while no home lists a Coordinator, so it never leads to nothing.
- **Chat**: a "Coordinators" section pinned at the very top, above the plan
  filter button, under any filter; the filter narrows only the list below it.
- **Plans**: the Coordinator rows on top stay (Terminal, Wake).

Why a header button and not a fifth tab or a floating button: the tab bar
already holds four tabs with badges, and a fifth would push Chat's label
width on small phones; a floating button covers list rows and the composer.
The header has room right of the brand on every tab root, is where iOS puts
screen-wide actions, and the white Sambl chip is already the Coordinator's
face in Chat. A Coordinator's titles name its workspace everywhere
("Coordinator · sambl", in Chat, the chooser and the thread header), since
there is one per workspace (src/plans/CoordinatorButton.tsx,
`coordinatorTarget`, `coordinatorBadge` in src/plans/coordinators.ts,
app/coordinators.tsx, `chatTabLists` in src/chat/model.ts; shots 71, 72 and
80 from scripts/shoot-plans-chat.mjs).

## Inbox

The Needs-you list. Each brief is a card that can be answered in place; one
tap opens the full brief in a sheet.

Order: blocking briefs (oldest first, they have waited longest), then soon,
then attention items (stalled worker, landing conflict, failed check). fyi
briefs and finished reports are under the **Updates** segment, never mixed in.
Grouping: briefs of one plan stack under a quiet plan head ("3 from WF
Migration · retry") when more than two are open, collapsible.

```
+------------------------------------------+
| [S] sambl                 (o o)   bell   |
| Inbox                                    |
| [ Needs you  ● 3 ]  [ Updates 2 ]        |
|------------------------------------------|
| ●  question · implementor · WF Migr…  9m |
| Keep the v1 retry cap?                   |
| ( ) Drop the cap                    rec  |
|     Backoff gives up after 30 minutes.   |
| ( ) Keep the cap at 3                    |
|     Same as v1; a few jobs fail early.   |
| [ Add a note… ]                          |
|                      Details    [ Send ] |
|------------------------------------------|
| ●  merge · WF Migration · retry      2m  |
| Land WF Migration · retry?               |
| 2 repos · 14 commits · checks passed     |
|            Not yet   [ Review and land ] |
|------------------------------------------|
| o  question · Coordinator           12m  |
| Which plan first tomorrow?               |
| [ Answer…                           ]    |
|------------------------------------------|
| Inbox   Chat   Plans   Agents            |
+------------------------------------------+
  ● amber = blocking   o grey ring = soon
```

Card anatomy: status mark (amber dot blocking, amber ring soon), kind, who
asks (role or agent, the plan, the step), age; the title (the question, one or
two lines, 17 px 500); the answer controls; a row of quiet actions.

### Answer controls by brief kind

| Brief | On the card | In the sheet |
| --- | --- | --- |
| **Choice** (`Choice` block) | Options as full-width rows with a radio, the recommended one marked `rec`, optional description; Send enabled once one is picked; "Add a note" adds free text to the answer | Same plus every other block |
| **Free text** (`TextInput`) | A text field, multi-line when the block says so, dictation from the keyboard; Send | Full-height editor |
| **Checklist** | Up to five items inline, else "Review 8 items" | All items with checkboxes |
| **Approval** (`--kind approval`, deploy, migration) | Approve (primary) and Decline; body folded | Body, diff and images; Approve asks for a second tap ("Approve deploy?") |
| **Credentials, login** | No answer on the phone: "Needs your computer" with the home name | Explains what to do at the desk; "At my desk later" (`brief-set-needs-desk`) and Escalate |
| **Land / merge** (daemon land brief) | Summary line (repos, commits, checks); Not yet and Review and land | Landing preview, then confirm (below) |
| **Release** (`sambl release propose`) | "Release repo-a: push main a1b2c3d..e4f5a6b"; Not yet and Review push | Release preview, then confirm (below) |
| **Permission** (Claude Code dialog) | The tool and its command in mono, Allow once / Deny; "Always allow" only in the sheet, and only with terminal input allowed (the daemon refuses it otherwise) | The full command, the working folder, Open terminal |
| **Attention item** (stalled, conflict, failed check) | Dismiss; with terminal input allowed also Nudge and Add resolution step (`attempt-nudge`, `run-add-resolution-stage` are terminal-level) | Same with the last terminal lines and Open terminal |
| **Check host power** (an Ask brief to start a sleeping check host) | Its choices (Start host / Not now) | Same, with the host's schedule |
| **Ack** | OK | Body |
| **Html block** | "Open to answer" (never run on the card) | Rendered in a sandboxed web view without network; answers only through `sambl.answer` |

Body blocks in the sheet: markdown at 16 px; **images** (`Image` block,
fetched from `/briefs/<id>/images/<n>` with the device token, shown fitted,
tap for full screen with pinch zoom and share-to-Photos off by default);
**mermaid** rendered to an image on the phone (fallback: the source in mono);
**diff** as a unified diff with add/del colours (`--add`, `--del`), one file per
fold, horizontal scroll inside the diff only; **tables** scroll sideways inside
their box. Paths are plain text (a phone cannot open the computer's files).

Answered: the card collapses with a 160 ms fade, a toast says "Sent: Drop the
cap · Undo" for 4 s (undo = withdraw the answer if the daemon has not
delivered it yet; otherwise the toast says "Delivered"). Answered elsewhere:
the card turns to "Answered on Windows PC by you · Drop the cap" and leaves
on the next refresh. Withdrawn or expired: it leaves with a one-line note in
Updates.

Swipe actions on a card: left = **Dismiss** (takes the default answer when
there is one, says so), right = **Later** (snoozes it on this phone for 1 h; the
brief stays open everywhere else). Neither for blocking approvals.

### Land preview and confirm

```
+------------------------------------------+
| <  Land WF Migration · retry             |
|------------------------------------------|
| Into main · 2 repos                      |
|                                          |
| repo-a   main  3f2a1c0 → 9b7e4d2         |
|          9 commits · +412 −88            |
| repo-b   main  77ac010 → 01de55f         |
|          5 commits · +60 −12             |
|                                          |
| Checks   Verify plan passed 23m ago      |
| Steps    6/6 done                        |
|                                          |
| > Commits (14)                           |
| > Changed files (31)                     |
|------------------------------------------|
|                 [  Land 2 repos  ]       |
|  Hold to land. The SHAs above are what   |
|  lands; a newer tip asks again.          |
+------------------------------------------+
```

Land sends `expect` with the SHAs of this preview (the phone role requires
it). Hold-to-confirm (0.6 s, haptic tick at the end) instead of a second
dialog. If a tip moved, the daemon refuses and the screen reloads the preview
with "repo-a moved: 2 new commits" on top. Release works the same with the
push range per repo, the release branch and the pre-push and deploy commands
listed; the button says "Push 1 repo".

## Chat

A messenger with one conversation per agent the user talks to: each
workspace's **Coordinator** of every home (pinned on top under any filter,
"the main chat"), each plan's
**orchestrator**, and sessions with a live agent. Messages are `message-send`
from `user`; replies are the agent's messages to the user and its turn-end
replies (`agent_reply`, run-200960).

### Conversation list

```
+------------------------------------------+
| Chat                                     |
| COORDINATORS                             |
| [S] Coordinator · sambl · Windows PC 14:02|
|     I queued the parity sweep after…   2 |
| [S] Coordinator · docs · Mac mini    Mon  |
|     You: ship the Mac build tonight      |
| ( All chats  2 ▾ )                        |
|------------------------------------------|
| ◦  WF Migration · retry             13:40|
|    working…                              |
| ●  Shop export                   12:11|
|    Needs you: Keep the v1 retry cap?     |
| ◦  session: fix login redirect      Sun  |
|    You: thanks                           |
+------------------------------------------+
```

Each row: avatar (the Sambl mark for a Coordinator, the plan's status mark
for an orchestrator, a terminal glyph for a session), title, home label, time
of the last line, preview (one line, "You:" for the user's own), unread count
(grey) and an amber dot when the plan needs the user. "working…" replaces the
preview while the agent's turn on the user's last line runs.

**Plan filter.** One compact button under the title shows the filter in
effect: `All chats` (the default) or the plan's title (with its home's name
when several homes are paired), with the unread replies it covers; a plan
filter adds a clear (x) on the button that goes back to All. A chip per plan
did not fit a phone with many plans (user feedback, 2026-12-01). Tapping the
button opens a tall sheet:

```
+------------------------------------------+
| Show chats                         Close |
| [ Search plans                         ] |
|------------------------------------------|
|    All chats                       2  ✓  |
| ●  Checkout redesign               1     |
|      ◦ Checkout: payment step      1     |
|      ◦ Checkout: receipts                |
| ◦  Search filters                        |
| ●  Billing export                        |
| ✓  iOS app design                        |
+------------------------------------------+
```

The search field at the top has the focus (the keyboard is up) and narrows
the list as the user types: every word must be in the plan's title or its
run id, case and accents ignored ("cafe" finds "Café"); All is left out
while searching, and a subplan whose plan does not match stands alone.
Below it: `All chats`, then the plans in the Plans tab's order (the same
rule: active ones first, finished ones last), subplans indented under their
plan, each row with the plan's status mark, title, unread count and a tick
on the one in effect; with several homes, a head per home. The list is a
virtualised `FlatList` in a fixed-height sheet (85 % of the screen, so it
does not jump while filtering; the keyboard shrinks it), and a tap picks a
row while the keyboard is up; dragging the list puts the keyboard away.
Picking a row applies it and closes the sheet; Close or the scrim leaves the
filter as it was, and every opening starts with an empty search.

The Coordinators stay in their section above the filter button whatever the
filter. `All` shows every other conversation below it. A plan
shows its orchestrator's conversation and those of its subplans (any depth)
and any other conversation of those runs; sessions are left out. The choice is kept on the phone (`sambl.view.chat-filter` in app
storage) across restarts; when its plan leaves the list (archived, or its
home unpaired) the list shows `All`. Opening a plan's chat from the plan
screen or a swipe goes straight to the thread, whatever the filter
(src/chat/model.ts `chatPlanFilters`, `filterChatList`, `chatTabLists`, `chatFilterItems`,
`matchesChatFilter`; src/chat/hooks.ts `useFilteredChatList`;
src/chat/ChatFilter.tsx).

### Conversation

```
+------------------------------------------+
| <  WF Migration · retry            ⓘ     |
|    Orchestrator · working…               |
|------------------------------------------|
|                    Today                 |
|              +-----------------------+   |
|              | How far is the retry  |   |
|              | work?                 |   |
|              |         14:01  ✓✓     |   |
|              +-----------------------+   |
| +---------------------------------+      |
| | The survey is done: 14 retry    |      |
| | literals in 6 handlers, table   |      |
| | in `docs/retry-survey.md`.      |      |
| |                         14:02   |      |
| +---------------------------------+      |
| +---------------------------------+      |
| | ● Needs you: Keep the v1 retry  |      |
| |   cap?               [ Answer ] |      |
| +---------------------------------+      |
|              +-----------------------+   |
|              | Leave the admin       |   |
|              | handlers out for now. |   |
|              |      14:05  queued ◷  |   |
|              +-----------------------+   |
|  · · ·  working                          |
|------------------------------------------|
| [+] [ Message the orchestrator   ] (mic)|
+------------------------------------------+
```

- **Bubbles.** The user's on the right on `--bg-3`, the agent's on the left on
  `--bg-2` with a hairline; 6 px corners, no tails; max 82 % of the width.
  Agent replies render markdown (headings as 500 weight, code in mono, lists,
  links to URLs; paths plain). A reply longer than 700 characters or 14 lines
  folds with "Show more". Consecutive lines of one side within 2 minutes
  share one time stamp. Day dividers. Long-press: Copy, Reply with quote,
  Open in terminal (the pane at that moment).
- **Briefs inline.** A brief the agent raised for the user appears in the
  conversation as a compact card at the time it was raised (amber mark, the
  title, Answer); it is the same brief as in Inbox and changes there too.
- **Worker lines** an orchestrator forwards are labelled with the worker's
  name in the bubble's meta line.
- **Streaming.** Sambl journals the reply at the agent's turn end; it does
  not stream tokens. While the turn runs the app shows a working row (three
  dots, the agent's current activity from the pane title when known, for
  example "running cargo test", and the elapsed time). Tapping the row opens
  the agent's terminal. When the reply arrives it replaces the row with a
  120 ms fade; no typewriter animation.

### Delivery state

Every message the user sends shows one state in its meta line, from the
journal's own fields (`OrchestrationMessage`):

| State | When | Shows |
| --- | --- | --- |
| Sending | Written on the phone, `/cmd` not answered yet | dimmed bubble, clock ◷ |
| Waiting for connection | Home offline; kept in this phone's outbox | dimmed, "Waiting for Windows PC" and Cancel |
| Failed | `/cmd` refused (for example a line starting with `/` or `!` without terminal input) | red ! and the reason; tap to edit and retry |
| Sent | Journaled; recipient live | ✓ |
| Queued | `queued_for` set: the agent sleeps or wakes | "queued" ◷; "wakes the agent" |
| Delivered | `delivered_at` set, or sent to a live, ready agent | ✓✓ |
| Working | The agent's turn on it runs (`chatWorking`) | working row under it |
| Replied | A reply after it | nothing extra (the reply is the receipt) |
| Undeliverable | `undeliverable` set ("recipient finished") | grey strike-through note, "Send to Coordinator instead" |

The outbox holds only chat messages, never brief answers, Land or Release:
those decisions could be stale when the connection returns. An outbox message
older than 10 minutes asks before it goes ("Still send?"). The sync engine's outbox
(src/sync/outbox.ts) can also carry brief answers, each applied once by its
request id, so an answer sent just before the link drops is not lost; whether
the Inbox offers answering while not live is still the rule above.

### Composer

- A growing text field (1 to 6 lines, then scrolls), 16 px, placeholder
  "Message the Coordinator" / "the orchestrator"; Return inserts a line,
  the Send button sends (it appears when there is text or a file, replacing
  the mic).
- **Dictation**: the mic button starts iOS dictation in the field (the
  system keyboard's dictation); the text is editable before sending. No
  audio is sent to the computer.
- **Attachments** (paperclip, left of the field): a sheet offers Photo
  library, Camera and Files. Picked files wait above the field as
  thumbnails (images) or name tiles (other files), each with its size and a
  × to remove it; at most 10 per message. Any paired phone may attach:
  terminal input is not needed.
  - **Size cap**: `/remote/whoami` says the computer's
    `attachment_max_mb` (25 MB by default; an older daemon that does not
    say gets 25). A bigger file is not added and the composer says so
    ("big.mov is too big to attach: 31.4 MB, the computer takes up to 25
    MB."); 0 means attachments are off there.
  - **HEIC**: agents cannot read HEIC. Photo library and Camera hand over
    JPEG (expo-image-picker, `preferredAssetRepresentationMode:
    compatible`, quality 0.85, no EXIF); a `.heic` picked in Files is
    refused with "Pick it from Photo library instead".
  - **Sending**: the message goes through the outbox like any line. Before
    its `message-send`, each file is uploaded as the raw body of `POST
    /app/attachments?run=<conversation run>` (`X-Sambl-File-Name`, the
    device token). The computer keeps it in `<data dir>/chat-files/<run>/`
    for 30 days, whether or not the recipient has a pane (the Coordinator
    or an orchestrator asleep or not started yet), and answers its absolute
    path there. The message body then ends with the paths, one per line,
    under "Attached files (paths on this computer):", so the agent opens
    them when the message reaches it, even after waking.
  - **Delivery**: the bubble shows "Uploading 40 %" under each file while
    it goes. A dropped connection or a restart keeps the message queued
    with its files (local copies in the app's cache); only the files not
    uploaded yet go again, then the message under its first request id. A
    refusal (too big, attachments off, an older Sambl without
    `chat-attachments`) fails the line with the reason; Retry uploads
    what is missing.
  - **In the thread**: images show inline in the bubble (this phone's own
    copy, else `GET /app/attachments/<run>/<name>` with the token), other
    files as a name row; the paths are not shown as text. The conversation
    list previews a message without text as "📎 name".
- Lines starting with `/` or `!` show the note that they need "Allow terminal
  input" before sending (the daemon refuses them otherwise).
- **Where "Allow terminal input" is**: every hint that needs it (this note,
  the terminal's read-only line, the Inbox's "Needs the terminal", the
  Agents tab, New plan) says the same words, one constant
  (`ALLOW_TERMINAL_INPUT_PATH`): "On the computer: Sambl window > Settings >
  Remote access > Paired devices > Allow terminal input for this iPhone".
  Only the desktop window has that switch; the web phone app does not.
  The app's Settings screen shows, per computer, whether it is on or off
  (from `/remote/whoami`, asked again when Settings opens) with that path.
- A draft per conversation is kept on the phone.

### Scroll and keyboard

- Opens at the newest line, or at the first unread line with a "New" divider
  when there are more than a screen of unread lines.
- Stays pinned to the bottom while the user is at the bottom; new lines while
  scrolled up show a "↓ 2 new" pill instead of jumping.
- The keyboard pushes the composer and the list together (the list's bottom
  inset follows the keyboard frame, interactive dismiss by dragging down).
  The tab bar hides inside a conversation.
- Loads older lines on scroll-up, keeping the scroll position:
  `GET /app/conversations/<run>/messages?before=<first line's id>`
  (docs/remote-access.md, "App API"), 50 lines a page, at most 200.

## Plans

```
+------------------------------------------+
| Plans                                    |
| [ All ] [ Windows PC ] [ Mac mini ]      |
|------------------------------------------|
| COORDINATORS                             |
| ●  Coordinator · sambl              (1)  |
|    Working                   Terminal ›  |
| ◦  Coordinator · web-shop                |
|    Asleep · a message wakes it Terminal ›|
|    [ Wake ]                              |
| ▾ SAMBL                                  |
| ◦  Shop export                      1/4  |
|    Now: Survey · architect · 12m         |
|      ◦  Shop export: tests          0/2  |
|         Next: Write fixtures             |
| ●  WF Migration · retry       ● 2   3/6  |
|    Now: Replace literals · implementor   |
| ✓  iOS app design                   5/5  |
|    Ready to land                         |
| ▸ WEB-SHOP                               |
|   2 plans · 1 failed · 1 running         |
+------------------------------------------+
```

Rows (56 px): the v6 status mark, title (one line, ellipsis), the amber
needs-you count, done/total, and the "Now" line: the step that runs or waits
and its agent, or why the plan stopped. Workspaces as quiet mono heads. Pull to
refresh only re-requests the snapshot; the list is live anyway.

**Coordinators on top.** Above the workspaces, one row per workspace
Coordinator (`role:coordinator`) of every home, in the daemon's workspace
order (homes in their order; the home's name in the title with several homes;
the home chips filter them too): "Coordinator · workspace", its state mark and
word (Working, Awake, or Asleep: no pane or a sleeping one, and a chat message
wakes it), the amber needs-you count and its unread replies. A tap opens its
chat, the same as the Chat tab's Coordinator row. Terminal › opens its pane;
where the phone may type into terminals, a sleeping Coordinator shows Wake
(New conversation when the daemon has nothing to resume), and a swipe left
wakes or sleeps it, a swipe right opens the terminal (as on the Agents tab).
No new read: the rows come from the `role` conversations of
`/app/conversations` (one per workspace with plans or sessions; unread as on
Chat) and the `coordinator` panes of `/app/agents` (asleep from `sleeping`),
so this needed no daemon change. `src/plans/coordinators.ts`.

**Workspaces fold.** A tap on a workspace head folds its plans away or
brings them back; the chevron says which (▾ open, ▸ folded). A folded head
keeps a one-line summary so nothing urgent hides: the number of plans (and
sessions), how many need the user (amber), failed (red) and run, zeros left
out ("6 plans · 1 needs you · 1 running"). The folded heads are kept on the
phone per home and workspace (`sambl.view.plans-collapsed`, a JSON list of
`home|workspace` keys, beside `sambl.view.chat-filter`), so they outlive a
restart and every section starts open the first time. A folded section renders
none of its rows, and a toggle re-renders only its own section (68 plans:
about 50 ms to fold, 120 ms to unfold in the web build). Inside a section the
PC order below and the status marks stay as they are. `src/plans/collapse.ts`;
shots 70 (Coordinators on top) and 73 (a folded workspace) from
`scripts/shoot-plans-chat.mjs`.

**Order: the same as Sambl on the PC.** The list follows the desktop
Overview's Plans tab in its default display (the plan tree, which is the
sidebar widened), not the status: workspaces in the daemon's order; in each,
plans with a worker running now first, then by their latest news (a message,
an attempt starting or finishing, a brief; never a heartbeat), a plan ranked
by its subplans' activity too; subplans indented under their plan and ranked
the same way; then the workspace's sessions; then the finished plans with
nothing left to land (the PC folds those). Sessions of a workspace without
plans come last under "Sessions". The status mark stays on every row and does
not move it. The rule is `src/plans/order.ts`, a mirror of packages/ui
`runs-model.ts` (`planTree`, `byActivity`) and `overview-tree.ts`
(`overviewWorkspaces`): the iOS build ships apps/mobile alone, so
packages/ui `mobile-plan-order.test.ts` runs both on one snapshot fixture and
checks they agree. It reads `news_at` and `unlanded` of `/app/plans` (both
optional); a daemon without `news_at` keeps its own order (subplans still
nest, nothing folds). Known difference: a worker counts as running from its
attempt's creation on the phone, from its start on the PC (seconds). The PC's
Display menu also offers "most recent first"; the phone keeps the default
tree order and offers no choice.
A finished plan reads "Ready to land" while a changed repo has not landed,
else "Done" (a daemon without `unlanded` always says "Ready to land").

### New plan

`+ New plan` at the right of the Plans title opens a sheet:

```
+------------------------------------------+
| New plan                                 |
| Home       [ Windows PC ] [ Mac mini ]   |
| Workspace  [ acme-web ] [ shop ]         |
| What       [ Plan ] [ Session ]          |
| Title      [ Invoice reminders        ]  |
| Request    [ Send a reminder a week   ]  |
|            [ before each invoice ...  ]  |
| When       [ Start now ] [ Create only ] |
|            Its orchestrator starts and   |
|            plans the steps.              |
| [          Create and start           ]  |
+------------------------------------------+
```

The active home and the workspace of its newest plan are picked. The request
box is several lines high, with autocorrect and dictation. Create and start
makes the plan and starts its orchestrator with the request, then shows the
plan with its orchestrator's chat on top; Create only keeps the request as the
plan's notes and shows the plan, whose Start launches the orchestrator later.
A session has its agent CLI instead. Creating and starting are terminal-level:
without "Allow terminal input" the sheet says which switch to turn on.

### Plan

```
+------------------------------------------+
| <  WF Migration · retry        [chat] ⏸ |
|    ● Needs you · 3/6 · Windows PC        |
|    ▬▬▬▬ ▬▬▬▬ ▬▬▬▬ ▭▭▭▭ ▭▭▭▭ ▭▭▭▭           |
|------------------------------------------|
| NEEDS YOU 2                              |
| ●  Keep the v1 retry cap?          9m >  |
| ●  Approve: Browser smoke step     2m >  |
| NOW                                      |
| ◦  2 Replace literals in case notes      |
|    implementor · cargo test · 26m        |
| STEPS                                    |
| ✓  1 Survey retry literals   Done   4/4  |
| ●  2 Replace literals     Needs you 3/8  |
| ○  3 Review handler diffs   Queued  0/5  |
| ◌  4 Browser smoke     Proposed     0/3  |
|      [ Accept ] [ Edit ] [ Reject ]      |
| CHECKS                                   |
| ✓  Verify plan · passed · 23m        >  |
|------------------------------------------|
|        [ Land… ]  (only when ready)      |
+------------------------------------------+
```

Header: back, title, status and done/total, home; Chat (opens this plan's
orchestrator conversation) as an icon, and Pause/Resume only with terminal
input allowed (`run-set-paused` is terminal-level). The step bar is the
plan's segments (the logo's language: done segments solid, pending dim).
Sections: Needs you (briefs of this plan), Now, Steps, Checks, and a fold
"Agents (4)" listing the plan's live agents. Land appears only when the plan
is ready and opens the land preview. Proposed steps: Accept, Edit (spec in a
full-screen editor), Reject, as the phone role allows.

### Step

Title, kind, agent and attempt, status and time; the spec (markdown, folded
after 12 lines); the agent's latest reply (the "Latest reply" panel of
run-200960); its briefs; attempts with their outcome and summary; buttons
Open terminal, Message the orchestrator about this step (prefills "About
step 2: ").

## Agents and terminals

### Agents list

```
+------------------------------------------+
| Agents                                   |
| [ Agents 7 ]  [ Checks · 1 failed ]      |
|------------------------------------------|
| WF MIGRATION · RETRY                     |
| ◦  orchestrator · claude      Working    |
|    reading stage reports                 |
| ●  implementor · omp     Waits on you    |
|    Keep the v1 retry cap?                |
| ◦  reviewer · claude         Sleeping    |
| COORDINATOR                              |
| ◦  Coordinator · claude       Waiting    |
| SESSIONS                                 |
| ◦  fix login redirect · claude  Working  |
+------------------------------------------+
```

A search field on top finds agents by plan title, step title, kind or CLI,
and home; under it, while not searching, the terminals this phone opened last
(those still live) as one-tap cards.

Each row: status mark, role and agent profile, activity (Working, Waiting,
Waits on you, Sleeping, Stopped), the current activity line or the brief it
waits on. With terminal input allowed, swipe offers Sleep / Wake and Kill
(with confirm); without it there are no swipe actions (`pane-sleep`,
`pane-wake` and `agent-kill` are terminal-level). A sleeping agent still
wakes when the user messages it in Chat (the message is queued for it); its
row says so: "Asleep: Wake it, or send it a chat message".

### Terminal

```
+------------------------------------------+
| <  implementor · step 2        Follow ●  |
|    Working · 26m · 120×40                |
|------------------------------------------|
| Latest reply                       ˅     |
| Swapped 9 handlers to RetryPolicy; the   |
| admin ones stay (as agreed).             |
|------------------------------------------|
| $ cargo test -p handlers                 |
|    Compiling handlers v0.4.0             |
|    Finished test [unoptimized] in 41s    |
| running 14 tests                         |
| test retry::backoff_caps ... ok          |
| …                                        |
|                                 [↓ end]  |
|------------------------------------------|
| [ Type a line…                    ] [⏎]  |
| Esc  ^C  Tab  ↑  ↓  ←  →  y  n           |
+------------------------------------------+
```

- **Reading.** The pane at its own PTY size, scaled to the screen width
  (mono, 120 columns fit at about 6 px; pinch to zoom, two-finger pan).
  The phone never resizes the PTY: the desktop's layout stays. Follow keeps
  the newest output in view and turns off when the user scrolls up; "↓ end"
  returns. Output arrives on `/stream` (pane output push) from the last
  cursor; scrollback loads on scroll-up. Rotation to landscape gives more
  columns at a readable size.
- **Latest reply** panel above the terminal (folds to one line); the raw
  terminal below it.
- **Typing.** Only with "Allow terminal input" for this device. The input bar
  sends a whole line plus Enter (`session-send`); a key row sends Esc, Ctrl+C,
  Tab, arrows, y and n as raw input. Ctrl+C asks once per minute ("Interrupt
  the agent?"). Without terminal input the bar says "Read only. Typing here
  needs “Allow terminal input”. On the computer: Sambl window > Settings >
  Remote access > Paired devices > Allow terminal input for this iPhone.",
  and a plan orchestrator still gets plain-text lines through Chat.
- **Attach** (paperclip in the input bar, with terminal input): the same
  sheet and size cap as Chat; the file goes to `POST
  /panes/<pane>/attachments` (the pane's scratch `attachments/` folder) and
  its quoted path is added to the input line, to edit and send with ⏎.
- **Select and copy**: long-press enters a selection mode on the rendered
  text (whole lines), Copy.

### Checks

The **Checks** segment of Agents, and the Checks section of a plan:

```
+------------------------------------------+
| Agents                                   |
| [ Agents 7 ]  [ Checks · 1 failed ]      |
|------------------------------------------|
| RUNNING                                  |
| ◦  Verify plan · WF Migration     4m     |
|    cargo test -p sambl-daemon (2/6)      |
| QUEUED                                   |
| ○  affected · iOS app design   #2 in line|
|    waits for Windows PC check slot       |
| RECENT                                   |
| ✕  ng test · Shop export     8m ago  |
|    3 failed · out of memory at 6.6 GiB   |
| ✓  Verify plan · Docs fixes    1h ago    |
+------------------------------------------+
```

A check opens to its commands with status and duration, the log tail
(mono, follow while running) and, for a failure, the first failing lines on
top. Cancel and Rerun appear only with terminal input allowed
(`check-cancel`, `check-rerun` are terminal-level); status and log are reads
any paired phone may do. Check
hosts (the Mac mini as a remote check host) show as a label on the run
("on Mac mini"), and a host that is off shows as "host asleep, starts at 08:00"
when the schedule says so.

## Notifications

Native push (APNs) replaces Web Push in the app; the web client keeps Web Push.
On the free path the user chose (dec-357770) that is the upgrade, not built:
docs/mobile/notifications.md says how notifications reach the phone until then
(Web Push from the web app, an in-app banner, Open in the app).
The rules are the daemon's existing ones (docs/remote-access.md,
"Notifications on the phone"): only briefs routed to the user, a 3 s grace,
nothing while the app is in front, quiet hours, fyi only as a digest.

| Kind | iOS interruption level | Sound | Actions (long-press) |
| --- | --- | --- | --- |
| Blocking brief | time-sensitive (breaks through Focus when allowed) | default | Choice with ≤2 options: the options; approval: Approve, Decline; otherwise Open |
| Soon brief | active | none | same |
| Land ready, release proposed | active | none | Open (never land from a notification) |
| Check failed (in a plan the user follows) | passive | none | Open |
| fyi digest | passive | none | Open |
| Chat reply from Coordinator or orchestrator (when the user wrote last) | active | none | Reply (text input action), Open |
| Home offline > 15 min (opt-in) | passive | none | none |

```
Lock screen: blocking first, one stack per plan     Long-press: actions
+------------------------------------------+   +------------------------------+
|                 14:07                    |   | [S] SAMBL · Windows PC   now |
|                                          |   | Keep the v1 retry cap?       |
|  +------------------------------------+  |   | implementor · WF Migration   |
|  | [S] SAMBL · Windows PC        now  |  |   |------------------------------|
|  | ● Keep the v1 retry cap?           |  |   |  Drop the cap (rec)          |
|  | implementor · WF Migration · retry |  |   |  Keep the cap at 3           |
|  |  + 2 more need you in this plan    |  |   |  Open                        |
|  +------------------------------------+  |   +------------------------------+
|  +------------------------------------+  |
|  | [S] SAMBL · Mac mini          4m   |  |   Answer failed (already answered
|  | Land Shop export?                  |  |   on the PC): the notification is
|  | ready · 1 repo · checks passed     |  |   replaced by "Couldn't answer:
|  +------------------------------------+  |   open Sambl"; tap opens the brief.
|  +------------------------------------+  |
|  | [S] SAMBL · Coordinator       9m   |  |
|  | New reply                          |  |
|  +------------------------------------+  |
+------------------------------------------+
  Blocking (time-sensitive) sorts above active ones; the stack's
  summary counts what is open in that plan. The [S] is the app icon
  (the Sambl mark), drawn by iOS.
```

- **Grouping**: thread identifier = home + plan, so a plan's notifications
  stack; the summary says "3 agents need you in WF Migration". The Coordinator
  conversation is its own thread.
- **Replacing**: a later brief of the same plan within 30 s updates the
  plan's notification instead of adding one (as the daemon does today). A brief
  answered anywhere removes its notification; the badge is the open blocking
  plus soon count across homes.
- **Payload**: title, who asks, plan, home id, brief ids, deep link. Never a
  brief body, a diff, a reply text or a secret. A notification service
  extension may fetch the reply text over the tailnet for the chat preview
  when the home is reachable, and shows "New reply" otherwise.
- **Actions** answer through the device's API as the device. When the answer
  fails (already answered, needs terminal input, home unreachable) the
  notification is replaced by "Couldn't answer: open Sambl" and the tap opens
  the brief.
- **Permission** is asked after pairing, with a one-screen explanation
  ("Sambl notifies you when an agent is blocked on you"), never at launch.
  Per home: on/off, quiet hours and break-through, digest (mirrors the
  desktop's notification settings for this device).

APNs needs an Apple Developer Program membership, an APNs key and a path from
the home to Apple. Those are cost, credential and account decisions for the
user (plan notes); until they are made the app can poll while in the
foreground and the web client's Web Push stays the way to be notified.

## Pairing

```
+------------------------------------------+
|              [S] sambl                   |
|                                          |
|   Pair with a computer                   |
|                                          |
|   On the computer: Settings, Remote      |
|   access, Pair a phone. Scan its code.   |
|                                          |
|   +----------------------------------+   |
|   |                                  |   |
|   |       [ camera viewfinder ]      |   |
|   |                                  |   |
|   +----------------------------------+   |
|                                          |
|   Enter address and code instead         |
|                                          |
|   Needs Tailscale on this phone,         |
|   connected to the same tailnet.         |
+------------------------------------------+
```

1. Scan the QR code the desktop shows (`<public address>/?pair=<code>`), or
   type the address and the code. The system camera also works: the link
   opens the app through a universal link when the app is installed.
2. The app checks that the address answers (`/remote/whoami`, 401 without a
   token proves it is a Sambl listener). If it does not answer: "Can't reach
   desk.tail1234.ts.net. Is Tailscale on and connected on this phone? Is the
   computer awake?" with Open Tailscale and Try again.
3. `POST /pair {code, name}` with the phone's name; the answer
   `{device_id, token}` goes to the Keychain. The code works once, for
   5 minutes; a wrong or expired code says so and asks for a new one.
4. The app names the home after the computer (editable), asks for
   notifications and opens Inbox. Pairing another home is the same flow from
   the Homes sheet.

Unpairing on the phone forgets the token; the desktop still lists the device
until it is revoked there ("Revoke it on the computer too").

## Offline and reconnecting

Connection state is per home and shown in three places: the header pill's
dots, a thin line under the header of any screen whose data comes from that
home, and the home's row in the Homes sheet.

| State | Cause | UI |
| --- | --- | --- |
| Live | Stream open | nothing (grey dot) |
| Reconnecting | Stream dropped, retrying with backoff (1, 2, 4… 30 s) | amber dot; line "Reconnecting to Windows PC… (4 s)" after 2 s, not before |
| Offline | No network on the phone | line "You're offline. Showing what Sambl had at 14:02." |
| Home unreachable | Network fine, home not answering for > 30 s (Tailscale off, computer asleep, daemon restarting) | line "Windows PC isn't answering since 14:02" with Retry; Inbox keeps that home's briefs, dimmed |
| Token refused | 401: revoked or expired | that home's screens replaced by "Windows PC unpaired this phone" and Pair again |
| Daemon too old | Snapshot lacks a field the app needs | "Update Sambl on Windows PC to use X" on the affected feature only |

```mermaid
stateDiagram-v2
  [*] --> Live: snapshot loaded, /stream open
  Live --> Reconnecting: stream dropped
  Reconnecting --> Live: stream resumed (reload snapshot, send outbox)
  Reconnecting --> Unreachable: no answer for 30 s
  Unreachable --> Live: Retry or a later backoff succeeds
  Live --> Offline: phone loses network
  Reconnecting --> Offline: phone loses network
  Offline --> Reconnecting: network back
  Live --> TokenRefused: 401
  Reconnecting --> TokenRefused: 401
  TokenRefused --> [*]: Pair again
```

```
Reconnecting (one home)                       Home unreachable, Inbox
+------------------------------------------+  +------------------------------------------+
| [S] sambl                 (o ◌)   bell   |  | [S] sambl                 (o ○)   bell   |
| Inbox                                    |  | Inbox                                    |
| ◌ Reconnecting to Mac mini… (4 s)        |  | ○ Mac mini isn't answering since 14:02   |
|------------------------------------------|  |   Tailscale on? Computer awake?  [Retry] |
| ●  question · implementor · PC       9m  |  |------------------------------------------|
| Keep the v1 retry cap?                   |  | ●  question · implementor · PC       9m  |
| ( ) Drop the cap                    rec  |  | Keep the v1 retry cap?                   |
| ( ) Keep the cap at 3                    |  | ( ) Drop the cap   ( ) Keep the cap at 3 |
|                           [ Send ]       |  |                           [ Send ]       |
|------------------------------------------|  |------------------------------------------|
| ●  merge · Shop export · Mac mini    2m  |  | ●  merge · Shop export · Mac mini  (dim) |
| Land Shop export?                        |  | Land Shop export?                        |
|   Reconnect to answer                    |  |   Reconnect to answer · as of 14:02      |
+------------------------------------------+  +------------------------------------------+
  Only the affected home's items are dimmed and locked; the PC's brief
  stays answerable. The line appears after 2 s, so a short blip shows nothing.

Chat while the phone is offline: the line waits in this phone's outbox
+------------------------------------------+
| <  Coordinator · Mac mini                |
| ○ You're offline. Showing what Sambl     |
|   had at 14:02.                          |
|------------------------------------------|
|              +-----------------------+   |
|              | Start the Mac build   |   |
|              | tonight.              |   |
|              | Waiting for Mac mini  |   |
|              |        ◷  Cancel      |   |
|              +-----------------------+   |
|------------------------------------------|
| [+] [ Message the Coordinator    ] (mic) |
+------------------------------------------+
```

While not live: everything stays readable from the cache with its age;
answer, land, release, accept and terminal input are disabled with "Reconnect
to answer"; chat messages go to the outbox. On reconnect the app reloads the
snapshot, resumes `/stream` and each open terminal from their cursors, sends
the outbox in order, and shows a 1 s "Back online" line. The cached snapshot is
kept per home in the app's sandbox (excluded from backups) and cleared when the
home is unpaired.

## What makes it fast

- Cold start shows the cached snapshot of every home in the first frame;
  the network catches up behind it.
- One `/stream` per home; no polling while live. Snapshot slimmed to recent
  data (`/snapshot` without `full`), older chat and archived plans on demand.
- Optimistic writes with reconciliation by id; a failure puts the item
  back with the reason.
- Prefetch on intent: touching down on a row starts loading its detail
  (briefs' images, a terminal's tail).
- Terminal rendering draws only visible rows; output is coalesced to one frame
  per 16 ms.
- Motion only explains a change (100-160 ms); Reduce Motion turns it off.

## Daemon and API changes the app needs

Backwards compatible with the web phone client and the desktop:

The API stage of run-350916 built the app API (docs/remote-access.md, "App
API"): `GET /app/capabilities`, phone-sized reads (inbox, conversations,
paged messages, plans, plan detail, agents), a stream that resumes from
`Last-Event-ID` with slim hint frames and heartbeats, request ids applied
once across daemon restarts, gzip and ETags. The list below says what is
done and what is left.

1. **Bearer tokens without Origin**: works on every route the app uses,
   `/app/` reads included. `POST /pair` returns `{device_id, token}` in its
   body (feature `pair-token`).
2. **Native push**: not built. APNs needs the paid program, and the user
   chose the free path (dec-357770): notifications stay Web Push to the PWA.
   Should that change, it is an APNs device token per device (like the Web
   Push subscription, kept in `journal_meta`, never in snapshots) and a
   sender direct to APNs.
3. **Chat attachments for the phone role**: done (feature
   `chat-attachments`). `POST /app/attachments?run=<run>` takes a file from
   any paired device (`attachment_max_mb`, names as pane uploads), keeps it
   in `<data dir>/chat-files/<run>/` for 30 days (pruned on the next upload)
   and answers `{path, name, bytes, url}`; `GET <url>` serves it back when
   it is an image. `/remote/whoami` adds `attachment_max_mb`. Pane uploads
   (`/panes/<pane>/attachments`) still need terminal input; the web phone
   client and the desktop are unchanged.
4. **Paged chat history**: done as
   `GET /app/conversations/<run>/messages?before=&limit=&with=`, with each
   user line's delivery state (`sent`, `queued`, `delivered`,
   `undeliverable`).
5. **Activity line** per agent: `/app/agents` and `/app/conversations`
   carry each agent's turn state (`working`, `waiting`, since when) and the
   pane title; a finer "what it does now" line is still open.
6. **Chat reply notifications**: the daemon pushes only briefs today; a
   reply from a Coordinator or orchestrator to the user's last line needs its
   own push kind (off by default, per device).
7. **run-200960's chat pieces**: its daemon part (`agent_reply` turn-end
   replies, their dedupe rules and their own recent-snapshot cap) was ported
   to run-350916 with its names and wire shapes; run-200960 now only needs
   its UI part. The working state comes from `/app/` reads' `working`.
8. **Brief snooze stays local**: no API needed.
9. **Plan list order**: done. `/app/plans` cards carry `news_at` (latest
   news, epoch ms, always sent, `null` without any) and `unlanded` (a changed
   repo has not landed), and leave out subplans of archived plans, so the app
   orders the list as the desktop does (Plans, "Order").

## Not built yet

What the feature and polish stages of run-350916 left out of this design
(docs/mobile/development.md says what was built and how):

- **Chat reply notifications** (item 6) and native push (item 2): Web Push
  from the web app only.
- **Activity line**: the working row shows the elapsed time, not what the agent
  does (item 5).
- **Mermaid** stays its source on the phone: mermaid is 3.5 MB minified, too
  big for a local page next to the terminal's 400 KiB.
- **Plans**: the "Done and archived" fold (`/app/plans` leaves archived plans
  out), check-host schedule labels.
- **Agents and checks**: the Agents tab's red badge of failed checks since the
  last look (the checks read runs only while the tab shows), the full check
  log and following a running one live (only `last_lines` today).
- **Terminal**: selecting text with a finger inside xterm (Copy takes the
  selection when there is one, else the lines in view).

## Coverage of the stage's features

| Feature in the plan title and spec | Section |
| --- | --- |
| Chat with Coordinator and plan orchestrators, messenger style, delivery state | Chat |
| Inbox: briefs with choices, free text, land/merge and release briefs, images | Inbox |
| Plans with steps | Plans |
| Agents with live terminals: read, type into a pane | Agents and terminals |
| Checks | Checks |
| Pairing with several homes (PC and Mac) | Homes, Pairing |
| Notifications, blocking first | Notifications |
| Offline and reconnecting states | Offline and reconnecting |
| Sambl logo and v6 visual language | Principles, Type and spacing, wireframes.svg |
