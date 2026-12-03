# How notifications reach the phone on the free path

The user chose the free install path (brief-357585, dec-357770; ADR-010,
section 5, "Decided"): the iOS app is a free Apple ID (Personal Team) build,
so iOS gives it no push. Briefs reach the phone like this:

| Where the user is | What tells them | Built in |
| --- | --- | --- |
| Sambl app closed or in the background | **Web Push** from the Sambl web app on the Home Screen (docs/remote-access.md, "Notifications on the phone") | daemon `push.rs`, `packages/ui/public/sw.js` |
| Sambl app open (or just back in front) | **In-app banner** at the top of every screen and the **Inbox badge** | `apps/mobile/src/notify/BriefBanner.tsx`, `arrivals.ts` |
| Tapping a Web Push notification | The brief opens in the web app; its card offers **Open in the app** | `packages/ui/src/app-links.ts`, `BriefCard.tsx` |

APNs is the upgrade once the user joins the paid Apple Developer Program
(ADR-010, section 5). Nothing below needs an account or money.

## Setting it up on the phone

The app's Settings (Homes, Notifications) say the same, with a Web app button per
paired computer that opens its address in Safari:

1. Open the computer's address (`https://<machine>.<tailnet>.ts.net`) in
   Safari, then Share, Add to Home Screen.
2. Open Sambl from the Home Screen and pair it with a new code (on the
   computer: Settings, Remote access). The web app is its own paired device,
   next to the app's.
3. Tap the bell and turn on **Notifications on this phone**.
4. In the same sheet, turn on **This phone has the Sambl app** (offered on
   iPhone and iPad). Brief cards then show **Open in the app**. Open one
   brief in the app once: that links the two (below).

## Open in the app

The link is `sambl://brief/<id>?origin=<the web app's address>&web_device=<the
web app's device id>`. Expo Router opens it on `app/brief/[id].tsx`:

- `origin` picks the paired home with that address
  (`src/notify/links.ts`, `homeForBriefLink`). An address the app is not
  paired with shows "Unknown computer", never another home's brief.
- `web_device` (a daemon device id, nothing else is taken) is stored on that
  home as `Home.webDeviceId`: the web app on this phone. Settings shows
  Linked or Not linked yet and can unlink it.

### Can a Web Push tap open the app directly?

Not dependably, so the card link is the way into the app:

