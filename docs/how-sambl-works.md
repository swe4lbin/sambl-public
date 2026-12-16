# How Sambl works and how it verifies work

A plain walk through what happens between "please build this" and code on
the remote, and where Sambl checks the work on the way. Written 2026-12-05.
This page explains and links; the details live in the linked docs:

- [testing-levels.md](testing-levels.md): levels, presets, settings, Verify plan
- [daemon-ops.md, Checks](daemon-ops.md#checks): how checks run, logs, reuse
- [subplans-and-workspace-knowledge.md](subplans-and-workspace-knowledge.md):
  workspace knowledge, [risky paths](subplans-and-workspace-knowledge.md#risky-paths),
  [test commands](subplans-and-workspace-knowledge.md#test-commands-and-the-worker-testing-brief)
- [plan-branches.md](plan-branches.md): plan branches, merging and [landing](plan-branches.md#landing)
- [workspace-plan-orchestrator.md](workspace-plan-orchestrator.md): plans, orchestrators and workers
- [ADR-008](adr/008-standing-roles.md): standing roles and the Coordinator

A few words used below. A **workspace** is a folder with one or more Git
repos. A **plan** is one piece of work in it, with its own **plan branch**.
An **orchestrator** is the agent that plans a plan's **steps** (also called
stages); a **worker** is the agent that does one step. The **daemon**
(`sambld`) runs everything: it starts the agents, runs the checks, merges
and lands. A **brief** is a question to you, shown in the Inbox and on the
phone.

## 1. The flow

```mermaid
flowchart TD
  req["Request<br/>you, or the Coordinator for you"]
  orch["Orchestrator plans the steps<br/>each with a test level and a one-line reason"]
  accept{{"YOU: accept proposed steps<br/>(when the plan's Autonomy asks)"}}
  worker["Worker does one step<br/>in its own checkout"]
  c1[/"CHECK 1 · step checks at the step's level<br/>sambl check run: a daemon job, memory-capped, logged"/]
  wdone["Worker reports done"]
  c2[/"CHECK 2 · risky-path gate<br/>on the step's actual diff"/]
  ceil{{"YOU: allow the higher level<br/>or accept the risk"}}
  merge["Merge onto the plan branch"]
  c3[/"CHECK 3 · Verify plan<br/>merge the base, then full suites + e2e + real-agent checks"/]
  fixer["Fix agent: fixes small failures, proposes fix steps;<br/>a miss proposes a risky path"]
  land{{"YOU: Land<br/>local merge into the base branch, nothing pushed"}}
  c4[/"CHECK 4 · after-landing checks (when Verify runs after landing)<br/>+ knowledge review"/]
  rel["Coordinator proposes a release brief"]
  push{{"YOU: Push or Not yet"}}
  remote["git push: the remote runs its CI and deploys"]

  req --> orch --> accept --> worker --> c1 --> wdone --> c2
  c2 -- "no risky file above the step's level" --> merge
  c2 -- "risky file, within the plan's max level:<br/>level raised, test again" --> c1
  c2 -- "risky file, above the plan's max level" --> ceil
  ceil --> c1
  merge -- "more steps" --> worker
  merge -- "all steps done" --> c3
  c3 -- "fails" --> fixer --> worker
  c3 -- "passes" --> land --> c4 --> rel --> push --> remote

  classDef check fill:#eef6ee,stroke:#4a7a4a,color:#1a1a1a
  classDef you fill:#fff4e0,stroke:#b07a20,color:#1a1a1a
  class c1,c2,c3,c4 check
  class accept,ceil,land,push you
```

Green slanted boxes are check points; orange boxes are where you decide.

Step by step:

1. **Request.** You ask in a plan's orchestrator pane, or the Coordinator
   (section 5) creates a plan for work no plan owns and starts it with your
   request.
2. **Plan.** The orchestrator adds steps with `sambl plan add ...
   --test-level <level> --test-reason '<one line>'`. It raises the level
   for process launching, persistence, migrations, merging and security,
   and lowers it for docs-only or copy-only steps. It must stay inside the
   plan's min and max level; outside them it has to ask you. Whether its
   proposed steps start on their own or wait for you is the plan's
   Autonomy setting.
3. **Work.** The daemon starts a worker per step, in a checkout of the plan
   branch. The worker's brief carries a generated "Testing for this stage"
   section: the level, why, the workspace's commands for it, what not to
   run, and the time budget.
4. **Step checks (check 1).** The worker runs `sambl check run`. The
   daemon runs the level's commands as a job outside any agent, one heavy
   job at a time, capped in memory and time, and writes a log
   (`<data dir>/check-logs/<check id>.log`, kept 14 days). Each command
   gets `SAMBL_CHECK_LEVEL` and the plan's base commit, so a script can
   test only what changed. (A remote Linux check host is a private-build
   feature, not in the public version.) Details:
   [Checks](daemon-ops.md#checks).
5. **Risky-path gate (check 2).** When the worker reports done, and before
   anything merges, the daemon lists the files the step actually changed
   and matches them against the workspace's risky paths (section 3). A file
   that needs more than the step's level holds the merge: within the plan's
   max level the worker is raised to that level and tests again; above it
   (a Hotfix plan), you choose between allowing the higher level and
   accepting the risk. Details:
   [Enforcement at worker done](subplans-and-workspace-knowledge.md#enforcement-at-worker-done).
6. **Merge.** The step's commits are merged onto the plan branch in the
   plan's own checkout. Your checkout is never touched here. With its
   summary the worker may leave a short *handover* for the next steps
   (`sambl worker done --handover`, at most 1500 characters): files that
   matter, decisions, traps, what to check first. The orchestrator gets it
   in the done message, `sambl plan status` shows it, and the orchestrator
   can trim or correct it with `sambl plan handover` before the next step
   starts. It is the worker's word, so it is always shown as "verify
   before relying on it". A fresh worker's brief (local or cloud) starts
   with the handovers of the plan's earlier done steps, newest first (at
   most 4000 characters; older ones are left out whole), and the files the
   plan branch changed so far against its base.
7. **Verify plan (check 3).** Once the other steps are done, a *Verify
   plan* step merges the base branch into the plan branch and runs the
   final checks: the full level's commands, plus the e2e scripts, plus the
   real-agent checks (by default these run only here). It is a daemon job,
   not a sleeping agent. If it passes, the step is done. If it fails, an
   agent gets the check and its log: it fixes small failures with a test,
   proposes fix steps, and records a **miss** when a step ran at too low a
   level, which proposes a new risky path (section 3). When more work
   reaches the plan branch after a pass, Verify plan is queued again.
   Details: [Final verification](testing-levels.md#final-verification).
8. **Land.** When the plan is finished, the daemon sends you a land brief,
   `Land <plan> into <base>?`, with **Land**, **Not yet** and **Ask the
   orchestrator**, and the preview: commits, files, and what a push of the
   base would trigger. Landing is local only: the base branch is
   fast-forwarded to the plan tip; nothing is pushed. Details:
   [Landing](plan-branches.md#landing).
9. **After landing (check 4).** With final verification set to run *after*
   landing (the Hotfix preset), Land goes first and the daemon then runs
   the final checks on what landed. A failure gives you an item: fix in
   this plan or in a new one; nothing is reverted. Separately, a
   **knowledge review** holds the workspace knowledge against what the plan
   changed: the orchestrator re-verifies the entries the changes match and
   reads the rest. It opens when Verify plan passes, or after Land when
   Verify did not run before. Details:
   [Landing review](subplans-and-workspace-knowledge.md#landing-review).
10. **Release brief.** The Coordinator watches landed work that is not
    pushed yet. When it is verified and nothing failed or still runs, it
    proposes a release: a brief `Release <repo>: push <base> <old>..<new>`
    listing the plans, commits, the workflows and deploys a push starts,
    migrations and checks. Details: [Release train](daemon-ops.md#release-train).
11. **Push.** Only your **Push** answer pushes. The daemon reads both tips
    again, refuses if either moved since the brief, then runs a plain `git
    push` (never forced). The push is what starts the remote's CI and
    deploys; Sambl does not run them itself. A workspace can also name
    pre-push, deploy and post-push commands for a release by SHA
    ([Production](daemon-ops.md#production)); those also run only after
    your Push.

## 2. The four levels

Each step runs at one level, least to most testing:

| Level | What the worker runs |
| --- | --- |
| **Hotfix** | Build or type-check the changed packages, plus one test that reproduces the bug. No fmt, lint or e2e. |
| **Change only** | Build, fmt, lint, the new tests and the existing tests of the touched modules. The built-in default. |
| **Affected** | Change only, plus the full test suites of every changed package. |
| **Full** | All test suites, plus the e2e checks relevant to the step. |

The commands for each level come from the workspace's test-commands
knowledge (section 3); a step at Affected runs the Change only list and the
Affected list. The full suites and e2e scripts run once per plan, in Verify
plan, instead of after every step.

**Presets.** When you create a plan you pick one:

| Preset | In short |
| --- | --- |
| **Normal** | Writes nothing: the plan follows Settings and the workspace (built in: change only per step, full suites + e2e before landing). |
| **Hotfix** | Hotfix level and max, full suites **after** landing, no real-agent checks, 5 min budget. |
| **Careful** | Affected level and min, full suites + e2e before landing. |
| **Release** | Full level, min and max; full suites + e2e before landing; real-agent checks in every step. |

**Where a value comes from.** Every testing value (level, min and max,
final verification, budgets, limits) goes through a chain of layers. A
layer sets only what it wants; the rest follows the layer above, and the
most specific value that is set wins.

```mermaid
flowchart LR
  b["Built-in"] --> s["Settings<br/>all workspaces"] --> w["Workspace"] --> p["Plan<br/>(a preset writes here)"] --> st["Step<br/>level chip or --test-level"]
```

For example, a plan's max level Hotfix beats a workspace's min level
Affected. Every editor shows the effective value and its source, such as
"Change only (from workspace)". Details:
[Where the values come from](testing-levels.md#where-the-values-come-from)
and [Plan presets](testing-levels.md#plan-presets).

## 3. Per workspace: test commands and risky paths

What to run at each level, and which files need more than the orchestrator
might guess, are **workspace knowledge**: entries in the knowledge panel
(the book icon next to the workspace), accepted by you, an orchestrator or
auto-accept. So every workspace has its own lists. Two real workspaces,
read on 2026-12-05 with `sambl workspace knowledge show` (read only):

**sambl** (this repo)

- Test commands: 2 entries with 28 commands. The main list (kn-79372, the
  version on main) has 4 at change-only (for example `cargo fmt --all --
  --check` and `cargo test -p {changed_packages} --lib -- {test_filter}`),
  4 at affected, 8 at full (among them the whole Rust and UI suites, clippy,
  and the public-export leak gate), 4 e2e scripts and 2 real-agent checks. A second
  entry (kn-357720) covers the phone app in `apps/mobile`: 5 at full and 1
  e2e script.
- Risky paths: 2 active, both at min level affected:
  `packages/daemon/src/brief*.rs` and `packages/cli/src/main.rs`. A third,
  `docs/investigations/oom-2026-12-04.md` (affected), was proposed today on
  another plan's branch and counts only for that plan until it lands.

**booking** (a web app with its API, marketing site and two small repos)

- Test commands: 6 entries with 19 commands, one entry per repo plus a
  hotfix entry for the web app. The web app's entry has 3 at change-only
  (type-check, the specs related to the change, an admin-capabilities
  test), 1 at affected (`npm test`) and 2 at full (production build, slow
  browser specs); the hotfix entry has 2. The marketing site has 6 (build,
  checks, content lint, meta checks, Lighthouse CI, a browser e2e), the API
  3, and the other two repos 1 each.
- Risky paths: 5. `src/app/i18n/**` (min affected: new translation keys
  can break specs that only the full suite runs), the web app's
  `src/app/pages/home-app/home-app.page.ts` (affected),
  `src/app/services/api.service.ts` (affected: a new API call needs an
  entry in a coverage register that the affected suites check), the
  API's `index.ts` (affected: route registration) and the marketing site's
  `src/**` (min **full**: a step at affected passed, and Lighthouse CI
  failed later).

**How a miss becomes a risky path.** Many of these entries were not
written up front. They were learned:

```mermaid
flowchart TD
  a["A step runs at change-only<br/>and its checks pass"] --> b["Verify plan fails<br/>in a file that step changed"]
  b --> c["The fix agent traces it to the step:<br/>sambl workspace knowledge miss"]
  c --> d["Proposed risky path<br/>glob: the files' common folder<br/>min level: one above what ran"]
  d --> e{{"Accepted<br/>(you, the orchestrator or auto-accept)"}}
  e --> f["Next change to those files:<br/>the gate holds it to that level"]
```

Real examples: in plan run-18001 (Briefs), the step "Brief core" ran at
change-only and the whole Rust suite later failed in
`packages/daemon/src/briefs.rs` and `packages/cli/src/main.rs`; those two
misses are the sambl entries above. In booking, the home page entry and the
marketing site entry came the same way. Today's
`docs/investigations/oom-2026-12-04.md` entry is a miss too: a
change-only step wrote that file and the leak gate failed on it later. Details: [Risky paths](subplans-and-workspace-knowledge.md#risky-paths)
and [Recording misses](subplans-and-workspace-knowledge.md#recording-misses).

## 4. Reuse and skipping

Two things keep checks from running work that cannot have changed.

**Reuse by tree (Sambl, all workspaces).** Since plan run-370732 (on main),
a check command is not run again when an earlier check of the same
workspace, in any plan, already passed the same command at the same Git
trees, with the same version of the test-commands entry and at the same or
a higher level, within 14 days. The step then reads `unchanged since
check-N (passed at <level>, <when>)` and takes no slot. A stage check
hashes its checkout as it is, uncommitted files included. Only real passes
count: failed, interrupted, cancelled, timed-out and memory-capped runs
never do.

```mermaid
flowchart LR
  q["Command about to run"] --> k{"Same command, same trees,<br/>same entry version, level at least as high,<br/>passed within 14 days?"}
  k -- "yes" --> r["Skipped:<br/>unchanged since check-N"]
  k -- "no" --> run["Runs"]
```

A plan's first verification, `sambl check run --no-reuse`, and `sambl check
rerun --check <id> --full` always run everything. Details:
[Checks, "Reuse by tree"](daemon-ops.md#checks).

**Skip-if-untouched (booking's own scripts).** booking puts a guard in
front of most commands: `node scripts/skip-if-untouched.cjs <repo> ||
<command>`. Below full, when `SAMBL_CHECK_LEVEL` is set and the repo has no
change against the plan base (`SAMBL_BASE_<REPO>`), it skips the command;
at full, or with no level, the command runs. Its change-only tests also
pick only the specs related to the changed files by import graph. This is
the workspace's script using the variables Sambl gives every check; Sambl
itself only provides the variables.

**Faster sambl checks: in progress, not live.** Plan run-397822 ("Faster
sambl checks: run only what a change reaches (like booking)") is running
as this is written. It brings path guards like booking's to sambl's own
test commands. Its new version of the test-commands entry waits on that
plan's branch; until the plan lands, sambl's checks run as described above.

## 5. Where you decide

- **Briefs.** Agents ask through briefs, written to be answered on a phone:
  a one-line question, a few lines of context, choices with a
  recommendation. A worker's brief goes to its plan's orchestrator first,
  which answers it or hands it to you with a note; kinds a person must
  decide (approval, merge, deploy, migration, credentials, login) come
  straight to you. Answers you give are recorded as decisions.
- **Steps and knowledge.** Depending on the plan's Autonomy, proposed steps
  and knowledge wait for you or are accepted on their own.
- **Risky paths above a plan's max level**: allow the higher level or
  accept the risk (section 1, check 2).
- **Land.** The land brief comes to you; landing never pushes.
- **After-landing failures**: fix in this plan or in a new plan.
- **Push.** A release brief has no default and no timeout. Only your
  **Push** answer pushes; an agent's answer is refused.

**The Coordinator.** Every workspace has a standing role, the Coordinator,
next to its plans ([ADR-008](adr/008-standing-roles.md)). It routes
messages no plan owns, orders and starts plans, saves your decisions and
rules, reviews knowledge after landing, and proposes releases. It has no
writable checkout: it never edits code or commits, and it never pushes; it
asks you (a brief) before any push or release, before a plan you did not
obviously start, and before anything that costs money, touches credentials
or deletes data. A standing role owns work that never finishes and belongs
to no single plan (a plan ends when it lands); the Coordinator is the one
every workspace has. Details:
[Roles](daemon-ops.md#roles).

## 6. Known gaps

Stated plainly, as of 2026-12-05:

- **Checks prove only what the tests cover.** The gates in the flow are
  test runs. A passing Verify plan means the listed commands passed, not
  that the code is right where no test looks.
- **Nothing compares a step's diff with its spec.** Workers report what
  they did and orchestrators read the reports, but no check asks whether
  the change does what the step's spec asked. A spec check once per plan,
  before Verify, was raised on 2026-12-05 and set aside; it comes back if
  spec misses keep happening.
- **Commands not in the test-commands list are not run.** Verify plan runs
  the workspace's lists and nothing else. In sambl, the public-export leak
  gate was in no list, so plan run-333685 turned it red without anyone
  seeing it until run-365904 fixed it (2026-12-01); it is in the full list
  now.
- **Risky paths are learned after the fact.** A file gets a risky path
  after a miss, so the first miss in a new area still reaches Verify plan.
- **Reuse trusts the tree.** A change outside the repo (a tool version, the
  environment) does not change the tree, so a reused pass can hide it; run
  `--no-reuse` when that matters.
- **Load flakes.** On a busy machine, timing-sensitive tests fail in the
  full suites and pass alone. The workspace knowledge treats such failures
  as bugs until shown otherwise and lists the known ones; rerun the
  failing targets before blaming a change.
