//! The public build's stand-in for the remote check host (`check_host/`,
//! ADR-007), a private-build part (build.rs): this build has none, so every
//! check runs on this PC. The check host settings and commands of the wire
//! stay (clients share it); the daemon refuses to set a host, and the jobs a
//! host would start are types without values, so nothing here ever runs.

use sambl_wire::*;

use crate::{Daemon, DaemonError};

/// What the check host commands answer in this build.
fn not_in_this_build() -> DaemonError {
    DaemonError::Rejected(
        "this build of Sambl has no check host: every check runs on this PC".into(),
    )
}

/// No check host: nothing to keep about one.
#[derive(Debug, Default)]
pub(crate) struct HostStates;

/// A check's job on a check host: never made in this build.
#[derive(Clone, Debug)]
pub(crate) enum RemoteJob {}

/// A probe of the check host: never made in this build.
pub(crate) enum TestJob {}

impl TestJob {
    pub fn host(&self) -> &CheckHost {
        match *self {}
    }

    pub fn run(self) -> TestResult {
        match self {}
    }
}

/// What a `TestJob` found: never made in this build.
pub(crate) enum TestResult {}

/// The check host's power: never made in this build.
pub(crate) enum PowerJob {}

impl PowerJob {
    pub fn run(self) {
        match self {}
    }
}

/// A call to the check host's power provider: never made in this build.
pub(crate) enum PowerCall {}

impl PowerCall {
    pub fn run(&self) {
        match *self {}
    }
}

/// A trim of the check host: never made in this build.
pub(crate) enum TrimJob {}

impl TrimJob {
    pub fn run(self) -> Result<CheckHostDisk, String> {
        match self {}
    }
}

impl Daemon {
    /// `SetCheckHost`: refused, unless it removes a host.
    pub(crate) fn set_check_host(
        &mut self,
        host: Option<CheckHost>,
    ) -> Result<Vec<u64>, DaemonError> {
        match host {
            None => Ok(Vec::new()),
            Some(_) => Err(not_in_this_build()),
        }
    }

    /// `WorkspaceSetCheckHost`: refused, unless it removes an override.
    pub(crate) fn set_workspace_check_host(
        &mut self,
        _workspace_id: String,
        own: Option<WorkspaceCheckHost>,
    ) -> Result<Vec<u64>, DaemonError> {
        match own {
            None => Ok(Vec::new()),
            Some(_) => Err(not_in_this_build()),
        }
    }

    /// Nothing to move: no check host.
    pub(crate) fn migrate_workspace_check_hosts(
        &mut self,
        _problems: &mut Vec<String>,
    ) -> Result<(), DaemonError> {
        Ok(())
    }

    pub(crate) fn check_host_test_job(&self, _pin: Option<String>) -> Result<TestJob, DaemonError> {
        Err(not_in_this_build())
    }

    pub(crate) fn check_host_test_finish(
        &mut self,
        result: TestResult,
        _job_host: CheckHost,
    ) -> Result<serde_json::Value, DaemonError> {
        match result {}
    }

    pub(crate) fn check_host_test(
        &mut self,
        _pin: Option<String>,
    ) -> Result<serde_json::Value, DaemonError> {
        Err(not_in_this_build())
    }

    pub(crate) fn check_host_key(&self, _generate: bool) -> Result<serde_json::Value, DaemonError> {
        Err(not_in_this_build())
    }

    pub(crate) fn check_host_power_job(
        &mut self,
        _action: PowerAction,
    ) -> Result<PowerCall, DaemonError> {
        Err(not_in_this_build())
    }

    pub(crate) fn check_host_power_finish(
        &mut self,
        call: PowerCall,
    ) -> Result<CheckHostPower, DaemonError> {
        match call {}
    }

    pub(crate) fn check_host_power(
        &mut self,
        _action: PowerAction,
    ) -> Result<CheckHostPower, DaemonError> {
        Err(not_in_this_build())
    }

    pub(crate) fn check_host_power_on_later(&mut self) -> Result<Vec<u64>, DaemonError> {
        Err(not_in_this_build())
    }

    /// No host to power on for a run.
    pub(crate) fn power_on_for_run(&self, _run_id: &RunId) {}

    pub(crate) fn power_round(&mut self) -> Vec<PowerJob> {
        Vec::new()
    }

    pub(crate) fn check_host_trim(&mut self) -> Option<TrimJob> {
        None
    }

    /// No remote checkouts to free.
    pub(crate) fn reap_check_hosts(&self, _run_ids: &[RunId]) {}
}