- On iOS a Web Push notification belongs to the Home Screen web app, and a
  tap launches that web app to handle `notificationclick` (WebKit bug 252544,
  "Initial ServiceWorkerWindowClient in a Home Screen web app launched to
  handle notificationclick handler is inert for a short period", fixed in iOS
  16.4: <https://bugs.webkit.org/show_bug.cgi?id=252544>).
- WebKit's `ServiceWorkerClients::openWindow` rejects only a missing user
  gesture, an unparsable URL and `about:` URLs
  (<https://github.com/WebKit/WebKit/blob/main/Source/WebCore/workers/service/ServiceWorkerClients.cpp>);
  the window itself is opened by the embedding app through the private
  `_WKWebsiteDataStoreDelegate`, which for a Home Screen web app is iOS's own
  web app runtime. Whether that runtime hands a `sambl://` URL to the app is
  not documented. It was **not tried on a device** in this stage: the plan
  notes forbid installing on the user's phone, and the simulator path needs
  a Web Push setup on the Mac that the plan notes say to ask about first.

So the service worker tries the app link and keeps the old behaviour as a
fallback (`public/sw.js`, `openInIosApp`). With "This phone has the Sambl app"
on and a tap on a single brief, it:

1. posts `sambl-open` with `/brief/<id>` to every open web app window (no
   focus, so the tap's gesture is still unused). The web app, which iOS has
   just opened, shows the brief;
2. calls `clients.openWindow('sambl://brief/<id>?origin=…&web_device=…')`;
3. if that rejects, opens the web app on the brief as before (focus, else
   `openWindow('/brief/<id>')`).

With the switch off, a grouped notification (several briefs), or an answer
button, nothing changes. The page hands the worker its choice and device id
(`sambl-app-links` message); the worker keeps it in its own cache
(`sambl-prefs`, kept across worker updates), validated to a device id.

**To check on the phone** (the user, once the app is installed): turn the
switch on, send a brief, tap the notification. If the app opens on the
brief, the tap works; if the web app shows it, use the card's link. Either
way the brief is on screen.

## In-app banner and badge

`BriefBanner` (mounted once in `app/_layout.tsx`) follows every paired
home's inbox:

- A home's first look only learns what is open; the Inbox lists those.
- Later, a brief that needs the user (open, for the user, not fyi, not put
  off with Later) and was not open at the last look slides in at the top:
  its title and who asks, or "3 new briefs need you" with the blocking
  count. Blocking ones buzz once (expo-haptics, no entitlement).
- A tap opens the brief (`/brief/<id>?home=<home id>`), or the Inbox for
  several. It leaves after 8 s or on ✕. The brief already on screen gets no
  banner.
- Briefs that came while the app was in the background show as it comes
  back: the stream resumes, the new briefs arrive, the banner shows them.
- The Inbox tab's badge counts open briefs that need the user across homes,
  amber when one is blocking (`useInboxBadge`).

### Local notifications: skipped

`expo-notifications` local notifications would build for a Personal Team
with `enableRemoteNotifications: false` (its config plugin then leaves out
the `aps-environment` entitlement a free team cannot sign). They are not
added because they add nothing on the free path:

- the app's JavaScript runs only while it is in front (iOS suspends it
  seconds after it leaves, and background tasks run at iOS's discretion,
  ADR-010 section 5), so a local notification could only fire when the
  banner already shows the brief;
- the closed and background cases are Web Push's, which already reaches the
  phone;
- it would be a new native module, a new permission prompt and a rebuild.

## Not notified twice

A phone with both the web app and the app is two paired devices; the daemon
cannot tell they share a phone until the link says so:

- The app sends `push-presence {foreground, tz_offset_minutes,
  web_device_id}` to every home with a linked web app: at once when the link
  is made or the home connects, every minute while in front, and
  `foreground: false` when it goes to the background
  (`src/notify/presence.ts`). Homes without a link are told nothing.
- The daemon (`push.rs`, `device_in_front`) counts a device as in front when
  its own presence is fresh (90 s) **or** that of an app that named it.
  In front means no push for it, and its briefs are marked told, as when
  the web app itself is open. Revoking either device drops the link.
- Only a paired device other than the app itself can be named. A paired
  device can already answer and dismiss every brief, so naming another one
  only holds that one's push back while the app is in front; no further
  proof is asked.
- The push payload is unchanged: title, who asks, plan, brief ids, the
  `/brief/<id>` link, never a brief's body.

Without the link (the user never opened a card's link in the app), the web
app is notified while the app is open, and the app shows its banner too.

## Screens

`docs/mobile/shots/66-brief-banner.png` (the banner over the Inbox, the badge),
`67-settings-notifications.png` (Settings before the link) and
`68-settings-linked.png` (after the web app's link), from
`verify-mobile-web-e2e.mjs` scenarios b1 and o1.

## Tests

- App (Jest, `pnpm --dir apps/mobile test`): `src/notify/notify.test.tsx`
  (link resolution, device id filter, the store's link, arrivals, presence
  against fake daemons, banner with the badge, the banner on return,
  Settings) and `src/notify/brief-route.test.tsx` (the deep link on
  `app/brief/[id].tsx`).
- Web (`pnpm --filter sambl-ui exec vitest run src/sw-push.test.ts
  src/phone.test.tsx`): the worker's app-link tap, its fallbacks and its
  prefs cache; the switch on an iPhone and the card's link.
- Daemon: `cargo test -p sambl-daemon --lib -- push::` (the same-phone link
  and `device_in_front`).
- E2e: `verify-mobile-web-e2e.mjs` b1 (banner, tap opens the brief) and o1
  (Settings, the link from the web app, `push-presence` naming the web
  device).
