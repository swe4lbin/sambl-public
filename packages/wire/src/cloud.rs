//! Cloud workers (docs/adr/009-cloud-workers.md): a stage's worker as a
//! Claude Code cloud session instead of a local pane, behind a setting that
//! is off by default.

use crate::{GlobalSettings, WorkspaceSettings};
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
    /// Epoch milliseconds of the user's "ask again" (`CloudPushAskAgain`):
    /// a "Not now" answered before it no longer holds cloud steps, and the
    /// next one asks the push approval brief again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_asked_again_at: Option<String>,
}

impl WorkspaceCloudWorkers {
    /// Says nothing: as good as no record.
    pub fn is_empty(&self) -> bool {
        *self == WorkspaceCloudWorkers::default()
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
    /// Epoch milliseconds of the one wake follow-up sent after the status
    /// branch stayed quiet (`CloudWakeSent`): a paused VM resumes on a
    /// follow-up. Cleared when the branch moves again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_sent_at: Option<String>,
    /// The session's result coming back (`CloudIntakeChanged`): set by its
    /// first `done`, `None` before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intake: Option<CloudIntake>,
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

/// A cloud start failed (`Error:` line or exit): the attempt failed.
pub const ATTENTION_CLOUD_START_FAILED: &str = "cloud-start-failed";

/// A cloud start or follow-up hit the account's usage limit: the attempt
/// waits until the user starts it again or runs the step locally.
pub const ATTENTION_CLOUD_USAGE_LIMIT: &str = "cloud-usage-limit";

impl WorkspaceSettings {
    /// Whether cloud workers are on for this workspace: its own choice,
    /// else the machine's.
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
