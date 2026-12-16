# Sambl for iPhone: developing the app

The app lives in `apps/mobile`: Expo SDK 58, React Native 0.88, Expo Router,
TypeScript strict, as [ADR-010](../adr/010-ios-app-stack.md) decides. It is its
own package (`sambl-mobile`) with its own pnpm lockfile and
`node-linker=hoisted` (`apps/mobile/.npmrc`, the Expo monorepo advice for
Metro and jest-expo). Behaviour and design: [app-design.md](app-design.md).

## Commands

All from the repo root, on Windows (Git Bash or `cmd.exe`):

| What | Command |
| --- | --- |
| Install | `pnpm --dir apps/mobile install --frozen-lockfile --prefer-offline` |
| Typecheck | `pnpm --dir apps/mobile typecheck` (`tsc --noEmit`, strict) |
| Lint | `pnpm --dir apps/mobile lint` (oxlint on `app src scripts`) |
| Unit and component tests | `pnpm --dir apps/mobile test` (Jest with jest-expo and React Native Testing Library 14) |
| Wire types | `pnpm --dir apps/mobile gen:wire`, then `git diff --exit-code -- apps/mobile/src/wire` |
| SDK version check | `pnpm --dir apps/mobile deps:check` (`expo install --check`) |
| Web build | `pnpm --dir apps/mobile web:export` (writes `apps/mobile/dist-web`, ignored) |
| Pairing, sync and Chat e2e + shots | `SAMBL_E2E_BIN=<dir with sambld.exe> node apps/mobile/scripts/verify-mobile-web-e2e.mjs` after the web build |
| Inbox e2e + shots | `node apps/mobile/scripts/verify-mobile-inbox-e2e.mjs` after the web build (see "The Inbox") |
| Terminal e2e + shots | `node apps/mobile/scripts/verify-mobile-terminal-e2e.mjs` after the web build (see "Terminals") |
| Terminal page | `pnpm --dir apps/mobile gen:terminal` (also before `web:export`, `start`, `web`; `pnpm install` runs no script, so run it before any other bundling command) |
| Icons and splash | `node packages/ui/scripts/make-icons.mjs` (writes `apps/mobile/assets` with the PWA and desktop icons) |

Notes:

- On this PC run Jest with two workers (`pnpm --dir apps/mobile exec jest
  -w 2`, also through `sambl check run --commands`): without it the whole
  suite ran out of memory.
- The first Jest run transforms React Native and Expo Router and takes
  about 2 minutes on this PC; later runs use Jest's cache (about 20 s for
  the router test). The router test has a 60 s timeout for that first run.
- RNTL 14's `render` and `fireEvent` are async: `await` them.
- Test files live under `src/` only: every file under `app/` is a route.
- Typed routes (`experiments.typedRoutes`) are generated into `.expo/types`
  by `expo start` or `expo export`. Without them (a fresh checkout) `href`s
  are plain strings, so `typecheck` passes either way.

## The e2e script

`apps/mobile/scripts/verify-mobile-web-e2e.mjs` starts its own `sambld
serve-http` (free ports, never :4499) with its own `SAMBL_DATA_DIR`,
`SAMBL_WORKTREE_ROOT` and a scratch Git repo, in a folder under `%TEMP%`
marked as e2e scratch. Not under `SAMBL_SCRATCH_DIR`: that folder sits inside
the live worktree root, and the isolation guard refuses a test daemon there.
A passing run removes the folder; a failing one keeps it and prints its path. It turns remote access on with a loopback
`listen` and the placeholder public URL `https://e2e-desk.tail0000.ts.net`,
serves `dist-web` from another free port and drives it in Playwright at
393x852 (iPhone size). The daemon runs in test mode (`SAMBL_TEST_MODE=1`: no
keep-awake Coordinator, any agent launch is a fake). It builds the test-fakes
fake agent (`packages/test-fakes/src/fake_agent.rs`, one `rustc` call) into
`<scratch>/fakebin` as `omp`, `claude` and `codex` and points the daemon at it
(`SAMBL_TEST_FAKE_DIR`, PATH): it draws an input box the daemon types into
and prints what it got. No real agent, no live daemon, no account.

It pastes the link from `remote-pair-start`, points the address at the test
listener, pairs, walks the four empty tabs, pairs a second home (the same
listener under `localhost`) from the Homes sheet, switches, renames and
unpairs it. Then the sync scenarios: it creates a plan and briefs to the user
and sends messages through the outbox (`window.__samblSync`), cuts the
phone's network (`setOffline`), kills and restarts the daemon, and reloads the
page with the daemon down (cold start from the cache), checking that briefs
arrive from the stream, the app recovers without a reload and every message is
journaled exactly once. Then Chat (`c1`): `run-start` launches the plan's
orchestrator as the fake; the Chat tab lists the plan; in its thread the
composer sends a line, the bubble goes to ✓✓ when the daemon has typed it into
the fake's box, and a reply (an `agent-waiting` `stop` with the reply text, as
Claude Code's Stop hook reports a turn end) shows without a reload; a second
reply while the list is shown counts as unread and opening the thread clears
it; the brief's Chat link and the thread's Plan link jump. Then `c2`: a
long-press (mouse held 0.9 s) on the reply opens the line menu, Reply quotes
it in the composer, Open in terminal opens the orchestrator's pane. Then Plans (`l1`):
it adds an accepted step to the plan, whose worker (the fake) starts; a
`check-start` for that attempt runs a `cmd.exe` echo of test output and `exit
/b 1`, so the check fails with failing lines; two steps are added as proposed.
The Plans tab lists the plan with its needs-you count and Now line, the plan
screen accepts one proposed step and rejects the other (checked in the
journal and on screen, no reload), the failed check shows its failing lines,
the step links its terminal, Agents lists the orchestrator and the worker
with terminal links and its Checks segment the failed check. Then `a1`: on
the Agents tab the search finds the worker by its step's title ("ledger") and
both agents by the plan's ("billing"), says when nothing matches, Recent
terminals offers the orchestrator's pane (opened in `c2`) and opens it, and
the orchestrator put to sleep (`pane-sleep` from the computer; a worker's pane
cannot sleep, the daemon asks to pause the plan instead) stays listed, says a
chat message wakes it, and Wake brings it back (the fake records no session,
so the daemon refuses to resume it and the row's New conversation does). Then `n1`, with terminal input allowed (`remote-device-set`; it
stays on from here): New plan on
the Plans tab picks the newest workspace, Create and start makes "Invoice
reminders" (`run-create`, then `run-start` with the request: the journaled
start notice carries it), the app opens the plan with its orchestrator's chat
on top, the role line turns to Orchestrator once the fake runs and its reply
shows; back on the plan, its Terminal link shows. Create only makes a second
plan whose notes are the request; its screen offers Start, which launches the
orchestrator. Last it revokes
the device on the computer and checks that the app goes back to "Pair again",
and shoots the design system screen. Shots go to
`MOBILE_SHOTS_OUT`, else `VERIFY_OUT`, else `docs/mobile/shots`. A `sambl
check` sets `VERIFY_OUT` to a folder it deletes afterwards, so to keep the
shots from a check, set `MOBILE_SHOTS_OUT` inline (checks run under `cmd.exe`):
`set MOBILE_SHOTS_OUT=C:\some\dir&& node apps/mobile/scripts/verify-mobile-web-e2e.mjs`.

