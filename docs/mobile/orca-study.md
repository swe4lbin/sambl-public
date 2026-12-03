# Orca study: what the Sambl iPhone app takes from it

Research for run-350916 (Sambl iOS app), 2026-11-30. Sources are linked
inline; the identification, the licence, the stack versions and the pairing
and notification facts were checked a second time on 2026-11-30. Nothing in this repo is copied from Orca: no code, name, logo, icons
or screenshots. The design that follows from this study is
[app-design.md](app-design.md).

## Which Orca

The request said "Orca (getorca)". Taken literally, "getorca" points to a
different product, so the name was checked before relying on anything else
(all checked 2026-11-30):

| Name | What it is |
| --- | --- |
| getorca.app | A parked domain (redirects to a GoDaddy parking page). No product. |
| getorca.com | "Orca, the Marine CoPilot". Its iOS app is "Orca: Boat GPS, Charts, Routes" by Orca Technologies AS (<https://apps.apple.com/app/id1514423198>), a boat chartplotter. This is the only iOS app getorca leads to, and it has nothing to do with agents. |
| getorca.ai | "Swiss Knife for B2B Customer Support". Unrelated. |
| **orca.dev** (formerly onorca.dev) | **Orca by Stably AI**: a desktop "agent development environment" for parallel coding agents, with an iOS and Android companion app. **This is the one meant.** |

An App Store search for "orca" (top 50, US store) has exactly one app about
coding agents, Orca IDE, and its listed website is onorca.dev. A search for
"getorca" returns no agent app. So "getorca" in the request is a slip for
Orca IDE, and the match is certain for three reasons. Sambl's own October mockups
(docs/mockups/v3-orca, v3.1-orca) were modelled on "the onorca.dev language"
and on "the Orca companion-app look". www.onorca.dev now redirects (307) to
<https://orca.dev>, and the request is about a phone app for managing agents,
which is what Orca IDE is. The App Store listing is "Orca IDE – Manage Coding Agents
Remotely", <https://apps.apple.com/us/app/orca-ide/id6766130217>.

## What it is

- **Product.** A free, open-source desktop app (Electron; macOS, Windows,
  Linux). It runs Claude Code, Codex, Gemini, Cursor CLI and other agents side
  by side, each in its own git worktree, with tabs, a worktree tree and a
  status bar (<https://orca.dev>).
- **Maker.** Lovecast Inc., doing business as Stably AI
  (<https://orca.dev/privacy>). The App Store lists the seller as Lovecast LLC.
- **Phone app.** Free, no in-app purchases, iOS/iPadOS 16.4+. Version 0.0.71
  came out 2026-11-26. The docs still call it beta. There is also an Android
  app.
- **Relay.** The phone reaches the desktop in one of two ways:
  - directly, over the LAN or Tailscale, to a WebSocket RPC server on the
    desktop (port 6768 by default, `ws://` or `wss://`);
  - through the hosted "Orca Relay", outbound WSS only. This needs an Orca
    sign-in. A self-hosted relay is possible.

  The Terms say "Access to company-operated hosted services is separate from
  the license to copy, modify or run the software" (<https://orca.dev/terms>).

Sources for the phone app: the repo's
[mobile docs](https://raw.githubusercontent.com/stablyai/orca/main/docs/site/content/docs/mobile.mdx)
and the App Store listing and version history.

## Licence verdict

- **Licence: MIT.** The repo is <https://github.com/stablyai/orca>, and the
  phone app lives in `mobile/` of the same repo. The licence file is
  <https://github.com/stablyai/orca/blob/main/LICENSE>, "Copyright (c) 2026
  Lovecast Inc." (read 2026-11-30). Key clause:

  > Permission is hereby granted, free of charge, to any person obtaining a
  > copy of this software and associated documentation files (the "Software"),
  > to deal in the Software without restriction, including without limitation
  > the rights to use, copy, modify, merge, publish, distribute, sublicense,
  > and/or sell copies of the Software [...] subject to the following
  > conditions: The above copyright notice and this permission notice shall be
  > included in all copies or substantial portions of the Software.

- **Within the repo.** `mobile/` has no licence file of its own, and its
  `package.json` has no `license` field (it is `"private"`). So the root MIT
  licence covers it. The Terms confirm it: "The Orca application is made
  available under the MIT License" (<https://orca.dev/terms>).

- **May we reuse code?** Yes, under MIT.
  - **Condition:** keep the copyright notice and the MIT text with every copied
    file or substantial portion. In practice: a header naming the source file
    and commit in each copied file, plus the notice in a
    `THIRD_PARTY_NOTICES.md` (or `apps/mobile/LICENSES/orca-MIT.txt`).
  - **Licence fit:** MIT is compatible with Sambl's MIT/Apache-2.0 public
    export.
  - **Before copying:** check each third-party dependency or patch the file
    pulls in, because those keep their own licences.
  - **Leak gate:** the public export's leak gate (kn-328831) must still pass.
    The MIT notice holds no private data.
- **What MIT does not cover.**
  - **The name and the branding.** No trademark licence is granted, and the
    repo has no trademark policy. Never use the "Orca" name, logo, icons,
    screenshots or other visual assets (the plan notes say the same).
  - **The hosted relay.** Orca Relay and its accounts are a service under the
    Terms, not part of the licence. Sambl must not use it.
- **Recommendation.** Copy behaviour and design ideas, not code, unless a
  small, self-contained piece saves real work. Candidates: the terminal-in-a-
  WebView bridge, or a dictation helper. In that case copy it with the notice
  above and record it in the PR.

  Most of Orca's code assumes its own RPC protocol, relay and encryption.
  Sambl's protocol is different: `/snapshot`, `/stream` and `/cmd` with
  device tokens over Tailscale HTTPS. So little would carry over unchanged.

## Tech stack (public)

These are the pieces relevant to `docs/adr/010-ios-app-stack.md`. Sources:
`mobile/package.json` (<https://github.com/stablyai/orca/blob/main/mobile/package.json>)
and `mobile/README.md`.

Versions as of `main` on 2026-11-30.

- **App framework:** React Native 0.88.1 with Expo ~58.0 and `expo-router`
  58, using
  file routes such as `app/h/[hostId]/session/[worktreeId].tsx`. Animation is
  Reanimated 4. There is also a web build (react-native-web). Packages are
  managed with pnpm.
- **Terminal:** xterm.js (`@xterm/xterm` 6.1 beta) with the WebGL renderer,
  inside `react-native-webview` 14. Sambl's desktop already uses xterm, so the same
  approach would let the app share the terminal model.
- **Native features:**
  - expo-notifications for push;
  - expo-camera to scan the QR code;
  - expo-secure-store to keep keys;
  - expo-haptics;
  - image and document pickers for attachments;
  - expo-task-manager for background work.
- **Encryption:** `react-native-libsodium` and tweetnacl give end-to-end encryption through
  the relay. Pairing exchanges a one-time key pair via the QR code.

  Sambl does not need this layer. Tailscale encrypts the traffic, and the
  daemon checks a per-device token.
- **Live UI bundles:** the desktop can push an updated phone UI bundle to the
  phone, checked against manifest hashes.

## How the phone app works (observed behaviour)

The details below come from these sources:

- the App Store version history (0.0.40 to 0.0.71);
- the repo docs `docs/site/content/docs/mobile.mdx` and
  `agents/native-chat.mdx`;
- App Store reviews.

No screenshots were copied.

### Navigation

- **Hosts first.** Paired computers are cards with a ⋯ menu (Edit, Connect,
  Remove). Editing the address does not re-pair.
- **Home tabs:** Feed, Usage, Automations, Settings (0.0.63). Since 0.0.62
  the Feed puts "work that needs your attention first".
- **Agents tab.** It lists every agent across every desktop, with Mark read
  and Clear (0.0.65).
- **Needs you.** One place gathers tool approvals, access requests and
  sign-ins (0.0.69).
- **A worktree's screens:** session, files, source control, PR, review,
  history, tasks, MCP, accounts. The worktree list merges all hosts and marks
  each worktree as working, done or waiting on input.

### Chat

- **Two views.** Each agent session opens as a native chat view or as the raw
  terminal. The device's default is the terminal; a long-press on the tab
  switches.
- **Composer:**
  - `@` file mentions and agent-aware `/` commands;
  - a row of pills for the model and options;
  - photo and file attachments, shown as removable thumbnails.
- **Dictation** happens on the phone, with the desktop as a fallback. It
  shows live words, a level meter and a timer, gives haptic feedback, and stops
  after a minute of silence.
- **Delivery:**
  - Messages queued while the agent works can be edited and reordered.
  - A failed send says "Not sent" and puts the text back into the draft.
  - Messages written while the desktop is offline go out on reconnect.
- **Turn control.** A reply can be rewound, forked, or continued after a stop.
  The agent's plan stays pinned above the composer, with a ring for how much
  context is used. Mermaid, math and task lists render.
- **Coordinator.** A coordinator's workers and the messages between agents
  show as cards in the coordinator's chat. Workers' permission prompts can be
  answered there (0.0.61, 0.0.69). Questions an agent asks the user
  (AskUserQuestion) render as an answer card with Submit.
- **Weak spots** (from reviews):
  - Reasoning and answers can show above the user's own message.
  - Collapsing a reply can pop up raw JSON.
  - "Mobile App feels like second thought."

### Agents' output and terminals

- **Live mirror** of the desktop terminal, with a key row: Tab, Shift+Tab,
  Ctrl, Alt.
- **Live mode** sends each keystroke straight to the terminal.
- **Reading:** pinch to zoom the text from 50 to 200 %, autocorrect off by
  default, long-press to select.
- **Fast switching.** Switching between terminals does not rebuild them.
- **Review and git:** diffs with GitHub review threads, line comments and
  merge-blocker highlights; stage, commit and resolve conflicts from the phone.

### Notifications

- **When it pushes:** the mobile docs name one trigger, "when an agent
  finishes" (the version history: "when Claude finishes thinking"). The
  website promises to "get pinged when an agent needs you"
  (<https://orca.dev>), and the docs offer a short reply "when an agent is
  waiting on input". Tapping a notification opens that agent.
- **Badge:** the app icon counts unread workspaces.
- **Clock warning:** the app warns when a wrong computer clock blocks push.
- **Not found:** action buttons on notifications, grouping rules and Live
  Activities. None is documented, and a code search of the repo for
  `categoryIdentifier` (how iOS action buttons are declared) found nothing.
  So Orca most likely has no notification actions; Sambl's design for them
  comes from the comparable apps and the daemon's own Web Push rules.

### Pairing and connection

- **Pairing:** paste the code or follow a deep link from the desktop (both in
  the mobile docs), or scan a QR code (the docs do not mention it, but the
  app has a camera scanner, `mobile/app/pair-scan.tsx`). A mobile pairing
  offer lasts 10 minutes; a paired phone stays allowed until revoked. Several computers can be paired, and New
  Workspace asks which computer to use. Revoking happens on the desktop.
- **Connection banner.** It says why the app cannot connect: going through the
  relay, the computer is offline, or a sign-in is needed. It offers Retry and
  Re-pair (0.0.71). A dead connection is detected within seconds.
- **Version mismatch.** A protocol version mismatch blocks that host with "update
  Orca on the computer"; the other hosts keep working.
- **During a reconnect,** drafts survive and the transcript stays on screen.
- **Known bugs:** relay issues are open, for example a 4409 WRONG_CELL error
  (<https://github.com/stablyai/orca/issues/48050>) and no recovery after a
  short failure (<https://github.com/stablyai/orca/issues/10273>).

### What makes it feel fast

- It "opens on your last screens and refreshes them in the background"
  (0.0.65): Home, chats, tasks and files show at once from the cache.
- Terminals stay alive when the user switches between them.
- "Lighter data transfers": less is sent per update.
- It is a native shell (React Native) with haptics and native lists. The
  terminal alone is a web view.
- Reviewers praise "auto reconnects, fast and easy setup, no crashes, voice".

## Comparable apps

Checked to cover what Orca does not show, such as notification actions:

| App | Licence | Relevant to Sambl |
| --- | --- | --- |
| Happy (<https://github.com/slopus/happy>) | MIT (<https://github.com/slopus/happy/blob/main/LICENSE>) | Wraps `claude`. QR pairing with end-to-end encryption. Pushes when an agent needs permission or is done. Approve or deny on the phone. Coloured diffs, photo attachments, realtime voice (a paid add-on). |
| Paseo (<https://github.com/getpaseo/paseo>) | Apache-2.0, with a note that third-party parts keep their own licences (<https://github.com/getpaseo/paseo/blob/main/LICENSE>) | A daemon on the computer and a WebSocket client, like Sambl. Optional encrypted relay. Expo app with parity with the desktop; local voice. |
| Omnara (<https://github.com/omnara-ai/omnara>) | Apache-2.0 (repo now a managed platform) | Diff review, one-tap approval from a push, two-way voice. |
| Claude Code Remote Control in the Claude app (<https://code.claude.com/docs/en/remote-control>) | Proprietary | The real permission dialog is forwarded to the phone. Push settings "when actions required" and "when Claude decides". Mode switch (manual, accept edits, plan). |
| Blink Shell (<https://github.com/blinksh/blink>) | GPL-3.0 | The reference for a usable terminal on an iPhone: key row, gestures, hardware keyboard. GPL, so no code reuse. |

## What to copy

1. **Needs you first, across every computer.** Orca moved to this layout in
   0.0.62 and 0.0.69. It matches Sambl's Inbox and the "blocking first" rule.
   It also confirms Sambl's choice to make Inbox the default tab.
2. **One list across homes, with a host label and a host filter.** Orca merges
   worktrees across all hosts. Sambl merges plans, agents and briefs across the
   PC and the Mac.
3. **Open on the last screens, refresh in the background.** Cache every home's
   snapshot and draw it in the first frame.
4. **Connection banner that names the cause and the fix:** Retry, Re-pair,
   "update Sambl on Windows PC". Detect a dead connection fast. Keep the
   transcript and the drafts.
5. **Per-host version check.** Disable only the features an older daemon lacks,
   not the whole app.
6. **Chat delivery states, including a not-sent state that hands the text
   back.** A local outbox for messages written offline.
7. **Agents' questions and workers' permission prompts as cards in the
   Coordinator or orchestrator chat.** Sambl already has the brief model; show
   a brief inline in the conversation that raised it.
8. **Terminal ergonomics:**
   - a key row with Ctrl and Esc;
   - pinch zoom with a stored text size;
   - autocorrect off;
   - long-press select;
   - terminals kept alive between switches;
   - an explicit Live keys mode for raw keystrokes (Sambl gates it behind
     "Allow terminal input").
9. **Dictation in the composer, plus removable attachment thumbnails.**
10. **Chat or terminal, per agent.** Sambl's Agents screen shows the Latest reply
    panel above the terminal (run-200960). Orca's per-session choice shows
    that both views are needed.

## What not to copy

1. **Any Orca asset or name.** That means its logo, icons, screenshots, colours
   taken from its brand, and the name "Orca". Sambl uses its own Segmented-S
   mark and the v6 tokens.
2. **The hosted relay, accounts and app-level end-to-end encryption.** Sambl
   stays on the user's own tailnet with device tokens. Adding a relay would add
   an account, a server and a new attack surface for no gain here.
3. **Phone-side git:** staging, committing and resolving conflicts on a phone.
   Sambl's model is that agents do the work and the user decides. Land and
   Release go through a preview and a confirm.
4. **Pushing UI bundles from the desktop to the phone at run time.** App Store
   rules and the review risk say no; ship updates through the store or
   TestFlight.
5. **Too many screens per worktree:** files, MCP, accounts, usage, automations.
   Sambl keeps four tabs. Settings, knowledge and remote access stay on the
   desktop.
6. **Rewind and fork of agent turns.** Sambl journals turns but does not own
   the agents' history; there is nothing to rewind safely.
7. **Its known weak spots.** Replies must never show above the user's own
   message. A fold must never reveal raw JSON. On iPad, hardware keys must work
   (Esc, modifiers).

## Notes from Sambl's own earlier work

- **docs/mockups/v3-orca and v3.1-orca** (desktop, October 2026) already took
  the Orca look onto the desktop: near-black neutrals, hairlines, an IDE tree
  with one row per agent, a thin status bar, colour only as small marks.

  Their phone screen (06-phone-briefs) had:
  - a host row naming the computer and its connection;
  - Needs you / Updates segments;
  - short brief titles with big choices and details on demand;
  - outlined choices with a star for the recommendation;
  - a white Send button;
  - an undo toast.

  v6 kept this language and made it calmer.
- **The v6 language** (`packages/ui/src/tokens.css`, `app.css`,
  `docs/mockups/v6`):
  - near-monochrome greys and hairlines;
  - amber only for needs you, muted red only for failed;
  - one desaturated accent for focus;
  - weights 400 and 500, with 600 only for titles;
  - flat rows and 4-6 px corners.
- **The web phone client** (docs/remote-access.md, "The phone app";
  `packages/ui/src/PhoneApp.tsx`) already has:
  - the four tabs (Briefs, Plans, Agents, Chat);
  - the Coordinator chat;
  - a read-only terminal with Follow and pinch zoom, and an input bar behind
    "Allow terminal input";
  - Web Push with per-plan grouping, a 3 s grace and quiet hours;
  - the offline and reconnecting header;
  - re-pairing when the token is refused.
- **run-200960** (branch `sambl/plan/6074148603/run-200960`, not landed) made
  Chat a messenger:
  - a conversation list with unread marks;
  - bubbles, with long replies folded at 700 characters or 14 lines;
  - a "working…" row while the agent's turn runs;
  - the user's lines shown at once until the daemon's copy arrives, and a
    failed send not shown as working;
  - 16 px inputs so iOS does not zoom;
  - a layout that follows `visualViewport` so the composer sits on the
    keyboard;
  - the agent screen's Latest reply panel above the terminal.

  The native app keeps all of these behaviours.
