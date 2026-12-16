//! The public build's stand-ins for cloud workers (ADR-009), a private-build
//! part (build.rs): `cloud*.rs`, `credential_holds.rs` and
//! `git_credentials.rs` are not in this build, so every stage runs on this
//! PC. The wire keeps its cloud types (clients share it); the daemon refuses
//! a cloud step and the cloud settings, and a failed network git is
//! reported as git said it (user and password cut from URLs).

use sambl_wire::*;

use crate::{Daemon, DaemonError};

/// What the cloud commands answer in this build.
fn not_in_this_build() -> DaemonError {
    DaemonError::Rejected(
        "this build of Sambl has no cloud workers: every step runs on this PC".into(),
    )
}

pub(crate) mod cloud {
    use sambl_wire::*;

    use crate::prepare::Access;
    use crate::DaemonError;

    /// The wait a stage shows for a cloud-ready account: never in this build.
    pub(crate) const CLOUD_ACCOUNT_WAIT: &str = "a cloud-ready Claude account";
    /// The refusal of a direct push approval.
    pub(crate) const DIRECT_APPROVE_REFUSED: &str =
        "this build of Sambl has no cloud workers: nothing to approve";

    /// No stage runs in the cloud in this build.
    pub(crate) fn is_cloud(stage: &Stage) -> bool {
        let _ = stage;
        false
    }

    /// No cloud push approvals in this build.
    pub(crate) fn is_push_approval(brief: &Brief) -> bool {
        let _ = brief;
        false
    }

    pub(crate) fn approval_effects(brief: &Brief, action: Option<&str>) -> Vec<Command> {
        let _ = (brief, action);
        Vec::new()
    }

    /// Nothing holds a stage for the cloud in this build.
    pub(crate) fn hold_cloud_stage<A: Access>(
        d: &mut A,
        run_id: &RunId,
        stage_id: &StageId,
    ) -> Result<Option<Vec<u64>>, DaemonError> {
        let _ = (d, run_id, stage_id);
        Ok(None)
    }
}

pub(crate) mod cloud_default {
    /// Said in briefs of workspaces whose steps run in the cloud by default:
    /// none in this build.
    pub(crate) const CLOUD_DEFAULT_LINE: &str = "";

    /// Where a new step runs (`Daemon::stage_placement`).
    pub(crate) struct Placement {
        pub runs_on: Option<sambl_wire::RunsOn>,
        pub repos: Vec<String>,
        pub cloud_primary: Option<String>,
        pub local_reason: Option<String>,
    }
}

pub(crate) mod cloud_mailbox {
    use sambl_wire::*;

    use crate::prepare::Access;
    use crate::DaemonError;

    /// No cloud mailbox: nothing to keep.
    #[derive(Default)]
    pub(crate) struct MailboxState;

    pub(crate) fn running_in_cloud(attempt: &StageAttempt) -> bool {
        let _ = attempt;
        false
    }

    pub(crate) fn is_repo_approval(brief: &Brief) -> bool {
        let _ = brief;
        false
    }

    pub(crate) fn repo_approval_effects(brief: &Brief, action: Option<&str>) -> Vec<Command> {
        let _ = (brief, action);
        Vec::new()
    }

    /// No cloud sessions to poll.
    pub(crate) fn round<A: Access>(d: &mut A, force: bool) -> Result<Vec<u64>, DaemonError> {
        let _ = (d, force);
        Ok(Vec::new())
    }
}

pub(crate) mod cloud_start {
    /// How long a cloud start's launcher may run (kept in the daemon's
    /// settings; nothing starts one in this build).
    pub(crate) const START_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
}

pub(crate) mod cloud_verify {
    use sambl_wire::*;

    /// No Verify plan runs in the cloud in this build.
    pub(crate) fn cloud_session_of(check: &Check) -> Option<&str> {
        let _ = check;
        None
    }

    /// No after-landing stage of a cloud Verify in this build.
    pub(crate) fn is_after_landing_stage(stage: &Stage) -> bool {
        let _ = stage;
        false
    }
}

pub(crate) mod credential_holds {
    use std::path::Path;

    use crate::prepare::Access;
    use crate::worktrees::NetworkGitError;
    use crate::DaemonError;

    /// A job whose network git failed.
    #[derive(Debug, Clone)]
    pub(crate) struct GitJob;

    impl GitJob {
        pub(crate) fn of_workspace(workspace: &str, label: String) -> Self {
            let _ = (workspace, label);
            GitJob
        }
    }

