# A Coordinator that works like the user's orchestrator

Design for plan run-311959 (2026-11-21). The decision text is the
ADR-008 amendment "Amendment (2026-11-21)" in
`docs/adr/008-standing-roles.md`; this document has the detail and the
stage breakdown behind it.

**Status (2026-11-22): built.** Albin approved the charter, the shared
memory folder (read and write), the knowledge offer and both production
items in brief-316917 (no note). All seven stages are built on the plan
branch; each part below says "As built" or "Approved and built" with
what differs, and the ADR amendment has a "Where the build differs"
list. Nothing below is left unbuilt except what a part marks "Not
built".

## Goal

Albin, 2026-11-21: "i want it to work as you work". The Coordinator
(`role:coordinator`) should work like the plan orchestrator he talks to
every day in the booking workspace (run-107723's orchestrator). That
orchestrator hears his decisions, keeps a memory with no cap, routes work,
and runs production checks and releases when he says go.

Today the Coordinator:

- **does not hear him.** It wakes for `plan-landed`,
  `check-failed:after-landing`, `brief-escalated` and `daily:08:00`, and
  for messages addressed to it. What he decides in other plans and
  sessions (rules, priorities, promises to customers) never reaches it.
- **forgets.** Its state file is capped at 8 KiB (`ROLE_STATE_MAX`). The
  booking Coordinator is at 8,183 bytes on 2026-11-21. Facts go stale
  after 7 days, and Albin's standing rules sit under Facts
  (`verified: 2026-11-21`), so they will show as stale on 2026-11-28.
  Decisions are append-only, so the file only grows until a save is
  refused.
- **cannot work with knowledge** from its role pane (being fixed by
  run-307704). Knowledge a plan proposed stays PENDING LANDING for good
  when the plan closes without landing (kn-311943, kn-298243 and
  kn-169376 of run-107723 in booking).
- **may not do production work.** Its charter says never edit, commit,
  merge, land or push, and the release train pushes only the base branch
  to `origin/<base>`.

## What the other plans already do

| Plan | State on 2026-11-21 | What it gives this design |
|---|---|---|
| run-297866 | landed (cc45283) | Keep-awake Coordinator, terminal-first role page, user typing in a role terminal is the user's input (2287aca). Part 1 builds on it. |
| run-311941 | running | A keep-awake role refreshes on conversation size, with turns only as a backstop. Part 1 changes the refresh brief, so it goes after this plan. |
| run-307704 | running | Stage 1: roles run every Sambl command except push (the allowlist goes). Stage 2: knowledge from a role pane, attributed `role:<slug>`, `show kp-`, "closed by role:coordinator", and a release of a closed plan's scoped or pending-landing knowledge by the user, the Coordinator or the plan's orchestrator. This covers most of part 4 and the Sambl side of part 5. |
| run-311927 | not started, no stages | Raises `ROLE_STATE_MAX` from 8 KiB to 32 KiB. Part 3 replaces it; it is only worth doing as a one-line stopgap if part 3 lands later than the booking Coordinator needs room. |

The booking Coordinator set the order in message-311970: build stages
that touch `roles.rs` or ADR-008 start after run-307704 and run-311941
land.

## Part 1: direct chat as the main chat

**What exists.** The role page is the Coordinator's live terminal
(run-297866). What the user types there goes to the agent and does not
count as a role command. The state file is read back at every turn end
(Stop hook) and before a refresh. On the phone, the Agents tab shows live
terminals (typing needs Allow terminal input). The Chat tab lists plans
and sessions only (`chatTargets` in `packages/ui/src/phone-model.ts`).

**What is missing.**

1. The phone's Chat tab has no Coordinator, so Albin cannot use it as his
   main chat away from the desk.
2. Nothing tells the Coordinator to save a decision at once. If the pane
   dies mid-turn, there is no Stop hook, and a decision it heard is lost.
3. A refresh (daily, by size from run-311941, after an exit) starts a
   fresh conversation from the charter and the state file only. What
   Albin said in the last few minutes, and has not yet been written down,
   is gone. With chat as the main channel this happens every day.

**Smallest build.**

- Phone Chat: the workspace Coordinators come first in `chatTargets`
  (recipient `role:coordinator`, the role's run ID as the feed key). A
  message is a `message-send` from `user` to `role:coordinator`, typed
  into the live pane like any role message. Replies `--to user` show in
  the same feed. On the desktop the role page stays the chat.
- Charter line (part of the charter changes below): when the user decides
  something, write it into the state file and run `sambl role save`
  before you answer.
- The refresh brief gets a short "Recent conversation with the user"
  block: the last user prompts and the agent's replies from the old
  conversation (Claude transcript or omp session file, read off the
  lock), capped at about 4 KB, newest last. The daemon already reads the
  Claude transcript for idle and turn ends.

**Risks.** The carried-over chat is a copy, not memory. It must not
replace the state file, so the brief says to save what matters from it.
A longer chat means a bigger context; run-311941's size refresh handles
that. Albin may ask the Coordinator in chat for plan work: the charter
keeps "plans do the work", so it turns such requests into plans and
messages.

**Tests.** `phone-model.test.ts`: roles first in `chatTargets`, and
`chatFeed` by the role's run ID. A `keep_awake_tests` case: a refresh
brief carries the last exchanges from a fake transcript, cut to the cap.
`role_panes_tests`: the charter's save-at-once line. Extend
`verify-coordinator-terminal-e2e.mjs`: a phone Chat message reaches the
Coordinator's live pane.

**As built** (stage "Direct chat", 2026-11-22): the Chat tab opens on the
Coordinator (a conversation picked there still wins) and lists one per
workspace with a plan or session, fed by the role's run ID; a refresh or
restart brief carries up to 4 KiB of the old conversation, read off the
daemon lock; the state file of an agent that exits is read back when the
exit is noticed. The save-at-once line is in charter v2 (stage 7).

## Part 2: decision capture from every session

**What exists.** `BriefAnswered { brief_id, answer, by, by_id, at }` is
journaled once per brief, and `by` says whether the user, a paired
device, an orchestrator or another agent answered. Messages from `user`
(phone Chat, the UI, `sambl message send` without an agent) are
journaled messages. Text the user types into a terminal reaches the
daemon only as keystrokes (`SessionSend`); the daemon does not know
what it means.

**What is missing.** Nothing carries a decision from where it is made to
the Coordinator.

**Smallest build.**

- **Event** `DecisionRecorded { id, workspace_id, run_id, kind, text,
  quote, source, origin, by, adds_to, at }`. Serde defaults, read by kind
  like `ReleasePushed` (no table, no schema bump).
  - `id`: `dec-<seq>`
  - `kind`: `rule`, `priority`, `promise` or `decision`
  - `text`: one line in the recorder's words
  - `quote`: the user's own words, optional
  - `source`: the `brief-…` or `message-…` it came from
  - `origin`: `brief-answer`, `agent` or `user`
  - `by`: the agent ID, `user` or `daemon`
  - `adds_to`: the `dec-…` of a brief-answer decision this record adds
    to
- **Who emits it:**
  - **The daemon, on a user's brief answer.** In `record_answer`, when
    `by` is `User` or `Device`. Not for permission briefs, `credentials`
    or `login` briefs (an answer may hold a secret), daemon attention
    items (their answers are actions), or `release` briefs (they already
    send `release_pushed` and `release_declined`). An agent's answer is
    never a user decision, also when the agent says the user delegated
    it (booking brief-311887). The text is the title, the option picked
    (and whether it was the recommendation) and any free text.
  - **Any agent, by `sambl decision record`.** When the user tells it a
    rule, priority or promise in chat or in a brief's free text. One
    sentence in the context every agent gets (next to the brief-writing
    rules, so orchestrators, sessions and workers all have it):
    "When the user tells you a rule, priority or promise, record it:
    `sambl decision record --kind rule|priority|promise|decision --text
    '...' --quote '<their words>' [--source <brief or message id>]`."
  - **The user**, by the same CLI or later a UI button. The Coordinator
    itself does not record: what it hears in its own chat goes straight
    into its state file (part 1).
- **Delivery.** Each record goes to the Coordinator of the source run's
  workspace as a daemon message of type `user_decision`, whatever it
  subscribes to (like `check_failed` for pushed work). It is not urgent.
  The keep-awake pane gets it typed in as it arrives, and five or more
  waiting messages are typed as one digest (existing pane queue). A
  decision from a brief the Coordinator itself asked is journaled but not
  sent: its answer was already typed into its pane.
- **Dedupe.**
  1. A brief answer makes one record, since `BriefAnswered` happens
     once.
  2. A record with a `source` that already has a brief-answer record is
     kept as `adds_to` (the agent's reading of the answer) and sent as an
     addendum.
  3. Otherwise the key is the source and kind, or with no source the
     workspace, kind and normalized text. The same key within 30 days
     answers "already recorded as dec-N" and sends nothing.
  4. The Coordinator merges by meaning when it saves Rules and promises
     ("one rule once: update its line, never add a second").
- **CLI.** `sambl decision record ...` prints `dec-N recorded, sent to
  the Coordinator`. `sambl decision list [--workspace <id>] [--since 7d]
  [--json]` lists them. The knowledge secret scan runs on `text` and
  `quote`.

**As built** (stage "Decision capture", 2026-11-21): `decisions.rs`
in the daemon, `RecordedDecision` in `sambl-wire` (the event is
`DecisionRecorded { decision }`: `kind` is the event's tag),
`Journal::decisions`, `sambl decision record|list` in the CLI and a
"user decision" tag on the role page Log. Beyond the design:

- Timeouts and dismissed defaults are not the user's decision, and an
  answer with no choice, checked item or text records nothing.
- A brief's free text that looks like a secret is left out of the
  record ("free text left out"), the rest is kept.
- The Coordinator's own `decision record` (from its pane) is journaled
  but not sent, like its own briefs.
- The record keeps `message_id`, the `user_decision` message it went out
  as (empty when only journaled). The message's run is the plan or
  session; without one, the Coordinator's role run.
- `record` takes `--workspace` when there is no plan (the user's shell);
  `list` takes `--all` for every workspace. `--since` takes `7d`, `12h`,
  `30m`.
- Roles other than the Coordinator get the sentence too.

**Not built.** The daemon does not read the user's terminal chat to find
decisions itself. Keystrokes have no meaning without a model, every
typed line would be noise, and transcripts hold plan detail that does
not belong to the Coordinator. Chat decisions reach it only when the
agent the user spoke to records them. That is the main gap left; a later
stage could add a nightly sweep of the day's user prompts if records
turn out to be missed.

**Risks.**

- Agents under-record (prompt-dependent) or over-record (noise).
- An agent records something the user did not say. The quote and
  `origin: agent` show this, and the charter says to ask the user when a
  reported decision conflicts with a saved rule.
- Every user brief answer means tokens for the Coordinator. Albin
  answers many briefs a day, mostly land or start approvals. If that is
  too much, filter to briefs with free text or with a non-recommended
  choice.

**Tests.** Daemon tests:

- A user's brief answer journals `DecisionRecorded` and sends
  `user_decision` to that workspace's Coordinator.
- A device answer does the same.
- Agent, permission, credentials, attention and release answers do not.
- The Coordinator's own brief is journaled, not sent.
- `decision record` dedupes by source and by text, keeps an `adds_to`,
  and refuses a secret.
- A worker may record.
- An old journal replays unchanged.

A `sambl-cli` test for the new verb (`main.rs`: at least the affected
level, kn-79596). `cmdline_tests` with the added sentence.

## Part 3: lasting memory

**What exists.** One state file per role, versioned in the journal
(`RoleStateSaved`): Facts (with `verified:` and staleness after
`stale_after_days`), Decisions (append-only) and Open items. The whole
body is capped at `ROLE_STATE_MAX` (8 KiB) and secret-scanned. Wake
briefs carry the whole file. Long launch prompts already move to a file
(`cmdline.rs`), so size is a token cost, not a launch failure.

**What is missing.** A place for things that must never go stale (rules,
promises, priorities), and a way for Decisions to grow without hitting a
cap.

**Smallest build.**

- **A fourth, optional section `## Rules and promises`**, first in the
  file (old files parse unchanged):

  ```markdown
  ## Rules and promises
  - rule · Workers never touch production; prod goes through an orchestrator, writes need Albin's OK.
    since: 2026-11-21
    source: kn-311943
  - promise · Svea live for Korslycke on 21-22 Nov.
    since: 2026-11-20
    due: 2026-11-22
    source: message-311917
  ```

  Items start with `rule ·`, `promise ·` or `priority ·`, and need
  `since:`. `source:` and `due:` (for promises) are optional. They have
  no `verified:` and never go stale. The role page shows due and overdue
  promises, and the daily wake lists the overdue ones. Items may change,
  unlike Decisions. A save that changes or drops one must also append a
  dated Decision saying why, or it is refused. That rule holds for the
  user's edits too.
- **The cap counts Facts and Open items only.** Keep `ROLE_STATE_MAX` as
  it is then (8 KiB, or 32 KiB if run-311927 landed first). Rules and
  promises have no cap. Above 16 KiB the role page shows "large: every
  fresh conversation carries it", as a hint, not a refusal.
- **Decisions get an archive, not a cap.** When the live Decisions pass
  60 entries, the daemon moves the oldest out at the next wake. They go
  into `RoleDecisionsArchived { workspace_id, role_id, lines, at }`, an
  append-only event, and the state file keeps a line `- (N earlier
  decisions: sambl role state --decisions)`. The append-only check runs
  on the live window, and nothing is ever dropped. `sambl role state
  --decisions` and the role page's History tab show archive and live
  together. State versions stay small, so the journal does not store a
  growing body at every turn end (up to 40 saves a day).
- **Migration.** The first wake brief after the upgrade says once: "Your
  state file has a new section Rules and promises: move standing rules,
  priorities and promises there from Facts." The booking Coordinator's
  "Albin: …" fact is the case in point. The daemon does not move text
  itself.
- run-311927 becomes unnecessary once this lands. The Coordinator decides
  whether it runs as a stopgap first.

**Sharing the Claude Code auto-memory folder.** Facts checked on
2026-11-21:

- Claude Code takes its memory folder from the project. A git repo's
  worktrees share the repo's folder, and a folder that is no repo gets
  its own. The documented `autoMemoryDirectory` setting (any settings
  scope, `--settings` included) points a session at a given folder.
- Claude Code loads the first 200 lines or 25 KB of `MEMORY.md` at
  start.
- The booking folder
  (`C:\Users\me\.claude\projects\C--work-booking\memory\`)
  has 141 files and a `MEMORY.md` of 142 lines and 22 KB, already close
  to the 25 KB cut.
- The Coordinator's pane starts in its own role folder, so today it has
  a separate, empty auto-memory. omp has no auto-memory at all.

Options (Albin decides):

- **A. Share, read and write (recommended).** A role setting
  `memory_dir` (`auto`, `off` or a path). `auto` is Claude's folder for
  the workspace root, by the key rule above. A Claude Code Coordinator
  starts with `--settings <role folder>/claude-settings.json` holding
  `autoMemoryDirectory`. It then reads the same memory as Albin's
  orchestrators at start and adds facts there the way they do. An omp
  Coordinator gets the folder's path and its index in the wake brief
  instead. Guards:
  - The state file stays the source of truth for Rules, promises and
    Decisions (versioned, revertable, secret-scanned). A rule every
    agent must follow, workers and omp included, goes into workspace
    knowledge (as kn-311943 does), because knowledge reaches every
    agent and memory reaches only Claude panes in that project.
  - The Coordinator never deletes another agent's memory file without
    the user.
  - The daemon raises an item when `MEMORY.md` passes 180 lines or
    24 KB, before Claude Code starts cutting it. Booking needs pruning
    either way.
  - A daily copy of the folder in the role's data folder (14 days),
    since the folder has no history.
  As built (option A, chosen in brief-316917 on 2026-11-22): see
  `docs/daemon-ops.md`, "Shared Claude Code memory". Two findings on the
  way: the installed Claude Code (2.1.283) reads `autoMemoryDirectory`
  from `--settings` (a live check printed the configured folder), but it
  keeps only the last `--settings` flag, so the role's settings file is
  merged into the hooks settings Sambl passes to every Claude Code pane.
  The charter note lives in the wake brief's "Shared memory" section
  until Charter v2 (stage 8) puts it in the charter.
- **B. Read only.** The brief names the folder and its index, and the
  Coordinator writes nothing there.
- **C. Separate.** As today.

**Risks.**

- Two memories can disagree (state file and folder). The guards above
  name which one wins.
- Concurrent edits of `MEMORY.md` by several agents.
- Rules and promises with no cap make every fresh conversation larger.
  The hint shows this, and a refresh is daily, not per turn.

**Tests.** `roles_tests`:

- Rules and promises parse.
- No staleness for them.
- A changed rule without a new Decision is refused, with one it passes.
- The cap ignores Rules and Decisions.
- Old three-section files and old versions validate.

Archive: the window moves at a wake, `RoleDecisionsArchived` replays,
`role state --decisions` shows everything in order, and the append-only
check holds across an archive. Memory folder: the key derivation for a
git root and for a non-git root, `--settings` in the Claude role launch
args only when `memory_dir` is on, and the size item at 180 lines.

**As built** (stage "Lasting memory", 2026-11-21, on top of run-311927's
32 KiB cap; the memory folder in stage 5): an archive leaves the newest 40
live Decisions and a daemon-owned first item counting the archived ones;
the first wake of a role without the section says once to move rules,
priorities and promises there; the daily wake lists overdue promises.

## Part 4: knowledge rights, and releasing a closed plan's knowledge

**What exists (after run-307704).** A role runs every knowledge verb:
propose, edit, verify, retire, accept, reject. Its work is attributed
`role:<slug>`, and reviews show "closed by role:coordinator". The user,
the workspace's roles and the origin plan's orchestrator (or its
parent's) can release a closed plan's (all stages done, archived or
landed) scoped or pending-landing entry workspace-wide. The release is
journaled with who did it and why. An open plan's entry is refused.

**What is missing.** Nothing tells anyone when a plan closes with such
entries, so they wait until a person notices, as with kn-311943.

**Smallest build.**

- When a plan is archived without landing and still has plan-scoped or
  pending-landing entries, the Coordinator gets a `knowledge_orphaned`
  message. It lists each entry's ID, section and title, the plan's state,
  and the release and retire commands.
- The daily wake also lists plans whose stages are all done, that are
  not landed after 24 hours and that hold such entries (run-107723 was
  done 81/81 and never archived).
- Offer, not auto-release. The Coordinator releases what holds on the
  base (rules, process, environment), retires what only held on the
  branch that never landed, and asks the user when unsure.
- Charter lines on knowledge (below).

This is small enough to merge into run-307704's stage-311961 if its
orchestrator agrees. Otherwise it is a stage here after run-307704
lands.

**As built (2026-11-22, stage 4).** run-307704 already marked a closed
plan's entries `release_asked` and sent one `knowledge_release` message
per plan. Stage 4 turned that into the `knowledge_orphaned` digest
(`knowledge_orphaned.rs`): it waits 3 minutes after the first mark, then
sends one message per workspace on the Coordinator's role run, grouped by
plan (why it closed, stages done, each entry's ID, section and title, the
show, release and retire commands). The newest digest's time is the
cut-off, so a mark is listed once, and the first duty pump after a
restart sends what waited. The Coordinator's daily wake adds done plans
unlanded and unarchived 24 hours after their last attempt finished that
hold scoped or pending-landing entries, and the entries still waiting
for a decision. Tests: `knowledge_orphaned_tests.rs`.

**Risks.** Releasing an entry that describes code that never reached the
base would mislead every agent, which is why release is offered for
review and not done automatically. Messages for plans archived by the
dozen (integration test plans) should be one digest, not one each.

**Tests.** Daemon tests: archive with scoped entries sends
`knowledge_orphaned`, archive without such entries sends nothing, the
daily list covers done-unlanded plans, many archives make one digest,
and a landed plan sends nothing (the landing sync handles it).

## Part 5: production work on the user's go

This part needs Albin's explicit yes as a separate decision. Nothing in
it is built before that.

**Approved and built.** Albin checked both production items in
brief-316917 (2026-11-22). Built in stage "Production on the user's go"
as below; ADR-008's amendment lists where the build differs, and
`docs/daemon-ops.md` ("Production") how to use it. The charter's
production block is applied by the charter stage.

**What exists.**

- The release train: `ReleasePush` runs only as the user's Push answer
  to an open release brief, re-checks both SHAs, runs `git push origin
  <base>` off the lock, and journals `ReleasePushed`.
- Release plans (`--preset release`) verify the base.
- After run-307704, every Sambl command from a role except push.
- Albin's rules (kn-311943):
  - Workers never touch production; prod goes through an orchestrator,
    and writes need his OK.
  - Push by SHA, fast-forward only, never `--force`, in the order
    directus-do, then api, then web-app.
  - Check Netlify credits first.
  - Never rotate committed secrets.
  - Pushes, prices, credentials and money always need his yes.
- In booking, a release pushes a pinned SHA of `develop` to
  `origin/master`, and CI deploys from master. Today the orchestrator
  runs those steps itself with Albin's OK in chat, outside Sambl's push
  guard.

**What is missing.**

1. `ReleasePush` cannot push a SHA to another branch (`develop` to
   `master`) or several repos in order.
2. There is no list of allowed production commands and no audit trail.
3. Nothing but the prompt stops a role pane's own shell from running
   `git push`. That is also true for orchestrators today.
4. Post-deploy checks are not tied to the push.

**Smallest build.**

- **Production config per workspace, the user's only.** Refused from any
  agent pane, as `role revert` is today.
  - `sambl workspace prod set --repo <rel> --release-branch <branch>
    [--order <n>]`
  - `sambl workspace prod check add --name <n> --command '<cmd>' --when
    read|pre-push|deploy|post-push [--repo <rel>] [--timeout 5m]`
  - `sambl workspace prod show [--json]`
  - Adding a command lints it and asks the user to confirm when it looks
    like a write: `DELETE`, `DROP`, `TRUNCATE`, `UPDATE`, `INSERT`,
    `rm `, `--force`, `+refs`, `rotate`. Credentials stay where the
    command already finds them (gh login, a read-only DB user in the
    user's environment); never in Sambl.
- **Read-only checks:** `sambl prod check run <name>` runs a named
  `read` command as a daemon job, time-limited, in the workspace root or
  the repo, with its output in a log under the data folder.
  - Allowed for the user, the workspace's roles and orchestrators
    (Albin's rule 1). Refused for workers.
  - Agents run only named commands, never ad-hoc ones. The user decides
    once what "read-only" means.
- **Release by SHA:** `sambl release propose --repo <rel> --sha <sha>
  [--repo … --sha …]` from the Coordinator or a release plan's
  orchestrator, with the SHAs pinned by that plan's verification. The
  brief lists, per repo in order:
  - `origin/<release-branch>` old..new
  - the fast-forward check
  - the pre-push checks and their last results (Netlify credits)
  - the deploy commands
  - what the push triggers
  - the post-push checks

  On the user's Push the daemon does this, per repo in order:
  1. Fetches `origin <release-branch>` and refuses unless the SHA is a
     fast-forward of it (`merge-base --is-ancestor`).
  2. Runs the pre-push checks and stops on a failure.
  3. Runs `git push origin <sha>:refs/heads/<release-branch>`: never
     `+`, never `--force`.
  4. Runs the repo's `deploy` commands.
  5. Runs its `post-push` checks (for example `gh run watch` of the
     deploy workflow, or a health URL).

  It stops at the first failure and reports what was and was not done.
  There is no automatic rollback: a rollback is another release brief.
  Results go to the Coordinator and the user. Push only on the user's
  answer, never an agent's or a role's, as now.
- **Audit log.** Events:
  - `ProdCommandRan { workspace_id, name, command, when, by, brief_id,
    at, exit_code, duration_ms, log }`
  - `ReleasePushed` gains `target_branch` and `brief_id`

  `sambl prod log [--workspace <id>] [--json]` lists them, and so does a
  Production tab in the Coordinator's drawer next to Release train.
- **Role pane guard (defense in depth).** A Claude Code role pane starts
  with `--settings` deny rules for `git push`, `--force` and `push -f`.
  omp has no such setting; there the guard is the prompt. This is not a
  sandbox. The user's gh, ssh and DB logins are reachable from any pane
  on this PC, as they are for orchestrators today. The real guard is
  that every push goes through the daemon on the user's answer, and
  every prod command through a named entry he added.
- **Workers:** refused by the daemon (`prod check run`, release propose),
  plus the existing prompt rule.

**Risks.**

- A named "read-only" command that writes. The user adds every command;
  the lint and confirm catch the obvious ones.
- Secrets in check output. Logs stay in the data folder, never in the
  journal or a snapshot, and what agents see is masked by the knowledge
  secret scan's patterns.
- A partial multi-repo release. It stops and reports, and the next brief
  fixes it.
- CI failing after a push. The post-push checks catch it, and it reaches
  the Coordinator and the user.
- Deny rules bypassed by a compound shell command. The build must check
  how the installed Claude Code matches them, and the docs must not
  claim more than that.

**Tests.** Daemon tests:

- Prod config edits refused from any agent.
- `prod check run`: worker refused, role and orchestrator allowed,
  unknown and ad-hoc commands refused, timeout, `ProdCommandRan`
  journaled, log kept out of the snapshot.
- Release by SHA against a bare `origin`: fast-forward enforced (a
  non-fast-forward is refused), repo order honoured, stop on first
  failure, the push argument never has `+` or `--force`, pre- and
  post-push checks run and report, refused as an agent's answer.
- Role launch args carry the deny settings for Claude only.

E2e: `verify-roles-e2e.mjs` gets a release-by-SHA scenario (`develop` to
`master`, bare origin, fake checks). Real-agent check, final verification
only: a Claude Code role pane is refused `git push`.

## Charter changes (approved in brief-316917, built)

Added to `COORDINATOR_CHARTER`. Every Coordinator whose charter still
equals an older built-in text gets the new one automatically. A charter
the user edited is kept, and the user gets a brief offering the new
lines.

**As built (stage 7, 2026-11-22).** Every line below is in charter v2
word for word, the production block dated 2026-11-22. Where it differs:
the approved first-paragraph sentences replace only the end of the last
sentence ("It may run every Sambl command (...), but it has no writable
checkout." stays in front); the decisions line is first under "It owns",
the knowledge line after "Knowledge reviews after landing", the
Production block before "It asks the user"; the state file sentence also
carries the shared memory guards of part 3 (the state file wins for
rules, promises and decisions; rules for every agent go into workspace
knowledge; never delete another agent's memory file without the user).
Charter v2 is about 4.8 KB, so the charter cap is 8 KiB. The older
built-in texts of 2026-11-05, -18 and -21 are compared ignoring
whitespace; the brief for an edited charter (`role-charter`: Apply /
Keep mine) lists only the lines it lacks, Apply replaces the whole
charter, and it is asked once per built-in text. The Coordinator's
context names each new duty in one sentence. Tests: `roles_tests`
(`an_older_built_in_charter_is_swapped_for_charter_v2`,
`an_edited_charter_is_kept_and_the_user_is_offered_the_new_lines_once`,
`keep_mine_keeps_the_edited_charter_for_good`), `cmdline_tests`
(`cmdline_coordinator_context_names_its_duties_and_a_first_wake_fits`),
and `packages/ui/scripts/verify-coordinator-memory-e2e.mjs` (fake agents;
`--real-claude` adds the real-Claude checks: one merged
`--settings`, the Stop hook, `git push` and `cd x && git push` refused).

Under "It owns":

> - The user's decisions: decisions the user makes anywhere (brief answers, chat in any plan or session) reach you as `user_decision` messages, and the user talks to you directly in your terminal and on the phone's Chat. Save each at once, before you answer: rules, priorities and promises under Rules and promises (one line each, updated in place, never duplicated; a change or removal gets a dated Decision saying why), other decisions in Decisions. Run `sambl role save` right after. When a reported decision conflicts with a saved rule, ask the user.
> - Knowledge: propose, edit, verify and retire workspace knowledge, and accept or reject other agents' proposals; your own proposals wait for the user or auto-accept. When a plan closes without landing, release its scoped knowledge that still holds on the base, retire what only held on its branch, and ask the user when unsure.

Replacing the first paragraph's last sentence:

> It never edits code, commits or merges; code changes go through plans. It never pushes except as below.

Under "It keeps its state file current", replacing the sentence:

> It keeps its state file current: Rules and promises (never stale), verified Facts (with a verify command where one exists), one dated line in Decisions per decision with its reason, and Open items for what it still waits on.

Only with the separate production decision, a new block:

> Production (approved by the user on <date>):
> - Read-only checks: run only the named checks the user configured (`sambl prod check run <name>`), when they help a decision or a release; never an ad-hoc production command, never a write.
> - Releases: propose a release of verified SHAs (`sambl release propose --repo <rel> --sha <sha>`). Only the user's Push answer runs it: the daemon checks fast-forward, runs the pre-push checks, pushes the SHAs in order, runs the deploy and post-push checks, and reports. Never `--force`, never a branch the user did not configure.
> - Never: rotate secrets, spend money, touch credentials, or delete data without the user's yes in a brief. Workers never touch production.

## Stages

All after this design stage, before Verify plan. They start after
run-307704 and run-311941 land (message-311970), because those change
`roles.rs`, `role_panes.rs`, `keep_awake.rs` and ADR-008. Estimates are
build hours of an agent. The outside dependencies are those two plans
and Albin's answers.

| # | Stage | Level | Estimate | Depends on |
|---|---|---|---|---|
| 1 | Lasting memory: Rules and promises, Decisions archive, cap on Facts and Open items only | affected | 4-6 h | run-307704, run-311941 landed |
| 2 | Decision capture: `DecisionRecorded`, `sambl decision record/list`, user brief answers reach the Coordinator | affected | 5-7 h | stage 1 (Rules section) |
| 3 | Direct chat: Coordinator in phone Chat, recent chat carried over refreshes | affected | 3-5 h | run-311941 landed |
| 4 | Closed plans' scoped knowledge goes to the Coordinator | change-only | 2-3 h | run-307704 landed (or merged into its stage-311961) |
| 5 | Shared Claude memory folder for the Coordinator (approved in brief-316917, built) | change-only | 2-3 h | Albin's memory answer |
| 6 | Production on the user's go: named prod checks, release by SHA, audit log, role pane deny rules (approved in brief-316917, built) | full | 8-12 h | Albin's production answer; booking's prod config entered by him |
| 7 | Charter v2, ADR-008 status, docs, Coordinator e2e (built) | full | 3-4 h | stages 1-4 (5 and 6 if accepted) |

Total 27-40 h with production, 19-28 h without.
