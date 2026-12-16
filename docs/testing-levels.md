# Testing levels

How much Sambl's workers test, and where you set it. Added 2026-09-30.

On plan run-29635, about two thirds of worker time went into running the
full test suites again and again, and the final verify worker sat idle for
22 of its 24 hours. Testing levels fix both. Each step tests only as much as
its change needs. The full suites and e2e checks run once per plan, as the
plan's final verification.

## The four levels

Each step (stage) runs at one level, least to most testing:

| Level | What the worker runs |
| --- | --- |
| **Hotfix** | Build/type-check only the changed packages, plus **one** test that reproduces the bug (fails before the fix, passes after). No fmt, lint or e2e. |
| **Change only** | Build, fmt, lint, the new tests and the existing tests of the touched modules. The default. |
| **Affected** | Change only, plus the full test suites of every changed package. |
| **Full** | All test suites, plus the e2e checks relevant to the step. |

Each worker's brief has a generated "TESTING FOR THIS STAGE" section. It
gives the level, why it was chosen, the workspace's commands for it (from
the test-commands knowledge), what not to run, and the budget. Checks that
belong to a higher level are listed under "Deferred to final verification"
in the worker's done summary.

The level shows as a chip on each step row; hover it for the reason and the
plan's range. Click it to change the level of a step that has not started.

## Where the values come from

Every testing value comes from a chain of layers. Each layer sets only what
it wants. A value it does not set **follows** the layer above, and the most
specific set value wins:

```
built-in -> Settings (all workspaces) -> workspace -> plan -> step
```

Every place you edit these values shows the effective value and where it
comes from, for example "Change only (from workspace)" or "Hotfix (from
plan)". Each field's first option follows the layer above and names the
value it would get: "Follow Settings (Affected)" in a workspace, "Follow
workspace (Full suites + e2e)" in a plan, "Built-in default (Change only)"
in Settings. It works like the memory limit setting.

When layers disagree about the range, the more specific layer wins. A
plan's max level Hotfix beats a workspace's min level Affected. A default
level outside the range moves to the nearest bound.

### The settings

| Setting | Values | Built-in |
| --- | --- | --- |
| Default stage level | Hotfix, Change only, Affected, Full | Change only |
| Min level / Max level | the same | Hotfix / Full |
| Final verification | None, Full suites, Full suites + e2e | Full suites + e2e |
| Verify | Before landing, After landing | Before landing |
| Real-agent checks | Never, Final verification only, Every stage | Final verification only |
| Budget per level | Hotfix, Change only, Affected, Full, Final verification (1 to 600 minutes) | 5, 15, 30, 60, 120 min |
| Over budget after | 1 to 20 times the budget | 3x |
| Stop a check command silent for | Off, or 1 to 1440 minutes | 20 min |
| Stop a check command after | Off, or 1 to 1440 minutes | Off |

Where to set them:

- **Settings > Testing**: the default for all workspaces
  (`sambl settings --test-level ...`).
- **Settings > This workspace > Testing**: the selected plan's workspace
  (`sambl workspace testing --root <dir> ...`).
- **Plan settings > Testing**: one plan (`sambl plan testing --run <id> ...`).
  The plan header shows a summary, for example "Testing: Change only per
  stage, full + e2e before landing"; hover it to see every value with its
  source.
- **A step**: its level chip, or `sambl plan add|edit --test-level <level>
  --test-reason '<one line>'`.

On the CLI, `inherit` clears a layer's own value, so the layer follows the
one above again.

## Plan presets

When you create a plan (New workspace dialog, "New plan" in the sidebar or
on Home, a new subplan), pick a preset. A preset writes explicit values into
the plan's settings. You can change them afterwards in Plan settings; the
plan does not remember which preset it came from.

| Preset | What it writes | Use it for |
| --- | --- | --- |
| **Normal** | Nothing: the plan follows Settings and its workspace (with nothing set there: change only per stage, full + e2e before landing). | Most plans. |
| **Hotfix** | Level Hotfix, max level Hotfix, final verification Full suites **after** landing, real-agent checks Never, Hotfix budget 5 min. | A small urgent fix that should land fast; the full suites run after it lands. |
| **Careful** | Level Affected, min level Affected, final verification Full suites + e2e before landing. | Risky changes: every step runs the full suites of the packages it changes. |
| **Release** | Level Full, min and max level Full, final verification Full suites + e2e before landing, real-agent checks Every stage. | Changes you can't afford to get wrong: every step runs all suites, e2e and real-agent checks. |

Normal writes nothing on purpose. If it wrote the built-in values, every
plan would override what you set for the workspace.

CLI: `sambl plan create --title <t> --preset normal|hotfix|careful|release`.
`--json` prints the preset and the plan layer it wrote (`testing`).

## How a step's level is chosen

