//! Cloud workers (docs/adr/009-cloud-workers.md): a stage's worker as a
//! Claude Code cloud session instead of a local pane, behind a setting that
//! is off by default.

use crate::{ClaudeAccountRef, GlobalSettings, WorkspaceSettings};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Default of `CloudWorkers::max_parallel`.
pub const DEFAULT_CLOUD_MAX_PARALLEL: u32 = 2;

/// Default of `CloudWorkers::poll_seconds`.
pub const DEFAULT_CLOUD_POLL_SECONDS: u32 = 60;

fn default_cloud_max_parallel() -> u32 {
    DEFAULT_CLOUD_MAX_PARALLEL
}

fn default_cloud_poll_seconds() -> u32 {
    DEFAULT_CLOUD_POLL_SECONDS
}

/// The machine's cloud worker setting (`GlobalSettings::cloud_workers`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudWorkers {
    /// Stages chosen to run in the cloud may do so. Off: they wait with
    /// the reason and the way to run them locally. Workspaces may override
    /// it (`WorkspaceCloudWorkers::enabled`).
    #[serde(default)]
    pub enabled: bool,
    /// Most cloud sessions running at once across all plans: usage limits
    /// are per account. Cloud attempts never count against a plan's local
    /// worker cap.
    #[serde(default = "default_cloud_max_parallel")]
    pub max_parallel: u32,
    /// Seconds between looks at the status branches of running cloud
    /// attempts.
    #[serde(default = "default_cloud_poll_seconds")]
    pub poll_seconds: u32,
}

impl Default for CloudWorkers {
    fn default() -> Self {
        CloudWorkers {
            enabled: false,
            max_parallel: DEFAULT_CLOUD_MAX_PARALLEL,
            poll_seconds: DEFAULT_CLOUD_POLL_SECONDS,
        }
    }
}

/// A workspace's cloud worker record (`WorkspaceSettings::cloud_workers`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceCloudWorkers {
    /// Override of `CloudWorkers::enabled`; `None` follows it
    /// (`WorkspaceSetCloudWorkers`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// The user's once-per-workspace yes to pushing `sambl/cloud/*`
    /// branches to the repo's origin (an approval brief). `None` = not
    /// approved: nothing is pushed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_approved: Option<CloudPushApproval>,
    /// The workspace's own extra secret paths, refused by the cloud
    /// preflight like its built-in deny list (`WorkspaceSetCloudDenyPaths`):
    /// a path or glob relative to the repo root (`config/prod.yml`,
    /// `*.secret`, `private/`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny_paths: Vec<String>,
    /// The workspace's reviewed allow list (`WorkspaceSetCloudAllowPaths`):
    /// paths like `deny_paths` whose files pass the cloud preflight's
    /// secret-file rule (a test certificate the user looked at). They never
    /// override `deny_paths`, and the secret scan still reads every file
    /// outside them. A push approval holds only for the allow list it was
    /// given with (`CloudPushApproval::allow_paths`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_paths: Vec<String>,
    /// Epoch milliseconds of the user's "ask again" (`CloudPushAskAgain`):
    /// a "Not now" answered before it no longer holds cloud steps, and the
    /// next one asks the push approval brief again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_asked_again_at: Option<String>,
    /// Where a new step runs when its `plan add` names none
    /// (`WorkspaceSetCloudDefaults`); `None` = local, as before. With
    /// cloud, a local step must give its reason (`Stage::local_reason`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_runs_on: Option<RunsOn>,
    /// The repo a new multi-repo cloud step starts in when its `plan add`
    /// names none (`Stage::cloud_primary`), if it is one of its repos.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_cloud_primary: Option<String>,
    /// Verify plan (and the after-landing check) of the workspace's plans
    /// runs as a cloud session whose reported checks are the gate
    /// (`WorkspaceSetCloudDefaults`, ADR-009 amendment 2026-12-12); off =
    /// on this PC or the check host, as before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub verify_in_cloud: bool,
    /// Where the checks that need a secret (`credentials=<VAR>`) run
    /// instead of in cloud steps (`WorkspaceSetCloudDefaults`, e.g. "in
    /// staging"): their deferral reason says "runs <where>, not in cloud
    /// steps". `None` = "deferred until the user decides".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_checks_run: Option<String>,
}

impl WorkspaceCloudWorkers {
    /// Says nothing: as good as no record.
    pub fn is_empty(&self) -> bool {
        *self == WorkspaceCloudWorkers::default()
    }

