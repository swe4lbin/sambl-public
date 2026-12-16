//! Checks: test commands the daemon runs itself, as a job of its own, instead
//! of an agent that sleeps and polls. A check runs a list of commands one
//! after another in a checkout, outside the daemon lock, in a memory-capped
//! job with a time limit from the testing budget. Its output goes to a log
//! file under the daemon's data dir; `CheckStarted` and `CheckFinished`
//! journal it. A daemon restart ends a running check as `interrupted`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{FinalVerificationMode, RunId, StageId, TestLevel};

/// Why a check runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CheckPurpose {
    /// A worker's `sambl check run`, in its attempt's checkout.
    Attempt,
    /// The daemon-driven "Verify plan" stage, in the plan worktree after the
    /// base was merged into the plan branch.
    FinalVerification,
    /// After Land (final verification after landing): the landed base, in a
    /// checkout of its own.
    AfterLanding,
}

impl CheckPurpose {
    pub fn as_str(self) -> &'static str {
        match self {
            CheckPurpose::Attempt => "attempt",
            CheckPurpose::FinalVerification => "final-verification",
            CheckPurpose::AfterLanding => "after-landing",
        }
    }
}

/// Where a check is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CheckState {
    Running,
    /// Every command exited 0.
    Pass,
    /// A command failed (the rest did not run).
    Fail,
    /// The time limit passed; the running command's process tree was killed.
    Timeout,
    /// Stopped on request, or because what it checked went away.
    Cancelled,
    /// The daemon restarted while it ran. It can be run again.
    Interrupted,
}

impl CheckState {
    pub fn as_str(self) -> &'static str {
        match self {
            CheckState::Running => "running",
            CheckState::Pass => "pass",
            CheckState::Fail => "fail",
            CheckState::Timeout => "timeout",
            CheckState::Cancelled => "cancelled",
            CheckState::Interrupted => "interrupted",
        }
    }

    pub fn finished(self) -> bool {
        self != CheckState::Running
    }
}

/// What a step of a check is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CheckStepKind {
    /// A test command.
    #[default]
    Test,
    /// The workspace setup command of the repo (dependencies), run first in a
    /// checkout that may not have them.
    Setup,
    /// The daemon merged the base branch into the plan branch (final
    /// verification); done before the commands start.
    Merge,
}

impl CheckStepKind {
    fn is_test(&self) -> bool {
        *self == CheckStepKind::Test
    }
}

/// One step of a check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckCommand {
    /// Repo relative to the workspace root; "" = the checkout's root.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo: String,
    /// One line, run by the platform shell (`cmd /C`, `sh -c`).
    pub command: String,
    /// Absolute directory it runs in.
    pub dir: String,
    #[serde(default, skip_serializing_if = "CheckStepKind::is_test")]
    pub kind: CheckStepKind,
    /// Placed on the workspace's check host (`CheckHost`); it runs here
    /// when the check falls back to this PC (`Check::remote`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remote: bool,
    /// Not run: an earlier pass of the same command, at the same trees of
    /// every repo it reads (`Check::trees`), the same test-commands version
    /// and the same or a higher level, stands for it, in any plan of the
    /// workspace. Its result passes with that evidence ("unchanged since
    /// check-12 (passed at full, 2 h ago)"). A setup step gets it when no
    /// command that runs needs its repo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unchanged_since: Option<String>,
    /// The test-commands entry it comes from, in the version the check
    /// used ("kn-79372 v10"); `None` for a command given with `--commands`
    /// that no entry lists, and for setup steps. A later check reuses its
    /// pass only at the same version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub knowledge: Option<String>,
    /// Its own no-output and time limit, beating the testing settings
    /// (`split_command_limits`; `command` is the bare command).
    #[serde(default, skip_serializing_if = "crate::CommandLimits::is_unset")]
    pub limits: crate::CommandLimits,
    /// The paths it reads (`[sambl inputs=...]`, areas resolved), with
    /// their Git ids as this check read them. When every id is known, reuse
    /// keys on them instead of the whole tree of every repo it reads: a
    /// change elsewhere leaves its pass standing. Empty = none declared.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<CheckInput>,
    /// Marked light (`[sambl light]`): short and of little memory. A check
    /// whose every command that runs is light and runs on this PC takes no
    /// heavy-job slot; it still waits for memory (`Check::no_slot`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub light: bool,
}

/// One input path of a check command and its Git id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckInput {
    /// Relative to the command's repo (the workspace root for a command at
    /// the root): "packages/ui/" (a folder), "Cargo.lock" (a file) or a
    /// pattern ("**/*.rs"); "area:<name>" when the area was not found.
    pub path: String,
    /// The folder's tree id, the file's blob id, a digest of the files a
    /// pattern matches, or "-" for nothing there; "" = Git could not say,
    /// and the command keys on whole trees.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
}

/// Where a worker's check runs, when its workspace has a check host
/// (`sambl check run --where`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CheckWhere {
    /// Remote commands on the host; here when it cannot be reached.
    #[default]
    Auto,
    /// Every command on this PC.
    Local,
    /// Remote commands on the host; the check fails instead of falling
    /// back (for trying a host out).
    Remote,
}

