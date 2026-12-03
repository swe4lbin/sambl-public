# Installing Sambl on your iPhone

This guide covers the free install path you chose (decision dec-357770): the
Mac mini builds the app with a free Apple ID ("Personal Team") and installs it
on your iPhone over the cable. Apple documents these installs as lasting 7
days, so plan to reinstall the app once a week with one command (see "The
weekly reinstall" for what the first install actually got). Why this path, and
the alternatives: [ADR-010](../adr/010-ios-app-stack.md), sections 3 to 5.

The first install ran on 2026-12-01: Xcode 27.2 on the Mac mini, an iPhone 15
on iOS 26.6.1, a clean build plus install in 3 min 27 s.

What you need:

- the Mac mini, with Xcode and your Apple ID signed in;
- the iPhone, with a cable to the Mac;
- this PC, with an ssh entry `mac` for the Mac in `%USERPROFILE%\.ssh\config`
  (it already has one; another alias works with `--host <alias>` or
  `SAMBL_MAC_HOST`);
- Tailscale on the PC and on the iPhone, signed in to the same tailnet, so the
  phone reaches Sambl from any network.

## One-time setup

On the Mac:

1. Open Xcode, Settings, Accounts, and sign in with your Apple ID. A free
   account shows a team called "<your name> (Personal Team)". If you have
   several teams there, pass the one to use with `--team <team id>`.
2. Connect the iPhone with the cable, unlock it and tap **Trust** when it asks
   whether to trust this computer.

On the iPhone:

3. Turn on **Developer Mode**: Settings, Privacy & Security, Developer Mode
   (it only shows after the phone has been connected to a Mac with Xcode).
   The phone restarts and asks you to confirm.

Then the first install, from the PC (repo root, `cmd.exe` or Git Bash):

```
node apps/mobile/scripts/mac-ios-build.mjs --device --install
```

or double-click `apps\mobile\scripts\reinstall-iphone.cmd`. It takes about
5 to 10 minutes the first time. What it does:

- copies the app's source (the committed `HEAD`) to a folder of its own on the
  Mac, `~/sambl/<run>/mobile-<commit>-device`, removed afterwards;
- opens a **Terminal window on the Mac** that installs the app's packages,
  generates the Xcode project (`expo prebuild`) and builds a Release build
  signed by your Personal Team. Xcode registers the iPhone and makes the
  7-day provisioning profile by itself (`-allowProvisioningUpdates`).
  It runs in a Terminal window because code signing needs your login
  keychain, which ssh sessions see locked;
- installs the app on the iPhone (`xcrun devicectl device install app`) and
  tries to open it.

On the Mac, the first time only:

4. If macOS asks "codesign wants to access key ... in your keychain", type
   your Mac login password and click **Always Allow**. (You type it; Sambl
   never sees or stores it.)

On the iPhone, the first time only:

5. Settings, General, **VPN & Device Management**: under Developer App, tap
   your Apple ID's "Apple Development" entry and **Trust** it. Until then
   iOS refuses to open the app ("Untrusted Developer").
6. Open Sambl from the Home Screen. It opens on pairing.

## Pairing over Tailscale

Once per computer ("home") the phone should reach:

1. On that computer, set up remote access with Tailscale if it is not yet:
   Settings, Remote access, **Set up with Tailscale**, or
   `sambl remote setup-tailscale` ([remote-access.md](../remote-access.md)
   lists what it needs and how to fix each missing piece). The address is
   `https://<machine>.<tailnet>.ts.net`.
2. Run `sambl remote pair` (or Settings, Remote access, **Pair a phone**). It
   shows a QR code and a link `https://<machine>.<tailnet>.ts.net/?pair=<code>`.
   The code works once, for 5 minutes.
3. In the Sambl app, scan the QR code (the app asks for the camera once), or
   paste the link. The app pairs and opens the Inbox.

Scan it from inside the app: the iPhone's own Camera app opens the link in
Safari (the web version), because a free build cannot claim the link for the
app (no universal links). To pair a second computer, tap the home name at the
top, Homes, **Pair another computer**.

### A computer that runs an older Sambl

The app needs the app API (`/app/` reads and the slim stream) that came with
the app itself. A computer whose Sambl is older pairs fine, but then every tab
shows one line instead of lists: **"This computer runs an older Sambl. Most
screens appear after it is updated."** The phone stays paired and looks again
every minute (and on Retry or pull to refresh), so once that computer runs the
new Sambl and its daemon has restarted, the tabs fill by themselves; you do not
pair again. With several homes, the other homes' briefs, plans and agents still
show. Until then, the web app (Safari, the computer's address) works with any
Sambl version.

The computer lists the phone in Settings, Remote access, with an **Allow
terminal input** switch (off by default: the phone can read terminals and
answer briefs, but not type into a terminal or start plans until you allow
it) and **Revoke**.

## The weekly reinstall

An app signed by a free Personal Team stops opening when its provisioning
profile expires: iOS shows it greyed out, or "Sambl is no longer available".
Apple documents 7 days for free accounts. Every device build prints the date
under "signature", for example:

```
  profile iOS Team Provisioning Profile: dev.sambl.app, expires <date>
```

The first install (2026-12-01) printed an expiry one year later, and the
profiles Xcode had made earlier for the same team say one year too. Until a
week has passed and the app still opens, treat 7 days as the rule; if the app
keeps opening, reinstall before the printed date instead (the signing
certificate also lasts one year). Reinstall it, with the iPhone connected to
the Mac and unlocked:

```
node apps/mobile/scripts/mac-ios-build.mjs --device --install
```

or double-click `apps\mobile\scripts\reinstall-iphone.cmd`. Your paired homes,
their tokens and the app's cache survive the reinstall (same bundle id, same
team). You do not trust the developer or pair again. Do it a day early if you
can: a reinstall works any time within the 7 days and starts a new 7 days.

The command builds whatever the PC's checkout has committed, so pull the
latest Sambl first if you want its newest app.

## Notifications on the free path

A free Apple ID cannot use Apple's push service (APNs), so the **app** gets no
push notifications. While it is open it shows new briefs at once from its live
connection. For notifications while it is closed, keep using the web app:

1. In Safari on the iPhone, open your home's address
   (`https://<machine>.<tailnet>.ts.net`), pair it as before
   (`sambl remote pair`, it is a separate device on the computer), then Share,
   **Add to Home Screen**.
2. Open Sambl from that Home Screen icon (the web app), tap the bell and turn
   on "Notifications on this phone"; allow them.
3. A brief that needs you then arrives as a notification; tapping it opens the
   brief in the web app. "Send a test notification" in the same sheet checks
   it. Details: [remote-access.md](../remote-access.md), "Notifications on the
   phone (Web Push)".

You then have two icons: the app for working, the web app for the
notifications. Give them different places on the Home Screen. The whole
free-path notification setup (the app's in-app banner, the web app's "Open in
the app" link, and how the two avoid notifying you twice) is in
[notifications.md](notifications.md).

## Troubleshooting

| What you see | What to do |
| --- | --- |
| `another xcodebuild runs on the Mac` | Another build (another workspace) uses the Mac. Try again when it is done. |
| `Personal Teams in Xcode: 0` | Sign in to Xcode on the Mac: Settings, Accounts. With several teams, pass `--team <id>`. |
| `connected iPhones: 0` | Connect the cable, unlock the iPhone, tap Trust. `xcrun devicectl list devices` on the Mac must list it as connected. With several, pass `--udid <id>`. |
| `errSecInternalComponent` while signing | The build ran over ssh (`--no-terminal`) with the keychain locked. Run it without `--no-terminal`, or unlock the keychain in that session. |
| `could not open a Terminal window on the Mac` | Log in to the Mac (its screen may be locked, but someone must be logged in). |
| macOS asks for the keychain on every build | You clicked Allow instead of **Always Allow**. |
| `The app identifier cannot be registered to your development team` | Someone else uses the bundle id `dev.sambl.app`. Pass `--bundle-id <your own reverse-domain id>`; the app then counts as a new app (pair again). |
| `maximum number of apps` / `limit of 10 App IDs` | A free account may have 3 apps installed per device and register 10 App IDs per 7 days, counting your other apps built with the same Apple ID. Delete an app you built yourself from the phone, or wait. |
| Install fails with the phone locked | Unlock it and run the command again. |
| "Untrusted Developer" when opening | Step 5 above. After a reinstall from another Apple ID, trust again. |
| Developer Mode is not in Settings | Connect the phone to the Mac once with Xcode open, then look again. |
| The app is greyed out or says it is no longer available | The 7 days ran out: reinstall. |
| "This computer runs an older Sambl" | That computer's Sambl predates the app API. Update it and restart its daemon; the app comes up by itself within a minute (see "A computer that runs an older Sambl"). |
| The app cannot reach the computer | Tailscale on the phone must be connected; `sambl remote check` on the computer must pass; the computer must be awake. |
| "Pair again" on a home | The computer revoked the phone, or its token is gone: pair with a new `sambl remote pair` code. |
| A folder was left on the Mac | A `--keep` run, or one killed hard, leaves `~/sambl/<run>/mobile-<commit>-<mode>` (`<run>` is `manual` outside Sambl); `ssh mac ls ~/sambl` shows it; remove it with `rm -rf`. |

Script options (all in the header of
[`apps/mobile/scripts/mac-ios-build.mjs`](../../apps/mobile/scripts/mac-ios-build.mjs)):
`--simulator` builds for the iOS Simulator instead (no Apple ID needed),
`--keep` keeps the Mac folder, `--reuse` rebuilds a kept folder of the same
commit without copying or installing packages again (never move or rename a
kept folder: the generated Pods keep absolute paths and the build breaks),
`--timeout <minutes>` (default 45).

## What the paid program would change

The Apple Developer Program costs 99 USD a year. With it:

- **No weekly reinstall:** development profiles last much longer than 7 days
  (about a year), and TestFlight builds 90 days, installed from the TestFlight
  app without the Mac and the cable.
- **Push notifications in the app** (APNs), with answer actions, grouped per
  plan, and Time Sensitive for blocking briefs; the web app would no longer be
  needed for notifications. Each home then needs an APNs key, and the daemon a
  sender for it (not built: ADR-010 section 5).
- **Universal links:** scanning the pairing QR code with the iPhone camera
  would open the app instead of Safari.
- **Limits:** more devices (100 per device family a year) and no 3-app limit.

Nothing in the app changes: the same script builds it with the paid team
(`--team <id>`).
