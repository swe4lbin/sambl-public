# ADR-010: iOS app stack: Expo, builds, installing on the phone, push

Status: proposed (plan run-350916, stage "ADR-010"). The user chose the
free path (dec-357770): a free Apple ID build, Web Push from the web app,
APNs once they join the paid program (section 5, "Decided"). The rest of
"What the user decides" stays open.
Date: 2026-11-30
Builds on: the app design (`docs/mobile/app-design.md`), the Orca study
(`docs/mobile/orca-study.md`), remote access (`docs/remote-access.md`), the
wire schema (`packages/wire/schema`), the check host (ADR-007, section 10 for
the Mac) and two homes (ADR-009, on the unlanded plan run-332906; 009 is
taken by it, so this is 010).

## Context

Plan run-350916 builds a native iPhone client for Sambl in TypeScript: chat,
inbox, plans, agents with live terminals, several homes, and notifications
(the design is in `docs/mobile/app-design.md`). The web phone client
(`packages/ui` `PhoneApp.tsx`) stays. This ADR decides how the app is built
and how it reaches the phone, under these constraints:

- **Development is on Windows.** Agents and the desktop run on the PC. No
  iOS Simulator runs there; every check a worker runs must work on Windows.
- **There is one Mac.** The Mac mini (Apple M4, 16 GB, read-only probe on
  2026-11-30: macOS 27.2.1, Xcode 27.2, iOS 27.2 and 18.3 simulator runtimes
  installed, 73 GiB free) is reachable over ssh. It is not this workspace's
  check host: the machine's check host is a Linux box, and the sambl
  workspace has the check host turned off (`sambl workspace check-host`:
  "every check runs on this PC"). ADR-009 (unlanded) makes the Mac a second
  home with its own daemon.
- **No accounts and no money without the user.** Creating or signing in to
  an Apple ID, Expo or App Store Connect account, paying for the Apple
  Developer Program or a build service, handling signing keys and publishing
  are the user's decisions (plan notes). This ADR marks every option that
  needs one.
- **The daemon's remote listener already serves a native client** (checked
  in `packages/daemon/src/http.rs` on 2026-11-30):
  - a request without an `Origin` header passes; only a present, foreign
    `Origin` gets 403;
  - on the remote listener, `Host` and `Origin` may name the public host,
    the listen IP or any loopback host on any port (`RemoteEndpoint::
    host_allowed`, `origin_allowed`); CORS answers echo the allowed origin
    and allow the `Authorization` header;
  - the device token comes from `Authorization: Bearer` or the
    `sambl_device` cookie (`device_token`). Unlike the loopback listener,
    the remote listener does not read a `token=` query parameter, so a
    plain `EventSource` (no headers) cannot open `/stream` with a token;
  - `POST /pair {code, name}` answers `{device_id, token}` in the body, as
    well as setting the cookie.

## Decision

1. **Stack: React Native with Expo SDK 58, managed workflow, Expo Router,
   TypeScript, in `apps/mobile`** with its own pnpm lockfile. No hand-written
   native code at first; native config comes from `app.config.ts` and config
   plugins through `expo prebuild`.
2. **Develop and test on Windows** with `jest-expo` and React Native Testing
   Library, `tsc` and oxlint. Screenshot e2e runs the Expo web build
   (react-native-web) in Playwright against an isolated daemon's remote
   listener.
3. **Builds:** the daily path is a local build on the Mac mini, driven from a
   local `sambl check run` that ships the commit over ssh and runs `expo
   prebuild` and `xcodebuild` there. Simulator builds need no Apple account;
   device builds need the user's signing choice. Expo Go is an optional quick
   look and needs an Expo account. EAS cloud builds are not used.
4. **Installing:** start with a free Apple ID (Personal Team) build from the
   Mac: no cost, re-installed every 7 days, no push. Move to the paid Apple
   Developer Program (99 USD a year) when the app is the user's daily
   remote. Then the user can install development builds for a year or use
   TestFlight (90 days per build).
5. **Push:** the target is **APNs sent directly by each home's daemon** with
   the user's token-signing key (`.p8`), once the user has the paid program.
   Until then, and for the web client always, the existing **Web Push PWA**
   is the notification path; the app adds in-app banners while it is open.
   No Expo push service and no third-party push app.
6. **Terminal:** xterm.js, the version `packages/ui` pins, in
   `react-native-webview`, as a local page with no network access. The app
   owns the stream and passes bytes in. No native renderer.
7. **Auth:** per home, the device token in SecureStore
   (`AFTER_FIRST_UNLOCK_THIS_DEVICE_ONLY`), sent as `Authorization: Bearer`
   on every request, `/stream` included (streaming `fetch`, not
   `EventSource`). No cookie.
8. **Wire types** are generated into `apps/mobile/src/wire` from
   `packages/wire/schema` by `apps/mobile/scripts/gen-wire.mjs`, with the
   generator version `packages/ui` pins. A drift check fails on a stale copy.
9. **Commands:** `pnpm --dir apps/mobile` `typecheck`, `lint`, `test`,
   `gen:wire`; an e2e script for the web build; a Mac build script. They join
   the workspace test commands (plan-scoped until the plan lands), so `sambl
   check` and Verify plan run them.