    /// No credential holds in this build: git's own error says it.
    pub(crate) fn note<A: Access, T>(
        d: &mut A,
        job: &GitJob,
        dir: &Path,
        result: &Result<T, NetworkGitError>,
    ) -> Result<Vec<u64>, DaemonError> {
        let _ = (d, job, dir, result);
        Ok(Vec::<u64>::new())
    }
}

pub(crate) mod git_credentials {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use crate::worktrees::without_userinfo;

    /// A failed network git: the repo and git's own error.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) struct NetworkGitError {
        pub repo: PathBuf,
        /// Git's own error, trimmed, with any user or password cut from URLs.
        pub detail: String,
    }

    impl NetworkGitError {
        /// A failure that is no git error of the remote.
        pub(crate) fn other(repo: &Path, detail: impl Into<String>) -> Self {
            Self {
                repo: repo.to_path_buf(),
                detail: detail.into(),
            }
        }

        /// The same failure with git's text reworded (a prefix, a redaction).
        pub(crate) fn map_detail(mut self, f: impl FnOnce(&str) -> String) -> Self {
            self.detail = f(&self.detail);
            self
        }

        /// This build does not look into credential failures.
        pub(crate) fn is_credentials(&self) -> bool {
            false
        }
    }

    impl std::fmt::Display for NetworkGitError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(&self.detail)
        }
    }

    impl From<NetworkGitError> for String {
        fn from(error: NetworkGitError) -> Self {
            error.to_string()
        }
    }

    /// A network git in `dir` failed: git's error (`None` = it timed out).
    pub(crate) fn failure(
        dir: &Path,
        args: &[&str],
        stderr: Option<&str>,
        timeout: Duration,
    ) -> NetworkGitError {
        let _ = args;
        NetworkGitError {
            repo: dir.to_path_buf(),
            detail: match stderr {
                Some(stderr) => without_userinfo(stderr.trim()),
                None => format!("stopped after {} s", timeout.as_secs()),
            },
        }
    }
}

impl Daemon {
    /// No attempt runs in the cloud in this build.
    pub(crate) fn is_cloud_attempt(&self, attempt: &StageAttempt) -> bool {
        let _ = attempt;
        false
    }

    pub(crate) fn holds_failed_checks(attempt: &StageAttempt) -> bool {
        let _ = attempt;
        false
    }

    /// No workspace runs its steps in the cloud by default in this build.
    pub(crate) fn cloud_by_default(&self, run: &Run) -> bool {
        let _ = run;
        false
    }

