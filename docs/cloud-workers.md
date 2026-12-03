# Cloud workers: running a step as a Claude Code cloud session

A step can run its worker as a Claude Code cloud session on claude.ai
instead of in a terminal on this PC. The PC then spends no memory, CPU or
checkout on it; the session spends your Claude usage. Cloud workers are off
by default. The design and its reasons are in
[ADR-009](adr/009-cloud-workers.md).

## Before you turn them on

- **The repository is on GitHub.** A cloud step works in one repo whose
  `origin` is on github.com, without credentials in the URL (Git's
  credential manager keeps the login). Multi-repo steps, other hosts and
  repos without `origin` wait with the reason and "Run locally".
- **The Claude GitHub App is installed on it.** Install it at
  https://github.com/apps/claude with "Only select repositories" and pick
  the repo. Sambl cannot check this beforehand: without the App the cloud
  start fails ("Repo is too large to teleport") and the step shows the
  install steps.
- **CI ignores the cloud branches.** If the repo runs workflows on every
  push, add `branches-ignore: ['sambl/cloud/**', 'claude/**']` to their
  `push:` trigger (sambl's own `.github/workflows/ci.yml` has it). A
  workflow that may deploy on such a push makes Sambl refuse the push.

## Turning them on

- For every workspace: Settings > Cloud workers, or
  `sambl settings --cloud-workers on`. The same section sets how many cloud
  sessions run at once across all plans (`--cloud-max-parallel`, default 2;
  usage limits are per account) and how often Sambl looks at their status
  (`--cloud-poll-seconds`, default 60).
- For one workspace: its settings section (on, off, or follow the global
  setting), or `sambl workspace settings --root <dir> --cloud-workers on`.
- Per step: once cloud workers are on for the workspace, the step composer
  and the step's edit form show a Local/Cloud chip; click it to switch. From
  the CLI: `sambl plan add|edit ... --runs-on cloud`. Choosing Cloud for a
  step is your approval for that step.

## The push approval

A cloud session clones the repo from GitHub, so the first cloud step of a
workspace asks you once (a brief to you, not to the orchestrator): "Let
Sambl push sambl/cloud/* branches of <repo> to GitHub?". It names the
origin, the branches and the CI a push runs.

- **Allow** is remembered for that workspace and origin; another origin
  asks again.
- **Not now** keeps the workspace's cloud steps waiting and is not asked
  again on its own. To be asked again, use "Ask again" in the workspace's
  Cloud workers settings, or `sambl workspace cloud --root <dir>
  --ask-again`. Waiting steps can always run locally instead.

The settings show the state: approved (origin and date), waiting for your
answer, declined, or not asked yet.

## What gets pushed

Only branches named `sambl/cloud/<plan>/<attempt>`, never forced, never any
other branch:

- `sambl/cloud/<plan>/<attempt>`: Sambl's push, the plan branch's tip plus
  one commit adding `.sambl-cloud/brief.md` (the step's brief: its spec, the
  plan notes, the testing section, workspace knowledge, how to report). So
  the plan's commits that GitHub does not have yet reach GitHub.
- `...-result` and `...-status`: the session pushes its work and its status
  events there. After a conflict Sambl may push `...-base2` with the plan's
  new tip.

Before every push the preflight refuses, naming the file kind and path but
never a value: secret files in the tree (`*.env`, keys, `*credentials*.json`,
`*-token`, `.npmrc` with a login, ...), the workspace's own deny paths,
credential-looking text in files new to GitHub or in the brief, and
workflows that may deploy. A refused step waits, and Needs you shows why
with "Run locally".

Add your own secret paths per workspace in its Cloud workers settings (one
per line) or with `sambl workspace cloud --root <dir> --deny-paths
'config/prod.yml,*.secret,private/'` (`--deny-paths none` clears them).
They read like `.gitignore` lines: a name without `/` matches at any depth,
a path with `/` from the repo root, a trailing `/` a whole folder, `*`
within a name and `**` across folders.

Nothing else leaves the PC: uncommitted and untracked files are not in a
commit, and no Sambl token or `SAMBL_*` variable goes to the session.

## While it runs

The step view shows a cloud card instead of a terminal: the state (pushed,
starting, running, asking, landing, checking, done, ...), the link to the
session on claude.ai/code, the last status note, and the branches on
GitHub. Questions from the session arrive as briefs like a local worker's;
answers and messages go to the session as follow-ups. A session that stays
quiet for the stall time gets one wake message (a paused session resumes on
it), then shows as stalled.

When the session is done, Sambl fetches its result, merges it into the
plan branch without the brief file and runs the step's checks here (at a
higher level when the result touches a risky path). A failed check or a
conflict goes back to the session once more.

Over the cap, a cloud step waits for a free cloud slot. A start refused by
your usage limit waits too: "Start in the cloud again" once usage is back,
or "Run locally". Other failed starts fail the step, with "Run locally".
"Run locally" (`sambl plan run-locally --run <id> --stage <id>`) switches
the step to Local and starts it here.

## Deleting the branches

Sambl never deletes branches on GitHub; they pile up until you do. The card
lists each step's branches, and `git ls-remote origin
'refs/heads/sambl/cloud/*'` lists them all. Delete them on the repo's
Branches page on GitHub (search `sambl/cloud/`), or from a terminal:

    git push origin --delete sambl/cloud/<plan>/<attempt> sambl/cloud/<plan>/<attempt>-result sambl/cloud/<plan>/<attempt>-status

Delete a step's branches once its work has landed or you gave up on it; the
plan branch keeps the merged result. Archive the finished session on
claude.ai/code too: no CLI can.