    /// Whether new steps run in the cloud unless they give a local reason.
    pub fn cloud_by_default(&self) -> bool {
        self.default_runs_on == Some(RunsOn::Cloud)
    }

    /// The push approval while it holds: given with the allow list the
    /// workspace has now. A changed allow list changes what may reach
    /// GitHub, so the approval brief asks again.
    pub fn approval(&self) -> Option<&CloudPushApproval> {
        self.push_approved
            .as_ref()
            .filter(|approval| approval.allow_paths == self.allow_paths)
    }
}

/// What the user approved pushing to, and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudPushApproval {
    /// The origin URL approved, without credentials. A different origin
    /// needs a new approval.
    pub origin: String,
    /// Epoch milliseconds of the answer.
    pub approved_at: String,
    /// Every origin approved (a multi-repo workspace's brief lists each of
    /// its repos), `origin` among them; empty in older records, where
    /// `origin` alone counts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub origins: Vec<String>,
    /// The workspace's allow list the approval brief showed
    /// (`WorkspaceCloudWorkers::allow_paths`); the approval holds only
    /// while the workspace has that list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_paths: Vec<String>,
}

impl CloudPushApproval {
    /// Whether pushes to `origin` (without credentials) are approved.
    pub fn approves(&self, origin: &str) -> bool {
        self.origin == origin || self.origins.iter().any(|approved| approved == origin)
    }

    /// Every origin approved: `origins`, or `origin` alone in an older
    /// record.
    pub fn all_origins(&self) -> Vec<String> {
        let mut all = self.origins.clone();
        if !all.contains(&self.origin) {
            all.insert(0, self.origin.clone());
        }
        all
    }
}

/// What a cloud attempt pushed (`StageAttempt::cloud`): its brief commit on
/// top of the plan tip as `branch`, and the branches its session is told to
/// push. Sambl never deletes them; the user does, on GitHub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudAttempt {
    /// The repo, relative to the plan root ("" = the root itself).
    #[serde(default)]
    pub repo: String,
    /// The origin URL pushed to, without credentials.
    pub origin: String,
    /// `sambl/cloud/<run>/<attempt>`: the brief commit the session starts from.
    pub branch: String,
    /// `<branch>-result`: where the session pushes its work.
    pub result_branch: String,
    /// `<branch>-status`: the session's orphan status branch.
    pub status_branch: String,
    /// The commit pushed as `branch`: the plan tip plus `.sambl-cloud/brief.md`.
    pub brief_commit: String,
    /// The plan commit the brief commit was built on.
    pub base_commit: String,
    /// Epoch milliseconds of the push.
    pub pushed_at: String,
    /// Epoch milliseconds the daemon began starting the session
    /// (`CloudAttemptStarting`). Set: the session is never started again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_begun_at: Option<String>,
    /// Epoch milliseconds the start was recorded (`CloudAttemptStarted`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    /// The session id (`session_...`) the launcher printed. `None` while
    /// not started, or when the start showed none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The session's page (`https://claude.ai/code/<session>`), without
    /// the launcher's query.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The last commit of the status branch applied (`CloudStatusApplied`):
    /// its events and those before it are never applied again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_commit: Option<String>,
    /// Epoch milliseconds the daemon saw the status branch move last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_at: Option<String>,
    /// The last status event applied, as one line for the step view
    /// (`CloudStatusApplied::note`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_note: Option<String>,
    /// Why its start failed without spending a session, when that failure
    /// keeps the attempt waiting instead of failing it (a usage limit,
    /// `CloudStartHeld`): never started again on its own; the user starts
    /// it again (`CloudStartRetry`) or runs the step locally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_held: Option<String>,
    /// The file holding what the launcher printed when its start named no
    /// session (timed out or ended quietly): the screen as text, size
    /// capped (`CloudAttemptStarted::start_output`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_output: Option<String>,
    /// Epoch milliseconds of the one wake follow-up sent after the status
    /// branch stayed quiet (`CloudWakeSent`): a paused VM resumes on a
    /// follow-up. Cleared when the branch moves again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_sent_at: Option<String>,
    /// The session's result coming back (`CloudIntakeChanged`): set by its
    /// first `done`, `None` before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intake: Option<Box<CloudIntake>>,
    /// The `claude/*` branches the origin had when the brief commit was
    /// pushed: one appearing later was pushed by a cloud session (the
    /// harness may push its own branch, ADR-009 amendment F35). Empty when
    /// there were none, or the look failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub claude_branches_at_push: Vec<String>,
    /// `claude/*` branches that appeared on the origin after the push
    /// (`CloudStrayBranch`): pushed by a cloud session's harness, for the
    /// user to delete; never fetched or landed. A multi-repo attempt keeps
    /// them per repo (`CloudRepoBranch::stray_branches`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stray_branches: Vec<String>,
    /// A multi-repo stage's repos, one entry each, the primary (the repo
    /// above: its session starts there and its status branch lives there)
    /// first. Empty for a single-repo attempt, as before the amendment
    /// (ADR-009 amendment 2026-12, A2).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<CloudRepoBranch>,
    /// The Claude account its session starts and gets follow-ups under,
    /// recorded when the attempt is pushed. `None` = the default account,
    /// as for every attempt of an older journal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_account: Option<ClaudeAccountRef>,
    /// Epoch milliseconds Sambl told the session to save its progress
    /// (commit and push its work in progress, report `saved`): its
    /// account crossed a switch threshold (`CloudSaveChanged`). Cleared
    /// when its session is restarted on another account, or told to go on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub save_asked_at: Option<String>,
    /// Epoch milliseconds the session reported its progress saved (a
    /// `saved` status event): it waits for its restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_at: Option<String>,
    /// Sessions of this attempt that were ended near their account's limit
    /// and continued by a new session on another account
    /// (`CloudSessionRestarting`), oldest first. The attempt keeps its
    /// branches: each new session starts from the result branch.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier_sessions: Vec<CloudEarlierSession>,
}