It needs `sambld.exe` (`cargo build -p sambl-daemon`; `SAMBL_E2E_BIN`
defaults to `target/debug`). Through Sambl, from `cmd.exe`:

```
sambl check run --commands "cargo build -p sambl-daemon -j 2" --commands "pnpm --dir apps/mobile web:export" --commands "node apps/mobile/scripts/verify-mobile-web-e2e.mjs"
```

## What is where

```
apps/mobile/
  app.config.ts        name Sambl, bundle id dev.sambl.app, scheme sambl, plugins
  app/                 routes: (tabs)/ index (Inbox), chat, plans, agents; chat/[run] (a conversation, ?home=);
                       plan/[run] (a plan, ?home=), plan/[run]/step/[stage] (a step), check/[id] (a check, ?home=&run=);
                       brief/[id] (a brief, ?home=); pane/[id] (an agent's terminal, ?home=); pair; homes (modal); design
  src/inbox/           Inbox order and grouping, answer model, cards, brief screen and body blocks
  src/api/client.ts    the typed client: whoami, /app/ reads (ETag), cmd (request_id), stream request, brief images; Bearer; 401 → onUnauthorized
  src/sync/            the sync engine: HomeSync per home, SyncManager, outbox, cache, selectors, SSE parser; fake daemon for tests
  src/chat/            Chat: model.ts (list order, unread, thread items, delivery states), Thread, Composer, ConversationList, hooks
  src/plans/           Plans, steps, agents, checks: model.ts (list, status mapping, waits, checks, agents, actions), screens, rows, hooks
  src/homes/           homes store (list in app storage, tokens in SecureStore), pairing, pair links, connection
  src/storage/         SecureStore (secrets.ts) and its web stand-in (secrets.web.ts, sessionStorage); AsyncStorage
  src/components/      design system: Text, ListRow, Chip, Sheet, ChatBubble, Banner, Button, TextField, StatusMark, Logo
  src/theme/tokens.ts  v6 colours (packages/ui/src/tokens.css) with phone type and touch sizes
  src/terminal/        terminals: feed (tail + stream by cursor), bridge and page runtime (xterm page), keys, screen
  src/wire/            generated from packages/wire/schema; never edit
  scripts/             gen-wire.mjs, gen-terminal-page.mjs, verify-mobile-web-e2e.mjs, verify-mobile-terminal-e2e.mjs, shoot-cold-start.mjs, shoot-attachments.mjs
  assets/              icon, splash and favicon from packages/ui/scripts/make-icons.mjs
```

## Pairing

The app pairs from what `sambl remote pair` and the desktop's Remote access
panel show: the QR code (scanned in the app with expo-camera, no paid
service), the link `https://<home>/?pair=<code>` pasted, or the address and
the 8-character code typed. A deep link `sambl://pair?url=<address>&code=<code>`
pairs at once. The app checks the address (`GET /remote/whoami` without a
token must answer 401), sends `POST /pair {code, name}` and keeps
`{device_id, token}`: the token in SecureStore under `home.<id>.token`
(`AFTER_FIRST_UNLOCK_THIS_DEVICE_ONLY`), the home (id, name, address,
device id) in AsyncStorage. Pairing again with an address already in the list
replaces that home's token and keeps its name.