The orchestrator picks each step's level and gives a one-line reason. It
raises the level for process launching, persistence and migrations,
landing and merging, and security. It lowers it for docs-only or copy-only
changes. It must stay between the plan's min and max level. For a level
outside that range it has to ask you. You can set any level on a step
yourself: the editor offers "Beyond plan limits" after a confirmation.

The level is fixed when an attempt starts. If you change the step later,
only its next attempt uses the new level.

## Risky paths

Some files need more testing than any orchestrator will guess. A
`risky-paths` entry in the workspace knowledge pairs a glob with a minimum
level and a reason, for example `packages/journal` needs Full because every
older journal must still load. The daemon checks the minimum when a worker
finishes. It uses the attempt's actual diff, whatever level the
orchestrator chose:

- Within the plan's max level, nothing merges yet. The worker's level is
  raised and it is told which files need which level; it tests again and
  finishes again.
- Above the plan's max level (typical for Hotfix plans), you are asked on
  the step: allow the higher level, or accept the risk.

Add risky paths in the workspace knowledge panel (the book icon next to the
workspace), or with `sambl workspace knowledge add --section risky-paths
--glob <glob> --min-level <level> --body '<why>'`. The details are in
[Risky paths](subplans-and-workspace-knowledge.md#risky-paths).

## Final verification

The full suites run once per plan, not once per step:

- **None**: no final verification.
- **Full suites**: the workspace's full-level test commands.
- **Full suites + e2e**: those plus its e2e scripts.

**Before landing** adds a *Verify plan* step at the end of the plan (once
the workspace has test commands for it). It
merges the base branch into the plan branch and runs the final checks as a
daemon job. There is no sleeping agent. If the checks pass, the step is
done. If they fail, an agent investigates, fixes small failures and
proposes fix steps. You cannot land the plan while its checks run.

The *Verify plan* step checks one commit of the plan branch. When more
work reaches the plan branch after it passed (a step added or retried
later, a resolve step, a hand commit), the daemon queues *Verify plan*
again, last in the plan, and it runs once the other steps are done. A
merge that changes nothing, or the base brought in by landing, does not
count. If you removed the *Verify plan* step, it is not added back. Land
still works while the verification is behind: the preview, `sambl plan
land` and the Land dialog warn "verified at <sha>, N commits since", and
you decide.

**After landing** lets Land go first. The daemon then checks out what
landed and runs the final checks in the background. If they fail, you get
an attention item and choose Fix in this plan or Fix in a new plan; a fix
step is proposed. Nothing is reverted.

When final verification finds a failure caused by a step that ran at too
low a level, it records a *miss*: a proposed risky path for the files
involved (`sambl workspace knowledge miss`). Once you accept it, the next
change to those files is held to the higher level.

Check logs, time limits and restarts are covered in
[Checks](daemon-ops.md#checks).

## Real-agent checks

Some checks start real agent CLIs (Claude Code, omp), and those cost money.
The workspace lists them in its test-commands knowledge (`real_agent`).
**Never** skips them, **Final verification only** runs them once per plan,
and **Every stage** lets each step run them too.

## Check command limits

Besides the check's own time limit, each command of a check (`sambl check
run`, Verify plan, after landing, here or on the check host) is stopped when
it prints nothing for the **no-output limit** (`no_output_minutes`, default
20 min) or runs for the **command limit** (`command_limit_minutes`, default
off). Both count awake time and follow the same chain as the other values
(`sambl settings|workspace testing|plan testing --no-output-minutes <m>
--command-limit-minutes <m>`, 0 = off, `inherit` to follow).

One command can have its own, beating the plan's, workspace's and
Settings' values:

- in the workspace's test-commands knowledge, a leading
  `[sambl no-output=<minutes> command-limit=<minutes>]` on the command (a
  long e2e that is legitimately silent: `[sambl no-output=60] node e2e.mjs`;
  a Karma run that must never take an hour: `[sambl command-limit=60] npx ng
  test`). A bad annotation is refused when the entry is written or proposed;
- on `sambl check run`, `--no-output-minutes <m>` and
  `--command-limit-minutes <m>` for its `--commands` (a command's own
  annotation beats them).

The check log starts with the limits that apply and where they come from
(`# step limits: no output 20 min (workspace), command limit off
(built-in)`, then each command with its own), and a stopped command's
result says which limit stopped it, in `sambl check status`, the log and
the phone: "no output for 20 min in <command>" or "<command> ran past its
60 min limit".

On the check host a stopped command's whole process tree is killed there
and the log says that nothing of it is left (`# remote: ... none is
left`); the host's slot is then free for the next check. Because the limits
count this PC's awake time, a PC that sleeps stops nothing; the host then
ends the command itself when the connection drops, or at the check's time
limit (or the command limit) in its own time.

## Budgets

Each level has a time budget, and so does the final verification. A worker
running longer than its budget times the over-budget multiple (without
being stalled) raises an **over-budget** attention item, which you can
dismiss. Nothing is ever stopped. Daemon checks (`sambl check run`, Verify
plan, after landing) have the same limit as their timeout.
