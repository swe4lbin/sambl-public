# App scaffold screenshots

Taken by `apps/mobile/scripts/verify-mobile-web-e2e.mjs` from the Expo web
build (react-native-web, so DOM rather than UIKit) at 393x852, against an
isolated test daemon with no plans. The address `e2e-desk.tail0000.ts.net`
is the test's placeholder public URL; the app talks to the test listener on
127.0.0.1 (one home) and localhost (the second home). How to take them again:
[development.md](../development.md).

| Shot | Shows |
| --- | --- |
| `01-pair-empty.png` | First launch: pairing |
| `02-pair-filled.png` | The pasted pairing link, the address pointed at the test listener |
| `03-inbox-empty.png` | Paired: Inbox, header with the brand and the home pill |
| `04-chat-empty.png`, `05-plans-empty.png`, `06-agents-empty.png` | The other tabs, empty |
| `07-homes-two.png` | The Homes sheet with two homes |
| `08-home-rename.png` | Renaming a home in a sheet |
| `09-pair-again.png` | The computer revoked the phone: "Pair again" for that home |
| `10-design-system.png`, `11-design-sheet.png` | The design system screen and a sheet |

The sync and Chat stages add, from the same e2e script (the sync scenarios
create a plan with briefs; the Chat scenario starts its orchestrator as the
test-fakes fake agent):

| Shot | Shows |
| --- | --- |
| `12-inbox-live.png` | A brief arriving over the stream, with its Chat link |
| `13-offline.png` | The phone offline: the line and the cached Inbox |
| `14-reconnecting.png` | The daemon killed: "Reconnecting to …" |
| `15-cold-start-cache.png` | The page reloaded with the daemon down: the cached briefs at once |
| `16-chat-list.png` | Chat: the plan's conversation with an unread reply and its preview |
| `17-chat-thread.png` | A conversation: the user's lines with their states (✓, ✓✓), the agent's reply, inline briefs, the composer |
| `18-chat-plan.png` | The plan screen the thread's Plan link opens |
| `19-chat-line-menu.png` | Long-press on a reply: Copy, Reply, Open in terminal (polish stage, c2) |

Taken without a daemon by `apps/mobile/scripts/shoot-cold-start.mjs` (a paired
home and its cached state seeded into web storage, the home's address a dead
loopback port; placeholder data):

| Shot | Shows |
| --- | --- |
| `cold-start-seeded-first-frame.png` | Cold start from the cache: the cached briefs in the first frame, no connection line yet |
| `cold-start-seeded.png` | 2 s later: "Reconnecting to Windows PC… Showing what Sambl had at …" over the same cached briefs |

The Inbox stage's shots, from `apps/mobile/scripts/verify-mobile-inbox-e2e.mjs`
(test-mode daemon with fake agents, briefs raised by the script, answered
from the app; placeholder plans and repos):

| Shot | Shows |
| --- | --- |
| `20-inbox-briefs.png` | Needs you: blocking first, a plan's three briefs stacked under its head, the tab badge |
| `21-brief-choice.png` | A brief screen: markdown, an image fetched with the device token, mermaid source, a diff, a table, the choices |
| `22-answered-toast.png` | Answered from its card with a note: the card left at once, "Sent: Drop the cap" |
| `23-approval-confirm.png` | A deploy approval asking for the second tap ("Approve deploy?") |
| `24-permission.png` | A Claude Code permission prompt with Always allow (the phone may type) |
| `25-refused-needs-terminal.png` | Terminal input turned off on the computer: Always allow refused, the card back with "Needs the terminal" |
| `26-refused-closed.png` | Answers to a withdrawn brief and to one answered on the computer, refused with why |
| `27-credentials-desk.png` | A credentials brief: "Needs your computer", marked for the desk |
| `28-updates.png` | Updates: an fyi brief and the briefs that left the inbox |
| `29-land-preview.png` | The daemon's land brief: what lands with its SHAs, hold to land |
| `30-release-preview.png` | A release brief: the push range, hold to push |
| `31-inbox-after.png` | The Inbox after landing and releasing |
| `40-inbox-two-homes.png` | Two homes (two isolated daemons) in one Inbox, each card headed by its home (polish stage, i12) |
| `41-inbox-undo-toast.png` | "Sent: … · Localhost" with Undo while the answer waits (i12) |
| `42-inbox-later.png` | A swipe to Later: "Later: … · back in 1 h" with Undo (i13) |

The Terminals stage's shots, from `apps/mobile/scripts/verify-mobile-terminal-e2e.mjs`
(test-mode daemon, the test-fakes fake agent as the plan's orchestrator;
placeholder plan and repo):

| Shot | Shows |
| --- | --- |
| `50-terminal-readonly.png` | A terminal opened from the chat thread: the pane at its own size scaled to the width, read only |
| `51-terminal-typed.png` | Terminal input allowed: key row and input bar, a typed line taken by the agent |
| `52-terminal-interrupt-confirm.png` | Ctrl+C asks "Interrupt the agent?" first |
| `53-terminal-keys.png` | The agent naming the keys it got (arrows, Esc, Tab, Ctrl+C) and the line `yn` |
| `54-terminal-burst.png` | After a 5000-line burst: Follow on, the newest line in view |
| `55-terminal-scrolled.png` | Scrolled up: Follow off, "↓ end", the view kept while output arrives |
| `56-terminal-zoomed.png` | Pinch zoom on the pane |

The New plan and find-agents stage's shots, from the same
`verify-mobile-web-e2e.mjs` (scenarios a1 and n1; the plan's agents are the
test-fakes fake):

| Shot | Shows |
| --- | --- |
| `60-agents-search.png` | Agents: "ledger" finds the worker by its step's title |
| `61-agent-asleep.png` | Recent terminals on top; the orchestrator asleep: "Asleep: Wake it, or send it a chat message" with Wake |
| `62-new-plan.png` | The New plan sheet: workspace picked, title, a two-line request, Start now |
| `63-new-plan-chat.png` | After Create and start: the new plan's orchestrator chat with its first reply |
| `64-new-plan-screen.png` | The new plan's screen under it, with Chat and Terminal |
| `65-plan-start.png` | A plan made with Create only: Start on its screen |

The polish stage's shots (19, 40-42) were taken with the New plan stage's e2e run (check-362243: web 17/17, inbox 15/15, terminal 12/12).