/// A session of a cloud attempt that another one continues
/// (`CloudAttempt::earlier_sessions`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudEarlierSession {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The account it ran on (`None`: the default one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_account: Option<ClaudeAccountRef>,
    /// The last status commit applied when it ended: a start of its
    /// successor finds the status branch there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_commit: Option<String>,
    /// Whether it reported its progress saved before it ended.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub saved: bool,
    /// Why it ended, for people.
    pub reason: String,
    /// Epoch milliseconds.
    pub ended_at: String,
}

impl CloudAttempt {
    /// Whether every repo's brief commit is on its origin: a multi-repo
    /// attempt is recorded before its first push and again after each, so
    /// a restart between pushes resumes with the repos not pushed yet.
    pub fn all_pushed(&self) -> bool {
        self.repos.iter().all(|repo| repo.pushed_at.is_some())
    }

    /// Every repo's branches on GitHub, for the user to delete: one entry
    /// for a single-repo attempt. In a multi-repo one each repo has the
    /// brief branch, its `-result` unless the intake found it unchanged,
    /// its own conflict rebases, and only the primary (the first) the
    /// `-status` branch. The UI's `cloudRepoBranches` reads the same.
    pub fn branches_by_repo(&self) -> Vec<CloudRepoBranches> {
        let unique = |all: Vec<&String>| {
            let mut out: Vec<String> = Vec::new();
            for branch in all {
                if !branch.is_empty() && !out.contains(branch) {
                    out.push(branch.clone());
                }
            }
            out
        };
        if self.repos.is_empty() {
            let rebases = self.intake.iter().flat_map(|intake| &intake.rebases);
            let all = [&self.branch, &self.result_branch, &self.status_branch]
                .into_iter()
                .chain(rebases.map(|rebase| &rebase.branch))
                .collect();
            return vec![CloudRepoBranches {
                repo: self.repo.clone(),
                origin: self.origin.clone(),
                primary: true,
                branches: unique(all),
                stray: self.stray_branches.clone(),
            }];
        }
        self.repos
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let primary = index == 0;
                let unchanged = self.intake.is_some() && entry.result_commit.is_none();
                let all = std::iter::once(&self.branch)
                    .chain((!unchanged).then_some(&self.result_branch))
                    .chain(primary.then_some(&self.status_branch))
                    .chain(entry.rebases.iter().map(|rebase| &rebase.branch))
                    .collect();
                CloudRepoBranches {
                    repo: entry.repo.clone(),
                    origin: entry.origin.clone(),
                    primary,
                    branches: unique(all),
                    stray: entry.stray_branches.clone(),
                }
            })
            .collect()
    }
}