The sections below give the reasons, the procedures and the sources.

## 1. Stack

### Options

| | Expo (React Native) | Capacitor around `packages/ui` | NativeScript | Lynx | Tauri 2 mobile | PWA only (today) |
| --- | --- | --- | --- | --- | --- | --- |
| Language | TS + React | TS + React (the existing UI) | TS | TS + React-like | TS UI, Rust core | TS + React |
| Native feel (stacks, sheets, haptics, Dynamic Type) | native views | WebView | native views | native views | WebView | WebView, no haptics |
| Runs on a phone without a Mac build | Expo Go (needs an Expo account) | no ("DevApp" retired in 2020) | no | no | no | yes |
| Unit tests on Windows | jest-expo + RNTL | vitest (as today) | Jest | own tooling | vitest + cargo | vitest |
| Web build for e2e on Windows | yes (react-native-web) | it is the web app | no | partial | it is the web app | yes |
| Secure token storage | expo-secure-store (Keychain) | community plugins only | plugin | unknown | plugin | cookie |
| Talks to the remote listener as is | yes (no `Origin`) | no: `capacitor://localhost` origin gets 403 | yes | yes | no: `tauri://` origin is refused on the remote listener | yes |
| Native push | expo-notifications or APNs direct | push plugin (APNs) | plugin | unclear | plugin | Web Push |
| Maturity for this | Orca ships with it | high | medium | young (4.x in 2026) | young on iOS | built |

### Why Expo

- **The app is about native feel** (app-design, "Principles": system
  navigation, sheets with detents, haptics, Dynamic Type, notification
  actions). Capacitor would ship the PWA the user already has inside a
  WebView. The PWA's limits are the reason for a native app.
- **Windows-first development.** Expo has a documented Jest preset that
  mocks the native SDK, and a web target. So nearly every check runs on the
  PC, and only the final build needs the Mac.
- **Expo Go** lets the user try a build without any Apple signing. It needs
  an Expo account, and the app must stay on the SDK Expo Go supports.
- **The reference app is proven.** Orca's phone app, the design reference,
  is React Native 0.88 with Expo ~58, expo-router, and xterm.js in
  react-native-webview (`docs/mobile/orca-study.md`, "Tech stack").
- **The daemon needs no change.** A native `fetch` sends no `Origin`, so
  the remote listener's checks pass as they are. Capacitor's and Tauri's
  custom-scheme origins would need a new allowed origin on the remote
  listener.

The cost is a second UI codebase. Nothing in `packages/ui` is
React-Native-ready (DOM, xterm in the page, CSS). The app shares the
**wire types** (generated, section 8) and the **behaviour** (app-design),
not components. Pure model functions (for example `phone-model.ts`) are
ported, not imported, in the first version. Shared code moves to its own
package only once a second user of it exists. Importing `packages/ui`
sources through Metro across two lockfiles is not worth the coupling.

### Versions

- **Expo SDK 58 is the current stable SDK** (announced 2026-10-15). It ships
  React Native 0.88 and React 19.3, targets iOS 16.4 or later, and needs
  Xcode 26.4 or later; the Mac has 27.2.
  - SDK 55 and later run only on the New Architecture.
  - Right after the release, `create-expo-app` still made SDK 57 projects.
    Scaffold with `npx create-expo-app --template default@sdk-58`.
  - The default template includes Expo Router and TypeScript.
- **Expo Go runs one SDK per build.** The App Store Expo Go (58.0.5)
  supports SDK 58 only. When SDK 59 ships, Expo Go moves on, and the app
  must upgrade to keep using it. A dev build has no such constraint.
- **pnpm isolated installs are supported from SDK 54.** If a library breaks
  under them, set `nodeLinker: hoisted` for `apps/mobile` (Expo monorepo
  guide).

## 2. Developing and testing on Windows

- **Unit and component tests:** `jest` with the `jest-expo` preset and
  `@testing-library/react-native` (14.x).
  - RNTL officially supports Jest only; "Jest Expo or Vitest Native … might
    work but are not officially supported". So the app uses Jest, not the
    vitest of `packages/ui`.
  - Logic modules (SSE frame parser, models, outbox, home list) are plain
    TS and are tested in the same Jest run.
- **Typecheck:** `tsc --noEmit`, strict, with Expo Router's typed routes.
- **Lint:** oxlint, as `packages/ui`.
  - `npx expo install --check` reports libraries off the SDK's versions.
    The affected level runs it once dependencies change.
- **Screenshot e2e on the Expo web build** (`expo export --platform web`,
  react-native-web), in `apps/mobile/scripts/verify-mobile-web-e2e.mjs`:
  1. It starts an isolated daemon with fake agents (workspace knowledge on
     test daemons; `packages/ui/scripts/lib/daemon-auth.mjs`).
  2. It turns remote access on, with `listen` on a free loopback port and a
     placeholder `public_url` (`https://e2e-desk.tail0000.ts.net`, as
     `verify-briefs-loop-e2e.mjs` does). Pairing refuses a loopback public
     address, and the Host check still accepts loopback.
  3. It pairs through `remote-pair-start` and `POST /pair`, then opens the
     exported app from a static server on another free loopback port, in
     Playwright with an iPhone-sized viewport. The home address and token
     go in through the web storage shim below.
  4. The remote listener accepts the page's `Origin: http://127.0.0.1:<port>`
     because loopback origins on any port are allowed there.
     `SAMBL_ALLOWED_ORIGINS` is not needed: it only widens the loopback
     listener.
  5. It never touches the live daemon on :4499 or its remote listener.