    /// Where a new step runs: on this PC; a cloud step is refused.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn stage_placement(
        &self,
        run: &Run,
        kind: &str,
        title: &str,
        spec: &str,
        runs_on: Option<RunsOn>,
        repos: Vec<String>,
        cloud_primary: Option<String>,
        local_reason: Option<String>,
    ) -> Result<cloud_default::Placement, DaemonError> {
        let _ = (run, kind, title, spec);
        if runs_on == Some(RunsOn::Cloud) || cloud_primary.is_some() {
            return Err(not_in_this_build());
        }
        Ok(cloud_default::Placement {
            runs_on,
            repos,
            cloud_primary: None,
            local_reason,
        })
    }

    pub(crate) fn checked_cloud_primary(
        &self,
        run_id: &RunId,
        primary: &str,
        repos: &[String],
    ) -> Result<String, DaemonError> {
        let _ = (run_id, primary, repos);
        Err(not_in_this_build())
    }

    /// An edited step keeps its reason as given.
    pub(crate) fn edited_local_reason(
        &self,
        run: &Run,
        stage_id: &StageId,
        current: (Option<RunsOn>, Option<&str>),
        runs_on: Option<RunsOn>,
        local_reason: Option<String>,
    ) -> Result<Option<String>, DaemonError> {
        let _ = (run, stage_id, current);
        if runs_on == Some(RunsOn::Cloud) {
            return Err(not_in_this_build());
        }
        Ok(local_reason)
    }

    pub(crate) fn set_workspace_cloud_workers(
        &mut self,
        workspace_id: String,
        enabled: Option<bool>,
    ) -> Result<Vec<u64>, DaemonError> {
        let _ = workspace_id;
        match enabled {
            Some(true) => Err(not_in_this_build()),
            _ => Ok(Vec::new()),
        }
    }

    pub(crate) fn set_workspace_cloud_defaults(
        &mut self,
        workspace_id: &str,
        default_runs_on: Option<RunsOn>,
        default_cloud_primary: Option<String>,
        verify_in_cloud: Option<bool>,
        secret_checks_run: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let _ = (
            workspace_id,
            default_runs_on,
            default_cloud_primary,
            verify_in_cloud,
            secret_checks_run,
        );
        Err(not_in_this_build())
    }

    pub(crate) fn set_workspace_cloud_allow_paths(
        &mut self,
        workspace_id: &str,
        allow_paths: Vec<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let _ = (workspace_id, allow_paths);
        Err(not_in_this_build())
    }

    pub(crate) fn set_workspace_cloud_deny_paths(
        &mut self,
        workspace_id: &str,
        deny_paths: Vec<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let _ = (workspace_id, deny_paths);
        Err(not_in_this_build())
    }

    pub(crate) fn approve_cloud_push(
        &mut self,
        workspace_id: &str,
        repo: &str,
        origin: &str,
        origins: &[String],
        allow_paths: &[String],
    ) -> Result<Vec<u64>, DaemonError> {
        let _ = (workspace_id, repo, origin, origins, allow_paths);
        Err(not_in_this_build())
    }

    pub(crate) fn ask_cloud_push_again(
        &mut self,
        workspace_id: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let _ = workspace_id;
        Err(not_in_this_build())
    }

    pub(crate) fn retry_cloud_start(&mut self, attempt_id: &str) -> Result<Vec<u64>, DaemonError> {
        let _ = attempt_id;
        Err(not_in_this_build())
    }

    pub(crate) fn retry_unconfirmed_cloud_start(
        &mut self,
        run_id: &RunId,
        stage_id: &StageId,
        confirmed: bool,
    ) -> Result<Vec<u64>, DaemonError> {
        let _ = (run_id, stage_id, confirmed);
        Err(not_in_this_build())
    }

    /// Nothing to recover: no cloud attempts.
    pub(crate) fn recover_cloud_attempt(
        &mut self,
        attempt: &StageAttempt,
        stage: &Stage,
    ) -> Result<bool, DaemonError> {
        let _ = (attempt, stage);
        Ok(false)
    }

    /// `plan run-locally`: every step already runs on this PC.
    pub(crate) fn stage_run_locally(
        &mut self,
        run_id: &RunId,
        stage_id: &StageId,
        reason: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let _ = (run_id, stage_id, reason);
        Err(not_in_this_build())
    }

    pub(crate) fn plan_verify_locally(
        &mut self,
        run_id: &RunId,
        reason: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let _ = (run_id, reason);
        Err(not_in_this_build())
    }

    /// No cloud wait to lift.
    pub(crate) fn cloud_wait_lifted(&self, attempt: &StageAttempt) -> Result<bool, DaemonError> {
        let _ = attempt;
        Ok(false)
    }

    /// No message goes to a cloud session.
    pub(crate) fn for_cloud_session(
        &self,
        message: &OrchestrationMessage,
    ) -> Result<bool, DaemonError> {
        let _ = message;
        Ok(false)
    }

    pub(crate) fn cloud_stop_notice(
        &mut self,
        attempt: &StageAttempt,
    ) -> Result<Vec<u64>, DaemonError> {
        let _ = attempt;
        Ok(Vec::new())
    }

    pub(crate) fn accept_cloud_result(
        &mut self,
        attempt: &StageAttempt,
    ) -> Result<Vec<u64>, DaemonError> {
        let _ = attempt;
        Err(not_in_this_build())
    }

    /// Nothing lands from the cloud.
    pub(crate) fn land_cloud_result(
        &self,
        attempt: &StageAttempt,
    ) -> Result<(), crate::worktrees::MergeRefusal> {
        let _ = attempt;
        Ok(())
    }

    pub(crate) fn dropped_cloud_result(&self, attempt: &StageAttempt) -> Option<String> {
        let _ = attempt;
        None
    }

    /// No cloud checks to take in.
    pub(crate) fn cloud_intake_checked(&mut self, check: &Check) -> Result<Vec<u64>, DaemonError> {
        let _ = check;
        Ok(Vec::new())
    }

    /// A Verify plan runs on this PC: `(no seqs, not in the cloud)`.
    pub(crate) fn begin_cloud_verification(
        &mut self,
        run_id: &RunId,
        stage: &Stage,
    ) -> Result<(Vec<u64>, bool), DaemonError> {
        let _ = (run_id, stage);
        Ok((Vec::new(), false))
    }

    /// After-landing checks run on this PC.
    pub(crate) fn after_landing_in_cloud(
        &mut self,
        run: &Run,
        testing: &EffectiveTesting,
        landed: &[crate::checks::Landed],
    ) -> Result<Option<Vec<u64>>, DaemonError> {
        let _ = (run, testing, landed);
        Ok(None)
    }

    /// No failed cloud pushes to retry.
    pub(crate) fn retry_cloud_pushes(&mut self) -> Result<Vec<u64>, DaemonError> {
        Ok(Vec::new())
    }
}