/// One repo's branches of a cloud attempt (`CloudAttempt::branches_by_repo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudRepoBranches {
    /// The repo, relative to the plan root ("" = the root itself).
    pub repo: String,
    pub origin: String,
    /// The repo the session starts in and reports through.
    pub primary: bool,
    /// `sambl/cloud/*` branches, in push order.
    pub branches: Vec<String>,
    /// `claude/*` branches a session's harness pushed during the attempt.
    pub stray: Vec<String>,
}

/// One repo of a multi-repo cloud attempt (`CloudAttempt::repos`): its
/// brief commit, pushed under the attempt's branch names in that repo's
/// origin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudRepoBranch {
    /// The repo, relative to the plan root.
    pub repo: String,
    /// Its origin URL, without credentials.
    pub origin: String,
    /// The plan tip plus `.sambl-cloud/brief.md`, pushed as the attempt's
    /// `branch` in this repo.
    pub brief_commit: String,
    /// The plan commit of this repo the brief commit was built on.
    pub base_commit: String,
    /// Epoch milliseconds of the push; `None` while not pushed yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pushed_at: Option<String>,
    /// The `claude/*` branches this origin had at the push.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub claude_branches_at_push: Vec<String>,
    /// `claude/*` branches that appeared on this origin after the push
    /// (`CloudStrayBranch`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stray_branches: Vec<String>,
    /// The result commit fetched last; `None` while not fetched, or when
    /// the session left this repo unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_commit: Option<String>,
    /// The commit merged into this repo's plan branch last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landed_commit: Option<String>,
    /// Brief commits pushed in this repo after a conflict, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rebases: Vec<CloudRebase>,
}

/// A cloud attempt's result on its way onto the plan branch (ADR-009
/// section 2): fetched, its commits copied without the brief, merged, then
/// checked here at the stage's testing level. A failed round goes back to
/// the session as a follow-up, for at most [`CLOUD_INTAKE_ROUNDS`] rounds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudIntake {
    /// 1 for the session's first `done`, one more for each round sent back.
    pub round: u32,
    pub phase: CloudIntakePhase,
    /// The summary of this round's `done`.
    pub summary: String,
    /// The result commit fetched last (`refs/sambl/cloud/<attempt>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_commit: Option<String>,
    /// The commit merged into the plan branch last: the result's commits
    /// without the brief (`refs/sambl/cloud-land/<attempt>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landed_commit: Option<String>,
    /// The plan branch it was merged into.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_branch: Option<String>,
    /// This round's intake check, once started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_id: Option<String>,
    /// Why the last round went back to the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub returned: Option<String>,
    /// Brief commits pushed after a conflict, each on the plan tip of that
    /// moment (`<branch>-base<round>`), oldest first. Never deleted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rebases: Vec<CloudRebase>,
    /// A multi-repo attempt's `done`: the commit it names per repo
    /// (`Sambl-Result: <repo> <commit>` or `unchanged`). Empty for a
    /// single-repo attempt, or a `done` that named none (each repo's result
    /// branch is then taken as it is on origin).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub results: Vec<CloudRepoResult>,
    /// The step checks this round's session ran in its VM, as its `done`
    /// reported them (`checks.json` in the tree of its `done` status
    /// commit): self-reported and advisory, never the trusted gate (ADR-009
    /// section 7, amendment 2026-12). `None` before the first `done`, or in
    /// a record written before Sambl read them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_checks: Option<CloudSessionChecks>,
}

/// What a cloud session says its own step checks did
/// (`CloudIntake::session_checks`). Self-reported: it only ever skips the
/// intake check when the plan's Verify plan runs before landing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudSessionChecks {
    pub state: CloudChecksState,
    /// Each command it ran, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<CloudSessionCheck>,
    /// The status commit whose tree holds `checks.json` (and the log).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// The full log's path in that commit's tree (`checks.log`); `None`
    /// when the session pushed none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log: Option<String>,
    /// Why they count as not run (no file, unreadable, no command), in one
    /// line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl CloudSessionChecks {
    /// The words the report and the card use for `state`.
    pub fn state_label(&self) -> &'static str {
        match self.state {
            CloudChecksState::Passed => "passed",
            CloudChecksState::Failed => "failed",
            CloudChecksState::NotRun => "not run",
        }
    }
}