- **What the web e2e does not cover.** react-native-web draws with the DOM,
  not UIKit, and SecureStore, haptics and notifications have no web
  implementation. The app wraps them in small modules with `.web.ts`
  variants: on web, tokens live in `sessionStorage`, for tests only. The web
  build is never served to phones: the remote listener keeps serving
  `packages/ui/dist`. Real look and native modules are checked on the Mac's
  iOS Simulator (section 3), which needs no Apple account.

## 3. Builds

### Expo Go over Tailscale (optional, needs an Expo account)

- **Setup.** Metro runs on the PC, and Expo Go on the phone loads the
  bundle over the tailnet. `npx expo start` binds the LAN host by default.
  The phone needs the bundle URL to name the PC's tailnet address, through
  `EXPO_PACKAGER_PROXY_URL` (documented) or `REACT_NATIVE_PACKAGER_HOSTNAME`
  (works, but the CLI source calls it undocumented). Windows Firewall must
  let the tailnet reach Metro's port.
- **Not the Expo tunnel.** The SDK 58 default tunnel (`@expo/ws-tunnel`)
  needs `expo login` and sends the bundle through Expo's service. Tailscale
  needs neither.
- **Needs an Expo account.** "Expo CLI and Expo Go must be signed in to the
  same Expo account" on physical iOS devices. Creating it and signing in
  are the user's.
- **What runs in Expo Go.** Its SDK 58 build includes
  `react-native-webview`, `expo-secure-store`, `expo-camera`,
  `expo-haptics` and `expo-notifications`, so the whole UI with terminals
  runs.
  - Remote push does not work in Expo Go (SDK 53 and later); local
    notifications do.
  - Universal links, the app icon and name, and any native config need a
    development build.
- **It only works while Metro runs on the PC.** It is a way to look at
  work in progress, not the installed app.

### Dev and release builds on the Mac mini, through `sambl check run`

- **Why a local check over ssh.** The sambl workspace's checks run on the
  PC, and the machine's check host is the Linux box. Making the Mac the
  check host would move every workspace's checks, so it is not an option. A
  stage that needs an iOS build therefore runs a local check whose command
  drives the Mac over ssh:

```
sambl check run --where local --commands "node apps/mobile/scripts/mac-ios-build.mjs --simulator --out <scratch>\ios"
```