impl CheckWhere {
    pub fn is_auto(&self) -> bool {
        *self == CheckWhere::Auto
    }

    pub fn as_str(self) -> &'static str {
        match self {
            CheckWhere::Auto => "auto",
            CheckWhere::Local => "local",
            CheckWhere::Remote => "remote",
        }
    }
}

/// Where a check of a workspace with a check host ran.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckRemote {
    /// `CheckHost::destination`, e.g. "sambl@51.15.1.2".
    pub host: String,
    /// Why steps placed there ran here instead: "sambl@51.15.1.2 cannot be
    /// reached (...): ran here".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
}

/// A check waiting for its check host (`CheckHostFallback::Wait`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckHostWait {
    /// `CheckHost::destination`.
    pub host: String,
    /// Why it cannot be used now: "sambl@51.15.1.2 cannot be reached (...)".
    pub reason: String,
    /// Epoch ms the daemon first found it down.
    pub down_since: String,
    /// Seconds between two probes of it.
    pub probe_every_secs: u64,
}

/// How one step ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckStepResult {
    /// Index into `Check::commands`.
    pub index: u32,
    pub status: CheckState,
    pub duration_ms: u64,
    /// `exited with code 3`, `timed out after 15 min`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The check host it ran on (`CheckHost::destination`); `None` = this PC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// Peak commit of the command's process tree in bytes, when it ran on
    /// this PC (Windows): later runs of the same command wait until about
    /// that much is free (`GlobalSettings::check_memory_estimate_mb`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_commit: Option<u64>,
}

/// The commit a check ran on in one repo of a multi-repo checkout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckedCommit {
    pub repo: String,
    pub commit: String,
}

/// The tree a check tests in one repo of its workspace ("" = a single-repo
/// workspace): a Verify plan check's plan repo after the base merge, else
/// the work tree as checked, uncommitted and untracked files included.
/// Its passing commands stand for later checks at the same trees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckedTree {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo: String,
    /// Git tree id: of HEAD in a Verify plan check's plan repo, else of the
    /// work tree as Git would commit it (what the check host syncs).
    pub tree: String,
    /// The earlier passing check whose tree it still is: its commands that
    /// check passed are not run again. `None` = they run (`reason`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unchanged_since: Option<String>,
    /// Why they are skipped or run: "unchanged since check-12 (tree
    /// 1a2b3c4d5e)", "changed since check-12 (tree 1a2b3c4d5e -> 9f8e7d6c5b)",
    /// "the merge of main brought changes", "no earlier passing
    /// verification of this plan", "full run: ...".
    pub reason: String,
}

/// One check: what it runs, where, and (once finished) how it ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Check {
    /// `check-<n>`.
    pub id: String,
    pub run_id: RunId,
    pub purpose: CheckPurpose,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_id: Option<StageId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<String>,
    /// The testing level whose commands it runs (`Attempt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<TestLevel>,
    /// The final verification mode whose commands it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<FinalVerificationMode>,
    pub commands: Vec<CheckCommand>,
    /// Commands of the workspace's test commands left out, with why (a
    /// placeholder only a worker can fill in, a repo without a checkout).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
    /// The checkout's commit when it started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// Each repo's commit when it started, in a multi-repo checkout (the
    /// first one is also `commit`). Empty for a single repo.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repo_commits: Vec<CheckedCommit>,
    /// Each repo's tree, and whether its commands run or an earlier pass
    /// stands for them (Verify plan and stage checks; `verify_reuse`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trees: Vec<CheckedTree>,
    /// A Verify plan check the user asked to run in full (`CheckRerun`
    /// with `full`): the stage's next checks stay full until one passes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub full_requested: bool,
    /// Past this the running command's process tree is killed (`timeout`).
    pub timeout_secs: u64,
    /// The commit cap of its process tree in bytes; 0 = none.
    #[serde(default)]
    pub memory_limit: u64,
    /// The full output of every step.
    pub log_path: String,
    /// Epoch ms.
    pub started_at: String,
    /// Who started it: an agent id, "user" or "daemon".
    pub started_by: String,
    pub status: CheckState,
    /// While a `Running` check waits for a slot of this PC
    /// (`GlobalSettings::max_heavy_jobs`) or of its check host: the pool,
    /// its limit and who holds it, e.g. "all 3 remote slots of
    /// sambl@1.2.3.4 are in use (check-12, check-14, check-15)". `None`
    /// once its commands run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_for: Option<String>,
    /// While a `Running` check waits for its check host to answer (the
    /// host's fallback is `wait`); `waiting_for` names it too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_wait: Option<CheckHostWait>,
    /// Why it runs its commands without a heavy-job slot, for people: "its
    /// 2 commands that run are light ([sambl light]): no heavy-job slot,
    /// it only waits for memory". `None` for a check that takes a slot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_slot: Option<String>,
    /// Epoch ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// The step that failed, timed out or was running when it stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failing_command: Option<String>,
    /// The last lines of the log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_lines: Option<String>,
    /// A process of the check hit its memory cap: which, and its peak.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_limit_hit: Option<String>,
    /// Files the commands changed in the checkout: restored ones (a final
    /// verification's plan checkout) or only named (a worker's checkout).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_changes: Option<String>,
    /// Why its passes stand for no later check, e.g. "app changed while the
    /// check ran (tree 1a2b3c4d5e -> 9f8e7d6c5b)".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_reusable: Option<String>,
    /// Steps that ran, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub results: Vec<CheckStepResult>,
    /// Set when the workspace has a check host: where it ran, and why steps
    /// placed there ran here instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<CheckRemote>,
}