/// One command of a cloud session's own checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudSessionCheck {
    pub command: String,
    /// The repo it ran in, in a multi-repo stage ("" = the primary or the
    /// only one).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo: String,
    /// `None`: the session gave none (it could not run it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// The last lines of its output, cut to a few thousand characters.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tail: String,
}

impl CloudSessionCheck {
    /// Ran and exited 0.
    pub fn passed(&self) -> bool {
        self.exit_code == Some(0)
    }
}

/// How a cloud session's own checks ended. Anything but a readable file
/// listing at least one command, every one exiting 0, is never `Passed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CloudChecksState {
    Passed,
    Failed,
    NotRun,
}

/// What a multi-repo cloud session's `done` says of one repo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudRepoResult {
    /// The repo, relative to the plan root.
    pub repo: String,
    /// The result commit pushed to its `-result` branch; `None`: the
    /// session left the repo unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

/// Rounds a cloud attempt's result gets: the first `done`, and one more
/// after a failed intake check, a conflict or a refused result.
pub const CLOUD_INTAKE_ROUNDS: u32 = 2;

/// Where a cloud attempt's result is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CloudIntakePhase {
    /// `done` arrived: the result is fetched and merged next.
    Landing,
    /// Merged into the plan branch; the intake check runs.
    Checking,
    /// Sent back to the session for another round: it works again.
    Returned,
    /// Its `done` reported its own checks failed (it could not fix them):
    /// nothing is landed, a `cloud-checks-failed` item waits for the user.
    /// A message to the stage reaches the session; its next `done` is taken
    /// in as the same round.
    ChecksFailed,
}

/// A brief commit pushed for a later round: the plan tip of that moment
/// plus the same brief, for the session to merge after a conflict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudRebase {
    /// `sambl/cloud/<run>/<attempt>-base<round>`.
    pub branch: String,
    pub brief_commit: String,
    /// The plan commit it was built on.
    pub base_commit: String,
    /// Epoch milliseconds of the push.
    pub pushed_at: String,
}

/// Where a stage's worker runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RunsOn {
    /// A pane on this PC, as every worker ran before cloud workers.
    #[default]
    Local,
    /// A Claude Code cloud session.
    Cloud,
}

impl RunsOn {
    pub fn as_str(self) -> &'static str {
        match self {
            RunsOn::Local => "local",
            RunsOn::Cloud => "cloud",
        }
    }
}

/// A cloud preflight refused a step's push (`cloud_push::cloud_preflight`):
/// the item names the rule and path, never a value, and offers running the
/// step locally.
pub const ATTENTION_CLOUD_PREFLIGHT_REFUSED: &str = "cloud-preflight-refused";

/// A cloud session's `done` reported its own step checks failed: its
/// result is held, not landed, until the user has it fixed or runs the
/// step locally.
pub const ATTENTION_CLOUD_CHECKS_FAILED: &str = "cloud-checks-failed";

/// A cloud start failed (`Error:` line or exit): the attempt failed.
pub const ATTENTION_CLOUD_START_FAILED: &str = "cloud-start-failed";

/// A cloud start named no session (it timed out, ended quietly, or the
/// daemon restarted while it ran): one may exist. The item links what the
/// launcher printed (`log_path`) and offers starting it again once the
/// user found no session on claude.ai (`CloudRetryUnconfirmed`), or
/// running the step locally.
pub const ATTENTION_CLOUD_START_UNCONFIRMED: &str = "cloud-start-unconfirmed";

/// A multi-repo cloud session waits for the user's approval of its
/// `add_repo` calls on claude.ai for twice the plan's
/// `worker_stall_minutes`: the item links the session and offers running
/// the step locally.
pub const ATTENTION_CLOUD_APPROVAL_WAITING: &str = "cloud-approval-waiting";

/// A cloud start or follow-up hit the account's usage limit: the attempt
/// waits until the user starts it again or runs the step locally.
pub const ATTENTION_CLOUD_USAGE_LIMIT: &str = "cloud-usage-limit";

/// A cloud session's account neared or hit its usage limit and a new
/// session on another cloud-ready account continues the step from what
/// the earlier one pushed (`CloudSessionRestarting`): the item names both
/// accounts and links the earlier session for the user to archive.
pub const ATTENTION_CLOUD_SESSION_RESTARTED: &str = "cloud-session-restarted";