- **What the script does:**
  1. Refuses to start while another `xcodebuild` runs on the Mac (`pgrep -fl
     xcodebuild`; other workspaces build iOS apps there too).
  2. Sends `git archive HEAD -- apps/mobile packages/wire/schema` over `ssh`
     into a folder of its own, `~/sambl/<run id>/mobile-<sha>`, and changes
     nothing else on the Mac.
  3. With node 24 (`/opt/homebrew/opt/node@24/bin` first on PATH, as the
     check host's `env.sh` does), runs `pnpm install --frozen-lockfile`,
     `npx expo prebuild --platform ios --clean`, then `xcodebuild -workspace
     ios/*.xcworkspace -scheme <app> -configuration Release -sdk
     iphonesimulator -derivedDataPath build`.
  4. Boots a simulator, installs the app, opens deep links to each screen
     against an isolated daemon, takes `xcrun simctl io booted screenshot`
     shots and copies them back. The isolated daemon runs on the PC and
     reaches the Mac over the tailnet, or runs on the Mac when ADR-009's Mac
     home exists.
  5. Removes its folder unless `--keep` is given.
- **Device builds** are the same with `-sdk iphoneos`,
  `-allowProvisioningUpdates` and the user's team. They run only after the
  user has signed in to Xcode on the Mac (section 4); a worker never signs
  in.
- **Caveats:**
  - Sambl's memory cap and time limit apply to the local ssh process, not
    to the Mac. The script sets its own time limit and kills its remote
    process group on exit (as the check host runner does).
  - Checks on the PC run under `cmd.exe` (workspace knowledge), so the
    script must be node, not bash. It must call an ssh client that reads
    the PC's ssh config and accepts its key file. The build stage confirms
    which one does.
  - Nothing on the Mac changes. If a build needs something missing (a
    CocoaPods update, another simulator runtime), the worker asks first
    (plan notes).
- **When ADR-009 lands,** a step pinned to the Mac home runs the same build
  with a plain `sambl check run` on the Mac's own daemon, with real caps and
  without ssh.

### EAS Build (Expo's cloud; not used)

- **The free plan** gives 15 iOS builds a month, in a low-priority queue,
  with a 45-minute timeout. Starter costs 19 USD and Production 199 USD a
  month, plus usage. Every plan needs an Expo account.
- **Installing an EAS-built app on an iPhone** (internal or ad hoc
  distribution) needs the paid Apple Developer Program.
- **Why not.** With a Mac at hand, EAS adds an account and a third party
  that holds the source and the signing credentials, and it still needs the
  paid program for the phone. Reconsider only if the Mac is gone.

## 4. Installing on the phone

### Free Apple ID ("Personal Team"), built on the Mac

- **What the user does:**
  1. Signs in to Xcode on the Mac with an Apple ID: Settings, Accounts.
  2. Pairs the iPhone with the Mac once, by cable or over the same network,
     through Xcode's device window.
  3. Turns on **Developer Mode** (Settings, Privacy & Security). It is
     needed to run apps built and run from Xcode, and it only appears after
     the phone has been paired with a Mac.
  4. Trusts the developer on the phone the first time.
- **Limits** (Apple):
  - profiles expire 7 days after issuance;
  - up to 10 App IDs in 7 days, 3 devices and 3 apps per device;
  - other apps the user builds with the same Apple ID share those limits.
- **The app stops launching after 7 days.** Re-running the device build
  re-signs and re-installs it. SecureStore data persists across reinstalls
  with the same bundle ID, so the homes and tokens survive the weekly
  reinstall.
- **What a free account cannot use** (Apple's capability table): Push
  Notifications, Time Sensitive Notifications, Communication Notifications,
  Associated Domains (universal links), iCloud and Sign in with Apple.
  - Available: App Groups, Background Modes, Keychain Sharing and Data
    Protection.
  - A custom URL scheme (`sambl://`) is an Info.plist entry, not a
    capability, so it works.
  - Pairing therefore uses the in-app QR scanner, which reads the desktop's
    `https://<home>/?pair=<code>` link. Scanning with the system camera
    opens the PWA, not the app, until there are universal links.
- **Cost:** none. It does need the Mac each week, so it suits trying the
  app, not daily use.

### Apple Developer Program (paid)

- **Price:** 99 USD a year, in local currency where available. Fee waivers
  exist only for nonprofits, schools and government entities, not for
  individuals.
- **What it unlocks:**
  - APNs and the other paid capabilities above;
  - development installs on registered devices;
  - ad hoc distribution (up to 100 devices per product family per
    membership year);
  - TestFlight (up to 100 internal and 10,000 external testers, each build
    testable for 90 days).
- **Development install from the Mac:** the same script with the paid
  team. The profile lasts much longer than 7 days. Apple's pages do not
  state the exact validity (commonly one year), and the build stage records
  what Xcode shows. TestFlight needs an App Store Connect app record and an
  upload, which the plan notes treat as publishing: ask first.
- **The Enterprise program** (299 USD a year, organisations with 100 or
  more employees) does not fit.
- **An existing membership can be reused.** If the user already pays for a
  team for another app, Sambl can be signed with that team at no extra cost.
  Ask the user; a worker does not look.

## 5. Push

### What exists

The daemon sends **Web Push** to the installed PWA: VAPID keys in
`journal_meta`, RFC 8291 payloads, briefs routed to the user with a 3 s
grace, a fyi digest, and quiet hours (`docs/remote-access.md`). iOS supports
Web Push for Home Screen web apps since 16.4, and "You do not need to be a
member of the Apple Developer Program to use it".

### Options for the app

| Option | Needs | Delivers to | Who sees the payload | Verdict |
| --- | --- | --- | --- | --- |
| **APNs direct from each home's daemon** | paid program; an APNs token-signing key (`.p8`) on each home | the Sambl app, with actions, threads and time-sensitive level | Apple | **target** |
| Expo push service | paid program (APNs credentials), an Expo account and project id; the APNs key uploaded to Expo | the Sambl app | Expo and Apple | rejected |
| Web Push to the PWA (today) | nothing new | the PWA, not the app | Apple (encrypted payload) | **kept** as fallback and for the web client |
| Local notifications from the app | nothing | the app, only while it runs | nobody | in-app only |
| Background fetch, then local notification | nothing | the app, when iOS decides | nobody | rejected |
| ntfy, Pushover, Bark, Telegram bot | an account or a one-time purchase in some; a third-party app on the phone | another app, not Sambl | that service (and Apple) | rejected |

- **APNs direct** is the same shape as Web Push today: the daemon holds a
  per-device token (the APNs device token instead of the Web Push
  subscription, also in `journal_meta`, never in snapshots) and sends a
  title-only payload.
  - APNs wants HTTP/2 and TLS 1.2 or later to `api.push.apple.com` (or the
    sandbox server for development builds), with at most 4 KB of payload.
  - Token-based auth signs a JWT with the `.p8` key and refreshes it at
    least once an hour.
  - The same key may be used by several provider servers, so every home
    can send with one key. The key is a credential the user creates and
    gives to each home. Keep it beside the VAPID key in `journal_meta` or a
    user-only file, never in the repo, a snapshot or knowledge.
  - Interruption levels, `thread-id` (home + plan) and categories for the
    answer actions are what the design asks for (app-design,
    "Notifications"). Time Sensitive Notifications is itself a paid-only
    capability.
- **The Expo push service** is free (600 notifications a second per
  project), but it adds an account and a relay. It still needs the user's
  APNs credentials, uploaded to Expo. Its value, one API for iOS and
  Android, does not apply to an iPhone-only app. The daemon talks to APNs
  itself, as it does to Web Push services.
- **Web Push stays.** Until the user buys the program, the user keeps the
  PWA on the Home Screen with notifications on. A tap opens the PWA, where
  the brief can be answered, so nothing is lost while the app has no push.
  The app shows in-app banners from `/stream` while it is open, and asks
  for notification permission only when push becomes possible.
- **Local notifications** need no capability. A suspended app gets no
  stream, so they only cover events while the app is in front or just
  leaving it.
  - `expo-background-task` runs on BGTaskScheduler: at least 15 minutes
    between runs, by default every 12 hours, and "short intervals are often
    ignored". That is no way to notify about a blocking brief.
- **Third-party push apps** would show Sambl's notifications in another
  app, through another company's servers. ntfy's self-hosted server needs
  `upstream-base-url: "https://ntfy.sh"` for instant iOS delivery. Pushover
  costs 4.99 USD per platform, once. Bark relays through its own APNs key.
  Telegram means a bot. None beats Web Push, which is free, already built,
  and only goes through Apple.

**Recommendation:** APNs direct from the daemon once the user has the paid
program, built as its own stage (a register command for the device token,
a sender beside the Web Push one, and settings per device). Web Push to the
PWA until then, and for the web client always.

### Decided: the free path, APNs is the upgrade (dec-357770)

The user chose the free install path (brief-357585, decision dec-357770):
a free Apple ID (Personal Team) build, so the app has no push entitlement
and **no APNs sender is built**. Notifications reach the phone as Web Push
from the Sambl web app on the Home Screen, and the app adds what works
without push (`docs/mobile/notifications.md`):

- an **in-app banner** and the Inbox badge for briefs that arrive while the
  app is open or that show up as it comes back to the front;
- an **Open in the app** link on the web app's brief cards
  (`sambl://brief/<id>?origin=…&web_device=…`), with "This phone has the
  Sambl app" on. iOS opens the Home Screen web app itself on a Web Push tap
  (WebKit bug 252544), so the service worker only *tries* the app link after
  handing the brief to the web app, and the card's link is the dependable
  way into the app;
- **not notified twice:** the link tells the app which paired device is the
  web app on the same phone; while the app is in front it says so in
  `push-presence` (`web_device_id`), and the daemon holds that device's Web
  Push back as it does when the web app itself is in front;
- **no local notifications:** `expo-notifications` would build for a
  Personal Team with `enableRemoteNotifications: false` (its config plugin
  then leaves out `aps-environment`), but the app's JavaScript only runs
  while it is in front, when the banner already shows the brief. It would
  add a second banner and a native dependency for nothing.

**APNs is the upgrade** once the user joins the paid Apple Developer
Program: the sender described above, as its own stage (device-token
registration, a sender beside the Web Push one, settings per device). The
web app's Web Push stays for the web client and for phones without the app.

## 6. Terminal rendering

- **xterm.js in `react-native-webview`.** Expo Go includes
  `react-native-webview` 14. The app ships the xterm build that `packages/ui`
  pins (`@xterm/xterm` 6.1.0-beta, so both render the same) inside a local
  HTML page, generated at build time from `node_modules` into a TS module.
- **The WebView gets no network and no token:**
  - `originWhitelist` limited to the local page;
  - `onShouldStartLoadWithRequest` refuses every other load;
  - the daemon URL and the token are never injected.
- **The bridge.** The app's `/stream` connection carries pane output
  (`output` frames). React Native passes chunks in with `postMessage`,
  coalesced to one per frame (app-design, "What makes it fast"). The page
  sends back selection and copy, and key-row input when terminal input is
  allowed.
- **The phone never resizes the PTY** (app-design, "Terminal"). The page
  scales the pane's own size to the screen.
- **On the web build** the same page runs in an iframe from
  `Terminal.web.tsx`, so the e2e screenshots exercise the same renderer.
  Unit tests cover the bridge's message protocol on both sides.
- **No native renderer.** The only React Native one found,
  `@literm/react-native-terminal` (a Skia renderer on xterm's parser), is
  0.1.0-alpha.0. Revisit if WebView memory or input lag shows up in use.

## 7. Auth and homes

- **Pairing:** `POST /pair {code, name}` and read `{device_id, token}` from
  the body. The `Set-Cookie` it also sends is ignored.
- **Storage:**
  - the token goes in SecureStore, under one key per home
    (`home.<id>.token`), with `keychainAccessible:
    AFTER_FIRST_UNLOCK_THIS_DEVICE_ONLY`: not in backups, not on other
    devices, and readable by background work after the first unlock;
  - SecureStore values may be refused above about 2 KB on some iOS
    versions, and a token is far smaller;
  - the list of homes (id, name, public address) is not secret and lives
    in app storage with the cached snapshots, excluded from backups.
- **Requests:**
  - every request to a home sends `Authorization: Bearer <token>` and
    `X-Sambl-Protocol` (the protocol version, so a too-old daemon answers
    409 and the app shows "Update Sambl on <home>");
  - requests use `credentials: 'omit'`. The daemon prefers the Bearer
    header over the cookie anyway (`device_token`);
  - a native request carries no `Origin`, and its `Host` is the home's
    public host, so the remote listener's checks pass.
- **`/stream`:** the remote listener reads the device token only from the
  header (or the cookie), so the app opens `/stream` with `fetch` and reads
  the body as a stream. `expo/fetch` is the global `fetch` on iOS and
  supports `response.body.getReader()`. The app parses SSE frames itself,
  porting `packages/ui/src/live-stream.ts` (subscriptions, cursors,
  reopen). No `EventSource` polyfill, and no daemon change.
- **Several homes:** one connection, cache and token per home, all at once.
  A 401 sends only that home to "Pair again" (app-design, "Homes" and
  "Offline and reconnecting").
- **HTTPS:** every home address is the `tailscale serve` HTTPS name. Its
  Let's Encrypt certificate satisfies App Transport Security, so the app
  needs no ATS exception. Plain HTTP to a tailnet IP would need one: Apple
  notes that from iOS 17 ATS no longer allows connections to IP addresses by
  default.

## 8. Wire types

- **The script.** `apps/mobile/scripts/gen-wire.mjs` follows
  `packages/ui/scripts/gen-wire.mjs`:
  - one module per schema root, written to `apps/mobile/src/wire/*.ts`
    from `../../packages/wire/schema/*.schema.json`;
  - the same pinned generator (`json-schema-to-typescript@16.0.0`; another
    version formats differently);
  - only the roots the app uses, listed in the script: `snapshot`,
    `command` and `event` to start, then `remote_pairing` and others as
    needed.
- **The files are generated, committed and never edited.** The drift
  check `pnpm --dir apps/mobile gen:wire && git diff --exit-code --
  apps/mobile/src/wire` runs in CI and at the affected level.
- **When the Rust types change,** the chain is the one workspace knowledge
  gives for `packages/ui`: `cargo run -q -p sambl-wire --bin emit_schema`,
  then both `gen:wire` scripts. The `sambl-wire` schema check keeps the
  schema in step with Rust.

## 9. Folder, commands, `sambl check` and Verify

```
apps/mobile/
  package.json          name sambl-mobile, private, license MIT OR Apache-2.0
  pnpm-lock.yaml        its own lockfile
  app.config.ts         bundle id, scheme "sambl", plugins
  app/                  Expo Router routes (tabs, inbox, chat, plans, agents, pair, homes)
  src/                  models, stream client, stores, components, term bridge
  src/wire/             generated, never edited
  scripts/              gen-wire.mjs, build-term-html.mjs, verify-mobile-web-e2e.mjs, mac-ios-build.mjs
  assets/               Sambl's own icon and splash (from packages/ui's logo), no Orca assets
```

Scripts in `apps/mobile/package.json`:

| Script | Command | Level |
| --- | --- | --- |
| `typecheck` | `tsc --noEmit` | change-only |
| `test` | `jest` | change-only |
| `lint` | `oxlint app src` | affected |
| `gen:wire` | `node scripts/gen-wire.mjs` (plus the `git diff --exit-code` above) | affected |
| `deps:check` | `expo install --check` | affected |
| `web:export` | `expo export --platform web --output-dir dist-web` | e2e (used by the script) |
| e2e | `node scripts/verify-mobile-web-e2e.mjs` | e2e |
| iOS build | `node scripts/mac-ios-build.mjs --simulator` | by hand, through `sambl check run --where local` |

**How Sambl runs them:**

- **Test commands.** The workspace test commands (kn-79372) get
  `pnpm --dir apps/mobile typecheck` and `pnpm --dir apps/mobile test` at
  change-only, plus `lint` and the wire drift check at affected. Install
  (`pnpm --dir apps/mobile install --frozen-lockfile --prefer-offline`)
  joins full, and the web e2e script joins e2e.
  - Each is a plain `cd`-free `pnpm --dir` command, because checks run under
    `cmd.exe`.
  - They are proposed with `--plan run-350916` by the stage that creates
    `apps/mobile`. Until the plan lands, other plans' checks would fail on
    a missing folder.
- **Verify plan and the after-landing checks** run the full and e2e levels,
  so they pick the app up from those entries.
- **Setup command.** The workspace setup command (today `pnpm --dir
  packages/ui install …`) needs the same install for `apps/mobile` once it
  is on main. That is a workspace setting for the user or the Coordinator
  after landing.
- **CI** (`.github/workflows/ci.yml`) gets a `mobile` job on Linux: install,
  typecheck, lint, test, the wire drift check and `web:export`. iOS builds
  stay off CI.
- **The public export.** `apps/mobile` is exported like the rest, and the
  leak gate covers it. Fixtures and docs use placeholder homes
  (`desk.example.ts.net`) and fake tokens.

## Options table: installing and push

| Option | What the user must do | Cost | How long it lasts | Push | Account or money (ask first) |
| --- | --- | --- | --- | --- | --- |
| Expo Go + Metro over Tailscale | Install Expo Go; create an Expo account, sign in on the phone and in the CLI; keep Tailscale on | 0 | While Metro runs on the PC; only while Expo Go supports the app's SDK (58 now) | no (local only) | Expo account |
| Free Apple ID build from the Mac | Sign in to Xcode on the Mac with an Apple ID; pair the phone with the Mac once; turn on Developer Mode; trust the developer; reinstall weekly | 0 | 7 days per install; 3 apps per device, 10 App IDs per 7 days | no | Apple ID sign-in on the Mac |
| Paid program, development build from the Mac | Join the Apple Developer Program; sign in to Xcode; register the phone | 99 USD/year | Profile far longer than 7 days (exact validity to be read in Xcode); while the membership lasts | yes | paid account |
| Paid program, TestFlight | As above, plus an App Store Connect app record, an upload, and the TestFlight app on the phone | 99 USD/year | 90 days per build | yes | paid account; counts as publishing |
| Paid program, ad hoc (EAS internal distribution or Xcode) | As above; register the device | 99 USD/year (+ EAS plan if used) | While the profile and membership last; 100 devices per year | yes | paid account (+ Expo account for EAS) |
| EAS cloud build | Expo account; Apple credentials given to EAS for device builds | 0 for 15 iOS builds a month, then 19 or 199 USD a month | Same as the profile it signs with | as signed | Expo account + paid Apple account |
| Push: Web Push to the PWA (kept) | Add the PWA to the Home Screen (iOS 16.4+), turn on the bell | 0 | Until revoked or unsubscribed | to the PWA | none |
| Push: APNs direct from the daemon (target) | Paid program; create an APNs key (`.p8`) and give it to each home | included in the 99 USD | While the key and membership last (Apple states no key expiry on the auth page) | to the app | paid account + a credential |
| Push: Expo push service | As APNs, plus an Expo account; upload the APNs key to Expo | 0 (600 per second limit) | As APNs | to the app | Expo + paid Apple accounts |
| Push: local notifications | Allow notifications | 0 | Only while the app runs | in the app | none |
| Push: ntfy / Pushover / Bark / Telegram | Install that app; account or purchase where needed | 0 (ntfy.sh: 250 messages a day free) / 4.99 USD once (Pushover) / 0 (Bark, Telegram) | As the service lasts | to another app | that service |

## What the user decides (open)

1. **Try the app with a free Apple ID**, signed in to Xcode on the Mac
   (recommended to start): weekly reinstall, no push.
   - Or create an **Expo account** to look at work in progress in Expo Go.
   - Neither costs money.
2. **The paid Apple Developer Program** (99 USD a year), or an existing
   paid team, once the app is worth using daily. It brings push and longer
   installs.
3. **With the paid program:** create the APNs key and allow each home to
   hold it, which starts the push stage. Decide whether to use TestFlight.

Until then the plan builds and tests everything on Windows and on the
Mac's simulator, which need none of these.

## Consequences

- **A second UI codebase.** Behaviour and design stay in step through
  `docs/mobile/app-design.md` and the generated wire types, not shared
  components. The web phone client keeps working unchanged.
- **The daemon needs no change** for the app's reads, writes, pairing and
  stream. Push via APNs needs a new device-token registration and sender,
  backwards compatible with Web Push.
- **The Mac becomes part of the iOS loop,** through a script and a local
  check, without changing its setup. It moves to a real Mac-home check when
  ADR-009 lands.
- **Expo SDK upgrades,** roughly three a year, are routine work. Expo Go
  forces them, and dev builds do not.

## Rejected

- **Capacitor around `packages/ui`:** the PWA in a WebView, which the user
  already has. It has no Expo-Go-like client (Ionic DevApp was retired on
  2020-01-01), only community secure-storage plugins, and a
  `capacitor://localhost` origin the remote listener refuses. Capacitor 9.0
  came out on 2026-11-30 and needs Xcode 27.
- **NativeScript, Lynx, Tauri 2 mobile:** smaller ecosystems for this
  (NativeScript 9.1, Lynx 4.2), no Windows-runnable preview client, and
  Tauri's mobile UI is a WebView again (iOS builds "only available on
  macOS").
- **Vitest for the app's tests:** not officially supported by RNTL.
- **A native terminal renderer:** none is mature.
- **`EventSource` with the token in the URL:** the remote listener reads no
  `token=` there, and a token in a URL ends up in logs.
- **Expo push service, third-party push apps, and background polling** for
  notifications: section 5.
- **The Mac as this machine's check host:** it would move every
  workspace's checks off the Linux box.

## Sources

All read on 2026-11-30.

- **Expo SDK 58:** <https://expo.dev/changelog/sdk-58>,
  <https://docs.expo.dev/versions/latest/>.
  - New Architecture only: <https://docs.expo.dev/guides/new-architecture/>.
  - Default template: <https://docs.expo.dev/more/create-expo/>.
- **Expo Go:**
  - one SDK per build, universal links need a dev build:
    <https://docs.expo.dev/develop/development-builds/faq/>;
  - App Store listing: <https://apps.apple.com/us/app/expo-go/id982107779>;
  - sign-in on physical iOS devices:
    <https://docs.expo.dev/troubleshooting/expo-go-sign-in-required/>;
  - included libraries:
    <https://github.com/expo/expo/blob/sdk-58/apps/expo-go/package.json>;
  - no push in Expo Go: <https://docs.expo.dev/push-notifications/faq/>,
    <https://docs.expo.dev/versions/latest/sdk/notifications/>.
- **Development builds, local builds without a paid account or an Expo
  account:**
  <https://docs.expo.dev/develop/development-builds/introduction/>,
  <https://docs.expo.dev/guides/local-app-development/>.
  - A device dev build from the cloud needs the paid program:
    <https://docs.expo.dev/get-started/set-up-your-environment/>.
- **EAS:** <https://expo.dev/pricing>,
  <https://docs.expo.dev/build/internal-distribution/>.
- **Expo CLI:**
  - `--host` and `--tunnel`:
    <https://github.com/expo/expo/blob/sdk-58/packages/@expo/cli/src/start/index.ts>;
  - `EXPO_PACKAGER_PROXY_URL`, `expo install --check`:
    <https://docs.expo.dev/more/expo-cli/>.
- **pnpm isolated installs:** <https://docs.expo.dev/guides/monorepos/>.
- **Web build:** <https://docs.expo.dev/workflow/web/>.
- **Tests:**
  - jest-expo: <https://docs.expo.dev/develop/unit-testing/>;
  - RNTL support: <https://github.com/callstack/react-native-testing-library>.
- **SecureStore** (Expo Go, keychain accessibility, size, persistence):
  <https://docs.expo.dev/versions/latest/sdk/securestore/>.
- **`expo/fetch` streaming:**
  <https://docs.expo.dev/versions/latest/sdk/expo/>.
- **Background task:**
  <https://docs.expo.dev/versions/latest/sdk/background-task/>.
- **Expo push service:** limits, cost, sending without Expo:
  <https://docs.expo.dev/push-notifications/faq/>,
  <https://docs.expo.dev/push-notifications/sending-notifications/>.
  - Paid account needed for credentials:
    <https://docs.expo.dev/push-notifications/push-notifications-setup/>.
- **Apple accounts:**
  - free-account limits:
    <https://developer.apple.com/help/account/basics/about-your-developer-account/>;
  - capabilities by membership:
    <https://developer.apple.com/help/account/reference/supported-capabilities-ios>;
  - price: <https://developer.apple.com/support/enrollment/>;
  - fee waiver: <https://developer.apple.com/support/membership-fee-waiver/>;
  - Enterprise: <https://developer.apple.com/programs/enterprise/>;
  - ad hoc devices:
    <https://developer.apple.com/help/account/devices/devices-overview/>.
- **TestFlight:** <https://developer.apple.com/testflight/>,
  <https://developer.apple.com/help/app-store-connect/test-a-beta-version/testflight-overview/>.
- **Developer Mode:**
  <https://developer.apple.com/documentation/xcode/enabling-developer-mode-on-a-device>.
- **Custom URL schemes:**
  <https://developer.apple.com/documentation/xcode/defining-a-custom-url-scheme-for-your-app>.
- **APNs:**
  - HTTP/2, TLS 1.2, servers, 4 KB:
    <https://developer.apple.com/documentation/usernotifications/sending-notification-requests-to-apns>;
  - `.p8`, JWT, hourly refresh, several servers:
    <https://developer.apple.com/documentation/usernotifications/establishing-a-token-based-connection-to-apns>.
- **Web Push on iOS:**
  <https://webkit.org/blog/13878/web-push-for-web-apps-on-ios-and-ipados/>.
- **App Transport Security:**
  <https://developer.apple.com/documentation/bundleresources/information-property-list/nsapptransportsecurity>,
  <https://developer.apple.com/documentation/bundleresources/information-property-list/nsapptransportsecurity/nsallowslocalnetworking>.
- **Tailscale HTTPS:** <https://tailscale.com/kb/1153/enabling-https>.
- **ntfy:** <https://ntfy.sh/>, <https://docs.ntfy.sh/publish/>,
  <https://docs.ntfy.sh/config/>.
- **Pushover:** <https://pushover.net/pricing>.
- **Bark:** <https://github.com/Finb/Bark>.
- **Telegram bots:** <https://core.telegram.org/bots/faq>.
- **Capacitor:**
  - <https://capacitorjs.com/docs/getting-started>;
  - <https://capacitorjs.com/docs/getting-started/environment-setup>;
  - <https://capacitorjs.com/docs/updating/9-0>;
  - <https://capacitorjs.com/docs/apis/push-notifications>;
  - <https://capacitorjs.com/docs/guides/security>;
  - <https://capacitorjs.com/docs/guides/live-reload>.
  - Ionic DevApp retirement: <https://ionic.io/docs/appflow/devapp>.
- **Other stacks:**
  - Lynx: <https://github.com/lynx-family/lynx>, <https://lynxjs.org/blog>;
  - Tauri: <https://tauri.app/start/prerequisites/>.
- **Package versions** from the npm registry (2026-11-30): `expo` 58.1.0,
  `jest-expo` 58.0.16, `@testing-library/react-native` 14.1.0,
  `react-native-webview` 14.0.1, `@xterm/xterm` 6.0.0 (latest; `packages/ui`
  pins 6.1.0-beta.303), `@literm/react-native-terminal` 0.1.0-alpha.0,
  `@capacitor/core` 9.0.0, `@nativescript/core` 9.1.4, `@tauri-apps/cli`
  2.13.0.
- **Orca's stack:** `docs/mobile/orca-study.md` ("Tech stack", with links
  to its `mobile/package.json`).
- **Sambl facts:** `packages/daemon/src/http.rs` (`RemoteEndpoint`,
  `device_token`, `pair`), `docs/remote-access.md`, ADR-007 section 10,
  `packages/ui/scripts/gen-wire.mjs`, `packages/ui/scripts/verify-briefs-loop-e2e.mjs`.