The Homes sheet (the header's home pill) lists every home; tap to switch,
"…" to rename or unpair, "Pair another computer". A 401 from a home drops
its token and sends only that home to "Pair again".

## The sync engine (`src/sync`)

One `HomeSync` per paired home, all run at once by the `SyncManager`
(`src/sync/index.ts` holds the app's one manager; `app/_layout.tsx` keeps the
splash until it has read the homes and their caches). For each home:

- **Reads.** `/app/inbox`, `/app/conversations`, `/app/plans`, `/app/agents`,
  and the newest page of each conversation something watches
  (`sync.watch(run, with)`). Each read keeps its `ETag` and the journal seq it
  is at least as new as. A refetch sends `If-None-Match` (a 304 costs no
  body) and keeps the old objects wherever nothing changed (`share.ts`).
- **Stream.** `/stream?slim=1&heartbeat=15` read with `expo/fetch` and parsed
  by `sse.ts`, `Last-Event-ID` from the cursor. A hint marks the reads its
  scope can change (inbox: inbox, conversations, plans; chat: conversations
  and the run's pages; agents: agents, conversations; plans: plans,
  conversations, agents); marked reads are refetched together after 40 ms, so
  a burst of events costs one read each. A hint at or below a read's seq
  changes nothing (duplicates, out-of-order frames, replays). A hint past the
  cursor + 1, or a ping whose head is past the cursor, is a gap: every read
  is refetched. `event: reset` refetches everything (with `ahead`, the
  read seqs are dropped too: the journal was replaced).
- **Resume.** A cold start with no cache reads everything, then streams from
  the oldest read's seq. With a cache, a reconnect, or back from the
  background, it streams from the cursor: the daemon replays the missed
  hints and only what they touched is refetched.
- **States** (`SyncStatus`): connecting, live, reconnecting (backoff 1, 2,
  4… 30 s), unreachable (failing for 30 s), offline (`expo-network` says no
  network; no retries until it is back), paused (background: the stream
  closes, the cache is written), refused (401: the home is marked refused,
  the app sends it to pairing, nothing retries), protocol (409). No frame for
  two heartbeats and 5 s means a dead link: the stream is reopened.
- **Connection line** (`connectionLine` in `select.ts`, drawn by
  `TabScreen`): nothing while live or for the first 2 s of an outage, then
  "Reconnecting to <home>… (n s)" with the data's age, "You're offline.
  Showing what Sambl had at 14:02.", "<home> isn't answering since 14:02"
  with Retry; "Back online" for 1 s after a line was shown.
- **Outbox** (`outbox.ts`, `sambl.outbox.<home>` in app storage): messages
  (`sync.sendMessage`) and brief answers (`sync.answerBrief`) in order, with a
  client id and a `/cmd` `request_id`. States: queued, sending, sent,
  delivered, answered, failed (with the reason). It goes out while live; a
  send whose answer is lost, or that a dropped link or daemon restart
  interrupts, goes again with the same request id, so the daemon applies it
  once. `sync.retrySend` sends a failed item again under a fresh request id.
  Delivery follows `message-delivered`/`message-discarded` hints and the
  conversation page's line states. Items left sending when the app died go
  back to queued on the next start.
- **Cache** (`cache.ts`, `sambl.cache.<home>`): the reads, the cursor, up to
  12 conversation pages and when the home was last live; written 0.5 s
  after a change and when the app goes to the background. Unpairing a home
  removes its cache and outbox.
- **Selectors** (`select.ts`, `useSyncSelector` in `react.ts`): lists select
  id arrays (compared shallowly), rows select their own object, so an event
  re-renders only the rows it touched (`SyncedLists.tsx` shows the pattern).

Tests: `src/sync/home-sync.test.ts` runs the engine against a fake daemon
(`fake-daemon.ts`: reads with ETags, `/cmd` with request-id replay, a slim
stream with resume and resets, and levers to drop, duplicate, reorder, cut,
revoke and kill) on Jest's fake timers; `render-budget.test.tsx` checks that
a burst of 200 events re-renders one row after one read per list.

The web build exposes the manager as `window.__samblSync` for the e2e script
(the sync scenarios send through the outbox and read outbox states with it;
the Chat scenario uses the screens). Cold-start screenshot without a daemon:
`node apps/mobile/scripts/shoot-cold-start.mjs` after `web:export` (seeds a
home and its cache into web storage; shots to `MOBILE_SHOTS_OUT`, else
`VERIFY_OUT`, else `docs/mobile/shots`).

## Chat (`src/chat`)

What app-design.md "Chat" asks, on the sync engine:

- **List** (`app/(tabs)/chat.tsx`, `ConversationList.tsx`): every home's
  conversations (`useChatList` follows every engine of the SyncManager), each
  home's Coordinator first, then plans and sessions by their newest line, a
  line still in the outbox counting as newest. Rows: avatar (the Sambl mark,
  the plan's status mark, `>_` for a session), title (with the home's name
  when several are paired), time, preview ("You: …", "working…", "Needs you:
  <brief>"), unread count, amber mark when the plan needs the user. The tab's
  badge is the unread total.
- **Plan filter** (`ChatFilter.tsx`): one button under the title ("All
  chats" or the plan, its unread count, a clear x) opening a tall `Sheet`
  (`tall`: 85 % high, content edge to edge) with an auto-focused search and a
  `FlatList` of All, then the plans in the Plans tab's order with subplans
  indented (`chatFilterItems`, search in `matchesChatFilter`: every word in
  the title or run id, accents and case folded). The sheet is mounted only
  while open. The choice is `sambl.view.chat-filter` (`useStoredPref`).
- **Unread**: the engine keeps a seen mark per conversation (`data.seen`,
  cached with the home, cleared on unpair). A conversation the phone sees
  for the first time is marked seen at its newest line, so history from
  before pairing is not unread. Unread counts the agent's lines after the
  mark in the lines the phone holds; with only the list's newest line it is
  at least 1, and the list reads such conversations' newest page once so the
  count becomes exact. An open thread at the bottom moves the mark
  (`sync.markSeen`).
- **Thread** (`app/chat/[run].tsx`, outside the tabs so the tab bar hides;
  `Thread.tsx`): an inverted FlatList (offset 0 is the newest line). Items
  from `threadItems` (model.ts): day dividers, one time per run of a side
  within 2 minutes, briefs of the run inline where they were raised (Answer
  goes to the Inbox with `?brief=`), the working row with elapsed time, the
  "New" divider past 8 unseen replies (the thread opens there), agent replies
  as light markdown folded past 700 characters or 14 lines.
- **Delivery state** per sent line: from the page line (`delivery`,
  `delivered_at`, `queued_for`, `undeliverable`) sharpened by the outbox
  item: sending ◷, "Waiting for <home>" with Cancel (offline), ! failed with
  the reason plus Retry (fresh request id) and Edit, ✓ sent, queued ◷, ✓✓
  delivered, not delivered with "Send to Coordinator instead".
- **Older lines**: reaching the top calls `sync.loadOlder`
  (`?before=<first id>&limit=50`), kept in memory (`state.older`, up to 1000
  lines). New replies push the oldest lines out of the newest page; while the
  thread is open they move to `older`, so nothing goes missing in between.
- **Pinned scroll** (`pinAfterScroll`, `newWhileAway` in hooks.ts): within
  48 pt of the bottom the thread is pinned and a new line scrolls it to the
  bottom; scrolled up, new replies show as "↓ 2 new" and the view stays.
- **Composer**: grows to 6 lines, Send replaces the mic when there is text,
  the mic focuses the field (iOS has no API to start dictation; the
  keyboard's dictation key does it, no audio leaves the phone), a draft per
  conversation (`sambl.draft.<home>.<run>` in app storage), the note on `/`
  and `!` lines without terminal input. `KeyboardAvoidingView` (padding on
  iOS) and `keyboardDismissMode="interactive"`.
- **Jumps**: the thread header's Plan link opens `/plan/<run>?home=`; a brief
  row's Chat link opens its run's conversation (`chatHref`).

- **Long-press** on a line (`ChatBubble` `onLongPress`): a sheet
  (`chat-line-menu`) with Copy (`expo-clipboard`), Reply (puts the line's
  first six lines as a `> ` quote before the draft and focuses the composer,
  `quoteOf`) and Open in terminal (the conversation's agent pane, while it is
  live). The **working row** opens the same terminal.
- **"Still send?"** (`needsConfirm` in outbox.ts): a message written more
  than 10 minutes before it could go (`STALE_MS`) stays queued and its bubble
  asks "Written 14 min ago. Still send?" with Send (`sync.confirmSend`) and
  Cancel. Messages after it go on; brief answers never ask.
- **Haptics** (`components/feedback.ts`, `expo-haptics`, no entitlement, so
  it works in a free Personal Team build): a light tap on send, on an answer
  and on a long-press, an error buzz whenever an outbox item of any home turns
  failed (`watchFailures`, run once by the root layout). Nothing on the web
  build.

Not done from the design: attachments (+; hidden, as the design says, until a
phone-role attachment API exists: app-design "Daemon and API changes" 3) and
the pane title as the working row's activity.

Tests: `src/chat/model.test.ts` (list order, unread, thread items, delivery
states, "New", pin rules, folding), `src/chat/filter.test.tsx` (the plan
filter: order, search, sheet items per home, the button; on the Chat tab:
pick in the sheet, kept across a restart, clear, a vanished plan shows All),
`src/sync/chat-sync.test.ts` (the engine
on the fake daemon: older pages, lines pushed out of the page, seen marks
across a restart, a refused send retried, an offline one cancelled),
`src/chat/thread.test.tsx` (the screen in expo-router's testing library:
composer send, Retry from the bubble, ✓ and ✓✓, "↓ 2 new" while scrolled up,
`scrollToOffset(0)` while pinned, older lines on reaching the top). The fake
daemon (`fake-daemon.ts`) pages by `before`/`limit` and has `addLines` and
`reply`.

### Attachments (`src/attach`)

app-design.md "Composer" and "Terminal" say what the user sees. Pieces:
`model.ts` (pure: the size cap from whoami's `attachment_max_mb`, HEIC
refusal, the body with paths under `ATTACHED_HEADER` and `splitBody` back,
`chatImagePath` for images the home serves), `pick.ts` (expo-image-picker
for Photo library and Camera, JPEG; expo-document-picker for Files),
`hooks.ts` (the composer's pending files), `AttachParts.tsx` (paperclip,
sheet, thumbnails, files in a bubble). `HomeClient.upload` posts the raw
file with XMLHttpRequest for progress (`xhrUpload`; tests pass a transport).
The outbox uploads a message's files before its `message-send`
(`HomeSync.drain`, `Outbox.uploaded`/`progress`); the terminal's paperclip
uploads to the pane and edits the input line (`attachToPane`). Tests:
`src/attach/attach.test.ts` (request shape, cap, body, outbox across a
dropped upload, a refusal and Retry, a conversation without a pane) and
`src/attach/screens.test.tsx` (composer and terminal with the pickers
mocked); the fake daemon has `upload`, `dropUploads`, `refuseUploads`,
`uploadRuns`, `attachmentMaxMb`. Shots 74-77 without a daemon:
`node apps/mobile/scripts/shoot-attachments.mjs` after `web:export` (picks
through Playwright's file chooser; the image is the app icon).

The pickers are native modules: an iPhone build after this change is a full
rebuild (`expo prebuild`), not a JS-only update.

## Inbox (`src/inbox`)

The Inbox tab (`app/(tabs)/index.tsx`) and the brief screen
(`app/brief/[id].tsx` → `src/inbox/BriefScreen.tsx`, `/brief/<id>?home=<home
id>`; `/?brief=<id>&home=<home id>` opens it too, as a chat thread's inline
brief card does) follow app-design, "Inbox":

- **Order and grouping** (`order.ts`): Needs you holds open briefs to the
  user that are not fyi, blocking first, then soon; within each, agents'
  briefs before daemon items, briefs marked for the desk last, oldest first.
  A plan with three or more open briefs stacks them under a collapsible head
  ("3 from WF Migration") at its most urgent brief's place. fyi briefs and
  the briefs that left the inbox (answered here or elsewhere, withdrawn,
  expired, dismissed: `departed` in the sync state, from the stream's
  `brief-*` hints) are under Updates. The Inbox tab's badge counts Needs you
  of every home, amber when one blocks (`useInboxBadge`). `/app/inbox`'s raw attention
  items show as read-only rows ("handle it on the computer").
- **Controls by kind** (`model.ts` `controlOf`, `AnswerControls.tsx`):
  choice (radio rows, `rec`, a note sent as `text` with the choice), free
  text, checklist (five inline, more in the brief screen), approval,
  merge, deploy and migration choices (the approving option asks "Approve
  deploy?" on a second tap; Decline goes at once), the daemon's land brief
  and release briefs (Not yet on the card; Review opens the brief screen,
  whose preview lists the repos with the SHAs the brief's action carries and
  a hold-to-confirm button: `{action: "land"}` / `{action: "push"}`; the
  daemon lands or pushes exactly what it previewed and refuses if a tip
  moved), Claude Code permission prompts (Allow once / Deny; Always allow
  only in the brief screen and only while whoami says
  `allow_terminal_input`), typed actions, OK for ack briefs. Credentials,
  login and html-block briefs say "Needs your computer" (At my desk later
  sets `needs_desk`). Answering needs the home live ("Reconnect to answer").
- **Body** (`BriefBody.tsx`): markdown (`components/Markdown.tsx`, a small
  renderer: headings, lists, code, quotes), images from
  `/briefs/<id>/images/<n>` (`n` is the block's index among all blocks;
  native `<Image>` sends the Bearer header, the web build fetches a blob with
  it), mermaid as its source in mono (the daemon renders nothing), diffs with
  add/del colours, tables; both scroll sideways inside their box.
- **Optimistic answers and refusals**: an answer goes into the outbox
  (`sync.answerBrief(id, answer, run, label)`); its card leaves the list at
  once and a toast says "Sent: Drop the cap" for 4 s. A refusal
  (`refusal()` turns the daemon's "rejected: …" / "not allowed from this
  device: …" into "Already answered on another device", "Withdrawn: the agent
  no longer needs an answer", "Needs the terminal", "The branches moved since
  this preview", …) brings the card back with the reason, or, when the brief
  closed meanwhile, leaves a notice row with OK (`sync.dropAnswer`).

- **Every home in one list** (`inboxItemsAcross` in order.ts, `useInboxItems`
  and `InboxAcross`): all paired homes' Needs-you briefs in one order
  (blocking first, oldest first; a plan's stack stays within its home). Each
  card sits in its own home's `ConnectionProvider`, so its status, whoami
  (Always allow) and answers are that home's; with several homes paired the
  card's meta line starts with the home's name. Toasts, refused notices,
  attention items and Updates are per home (Updates under a head per home).
- **Undo** (`ANSWER_HOLD` in undo.ts, 3 s): an answer waits in the outbox
  (`notBefore`) that long; the toast says "Sent: Drop the cap · <home>" with
  Undo (`sync.undoAnswer`, only while queued), then "Delivered". The card
  comes back on Undo and nothing reaches the daemon.
- **Swipes** (`components/SwipeRow.tsx`, PanResponder, so the web build swipes
  with touch or a mouse; VoiceOver gets them as accessibility actions): left
  = Dismiss (`brief-dismiss` through the outbox, held like an answer; the
  toast says "Dismissed: takes the default (Keep the cap)" when the brief has
  a `default_answer`, as the daemon then answers with it), right = Later (the
  brief leaves this phone's Inbox for an hour, `data.snoozed` in the home's
  cache; "Later: <title> · back in 1 h" with Undo). Neither for a blocking
  approval or a brief for the desk (`canSwipe`).
- **Full-screen image**: pinch zoom up to 5× (the iOS scroll view's own zoom,
  `maximumZoomScale`), a double tap back to fit, Close; a tap at fit closes.
- **Mermaid** stays its source, headed "Diagram (mermaid source; drawn on the
  computer's Sambl)": mermaid's own bundle is 3.5 MB minified, nine times the
  terminal page, so a local page for it would not stay small.

Tests: `src/inbox/across.test.tsx` (two homes on two fake daemons: one
order, home names on the cards, one badge, an answer through its own home
after the Undo window, Undo, swipe Dismiss and Later with its Undo),
`src/sync/outbox-hold.test.ts` (the hold, Undo, `brief-dismiss`, "Still
send?", the failure buzz), `src/inbox/order.test.ts` (order, grouping, Updates, badge),
`model.test.ts` (controls per kind, answers, permissions, previews,
refusal texts), `inbox.test.tsx` (cards and the brief screen against the
fake daemon: every answer kind as the `brief-answer` it sends, optimistic
removal, refusals rolling back, briefs leaving live, the image's token, the
held land and release confirm). Fixtures of every kind: `fixtures.ts`.

E2e: `node apps/mobile/scripts/verify-mobile-inbox-e2e.mjs` after
`web:export` (and `cargo build -p sambl-daemon`; needs `rustc` for its fake
agent, which must carry `sambl-test-fake-agent-marker:1` or the daemon's
test guard refuses to launch it and panics). Like the pairing e2e it runs its own test-mode daemon and pairs the
web build; then it raises briefs of every kind with `brief-create`, answers
them from the app and checks each answer in the journal (`answered_by:
device`). A real land brief comes from a plan whose one stage a fake worker
finishes (a commit in the attempt's worktree and `worker-done`); a real
release brief from `workspace-prod-set` and `release-propose-sha` against a
local bare `origin`. The refusal scenario freezes `/app/inbox` (Playwright
serves a body captured with the phone's token) so stale cards stay while the computer withdraws or answers
them. Two homes (i12, i13): a second isolated daemon (its own data dir,
ports and repo) pairs from the Homes sheet as "Localhost"; the merged Inbox
lists both homes' briefs, the Mac's blocking one first, each card headed by
its home, the badge counts both; an answer from a card shows Undo while held,
then reaches only its home's journal; Undo sends nothing; a one-finger swipe
(touch events through CDP) right is Later, left is Dismiss (`brief-dismiss`
in the second daemon's journal). Shots `20-`…`31-` and `40-`…`42-` go to `MOBILE_SHOTS_OUT`, else `VERIFY_OUT`, else
`docs/mobile/shots`.

## Plans, steps, agents and checks (`src/plans`)

What app-design.md "Plans", "Plan", "Step", "Agents list" and "Checks" ask:

- **Plans tab** (`app/(tabs)/plans.tsx`): every home's plans (`/app/plans`) by
  workspace, the home in the head when several are paired, an All / per-home
  chip row. In a workspace the plans that need the user come first, then
  failed, blocked, running, waiting, ready to land (ties keep the daemon's
  order). A row: status mark, title, the amber count (open briefs plus
  proposed steps), done/total and the Now line (`nowLine`: "Now: <step> ·
  <kind> · 12m", "Blocked: …", "Check failed: <command>", "Paused · next: …",
  "Ready to land", "No steps yet").
- **Plan** (`app/plan/[run].tsx`, `PlanScreen.tsx`): `/app/plans/<run>` as a
  view the engine keeps fresh while shown. Title with Chat (its
  orchestrator's conversation) and Pause/Resume (terminal input only); the
  status line and the step bar; Needs you (its briefs, opening the Inbox with
  `?brief=`); Now; Steps with status, progress, worker and what each waits for
  (`stepWaits`: a brief, its orchestrator, a stall, a check slot, a pause,
  another plan, an earlier step outside its parallel group); proposed steps
  with Accept and Reject; Checks; an Agents fold with terminal links; Land
  when its land brief is open (it opens that brief, whose preview and confirm
  the Inbox does).
- **Step** (`app/plan/[run]/step/[stage].tsx`): status, worker, attempt and
  time, what it waits for, Accept/Reject while proposed, Open terminal,
  Message the orchestrator (the chat opens with "About step N (<title>): " as
  its draft), its briefs, the spec folded after 12 lines, the newest
  attempt's outcome, its checks.
- **Check** (`app/check/[id].tsx`): found in its plan's view (`run`) or the
  check list. Status and duration (ticking while it runs), where it ran, each
  command with status and duration, the failing lines of `last_lines` on top
  (`checkTail`), then the tail. Cancel or Rerun with terminal input only.
- **Agents tab** (`app/(tabs)/agents.tsx`): segment Agents groups the live
  agents (`/app/agents`) by plan (orchestrator first), then Coordinators, then
  sessions; each row has its state (Waits on you with the brief, Working,
  Waiting, Sleeping, Idle) and a Terminal link (`/pane/<pane id>?home=`, the
  Live terminals stage's route), Sleep/Wake with terminal input. Segment
  Checks (`/app/checks` on every home): Running, Queued (waiting for a slot
  or the check host), Recent; the chip counts failed ones in red. A home
  whose daemon lacks `app-checks` (404) shows "Update Sambl on <home>".
- **Actions** (`allowed`): any paired phone accepts and rejects proposed
  steps and opens a land brief; Pause, check Cancel/Rerun and Sleep/Wake are
  terminal-level and show only with "Allow terminal input". They go out
  through `sync.run` (a fresh request id, only while live); a refusal stays
  next to its button; the change comes back on the stream.
- **Views in the engine** (`watchView`, `HomeData.views`): `plans/<run>` and
  `checks`, read while a screen shows them and refetched on hints that can
  change them (`viewChangedBy`: a plan's plans/inbox/agents hints, any plans
  hint for checks), cached with the home (the 12 newest besides those on
  screen), `missing` on a 404 with no retries per event.

- **Edit a proposed step** (Step screen, terminal input only): Edit opens a
  full-screen editor of the title and the spec; Save sends `plan-edit-stage`
  with both (so neither reverts), and the step shows them from the stream.
- **Kill** (Agents tab, terminal input only, `src/plans/AgentActions.tsx`):
  the first tap asks "Kill <agent>?", the second sends `agent-kill`.
- **Swipes**: a plan row right opens its chat, left pauses or resumes it
  (terminal input); an agent row right opens its terminal, left sleeps or
  wakes it (terminal input).

Not done from the design: the "Done and archived" fold (the reads leave
archived plans out), the Agents tab's red badge (it needs the checks read
while the tab is not shown), the check log beyond `last_lines` and following
it live, check-host schedule labels.

Tests: `src/plans/model.test.ts` (list grouping and order, plan and step
status mapping, Now lines, waits, check rows, failing lines, command rows,
check sections, agent groups, allowed actions and their commands),
`src/sync/plan-sync.test.ts` (views on the fake daemon: loaded while watched,
refetched on their own hints only, cached for a cold start, 404 as missing,
plan actions once under a request id), `src/plans/screens.test.tsx` (the
plan, step and check screens: Accept and Reject from a row and a refusal
shown, Pause only with terminal input, Land, the spec fold, Rerun). The fake
daemon has `planDetails`, `checks` and `onCommand`.

## New plan and finding agents (`src/plans/create.ts`, `src/terminal/recent.ts`)

- **New plan** (`+ New plan` on the Plans tab, `app/new-plan.tsx`, a modal;
  `NewPlanScreen.tsx`): home chips (several homes), workspace chips (the
  home's workspaces from `/app/plans`, the one of its newest plan first and
  picked), Plan or Session, a title, the request (multi-line, autocorrect and
  dictation on, a counter near the daemon's 4000-character limit), Start now
  or Create only. A session has its agent CLI (Claude Code or omp) and starts
  in a worktree. The workspace's folder is read from the detail of one of its
  plans (`/app/plans/<run>`, `run.root`, watched while the sheet is open), so
  it works with any daemon that has the app API.
- **What Create sends** (`createCommand`, `followUp`), as `sambl plan
  create` + `sambl plan start` do: `run-create {name, root}`, whose answer is
  `{run_id}`, then `run-start {run_id, request}`; Create only sends
  `run-set-notes` with the request instead (the start notice tells the
  orchestrator to plan from the title, the notes and the request). A session
  is one `session-create {root, title, agent_cli, mode: worktree}`. The
  workspace's slider defaults are not applied (the app cannot read them):
  the daemon's defaults, as with `sambl plan create`. Afterwards the app
  replaces the sheet with the plan and pushes its chat on top (a started
  plan), or opens the plan (Create only) or the session's chat. A refused
  start leaves the plan made: the sheet says "Created, but not started: …"
  and offers Open the plan.
- **Permission**: all of these are terminal-level on the daemon
  (`remote::access`, docs/remote-access.md). Without "Allow terminal input"
  the sheet says which switch to turn on and Create stays off. The sheet asks
  whoami again when it opens (`HomeSync.refreshWhoami`), so a switch turned
  on just now counts; so do the plan screen (Start, Pause) and the Agents tab
  each time it shows (Wake, Sleep, Kill).
- **Start** on the plan screen (terminal input): a plan that is not a
  session, not paused, done or archived and has no orchestrator agent shows
  Start (`run-start` without a request). Pause/Resume was there already.
- **Agents search** (`searchAgents`): every word of the query in the plan
  title, the pane title (a worker's is "worker · <step title>", an
  orchestrator's names its CLI), the role, the CLI (`AppAgentCard.cli`, the
  pane's binary name, new in this stage, optional) or the home; case and
  accents ignored. Groups keep their order.
- **Recent terminals** (`src/terminal/recent.ts`): every terminal screen
  that opens records `{home, pane, at}` (12 kept, AsyncStorage key
  `sambl.recent-terminals.v1`); the Agents tab shows those whose agent is
  still live, newest first, as one-tap cards above the list (hidden while
  searching).
- **One tap to a terminal**: chat (header Terminal, line menu), plan (header
  Terminal: its orchestrator), step (Open terminal), brief (Terminal › under
  its meta line: the brief's pane, else its asking agent's), agent rows.
- **Sleeping agents**: a sleeping pane has no agent, so `/app/agents` used
  to leave it out. It now lists sleeping panes after the live agents
  (`sleeping: true`, the pane id as `agent_id`, optional fields only, so
  older apps and the web phone client are unaffected). Their rows say
  "Asleep: Wake it, or send it a chat message" (the daemon wakes a sleeping
  pane for a message), offer Wake with terminal input and no Kill; their
  terminal screen says the agent is asleep, with Wake, instead of a feed.
  When the daemon refuses Wake because the pane has no conversation to resume
  (`cannotResume`), the row and the screen offer New conversation
  (`pane-wake` with `fresh`), as `sambl pane wake --fresh` does.

Tests: `src/plans/create.test.ts` (workspaces newest first, why Create is
off, the commands, when Start shows, the search, the sleeping line, recent
terminals kept and shown), `src/plans/new-plan.test.tsx` (the sheet on fake
daemons: create and start with the request, create only with notes, a
session, no terminal input, a refused start, another home; the plan screen's
Start and orchestrator terminal link). Daemon:
`remote::tests::a_device_creates_and_starts_plans_only_with_terminal_input`,
`app_api::tests::an_agent_card_names_its_cli_never_the_folder_of_its_binary`,
`http::app_api_tests::a_sleeping_pane_keeps_a_card_and_cards_name_their_cli`;
`src/terminal/screen.test.tsx` (a sleeping pane's screen and Wake).
E2e: `a1` and `n1` in `verify-mobile-web-e2e.mjs` (shots `60-` to `65-`).

## Terminals (`src/terminal`)

`/pane/<pane id>?home=<home id>` (`app/pane/[id].tsx`, deep link
`sambl://<home>/pane/<pane id>`) shows the agent in that pane (from
`/app/agents`). Agent rows and plan steps link there (`paneHref`, Plans
stage); a chat thread's header has a Terminal link when its agent is live.

- **Rendering** (ADR-010 section 6): xterm.js in `react-native-webview` 14
  (`TerminalView.tsx`), in a sandboxed `srcdoc` iframe on the web build
  (`TerminalView.web.tsx`), so the e2e shoots the same page. The page is one
  HTML string, `src/terminal/page-html.generated.js`, which
  `scripts/gen-terminal-page.mjs` builds from `@xterm/xterm` (a dev
  dependency pinned to the version `packages/ui` pins; the script fails on a
  mismatch) and `page-runtime.ts` (transpiled on its own, so it imports types
  only). It is not committed; `page-html.generated.d.ts` is. No install hook
  builds it: `start`, `web`, `web:export`, `gen:terminal` and
  `mac-ios-build.mjs` run the script themselves. The page has a
  CSP of `default-src 'none'`, `originWhitelist` and
  `onShouldStartLoadWithRequest` allow only `about:` and nothing is injected:
  no daemon URL, no token.
- **Size**: the pane at the PTY's own size, `cols`/`rows` of its
  `/app/agents` card (`pane.restart`, updated by `pane-resized`, so a desktop
  resize refetches the card and the page redraws at the new size; 120×40 for
  an older daemon). The page scales it to the screen width
  (`terminalScale`, never above 1), two fingers pinch up to 3× the real
  size, a double tap goes back to fit. Nothing in the app sends
  `session-resize`.
- **Output** (`feed.ts`): one `session-tail` of up to 256 KiB, then the bytes
  after its cursor pushed on the home's slim `/stream`:
  `HomeSync.subscribePane` adds `pane=<key>.<cursor>.<agent id>` and reopens
  the stream quietly (the status stays live). Each subscription's cursor
  follows its `output` frames, so every reconnect (a drop, the background, a
  daemon restart) asks for exactly what the terminal has not shown. Only
  lost bytes replace the screen (`truncated`: the ring rotated past the
  cursor, or a restarted daemon's new ring). A burst of more than the ring's
  256 KiB between two stream frames does that too (the e2e's 5000 lines:
  one reset, then the newest 256 KiB). A chunk that does not start at the
  cursor ends the subscription; one tail from the cursor catches up.
- **Bridge** (`bridge.ts`, `protocol.ts`, `page-runtime.ts`): JSON strings.
  The app sends `init` (size, font, theme, follow), `write` (coalesced to
  one per animation frame, at most 256 KiB not yet parsed by xterm: the page
  acks each parsed write, the rest waits joined), `size`, `follow`,
  `bottom`. A reset goes in-band (RIS, `ESC c`) so writes still queued in
  xterm do not land on the replay. The page sends `ready`, `ack`, `scroll`
  (at the bottom or not; Follow turns off when the user scrolls up). A
  reloaded page (iOS killed its process) says `ready` again and the feed
  replays.
- **Typing** (`keys.ts`): only when `whoami` says `allow_terminal_input`
  (asked again when the screen opens). The input bar sends the line for the
  daemon to type plus Enter (`session-send`, `raw: false`; an empty bar sends
  Enter); the key row (⏎ Esc ^C Tab ↑ ↓ ← → y n) sends raw bytes, one request
  at a time, keys tapped meanwhile joined whole. Ctrl+C asks "Interrupt the
  agent?" once per minute. The field has no capitals, corrections or smart
  punctuation (`ascii-capable` keyboard on iOS), Return sends and keeps the
  keyboard up, and taps on keys keep it up too. Without input: a read-only
  line.
- **Copy** (header): the page answers a `copy` message with xterm's
  selection, or the lines in view without one (`copyText` in
  page-runtime.ts); the app puts it on the clipboard and says "Copied the
  selection" / "Copied the 24 lines in view". Touch selection inside xterm
  is still xterm's own (little on iOS), so the lines in view are the usual
  case: scroll to them first.
- **Frame times**: while output arrives the page records the gaps between
  animation frames (`window.__samblTerm.stats()`: p50, p95, max, frames over
  50 ms, writes, bytes, resets).

Tests: `pnpm --dir apps/mobile exec jest src/terminal` (`feed.test.ts`:
tail, stream by cursor, drop, background, ring rotation, another ring,
divergence, retry, prune, on `HomeSync` and the fake daemon's rings
(`FakeDaemon.output`, `session-tail`, `pane=` frames); `keys.test.ts`: key
bytes, line commands, queue order, Ctrl+C rule; `bridge.test.ts`: both sides
of the bridge with a fake xterm, coalescing, flow control, resets, Follow,
size, scale; `screen.test.tsx`: read only, keys, confirm, input bar). Jest
mocks the WebView and the generated page (`jest.setup.js`).

E2e: `node apps/mobile/scripts/verify-mobile-terminal-e2e.mjs` after
`web:export` and `cargo build -p sambl-daemon`. Its own test-mode daemon,
the test-fakes fake agent as a plan's orchestrator (the marker
`sambl-fake-keys.txt`, committed in the scratch repo, makes the fake name
the keys it gets and print `burst <n>` coloured lines as fast as it can). It
opens the terminal from the Agents tab, the plan screen's Agents fold and
the chat thread, checks read only, allows terminal
input with `remote-device-set`, types a line, every key of the key row and a
5000-line burst (frame times printed; p95 must stay within 50 ms), scrolls up
and jumps back, cuts the network and pauses the engine while the agent writes
(no new tail, no reset after), pinches with two-finger touch events in the
page, checks that Copy puts the lines in view on the clipboard (`t2b`,
clipboard permission granted to the page) and that the PTY size never changed
(12 checks). Shots
`50-`…`56-`.

## Notifications (`src/notify`)

On the free path the app has no push (ADR-010, section 5): Web Push from the
web app, an in-app banner and the Inbox badge while the app is open, and the
web app's "Open in the app" link, which also links the two so the phone is not
notified twice. docs/mobile/notifications.md has the whole path, the evidence
on Web Push taps, why there are no local notifications, and the tests.

- `links.ts`: the home a brief link names (`home`, else `origin`), and the
  `web_device` filter. `app/brief/[id].tsx` stores the link on the home
  (`HomesStore.setWebDevice`).
- `presence.ts`: `push-presence` with `web_device_id` to linked homes while in
  front, started in `app/_layout.tsx`.
- `arrivals.ts`, `BriefBanner.tsx`: what arrived since the last look, and the
  banner over every screen.
- `SettingsScreen.tsx` (`/settings`, from Homes, Notifications): how
  notifications reach this phone, Web app (opens it) and Unlink per home.

## iOS builds, the simulator smoke run and the walk-through

Builds run on the Mac mini over ssh (ADR-010 section 3); the user's install
steps are in [install.md](install.md).

| What | Command (repo root, PC) |
| --- | --- |
| Simulator build (no Apple ID) | `node apps/mobile/scripts/mac-ios-build.mjs --simulator` (also as `sambl check run --where local --commands ...`) |
| Simulator smoke run | `node apps/mobile/scripts/verify-ios-simulator-smoke.mjs` (builds HEAD if no kept build; shots `docs/mobile/shots/ios-simulator`) |
| iPhone build and install | `node apps/mobile/scripts/mac-ios-build.mjs --device --install` (or double-click `apps\mobile\scripts\reinstall-iphone.cmd`; runs in a Terminal window on the Mac, the user approves first) |
| Whole-app walk-through | `node apps/mobile/scripts/verify-mobile-walkthrough.mjs` after `web:export` (the three web e2e scripts, then a shot of every screen) |

- Only the committed `HEAD` is built (`git archive`): commit first.
- The smoke run pairs the simulator with an isolated sambld on the PC through
  an `ssh -R` tunnel to the Mac's loopback (the app may use plain http to
  127.0.0.1, `NSAllowsLocalNetworking`), then opens each tab, a plan and a
  brief by `sambl:///` deep links and shoots them with `simctl io`. Its
  simulator is created for the run and deleted after. `simctl openurl` of a
  custom scheme asks "Open in Sambl?" and waits; the script approves the
  scheme first (`simctl spawn <udid> defaults write
  com.apple.launchservices.schemeapproval
  'com.apple.CoreSimulator.CoreSimulatorBridge-->sambl' -string dev.sambl.app`
  after boot).
- Simulator builds are signed ad hoc (`CODE_SIGN_IDENTITY=-`, no account).
  Unsigned (`CODE_SIGNING_ALLOWED=NO`) the app has no entitlements, the
  keychain refuses expo-secure-store ("A required entitlement is not
  present") and pairing fails after the daemon has listed the device.
- Each build checks that the generated App Store icon has no alpha channel
  (`sips -g hasAlpha`); `expo prebuild` flattens `assets/icon.png`.
- Device builds need the login keychain for codesign, which ssh sessions see
  locked (`errSecInternalComponent`), so they run in a Terminal window of the
  user logged in at the Mac.