impl WorkspaceSettings {
    /// Whether cloud workers are on for this workspace: its own choice,
    /// else the machine's.
    /// Whether new steps of the workspace run in the cloud unless they
    /// give a local reason (`WorkspaceCloudWorkers::default_runs_on`).
    pub fn cloud_by_default(&self) -> bool {
        self.cloud_workers
            .as_ref()
            .is_some_and(WorkspaceCloudWorkers::cloud_by_default)
    }

    pub fn cloud_workers_enabled(&self, global: &GlobalSettings) -> bool {
        self.cloud_workers
            .as_ref()
            .and_then(|own| own.enabled)
            .unwrap_or(global.cloud_workers.enabled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Command, Stage};

    fn workspace(json: &str) -> WorkspaceSettings {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn cloud_workers_are_off_by_default_and_old_records_read_so() {
        let global = GlobalSettings::default();
        assert_eq!(
            global.cloud_workers,
            CloudWorkers {
                enabled: false,
                max_parallel: 2,
                poll_seconds: 60
            }
        );
        // Records written before the setting existed.
        let old: GlobalSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(old.cloud_workers, CloudWorkers::default());
        let partial: GlobalSettings =
            serde_json::from_str(r#"{"cloud_workers":{"enabled":true}}"#).unwrap();
        assert!(partial.cloud_workers.enabled);
        assert_eq!(
            partial.cloud_workers.max_parallel,
            DEFAULT_CLOUD_MAX_PARALLEL
        );
        assert_eq!(
            partial.cloud_workers.poll_seconds,
            DEFAULT_CLOUD_POLL_SECONDS
        );
        let ws = workspace(r#"{"workspace_id":"root:c:/repo"}"#);
        assert_eq!(ws.cloud_workers, None);
        assert!(!ws.cloud_workers_enabled(&global));
        // Unset fields stay out of the record.
        let json = serde_json::to_string(&ws).unwrap();
        assert!(!json.contains("cloud_workers"), "{json}");
    }

    #[test]
    fn a_workspace_follows_the_machine_unless_it_overrides_it() {
        let off = GlobalSettings::default();
        let on = GlobalSettings {
            cloud_workers: CloudWorkers {
                enabled: true,
                ..CloudWorkers::default()
            },
            ..GlobalSettings::default()
        };
        let follows = workspace(r#"{"workspace_id":"w","cloud_workers":{}}"#);
        assert!(!follows.cloud_workers_enabled(&off));
        assert!(follows.cloud_workers_enabled(&on));
        let own_on = workspace(r#"{"workspace_id":"w","cloud_workers":{"enabled":true}}"#);
        assert!(own_on.cloud_workers_enabled(&off));
        let own_off = workspace(r#"{"workspace_id":"w","cloud_workers":{"enabled":false}}"#);
        assert!(!own_off.cloud_workers_enabled(&on));
        // The approval record round-trips with the override.
        let approved = workspace(
            r#"{"workspace_id":"w","cloud_workers":{"push_approved":{"origin":"https://github.com/o/r.git","approved_at":"1"}}}"#,
        );
        let record = approved.cloud_workers.clone().unwrap();
        assert_eq!(record.enabled, None);
        assert_eq!(
            record.push_approved.as_ref().map(|p| p.origin.as_str()),
            Some("https://github.com/o/r.git")
        );
        let back: WorkspaceSettings =
            serde_json::from_str(&serde_json::to_string(&approved).unwrap()).unwrap();
        assert_eq!(back, approved);
        assert!(WorkspaceCloudWorkers::default().is_empty());
        assert!(!record.is_empty());
    }

    #[test]
    fn multi_repo_fields_are_optional_and_old_records_read_unchanged() {
        // An attempt and an approval written before the amendment.
        let old: CloudAttempt = serde_json::from_value(serde_json::json!({
            "origin": "https://github.com/o/acme-web", "branch": "b", "result_branch": "b-result",
            "status_branch": "b-status", "brief_commit": "c", "base_commit": "p", "pushed_at": "1",
        }))
        .unwrap();
        assert!(old.repos.is_empty() && old.claude_branches_at_push.is_empty());
        assert_eq!(
            old.claude_account, None,
            "an older attempt is on the default account"
        );
        assert!(
            old.all_pushed(),
            "a single-repo attempt is pushed once recorded"
        );
        let json = serde_json::to_string(&old).unwrap();
        assert!(
            !json.contains("repos")
                && !json.contains("claude_branches_at_push")
                && !json.contains("claude_account")
                && !json.contains("save")
                && !json.contains("earlier_sessions"),
            "{json}"
        );
        assert!(old.save_asked_at.is_none() && old.earlier_sessions.is_empty());
        let repo = |name: &str, pushed_at: Option<&str>| CloudRepoBranch {
            repo: name.into(),
            origin: format!("https://github.com/o/{name}"),
            brief_commit: "c".into(),
            base_commit: "p".into(),
            pushed_at: pushed_at.map(str::to_string),
            claude_branches_at_push: Vec::new(),
            stray_branches: Vec::new(),
            result_commit: None,
            landed_commit: None,
            rebases: Vec::new(),
        };
        let mut multi = CloudAttempt {
            repos: vec![repo("acme-web", Some("1")), repo("acme-api", None)],
            ..old.clone()
        };
        assert!(!multi.all_pushed());
        multi.repos[1].pushed_at = Some("2".into());
        assert!(multi.all_pushed());
        let back: CloudAttempt =
            serde_json::from_str(&serde_json::to_string(&multi).unwrap()).unwrap();
        assert_eq!(back, multi);

        let approval: CloudPushApproval =
            serde_json::from_str(r#"{"origin":"https://github.com/o/acme-web","approved_at":"1"}"#)
                .unwrap();
        assert!(approval.approves("https://github.com/o/acme-web"));
        assert!(!approval.approves("https://github.com/o/acme-api"));
        assert_eq!(approval.all_origins(), ["https://github.com/o/acme-web"]);
        assert!(!serde_json::to_string(&approval)
            .unwrap()
            .contains("origins"));
        let both = CloudPushApproval {
            origins: vec![
                "https://github.com/o/acme-api".into(),
                "https://github.com/o/acme-web".into(),
            ],
            ..approval
        };
        assert!(both.approves("https://github.com/o/acme-api"));
        assert_eq!(both.all_origins().len(), 2);

        // A stage's primary: unset by default, set and cleared by an edit.
        let stage: Stage = serde_json::from_value(serde_json::json!({
            "id": "s", "kind": "implementor", "title": "t", "status": "queued",
            "progress": 0.0, "done_items": 0, "total_items": 0, "owner": null,
            "gate": false, "proposed_by": "human", "accepted": true,
        }))
        .unwrap();
        assert_eq!(stage.cloud_primary, None);
        assert!(!serde_json::to_string(&stage)
            .unwrap()
            .contains("cloud_primary"));
        let edit: Command = serde_json::from_str(
            r#"{"kind":"plan-edit-stage","run_id":"r","stage_id":"s","cloud_primary":"acme-web"}"#,
        )
        .unwrap();
        assert!(matches!(
            edit,
            Command::PlanEditStage { cloud_primary: Some(ref primary), .. } if primary == "acme-web"
        ));
        let approve: Command = serde_json::from_str(
            r#"{"kind":"cloud-push-approve","workspace_id":"w","origin":"o"}"#,
        )
        .unwrap();
        assert!(matches!(
            approve,
            Command::CloudPushApprove { ref origins, .. } if origins.is_empty()
        ));
    }

    #[test]
    fn runs_on_is_local_unless_a_stage_says_cloud() {
        assert_eq!(RunsOn::default(), RunsOn::Local);
        let stage: Stage = serde_json::from_value(serde_json::json!({
            "id": "s", "kind": "implementor", "title": "t", "status": "queued",
            "progress": 0.0, "done_items": 0, "total_items": 0, "owner": null,
            "gate": false, "proposed_by": "human", "accepted": true,
        }))
        .unwrap();
        assert_eq!(stage.runs_on, None);
        assert!(!serde_json::to_string(&stage).unwrap().contains("runs_on"));
        let cloud: Command = serde_json::from_str(
            r#"{"kind":"plan-edit-stage","run_id":"r","stage_id":"s","runs_on":"cloud"}"#,
        )
        .unwrap();
        assert!(matches!(
            cloud,
            Command::PlanEditStage {
                runs_on: Some(RunsOn::Cloud),
                ..
            }
        ));
        let left: Command =
            serde_json::from_str(r#"{"kind":"plan-edit-stage","run_id":"r","stage_id":"s"}"#)
                .unwrap();
        assert!(matches!(left, Command::PlanEditStage { runs_on: None, .. }));
        assert_eq!(RunsOn::Cloud.as_str(), "cloud");
        assert!(serde_json::from_str::<RunsOn>(r#""remote""#).is_err());
    }
}