impl Check {
    /// `CheckFinished`'s values applied to the record.
    pub fn finish(&mut self, finished: &CheckFinish) {
        self.status = finished.status;
        self.waiting_for = None;
        self.host_wait = None;
        self.finished_at = Some(finished.finished_at.clone());
        self.duration_ms = Some(finished.duration_ms);
        self.failing_command = finished.failing_command.clone();
        self.last_lines = finished.last_lines.clone();
        self.memory_limit_hit = finished.memory_limit_hit.clone();
        self.checkout_changes = finished.checkout_changes.clone();
        self.not_reusable = finished.not_reusable.clone();
        self.results = finished.results.clone();
        if finished.remote.is_some() {
            self.remote = finished.remote.clone();
        }
    }

    /// The commit it ran on in `repo` ("" = a single-repo plan).
    pub fn commit_in(&self, repo: &str) -> Option<&str> {
        if repo.is_empty() {
            return self.commit.as_deref();
        }
        self.repo_commits
            .iter()
            .find(|checked| checked.repo == repo)
            .map(|checked| checked.commit.as_str())
    }

    /// The commands not run because an earlier pass stands for them.
    pub fn unchanged_commands(&self) -> usize {
        self.commands
            .iter()
            .filter(|step| step.kind.is_test() && step.unchanged_since.is_some())
            .count()
    }

    /// One line per repo of a Verify plan check (`trees`) on whether its
    /// commands ran and why, then one for commands at the root of a
    /// multi-repo plan: "web-app: unchanged since check-12 (tree
    /// 1a2b3c4d5e): 3 commands not run". Empty for other checks.
    pub fn tree_lines(&self) -> Vec<String> {
        let counts = |of: &dyn Fn(&CheckCommand) -> bool| {
            let tests = self
                .commands
                .iter()
                .filter(|step| step.kind.is_test() && of(step));
            let (mut skipped, mut ran) = (0, 0);
            for step in tests {
                if step.unchanged_since.is_some() {
                    skipped += 1;
                } else {
                    ran += 1;
                }
            }
            (skipped, ran)
        };
        let commands = |count: usize| if count == 1 { "command" } else { "commands" };
        let tally = |(skipped, ran): (usize, usize)| match (skipped, ran) {
            (0, 0) => String::new(),
            (0, ran) => format!(": {ran} {} run", commands(ran)),
            (skipped, 0) => format!(": {skipped} {} not run", commands(skipped)),
            (skipped, ran) => format!(": {skipped} {} not run, {ran} run", commands(skipped)),
        };
        let multi = self.trees.iter().any(|tree| !tree.repo.is_empty());
        let mut lines: Vec<String> = self
            .trees
            .iter()
            .map(|tree| {
                let name = if tree.repo.is_empty() {
                    "the plan".to_string()
                } else {
                    tree.repo.clone()
                };
                let own = counts(&|step: &CheckCommand| {
                    step.repo == tree.repo || (!multi && step.repo.is_empty())
                });
                format!("{name}: {}{}", tree.reason, tally(own))
            })
            .collect();
        if multi {
            let root = counts(&|step: &CheckCommand| step.repo.is_empty());
            if root != (0, 0) {
                lines.push(format!(
                    "commands across the repos (they run when any repo changed){}",
                    tally(root)
                ));
            }
        }
        lines
    }
}

/// How a check ended, as `CheckFinished` carries it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckFinish {
    pub check_id: String,
    pub status: CheckState,
    pub finished_at: String,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failing_command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_lines: Option<String>,
    pub log_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_limit_hit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_changes: Option<String>,
    /// `Check::not_reusable`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_reusable: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub results: Vec<CheckStepResult>,
    /// Where it ran, as it ended (`Check::remote`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<CheckRemote>,
}

/// Where a check proposes the fix for a failure after landing
/// (`CheckProposeFix`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FixTarget {
    /// The landed plan itself: land it again once the fix is done.
    ThisPlan,
    /// A new plan in the same workspace.
    NewPlan,
}

/// Title of the stage the daemon adds for final verification.
pub const VERIFY_STAGE_TITLE: &str = "Verify plan";

/// Checks a recent snapshot keeps per plan (the running ones always stay).
pub const RECENT_CHECKS_PER_RUN: usize = 20;

/// Attention kind: a check after landing failed.
pub const ATTENTION_AFTER_LANDING_CHECK: &str = "after-landing-check";

/// The after-landing failure item of a plan (one per plan; the latest wins).
pub fn after_landing_check_attention_id(run_id: &RunId) -> String {
    format!("after-landing-check:{}", run_id.0)
}
