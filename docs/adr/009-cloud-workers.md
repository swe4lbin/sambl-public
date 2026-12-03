# ADR-009: Cloud workers: a stage's agent as a Claude Code cloud session

Status: accepted (plan run-333685). The user approved the recommended
picks of "Decisions for the user" on 2026-11-26 (brief-333738). One real
cloud session was started for the spike on 2026-11-27 (section "Spike
run"); everything else is designed against the fake. Every claim about
Claude Code is marked (section "Claude Code facts").
Date: 2026-11-26, spike 2026-11-27

## Context

Every Sambl worker today is a local process: `launch_worker`
(`packages/daemon/src/lib.rs`) builds the worker brief
(`worker_brief_with_knowledge`), and `spawn_session` starts `claude` or
`omp` in a ConPTY pane, in a checkout `prepare_worker_checkout`
(`packages/daemon/src/prepare.rs`) made or recycled on C:. The agent talks
back with the `sambl` CLI (`sambl worker heartbeat|progress|ask|done`,
`sambl brief ask`; `cmd_worker` in `packages/cli/src/main.rs`), which
reaches the daemon over HTTP on this PC. Each pane costs RAM (about
0.3-0.5 GB per Claude pane, see ADR-008), each isolated checkout costs disk
(booking's `.angular` cache alone is 16 GB per checkout), and C: is about
97 % full. Checks queue for one heavy slot (`GlobalSettings::max_heavy_jobs`,
ADR-007).

Claude Code 2.1.283 (installed here, `claude --version`) can run a session
on an Anthropic-managed VM (`claude --cloud "<task>"`). The VM costs nothing
extra, but its tokens count against the same plan limits as every local
pane. So a cloud worker saves this PC's CPU, RAM, disk and pane slots; it
does not save usage.

Goal: a stage (or every stage of a plan) can run its worker as a cloud
session instead of a local pane, behind a setting that is off by default,
without secrets leaving the machine, and with the work merged into the plan
branch and checked here as today. Non-goals: cloud orchestrators or roles,
cloud final verification, multi-repo sessions.

## Claude Code facts (2.1.283, native Windows)

Markers: **[doc]** documented, with the page; **[help]** seen in
`claude --help` or a subcommand's `--help` (run here); **[install]** read in
the strings of the installed binary
(`%APPDATA%\npm\node_modules\@anthropic-ai\claude-code\bin\claude.exe`,
`grep -a`), never executed; **[verified 2026-11-27]** seen in the spike's
real session (section "Spike run", output quoted); **[assumed]** not
verifiable without a real session and not checked by the spike.
`claude --cloud --help` and `claude --teleport --help` print the
general help only. Pages are under `https://code.claude.com/docs/en/`:
`claude-code-on-the-web` (W), `cloud-environments` (E), `cli-reference`
(R), `settings` (S), `web-quickstart` (Q), `routines` (T),
`self-hosted-environments-testing` (H), `cross-session-messaging` (X),
`env-vars` (V).

Starting a session
- F1 [help] `--cloud [description|session_id|url]`: "Create a cloud
  session with the given description, or attach to an existing one by
  session ID or claude.ai/code URL". `--remote` is not in the help list;
  [doc W] it is "a deprecated alias".
- F2 [doc W] "The cloud VM clones your current directory's GitHub remote at
  your current branch, not your local checkout, so push first". One
  repository per session. [verified 2026-11-27] started from a plain clone
  of origin at `main`, the VM had `origin https://github.com/swe4lbin/sambl`
  and `main` at the same commit (`45a0e14`); nothing else of the local
  clone was needed.
- F3 [doc W/R] Session ids look like `session_...` or `cse_...`, or the
  `claude.ai/code/<id>` URL. [doc E/S] Inside the VM the id is in
  `CLAUDE_CODE_REMOTE_SESSION_ID`, and `CLAUDE_CODE_REMOTE=true`.
  [verified 2026-11-27] id `session_01AbCdEfGhIjKlMnOpQrStUv`; the VM had
  `CLAUDE_CODE_REMOTE=true`, `CLAUDE_CODE_REMOTE_ENVIRONMENT_TYPE=cloud_default`
  and four more `CLAUDE_CODE_REMOTE_*` variables (`_SESSION_ID`, `_SDK_URL`,
  `_HERMETIC_MODE`, `_SEND_KEEPALIVES`; values not recorded).
- F4 [verified 2026-11-27] Without a terminal it refuses at once (exit 1,
  nothing created): `Error: --cloud requires an interactive terminal.
  Non-interactive invocations (piped stdout, --init-only, --sdk-url) run
  locally and would silently ignore --cloud. Drop --cloud, or run from a
  TTY.` In a ConPTY it first shows Claude Code's folder trust dialog when
  the folder is new to it (as for any local session), then prints three
  lines and exits 0 by itself, 11 s after the start, with no checklist and
  no interactive session:
  `Created cloud session: Cloud VM infrastructure spike` (a title it made
  from the task), `View: https://claude.ai/code/session_01AbCd...?from=cli&m=0`,
  `Resume with: claude --teleport session_01AbCd...`. Without the GitHub App
  (F16) it ran about 60 s and failed, exit 1, no session:
  `Error: Repo is too large to teleport. Please set up GitHub on
  https://claude.ai/code`. [install] `-n/--name` names a session.
- F5 [help] `--environment <ccpool_...>` starts a session on a
  self-hosted environment.

Follow-ups
- F6 [doc W] `claude -p "<msg>" --cloud <session-id>` "queues the message
  into the session and exits without waiting for a reply"; stdin works.
  `--output-format json` prints `{ok, session_id, url}` or
  `{ok: false, session_id, error}`; `stream-json` is not supported; an
  archived session refuses new messages. [install] the headless path writes
  `{ok:true,session_id,url}` or "Sent to cloud session." and
  "Error: failed to send message to cloud session <id>: <reason>".
  [verified 2026-11-27] `claude -p "..." --cloud session_01AbCd...
  --output-format json` printed
  `{"ok":true,"session_id":"session_01AbCd...","url":"https://claude.ai/code/session_01AbCd...?from=cli&m=0"}`
  on stdout, nothing on stderr, exit 0, and returned after 5.4 s; it works
  without a terminal. The warm session acted on it at once: its commit is
  3 s after the command returned, on the remote within 23 s.
- F7 [doc W] without `-p`, attaching says "Attaching to an existing cloud
  session is not enabled for your account"; [install] the same string.

Status and transcript
- F8 [doc W] Sessions are listed only interactively: `/tasks` (then `t` to
  teleport) or the `claude --teleport` picker. No list, status or
  transcript command with JSON output and no REST API are documented.
- F9 [help] `claude agents --json` "Print active sessions (interactive and
  background) as a JSON array". Run here, every entry has a local `pid`,
  `cwd`, `kind: "interactive"`, `sessionId`, `status`. [verified
  2026-11-27] the running cloud session is not in it, nor in
  `claude agents --json --all` (13 entries, all `kind: "interactive"`
  local panes). No CLI lists a cloud session with a state.
- F10 [doc X] A local session with Remote Control can message a cloud
  session, but the cloud session "can't use `SendMessage` to answer";
  replies are read in its transcript on claude.ai.
- F11 [doc T] The only documented API that creates a cloud session is a
  routine's fire endpoint
  (`POST https://api.anthropic.com/v1/claude_code/routines/<trig_id>/fire`,
  beta header), returning `claude_code_session_id`; 30 fires per hour per
  routine. No status API.

Results
- F12 [doc Q] "when Claude reaches a stopping point, it pushes its branch
  to GitHub." PRs are made by hand in the web UI [doc W]. [verified
  2026-11-27] the spike's pushes went through, as plain fast-forwards
  (the follow-up's status commit has the first one as parent); no PR was
  opened.
- F13 [doc T] For routines, Claude pushes "to a branch prefixed with
  `claude/` unless your prompt directs it to push to another branch".
  [verified 2026-11-27] the same holds for `--cloud` sessions when the
  prompt gives the push command: the VM's work tree is on a branch the
  harness made, `claude/cloud-vm-spike-icp2xa` (slug of the title plus a
  random suffix, with a local `origin/claude/...` tracking ref), and the
  agent pushed with the prompt's explicit refspecs
  (`git push origin HEAD:refs/heads/sambl/cloud/spike/run-333685-result`).
  The `claude/...` branch itself was never pushed (`git ls-remote origin
  'refs/heads/claude/*'` stayed empty). So the brief must give the full
  push command; a bare `git push` would publish the `claude/` branch.
- F14 [doc E/W] The GitHub proxy "rejects branch deletions and pushes of
  anything other than a branch ... It doesn't limit which branches a push
  can update." GraphQL is blocked (`gh pr` fails).
- F15 [doc W] `claude --teleport <id>` needs a clean git state, the same
  repository (not a fork), the session's branch pushed, and the same
  account; the fetch never prompts. [help] `--teleport [session]`.
- F16 [doc W] GitHub access: the Claude GitHub App (public repos, and
  private repos it is installed on) or `/web-setup` (uploads the user's
  `gh` token). [verified 2026-11-27] neither was set up for
  `swe4lbin/sambl` (private): `claude --cloud` fell back to the bundle and
  failed (F4, F22). The user installed the Claude GitHub App on the repo
  (brief-333836, 2026-11-27); the next start cloned from GitHub and
  pushed through it. [doc W] `/web-setup` alone would not have helped: the
  bundle is used whenever the App is not installed. `/web-setup` was not
  tried. The CLI shows no way to check the App beforehand (`gh api
  user/installations` needs an App token).

VM lifecycle
- F17 [doc E] 4 vCPUs, 16 GB RAM, 30 GB disk, Ubuntu 24.04; network none,
  limited (allowlist, the default) or full; GitHub goes through a proxy.
  Setup scripts up to 64 KB, cached about 7 days. Environment variables are
  set per environment and readable by everyone who uses it. [verified
  2026-11-27] `nproc` 4, `free -g` 15 total / 14 free, no swap, `uname`
  `Linux vm 6.18.44-fc-v880 ... x86_64`; `df -h /` showed a 252G device
  with 60G available (more than the documented 30 GB). The Default
  environment (`cloud_default`) reached https://github.com and
  https://crates.io through an egress proxy (`HTTP/1.1 200 Connection
  Established` from the proxy, then the hosts' own answers).
- F18 [doc E] "after a few minutes without activity, a session's VM pauses
  with its files saved, and a paused VM can later be reclaimed." [doc W]
  after a reclaim the next message gets a fresh VM with the conversation
  back; running commands, subagents and loops are gone. Exact times and a
  maximum session length are not documented. [verified 2026-11-27] after
  31 idle minutes a follow-up found a VM that had just booted
  (`uptime -s` 08:06:21, the second the message arrived) with its files
  saved: same work tree (the orphan status branch checked out, HEAD
  `3d92ebd`), local branches kept. It answered as fast as a warm one
  (follow-up returned in 3 s, its commit 11 s later). [assumed] a real
  reclaim (fresh VM, files lost) happens later than 31 minutes; when, and
  whether the fresh VM starts from the pushed branch or the original
  one, stayed unverified.
- F19 [doc S/E] The repository's `.claude/settings.json` hooks and
  permissions apply in single-repo sessions; user settings
  (`~/.claude/settings.json`, `settings.local.json`) are not read;
  SessionStart hooks run on every start and resume. (sambl has no
  `.claude/` folder.)
- F20 [assumed] The VM cannot reach this PC: the daemon listens locally
  and on the tailnet (`packages/daemon/src/remote.rs`, `tailscale.rs`,
  `docs/remote-access.md`), and inbound routes to a home PC are not
  documented. Exposing the daemon to the internet for the VM is out of the
  question. So a cloud worker can never run `sambl`.

Bundle mode
- F21 [doc W] A git bundle is uploaded instead of cloning when the repo has
  no git remote or the GitHub App is not installed; `CCR_FORCE_BUNDLE=1`
  forces it [doc V]. It holds the full history of all branches plus
  uncommitted changes to tracked files; untracked files are left out. It
  must be under 100 MB: over that it falls back to the current branch, then
  to a squashed snapshot, then fails. On native Windows "uncommitted
  changes to tracked files upload as they are, whatever the file's name",
  and the `.env`/key-file filter is skipped. A bundled session can push
  only where the GitHub connection has push access. [install] the binary
  names `CCR_FORCE_BUNDLE`, `CCR_ENABLE_BUNDLE`, `CLAUDE_CODE_LEGACY_BUNDLE`
  and the tiers ("bundling a snapshot of the working tree, without
  history"). [verified 2026-11-27] the bundle path is taken for a
  github.com repo whose App is missing, without `CCR_FORCE_BUNDLE` (F16).
- F22 Measured here (local only, nothing uploaded): `git bundle create`
  of HEAD alone is 140 MB; `git archive HEAD | gzip` is 123 MB
  (`docs/mockups` 78 MB and `docs/verification` 55 MB of the 150 MB of
  tracked files). [verified 2026-11-27] battle fits none of the tiers: a
  start from a clean clone without the GitHub App failed after about 60 s
  with `Error: Repo is too large to teleport` (F4). Option A of section 1
  is ruled out for this repository.

Usage
- F23 [doc W] A cloud session "counts toward your plan's usage limits
  alongside the rest of your Claude and Claude Code usage, and there's no
  separate charge for the cloud VM"; parallel tasks use limits "more ...
  proportionately". No number of concurrent sessions is documented; [doc T]
  routines mention "the limit for tasks Claude can work on at the same
  time". [assumed] how a cloud session behaves when the limit is hit, and
  that Sambl cannot read the usage meter (the spike's session was too
  small to show anything; nothing in its output names usage).

## Spike run (2026-11-26/27, stage attempt-333833)

One real cloud session, approved in brief-333738; nothing pushed by
Sambl or the worker, only by the session, only `sambl/cloud/spike/*`.

- Prerequisites: Claude Code 2.1.283; GitHub Actions enabled on the
  private `swe4lbin/sambl` (`{"enabled":true,"allowed_actions":"all"}`);
  last runs: three failed `ci` runs on `main` (2026-10-05 to 2026-11-25).
- Source: a plain `git clone --branch main` of origin into the worker's
  scratch dir (`main` = `45a0e14`), started from a ConPTY (a small
  pywinpty driver) with the `SAMBL_*`, `CLAUDE*`, `ANTHROPIC*` variables
  removed. No `CCR_FORCE_BUNDLE`.
- 2026-11-26 21:43 UTC, piped start: refused, F4. 21:44: ConPTY start:
  trust dialog (answered "Yes, I trust this folder"), then after ~60 s
  `Error: Repo is too large to teleport. Please set up GitHub on
  https://claude.ai/code`, exit 1, no session (F16, F22). Login brief
  brief-333836 to the user; they installed the Claude GitHub App.
- 2026-11-27 07:32:19 UTC, the one session: three lines and exit 0 after
  11 s (F4), `session_01AbCdEfGhIjKlMnOpQrStUv`. The session committed the
  `ci.yml` filter (07:32:50) and `docs/spike/cloud-vm.md` (07:33:07),
  pushed `sambl/cloud/spike/run-333685-result` (on the remote by 07:33:14,
  < 55 s after the start), then an orphan `status.json` commit (07:33:13)
  pushed as `sambl/cloud/spike/run-333685-status` (seen at the next
  `ls-remote`, 07:33:50). Its note: "Pushed ... (CI branches-ignore commit
  + docs/spike/cloud-vm.md); odd: curl head -1 shows only the egress proxy
  CONNECT line (origins answered 400/403) ...".
- Follow-up 1, 07:34:38: `{"ok":true,...}` after 5.4 s (F6); status
  branch moved to `3d92ebd` (parent `42054ba`, note + `follow-up-ok`),
  committed 07:34:46, on the remote by 07:35:06.
- Follow-up 2, 08:06:20, after 31 idle minutes: `{"ok":true,...}` after
  3 s; status branch moved to `259c8f2` (parent `3d92ebd`, committed
  08:06:34, on the remote by 08:06:43). Its note: "reclaim:
  boot=2026-11-27 08:06:21; branch=spike-status; head=3d92ebd;
  files=docs/spike/cloud-vm.md absent from work tree (orphan status branch
  checked out; still committed on claude/cloud-vm-spike-icp2xa),
  status.json present; local branches kept=yes": a paused VM resumed with
  its disk, not a reclaim (F18). The session had committed its result on
  the harness branch `claude/cloud-vm-spike-icp2xa` and pushed it only
  under the prompt's name.
- No GitHub Actions run started (`gh run list` unchanged), nothing to
  cancel. No `claude/*` branch on the remote.
- The result came back with `git fetch origin
  sambl/cloud/spike/run-333685-result` as a remote-tracking ref in the
  plan checkout, not merged. Its diff against `main`: `.github/workflows/ci.yml`
  +2 (the same `branches-ignore` lines as `e6b074a`) and
  `docs/spike/cloud-vm.md` +71 (the VM facts quoted in F3, F13, F17).
- Left on GitHub for the user to delete (Sambl never deletes):
  `sambl/cloud/spike/run-333685-result`, `sambl/cloud/spike/run-333685-status`.
  The session stays in the claude.ai/code list until archived there.

## Decision

### 1. Getting the plan's code to the VM: push a dedicated branch

Three ways were looked at:

- **A. Bundle upload** (`CCR_FORCE_BUNDLE=1` from a clean single-branch
  clone in scratch). Sambl pushes nothing itself. But battle's single-branch
  bundle is 140 MB and its snapshot 123 MB (F22), over the 100 MB limit, so
  it fails for this repository unless the screenshots leave the tree (seen
  in the spike: "Repo is too large to teleport"). And it
  does not keep the plan's code off GitHub: the session pushes its result
  branch (F12), whose history holds the plan's unlanded commits (or, from
  the snapshot tier, the whole tree). It moves the push from Sambl to the
  VM; it does not avoid it.
- **B. Push the plan branch** `sambl/plan/<ws>/<run>`. Simple, but the plan
  branch moves with every stage and Land; once on GitHub, the user's
  branch list fills with half-done plans, and a push of it is easily read
  as "this plan is published".
- **C. Push a dedicated branch per attempt** `sambl/cloud/<run>/<attempt>`
  (recommended): a commit on top of the plan tip that adds only the brief
  file (section 3), pushed to `origin` with an explicit refspec
  (`git push origin <sha>:refs/heads/sambl/cloud/<run>/<attempt>`), never a
  force push, never another ref. The session then starts from a checkout at
  that branch (F2: the documented, non-bundle path). Only objects that
  `origin` lacks travel: the plan's new commits since `origin/<base>`.
  This path needs the Claude GitHub App installed on the repository
  (F16): without it Claude Code silently switches to the bundle (option A)
  and, for a repository as large as battle, fails.

The push code exists already for the release train (`push` in
`packages/daemon/src/release.rs`, run only on the user's Push answer); the
cloud push is a second caller with its own refspec rule: it refuses any
destination outside `refs/heads/sambl/cloud/`. The CLI help that says
Sambl never pushes (`sambl plan land ... local only, never pushes` in
`packages/cli/src/main.rs`) gains "cloud workers push only `sambl/cloud/*`
branches".

**What runs on GitHub on such a push** (`.github/workflows/ci.yml`): the
workflow triggers on `push:` and `pull_request:` with no branch filter, so
every pushed branch runs it: jobs `rust` and `ui`, each on `windows-latest`
and `macos-latest` (four jobs: fmt, clippy, schema check, the full
`cargo test --workspace`, UI install, tsc, `pnpm test`, lint, gen:wire,
build, playwright shots). It uses no secrets (only the default token of
`actions/checkout`), has no `environment:`, no deploy step and no other
workflow file exists. The header says it was "Not run on GitHub yet". The
session's own pushes (its result and status branches, section 3) trigger it
too, in every option above. So build stage 1 adds
`branches-ignore: ['sambl/cloud/**', 'claude/**']` to both triggers; GitHub
reads the workflow from the pushed commit, so it takes effect once that
change is in the plan branches being pushed (after it lands on main).
[verified 2026-11-27] With Actions enabled on the repository
(`gh api repos/swe4lbin/sambl/actions/permissions`: `"enabled":true`),
the spike session's first commit added the filter on top of `main` and
its result branch ran no workflow (`gh run list` showed only the older
`main` runs); the status branch is an orphan without `.github/` and ran
none either (section 3). macOS minutes on a private repository are billed at a multiple of Linux
minutes by GitHub (GitHub's billing rules, not checked here).

For every push the daemon asks the land preview's reader first:
`push_triggers` and `may_deploy` in `packages/daemon/src/deploy.rs` (rules
in `docs/plan-branches.md`, "Deploy trigger detection"), on the brief
commit for the two branch names whose commits carry the tree (the base
and `-result`, section 2; the `-status` branch is an orphan with an empty
tree, section 3, so no workflow can run on it). A workflow that may deploy, or
one it cannot classify, refuses the push (preflight rule 5, section 4);
plain CI shows in the approval brief as "a push runs: ci (rust, ui)". This
matters more for a web app (`acme-web/.github/workflows/deploy.yml` deploys on
push to `master`) than for sambl.

**Approval.** Once per workspace: turning cloud workers on for a workspace
asks an approval brief (`--kind approval`, to the user): "Sambl may push
`sambl/cloud/*` branches of <repo> to <origin URL>, and cloud sessions push
their result branches there." The same brief says that the Claude GitHub
App must be installed on the repository (link https://github.com/apps/claude,
"Only select repositories"), since Sambl cannot check that beforehand
(F16) and a start without it fails or uploads a bundle. The answer is
stored with the workspace setting (section 6). Per stage: choosing "cloud" for a stage is the
approval for that stage; the preflight (section 4) can still refuse.
Sambl never deletes the branches on GitHub (the proxy cannot either, F14);
the attempt record keeps their names and the UI lists them for the user to
delete by hand or with a GitHub rule.

### 2. Getting the work back: fetch, rebase off the brief commit, merge, check here

- The session pushes its work to the branch the brief names:
  `sambl/cloud/<run>/<attempt>-result` (F13, verified), based on the brief
  commit; WIP commits at every milestone so a reclaimed VM loses nothing
  (F18). Its work tree sits on a harness-made `claude/<slug>-<suffix>`
  branch, so the brief spells out the full command
  (`git push origin HEAD:refs/heads/sambl/cloud/<run>/<attempt>-result`)
  and says never to run a bare `git push`. The daemon looks only for the
  named branch; a `claude/*` branch that shows up anyway is listed for the
  user, never fetched or landed.
- When the status mailbox (section 3) says done, the daemon fetches that
  branch into a private ref: `git fetch origin
  refs/heads/sambl/cloud/<run>/<attempt>-result:refs/sambl/cloud/<attempt>`
  (no local branch; the existing fetch is `release.rs`'s
  `git fetch origin <base>`). It checks that the brief commit is an
  ancestor and that no later commit touches `.sambl-cloud/` or `.github/`
  (the brief says to leave both alone; a result that does goes back to the
  worker), replays
  the commits after the brief commit onto the plan commit the brief was
  built on (`git rebase --onto <base commit> <brief commit> <result>` in a
  scratch clone, or `git replay` where the installed git has it), and lands
  the replayed ref on the plan branch the way an isolated local worker's
  done lands its branch: `merge_done_attempt` and `land_on_plan_branch`
  (`packages/daemon/src/lib.rs`, merging with `merge_branch_into` in
  `packages/daemon/src/worktrees.rs`), with `record_pending_done` /
  `completion_events` / `settle_pending_dones`
  (`packages/daemon/src/reconcile.rs`) for crash safety and
  `hold_for_risky_paths` (`packages/daemon/src/risky.rs`) as today.
  `land_on_plan_branch` expects a registered worker checkout today
  (`worktrees::is_registered`); build stage 5 lets it land a ref instead.
- **Conflicts** (another stage moved the plan branch meanwhile): the land
  fails like a conflicting isolated worker's does, and the plan branch is
  untouched. The daemon then sends the session a follow-up (F6) naming the
  new plan tip, pushes a new base branch `sambl/cloud/<run>/<attempt>-base2`
  and asks it to rebase and push again; after one failed round the stage
  goes to needs-attention with "Resolve locally", which starts a normal
  local worker on the fetched result. Recommended over always resolving
  locally: the cloud worker knows its change.
- **Checks run here, as today.** The VM is Linux, and most of sambl's tests
  are Windows-only (ConPTY, `packages/natives`, cmd.exe); ADR-007 keeps the
  sambl workspace off the Linux host for that reason. After the land the
  daemon starts an intake check at the stage's testing level in the plan
  checkout (`start_check` / `start_attempt_check` in
  `packages/daemon/src/checks.rs`, same commands, slot, memory cap and log
  as a worker's `sambl check run`). The stage succeeds only when it passes.
  On failure the log tail goes to the session as a follow-up and the loop
  repeats (at most two rounds, then needs-attention). The worker itself may
  run what fits on Linux in the VM (formatting, `cargo check` of portable
  crates, UI vitest) and says so in its done summary. Final verification and
  after-landing checks are unchanged.

### 3. Status and messages: a git mailbox, polled

The VM cannot call `sambl` (F20), there is no status API (F8, F11), and
`--teleport` is interactive and rewrites a checkout (F15). What the VM can
do is push branches (F12, F14), and what Sambl can do without spending
usage is read refs. So:

- **Status branch** `sambl/cloud/<run>/<attempt>-status`: an orphan
  branch (`git switch --orphan`, empty tree; the spike's orphan
  `status.json` branch worked, F12) so it carries no `.github/` and runs no
  workflow in any repository, whatever its triggers; then append-only empty
  commits (`git commit --allow-empty`), one per event, pushed by the agent
  with an explicit refspec as for the result branch.
  The message is the event, one line plus trailers:
  - `Sambl-Event: started` with `Sambl-Session: <CLAUDE_CODE_REMOTE_SESSION_ID>` (F3);
  - `Sambl-Event: progress` with `Sambl-Progress: 0.4` (maps to
    `WorkerProgress`, and its time to `WorkerHeartbeat`);
  - `Sambl-Event: ask` with the question in the body and optional
    `Sambl-Choice:` lines (maps to `sambl worker ask` / `brief ask`:
    `Command::BriefCreate` in `packages/daemon/src/briefs.rs`, from the
    attempt as if the agent had sent it); the agent then ends its turn;
  - `Sambl-Event: done` with `Sambl-Outcome: succeeded|failed` and the
    summary in the body (maps to `WorkerDone`, then section 2).
- **Polling.** One `git ls-remote origin 'refs/heads/sambl/cloud/*'` per
  workspace every `poll_seconds` (default 60) while a cloud attempt runs,
  off the daemon lock (the prepare thread pattern, `prepare::Access` in
  `packages/daemon/src/prepare.rs`); a moved status ref is fetched and its
  new commits applied in order, idempotent by commit id. No usage is spent.
  In the spike the whole tiny task ran in under a minute (result commit
  48 s, status commit 54 s after the start command began), so one poll
  interval dominates the latency of short stages.
- **Messages to the worker** (orchestrator messages, brief answers, nudges,
  knowledge updates): `claude -p "<text>" --cloud <session> --output-format
  json` (F6) instead of typing into a pane. This replaces `submit` /
  `send_to_agent` in `packages/daemon/src/deliver.rs` for a cloud attempt:
  `{ok:true}` is delivered (there is no input box, no
  `confirm_submits`), `ok:false` retries twice, then an attention item.
  It runs headless, no pane needed, and returns in seconds (F6,
  verified); it is still run off the daemon lock with a 60 s limit.
  The 1500-character cut does not apply; long text is sent whole. Five or
  more queued messages go as one digest, as today. Each follow-up wakes a
  paused VM (F18) and spends usage, so nudges are rarer than for panes.
- **Start and the session id.** The daemon runs `claude --cloud "<task>"`
  in a short-lived hidden pane: a ConPTY is required, a piped start is
  refused (F4, verified). It runs from a launcher clone kept per
  workspace (`<data dir>/cloud-launch/<workspace>/<repo>`, made once with
  `git clone --shared` of the workspace repo, `origin` set to the GitHub
  URL; before each start `git fetch origin <pushed branch>` and
  `git switch -C <pushed branch> --track origin/<pushed branch>`, because
  the session clones "your current directory's GitHub remote at your
  current branch", F2). The spike started from a plain clone on a branch
  that exists on origin; a `--shared` clone and a branch other than the
  default are untested ([doc W] the bundle path refuses `--shared`
  clones; if the GitHub path does too, the launcher clone is a plain one,
  made once). Keeping it saves the clone (44 s for a fresh
  one of sambl here) and answers Claude Code's folder trust dialog only
  once: the pane answers it like a worker pane's
  (`auto_accept_claude_trust`, extended to the launcher folder). It runs
  in a ConPTY of its own off the daemon lock (built: not `spawn_session`,
  see build stage 3), the task being
  one line: "Read `.sambl-cloud/brief.md` on this branch and follow it."
  (passing `-n "sambl <run>/<attempt>"` if `-n` turns out to name cloud
  sessions, [install] only). The pane exits by itself within seconds
  (11 s in the spike, exit 0); the daemon reads, from the screen
  (`packages/daemon/src/dialog.rs` screen helpers), the lines
  `Created cloud session: <title>` and
  `View: https://claude.ai/code/<session id>?...` and keeps the id and the
  URL without its query. A line starting `Error:` with a non-zero exit is
  a failed start: `Repo is too large to teleport` (the GitHub App is
  missing, F16) raises `cloud-start-failed` with the App install steps and
  "Run locally"; any other error the same with the line quoted. A failed
  start is never retried on its own (each try may spend usage). If the
  pane shows neither within two minutes, it is closed and the `started`
  status commit supplies the id.
- **Stall, timeout, reclaim.** No status commit for `worker_stall_minutes`:
  one nudge follow-up (`nudge_attempt`, `check_stalls` and `flag_stall` in
  `packages/daemon/src/stall.rs` gain a cloud branch: the signal is the
  status ref's last commit time, not pane output, CPU or HEAD). A second
  miss raises `worker-stalled` with the session link. A paused VM wakes on
  the next follow-up with its files (F18, seen after 31 minutes), so a
  question answered within the half hour finds the work tree as it was. A
  reclaimed VM (F18, later, unverified) looks like a stall; the nudge
  restores it, and the brief tells the agent to fetch its result branch
  first when it finds it on origin and its work tree lacks it. The stage's
  time budget and over-budget item stay as they are.
- **Cancel.** No documented way to stop or archive a cloud session from the
  CLI (`claude stop` is for local background sessions [help]). Cancel sends
  "Sambl cancelled this stage: stop and push nothing more", stops polling,
  marks the attempt Cancelled and shows the link so the user can archive it
  on claude.ai/code. Late pushes are ignored.
- **Pane-only machinery** stays off for cloud attempts: `poll_exits`,
  sleep/wake (`packages/daemon/src/sleep.rs`), restart resume
  (`restart_wake.rs`), PTY memory jobs, the Stop hook path
  (`agent_waiting` in `packages/daemon/src/waiting.rs`). A daemon restart
  resumes polling from the journal (session id, branch names, last applied
  status commit).

Rejected: reading the transcript through teleport (interactive, needs a
clean checkout, compacted messages missing); Remote Control cross-session
messaging (the cloud side cannot reply, F10); routines as the starter
(needs a routine per repo and an API token, no status either; F4 turned
out well, so it stays only a fallback); a tunnel from the VM to the
daemon.

### 4. Secrets: a preflight that refuses

Everything that leaves the machine is one commit Sambl built (the brief
commit on the plan tip) and one line of task text. The working tree never
travels: uncommitted and untracked files are not in a commit, so the
Windows bundle behaviour (F21) does not apply. Before the push the daemon
runs `cloud_preflight` (new, next to `secret_findings` / `refuse_secrets`
in `packages/daemon/src/knowledge.rs`, which it reuses) and refuses when:

1. a path in the commit's tree matches the deny list: `secrets.env`,
   `*.env` and `.env.*` (not `.env.example|.sample|.template`), `*.pem`,
   `*.key`, `*.p12`, `*.pfx`, `id_rsa*`, `id_ed25519*`, `id_ecdsa*`,
   `*credentials*.json`, `daemon-token`, `*-token`, `check-hosts/`,
   `*.kdbx`, `.npmrc` or `.pypirc` holding `_authToken`/`password`, plus
   the workspace's own `cloud_workers.deny_paths`;
2. a blob new to `origin` (`git rev-list --objects origin/<base>..<commit>`)
   gives `secret_findings` anything (private keys, AWS keys, GitHub, Slack,
   Stripe, `sk-` tokens, ...); history already on origin was published
   before and is not rescanned;
3. the brief text gives `refuse_secrets` anything (knowledge is screened
   already, the brief adds spec, notes and messages);
4. the remote URL is not `github.com`, or carries credentials
   (`https://user:token@...`);
5. a workflow in the commit would run on a push of a `sambl/cloud/*` name
   and `may_deploy` says it may deploy or cannot tell (section 1).

Sambl cannot police what the session pushes itself; the brief forbids
changing `.github/`, and the intake (section 2) refuses a result that
does, before anything lands.

A refusal names the kind and path, never the value, raises a
`cloud-preflight-refused` attention item with "Run locally", and pushes
nothing. Check-host keys and tokens live outside every repository
(`<data dir>/check-hosts/`, ADR-007 section 8), the daemon token in the data
dir; no Sambl environment variable (`SAMBL_*`, token) is given to the
launcher pane or written to the brief. Cloud environment variables
(F17) are the user's to set on claude.ai; Sambl never sets them. The scan is
a heuristic: it stops the known file kinds and token shapes, not every
secret; booking's `secrets.env` stays out because it is untracked, and a
tracked one is refused by rule 1.

### 5. Scope: one GitHub repo per stage, refuse otherwise

A cloud stage must touch exactly one repository (`stage_repos` in
`packages/daemon/src/multirepo.rs`) whose `origin` is on github.com. A
multi-repo stage (booking with several repos), a repo without `origin`, a
non-GitHub remote (results cannot come back, F21) or a repo the session
cannot push to is refused at dispatch with the reason in `exit_reason`
and an attention item with "Run locally". No silent fallback: the user
chose cloud to keep load off the PC, and a local run should be their call.
A plan-level "cloud" default skips such stages to local with a note
instead (a plan default is a preference, a stage choice is a decision).

### 6. Usage, caps and choosing local or cloud

- **Setting, off by default.** `GlobalSettings::cloud_workers:
  CloudWorkers { enabled: false, max_parallel: 2, poll_seconds: 60 }`
  (`packages/wire/src/lib.rs`, `#[serde(default)]`) and the workspace
  override `WorkspaceSettings::cloud_workers: Option<WorkspaceCloudWorkers
  { enabled, push_approved, deny_paths }>`; the CLI table in
  `packages/cli/src/settings.rs` gets the entries (its
  `every_wire_field_has_a_table_entry` test demands them).
- **Per stage.** `Stage::runs_on: Option<RunsOn>` (`Local` | `Cloud`,
  modelled on `CheckWhere` in `packages/wire/src/checks.rs`), on
  `PlanAddStage` / `PlanEditStage`; `PlanSettings::runs_on` for a plan
  default. CLI: `sambl plan add|edit --runs-on local|cloud`, `sambl plan
  settings --runs-on cloud`. UI: a Local/Cloud chip in `StepEditForm`
  (`packages/ui/src/StepDetail.tsx`) and `StepComposer.tsx` like
  `TestLevelChip.tsx`, shown only when the setting is on; a cloud attempt
  shows its session link, branch names and last status line instead of a
  terminal.
- **Caps.** Usage limits are per account, so `max_parallel` is machine
  wide; cloud attempts count against it, not against the local
  `worker_cap` (`lib.rs`), and never wait for memory or disk
  (`memory_wait_reason`, `prepare::ensure_disk_space`): they make no local
  checkout. A stage over the cap waits with a "cloud slot" reason, like
  `SLOT_WAIT`. Sambl cannot see the usage meter (F23): a start or follow-up
  that fails with a usage error puts the attempt in waiting with that
  reason and an attention item.

### 7. Checks in the cloud: not now

Could cloud VMs take load off the heavy-check slot, as a pool next to
ADR-007's host (`CheckWhere::Cloud`)? Feasible in principle, not worth it:

- 16 GB RAM (F17) is below booking's `ng test` / build peaks of 16-29 GB,
  the very checks that hold the slot for hours; sambl's own suite is
  Windows-only.
- Each check would be a Claude session spending usage on its turns, with
  no structured result: the outcome would come back through the git
  mailbox, the log as a pushed file. Each would push a snapshot to GitHub.
- Setup (npm ci, cargo build) would run on a fresh VM whenever the cache
  (about 7 days, F17) is cold, against ADR-007's warm checkouts.
- The remote Linux host of ADR-007 (now AWS) already moves booking's heavy
  checks off the PC with real slots and memory caps.

What cloud workers do save for checks: the worker's own builds and test
runs, and its isolated checkout on C:. The intake check (section 2) still
takes the slot, once per stage. Revisit if the AWS host goes away, or as a
self-hosted environment (F5) on that host, which keeps agents and checks on
one box.

### 8. The brief for a cloud worker

`worker_brief_with_knowledge` gets a cloud variant, written to
`.sambl-cloud/brief.md` in the brief commit: the stage spec, plan notes,
knowledge and testing section as today; no `sambl` commands; the mailbox
protocol of section 3 with exact branch names and commit message formats;
"push WIP commits to the result branch at each milestone" with the full
`git push origin HEAD:refs/heads/...` command for each branch and "never
a bare `git push`" (your work tree is on a `claude/...` branch, F13);
"never push to any other branch, never force-push"; "you run on Linux: run what works
there, the Windows checks run on the PC after you finish"; and the
reclaim rule. The brief passes `refuse_secrets` (section 4).

## Test strategy

- **Fake `claude --cloud`** in `packages/test-fakes` (the fake claude
  binary learns the flags, behind the existing fake marker the daemon
  requires in test mode): `--cloud "<task>"` refuses without a console
  with the real F4 error, shows a trust dialog in a folder it has not seen,
  then prints the three real lines (`Created cloud session: ...`,
  `View: https://claude.ai/code/session_fake...?from=cli&m=0`,
  `Resume with: ...`), exits 0, and leaves a background "VM"
  process that clones the pushed branch from a fake origin (a local bare
  repo; in test mode the daemon refuses any origin without the fake marker,
  like the fake ssh of ADR-007), reads the brief and plays a script from
  marker files: progress, ask, done, a conflicting result, silence (stall),
  reclaim (forgets its work tree), a usage error, a push to a forbidden
  branch, a pushed `claude/...` branch, and a `no-app` marker that fails
  the start with `Error: Repo is too large to teleport...` and exit 1.
  `-p "<msg>" --cloud <id> --output-format json` appends to the
  fake session's inbox and prints `{ok,...}`; an `archived` marker makes it
  `{ok:false,...}`.
- **Daemon tests** (new `packages/daemon/src/cloud_tests.rs`): preflight
  refusals for each deny rule and a planted token (no value in journal,
  logs or snapshot); refspec guard; the status mailbox mapping and its
  idempotence across a daemon restart; follow-up delivery and retries;
  land, conflict round and "Resolve locally"; intake check pass and fail
  rounds; caps and waiting reasons; cancel; disabled setting refuses.
- **CLI/UI/wire**: schema regeneration (`emit_schema`, gen:wire), CLI
  parsing, vitest for the chip and the cloud attempt card, an e2e script
  `packages/ui/scripts/verify-cloud-worker-e2e.mjs` on an isolated daemon
  with the fake.
- **A real session** only by hand after an approval brief (it spends
  usage): an `#[ignore]` test or a scripted run reading
  `SAMBL_REAL_CLOUD=1`.

## Build stages

Each stage is testable alone with the fake; none needs a real session.

1. **Setting, stage field, refusal.** `CloudWorkers` /
   `WorkspaceCloudWorkers` / `RunsOn` in `packages/wire/src/lib.rs`,
   schema and TS types, CLI flags and settings table, UI chip; dispatch
   refuses cloud stages unless enabled (reason in `exit_reason`). The
   `ci.yml` `branches-ignore` change (outside `docs/`, shown to the user in
   the brief). Done (`e6b074a`); the spike showed the filter works once it
   is in the pushed commit.
2. **Preflight and push.** `cloud_preflight` (pure, unit tests), the brief
   commit (temporary index, like `snapshot_commit` in
   `packages/daemon/src/check_host/sync.rs`), the guarded push (refspec
   rule, deploy check through `deploy.rs`) into a local bare repo standing
   in for GitHub (the test-mode origin guard), the per-workspace approval
   brief. Done: `packages/daemon/src/cloud_push.rs` (preflight, brief
   commit under `refs/sambl/cloud-brief/<attempt>`, `guarded_push`; in test
   mode only a bare repo holding the `sambl-fake-origin` marker), the flow
   in `cloud::hold_cloud_stage` (base, approval, preflight, push once,
   recorded as `StageAttempt::cloud` by `CloudAttemptPushed`), the approval
   brief (`--kind approval`, Allow carries `CloudPushApprove`, refused when
   sent directly or answered by an agent; Not now is remembered and not
   asked again). The preflight runs on the plan tip plus the brief text
   (the brief commit adds only the brief), before the commit is made. Left
   for later: the workspace's own `cloud_workers.deny_paths` (rule 1), the
   `cloud-preflight-refused` attention item (the step's wait says it, with
   "run it locally"), and knowledge and the testing section in the cloud
   brief.
3. **Fake cloud and start.** The fake in `packages/test-fakes`, the
   per-workspace launcher clone and its trust answer, the launcher pane
   (ConPTY), session id capture from the `Created cloud session` / `View:`
   lines, failed starts (`Error:` line, exit code, the GitHub App case)
   without retry, the journal events
   (`CloudAttemptStarted { session, branches }`), restart recovery.
   Done: `packages/daemon/src/cloud_start.rs`. The fake is
   `packages/test-fakes/src/fake_cloud.rs` (the fake `claude` with
   `--cloud`; its modes and logs are files in the fake origin:
   `sambl-fake-cloud.txt` = `no-app` / `error <text>` / `quiet` / `hang` /
   `archived`, `sambl-fake-cloud-starts.txt`, `sambl-fake-cloud-inbox.txt`;
   it refuses any origin without the fake marker). The launcher is a
   ConPTY of its own run off the lock, not a journal pane: it has nothing
   to resume, wake or show later, so `spawn_session` (hooks, `SAMBL_*`
   variables, `AgentSpawned`) would only have to be undone. A start
   journals `CloudAttemptStarting` before the launcher runs; then
   `CloudAttemptStarted { session, url, branches }` (attempt running with
   no agent, stage running; the step view says "Running in the cloud" with
   the session link), or the attempt fails with `cloud start failed: <Error
   line>` and a `cloud-start-failed` attention item (the App's install
   steps for "Repo is too large to teleport"). A launcher that ends or
   times out (2 min) without a `View:` line, or a restart after
   `CloudAttemptStarting`, leaves the attempt running with its session
   unknown and a `cloud-start-unconfirmed` item: never started twice. The
   launcher's trust prompt is answered only for the launcher folder and
   only where the workspace auto-accepts it, else the start fails before
   anything is created. `-n` is not passed (unverified). Left for later:
   the attempt counts against the plan's local `worker_cap` until stage 6.
4. **Mailbox and messages.** The poller off the lock, status mapping to
   heartbeat/progress/brief/done, follow-up delivery in `deliver.rs`,
   stall and cancel. Done: `packages/daemon/src/cloud_mailbox.rs`, one
   round per maintenance tick (`http::maintain`). Every `poll_seconds`
   one `git ls-remote origin 'refs/heads/sambl/cloud/<run>/*'` per plan
   and repo, off the lock; a moved status branch is fetched into
   `refs/sambl/cloud-status/<attempt>` and its new commits are applied in
   order, each once (`CloudStatusApplied` keeps the last commit, so a
   restart applies nothing twice; late pushes of an ended attempt are
   ignored). The events are the commit trailers of the cloud brief (no
   `status.json`): `started` names a session the start did not show,
   `progress` is a heartbeat and the stage's progress, `ask` a question
   brief to the orchestrator asked as the stage (so the answer, a message
   to the stage, goes back to the session), `done` finishes the attempt as
   `worker done` does with the summary as its report (the work stays on
   the result branch, noted in the report, until stage 5), `failed` (or
   `done` with `Sambl-Outcome: failed`) fails it with the reason.
   Messages to a running cloud attempt's stage (message send, brief
   answers, nudges) go each round as one follow-up per session
   (`deliver::cloud_follow_up`: `claude -p ... --cloud <id> --output-format
   json` from the launcher clone, 60 s limit, delivered only on
   `{"ok":true}`, `CloudMessagesSent`); a failed one is retried after 15 s
   and 60 s and shown in a `cloud-delivery-failed` item, then given up
   (`CloudMessagesFailed`, the messages' `undeliverable`). A status branch
   quiet for `worker_stall_minutes` gets one nudge follow-up and
   `stalled_since`, then a `worker-stalled` item with the session link; an
   open question holds it off. A cloud attempt stopped by a pause with
   stop workers or its stage marked failed gets a last follow-up "Sambl
   cancelled this stage: stop and push nothing more", settles locally, and
   a `cloud-cancelled` item links the session to archive. Not built: a
   paused-VM wake check (the follow-up wakes it, F18).
5. **Landing back and intake check.** Fetch, rebase off the brief commit,
   `merge_done_attempt`, the intake check and its rounds, conflicts.
   Done: `packages/daemon/src/cloud_intake.rs`, one step of each mailbox
   round, Git between looks (the merge under the Git operations lock). A
   succeeded `done` keeps the attempt running and starts its intake
   (`CloudIntakeChanged`, `CloudAttempt::intake`: round, phase
   landing/checking/returned, result and landed commits, check, the
   pushed rebase branches). The `-result` branch is fetched into
   `refs/sambl/cloud/<attempt>` (never a local branch); it must descend
   from the brief commit, and no commit of the session's may change
   `.sambl-cloud/` or `.github/` (its entry there matches none of its
   parents'). Its commits are then copied without the brief
   (`strip_brief`: every tree loses `.sambl-cloud`, every brief commit
   becomes the plan commit it was built on; authors, dates and messages
   stay, so a second copy is the same commit, which makes a crash between
   the merge and its record harmless without `record_pending_done`). For a
   straight line of commits that is `git rebase --onto <base> <brief>
   <result>`; a merge of a later round's base stays a merge instead of
   replaying the plan's commits. The copy (`refs/sambl/cloud-land/
   <attempt>`) is merged into the plan branch in the plan checkout
   (`land_cloud_result`, where `merge_done_attempt` sends a cloud
   attempt; the plan branch is made first when no step made it). Then the
   intake check runs the workspace's test commands at the stage's level
   there, as the daemon's own `CheckPurpose::Attempt` check of the attempt
   (commands with worker placeholders skipped; none left passes with a
   note); a restart reruns an interrupted one. Pass: the attempt and stage
   finish as `worker done`, the report naming the landed commit and the
   check. A failed check, a refused result (not based on the brief commit,
   `.sambl-cloud/` or `.github/` changed, no commits, no result branch) or
   a conflict goes back to the session as a follow-up
   (`cloud_returned`), for `CLOUD_INTAKE_ROUNDS` = 2 rounds in all; then
   the attempt and stage fail with the check output or the reason, and
   the report says what is merged and where the work is. A conflict
   merges nothing (the merge is aborted, as a local worker's conflicting
   done); the plan's tip plus the same brief is pushed (same preflight and
   guarded push) as `<branch>-base2`, and the follow-up asks the session
   to merge it and resolve the conflict itself. A dirty plan checkout or
   a Git failure holds the landing with a `cloud-land-held` item and
   retries. A session busy being landed or checked is not nudged as
   stalled. Nothing deletes the remote branches or the local refs. Left
   out: the risky-path hold (`hold_for_risky_paths` waits on a live
   worker's answer), and "Resolve locally" as a button (the failure
   report says to run the step locally).
6. **Caps and UI.** `max_parallel`, waiting reasons, usage errors, the
   cloud attempt card and branch list, e2e script. Done; user docs in
   `docs/cloud-workers.md`. A cloud attempt holds a cloud slot from its
   push until it ends, machine wide (`cloud::cloud_slot_wait`); one over
   `max_parallel` waits unpushed ("Waiting for cloud: a free cloud slot:
   ...") and goes on when one frees (`retry_lifted_waits`). Cloud attempts
   no longer count against the plan's local `worker_cap` (dispatch loop,
   `started_workers`, a manual start). A start whose error reads as a usage
   limit (`cloud_start::is_usage_limit`; the real text is still unverified,
   F23) keeps the attempt waiting (`CloudStartHeld`, `start_held`) with a
   `cloud-usage-limit` item: "Start in the cloud again" (`CloudStartRetry`)
   or "Run locally"; never retried on its own, nor after a restart. Other
   failed starts still fail the step. "Run locally" is `StageRunLocally`
   (`sambl plan run-locally`): runs_on local, an unstarted cloud attempt
   cancelled, a failed step started again; refused while a session runs.
   Left over from stage 2, now built: `WorkspaceCloudWorkers::deny_paths`
   (`.gitignore`-like, preflight rule 1, `WorkspaceSetCloudDenyPaths`,
   `sambl workspace cloud --deny-paths`, the settings UI), the
   `cloud-preflight-refused` item (origin rules and every preflight rule;
   cleared by a push or Run locally), "Ask again" after Not now
   (`CloudPushAskAgain` sets `push_asked_again_at`; declines answered
   before it no longer hold), and the testing section and workspace
   knowledge in the cloud brief (the local worker's, without its `sambl`
   lines). From stage 4: the quiet-branch nudge is the wake follow-up and
   is journaled (`CloudWakeSent`, `wake_sent_at`), so a restart never sends
   it twice; the stall item follows one stall window after it. From stage
   5: a result touching a risky path above the attempt's level raises it
   (`AttemptTestLevelRaised`, `raise_cloud_risky_level`, even above the
   plan's max level: a check needs no worker) and the report says
   "Level raised to <level> for risky paths: ...". The step view shows the
   cloud card (state, session link, last status note from
   `CloudStatusApplied::note`, the branches to delete, Run locally / Start
   again), the composer and edit form an editable Local/Cloud chip when
   cloud workers are on for the workspace, and Settings the global and
   workspace cloud sections with the push approval state. Not listed:
   `claude/*` branches a session pushed on its own (the poll reads only
   `sambl/cloud/<run>/*`).

**One real end-to-end run** needs: the user's yes (approval brief); the
Claude GitHub App on `swe4lbin/sambl` (installed 2026-11-27); the
Default cloud environment with limited network (it exists: the spike ran
in `cloud_default`); the `ci.yml` change on main and pushed by the user
(else each push of a plan branch without it runs four CI jobs); cloud
workers on for battle with `max_parallel: 1`; a tiny docs-only stage; and a
checklist of what the spike left open: reclaim (F18), F20, F23, the
`--shared` launcher clone and a non-default branch (section 3), and
`-n` naming (F4).

## Consequences

- Cloud stages stop using RAM, CPU, pane slots and a checkout on C:; they
  still use usage limits, one intake check in the slot, and a few minutes
  of polling latency.
- Plan code reaches GitHub before it lands (in `sambl/cloud/*` branches),
  and those branches pile up until the user deletes them. "Sambl never
  pushes" becomes "Sambl pushes only `sambl/cloud/*`, only when the user
  turned cloud workers on".
- The worker cannot ask the orchestrator in real time; questions take a
  poll interval plus a follow-up, and each follow-up wakes a VM.
- A cloud worker writes code it could not test on Windows; the intake check
  catches that after the land, not before.
- The spike settled the start output, branch naming by prompt, follow-up
  output and CI; the design still leans on assumed reclaim behaviour and
  usage-limit errors. Build stage 3 isolates the start so a different
  starter (routines, F11) can replace it.
- Every repository used with cloud workers needs the Claude GitHub App;
  Sambl only learns it is missing from a failed start.

## Decisions for the user

1. **How the code reaches the VM**: push a dedicated `sambl/cloud/*`
   branch per attempt (recommended), push the plan branch, or the bundle
   (fails at 140 MB for battle; the result branch reaches GitHub anyway).
2. **Status mechanism**: the git mailbox with progress, asks and done
   (recommended), or done-only (the worker never asks; simpler, one branch
   less), or nothing but the result branch's appearance.
3. **Cloud checks**: not now (recommended), or a `CheckWhere::Cloud` pool
   for checks that fit 16 GB.
4. **Refused stages**: refuse with "Run locally" (recommended for stage
   choices) or fall back to local silently.
5. **CI**: add `branches-ignore` for `sambl/cloud/**` and `claude/**`
   (recommended), or let pushed cloud branches run the four CI jobs.
