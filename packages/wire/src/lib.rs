//! `sambl-wire`: the ONLY contract between daemon, UI, and CLI.
//!
//! Rules:
//! - No I/O, no agent names, no UI strings beyond display labels.
//! - Rust types are canonical. JSON Schema is generated from them
//!   (`schemars`) and TypeScript is generated from the schema in CI.
//! - Additive changes only. Deprecate for one minor before removal.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

mod app;
pub use app::*;
mod brief;
pub use brief::*;
mod checks;
mod cloud;
// The remote check host's key parts: private build only (build.rs).
#[cfg(sambl_check_host)]
mod check_host;
mod decisions;
mod knowledge_sync;
mod prod;
mod release;
mod risky;
mod roles;
mod sliders;
mod testing;
#[cfg(sambl_check_host)]
pub use check_host::*;
pub use checks::*;
pub use cloud::*;
pub use decisions::*;
pub use knowledge_sync::*;
pub use prod::*;
pub use release::*;
pub use risky::*;
pub use roles::*;
pub use sliders::*;
pub use testing::*;

/// Protocol version negotiated on connect (capability handshake).
///
/// - 1: the HTTP API needs no credentials.
/// - 2: the HTTP API wants the per-install bearer token on every route but
///   `GET /health`, which reports the daemon's [`Hello`]. Clients send
///   their version in [`PROTOCOL_HEADER`] (browsers: the `protocol` query
///   parameter); the daemon refuses another version with a clear error and
///   names its own in that header on every response. Also the first version
///   with briefs and escalation, permission briefs, waiting agents and the
///   remote listener (`brief-*`, `remote-*`, `push-*`, `agent-waiting`; the
///   `briefs` and `remote-access` features): a version 1 daemon from before
///   them took none of these commands.
pub const PROTOCOL_VERSION: u32 = 2;

/// Request and response header carrying [`PROTOCOL_VERSION`].
pub const PROTOCOL_HEADER: &str = "X-Sambl-Protocol";

/// Request header of an agent's own CLI on `POST /cmd`: its agent id
/// (`SAMBL_AGENT_ID`). The daemon answers with [`NOTICE_HEADER`] when it
/// holds a notice for that agent (its knowledge digest), once.
pub const AGENT_HEADER: &str = "X-Sambl-Agent";

/// Response header with a one-line notice for the asking agent; the CLI
/// prints it to stderr.
pub const NOTICE_HEADER: &str = "X-Sambl-Notice";

/// Optional capabilities of this build, announced in [`Hello::features`].
///
/// `request-replay`: a `/cmd` request carrying [`RpcRequest::request_id`]
/// is applied once; the same id again gets the first answer (waiting for
/// it while it runs), so a client may resend a request whose answer it
/// never got.
pub const FEATURES: &[&str] = &["bearer-token", "briefs", "remote-access", "request-replay"];

/// [`RpcError::code`] of a resent request whose first try is still running:
/// ask again later with the same [`RpcRequest::request_id`].
pub const STILL_RUNNING_CODE: i32 = -32001;

/// What to do about a daemon older than its client.
pub const RESTART_DAEMON_HINT: &str = "restart the daemon so it runs the current build: \
     `sambl daemon stop`, then `sambl daemon start` (or scripts\\restart-sambl.cmd)";

/// Why a client of protocol `client` cannot talk to a daemon of protocol
/// `daemon`, or `None` when they match.
pub fn protocol_mismatch(daemon: u32, client: u32) -> Option<String> {
    match client.cmp(&daemon) {
        std::cmp::Ordering::Equal => None,
        std::cmp::Ordering::Greater => Some(format!(
            "the daemon is too old: it speaks protocol {daemon}, this client protocol {client}; \
             {RESTART_DAEMON_HINT}"
        )),
        std::cmp::Ordering::Less => Some(format!(
            "the daemon is too new: it speaks protocol {daemon}, this client protocol {client}; \
             use the CLI and window of the daemon's build (rebuild them, or reload the window)"
        )),
    }
}

/// Stable contract name every client sends first.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Hello {
    pub protocol_version: u32,
    pub features: Vec<String>,
    pub client: String,
}

impl Hello {
    /// This build's hello, sent as `client` (a daemon names itself).
    pub fn ours(client: &str) -> Hello {
        Hello {
            protocol_version: PROTOCOL_VERSION,
            features: FEATURES.iter().map(|f| f.to_string()).collect(),
            client: client.into(),
        }
    }

    /// Daemon side: the features both ends have, or why `theirs` cannot
    /// talk to this daemon.
    pub fn negotiate(theirs: &Hello) -> Result<Vec<String>, String> {
        if let Some(why) = protocol_mismatch(PROTOCOL_VERSION, theirs.protocol_version) {
            return Err(why);
        }
        Ok(theirs
            .features
            .iter()
            .filter(|f| FEATURES.contains(&f.as_str()))
            .cloned()
            .collect())
    }

    /// Client side: why the daemon that answered `daemon` cannot serve this
    /// client, if it cannot.
    pub fn check_daemon(daemon: &Hello) -> Result<(), String> {
        match protocol_mismatch(daemon.protocol_version, PROTOCOL_VERSION) {
            Some(why) => Err(format!("{} ({why})", daemon.client)),
            None => Ok(()),
        }
    }
}

// ---------------------------------------------------------------------------
// IDs: opaque strings, never integers across the wire (stable for replay).
// ---------------------------------------------------------------------------

macro_rules! id {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
        pub struct $name(pub String);
    };
}

id!(RunId);
id!(TaskId);
id!(AgentId);
id!(PaneId);
id!(StageId);
id!(ArtifactId);

// ---------------------------------------------------------------------------
// Pipeline ordering is sequential unless stages explicitly share a
// parallel_group. Group members are eligible together after earlier stages.
/// Maximum number of workers dispatched for one run.
pub const MAX_PARALLEL_STAGES: usize = 4;

/// Template palette for `+ Add`. Custom covers free-form human/agent steps
/// ("add sign-in button") with a spec; new variants only when the
/// orchestrator needs a new *kind* of step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum StageKind {
    Architect,
    Implementor,
    Reviewer,
    BrowserTest,
    ParitySweep,
    Verify,
    Brief,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum StageStatus {
    Queued,
    Running,
    Blocked,
    Done,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ProposedBy {
    Human,
    Agent,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Stage {
    pub id: StageId,
    pub kind: StageKind,
    pub title: String,
    /// Free-form brief: what "done" means, acceptance notes, links.
    /// Written by human or agent; empty on pre-spec events.
    #[serde(default)]
    pub spec: String,
    pub status: StageStatus,
    pub progress: f32,
    pub done_items: u32,
    pub total_items: u32,
    pub owner: Option<AgentId>,
    /// True = blocks all later stages until approved/done.
    pub gate: bool,
    pub proposed_by: ProposedBy,
    /// Accepted into `Pipeline.stages` order. Agent-added stages are
    /// `accepted: false` until a human accepts them.
    pub accepted: bool,
    /// Accepted by the daemon the moment it was proposed, because the plan's
    /// effective `auto_accept_stages` was on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_accepted: bool,
    /// Explicit opt-in for concurrent execution with other members of this group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel_group: Option<String>,
    /// Workspace repos (paths relative to the root, `/`-separated) the stage
    /// works in, in a multi-repo workspace. Empty = the plan's repos, or every
    /// discovered repo while the plan has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<String>,
    /// Testing level the stage runs at; `None` = the plan's effective
    /// default. Agents choose within the plan's `min_test_level..=
    /// max_test_level`; the user may choose any level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_level: Option<TestLevel>,
    /// One line on why this level (`TEST_LEVEL_REASON_MAX` characters).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub test_level_reason: String,
    /// Who last set `test_level` or its reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_level_set_by: Option<TestLevelSetter>,
    /// The user accepted merging risky paths up to this level without
    /// testing at it (`AttemptRiskyResolve`); risky paths whose minimum is
    /// at most this level no longer hold the stage's merges.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk_accepted: Option<TestLevel>,
    /// Added by the daemon, not by the user or an orchestrator: the "Verify
    /// plan" stage of a plan with final verification before landing. It runs
    /// the plan's checks itself and starts an agent only when they fail. The
    /// user may remove it; it is then not added again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_added: bool,
    /// Where the stage's worker runs; `None` = on this PC
    /// (docs/adr/009-cloud-workers.md).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs_on: Option<RunsOn>,
    /// The repo a multi-repo cloud stage's session starts in and reports
    /// through (its status branch); `None` = the first of its repos in
    /// sorted order (ADR-009 amendment 2026-12, A2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud_primary: Option<String>,
    /// Why the stage runs on this PC, given when its workspace runs steps in
    /// the cloud by default (`WorkspaceCloudWorkers::default_runs_on`):
    /// "needs the Mac test server", "needs a device".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum AttemptStatus {
    Created,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

/// Durable execution identity for one run of a stage.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct StageAttempt {
    pub id: String,
    pub run_id: RunId,
    pub stage_id: StageId,
    pub number: u32,
    pub status: AttemptStatus,
    pub agent_id: Option<AgentId>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub heartbeat_at: Option<String>,
    pub exit_reason: Option<String>,
    /// Set while the worker is stalled: none of its progress signals (new
    /// output, typed input, a commit, a worker command, CPU use) moved for
    /// its plan's `worker_stall_minutes`. The time (epoch ms) they last
    /// moved; cleared as soon as one moves again (docs/daemon-ops.md,
    /// "Stalled workers"). It replaces the old `deadline_at`, which was set
    /// at creation and never enforced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stalled_since: Option<String>,
    /// The attempt's checkout. Recorded at dispatch for plan-branch attempts
    /// (`plan_branch` set), and when the attempt was interrupted (plan paused
    /// with stop workers), so a later attempt can continue its partial work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<AttemptWorktree>,
    /// The workspace setup commands (`WorkspaceSettings::setup_commands`)
    /// run in the attempt's checkouts, one per repo, in the order they ran.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub setup: Vec<AttemptSetup>,
    /// The testing level the attempt runs at, fixed when it started (see
    /// `AttemptTestLevel`). `None` before it starts, and on older attempts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_level: Option<AttemptTestLevel>,
    /// The knowledge entries the attempt's brief carried in full
    /// (`AttemptKnowledgeBriefed`): a reused worker taking its next stage is
    /// sent the relevant entries it has not had yet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub briefed_knowledge: Vec<KnowledgeId>,
    /// Per repo, the commit the attempt started from
    /// (`AttemptStartCommits`): its checkout's HEAD when it began, for a
    /// reused worker when this attempt began. Checks of the attempt give
    /// it as `SAMBL_STAGE_BASE[_<REPO>]`. Empty on older attempts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub start_commits: Vec<AttemptStartCommit>,
    /// A cloud attempt's pushed branch (`CloudAttemptPushed`,
    /// docs/adr/009-cloud-workers.md). `None` for local attempts and cloud
    /// attempts not pushed yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud: Option<CloudAttempt>,
    /// The worker's handover for the next steps (`worker done --handover`,
    /// a cloud session's `Sambl-Handover`), as the plan's orchestrator last
    /// left it (`PlanSetHandover`). Worker-reported, never checked: shown
    /// with "verify before relying on it". At most `MAX_HANDOVER_CHARS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handover: Option<String>,
    /// The sizes of the optional sections a fresh worker's brief (local or
    /// cloud) carried about the plan's work so far
    /// (`AttemptBriefSections`). `None` when it carried neither, and on
    /// older attempts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief_sections: Option<BriefSections>,
}

/// What a fresh worker's brief carried about the plan's earlier work
/// (`StageAttempt::brief_sections`), in characters as built (before any
/// command-line fitting).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BriefSections {
    /// The "Handover from earlier steps" section; 0 = none.
    pub handover_chars: u32,
    /// Earlier stages whose handover it shows.
    pub handover_stages: u32,
    /// Earlier handovers left out for its length limit.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub handover_left_out: u32,
    /// The list of files changed on the plan branch; 0 = none.
    pub changed_files_chars: u32,
}

/// Longest handover (`StageAttempt::handover`) accepted, in characters.
pub const MAX_HANDOVER_CHARS: usize = 1500;

/// The handover check of `worker done` and `plan handover`: `None` for an
/// empty text, the trimmed text, or why it is refused.
pub fn checked_handover(text: &str) -> Result<Option<String>, String> {
    let text = text.trim();
    let chars = text.chars().count();
    if chars > MAX_HANDOVER_CHARS {
        return Err(format!(
            "the handover is {chars} characters; the limit is {MAX_HANDOVER_CHARS}: shorten it and retry"
        ));
    }
    Ok((!text.is_empty()).then(|| text.to_string()))
}

/// One repo's commit an attempt started from (`StageAttempt::start_commits`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttemptStartCommit {
    /// Path relative to the workspace root; "" for a single-repo workspace.
    pub repo: String,
    pub commit: String,
}

/// State of one repo's setup command in an attempt's checkout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SetupStatus {
    Running,
    Done,
    Failed,
    /// Not run: the same command already succeeded in this checkout with the
    /// same lockfiles (a recycled checkout or a shared plan worktree).
    Skipped,
}

/// One repo's setup command in an attempt's checkout: started after the
/// checkout was created (or `sambl worker repo add` added the repo) and
/// before the worker starts (or the repo is handed to it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttemptSetup {
    /// Path relative to the workspace root; "" for a single-repo workspace.
    pub repo: String,
    pub command: String,
    /// The checkout it runs in.
    pub path: String,
    pub status: SetupStatus,
    /// Epoch ms.
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Why it failed (exit code, timeout, spawn error).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The full output, next to the daemon's other logs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_path: Option<String>,
    /// The last lines of the output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tail: Option<String>,
    /// Lockfiles of the checkout when it ran (`package-lock.json=<sha>`);
    /// a later attempt in the same checkout skips an unchanged install.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lockfile_key: Option<String>,
    /// Peak commit of its process tree in bytes, once it ended on Windows:
    /// the next run of the same command waits until about that much is
    /// free (`GlobalSettings::check_memory_estimate_mb`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_commit: Option<u64>,
}

/// An attempt's Git checkout: its directory and branch. A worker that runs
/// directly in its plan worktree has `branch == plan_branch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttemptWorktree {
    pub path: String,
    pub branch: String,
    /// Commit the checkout started from (the plan branch tip at dispatch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<String>,
    /// Plan integration branch the work merges into. `None` = legacy attempt
    /// that forked from, and merges into, the user's checkout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_branch: Option<String>,
    /// The checkout was recycled from an earlier worker of the same plan
    /// (`git checkout -B`), so ignored files such as `node_modules` survive.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recycled: bool,
    /// Multi-repo workspace: the repo checkouts under `path`, which is then
    /// the mirror root (the plan root for a worker in the plan worktrees).
    /// Empty for a single-repo checkout.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<AttemptRepo>,
    /// Merged residue (`AttemptCheckoutResidue`): the removal of this
    /// finished checkout was vetted (merged, clean) and started, but the
    /// folder could not be deleted yet, typically because a process still
    /// had it open on Windows. Sweeps keep retrying the removal without
    /// asking Git whether the work is merged (the branch may be pruned by
    /// then), and no attempt ever gets the folder again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending_removal: bool,
}

/// One repo checkout of a multi-repo attempt: a worker worktree on the
/// attempt's `branch`, or the plan worktree when the worker runs on the plan
/// branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttemptRepo {
    /// Path relative to the workspace root.
    pub repo: String,
    /// Absolute path of the checkout.
    pub path: String,
    /// Plan branch tip the checkout started from.
    pub forked_from: String,
}

impl AttemptWorktree {
    /// A worker running directly in the plan worktree, on the plan branch.
    pub fn in_plan_worktree(&self) -> bool {
        self.plan_branch.as_deref() == Some(self.branch.as_str())
    }
}

/// Base branch chosen for one repo of a workspace. `repo` is the path relative
/// to the workspace root; "" is a single-repo workspace's own repo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RepoBase {
    pub repo: String,
    pub base_branch: String,
    /// Request-only (`RunCreate`): create the local branch from
    /// `origin/<base_branch>` when it exists only there. Stored bases never
    /// set it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub create_local: bool,
}

/// Workspace-wide preferences, keyed like `WorkspaceSetArchived`
/// (`root:<normalized root>` or `run:<id>`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceSettings {
    pub workspace_id: String,
    /// Base branch per repo for every plan of the workspace, unless a plan
    /// overrides it (`Run.base_branches`).
    #[serde(default)]
    pub base_branches: Vec<RepoBase>,
    /// Free space to keep on the worktree volume; `None` = 5 GiB
    /// ([`DEFAULT_MIN_FREE_BYTES`]). New plan and worker worktrees need
    /// their estimated size × 1.5 on top of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_free_bytes: Option<u64>,
    /// Folder that holds `sambl-plans/` and `sambl-worktrees/` instead of the
    /// daemon's default root, e.g. on another drive. `None` = the default
    /// root (`SAMBL_WORKTREE_ROOT`, else the user's local data folder).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_root: Option<String>,
    /// Workspace override of `GlobalSettings::auto_accept_claude_trust`;
    /// `None` follows it (`WorkspaceSetClaudeTrust`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_accept_claude_trust: Option<bool>,
    /// Workspace override of `GlobalSettings::claude_usage_status_line`;
    /// `None` follows it (`WorkspaceSetClaudeUsageStatusLine`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_usage_status_line: Option<bool>,
    /// The Claude account (`ClaudeAccount::id`) fresh Claude Code sessions
    /// of this workspace start under, unless their plan picks one; its
    /// roles (Coordinator, ...) always use it (`WorkspaceSetClaudeAccount`).
    /// `None` = `GlobalSettings::claude_default_account`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_account: Option<String>,
    /// Display name (`WorkspaceRename`). `None` = the root folder's basename.
    /// Only a label: the folder, the workspace id, plan roots, plan branches
    /// and worktree paths never change with it. Names need not be unique.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// Command per repo that prepares each new worker checkout (install
    /// dependencies) before its worker starts (`WorkspaceSetSetupCommand`).
    /// Only what is configured here runs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub setup_commands: Vec<RepoSetup>,
    /// Workspace layer of the testing chain (`WorkspaceSetTesting`); unset
    /// values follow `GlobalSettings::testing`.
    #[serde(default, skip_serializing_if = "TestingSettings::is_unset")]
    pub testing: TestingSettings,
    /// Where a new plan's sliders start in this workspace
    /// (`WorkspaceSetPlanSliderDefaults`). Only starting positions: they
    /// write nothing into plans. `None` = every slider starts where the
    /// settings a new plan inherits put it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_slider_defaults: Option<PlanSliderDefaults>,
    /// This workspace's override of the machine's check host
    /// (`GlobalSettings::check_host`, `WorkspaceSetCheckHost`). `None` =
    /// its checks use the machine's host as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_host: Option<WorkspaceCheckHost>,
    /// This workspace's cloud worker record: its override of
    /// `GlobalSettings::cloud_workers` and its push approval
    /// (`WorkspaceSetCloudWorkers`). `None` = it follows the machine's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud_workers: Option<WorkspaceCloudWorkers>,
    /// Production config (`WorkspaceProdSet`, `WorkspaceProdCheckAdd`):
    /// the user's only, never an agent's.
    #[serde(default, skip_serializing_if = "ProductionConfig::is_empty")]
    pub production: ProductionConfig,
    /// Days without user contact after which a done, landed (and released)
    /// plan is suggested for archiving (`PlanArchiveSuggestions`,
    /// `WorkspaceSetArchiveSuggest`). `None` =
    /// [`DEFAULT_ARCHIVE_SUGGEST_AFTER_DAYS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_suggest_after_days: Option<u32>,
}

impl WorkspaceSettings {
    /// The check host this workspace's checks use: the machine's
    /// (`global`) while it is on, unless this workspace turned it off.
    pub fn active_check_host<'a>(&self, global: &'a GlobalSettings) -> Option<&'a CheckHost> {
        let host = global.check_host.as_ref().filter(|host| host.enabled)?;
        match &self.check_host {
            Some(own) if !own.enabled => None,
            _ => Some(host),
        }
    }
}

/// A workspace's override of the machine's check host: off, or on with
/// commands that stay on this PC and setup commands for the box.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(from = "StoredWorkspaceCheckHost")]
pub struct WorkspaceCheckHost {
    /// Off: every check of this workspace runs on this PC.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Commands that always run on this PC: exact command text, or a
    /// pattern with `*` (`node scripts/verify-*-e2e.mjs`). Empty = every
    /// command of the workspace may run remotely.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local_commands: Vec<String>,
    /// Setup command per repo on the box, when the workspace's own
    /// (`WorkspaceSettings::setup_commands`) is Windows-only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub setup_commands: Vec<RepoSetup>,
    /// The host itself, as journals kept it while the host was a
    /// workspace setting. Opening the journal moves it to
    /// `GlobalSettings::check_host`; nothing else reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    pub legacy_host: Option<CheckHost>,
}

impl Default for WorkspaceCheckHost {
    fn default() -> Self {
        WorkspaceCheckHost {
            enabled: true,
            local_commands: Vec::new(),
            setup_commands: Vec::new(),
            legacy_host: None,
        }
    }
}

impl WorkspaceCheckHost {
    /// Says nothing the machine's host does not: as good as no override.
    pub fn is_default(&self) -> bool {
        *self == WorkspaceCheckHost::default()
    }
}

/// `WorkspaceCheckHost` as journals hold it: today's shape, or the whole
/// host side by side with the workspace's parts, from the time the host
/// was a workspace setting.
#[derive(Deserialize)]
struct StoredWorkspaceCheckHost {
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default)]
    local_commands: Vec<String>,
    #[serde(default)]
    setup_commands: Vec<RepoSetup>,
    #[serde(default)]
    legacy_host: Option<CheckHost>,
    #[serde(default)]
    destination: Option<String>,
    #[serde(default)]
    port: Option<u16>,
    #[cfg(sambl_check_host)]
    #[serde(default)]
    host_key: Option<String>,
    #[serde(default)]
    base_dir: Option<String>,
    #[serde(default)]
    slots: Option<u32>,
    #[serde(default)]
    memory_limit_mb: Option<u64>,
    #[serde(default)]
    boot_wait_secs: Option<u32>,
    #[serde(default)]
    identity_file: Option<String>,
    #[serde(default)]
    power: Option<PowerSettings>,
}

impl From<StoredWorkspaceCheckHost> for WorkspaceCheckHost {
    fn from(stored: StoredWorkspaceCheckHost) -> Self {
        let old = match (stored.destination, stored.base_dir) {
            // The old shape: there `enabled` turned the host itself off.
            (Some(destination), Some(base_dir)) => Some(CheckHost {
                destination,
                port: stored.port,
                #[cfg(sambl_check_host)]
                pin: HostKeyPin {
                    host_key: stored.host_key,
                },
                base_dir,
                slots: stored.slots,
                memory_limit_mb: stored.memory_limit_mb,
                boot_wait_secs: stored.boot_wait_secs,
                identity_file: stored.identity_file,
                enabled: stored.enabled,
                power: stored.power,
                fallback: CheckHostFallback::Local,
                local_up_to: None,
            }),
            _ => None,
        };
        WorkspaceCheckHost {
            enabled: stored.enabled || old.is_some(),
            local_commands: stored.local_commands,
            setup_commands: stored.setup_commands,
            legacy_host: stored.legacy_host.or(old),
        }
    }
}

/// The remote Linux host that runs check commands over SSH, one for the
/// machine (`GlobalSettings::check_host`). Agents and the daemon stay on
/// this PC; only check commands run there.
/// Holds no secret: the key is a file path, the host key is public.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckHost {
    /// `user@address` (an IP, a DNS or Tailscale name). Not an ssh_config
    /// alias: the daemon reads no ssh config (`-F none`).
    pub destination: String,
    /// `None` = 22.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// The pinned host key (`HostKeyPin`): private build only.
    #[cfg(sambl_check_host)]
    #[serde(flatten)]
    pub pin: HostKeyPin,
    /// Absolute POSIX folder that holds everything Sambl keeps on the box,
    /// e.g. `/srv/sambl`.
    pub base_dir: String,
    /// Remote commands at once on this host. `None` = 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slots: Option<u32>,
    /// Memory cap of each remote command in MiB. `None` = (box RAM - 1 GiB)
    /// / slots, read by the probe; 0 = none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_limit_mb: Option<u64>,
    /// Seconds a check waits for a booting host before its commands run
    /// here. `None` = 300.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_wait_secs: Option<u32>,
    /// Private key file; `None` = the key Sambl generated for this host
    /// (`CheckHostKey`). A path only, never key material.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_file: Option<String>,
    /// Off keeps the settings but runs every check of every workspace here.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Who powers the box on and off (ADR-007 section 7). `None` = nobody:
    /// it is on, or its owner starts it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power: Option<PowerSettings>,
    /// What a check placed on the host does while the host cannot be
    /// used: run here (`Local`, the default) or wait for it (`Wait`).
    #[serde(default, skip_serializing_if = "CheckHostFallback::is_local")]
    pub fallback: CheckHostFallback,
    /// With `Wait`: the highest testing level whose checks still run here
    /// at once. `None` = hotfix. Verify plan and after-landing checks have
    /// no level: they always wait.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_up_to: Option<TestLevel>,
}

/// What a check does while its check host cannot be used.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CheckHostFallback {
    /// Its commands run on this PC, and it says so.
    #[default]
    Local,
    /// It waits for the host (probing it every 2 min), its time limit
    /// stopped, unless its level is at or below `CheckHost::local_up_to`.
    Wait,
}

impl CheckHostFallback {
    pub fn is_local(&self) -> bool {
        *self == CheckHostFallback::Local
    }

    pub fn as_str(self) -> &'static str {
        match self {
            CheckHostFallback::Local => "local",
            CheckHostFallback::Wait => "wait",
        }
    }
}

/// How the daemon powers a check host on and off. Holds no secret: the
/// provider's API token is a user-only file of the data dir
/// (`<data dir>/check-hosts/scaleway-token`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PowerSettings {
    pub provider: PowerProvider,
    /// `Auto` (default): a stage starting in a workspace that uses the box
    /// or a remote check powers it on. `Ask`: a check that needs it asks the user
    /// first.
    #[serde(default)]
    pub power_on: PowerOn,
    /// Minutes without a remote check and without a running plan in a
    /// workspace that uses the box before it is powered off. `None` = 30; 0 = never.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_minutes: Option<u32>,
}

impl PowerSettings {
    /// The idle time in minutes, default applied (0 = never power off).
    pub fn idle_minutes(&self) -> u32 {
        self.idle_minutes.unwrap_or(30)
    }
}

/// The cloud API that powers a check host on and off. It only powers the
/// configured server on and off: it never creates, deletes or resizes
/// servers or volumes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PowerProvider {
    /// A Scaleway Instance (Instances API v1): `poweron`, and `poweroff`,
    /// which keeps its volumes.
    Scaleway {
        /// e.g. "nl-ams-1".
        zone: String,
        /// The server's id (a UUID).
        server_id: String,
    },
}

/// Whether the daemon powers a check host on by itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PowerOn {
    /// By itself: the user's standing approval.
    #[default]
    Auto,
    /// After the user approves a brief; no answer within the boot wait
    /// runs the check here.
    Ask,
}

/// A check host's power as the user sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PowerStatus {
    Off,
    Starting,
    Up,
    Stopping,
    /// The provider's API failed (`CheckHostPower::detail` says how).
    Error,
}

/// What `CheckHostPower` does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PowerAction {
    /// Ask the provider for the state.
    #[default]
    Status,
    /// Power the box on now (this also approves an `Ask` brief).
    On,
    /// Power it off now; refused while a remote check runs there.
    Off,
}

/// `CheckHostPower`: the check host's power, as the daemon knows it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckHostPower {
    pub host_id: String,
    pub destination: String,
    /// "Scaleway server <id> in <zone>"; `None` = no power control.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// `None` = not known (no power control, or not asked yet).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<PowerStatus>,
    /// The API's error, or what the state means now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// When the state last changed (epoch ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    /// The API token's file (a path; the token never leaves it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_file: Option<String>,
    /// A token is there (the file, else `SCW_SECRET_KEY` of the daemon).
    #[serde(default)]
    pub token_set: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_on: Option<PowerOn>,
    /// Default applied; 0 = never powered off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_minutes: Option<u32>,
    /// When it powers off if nothing uses it until then (epoch ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_off_at: Option<String>,
    /// Why it stays on now ("check-12 runs there", "plan run-3 is running").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_on_by: Option<String>,
    /// The disk under the host's base folder, as the daemon last saw it;
    /// `None` = not seen since the daemon started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<CheckHostDisk>,
}

/// The check host's disk, from its last probe or trim (upkeep trims the box
/// hourly while it is up, ADR-007 section 3).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckHostDisk {
    /// MiB Sambl keeps under the base folder; `None` = not trimmed yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_mb: Option<u64>,
    /// MiB free on the base folder's volume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_mb: Option<u64>,
    /// When it was seen (epoch ms).
    pub at: String,
    /// When upkeep last trimmed the box (epoch ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trimmed_at: Option<String>,
    /// Remote checkouts the last trim removed.
    #[serde(default)]
    pub removed_checkouts: u32,
    /// Package cache files the last trim removed.
    #[serde(default)]
    pub removed_cache_files: u64,
}

impl CheckHost {
    /// The SSH port, default applied.
    pub fn port(&self) -> u16 {
        self.port.unwrap_or(22)
    }

    /// Remote commands at once, default applied.
    pub fn slots(&self) -> u32 {
        self.slots.unwrap_or(1).max(1)
    }

    /// The boot wait, default applied.
    pub fn boot_wait(&self) -> std::time::Duration {
        std::time::Duration::from_secs(u64::from(self.boot_wait_secs.unwrap_or(300)))
    }
    /// `local_up_to`, default applied.
    pub fn local_up_to(&self) -> TestLevel {
        self.local_up_to.unwrap_or(TestLevel::Hotfix)
    }

    /// Whether a check at `level` (`None`: a Verify plan or after-landing
    /// check) waits for the host while it cannot be used, instead of
    /// running here.
    pub fn waits_for(&self, level: Option<TestLevel>) -> bool {
        self.fallback == CheckHostFallback::Wait
            && level.is_none_or(|level| level > self.local_up_to())
    }
}

/// Attention kind: a check host offered a key other than the pinned one.
pub const ATTENTION_CHECK_HOST_KEY: &str = "check-host-key";

/// The `check-host-key` item (one: the host is the machine's).
pub fn check_host_key_attention_id() -> String {
    ATTENTION_CHECK_HOST_KEY.to_string()
}

/// Attention kind: the provider's API failed to power a check host on or
/// off (checks run on this PC meanwhile).
pub const ATTENTION_CHECK_HOST_POWER: &str = "check-host-power";

/// The `check-host-power` item (one: the host is the machine's).
pub fn check_host_power_attention_id() -> String {
    ATTENTION_CHECK_HOST_POWER.to_string()
}

/// File name of the Scaleway API token under `<data dir>/check-hosts`.
pub const SCALEWAY_TOKEN_FILE: &str = "scaleway-token";

/// A repo's worktree setup command, e.g. `npm ci --prefer-offline`. It runs
/// through the shell (`cmd /C` on Windows, `sh -c` elsewhere) in the repo's
/// checkout. A non-zero exit or a timeout fails the attempt before its
/// worker starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RepoSetup {
    /// Path relative to the workspace root; "" for a single-repo workspace.
    pub repo: String,
    pub command: String,
    /// `None` = [`DEFAULT_SETUP_TIMEOUT_SECS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u32>,
}

/// Default time a setup command may run: 15 minutes.
pub const DEFAULT_SETUP_TIMEOUT_SECS: u32 = 900;

impl RepoSetup {
    /// The timeout, default applied.
    pub fn timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(u64::from(
            self.timeout_secs.unwrap_or(DEFAULT_SETUP_TIMEOUT_SECS),
        ))
    }
}

/// Default free-space reserve on the worktree volume: 5 GiB.
pub const DEFAULT_MIN_FREE_BYTES: u64 = 5 << 30;

/// Default `WorkspaceSettings::archive_suggest_after_days`.
pub const DEFAULT_ARCHIVE_SUGGEST_AFTER_DAYS: u32 = 14;

/// Longest workspace display name, in characters (after trimming).
pub const WORKSPACE_NAME_MAX: usize = 80;

impl WorkspaceSettings {
    /// The free-space reserve, default applied.
    pub fn reserve(&self) -> u64 {
        self.min_free_bytes.unwrap_or(DEFAULT_MIN_FREE_BYTES)
    }

    /// `archive_suggest_after_days`, default applied.
    pub fn archive_suggest_days(&self) -> u32 {
        self.archive_suggest_after_days
            .unwrap_or(DEFAULT_ARCHIVE_SUGGEST_AFTER_DAYS)
    }
}

/// Workspace id of a plan: `root:<root>` with `/` separators, no trailing
/// slash and lowercased, or `run:<id>` for a plan without a root.
pub fn workspace_key(root: &str, run_id: &RunId) -> String {
    let root = root
        .trim()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_lowercase();
    if root.is_empty() {
        format!("run:{}", run_id.0)
    } else {
        format!("root:{root}")
    }
}

// ---------------------------------------------------------------------------
// Workspace knowledge (docs/subplans-and-workspace-knowledge.md): operational
// know-how per workspace (how to start, test, screenshot), injected into every
// orchestrator and worker session. Agents propose; the user or an
// orchestrator accepts; the user edits directly.
// ---------------------------------------------------------------------------

id!(KnowledgeId);
id!(KnowledgeProposalId);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum KnowledgeSection {
    /// Install, bootstrap, services to restart (e.g. Docker).
    Setup,
    /// Starting the local stack: scripts, ports, URLs, seed users (no passwords).
    Run,
    /// Unit, integration and e2e commands, headless flags, known flaky suites.
    Test,
    /// What to run at each testing level (`TestCommands`); worker briefs
    /// generate their testing section from it.
    TestCommands,
    /// Screenshot and visual-check setup.
    Screenshots,
    /// Known environment gaps and workarounds (missing tools, OS quirks).
    Environment,
    /// Branching and worktree rules.
    Git,
    /// How to split and order work in this workspace. Orchestrators only.
    Planning,
    /// Paths whose changes need a minimum testing level (`RiskyPath`); the
    /// daemon enforces it at merge time from the attempt's diff.
    RiskyPaths,
    Other,
}

impl KnowledgeSection {
    /// Injection order: the most expensive to rediscover first.
    pub const ORDER: [KnowledgeSection; 10] = [
        KnowledgeSection::Git,
        KnowledgeSection::Environment,
        KnowledgeSection::Setup,
        KnowledgeSection::Run,
        KnowledgeSection::Test,
        KnowledgeSection::TestCommands,
        KnowledgeSection::RiskyPaths,
        KnowledgeSection::Screenshots,
        KnowledgeSection::Planning,
        KnowledgeSection::Other,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            KnowledgeSection::Setup => "setup",
            KnowledgeSection::Run => "run",
            KnowledgeSection::Test => "test",
            KnowledgeSection::TestCommands => "test-commands",
            KnowledgeSection::Screenshots => "screenshots",
            KnowledgeSection::Environment => "environment",
            KnowledgeSection::Git => "git",
            KnowledgeSection::Planning => "planning",
            KnowledgeSection::RiskyPaths => "risky-paths",
            KnowledgeSection::Other => "other",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase();
        Self::ORDER
            .into_iter()
            .find(|section| section.as_str() == text)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum KnowledgeRole {
    User,
    Orchestrator,
    Worker,
    Agent,
    /// The daemon, accepting a proposal because the effective
    /// `auto_accept_knowledge` setting was on.
    Auto,
    /// A standing role of the workspace (ADR-008), from its pane; its
    /// `role:<slug>` is in `KnowledgeAuthor::role_id`.
    Role,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgeAuthor {
    pub role: KnowledgeRole,
    /// Agent that wrote it; `None` for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<AgentId>,
    /// `role:<slug>` of a `Role` author.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_id: Option<String>,
}

impl KnowledgeAuthor {
    pub fn user() -> Self {
        KnowledgeAuthor {
            role: KnowledgeRole::User,
            agent_id: None,
            role_id: None,
        }
    }

    /// The resolver of an automatically accepted proposal.
    pub fn auto() -> Self {
        KnowledgeAuthor {
            role: KnowledgeRole::Auto,
            agent_id: None,
            role_id: None,
        }
    }

    /// Who it is, in one word or two: `the user`, `auto-accept`,
    /// `role:coordinator`, `orchestrator agent-7`, `worker agent-9`.
    pub fn label(&self) -> String {
        match (self.role, &self.role_id, &self.agent_id) {
            (KnowledgeRole::User, _, _) => "the user".into(),
            (KnowledgeRole::Auto, _, _) => "auto-accept".into(),
            (KnowledgeRole::Role, Some(role), _) => role.clone(),
            (role, _, agent) => {
                let kind = match role {
                    KnowledgeRole::Orchestrator => "orchestrator",
                    KnowledgeRole::Worker => "worker",
                    KnowledgeRole::Role => "role",
                    _ => "agent",
                };
                match agent {
                    Some(agent) => format!("{kind} {}", agent.0),
                    None => kind.into(),
                }
            }
        }
    }
}

/// Who made a plan's scoped or pending-landing entry workspace-wide after
/// the plan closed (`KnowledgeRelease`), when and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgeReleased {
    pub by: KnowledgeAuthor,
    /// Unix millis.
    pub at: String,
    pub reason: String,
    /// The closed plan it was scoped to or pending landing on.
    pub run_id: RunId,
}

/// A plan closed without landing (archived, discarded, its branch deleted)
/// and its scoped or pending-landing entry went to the workspace's
/// Coordinator to release workspace-wide or retire (`KnowledgeRelease`)
/// instead of being retired at once. Until then it stays hidden from other
/// plans; after `KNOWLEDGE_RELEASE_WAIT_DAYS` without a decision it is
/// retired (or goes back to the version it replaced) and keeps this mark,
/// so it can still be released.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgeReleaseAsked {
    pub run_id: RunId,
    /// How the plan ended.
    pub reason: String,
    /// Unix millis the Coordinator was asked.
    pub at: String,
}

/// Days a release decision waits for the Coordinator before the entry is
/// retired as the plan's close would have retired it.
pub const KNOWLEDGE_RELEASE_WAIT_DAYS: u64 = 7;

/// Where a piece of knowledge was discovered.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgeSource {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_id: Option<StageId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<String>,
}

/// An explicit "this no longer works" flag on an entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StaleMark {
    pub reason: String,
    pub at: String,
    pub by: KnowledgeAuthor,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum KnowledgeStatus {
    #[default]
    Active,
    Retired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgeEntry {
    pub id: KnowledgeId,
    pub workspace_id: String,
    pub section: KnowledgeSection,
    /// One line, at most [`KNOWLEDGE_TITLE_MAX`] characters.
    pub title: String,
    /// Markdown, at most [`KNOWLEDGE_BODY_MAX`] characters. Commands, paths,
    /// ports; never secret values.
    pub body: String,
    /// Workspace-relative files the entry depends on. A missing one marks the
    /// entry stale when it is rendered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// Multi-repo workspaces: repos the entry applies to; empty = all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<String>,
    /// Set exactly on `risky-paths` entries: the glob and its minimum level
    /// (the body is the reason).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risky: Option<RiskyPath>,
    /// Set exactly on `test-commands` entries: what to run per level (the
    /// body holds the notes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_commands: Option<TestCommands>,
    #[serde(default)]
    pub status: KnowledgeStatus,
    /// Increments on every content write; proposals to edit name the version
    /// they saw.
    pub version: u32,
    /// Last writer (the accepted proposal's author, or the user).
    pub author: KnowledgeAuthor,
    /// Who accepted the content (`None` for direct user writes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_by: Option<KnowledgeAuthor>,
    #[serde(default)]
    pub source: KnowledgeSource,
    /// Epoch milliseconds, like every daemon timestamp.
    pub created_at: String,
    pub updated_at: String,
    /// Last time someone confirmed it still works (write, accept or verify).
    pub verified_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale: Option<StaleMark>,
    /// Declared links besides `paths` (CLI verbs, setting keys, commands):
    /// what the landing review matches against a plan's changes.
    #[serde(default, skip_serializing_if = "KnowledgeAnchors::is_empty")]
    pub anchors: KnowledgeAnchors,
    /// Set when accepted from a proposal made on a plan branch the base did
    /// not contain yet: the entry follows that code until it lands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<KnowledgeOrigin>,
    /// While `origin` is pending: the version plans without the origin
    /// commit see (the entry before a replacement or retirement proposed on
    /// the plan branch). `None` = they don't see the entry at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landed_version: Option<Box<KnowledgeEntry>>,
    /// Left unreviewed by a closed landing review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_review: Option<KnowledgeNeedsReview>,
    /// Why a retired entry was retired, when Sambl retired it (its origin
    /// plan was discarded before landing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired_reason: Option<String>,
    /// What the last verification ran and saw (`verify --evidence`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_evidence: Option<String>,
    /// Set by the user only (`KnowledgePin`): the entry goes in full into
    /// every brief, before every other entry.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// Set on plan-scoped entries: only that plan and its subplans see it,
    /// and it is retired or reviewed when the plan lands or is archived.
    /// `None` = workspace-wide (every entry written before scopes existed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<KnowledgeScope>,
    /// Who last verified it (`KnowledgeMark` verify); `None` before that
    /// was recorded, or when a write confirmed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_by: Option<KnowledgeAuthor>,
    /// Released workspace-wide after its plan closed (`KnowledgeRelease`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released: Option<KnowledgeReleased>,
    /// Its plan closed unlanded and the Coordinator was asked to release or
    /// retire it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_asked: Option<KnowledgeReleaseAsked>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ProposalStatus {
    #[default]
    Pending,
    Accepted,
    Rejected,
    Superseded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgeProposal {
    pub id: KnowledgeProposalId,
    pub workspace_id: String,
    /// `None` = a new entry; `Some` = replace this entry's content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<KnowledgeId>,
    /// The target's `version` when proposed; accept is refused if it moved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_version: Option<u32>,
    /// `true` = propose retiring the target instead of editing it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retire: bool,
    pub section: KnowledgeSection,
    pub title: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<String>,
    /// `risky-paths` proposals: the glob and minimum level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risky: Option<RiskyPath>,
    /// `test-commands` proposals: the commands per level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_commands: Option<TestCommands>,
    /// Why: what the proposer had to discover, and how it was verified.
    pub reason: String,
    pub author: KnowledgeAuthor,
    #[serde(default)]
    pub source: KnowledgeSource,
    pub proposed_at: String,
    #[serde(default)]
    pub status: ProposalStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<KnowledgeAuthor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution_note: Option<String>,
    #[serde(default, skip_serializing_if = "KnowledgeAnchors::is_empty")]
    pub anchors: KnowledgeAnchors,
    /// Set when the proposer's checkout had commits its plan's base does not
    /// contain; the accepted entry keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<KnowledgeOrigin>,
    /// The scope the entry gets when accepted (`None` = workspace-wide; a
    /// replacement of a scoped entry without one widens it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<KnowledgeScope>,
    /// Active entries the proposer could see whose words overlap this
    /// proposal's (title and body) at `KNOWLEDGE_DUPLICATE_MIN_PCT` or more,
    /// and the entries `knowledge lint` groups with them (or with a
    /// replacement's target) at any overlap, most similar first; a
    /// replacement's own target is left out. A new
    /// entry with possible duplicates is never auto-accepted. Empty on
    /// retirements and older proposals.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub possible_duplicates: Vec<KnowledgeId>,
}

/// Changes a resolver makes while accepting ("edit & accept"). `None` keeps
/// the proposal's value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgeEdit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<KnowledgeSection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paths: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repos: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risky: Option<RiskyPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_commands: Option<TestCommands>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchors: Option<KnowledgeAnchors>,
}

/// Longest knowledge title, in characters.
pub const KNOWLEDGE_TITLE_MAX: usize = 100;
/// Longest knowledge body, in characters.
pub const KNOWLEDGE_BODY_MAX: usize = 1_500;
/// Most pending proposals per workspace.
pub const KNOWLEDGE_PENDING_MAX: usize = 30;
/// An entry not verified for this many days is labelled "unverified".
pub const KNOWLEDGE_STALE_DAYS: u64 = 30;
/// Hard cap on the knowledge block in a worker brief, in characters.
pub const KNOWLEDGE_WORKER_CAP: usize = 6_000;
/// Hard cap on the knowledge block in an orchestrator context, in characters.
pub const KNOWLEDGE_ORCHESTRATOR_CAP: usize = 10_000;
/// The index of a knowledge block (one line per entry not shown in full)
/// has its own budget, in characters, apart from the worker and
/// orchestrator caps: sized so 60 lines with titles shortened to
/// `KNOWLEDGE_INDEX_TITLE_MAX` fit; with more entries titles are shortened
/// further, and past that the index lists the first entries that fit and
/// points to `sambl workspace knowledge search` for the rest.
pub const KNOWLEDGE_INDEX_CAP: usize = 9_000;
/// Longest title in a knowledge index line, in characters; longer titles
/// are shortened with `...`.
pub const KNOWLEDGE_INDEX_TITLE_MAX: usize = 80;
/// Two texts are possible duplicates when the Jaccard index of their word
/// sets (title and body, lowercased words of 3+ characters, no stopwords
/// or numbers) is at least this, in percent, and they share at least
/// `KNOWLEDGE_DUPLICATE_MIN_SHARED` words. Tuned on the booking workspace
/// (40 entries) with plural folding (`tests` = `test`): its known
/// duplicates score 22 to 29, the next pairs 21 and 20 (unrelated
/// local-stack procedures that would chain into one group of five), most
/// pairs under 15. Without folding the known ones scored 21 to 27 at a
/// threshold of 20.
pub const KNOWLEDGE_DUPLICATE_MIN_PCT: u32 = 22;
/// Fewest shared words for a possible duplicate: two one-line notes that
/// share a word or two are not.
pub const KNOWLEDGE_DUPLICATE_MIN_SHARED: usize = 3;
/// Most possible duplicates a proposal records (the most similar).
pub const KNOWLEDGE_DUPLICATES_MAX: usize = 5;
/// The propose hint suggests `--replace`/`--retire` only for possible
/// duplicates at this word overlap (percent, as
/// `KNOWLEDGE_DUPLICATE_MIN_PCT`) or more; lower ones get "check whether
/// it covers the same thing". Tuned on the booking workspace: a near copy
/// of kn-77741 (first sentence reworded, seed facts dropped) overlaps it
/// 87%, while kn-77691 (a different procedure on the same home) overlaps
/// the copy 31% and every pair of distinct entries 29% or less.
pub const KNOWLEDGE_RETIRE_HINT_MIN_PCT: u32 = 50;
/// A body longer than this, in characters, is less likely to be shown in
/// full: propose and lint suggest shortening it (not a refusal).
pub const KNOWLEDGE_LONG_BODY: usize = 1_000;
/// Soft limit on a workspace's active workspace-wide entries: more raise a
/// `knowledge-size` attention item.
pub const KNOWLEDGE_SOFT_ENTRIES: usize = 25;
/// Soft limit on the bodies of a workspace's active workspace-wide
/// entries, in characters (3 worker briefs' worth): more raise a
/// `knowledge-size` attention item.
pub const KNOWLEDGE_SOFT_CHARS: usize = 3 * KNOWLEDGE_WORKER_CAP;
/// `knowledge lint` calls a date in an entry's text dated when it is more
/// than this many days old.
pub const KNOWLEDGE_DATED_DAYS: u64 = 7;

/// Who a knowledge block is for: a worker brief (and ad-hoc agents) or an
/// orchestrator context.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum KnowledgeAudience {
    #[default]
    Worker,
    Orchestrator,
}

/// `KnowledgePreview`'s answer: the knowledge text a brief would get and
/// how it filled each budget. Read-only.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgeBlockPreview {
    pub audience: KnowledgeAudience,
    /// Exactly the knowledge text of the brief or context: for a worker,
    /// the block and the instruction to propose what was missing.
    pub block: String,
    /// Entries whose body is in the block.
    pub full: usize,
    /// Entries listed only in the index (id, section, title).
    pub index_only: usize,
    /// Characters of the bodies part (header included) and its cap.
    pub body_chars: usize,
    pub body_cap: usize,
    /// Characters of the index part and its cap (`KNOWLEDGE_INDEX_CAP`).
    /// A worker block has no index: its cap is 0, its chars those of the
    /// line saying how many more entries there are and how to find them.
    pub index_chars: usize,
    pub index_cap: usize,
    /// Every applicable entry in fill order: its relevance tier and whether
    /// its body is in the block.
    #[serde(default)]
    pub entries: Vec<KnowledgePreviewEntry>,
}

/// Why an entry ranks where it does in a brief's knowledge fill order,
/// highest first (docs/subplans-and-workspace-knowledge.md, Knowledge
/// injection).
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum KnowledgeTier {
    /// Pinned by the user.
    Pinned,
    /// Its id appears in the stage title or spec or the plan notes.
    Referenced,
    /// A declared path, anchor or repo matches the stage.
    Linked,
    /// Its words overlap the stage title and spec.
    Similar,
    /// None of the above: section order for the stage kind, newest first.
    #[default]
    Order,
}

impl KnowledgeTier {
    pub fn as_str(self) -> &'static str {
        match self {
            KnowledgeTier::Pinned => "pinned",
            KnowledgeTier::Referenced => "referenced",
            KnowledgeTier::Linked => "linked",
            KnowledgeTier::Similar => "similar",
            KnowledgeTier::Order => "order",
        }
    }
}

/// One entry of a `KnowledgeBlockPreview`, in fill order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgePreviewEntry {
    pub id: KnowledgeId,
    pub section: KnowledgeSection,
    pub title: String,
    pub tier: KnowledgeTier,
    /// Its body is in the block (else it is index-only).
    pub full: bool,
    /// Flagged stale or a path is missing: sorted after every other
    /// unpinned entry.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stale: bool,
    /// Why it is in its tier: `pinned by the user`, `its id is in the
    /// stage` (or `plan notes`), the matching link (`path <p>`, `cli <a>`,
    /// `repo <r>`, `title names repo <r>`) or, by words, `score 0.21:
    /// karma, headless, test`. Empty without a stage and in older daemons.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    /// The similarity score with the stage, 0 to 1 (also below the
    /// similar threshold; 0 without a stage).
    #[serde(default)]
    pub score: f64,
    /// The stage words it shares that add most to the score, at most 3,
    /// highest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<String>,
}

/// Attention `kind` of pending knowledge proposals in a workspace.
pub const ATTENTION_KNOWLEDGE_PROPOSALS: &str = "knowledge-proposals";

/// Attention id of a workspace's pending-proposals item: one per workspace.
pub fn knowledge_attention_id(workspace_id: &str) -> String {
    format!("knowledge:{workspace_id}")
}

/// Attention `kind` of a workspace whose active workspace-wide knowledge
/// is over `KNOWLEDGE_SOFT_ENTRIES` entries or `KNOWLEDGE_SOFT_CHARS`
/// characters of bodies: more than worker briefs can show in full. The
/// label says how much there is and points to `sambl workspace knowledge
/// lint`. Cleared once back under both limits; `attention-dismiss` hides it
/// until then.
pub const ATTENTION_KNOWLEDGE_SIZE: &str = "knowledge-size";

/// Attention id of a workspace's knowledge-size item: one per workspace.
pub fn knowledge_size_attention_id(workspace_id: &str) -> String {
    format!("knowledge-size:{workspace_id}")
}

/// One entry `knowledge lint` lists, with why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgeLintItem {
    pub id: KnowledgeId,
    pub section: KnowledgeSection,
    pub title: String,
    /// Characters of its body.
    pub chars: usize,
    /// Why it is listed (empty in a duplicate group).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// Entries `knowledge lint` found likely duplicates of each other: linked
/// by pairs at `KNOWLEDGE_DUPLICATE_MIN_PCT` or more.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgeDuplicateGroup {
    pub entries: Vec<KnowledgeLintItem>,
    /// The highest word overlap of a pair in the group, in percent.
    pub similarity_pct: u32,
}

/// `KnowledgeLint`'s answer: what to merge, shorten, fix or retire in a
/// workspace's active knowledge. Read-only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgeLintReport {
    pub workspace_id: String,
    /// Active workspace-wide entries and their body characters (what the
    /// size warning counts), against `KNOWLEDGE_SOFT_ENTRIES` and
    /// `KNOWLEDGE_SOFT_CHARS`.
    pub active: usize,
    pub chars: usize,
    pub soft_entries: usize,
    pub soft_chars: usize,
    /// Characters of bodies a worker brief holds (`KNOWLEDGE_WORKER_CAP`).
    pub worker_cap: usize,
    #[serde(default)]
    pub duplicates: Vec<KnowledgeDuplicateGroup>,
    /// Naming plan ids, plan letters with lands/landed, branch names or
    /// dates older than `KNOWLEDGE_DATED_DAYS`.
    #[serde(default)]
    pub dated: Vec<KnowledgeLintItem>,
    /// Bodies over `KNOWLEDGE_LONG_BODY` characters.
    #[serde(default)]
    pub long: Vec<KnowledgeLintItem>,
    /// Setup, run and test entries without a path or anchor.
    #[serde(default)]
    pub unlinked: Vec<KnowledgeLintItem>,
    /// Flagged stale and still active.
    #[serde(default)]
    pub stale: Vec<KnowledgeLintItem>,
    /// Entries for workers that no worker brief of an open plan would show
    /// in full (only in the index).
    #[serde(default)]
    pub never_full: Vec<KnowledgeLintItem>,
    /// Entries without repos whose title names a repo of the multi-repo
    /// workspace (its folder name as a whole word): ranked as linked to it,
    /// but a stage of another repo still gets them. Add `--repos`.
    #[serde(default)]
    pub missing_repos: Vec<KnowledgeLintItem>,
    /// Open plans and the worker briefs built for `never_full`: one per
    /// unfinished stage, or one without a stage for a plan with none left.
    /// Without open plans, one brief without a stage of the newest plan.
    pub open_plans: usize,
    pub briefs: usize,
}

/// One branch a `base-branch` attention item offers as a plan's base.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BaseCandidate {
    pub branch: String,
    #[serde(default)]
    pub recommended: bool,
    /// Exists only as `origin/<branch>`; choosing it creates the local branch
    /// from the remote-tracking ref (`create_local`). Nothing is fetched.
    #[serde(default)]
    pub remote_only: bool,
    /// Why the candidate was offered ("origin/HEAD", "checked out").
    #[serde(default)]
    pub note: String,
    /// Shown with the candidate, e.g. the deploy workflow a push runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// `RepoBranches`: the branches a plan could be based on, per repo. Read
/// locally; nothing is fetched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BranchListing {
    /// The workspace folder the repos were found in.
    pub root: String,
    /// The workspace, when one is bound to `root` (or was asked for).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// One entry per repo: the root's own repo (`repo` ""), or each repo of a
    /// multi-repo root. Empty when the root holds no Git repo.
    pub repos: Vec<RepoBranchList>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RepoBranchList {
    /// Path relative to the workspace root; "" for a single-repo root.
    pub repo: String,
    /// Absolute path of the user's checkout.
    pub path: String,
    /// The checked-out branch; `None` when HEAD is detached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_out: Option<String>,
    #[serde(default)]
    pub detached: bool,
    /// The branch `origin/HEAD` points at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_head: Option<String>,
    /// The workspace's base for this repo (`WorkspaceSetBaseBranch`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_base: Option<String>,
    /// The plan's own base for this repo, when asked by run id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_base: Option<String>,
    /// Sambl-owned (`sambl/...`) branches last; otherwise recommended ones
    /// first, then local before remote-only, newest commit first.
    pub branches: Vec<BranchInfo>,
    /// Why the repo's branches could not be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// A setup command matching the checkout's lockfile (`npm ci
    /// --prefer-offline` for `package-lock.json`, ...). Only a suggestion:
    /// nothing runs until the workspace configures it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_suggestion: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BranchInfo {
    pub name: String,
    /// Tip commit.
    pub sha: String,
    /// Committer date of the tip, ISO 8601.
    pub committed_at: String,
    /// Exists only as `origin/<name>`; choosing it needs `create_local`.
    #[serde(default)]
    pub remote_only: bool,
    #[serde(default)]
    pub checked_out: bool,
    /// `origin/HEAD` points at it.
    #[serde(default)]
    pub origin_head: bool,
    /// Offered as a recommended base, by the rules of the `base-branch`
    /// attention candidates.
    #[serde(default)]
    pub recommended: bool,
    /// A `sambl/...` branch the daemon created.
    #[serde(default)]
    pub sambl_owned: bool,
    /// Deploy or unclassified workflows a push of the branch runs, with the
    /// evidence line. `None` = not checked: only the likely bases (the
    /// checked-out branch, origin/HEAD, main/master and integration
    /// branches) are read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deploy_triggers: Option<Vec<PushTrigger>>,
    /// Summary of `deploy_triggers`, as a `base-branch` candidate shows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// One plan of a `RunsSetArchived`: archived (or restored), or refused and
/// why. The result is `{"seqs": [..], "plans": [PlanArchiveResult, ..]}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanArchiveResult {
    pub run_id: RunId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

/// `PlanArchiveSuggestions`' answer: the plans worth archiving, oldest
/// contact first. Only a list: nothing is archived.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ArchiveSuggestions {
    /// The `days` asked for; `None`: each workspace's own setting
    /// (`ArchiveSuggestion::after_days`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days: Option<u32>,
    pub suggestions: Vec<ArchiveSuggestion>,
}

/// One plan worth archiving, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ArchiveSuggestion {
    pub run_id: RunId,
    pub title: String,
    pub workspace_id: String,
    pub root: String,
    /// The day count it was measured against.
    pub after_days: u32,
    /// `Run::last_user_contact` (with contact not journaled yet); `None`:
    /// no recorded contact (never, or unknown when not `contact_recorded`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_user_contact: Option<UserContact>,
    #[serde(default)]
    pub contact_recorded: bool,
    /// Its newest landing (epoch ms).
    pub landed_at: String,
    pub released: SuggestionRelease,
}

/// Whether a suggested plan's landing was released.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SuggestionRelease {
    /// The workspace has a release train and the landing is on its
    /// remote; `at`: the release push that listed the plan, when one did.
    Released {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<String>,
    },
    /// The workspace has no release train: released does not apply.
    NotApplicable,
}

/// The base and plan tips a landing preview showed, confirmed by `RunLand`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LandExpectation {
    #[serde(default)]
    pub repo: String,
    pub base_sha: String,
    pub plan_sha: String,
}

/// What a push of the base would run, from `.github/workflows`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum TriggerClass {
    Deploy,
    Ci,
    /// Push-triggered but unclassified: treated as a possible deploy.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PushTrigger {
    /// Repo-relative path of the workflow file.
    pub file: String,
    /// The workflow's `name:`, else its file name.
    pub name: String,
    pub class: TriggerClass,
    /// `<file>:<line>: <text>` of the line that decided `class`.
    pub evidence: String,
}

/// A schema migration the landing adds to the base.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PendingMigration {
    /// "prisma".
    pub tool: String,
    pub path: String,
    /// Where a push of the base applies it (`prisma migrate deploy`), with
    /// evidence; `None` when no triggered workflow does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PreviewCommit {
    pub sha: String,
    pub subject: String,
}

/// `RunLandPreview` for one repo. Read-only: computing it changes nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RepoLandingPreview {
    pub repo: String,
    pub base_branch: String,
    pub plan_branch: String,
    pub base_sha: String,
    pub plan_sha: String,
    /// Commits the base would gain (`base..plan`), newest first.
    pub commits: Vec<PreviewCommit>,
    /// Files the base would gain or change (`base...plan`).
    pub files: Vec<String>,
    /// The checkout holding the base, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_checked_out_at: Option<String>,
    /// Whether that checkout is clean (no tracked changes, no merge).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_checkout_clean: Option<bool>,
    /// Why `RunLand` would be refused right now. Empty = it can land.
    pub blocking: Vec<String>,
    /// Workflows a push of the base (after landing) would trigger.
    pub push_triggers: Vec<PushTrigger>,
    /// CI configs found but not analysed (`vercel.json`, `.gitlab-ci.yml`, ...).
    #[serde(default)]
    pub other_ci: Vec<String>,
    pub pending_migrations: Vec<PendingMigration>,
    pub warnings: Vec<String>,
    /// The plan's latest passing final verification, as it stands against
    /// this repo's plan tip; `None` when none passed (or it predates this
    /// record).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<LandingVerification>,
}

/// The latest passing final verification of a plan against one repo's plan
/// tip. Stale when `commits_since` > 0: landing still works (the user
/// decides), and the Verify plan stage runs again before that when it can.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LandingVerification {
    pub check_id: String,
    /// The plan commit it checked.
    pub verified_sha: String,
    /// Plan commits since then that the base does not have. 0 = the tip is
    /// what was verified (same tree).
    pub commits_since: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LandingPreview {
    pub run_id: RunId,
    pub repos: Vec<RepoLandingPreview>,
    /// Some repos of the plan landed and others still have commits to land
    /// (a landing that stopped midway, or a subset). Landing again lands the
    /// rest; landed bases are never rolled back.
    #[serde(default)]
    pub partially_landed: bool,
    /// Text to confirm with: landing is local, and what a later push runs.
    pub confirmation: String,
    /// Repos that could not be previewed (their Git failed or did not
    /// finish in time), with why; `repos` has the others. Landing refuses
    /// while a repo it lands cannot be checked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<RepoPreviewFailure>,
}

/// A repo of a landing preview that could not be previewed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RepoPreviewFailure {
    pub repo: String,
    /// What failed, naming the repo; for a preview that ran out of time,
    /// the deadline and the step it was at.
    pub error: String,
}

/// A plan's integration branch in one repo and the daemon-owned worktree that
/// keeps it checked out. Workers fork from and merge back into it; the
/// user's checkout is never touched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanRepoBranch {
    pub repo: String,
    pub base_branch: String,
    /// `sambl/plan/<journal-id>/<run-id>` (`sambl/plan/<run-id>` for plans created before plan branches were namespaced).
    pub plan_branch: String,
    /// Absolute path of the plan worktree.
    pub worktree: String,
    /// Base commit the plan branch was created at.
    pub forked_from: String,
    /// The latest landing into `base_branch`. Later commits on the plan
    /// branch make it unlanded again; the record stays until the next one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landed: Option<PlanLanding>,
    /// The plan branch is still at `forked_from` and never landed: the plan
    /// did not change this repo, and landing skips it. Snapshot only, read
    /// from ref files for plans that landed in some repos but not all, where
    /// it decides whether the plan is partially landed; never journaled.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unchanged: bool,
}

/// One landing of a plan branch: its base moved from `from` to `to` (the
/// plan tip) at `at` (unix millis).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanLanding {
    pub from: String,
    pub to: String,
    pub at: String,
    /// The refusals this landing went past, each with who and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overrides: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct Pipeline {
    /// Order = execution order.
    pub stages: Vec<StageId>,
}
// ---------------------------------------------------------------------------
// Core domain projections.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    Running,
    Blocked,
    Done,
    Failed,
}

/// Per-plan preferences. Defaults retain the original balanced, fresh-worker,
/// automatic dispatch behavior for existing journal records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PlanningGranularity {
    Broad,
    Balanced,
    Focused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum WorkerAssignment {
    Fresh,
    Reuse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum StartPolicy {
    Auto,
    Manual,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum WorktreePolicy {
    #[default]
    Main,
    Isolated,
    AutoWhenBusy,
}

/// Coding-agent CLI used for orchestrator and worker sessions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AgentCli {
    /// oh-my-pi (`omp`).
    #[default]
    Omp,
    /// Claude Code (`claude`).
    Claude,
}

impl AgentCli {
    /// Portable executable name stored in pane restart profiles.
    pub fn binary(self) -> &'static str {
        match self {
            AgentCli::Omp => "omp",
            AgentCli::Claude => "claude",
        }
    }

    /// Recognize a profile binary (bare name or path, any extension).
    pub fn from_binary(binary: &str) -> Option<Self> {
        let stem = std::path::Path::new(binary.trim()).file_stem()?.to_str()?;
        [AgentCli::Omp, AgentCli::Claude]
            .into_iter()
            .find(|cli| stem.eq_ignore_ascii_case(cli.binary()))
    }
}

/// A Claude Code permission mode Sambl pins with `--permission-mode`
/// (`PlanSettings::claude_permission_mode`). Unset = no flag: the pane
/// starts in the user's own Claude Code default, which can be "auto".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ClaudePermissionMode {
    /// Claude Code asks before commands its allowlist does not cover
    /// (footer "manual mode on" in 2.1.283).
    Default,
}

impl ClaudePermissionMode {
    pub const ALL: [ClaudePermissionMode; 1] = [ClaudePermissionMode::Default];

    /// The value of Claude Code's `--permission-mode` flag.
    pub fn as_str(self) -> &'static str {
        match self {
            ClaudePermissionMode::Default => "default",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|mode| mode.as_str() == text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanSettings {
    pub granularity: PlanningGranularity,
    pub worker_assignment: WorkerAssignment,
    pub start_policy: StartPolicy,
    #[serde(default)]
    pub worktree_policy: WorktreePolicy,
    #[serde(default)]
    pub keep_completed_workers: bool,
    /// Plan-level CLI override. `None` follows `GlobalSettings::default_cli`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_cli: Option<AgentCli>,
    /// Plan override of `GlobalSettings::archived_idle_sleep_minutes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_idle_sleep_minutes: Option<u32>,
    /// Plan override of `GlobalSettings::orchestrator_idle_sleep_minutes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestrator_idle_sleep_minutes: Option<u32>,
    /// Plan override of `GlobalSettings::after_restart`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_restart: Option<AfterRestart>,
    /// Plan override of `GlobalSettings::memory_limit_mb` (0 = no cap).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_limit_mb: Option<u64>,
    /// Plan override of `GlobalSettings::dispatch_memory_reserve_mb` (0 =
    /// this plan's workers start whatever memory is free).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_memory_reserve_mb: Option<u64>,
    /// Plan override of `GlobalSettings::worker_stall_minutes` (0 = off).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_stall_minutes: Option<u32>,
    /// Plan-level override of `GlobalSettings::claude_skip_permissions`.
    /// `None` follows the global setting. Claude Code only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_skip_permissions: Option<bool>,
    /// Plan-level override of `GlobalSettings::claude_permission_mode`:
    /// the plan's Claude Code panes (orchestrator and workers) start with
    /// `--permission-mode <mode>` unless they skip permissions. `None`
    /// follows the global setting. The Autonomy slider's Ask first and Ask
    /// on changes stops write `default`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_permission_mode: Option<ClaudePermissionMode>,
    /// Plan-level override of `GlobalSettings::auto_accept_stages`.
    /// `None` follows the global setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_accept_stages: Option<bool>,
    /// Plan-level override of `GlobalSettings::auto_accept_knowledge`.
    /// `None` follows the global setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_accept_knowledge: Option<bool>,
    /// Plan layer of the testing chain; unset values follow the workspace
    /// (`effective_testing`).
    #[serde(default, skip_serializing_if = "TestingSettings::is_unset")]
    pub testing: TestingSettings,
    /// Most workers of this plan running at once, 1..=[`MAX_WORKERS_MAX`]
    /// (the Parallel slider). `None` = no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_workers: Option<u8>,
    /// The Claude account (`ClaudeAccount::id`) this plan's fresh Claude
    /// Code sessions start under. `None` = inherit: the parent plan's, else
    /// `WorkspaceSettings::claude_account`, else
    /// `GlobalSettings::claude_default_account`, else the default account
    /// (docs/investigations/2026-12-multi-account.md, "Account choice").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_account: Option<String>,
    /// "Stay on this account": the plan's work is never moved to another
    /// Claude account by itself, not even at a limit. Off by default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub claude_stay_on_account: bool,
}

/// The highest `PlanSettings::max_workers`.
pub const MAX_WORKERS_MAX: u8 = 8;

impl PlanSettings {
    /// Refuses a `max_workers` outside 1..=[`MAX_WORKERS_MAX`].
    pub fn validate_max_workers(&self) -> Result<(), String> {
        match self.max_workers {
            Some(workers) if !(1..=MAX_WORKERS_MAX).contains(&workers) => Err(format!(
                "max workers {workers} is outside 1..{MAX_WORKERS_MAX}"
            )),
            _ => Ok(()),
        }
    }

    /// Which of this plan's panes wake on their own after a daemon restart.
    pub fn effective_after_restart(&self, global: &GlobalSettings) -> AfterRestart {
        self.after_restart.unwrap_or(global.after_restart)
    }

    /// Whether stages proposed to this plan are accepted at once.
    pub fn effective_auto_accept_stages(&self, global: &GlobalSettings) -> bool {
        self.auto_accept_stages.unwrap_or(global.auto_accept_stages)
    }

    /// Whether knowledge proposed from this plan becomes active at once.
    pub fn effective_auto_accept_knowledge(&self, global: &GlobalSettings) -> bool {
        self.auto_accept_knowledge
            .unwrap_or(global.auto_accept_knowledge)
    }

    /// The Claude Code permission mode this plan's panes pin, if any.
    pub fn effective_claude_permission_mode(
        &self,
        global: &GlobalSettings,
    ) -> Option<ClaudePermissionMode> {
        self.claude_permission_mode
            .or(global.claude_permission_mode)
    }
}

impl Default for PlanSettings {
    fn default() -> Self {
        Self {
            granularity: PlanningGranularity::Balanced,
            worker_assignment: WorkerAssignment::Fresh,
            start_policy: StartPolicy::Auto,
            worktree_policy: WorktreePolicy::Main,
            keep_completed_workers: false,
            agent_cli: None,
            archived_idle_sleep_minutes: None,
            orchestrator_idle_sleep_minutes: None,
            after_restart: None,
            memory_limit_mb: None,
            dispatch_memory_reserve_mb: None,
            worker_stall_minutes: None,
            claude_skip_permissions: None,
            claude_permission_mode: None,
            auto_accept_stages: None,
            auto_accept_knowledge: None,
            testing: TestingSettings::default(),
            max_workers: None,
            claude_account: None,
            claude_stay_on_account: false,
        }
    }
}

/// Which agent panes wake on their own after a daemon restart or crash
/// (docs/c4.md, "Sleeping panes"). Every agent pane comes back asleep;
/// panes of archived plans, and all but the running workers of paused
/// plans, never wake on their own whatever this says.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AfterRestart {
    /// Only the workers of running attempts (and panes with messages
    /// waiting).
    #[default]
    Workers,
    /// Every pane that was awake when the daemon stopped: running workers,
    /// then orchestrators, then sessions.
    Previous,
    /// Not even running workers: their attempts keep running asleep until
    /// the pane is woken or the plan is resumed. Panes with messages
    /// waiting still wake.
    None,
}

/// Minutes a woken agent pane of an archived plan may idle before it sleeps again.
pub const DEFAULT_ARCHIVED_IDLE_SLEEP_MINUTES: u32 = 15;
/// Minutes an active plan's orchestrator may idle before it sleeps.
pub const DEFAULT_ORCHESTRATOR_IDLE_SLEEP_MINUTES: u32 = 60;

fn default_archived_idle_sleep_minutes() -> u32 {
    DEFAULT_ARCHIVED_IDLE_SLEEP_MINUTES
}

fn default_orchestrator_idle_sleep_minutes() -> u32 {
    DEFAULT_ORCHESTRATOR_IDLE_SLEEP_MINUTES
}

/// Minutes without visible progress after which a running worker counts
/// as stalled.
pub const DEFAULT_WORKER_STALL_MINUTES: u32 = 10;

fn default_worker_stall_minutes() -> u32 {
    DEFAULT_WORKER_STALL_MINUTES
}

/// Minutes the orchestrator has to answer or escalate a brief.
pub const DEFAULT_BRIEF_ESCALATION_MINUTES: u32 = 3;

fn default_brief_escalation_minutes() -> u32 {
    DEFAULT_BRIEF_ESCALATION_MINUTES
}

fn default_true() -> bool {
    true
}

/// Build caches of an idle checkout above this many MiB are deleted
/// (`GlobalSettings::cache_trim_mb`).
pub const DEFAULT_CACHE_TRIM_MB: u64 = 2048;
/// Hours after which a checkout of a plan with work left counts as idle
/// (`GlobalSettings::cache_trim_idle_hours`).
pub const DEFAULT_CACHE_TRIM_IDLE_HOURS: u32 = 24;

/// Most MiB the warm Rust build's cache of checks holds
/// (`GlobalSettings::warm_build_mb`).
pub const DEFAULT_WARM_BUILD_MB: u64 = 5120;

/// Largest pasted or dropped file the daemon saves for a pane, in MiB
/// (`GlobalSettings::attachment_max_mb`).
pub const DEFAULT_ATTACHMENT_MAX_MB: u64 = 25;

impl GlobalSettings {
    /// [`Self::attachment_max_mb`] with its default, in bytes.
    pub fn attachment_max_bytes(&self) -> u64 {
        self.attachment_max_mb
            .unwrap_or(DEFAULT_ATTACHMENT_MAX_MB)
            .saturating_mul(1 << 20)
    }

    /// [`Self::cache_trim_mb`] with its default, in bytes; 0 = never trim.
    pub fn cache_trim_bytes(&self) -> u64 {
        self.cache_trim_mb
            .unwrap_or(DEFAULT_CACHE_TRIM_MB)
            .saturating_mul(1 << 20)
    }

    /// [`Self::cache_trim_idle_hours`] with its default.
    pub fn cache_trim_idle_hours(&self) -> u32 {
        self.cache_trim_idle_hours
            .unwrap_or(DEFAULT_CACHE_TRIM_IDLE_HOURS)
    }

    /// [`Self::warm_build_mb`] with its default; 0 = off.
    pub fn warm_build_mb(&self) -> u64 {
        self.warm_build_mb.unwrap_or(DEFAULT_WARM_BUILD_MB)
    }

    /// [`Self::claude_accounts`], or the default account alone while it is
    /// empty.
    pub fn claude_account_registry(&self) -> Vec<ClaudeAccount> {
        if self.claude_accounts.is_empty() {
            vec![ClaudeAccount::main()]
        } else {
            self.claude_accounts.clone()
        }
    }
}

/// Daemon-wide preferences; plans may override individual values.
/// `SettingsSet` replaces the whole record, so clients send every field
/// (but `check_host`, which only `SetCheckHost` changes, and
/// `claude_accounts`, which it keeps too).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GlobalSettings {
    #[serde(default)]
    pub default_cli: AgentCli,
    /// Idle minutes after which a live agent pane of an archived plan (one
    /// woken on demand) sleeps again. 0 = never.
    #[serde(default = "default_archived_idle_sleep_minutes")]
    pub archived_idle_sleep_minutes: u32,
    /// Idle minutes after which an active plan's orchestrator sleeps, while
    /// no stage of its plan runs or waits. 0 = never.
    #[serde(default = "default_orchestrator_idle_sleep_minutes")]
    pub orchestrator_idle_sleep_minutes: u32,
    /// Which agent panes wake on their own after a daemon restart or crash.
    /// Plans may override it.
    #[serde(default)]
    pub after_restart: AfterRestart,
    /// Answer Claude Code's folder trust prompt with "Yes, I trust this
    /// folder" when a pane Sambl launched shows it in a workspace folder or
    /// one of Sambl's worktree folders (docs/c4.md, "Claude Code folder
    /// trust"). Workspaces may override it.
    #[serde(default = "default_true")]
    pub auto_accept_claude_trust: bool,
    /// Cap on the committed memory of each agent or session pane's process
    /// tree (the agent CLI and everything it starts), in MiB. `None` = the
    /// daemon's default: half the machine's commit limit, at most its RAM.
    /// 0 = no cap. Plans may override it. Windows only (docs/daemon-ops.md,
    /// "Pane memory limit").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_limit_mb: Option<u64>,
    /// Cap on each worker pane's tree, and on the checks and setup commands
    /// run for workers, in MiB. `None` = the daemon's worker default: a
    /// quarter of the commit limit, at most the RAM, and no more than
    /// `memory_limit_mb` when that is set. 0 = no cap. A plan's
    /// `memory_limit_mb` overrides it for that plan's workers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_memory_limit_mb: Option<u64>,
    /// Budget on the committed memory of every pane, check and setup command
    /// together, in MiB: past it, an allocation is refused in whichever tree
    /// made it, so several runaway trees at their own caps cannot exhaust
    /// the machine. `None` = three quarters of the commit limit; 0 = none.
    /// Windows only (docs/daemon-ops.md, "Pane memory limit").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_budget_mb: Option<u64>,
    /// Memory kept free when a worker starts, in MiB: a stage stays queued
    /// ("memory, X free, Y needed") while the free commit, or the room left
    /// in `memory_budget_mb`, is below this (at least the heavy floor,
    /// `commit_floor_mb` plus `agent_commit_reserve_mb`) plus a worker's
    /// estimate (`worker_memory_estimate_mb`), or the available RAM below
    /// half of that floor, and starts by itself once there is room. `None`
    /// = [`DEFAULT_DISPATCH_MEMORY_RESERVE_MB`]; 0 = start workers whatever
    /// memory is free. Plans may override it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_memory_reserve_mb: Option<u64>,
    /// Memory one starting worker is expected to need, in MiB, for
    /// `dispatch_memory_reserve_mb`. `None` =
    /// [`DEFAULT_WORKER_MEMORY_ESTIMATE_MB`], at most a worker's memory cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_memory_estimate_mb: Option<u64>,
    /// Free commit, in MiB, that agent CLIs, their shells and the `sambl`
    /// CLI never take: the memory budget leaves it to the daemon and the
    /// rest of the machine (the daemon floor). `None` =
    /// [`DEFAULT_COMMIT_FLOOR_MB`], at most a sixteenth of the commit limit;
    /// 0 = no floor, the budget is only its cap. Windows only
    /// (docs/daemon-ops.md, "Pane memory limit").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_floor_mb: Option<u64>,
    /// Free commit, in MiB, above the daemon floor that heavy work (builds,
    /// test runners, node, every check and setup command) leaves to the
    /// agents: heavy work stops growing at `commit_floor_mb` plus this.
    /// `None` = [`DEFAULT_AGENT_COMMIT_RESERVE_MB`] plus
    /// [`AGENT_COMMIT_RESERVE_PER_PANE_MB`] per live pane, at most
    /// [`MAX_AUTO_AGENT_COMMIT_RESERVE_MB`] and a sixteenth of the commit
    /// limit; 0 = heavy work may use commit down to the daemon floor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_commit_reserve_mb: Option<u64>,
    /// Memory, in MiB, a check command or setup command run on this PC is
    /// expected to need: it waits in its queue ("waiting: memory, ...")
    /// until the free commit above the heavy floor covers it. `None` = from
    /// history: the most the same command (same workspace) committed in
    /// its last 5 runs, times 1.25, at least 256 MiB and at most its memory
    /// cap; with no history [`DEFAULT_CHECK_MEMORY_ESTIMATE_MB`]
    /// ([`DEFAULT_FINAL_CHECK_MEMORY_ESTIMATE_MB`] for a final
    /// verification). 0 = checks and setup commands never wait for memory.
    /// Windows only (docs/daemon-ops.md, "Heavy jobs and memory-aware
    /// dispatch").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_memory_estimate_mb: Option<u64>,
    /// Minutes heavy work (a check, a setup command or a worker's start)
    /// may wait for memory without a break before the daemon raises one
    /// `memory-wait` brief for the user: what waits, what uses memory,
    /// "Sleep idle panes now" or "Keep waiting". `None` =
    /// [`DEFAULT_MEMORY_WAIT_BRIEF_MINUTES`]; 0 = never brief, work just
    /// waits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_wait_brief_minutes: Option<u32>,
    /// Minutes the first check of this PC's heavy-job queue may wait for
    /// memory while later checks that fit pass it (backfill: each needs a
    /// free slot and the heavy floor plus its own expected peak free).
    /// After that it holds a reserve: no new check passes it until it
    /// starts, and the ones running end as they would. `None` =
    /// [`DEFAULT_CHECK_RESERVE_MINUTES`]; 0 = no check ever passes one that
    /// waits for memory (first come, first served). Windows only
    /// (docs/daemon-ops.md, "Backfill and the reserve").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_reserve_minutes: Option<u32>,
    /// Free space, in MiB, the memory gates leave on the page file's
    /// volume when they count the commit a system-managed (or custom,
    /// below its maximum) page file can still add: checks, worker starts
    /// and the pane budget count that growth on top of the free commit
    /// now, never into the last this-much of the disk. `None` =
    /// [`DEFAULT_PAGEFILE_DISK_MARGIN_MB`]. Windows only
    /// (docs/daemon-ops.md, "Page file growth").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pagefile_disk_margin_mb: Option<u64>,
    /// Leaked Windows kernel tokens (the `Toke` pool tag, read every 5
    /// minutes of awake time) past which the daemon raises one "reboot
    /// soon" brief for the user, again only after another
    /// [`TOKEN_LEAK_WARN_STEP`] or once a restart of Windows freed them.
    /// `None` = [`DEFAULT_TOKEN_LEAK_WARN_TOKENS`]; 0 = never warn. Windows
    /// only (docs/daemon-ops.md, "Kernel token leak").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_leak_warn_tokens: Option<u64>,
    /// Most checks (`sambl check run`, final verification, Verify plan,
    /// after landing) running at once across all plans: the heavy jobs
    /// (builds, full test suites, e2e scripts). More wait in a queue for a
    /// slot. 0 = no limit.
    #[serde(default = "default_max_heavy_jobs")]
    pub max_heavy_jobs: u32,
    /// Build caches (a Cargo `target`, `.angular`, `.next`, ...) of an idle
    /// plan or worker checkout are deleted once they hold more than this
    /// many MiB. `None` = [`DEFAULT_CACHE_TRIM_MB`]; 0 = never
    /// (docs/plan-branches.md, "Build caches").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_trim_mb: Option<u64>,
    /// Hours without a commit, merge or checkout after which a checkout of
    /// a plan that still has work counts as idle for `cache_trim_mb`. A
    /// checkout of a finished, landed or archived plan is idle at once.
    /// `None` = [`DEFAULT_CACHE_TRIM_IDLE_HOURS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_trim_idle_hours: Option<u32>,
    /// Warm Rust build of checks run on this PC: their commands get sccache
    /// as `RUSTC_WRAPPER` with one cache of at most this many MiB for every
    /// checkout, so a fresh checkout takes the compiled crates.io
    /// dependencies from it instead of compiling them again. Only while
    /// sccache is found (the daemon's PATH, then `~/.cargo/bin`) and the
    /// daemon has no `RUSTC_WRAPPER` of its own. `None` =
    /// [`DEFAULT_WARM_BUILD_MB`]; 0 = off (the cache folder goes once no
    /// check runs). docs/daemon-ops.md, "Warm Rust build".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warm_build_mb: Option<u64>,
    /// The warm Rust build's cache folder. `None` =
    /// `sambl-warm-build/<instance>` under the daemon's worktree root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warm_build_dir: Option<String>,
    /// Minutes without visible progress after which a running worker is
    /// stalled: it is nudged once, and after as many minutes more it gets a
    /// `worker-stalled` attention item. 0 = off. Plans may override it
    /// (docs/daemon-ops.md, "Stalled workers").
    #[serde(default = "default_worker_stall_minutes")]
    pub worker_stall_minutes: u32,
    /// Launch Claude Code sessions with `--dangerously-skip-permissions`.
    /// Never applies to omp. Changes affect only new sessions.
    #[serde(default)]
    pub claude_skip_permissions: bool,
    /// Launch Claude Code sessions with `--permission-mode <mode>` unless
    /// they skip permissions. `None` = no flag (the user's own Claude Code
    /// default). Plans may override it. Changes affect sessions launched or
    /// resumed after them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_permission_mode: Option<ClaudePermissionMode>,
    /// Minutes a Claude Code permission prompt waits for its brief's answer
    /// before it falls back to Claude Code's own prompt in the terminal.
    /// 0 = permission prompts make no brief. Changes affect sessions
    /// launched or resumed after them.
    #[serde(default = "default_claude_permission_minutes")]
    pub claude_permission_minutes: u32,
    /// Give Claude Code panes Sambl's usage statusLine (docs/daemon-ops.md,
    /// "Claude usage"): it writes the account's 5-hour and weekly limit %
    /// for `sambl usage`, with bash builtins only, and prints nothing. A
    /// pane whose user or project settings define their own `statusLine`
    /// never gets it. Workspaces may override it. Changes affect sessions
    /// launched or resumed after them.
    #[serde(default = "default_true")]
    pub claude_usage_status_line: bool,
    /// Accept stages proposed with `as_proposed` at once. When they start
    /// still follows the plan's start policy, waits, pause and archive.
    #[serde(default)]
    pub auto_accept_stages: bool,
    /// Accept knowledge proposals at once, once they pass every check a
    /// manual accept runs. Proposals already pending are left alone.
    #[serde(default)]
    pub auto_accept_knowledge: bool,
    /// Global layer of the testing chain; unset values follow
    /// [`BUILT_IN_TESTING`].
    #[serde(default, skip_serializing_if = "TestingSettings::is_unset")]
    pub testing: TestingSettings,
    /// Minutes a brief routed to the plan's orchestrator stays with it
    /// before it goes to the user by itself (unless the orchestrator
    /// answered or escalated it). Paused plans don't count down. 0 = no
    /// triage: briefs go to the user at once.
    #[serde(default = "default_brief_escalation_minutes")]
    pub brief_escalation_minutes: u32,
    /// Desktop notifications the UI shows: agents' turn ends, briefs, and
    /// quiet hours (phone push reads the same record).
    #[serde(default)]
    pub notifications: NotificationSettings,
    /// Largest file, in MiB, the daemon saves when one is pasted or dropped
    /// on a pane (`POST /panes/<pane>/attachments`). `None` =
    /// [`DEFAULT_ATTACHMENT_MAX_MB`]; 0 = refuse attachments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_max_mb: Option<u64>,
    /// The Linux box that runs the check commands of every workspace over
    /// SSH (`SetCheckHost`, docs/adr/007-remote-check-host.md). `None` =
    /// every check runs on this PC. A workspace can turn it off or add to
    /// it (`WorkspaceSettings::check_host`). `SettingsSet` keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_host: Option<CheckHost>,
    /// Stages that may run their worker as a Claude Code cloud session
    /// (docs/adr/009-cloud-workers.md). Off by default; workspaces may
    /// override `enabled` (`WorkspaceSettings::cloud_workers`).
    #[serde(default)]
    pub cloud_workers: CloudWorkers,
    /// The Claude accounts Claude Code panes may run under, each its own
    /// config folder (docs/investigations/2026-12-multi-account.md,
    /// "Account registry"). Empty = the default account alone
    /// ([`Self::claude_account_registry`]). `SettingsSet` keeps it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub claude_accounts: Vec<ClaudeAccount>,
    /// The Claude account (`ClaudeAccount::id`) fresh Claude Code sessions
    /// start under when neither their plan nor their workspace picks one.
    /// `None` = the default account (`main`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_default_account: Option<String>,
    /// Percent of an account's 5-hour window at which Claude Code work
    /// switches to another account with room (docs/investigations/
    /// 2026-12-multi-account.md, "Switching"): new starts go elsewhere and
    /// its panes move with their conversations. `None` =
    /// [`DEFAULT_CLAUDE_SWITCH_AT_PCT`]. Separate from the usage-near-limit
    /// warning items.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_switch_at_five_hour_pct: Option<u8>,
    /// The same for the weekly window. `None` =
    /// [`DEFAULT_CLAUDE_SWITCH_AT_PCT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_switch_at_seven_day_pct: Option<u8>,
}

/// Where Claude Code work switches to another account, in percent of a
/// usage window, unless set (`GlobalSettings::claude_switch_at_*`): each
/// account is used almost fully before work moves on.
pub const DEFAULT_CLAUDE_SWITCH_AT_PCT: u8 = 97;

impl GlobalSettings {
    /// The switch thresholds in percent: the 5-hour window's, the weekly
    /// window's (1 to 100).
    pub fn claude_switch_at(&self) -> (f64, f64) {
        let pct = |value: Option<u8>| {
            f64::from(value.unwrap_or(DEFAULT_CLAUDE_SWITCH_AT_PCT).clamp(1, 100))
        };
        (
            pct(self.claude_switch_at_five_hour_pct),
            pct(self.claude_switch_at_seven_day_pct),
        )
    }
}

/// The id of the default Claude account: Claude Code runs without
/// `CLAUDE_CONFIG_DIR` (in what the daemon itself sees).
pub const MAIN_CLAUDE_ACCOUNT: &str = "main";

/// A Claude account Sambl may run Claude Code panes under: one Claude config
/// folder with its own login. Sambl never reads the login itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClaudeAccount {
    /// Short stable slug (`main`, `work`), never reused.
    pub id: String,
    /// The user's name for it.
    #[serde(default)]
    pub label: String,
    /// The folder passed as `CLAUDE_CONFIG_DIR`, always this exact string.
    /// `None` = the default account: run without the variable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_dir: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Epoch milliseconds it was added; empty for the synthesised default.
    #[serde(default)]
    pub added_at: String,
    /// Added and not ready yet: the daemon enables it once its folder is
    /// onboarded and signed in, unless it is a duplicate of another
    /// account (`ClaudeAccountAdd`). Disabling it clears this.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub enable_when_ready: bool,
    /// Cloud sessions may start on it: the user ran `/web-setup` (or
    /// connected GitHub on claude.ai/code) on this account
    /// (docs/investigations/2026-12-multi-account.md, section 4). `None` =
    /// the default: ready for the default account (cloud sessions ran
    /// there before accounts), not for the others
    /// ([`Self::is_cloud_ready`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud_ready: Option<bool>,
}

impl ClaudeAccount {
    /// The default account, as an empty registry reads.
    pub fn main() -> Self {
        Self {
            id: MAIN_CLAUDE_ACCOUNT.into(),
            label: "Main".into(),
            config_dir: None,
            enabled: true,
            added_at: String::new(),
            enable_when_ready: false,
            cloud_ready: None,
        }
    }

    pub fn is_main(&self) -> bool {
        self.id == MAIN_CLAUDE_ACCOUNT
    }

    /// Whether cloud sessions may start on it ([`Self::cloud_ready`]).
    pub fn is_cloud_ready(&self) -> bool {
        self.cloud_ready.unwrap_or_else(|| self.is_main())
    }

    /// What a pane launched under this account records.
    pub fn reference(&self) -> ClaudeAccountRef {
        ClaudeAccountRef {
            id: self.id.clone(),
            config_dir: self.config_dir.clone(),
        }
    }
}

/// The Claude account a pane's session (`AgentProfile::claude_account`) or a
/// cloud attempt (`CloudAttempt::claude_account`) runs under, recorded at
/// launch: the folder stays even if the registry entry is edited or removed,
/// so the session's transcripts are found where they were written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClaudeAccountRef {
    pub id: String,
    /// The exact `CLAUDE_CONFIG_DIR` string; `None` = the default account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_dir: Option<String>,
}

impl ClaudeAccountRef {
    /// The default account. Records without one (older journals) are on it.
    pub fn main() -> Self {
        ClaudeAccount::main().reference()
    }
}

/// Which layer a fresh Claude Code session's account comes from
/// ([`resolve_claude_account`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ClaudeAccountSource {
    /// The plan's own `PlanSettings::claude_account`.
    Plan,
    /// A parent plan's (subplans inherit unless they set their own).
    ParentPlan,
    /// `WorkspaceSettings::claude_account`.
    Workspace,
    /// `GlobalSettings::claude_default_account`.
    Global,
    /// None of them picks a usable account: the default account.
    Default,
}

impl ClaudeAccountSource {
    /// "from workspace", as an Inherit row names it.
    pub fn as_words(self) -> &'static str {
        match self {
            ClaudeAccountSource::Plan => "this plan",
            ClaudeAccountSource::ParentPlan => "from parent plan",
            ClaudeAccountSource::Workspace => "from workspace",
            ClaudeAccountSource::Global => "from global default",
            ClaudeAccountSource::Default => "default account",
        }
    }
}

/// The account a fresh Claude Code session starts under, and where the
/// choice comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeAccountChoice {
    pub account: ClaudeAccount,
    pub source: ClaudeAccountSource,
}

/// The Claude account of a fresh Claude Code session
/// (docs/investigations/2026-12-multi-account.md, "Account choice"): the
/// first of `plans` (the plan, then its parent, its parent's parent, ...)
/// that picks one, else `workspace`'s, else the global default, else the
/// default account. A role pane passes no plans. A pick naming an account
/// that is no longer registered, or is disabled, is passed over: the next
/// layer decides. An enabled account that needs setup is still the choice
/// (its starts wait for it).
pub fn resolve_claude_account(
    global: &GlobalSettings,
    workspace: Option<&WorkspaceSettings>,
    plans: &[&PlanSettings],
) -> ClaudeAccountChoice {
    let registry = global.claude_account_registry();
    let usable = |id: Option<&str>| {
        let id = id?.trim();
        registry
            .iter()
            .find(|account| account.id == id && account.enabled)
            .cloned()
    };
    let layers = plans
        .iter()
        .enumerate()
        .map(|(at, plan)| {
            let source = if at == 0 {
                ClaudeAccountSource::Plan
            } else {
                ClaudeAccountSource::ParentPlan
            };
            (plan.claude_account.as_deref(), source)
        })
        .chain([
            (
                workspace.and_then(|workspace| workspace.claude_account.as_deref()),
                ClaudeAccountSource::Workspace,
            ),
            (
                global.claude_default_account.as_deref(),
                ClaudeAccountSource::Global,
            ),
        ]);
    for (id, source) in layers {
        if let Some(account) = usable(id) {
            return ClaudeAccountChoice { account, source };
        }
    }
    ClaudeAccountChoice {
        account: registry
            .into_iter()
            .find(ClaudeAccount::is_main)
            .unwrap_or_else(ClaudeAccount::main),
        source: ClaudeAccountSource::Default,
    }
}

/// The pane of a Claude account's setup terminal (`ClaudeAccountSetup`).
pub fn claude_setup_pane_id(account_id: &str) -> PaneId {
    PaneId(format!("pane-claude-setup-{account_id}"))
}

/// What a Claude account is now, as Settings › Claude accounts shows it
/// (docs/investigations/2026-12-multi-account.md, sections 2 and 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ClaudeAccountState {
    /// Onboarded and signed in, and enabled.
    Ready,
    /// Its folder has not finished Claude Code's first-run onboarding, is
    /// not signed in, or a pane on it showed the login screen or failed
    /// to authenticate: no Claude pane starts on it.
    NeedsSetup,
    /// Signed in to the same Claude account as another registered one.
    Duplicate,
    /// Ready, but turned off.
    Disabled,
}

/// A registered Claude account with what the daemon observed of its folder
/// (`.claude.json`: onboarding and the signed-in account's name only; never
/// the login). Computed when the daemon serves a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClaudeAccountStatus {
    pub id: String,
    pub label: String,
    /// Its config folder; the default account's as the daemon sees it.
    pub folder: String,
    /// The default account (no `CLAUDE_CONFIG_DIR`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub default: bool,
    pub enabled: bool,
    pub state: ClaudeAccountState,
    /// Why it needs setup, for people ("not signed in", "the login screen
    /// showed in pane-3").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The signed-in account's email, as Claude Code's `/status` shows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    /// The registered account it is signed in as too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duplicate_of: Option<String>,
    /// Enabled by itself once ready ([`ClaudeAccount::enable_when_ready`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub enable_when_ready: bool,
    /// Cloud sessions may start on it ([`ClaudeAccount::is_cloud_ready`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cloud_ready: bool,
    /// Its name in the usage store: matches
    /// [`UsageAccountSnapshot::account`].
    pub usage_account: String,
}

/// Default of `GlobalSettings::dispatch_memory_reserve_mb`.
pub const DEFAULT_DISPATCH_MEMORY_RESERVE_MB: u64 = 2048;

/// Default of `GlobalSettings::commit_floor_mb`: a free-commit drop of
/// 1 GiB within a second outside Sambl was seen (2026-12-04), and the daemon
/// peaks around 320 MB.
pub const DEFAULT_COMMIT_FLOOR_MB: u64 = 1536;

/// Base of the automatic `GlobalSettings::agent_commit_reserve_mb`.
pub const DEFAULT_AGENT_COMMIT_RESERVE_MB: u64 = 512;

/// What the automatic agent reserve adds per live pane: an idle Claude
/// Code grows 50-200 MB during a turn.
pub const AGENT_COMMIT_RESERVE_PER_PANE_MB: u64 = 128;

/// Most the automatic agent reserve grows to.
pub const MAX_AUTO_AGENT_COMMIT_RESERVE_MB: u64 = 2048;

/// Default of `GlobalSettings::worker_memory_estimate_mb` (never more than a
/// worker's cap): what a worker typically uses, not its cap, since heavy
/// commands run one at a time as checks.
pub const DEFAULT_WORKER_MEMORY_ESTIMATE_MB: u64 = 4096;

/// Default of `GlobalSettings::check_memory_estimate_mb` for a command
/// with no history.
pub const DEFAULT_CHECK_MEMORY_ESTIMATE_MB: u64 = 2048;

/// The same for a final verification's commands (full suites, builds).
pub const DEFAULT_FINAL_CHECK_MEMORY_ESTIMATE_MB: u64 = 4096;

/// Default of `GlobalSettings::memory_wait_brief_minutes`.
pub const DEFAULT_MEMORY_WAIT_BRIEF_MINUTES: u32 = 45;

/// Default of `GlobalSettings::check_reserve_minutes`.
pub const DEFAULT_CHECK_RESERVE_MINUTES: u32 = 20;

/// Default of `GlobalSettings::pagefile_disk_margin_mb`: the gates count
/// no page file growth into the last 10 GiB of its disk.
pub const DEFAULT_PAGEFILE_DISK_MARGIN_MB: u64 = 10240;

/// Default of `GlobalSettings::token_leak_warn_tokens`: on 2026-12-04 two
/// million leaked tokens held 5-6 GiB of paged pool and the daemon ran out
/// of memory.
pub const DEFAULT_TOKEN_LEAK_WARN_TOKENS: u64 = 1_500_000;

/// More leaked tokens past the last warning that warn again.
pub const TOKEN_LEAK_WARN_STEP: u64 = 500_000;

/// Default of `GlobalSettings::max_heavy_jobs`: one heavy job at a time.
pub const DEFAULT_MAX_HEAVY_JOBS: u32 = 1;

fn default_max_heavy_jobs() -> u32 {
    DEFAULT_MAX_HEAVY_JOBS
}

/// Default of `GlobalSettings::claude_permission_minutes`.
pub const DEFAULT_CLAUDE_PERMISSION_MINUTES: u32 = 10;

fn default_claude_permission_minutes() -> u32 {
    DEFAULT_CLAUDE_PERMISSION_MINUTES
}

/// Which events the UI raises a desktop notification for (only while the
/// Sambl window is unfocused or the agent's pane is not visible).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NotificationSettings {
    /// An agent finished its turn with a question (`waiting` item, Question).
    #[serde(default = "default_true")]
    pub questions: bool,
    /// An agent finished its turn without one (`waiting` item, Replied).
    #[serde(default = "default_true")]
    pub replies: bool,
    /// A new brief for the user that is blocking or soon (fyi briefs never
    /// notify). Phone push reads the same switch.
    #[serde(default = "default_true")]
    pub briefs: bool,
    /// No notifications (desktop or phone) between these local times;
    /// `None` = off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_hours: Option<QuietHours>,
    /// Phone push: blocking briefs still notify during quiet hours.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet_hours_blocking: bool,
    /// Phone push: when fyi briefs for the user arrive as one digest.
    #[serde(default)]
    pub fyi_digest: FyiDigest,
}

/// When phone push sums up fyi briefs (they never notify one by one).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FyiDigest {
    #[default]
    Off,
    /// At most once an hour, while any are open.
    Hourly,
    /// When their plan finishes.
    PlanDone,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            questions: true,
            replies: true,
            briefs: true,
            quiet_hours: None,
            quiet_hours_blocking: false,
            fyi_digest: FyiDigest::Off,
        }
    }
}

/// A daily quiet window in local time, minutes after midnight (0..1440).
/// `start` after `end` spans midnight (22:00 to 07:00); equal = off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct QuietHours {
    pub start_minute: u16,
    pub end_minute: u16,
}

impl Default for GlobalSettings {
    fn default() -> Self {
        Self {
            default_cli: AgentCli::default(),
            archived_idle_sleep_minutes: DEFAULT_ARCHIVED_IDLE_SLEEP_MINUTES,
            orchestrator_idle_sleep_minutes: DEFAULT_ORCHESTRATOR_IDLE_SLEEP_MINUTES,
            after_restart: AfterRestart::Workers,
            auto_accept_claude_trust: true,
            memory_limit_mb: None,
            worker_memory_limit_mb: None,
            memory_budget_mb: None,
            dispatch_memory_reserve_mb: None,
            worker_memory_estimate_mb: None,
            commit_floor_mb: None,
            agent_commit_reserve_mb: None,
            check_memory_estimate_mb: None,
            memory_wait_brief_minutes: None,
            check_reserve_minutes: None,
            pagefile_disk_margin_mb: None,
            token_leak_warn_tokens: None,
            max_heavy_jobs: DEFAULT_MAX_HEAVY_JOBS,
            cache_trim_mb: None,
            cache_trim_idle_hours: None,
            warm_build_mb: None,
            warm_build_dir: None,
            worker_stall_minutes: DEFAULT_WORKER_STALL_MINUTES,
            claude_skip_permissions: false,
            claude_permission_mode: None,
            claude_permission_minutes: DEFAULT_CLAUDE_PERMISSION_MINUTES,
            claude_usage_status_line: true,
            auto_accept_stages: false,
            auto_accept_knowledge: false,
            brief_escalation_minutes: DEFAULT_BRIEF_ESCALATION_MINUTES,
            notifications: NotificationSettings::default(),
            testing: TestingSettings::default(),
            attachment_max_mb: None,
            check_host: None,
            cloud_workers: CloudWorkers::default(),
            claude_accounts: Vec::new(),
            claude_default_account: None,
            claude_switch_at_five_hour_pct: None,
            claude_switch_at_seven_day_pct: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Remote access: a phone reaches the daemon over a private network
// (Tailscale) with a paired device token (docs/remote-access.md).
// ---------------------------------------------------------------------------

/// Where the remote listener binds unless set: loopback, for `tailscale
/// serve` to proxy HTTPS to.
pub const DEFAULT_REMOTE_LISTEN: &str = "127.0.0.1:4500";

fn default_remote_listen() -> String {
    DEFAULT_REMOTE_LISTEN.to_owned()
}

/// The opt-in remote listener, off by default. Kept out of
/// [`GlobalSettings`] and the snapshot: `RemoteSetSettings` changes it,
/// `RemoteStatus` reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RemoteSettings {
    #[serde(default)]
    pub enabled: bool,
    /// `ip:port` the remote listener binds, next to the loopback one.
    #[serde(default = "default_remote_listen")]
    pub listen: String,
    /// The address a phone opens, e.g. `https://desk.tail1234.ts.net`
    /// (`tailscale serve` in front of `listen`). Its host is the one host
    /// name, besides the listen address itself, the remote listener's Host
    /// and Origin checks accept; pairing links point at it.
    #[serde(default)]
    pub public_url: String,
}

impl Default for RemoteSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            listen: default_remote_listen(),
            public_url: String::new(),
        }
    }
}

/// A paired device as the journal records it. The token itself is never
/// stored: only its SHA-256, hex.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RemoteDevice {
    pub id: String,
    pub name: String,
    pub token_sha256: String,
    /// Epoch milliseconds.
    pub paired_at: String,
    /// Typing into terminals, launching and killing agents, and workspace,
    /// worktree and plan management. Off: the phone role only.
    #[serde(default)]
    pub allow_terminal_input: bool,
}

/// A paired device as `RemoteStatus` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RemoteDeviceInfo {
    pub id: String,
    pub name: String,
    /// Epoch milliseconds.
    pub paired_at: String,
    /// Epoch milliseconds of its last authenticated request, or of its last
    /// journaled write before the daemon started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<String>,
    pub allow_terminal_input: bool,
    /// Phone push: `None` = not subscribed; else whether this device has
    /// notifications on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_enabled: Option<bool>,
}

/// A browser's Web Push subscription (`PushSubscription.toJSON()`): the push
/// service endpoint and the keys its payloads are encrypted for (RFC 8291),
/// base64url. Kept outside the event log: never in a snapshot or stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PushSubscription {
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
}

/// `RemoteStatus`: settings, whether the listener is up, and the devices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RemoteStatusInfo {
    pub settings: RemoteSettings,
    /// The address the remote listener is bound to, while it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listening: Option<String>,
    /// Why the listener could not bind, or why the UI bundle is missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub devices: Vec<RemoteDeviceInfo>,
    /// Why a phone can't open pairing links (no public URL, or one on
    /// localhost or another non-routable address); pairing is refused
    /// while it is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pair_problem: Option<String>,
}

/// `RemotePairStart`: a one-time pairing code and the link a phone opens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RemotePairing {
    pub code: String,
    /// The public URL with `?pair=<code>`.
    pub url: String,
    /// Epoch milliseconds after which the code is refused.
    pub expires_at: String,
}

/// One thing phone access over Tailscale still needs, and how to fix it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TailscaleIssue {
    /// `not-installed`, `not-running`, `not-logged-in`, `magic-dns-off`,
    /// `https-certs-off`, `serve-not-enabled`, `serve-not-permitted` or
    /// `serve-failed`.
    pub code: String,
    pub problem: String,
    pub fix: String,
    /// A page that fixes it (download, admin DNS settings, sign-in).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// A command that fixes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

/// Tailscale on this computer, from its CLI.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TailscaleStatus {
    /// The CLI found (PATH, the default install folder, the macOS app).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli: Option<String>,
    /// `BackendState`: `Running`, `NeedsLogin`, `Stopped`, ...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_state: Option<String>,
    #[serde(default)]
    pub logged_in: bool,
    #[serde(default)]
    pub running: bool,
    /// This machine's MagicDNS name, without the trailing dot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailnet: Option<String>,
    #[serde(default)]
    pub magic_dns: bool,
    /// HTTPS certificates are available for `dns_name` (`CertDomains`).
    #[serde(default)]
    pub https_certs: bool,
    /// What `tailscale serve` serves on port 443, when it serves anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serve: Option<String>,
    /// Whether that is a proxy to the remote listener.
    #[serde(default)]
    pub serve_matches: bool,
    /// What is missing, first things first; empty when ready.
    #[serde(default)]
    pub issues: Vec<TailscaleIssue>,
}

/// A Tailscale CLI command the daemon ran, for showing it on failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TailscaleRun {
    pub command: String,
    /// Exit code; `None` when it could not start or timed out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<i32>,
    /// stdout and stderr.
    #[serde(default)]
    pub output: String,
}

/// `RemoteTailscale` and `RemoteSetupTailscale`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TailscaleReport {
    pub tailscale: TailscaleStatus,
    /// `https://<MagicDNS name>`, when Tailscale knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// A phone on the tailnet can reach Sambl at the public URL.
    pub reachable: bool,
    /// One line for Settings and the CLI: where a phone reaches Sambl, or
    /// what is wrong.
    pub summary: String,
    /// Setup only: whether everything is in place now.
    #[serde(default)]
    pub set_up: bool,
    /// Setup only: what port 443 serves now, left alone; set up again with
    /// `replace` to replace it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict: Option<String>,
    /// Setup only: the commands that ran.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ran: Vec<TailscaleRun>,
    /// Setup only: why it stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `RemoteCheck`: `<public url>/remote/whoami` fetched without a token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RemoteCheckResult {
    pub url: String,
    /// It answered 401: the proxy reaches the remote listener.
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    pub message: String,
}

/// What a run is. Journals written before the field existed hold plans only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RunKind {
    /// A plan of stages, dispatched to workers.
    #[default]
    Plan,
    /// A plan-less agent or terminal session: no stages, no workers. It
    /// reuses panes, attention, archive/restore and landing.
    Session,
}

/// Where a session works.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SessionMode {
    /// Its own worktree on `sambl/session-<id>`, forked from the resolved
    /// base branch and landed back into it.
    #[default]
    Worktree,
    /// Explicit opt-in: directly in the workspace root checkout. Nothing to
    /// land; plan merges into that checkout are held while it is dirty.
    Main,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SessionState {
    #[default]
    Open,
    Landed,
    Discarded,
    /// Promoted into a plan (`SessionPromoted`): the run is `kind: plan` now,
    /// working on the session branch and worktree it already had.
    Promoted,
}

/// The session side of a `RunKind::Session` run. In worktree mode the
/// session branch and worktree are recorded in `Run.branches` like a plan
/// branch, so landing works the same way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SessionInfo {
    #[serde(default)]
    pub mode: SessionMode,
    /// Agent CLI of the session's first pane; `None` = a plain terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_cli: Option<AgentCli>,
    /// Where the session's panes run: its worktree, or the root checkout.
    pub cwd: String,
    #[serde(default)]
    pub state: SessionState,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Run {
    pub id: RunId,
    pub title: String,
    pub status: RunStatus,
    pub pipeline: Pipeline,
    /// Missing on older events: a plan.
    #[serde(default)]
    pub kind: RunKind,
    /// Set exactly for `RunKind::Session` runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionInfo>,
    /// Workspace folder bound to this run. Empty on pre-root events.
    #[serde(default)]
    pub root: String,
    /// Archived runs stay durable but are hidden from active plan lists.
    #[serde(default)]
    pub archived: bool,
    /// Stored with the run; missing on older events means legacy behavior.
    #[serde(default)]
    pub settings: PlanSettings,
    /// Paused plans dispatch no stages; running attempts may still finish.
    /// Independent of `settings.start_policy`, which pausing never changes.
    #[serde(default)]
    pub paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_by: Option<String>,
    /// Plan override of the base branch per repo. Empty = the branch checked
    /// out in the workspace root.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub base_branches: Vec<RepoBase>,
    /// Plan branches created so far. Empty = legacy plan (workers fork from
    /// and merge into the user's checkout) until its next dispatch.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub branches: Vec<PlanRepoBranch>,
    /// Repos discovered in a root that is not itself in a Git repo (paths
    /// relative to the root, `/`-separated), refreshed at each dispatch.
    /// `None` = single-repo root (or not discovered yet); empty = no repo
    /// found, so the plan runs in the root without a plan branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_repos: Option<Vec<String>>,
    /// Parent plan in the same workspace. `None` = top-level plan (every
    /// plan written before subplans existed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<RunId>,
    /// Sibling plans this plan waits for before any of its stages start.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waits: Vec<PlanWait>,
    /// Plan notes: standing instructions (markdown) for every worker and the
    /// orchestrator of the plan, set by the user or the plan's orchestrator.
    /// Subplans also get their parent's. Empty = none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    /// Open orchestrator suggestions to move a slider, at most one per
    /// slider, until the user applies or dismisses them. Missing on older
    /// events: none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slider_suggestions: Vec<SliderSuggestion>,
    /// The plan this one was forked from (`RunFork`). Missing on older
    /// events: none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<PlanForkOrigin>,
    /// Who owns the plan's plan-level fields and who last changed them
    /// (ADR-008 section 5). Missing on older events: the default owner.
    #[serde(default, skip_serializing_if = "PlanOwnership::is_default")]
    pub ownership: PlanOwnership,
    /// When the user last contacted the run and how (`RunUserContact`):
    /// typed into one of its panes, wrote to it in chat, or answered one of
    /// its briefs. `None`: never ([`Run::contact_recorded`]) or unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_user_contact: Option<UserContact>,
    /// User contact is recorded for this run from its creation, so a
    /// missing `last_user_contact` means never. False on runs from before
    /// recording began: missing means unknown.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub contact_recorded: bool,
    /// The user's keep pin (`RunSetKept`): automatic cleanup that acts on
    /// a whole plan skips it, and archive suggestions never list it.
    /// Missing on older events: not kept.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub kept: bool,
}

/// How the user contacted a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UserContactKind {
    /// Typed into one of its panes (orchestrator, worker or session
    /// terminal), from the desktop or a phone.
    PaneInput,
    /// A chat message from the user to the run.
    Chat,
    /// The user answered one of its briefs (its workers' too).
    BriefAnswer,
}

impl UserContactKind {
    pub fn as_str(self) -> &'static str {
        match self {
            UserContactKind::PaneInput => "pane_input",
            UserContactKind::Chat => "chat",
            UserContactKind::BriefAnswer => "brief_answer",
        }
    }
}

/// The user's last contact with a run (`Run::last_user_contact`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UserContact {
    /// Epoch milliseconds.
    pub at: String,
    pub kind: UserContactKind,
    /// Found once in what the journal held before contact was recorded
    /// (the newest user brief answer or chat message), not recorded live.
    #[serde(default)]
    pub backfilled: bool,
}

impl UserContact {
    /// `at` as epoch milliseconds (0 when unreadable).
    pub fn at_ms(&self) -> u64 {
        self.at.parse().unwrap_or(0)
    }

    /// The newer of `current` and `other` (`current` on a tie).
    pub fn newest(
        current: Option<&UserContact>,
        other: Option<&UserContact>,
    ) -> Option<UserContact> {
        match (current, other) {
            (Some(a), Some(b)) if b.at_ms() > a.at_ms() => Some(b.clone()),
            (Some(a), _) => Some(a.clone()),
            (None, b) => b.cloned(),
        }
    }
}

/// A plan's owner and the attribution of its plan-level fields (ADR-008
/// section 5). The owner of a subplan is its parent plan; of a top-level
/// plan, the role in `owner`, else the Coordinator. Only the owner changes
/// a plan's order (waits) and pause; every such change by a role is
/// recorded here and messaged to the plan's orchestrator.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanOwnership {
    /// The role that claimed this top-level plan (`RoleClaimPlan`, approved
    /// by the user); `None` = the Coordinator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// Who set `owner` ("user"), when one is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_set_by: Option<String>,
    /// Who last set the plan's waits: "user", `role:<slug>` or an agent ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waits_set_by: Option<String>,
    /// Who last resumed the plan (`paused_by` says who paused it); cleared
    /// by a pause.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumed_by: Option<String>,
    /// The role that created this plan: a proposal, whose stages are
    /// proposed and start as the plan's Autonomy (`auto_accept_stages`)
    /// decides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_by: Option<String>,
}

impl PlanOwnership {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Run {
    /// The plan's owner: `plan:<parent run>` for a subplan, else the role
    /// that claimed it, else [`roles::COORDINATOR_ROLE`].
    pub fn owner(&self) -> String {
        match (&self.parent, &self.ownership.owner) {
            (Some(parent), _) => format!("plan:{}", parent.0),
            (None, Some(role)) => role.clone(),
            (None, None) => roles::COORDINATOR_ROLE.to_string(),
        }
    }
}

/// Where a forked plan came from (`RunFork`): the source plan and what the
/// fork copied of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanForkOrigin {
    pub run_id: RunId,
    /// The source plan's title at fork time.
    #[serde(default)]
    pub title: String,
    /// Unix millis.
    pub at: String,
    /// The source plan branch tip each fork plan branch started at. Empty
    /// when the source had no plan branch yet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commits: Vec<PlanForkCommit>,
    /// Titles of the source's stages that were done at fork time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub done_stages: Vec<String>,
}

/// One repo of [`PlanForkOrigin::commits`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanForkCommit {
    /// Repo relative to the workspace root; "" for a single-repo workspace.
    #[serde(default)]
    pub repo: String,
    pub commit: String,
}

impl Run {
    pub fn is_session(&self) -> bool {
        self.kind == RunKind::Session
    }

    /// A session that was neither landed nor discarded, and isn't archived.
    pub fn open_session(&self) -> Option<&SessionInfo> {
        self.session
            .as_ref()
            .filter(|session| session.state == SessionState::Open && !self.archived)
    }
}

/// One plan-level wait: the plan starts no stage until `run_id` (a sibling:
/// same workspace, same parent) reached `until`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanWait {
    /// The sibling plan waited for.
    pub run_id: RunId,
    #[serde(default)]
    pub until: WaitUntil,
    /// Set once the condition held (unix millis). Latched: the plan never
    /// waits again for this entry, even if the sibling later gets new stages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released_at: Option<String>,
}

/// Input form of [`PlanWait`], without the latch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanWaitSpec {
    pub run_id: RunId,
    #[serde(default)]
    pub until: WaitUntil,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum WaitUntil {
    /// Every approved stage of the sibling (and of its subplans) is done or
    /// skipped and none of its attempts is active.
    #[default]
    Done,
    /// Done, and every plan branch of the sibling has landed.
    Landed,
}

impl WaitUntil {
    pub fn as_str(self) -> &'static str {
        match self {
            WaitUntil::Done => "done",
            WaitUntil::Landed => "landed",
        }
    }
}

/// Max plans one plan may wait for.
pub const MAX_PLAN_WAITS: usize = 4;

/// Max plan nesting: a top-level plan and its subplans. Subplans have no
/// subplans of their own.
pub const MAX_PLAN_DEPTH: usize = 2;

/// Durable reference understood by a native agent's official resume command.
/// `version` gates future encoding changes; unknown versions must fall back
/// to a fresh shell rather than being guessed or executed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NativeSessionRef {
    pub version: u32,
    pub provider: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AgentProfile {
    pub name: String,
    /// Executable to launch. Empty asks the daemon for the platform's default shell.
    pub binary: String,
    pub args: Vec<String>,
    /// omp profile name (`--profile`). Empty = default PC profile: the
    /// agent inherits the user's own settings, auth and sessions, and
    /// future agents (codex, claude) read theirs from the user home.
    /// Set only to isolate a run (own auth/sessions/settings/caches).
    pub profile: String,
    /// Optional durable native-agent session reference. Only a supported,
    /// validated provider/version may be passed to an official resume flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_session: Option<NativeSessionRef>,
    /// Claude Code `--dangerously-skip-permissions` for an ad-hoc spawn.
    /// `None` follows the plan, then the global setting. The daemon records
    /// the resolved value on Claude panes so a resume keeps its launch flags.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_permissions: Option<bool>,
    /// Claude Code `--permission-mode` this pane was last launched or
    /// resumed with (recorded by the daemon; `None` = no flag). An ad-hoc
    /// spawn may set it; plan panes follow the plan, then the global
    /// setting, on every launch and resume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<ClaudePermissionMode>,
    /// Claude Code permission rules this session's user allowed for good
    /// ("Always allow" on a permission brief), passed with `--allowedTools`
    /// on every resume. This session's own list: never written to the
    /// user's Claude settings. A fresh conversation starts empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_tools: Vec<String>,
    /// The Claude account this Claude Code session runs under (recorded by
    /// the daemon at every fresh launch; a resume keeps it). `None` = the
    /// default account, as for every pane of an older journal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_account: Option<ClaudeAccountRef>,
    /// The transcript (absolute `.jsonl` path in another account's folder)
    /// this session was carried over from when the pane moved to
    /// `claude_account` (`PaneAccountMoved`). While the session has no
    /// transcript of its own yet, a resume forks this one again
    /// (`--session-id <native_session> --fork-session --resume <path>`);
    /// the old file is only read. A fresh launch clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_fork_from: Option<String>,
}

/// A move of a pane's Claude conversation to another account that waits
/// for a safe point (`Pane.account_move`): the end of its turn, or its
/// wake when it sleeps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PaneAccountMove {
    pub to: ClaudeAccountRef,
    /// When it was asked for, epoch milliseconds.
    pub at: String,
    /// Asked for by the daemon because the pane's account is at its limit
    /// or switch threshold (not by `PaneMoveAccount`): picked again when
    /// `to` has no room by the time the pane can move, and called off when
    /// no account has room or its own account has room again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto: bool,
    /// Why it waits although the pane could move (its target is not set up
    /// or has no room now); `None` while it only waits for a safe point.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waits: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PaneRestart {
    pub cwd: String,
    pub profile: AgentProfile,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Agent {
    pub id: AgentId,
    pub profile: String,
    pub run_id: RunId,
    pub pane_id: PaneId,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Pane {
    pub id: PaneId,
    pub run_id: RunId,
    pub title: String,
    /// Durable reconstruction metadata. Legacy panes without it remain
    /// visible but cannot be restarted automatically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart: Option<PaneRestart>,
    /// Set while the pane sleeps (`PaneSlept`): its process is stopped, but
    /// the pane, its title (role), run and native session are kept, and
    /// `PaneWake` resumes the same conversation. Distinct from an exited
    /// agent, whose pane simply has no live agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sleeping: Option<PaneSleep>,
    /// The last time Sambl answered Claude Code's folder trust prompt in
    /// this pane (`ClaudeTrustAccepted`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust_accepted: Option<PaneTrustAccepted>,
    /// The Claude usage limit this pane's agent hit, until it resets or the
    /// pane works again (`PaneUsageLimitChanged`). The stall watch sends it
    /// no nudge meanwhile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_limit: Option<UsageLimit>,
    /// A move of its conversation to another Claude account waiting for
    /// the end of its turn or its wake (`PaneAccountMoveChanged`); cleared
    /// when it moved (`PaneAccountMoved`) or was called off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_move: Option<PaneAccountMove>,
}

/// A Claude usage limit an agent hit (its `StopFailure` hook with error
/// `rate_limit`, docs/investigations/2026-12-usage-display.md).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UsageLimit {
    /// Claude Code's window (`rateLimitType`): `five_hour`, `seven_day`,
    /// `seven_day_opus`, `seven_day_sonnet`, `seven_day_overage_included`
    /// or `overage`. Empty when unknown.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub window: String,
    /// When the window resets, epoch milliseconds. `None` when unknown: the
    /// limit holds until the pane works again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<String>,
    /// When the daemon recorded the hit, epoch milliseconds (empty in
    /// `AgentWaiting`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub at: String,
}

/// Attention `kind` of a Claude account's usage nearing a limit: the
/// 5-hour window at 90% or more, or the weekly one at 75% or more (Claude
/// Code's own warning thresholds), with the reset time. Cleared when the
/// reading drops below or the window resets. The daemon's own account's
/// item has this id; another account's `usage-near-limit-<account key>`.
pub const ATTENTION_USAGE_NEAR_LIMIT: &str = "usage-near-limit";

/// One limit window's latest reading (the statusLine of a Claude pane).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UsageReading {
    /// 0-100, as Claude Code reports it.
    pub used_percentage: f64,
    /// When the window resets, RFC 3339 UTC.
    pub resets_at: String,
    /// When the reading was taken (its file's write time), RFC 3339 UTC.
    pub observed_at: String,
    /// The pane whose statusLine wrote it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_pane: Option<String>,
    /// `resets_at` has passed: the window reset and `used_percentage` is
    /// old; the next reading comes with the next request of any pane.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reset: bool,
}

/// A usage limit a pane hit (`Pane.usage_limit`), the newest one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UsageHit {
    /// Claude Code's window (`rateLimitType`); empty when unknown.
    pub kind: String,
    /// RFC 3339 UTC; `None` when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<String>,
    /// When the daemon recorded it, RFC 3339 UTC.
    pub at: String,
    pub pane: String,
}

/// The account's limits. A window no pane has reported yet is `None`:
/// unknown, never 0%.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UsageLimits {
    #[serde(default)]
    pub five_hour: Option<UsageReading>,
    #[serde(default)]
    pub seven_day: Option<UsageReading>,
    #[serde(default)]
    pub hit: Option<UsageHit>,
}

/// Tokens spent: input, output, cache reads and cache writes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UsageTokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl UsageTokens {
    pub fn total(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_write
    }
}

/// One pane's part of a plan's spend: every Claude session it ran (fresh
/// wakes and refreshes included). `pane_id` `None`: sessions in the plan's
/// checkouts Sambl did not start.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UsagePane {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_id: Option<String>,
    /// `worker`, `orchestrator`, `role`, `session`, `agent`; `unknown` for
    /// sessions Sambl did not start.
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_id: Option<String>,
    /// Share of all tokens in the window, 0-1.
    pub share: f64,
    pub tokens: UsageTokens,
    /// What these tokens would cost at API list prices, USD: an estimate,
    /// not a bill. `None` when no model of them has a price.
    #[serde(default)]
    pub api_usd_estimate: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UsagePlan {
    pub run_id: String,
    pub title: String,
    /// Share of all tokens in the window, 0-1.
    pub share: f64,
    pub tokens: UsageTokens,
    #[serde(default)]
    pub api_usd_estimate: Option<f64>,
    pub panes: Vec<UsagePane>,
}

/// Spend not tied to a plan.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UsageShare {
    pub share: f64,
    pub tokens: UsageTokens,
    #[serde(default)]
    pub api_usd_estimate: Option<f64>,
}

/// Cloud sessions run in their own VMs: nothing about their usage reaches
/// this PC (they count only inside the account's %).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UsageCloud {
    pub measured: bool,
}

/// Token spend in one window, from the local Claude Code transcripts.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UsageSpend {
    /// `five_hour`, `seven_day` or `plan` (everything kept: plan lifetime).
    pub window: String,
    /// Start of the window, RFC 3339 UTC: the limit window's start when a
    /// reading has it, else 5 hours / 7 days back. `None` for `plan`.
    #[serde(default)]
    pub since: Option<String>,
    /// `token_share`: plans and panes are ranked by their share of all
    /// tokens in the window; `api_usd_estimate` is a second, estimated field.
    pub unit: String,
    /// What `api_usd_estimate` is.
    pub estimate: String,
    pub total_tokens: u64,
    pub plans: Vec<UsagePlan>,
    /// Claude Code sessions outside Sambl's plans (the user's own terminals).
    pub outside_sambl: UsageShare,
    pub cloud: UsageCloud,
    /// When the transcripts were last scanned, RFC 3339 UTC; `None` before
    /// the first scan.
    #[serde(default)]
    pub scanned_at: Option<String>,
    /// The first scan (the last 7 days, at low priority) has not finished:
    /// numbers are still growing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub backfilling: bool,
}

/// One Claude account's usage. Accounts are told apart by their Claude
/// config folder (`CLAUDE_CONFIG_DIR`, else `~/.claude`): a second account
/// is a second entry, never mixed into the first.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UsageAccount {
    /// The account's Claude config folder (its name; no credential is read).
    pub account: String,
    /// The registered Claude account on that folder (`ClaudeAccount::id`)
    /// and its label, which `sambl usage` names it by; absent for a folder
    /// no registered account uses and from older daemons.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub limits: UsageLimits,
    pub spend: UsageSpend,
}

/// `Command::Usage`'s answer (`sambl usage --json`): one entry per Claude
/// account, the daemon's own first.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UsageReport {
    pub accounts: Vec<UsageAccount>,
}

/// A plan's share of the 5-hour window's tokens.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UsagePlanShare {
    pub run_id: String,
    pub share: f64,
}

/// One account's part of [`UsageSnapshot`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UsageAccountSnapshot {
    /// The account's Claude config folder.
    pub account: String,
    pub limits: UsageLimits,
    /// Plans with tokens in the 5-hour window, largest share first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plans_five_hour: Vec<UsagePlanShare>,
}

/// The slim usage view in every snapshot: per Claude account its limits
/// and plan shares only.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UsageSnapshot {
    pub accounts: Vec<UsageAccountSnapshot>,
}

/// Sambl accepted Claude Code's folder trust prompt for `folder`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PaneTrustAccepted {
    pub folder: String,
    /// Epoch milliseconds.
    pub at: String,
}

/// Why a pane was put to sleep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SleepReason {
    /// Its plan was archived.
    Archived,
    /// No output, input or message for the idle timeout.
    Idle,
    /// The daemon restarted: panes with queued messages and what
    /// `GlobalSettings::after_restart` says wake again on their own.
    Restart,
    /// Someone asked (`PaneSleep`).
    Requested,
    /// Its agent exited by itself while the pane was awake (it crashed, was
    /// refused memory, or quit): nothing runs in it, the conversation is
    /// kept, and a wake or a queued message resumes it like any sleep.
    Exited,
}

/// A sleeping pane's record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PaneSleep {
    pub reason: SleepReason,
    /// Epoch milliseconds, like other daemon timestamps.
    pub at: String,
    /// The last screen as plain text (at most 200 lines), so a sleeping pane
    /// is not blank. Empty when nothing was captured.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub screen: String,
    /// Set when the pane has no conversation to resume (a legacy omp pane
    /// without a session directory, a Claude Code pane that never wrote a
    /// transcript): waking it is refused rather than silently starting a
    /// blank conversation. `PaneWake { fresh: true }` starts a new one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cannot_resume: Option<String>,
}

/// Derived attention item: approvals, questions, blocks, failures.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct AttentionItem {
    pub id: String,
    pub label: String,
    pub cost_estimate: Option<String>,
    /// Owning workspace/run, so clients filter by id instead of label text.
    /// Optional for journals written before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<RunId>,
    /// What the item is about. "question" is a worker's open `sambl worker
    /// ask`: its label is the question, and it clears when the worker is
    /// answered (a message to it or typed input into its session) or its
    /// attempt ends. Absent for other items and for older journals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_id: Option<StageId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<AgentId>,
    /// Repo (relative to the workspace root) a `base-branch` item is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// Branches a `base-branch` item offers; answer with `RunSetBaseBranch`
    /// or `WorkspaceSetBaseBranch`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub base_candidates: Vec<BaseCandidate>,
    /// Free bytes on the worktree volume (`low-disk`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_bytes: Option<u64>,
    /// Bytes a new worktree needs, reserve included (`low-disk`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needed_bytes: Option<u64>,
    /// `low-disk`: the largest reclaimable worktrees. `stale-worktrees`: the
    /// entries only reported, which `WorktreePrune` removes on request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub worktrees: Vec<WorktreeEntry>,
    /// `daemon-restarted`: the crashed daemon's exit code. Windows codes are
    /// unsigned (`0xC0000409` = 3221226505). Absent for a unix signal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    /// `daemon-restarted`: the daemon log holding the crash's lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_path: Option<String>,
    /// `worker-stalled`: the last non-blank lines of the worker's screen.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub screen_lines: Vec<String>,
    /// `risky-rerun` / `risky-ceiling`: the level the risky paths need.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_level: Option<TestLevel>,
    /// `risky-rerun` / `risky-ceiling`: the changed files that need it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub risky: Vec<RiskyMatch>,
    /// `after-landing-check`: the check that failed; answer with
    /// `CheckProposeFix`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_id: Option<String>,
    /// `input-held`: the pane shows no dialog, trust prompt or typed text,
    /// so the screen may be an input box Sambl does not recognise; answer
    /// with `InputTypeAnyway` to type the held text regardless.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub type_anyway: bool,
    /// `waiting`: whether the agent's turn ended with a question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<WaitingTone>,
    /// `waiting`: the agent's pane, which Reply focuses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_id: Option<PaneId>,
    /// Who the item's brief is with. `None` (and older journals): the user.
    /// A waiting worker's item and a landing conflict go to the plan's
    /// orchestrator first and reach the user once it escalates them or
    /// they stay open past the escalation timeout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<BriefRoute>,
    /// The user dismissed the item's brief (`BriefDismiss`): it shows as a
    /// dismissed brief until what it is about changes. Kept by the journal
    /// over refreshes with the same [`attention_dismiss_key`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dismissed: Option<AttentionDismissal>,
}

/// How a `waiting` item reads: a question counts toward "needs you", a
/// plain reply shows but does not count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum WaitingTone {
    Question,
    Replied,
}

/// A worktree folder an attention item is about.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorktreeEntry {
    pub path: String,
    /// Repository the checkout belongs to, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<RunId>,
    /// Why it is listed ("unmerged commits", "not referenced by the journal").
    pub reason: String,
    /// Size on disk, measured without following links; `None` = not measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    /// Part of `bytes` in build caches (a Cargo `target`, `.angular`, ...)
    /// that the daemon trims once the checkout is idle; `None` = not measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_bytes: Option<u64>,
}

/// A scratch folder (docs/daemon-ops.md, "Scratch"): an agent pane's
/// `SAMBL_SCRATCH_DIR`, or a Sambl test folder under `%TEMP%`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ScratchEntry {
    pub path: String,
    /// The pane ID for a pane's scratch folder; the folder name for a test
    /// folder.
    pub owner: String,
    /// `worker`, `orchestrator`, `session`, `agent`, `test`, `test-repo` or
    /// `e2e`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<String>,
    /// Epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    /// Size on disk, measured without following links; `None` = not measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    /// The janitor removes it now (its owner ended, or the test process is
    /// gone and the folder is old enough).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removable: bool,
    /// Why it is kept or removable ("pane open", "attempt settled").
    pub reason: String,
    /// Under `%TEMP%` rather than the daemon's scratch root.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub temp: bool,
}

/// `ScratchList`: the scratch folders and what removing them needs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ScratchListing {
    /// This daemon's scratch root (`<worktree root>/sambl-scratch/<instance>`).
    pub root: String,
    pub entries: Vec<ScratchEntry>,
    /// Folders a removal may happen under.
    pub allowed_roots: Vec<String>,
    /// Never removed, nor anything holding them (workspace roots, plan
    /// checkouts).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protected: Vec<String>,
    /// Where removals are logged.
    pub log_file: String,
    /// `%TEMP%\sambl-*` folders without a marker: only reported, never
    /// removed automatically.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub legacy: Vec<String>,
}

/// Attention `kind` of a plan waiting for an explicit base branch.
pub const ATTENTION_BASE_BRANCH: &str = "base-branch";

/// Attention id of a plan's base-branch choice for `repo`.
pub fn base_branch_attention_id(run_id: &RunId, repo: &str) -> String {
    if repo.is_empty() {
        format!("base-branch-{}", run_id.0)
    } else {
        format!("base-branch-{}-{repo}", run_id.0)
    }
}

/// Attention `kind` of too little free space on the worktree volume: stages
/// that need a new worktree wait, and so does every dispatch while free space
/// is below the reserve.
pub const ATTENTION_LOW_DISK: &str = "low-disk";

/// Attention id of a plan's low-disk item.
pub fn low_disk_attention_id(run_id: &RunId) -> String {
    format!("low-disk-{}", run_id.0)
}

/// Attention `kind` of worktrees the sweep keeps because removing them could
/// lose work or they are not the daemon's to judge. `WorktreePrune` removes
/// selected entries.
pub const ATTENTION_STALE_WORKTREES: &str = "stale-worktrees";

/// Attention id of the daemon's single stale-worktrees report.
pub const STALE_WORKTREES_ATTENTION_ID: &str = "stale-worktrees";

/// Attention `kind` of a multi-repo candidate root without any Git repo: the
/// plan runs in the folder itself, without a plan branch.
pub const ATTENTION_NO_REPOS: &str = "no-repos";

/// Attention id of a plan's no-repos item.
pub fn no_repos_attention_id(run_id: &RunId) -> String {
    format!("no-repos-{}", run_id.0)
}

/// Attention `kind` of a multi-repo discovery that hit its budget (too many
/// directories or too long) and kept only the repos found until then.
pub const ATTENTION_DISCOVERY_CUT_SHORT: &str = "discovery-cut-short";

/// Attention id of a plan's discovery-cut-short item.
pub fn discovery_cut_short_attention_id(run_id: &RunId) -> String {
    format!("discovery-cut-short-{}", run_id.0)
}

/// Attention `kind` of a worker's open question.
pub const ATTENTION_QUESTION: &str = "question";

/// Attention `kind` of a landing stopped by conflicts with the base branch.
pub const ATTENTION_LANDING_CONFLICT: &str = "landing-conflict";

/// Attention id of a plan's landing conflict: one per plan, cleared when the
/// plan lands.
pub fn landing_conflict_attention_id(run_id: &RunId) -> String {
    format!("landing-conflict-{}", run_id.0)
}

/// Attention `kind` of a plan merge or landing into a root checkout that a
/// live main-mode session has left dirty: the merge is held, not failed, until
/// the session commits, cleans up or ends.
pub const ATTENTION_SESSION_DIRTY_CHECKOUT: &str = "session-dirty-checkout";

/// Attention id of a plan's held merge: one per plan.
pub fn session_dirty_checkout_attention_id(run_id: &RunId) -> String {
    format!("session-dirty-checkout-{}", run_id.0)
}

/// Attention `kind` of a Claude Code pane waiting at its folder trust prompt
/// that Sambl leaves alone: the folder is outside the workspace and Sambl's
/// worktree folders, auto-accept is off, or answering it failed. Cleared
/// once the prompt goes away or the pane's agent ends.
pub const ATTENTION_CLAUDE_TRUST: &str = "claude-trust";

/// Attention id of a pane's trust prompt: one per pane.
pub fn claude_trust_attention_id(pane_id: &PaneId) -> String {
    format!("claude-trust-{}", pane_id.0)
}

/// Attention `kind` of a Claude Code pane showing one of its own selection
/// dialogs (not the folder trust prompt): nothing is typed into the pane,
/// so messages, restart notices and confirming submit keys wait until it
/// closes. `screen_lines` holds the dialog. Cleared once it closes or the
/// pane's agent ends.
pub const ATTENTION_CLAUDE_DIALOG: &str = "claude-dialog";

/// Attention id of a pane's Claude Code dialog: one per pane.
pub fn claude_dialog_attention_id(pane_id: &PaneId) -> String {
    format!("claude-dialog-{}", pane_id.0)
}

/// Attention `kind` of an agent pane the daemon has held text for (messages,
/// restart notices, its own notices, typed `session-send` lines) for a
/// minute or more because its screen does not show the agent's idle, empty
/// input box: an unknown screen (login, rate limit, update, a prompt not
/// recognised as a dialog) or text left in the box. `screen_lines` holds
/// the last lines of the screen. Cleared once the text goes on, nothing
/// waits for the pane any more, or its agent ends. When the screen shows no
/// dialog, prompt or typed text either, the label says Sambl's detection
/// may not recognise the agent's screen and `type_anyway` is set.
pub const ATTENTION_INPUT_HELD: &str = "input-held";

/// Attention id of the text held for a pane: one per pane.
pub fn input_held_attention_id(pane_id: &PaneId) -> String {
    format!("input-held-{}", pane_id.0)
}

/// Attention `kind` of a sleeping agent pane with messages queued for it
/// that are not woken on their own: it cannot resume its conversation
/// (`PaneSleep::cannot_resume`), or its plan is archived. The label says
/// how many wait and why; `agent_id` is unset. Cleared when the pane wakes
/// or closes; restoring the plan wakes a pane that can resume.
pub const ATTENTION_MESSAGES_WAITING: &str = "messages-waiting";

/// The loop guard held a message between roles (ADR-008 section 7): it was
/// forwarded more than `ROLE_MAX_HOPS` times, or two roles exchanged more
/// than `ROLE_PAIR_MAX_PER_HOUR` messages in an hour. The held message is
/// archived (`undeliverable`); the item names it.
pub const ATTENTION_ROLE_LOOP: &str = "role-loop";

/// A role could not wake for its waiting messages (its agent failed to
/// start); they stay queued for its next wake.
pub const ATTENTION_ROLE_WAKE_FAILED: &str = "role-wake-failed";

/// The `MEMORY.md` index of a role's shared Claude Code memory folder
/// (`Role::memory_dir`) passed 180 lines or 24 KB: Claude Code loads only
/// its first 200 lines or 25 KB. Cleared once it is back under both.
pub const ATTENTION_ROLE_MEMORY_INDEX_LARGE: &str = "role-memory-index-large";

/// Attention `kind` of a sleeping agent pane whose queued wake failed
/// [`PANE_WAKE_TRIES`] times in a row (its agent did not start, or died
/// before it was ready); Sambl stops retrying. Cleared when the pane wakes
/// and gets ready, or closes.
pub const ATTENTION_PANE_WAKE_FAILED: &str = "pane-wake-failed";

/// Tries of a queued wake before [`ATTENTION_PANE_WAKE_FAILED`].
pub const PANE_WAKE_TRIES: u32 = 6;

/// Attention id of a pane's failed wakes: one per pane.
pub fn pane_wake_failed_attention_id(pane_id: &PaneId) -> String {
    format!("pane-wake-failed-{}", pane_id.0)
}

/// Attention id of the messages waiting for a sleeping pane: one per pane.
pub fn messages_waiting_attention_id(pane_id: &PaneId) -> String {
    format!("messages-waiting-{}", pane_id.0)
}

/// Attention `kind` of a daemon that `sambld supervise` restarted after it
/// crashed: one item per restart, until dismissed (`AttentionDismiss`).
pub const ATTENTION_DAEMON_RESTARTED: &str = "daemon-restarted";

/// Attention id of the restart after a crash at `exited_at_ms` (epoch ms).
pub fn daemon_restarted_attention_id(exited_at_ms: u64) -> String {
    format!("daemon-restarted-{exited_at_ms}")
}

/// Attention `kind` of a pane whose process tree hit its memory limit
/// (`GlobalSettings::memory_limit_mb`): Windows refused the allocation in
/// the process named in the label, and the pane's agent was told to run a
/// narrower command. The attempt goes on; the item stays until dismissed
/// (`AttentionDismiss`).
pub const ATTENTION_MEMORY_LIMIT: &str = "memory-limit";

/// Attention id of a memory-limit hit of `owner` (the attempt, else the
/// agent): one per owner, the newest hit replaces the previous one.
pub fn memory_limit_attention_id(owner: &str) -> String {
    format!("memory-limit-{owner}")
}

/// Attention `kind` of a worker that made no visible progress for twice its
/// plan's `worker_stall_minutes`, nudged once in between. Nothing is failed
/// or killed. Cleared as soon as the worker makes progress again or its
/// attempt ends. Answer with `AttemptNudge` or `AttemptRestart`.
pub const ATTENTION_WORKER_STALLED: &str = "worker-stalled";

/// Attention id of an attempt's stall: one per attempt.
pub fn worker_stalled_attention_id(attempt_id: &str) -> String {
    format!("worker-stalled-{attempt_id}")
}

/// Attention `kind` of a pane whose agent hit a Claude usage limit
/// (`Pane.usage_limit`): "Claude usage limit hit (<window>) · resets <local
/// time>". Raised once per hit; nothing is held. Cleared when the reset
/// passes or the pane works again.
pub const ATTENTION_USAGE_LIMIT: &str = "usage-limit";

/// Attention `kind` of an account at its limit or switch threshold whose
/// work went to another account: "Work is at its 5-hour limit (resets
/// 4pm): 3 agents moved to Personal, 1 new worker started there", naming
/// the panes. One per account and episode (id
/// `claude-account-switched-<account id>`), its counts updated in place;
/// cleared when that account has room again.
pub const ATTENTION_CLAUDE_ACCOUNT_SWITCHED: &str = "claude-account-switched";

/// Attention `kind` (and id) of every enabled, set-up Claude account being
/// at its limit: "Every Claude account is at its limit: 3 workers wait
/// until 4pm". New Claude starts and moves wait for the first reset;
/// nothing buys extra usage. Cleared once an account has room.
pub const ATTENTION_CLAUDE_ACCOUNTS_ALL_LIMITED: &str = "claude-accounts-all-limited";

/// Attention id of a pane's usage-limit hit: one per pane.
pub fn usage_limit_attention_id(pane_id: &PaneId) -> String {
    format!("usage-limit-{}", pane_id.0)
}

/// Attention `kind` of an attempt running longer than its plan's
/// `over_budget_multiple` times its testing level's budget while not stalled
/// (stalled workers get `worker-stalled` instead). Nothing is stopped;
/// cleared when the attempt ends or its level is raised past it;
/// `attention-dismiss` acknowledges it (not raised again for that level).
pub const ATTENTION_OVER_BUDGET: &str = "over-budget";

/// Attention id of an attempt's over-budget item: one per attempt.
pub fn over_budget_attention_id(attempt_id: &str) -> String {
    format!("over-budget-{attempt_id}")
}

/// Attention `kind` of a plan waiting for a sibling that was archived before
/// it finished: archiving doesn't release the wait.
pub const ATTENTION_PLAN_WAIT: &str = "plan-wait";

/// Attention id of a plan's archived-dependency item: one per waiting plan.
pub fn plan_wait_attention_id(run_id: &RunId) -> String {
    format!("plan-wait:{}", run_id.0)
}

/// Attention `kind` of an agent that finished its turn and waits for the
/// user (docs/daemon-ops.md, "Agents waiting for a reply"): orchestrators
/// and session or ad-hoc agents always, workers only with a question. The
/// label is an excerpt of its last message; `waiting` says whether it reads
/// as a question. Cleared by typed input into its pane, a new turn, its
/// attempt ending or its pane going to sleep. Brief core later turns these
/// into briefs.
pub const ATTENTION_WAITING: &str = "waiting";

/// Attention id of an agent's waiting item: one per agent.
pub fn waiting_attention_id(agent_id: &AgentId) -> String {
    format!("waiting-{}", agent_id.0)
}

/// Attention id of an attempt's open question: one per attempt, the newest
/// question replaces the previous one.
pub fn question_attention_id(attempt_id: &str) -> String {
    format!("question-{attempt_id}")
}

/// `message_type` of an agent's reply to the user, journaled by the daemon
/// at its turn end (docs/daemon-ops.md, "Agent replies as chat lines"):
/// from the agent to "user", already delivered, never typed anywhere. The
/// phone chat shows it; desktop message lists leave it out (the terminal
/// shows the reply).
pub const AGENT_REPLY_MESSAGE: &str = "agent_reply";

/// Durable coordinator/worker message. PTY output remains ephemeral; messages
/// are the auditable machine-to-machine control plane.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct OrchestrationMessage {
    pub id: String,
    pub run_id: RunId,
    pub from: String,
    pub to: String,
    pub message_type: String,
    pub subject: String,
    pub body: String,
    pub stage_id: Option<StageId>,
    pub attempt_id: Option<String>,
    pub created_at: String,
    /// Set on a worker question that opened an attention item: the question
    /// is open exactly while that item is. Absent from older daemons, whose
    /// questions clients judge from later messages instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_id: Option<String>,
    /// The pane the message waits for (`MessageQueued`): its recipient was
    /// asleep, waking or not live when it was sent. It is typed into that
    /// pane once its agent is live and ready, in order, exactly once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_for: Option<PaneId>,
    /// When a queued message was typed into its pane (`MessageDelivered`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_at: Option<String>,
    /// Set when the message can never be delivered and is no longer queued
    /// (`MessageDiscarded` with a reason), e.g. "recipient finished
    /// (attempt-7 succeeded)": it stays in the history, archived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undeliverable: Option<String>,
    /// Urgency, hops and rerouting (ADR-008 sections 2, 4 and 7). Absent:
    /// not urgent, never forwarded or routed (every older message).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<MessageRoute>,
}

/// How a message travels between roles and plans (ADR-008).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MessageRoute {
    /// The sender marked it urgent (`--urgent`): a role wakes for it at
    /// once instead of at the end of its batch window.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub urgent: bool,
    /// How often it was forwarded (`--forward`) or routed on; the loop
    /// guard holds one past `ROLE_MAX_HOPS`.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub hops: u32,
    /// The message this one forwards, or the one it was routed from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<String>,
    /// The recipient the sender named, when the daemon routed it elsewhere
    /// because nobody owns it (an archived plan's pane, an unknown agent, a
    /// stage of no plan).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routed_from: Option<String>,
    /// Why it was routed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

impl OrchestrationMessage {
    /// Hops so far (0 for a message never forwarded or routed).
    pub fn hops(&self) -> u32 {
        self.route.as_ref().map_or(0, |route| route.hops)
    }

    /// The sender marked it urgent.
    pub fn urgent(&self) -> bool {
        self.route.as_ref().is_some_and(|route| route.urgent)
    }
}

// ---------------------------------------------------------------------------
// Events: append-only journal. Daemon assigns `seq`, durable before broadcast.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Event {
    RunCreated {
        run: Run,
    },
    RunArchived {
        run_id: RunId,
        archived: bool,
    },
    RunRetitled {
        run_id: RunId,
        title: String,
    },
    /// The plan moved under `parent`, or became top-level (`None`).
    RunParentSet {
        run_id: RunId,
        #[serde(default)]
        parent: Option<RunId>,
    },
    /// The plan's waits were replaced; kept entries carry their release.
    RunWaitsSet {
        run_id: RunId,
        waits: Vec<PlanWait>,
        /// "user", `role:<slug>` or an agent ID; missing on older events.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// A top-level plan's owner changed (`RoleClaimPlan`): `owner` is the
    /// claiming role, `None` back to the Coordinator.
    RunOwnerSet {
        run_id: RunId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner: Option<String>,
        by: String,
        at: String,
    },
    /// The wait of `run_id` on `wait_for` held and is released for good.
    RunWaitReleased {
        run_id: RunId,
        wait_for: RunId,
        at: String,
    },
    WorkspaceArchived {
        workspace_id: String,
        archived: bool,
    },
    RunSettingsChanged {
        run_id: RunId,
        settings: PlanSettings,
    },
    /// The plan notes of `run_id` changed (`notes` empty = cleared). `by` is
    /// "user" or the issuing agent's ID.
    RunNotesChanged {
        run_id: RunId,
        notes: String,
        at: String,
        by: String,
    },
    /// The user contacted `run_id` at `at` (epoch ms): `Run::last_user_contact`
    /// keeps the newest. Pane input is journaled at most once per pane per
    /// few minutes. `backfilled`: found once in older journal records.
    RunUserContact {
        run_id: RunId,
        at: String,
        contact_kind: UserContactKind,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        backfilled: bool,
    },
    /// The keep pin of `run_id` was set (`kept`) or taken off (`Run::kept`).
    RunKept {
        run_id: RunId,
        kept: bool,
    },
    /// An orchestrator suggested moving a slider of `run_id`; replaces the
    /// open suggestion for the same slider.
    RunSliderSuggested {
        run_id: RunId,
        suggestion: SliderSuggestion,
    },
    /// The open suggestion for `slider` was closed: applied (its stop's
    /// values were written by a `RunSettingsChanged` just before) or
    /// dismissed. `by` is "user" or the issuing agent's ID.
    RunSliderSuggestionClosed {
        run_id: RunId,
        slider: PlanSlider,
        applied: bool,
        at: String,
        by: String,
    },
    GlobalSettingsChanged {
        settings: GlobalSettings,
    },
    /// Plan paused (`paused: true`) or resumed. `stop_workers` records
    /// whether the pause also stopped the plan's running workers.
    RunPauseChanged {
        run_id: RunId,
        paused: bool,
        at: String,
        by: String,
        #[serde(default)]
        stop_workers: bool,
    },
    StageAdded {
        run_id: RunId,
        stage: Stage,
        after: Option<StageId>,
    },
    /// `verify_skip` = removing Sambl's Verify plan stage before it passed
    /// skipped the plan's final verification: the user's reason, kept on
    /// the plan (it is not added again) and on its landing.
    StageRemoved {
        run_id: RunId,
        stage_id: StageId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        verify_skip: Option<String>,
    },
    StageMoved {
        run_id: RunId,
        stage_id: StageId,
        to: usize,
    },
    StageUpdated {
        run_id: RunId,
        stage_id: StageId,
        status: StageStatus,
        progress: f32,
        done_items: u32,
        total_items: u32,
    },
    StageEdited {
        run_id: RunId,
        stage_id: StageId,
        stage_kind: StageKind,
        title: String,
        spec: String,
        parallel_group: Option<String>,
        /// `None` (and older events) leaves the stage's repos unchanged.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repos: Option<Vec<String>>,
        /// Replaces the stage's level, reason and setter together; `None`
        /// (and older events) leaves them unchanged.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        test_level: Option<StageTestLevel>,
        /// The stage's new `runs_on`; `None` (and older events) leaves it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        runs_on: Option<RunsOn>,
        /// The stage's new `cloud_primary`; `None` (and older events)
        /// leaves it, `""` clears it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cloud_primary: Option<String>,
        /// The stage's new `local_reason`; `None` (and older events)
        /// leaves it, `""` clears it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        local_reason: Option<String>,
    },
    PlanReordered {
        run_id: RunId,
        order: Vec<StageId>,
    },
    StageAccepted {
        run_id: RunId,
        stage_id: StageId,
        /// Accepted by the daemon under `auto_accept_stages`, not a person.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        auto: bool,
    },
    AttemptCreated {
        attempt: StageAttempt,
    },
    MessageCreated {
        message: OrchestrationMessage,
    },
    AttemptStarted {
        attempt_id: String,
        agent_id: Option<AgentId>,
        started_at: String,
        /// The level the attempt runs at, fixed now; missing on older events.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        test_level: Option<AttemptTestLevel>,
    },
    AttemptHeartbeat {
        attempt_id: String,
        heartbeat_at: String,
    },
    /// Worker done found risky paths in the attempt's diff above its level:
    /// the merge is held and the attempt now runs at `test_level` (source
    /// `risky-paths`, with the matching files and reasons).
    AttemptTestLevelRaised {
        attempt_id: String,
        test_level: AttemptTestLevel,
    },
    /// The user accepted the risk of merging a stage's risky paths up to
    /// `level` untested at that level (`Stage::risk_accepted`).
    StageRiskAccepted {
        run_id: RunId,
        stage_id: StageId,
        level: TestLevel,
    },
    /// A running attempt's worker stalled (`stalled_since`: when its
    /// progress signals last moved, epoch ms) or made progress again
    /// (`None`). See `StageAttempt::stalled_since`.
    AttemptStallChanged {
        attempt_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stalled_since: Option<String>,
    },
    AttemptFinished {
        attempt_id: String,
        status: AttemptStatus,
        finished_at: String,
        exit_reason: Option<String>,
    },
    /// An attempt's handover (`StageAttempt::handover`) was left by its
    /// worker or changed by the plan's orchestrator (`None` = cleared). `by`
    /// is the worker, "user" or the issuing agent's ID.
    AttemptHandoverSet {
        attempt_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        handover: Option<String>,
        #[serde(default)]
        by: String,
    },
    /// A running attempt stopped by the user (plan paused with stop
    /// workers). Not a failure: its stage returns to queued and its isolated
    /// checkout, if any, is kept for the next attempt.
    AttemptCancelled {
        attempt_id: String,
        finished_at: String,
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree: Option<AttemptWorktree>,
    },
    /// The checkout a plan-branch attempt's worker runs in, recorded before
    /// the worker launches.
    AttemptCheckoutPrepared {
        attempt_id: String,
        worktree: AttemptWorktree,
    },
    /// The removal of a settled attempt's merged checkout at `path` was
    /// deferred (`pending`: its folder is still there, typically held open
    /// by a process) or has finished (`pending: false`, the folder is gone).
    /// Sets `AttemptWorktree::pending_removal`. `repo` is the repository the
    /// checkout belongs to, empty for a multi-repo mirror (its repos are in
    /// the attempt's record).
    AttemptCheckoutResidue {
        attempt_id: String,
        path: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        repo: String,
        branch: String,
        pending: bool,
    },
    /// A repo's setup command in the attempt's checkout started, finished,
    /// failed or was skipped; replaces the attempt's record for that repo.
    AttemptSetupUpdated {
        attempt_id: String,
        setup: AttemptSetup,
    },
    /// The commits an attempt started from, per repo
    /// (`StageAttempt::start_commits`): recorded when it starts, and for a
    /// repo added to its checkout later. A repo it already has keeps its
    /// first commit.
    AttemptStartCommits {
        attempt_id: String,
        commits: Vec<AttemptStartCommit>,
    },
    /// The knowledge entries the attempt's brief (or a reused worker's
    /// next-stage prompt) carried in full; replaces the attempt's record.
    AttemptKnowledgeBriefed {
        attempt_id: String,
        entries: Vec<KnowledgeId>,
    },
    /// The sizes of the earlier-work sections the attempt's fresh brief
    /// carried; sets `StageAttempt::brief_sections`.
    AttemptBriefSections {
        attempt_id: String,
        sections: BriefSections,
    },
    /// A cloud attempt's brief commit was pushed to the repo's origin as
    /// its `sambl/cloud/<run>/<attempt>` branch; sets `StageAttempt::cloud`.
    CloudAttemptPushed {
        attempt_id: String,
        cloud: CloudAttempt,
    },
    /// The daemon began starting a pushed cloud attempt's session: the
    /// launcher (`claude --cloud`) runs next. Sets
    /// `CloudAttempt::start_begun_at`; after a restart the session is never
    /// started again.
    CloudAttemptStarting {
        attempt_id: String,
        /// Epoch milliseconds.
        at: String,
        /// The cloud-ready account the session starts on, picked at its
        /// start: sets `CloudAttempt::claude_account` (follow-ups use it).
        /// `None` leaves it as recorded.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        claude_account: Option<ClaudeAccountRef>,
    },
    /// A cloud attempt's session started: the attempt runs in the cloud,
    /// with no local agent. `session` and `url` are what the launcher
    /// printed; `None` when it printed no session (it timed out, or the
    /// daemon restarted while it ran) and the session's status branch will
    /// name it. `branches`: the attempt's pushed, result and status
    /// branches.
    CloudAttemptStarted {
        attempt_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(default)]
        branches: Vec<String>,
        /// Epoch milliseconds.
        started_at: String,
        /// What the launcher printed, saved to a file, when it named no
        /// session: sets (or clears) `CloudAttempt::start_output`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_output: Option<String>,
    },
    /// A cloud attempt's status branch moved and its commits up to `commit`
    /// were applied (`CloudAttempt::status_commit`, `status_at`). `session`:
    /// the session id a `started` event named, when the start showed none.
    CloudStatusApplied {
        attempt_id: String,
        commit: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
        /// The last applied event as one line (`progress 40%`, the question
        /// of an `ask`, the summary of a `done`): `CloudAttempt::status_note`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        /// Epoch milliseconds.
        at: String,
    },
    /// Messages to a cloud attempt were sent to its session as one
    /// follow-up (`claude -p ... --cloud`) that answered `{"ok":true}`:
    /// each one's `delivered_at`.
    CloudMessagesSent {
        attempt_id: String,
        message_ids: Vec<String>,
        /// Epoch milliseconds.
        at: String,
    },
    /// Messages to a cloud attempt that every try failed to send: each
    /// one's `undeliverable`.
    CloudMessagesFailed {
        attempt_id: String,
        message_ids: Vec<String>,
        reason: String,
        /// Epoch milliseconds.
        at: String,
    },
    /// A cloud attempt's result moved on its way onto the plan branch
    /// (`done` arrived, merged, its check started, sent back): replaces
    /// `CloudAttempt::intake`.
    CloudIntakeChanged {
        attempt_id: String,
        intake: CloudIntake,
    },
    /// A `claude/*` branch appeared on the origin of `repo` (relative to
    /// the plan root; the attempt's own repo for a single-repo attempt)
    /// after the attempt's push: a cloud session's harness pushed it
    /// (ADR-009 amendment F35). Kept in the repo's `stray_branches` (the
    /// attempt's for a single-repo attempt), once.
    CloudStrayBranch {
        attempt_id: String,
        #[serde(default)]
        repo: String,
        branch: String,
        /// Epoch milliseconds.
        at: String,
    },
    /// A multi-repo cloud attempt's repos changed on their way onto the
    /// plan branches (fetched, merged, a conflict's new base pushed):
    /// replaces `CloudAttempt::repos`.
    CloudReposChanged {
        attempt_id: String,
        repos: Vec<CloudRepoBranch>,
    },
    /// A cloud attempt's start failed in a way that keeps it waiting (a
    /// usage limit): `reason` sets `CloudAttempt::start_held`; `None`
    /// clears it and `start_begun_at` (`CloudStartRetry`), so the next
    /// dispatch starts the session again.
    CloudStartHeld {
        attempt_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// A cloud attempt whose start named no session goes back to waiting
    /// for its start (`CloudRetryUnconfirmed`, after the user found no
    /// session on claude.ai): created again, its start, session and status
    /// fields cleared (`start_output` kept), so the next dispatch starts
    /// the session again.
    CloudStartReset {
        attempt_id: String,
    },
    /// A cloud session was told to save its progress (`asked_at`), or
    /// reported it saved (`saved_at`): replaces
    /// `CloudAttempt::save_asked_at` and `saved_at` (`None` clears).
    CloudSaveChanged {
        attempt_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        asked_at: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        saved_at: Option<String>,
    },
    /// A running cloud attempt's session ends near its account's usage
    /// limit and a new one continues it on `claude_account`: the session
    /// goes to `CloudAttempt::earlier_sessions` (with `reason`), its start,
    /// session, save and wake fields are cleared and the attempt waits for
    /// its next start, which begins from the result branch.
    CloudSessionRestarting {
        attempt_id: String,
        claude_account: ClaudeAccountRef,
        reason: String,
        /// Epoch milliseconds.
        at: String,
    },
    /// The one wake follow-up of a quiet cloud attempt was queued
    /// (`CloudAttempt::wake_sent_at`); `None` clears it once its status
    /// branch moves again.
    CloudWakeSent {
        attempt_id: String,
        /// Epoch milliseconds.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<String>,
    },
    /// The repos found in a plan's non-Git root changed (`Run.workspace_repos`).
    RunReposDiscovered {
        run_id: RunId,
        repos: Vec<String>,
    },
    /// Plan override of a repo's base branch.
    RunBaseBranchSet {
        run_id: RunId,
        repo: String,
        base_branch: String,
    },
    /// Workspace-wide preferences changed; replaces the previous record.
    WorkspaceSettingsChanged {
        settings: WorkspaceSettings,
    },
    /// An agent (or the user) proposed workspace knowledge; pending until
    /// accepted or rejected.
    KnowledgeProposed {
        proposal: KnowledgeProposal,
    },
    /// A proposal was accepted, rejected or superseded.
    KnowledgeProposalResolved {
        workspace_id: String,
        proposal_id: KnowledgeProposalId,
        status: ProposalStatus,
        by: KnowledgeAuthor,
        at: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// A knowledge entry was created, rewritten, retired, verified or
    /// flagged stale; replaces the previous record.
    KnowledgeEntryWritten {
        entry: Box<KnowledgeEntry>,
    },
    /// A knowledge review was opened (or re-opened) for a landed plan;
    /// replaces the plan's previous review record.
    KnowledgeReviewOpened {
        review: KnowledgeReview,
    },
    /// A knowledge review closed with its per-entry outcomes. Entries it
    /// left unreviewed get `needs_review`.
    KnowledgeReviewed {
        review: KnowledgeReview,
    },
    /// A plan branch and its plan worktree were created, or their record
    /// changed (worktree re-attached elsewhere, base switched by
    /// `RunSetBaseBranch`). Replaces any earlier record for the same repo.
    PlanBranchCreated {
        run_id: RunId,
        branch: PlanRepoBranch,
    },
    /// The plan branch of `repo` was deleted at `sha` (archive of a landed
    /// plan) and its record dropped. A later dispatch creates a new one.
    PlanBranchDeleted {
        run_id: RunId,
        repo: String,
        plan_branch: String,
        sha: String,
    },
    /// The base branch of `repo` was fast-forwarded to the plan tip `to`
    /// (from `from`). Nothing was pushed. `overrides`: the refusals it
    /// landed past (`RunLand::skip_verify`, `allow_failed`), with reasons.
    RunLanded {
        run_id: RunId,
        repo: String,
        base_branch: String,
        from: String,
        to: String,
        at: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        overrides: Vec<String>,
    },
    /// A landing stopped after changing nothing: bringing the base into the
    /// plan branch conflicted on `conflict_files` and was aborted.
    RunLandFailed {
        run_id: RunId,
        repo: String,
        reason: String,
        #[serde(default)]
        conflict_files: Vec<String>,
        at: String,
        /// The base branch and the SHA the landing tried to bring in, and the
        /// plan branch and its tip then. Empty in older journals.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        base_branch: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        base_sha: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        plan_branch: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        plan_sha: String,
    },
    AttentionUpserted {
        item: AttentionItem,
    },
    /// An attention item was resolved (a worker's question was answered).
    AttentionCleared {
        id: String,
    },
    /// A brief was raised (`status: open`).
    BriefCreated {
        brief: Box<Brief>,
    },
    /// The first answer of an open brief; it is never replaced.
    BriefAnswered {
        brief_id: String,
        answer: BriefAnswer,
        by: BriefResponder,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by_id: Option<String>,
        at: String,
    },
    BriefWithdrawn {
        brief_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        at: String,
    },
    /// An orchestrator brief went to the user.
    BriefEscalated {
        brief_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        at: String,
    },
    /// An open brief was marked (or unmarked) to be answered at a desk;
    /// it stays open.
    BriefNeedsDesk {
        brief_id: String,
        needs_desk: bool,
        at: String,
    },
    /// Nobody is left to answer an open brief (its attempt ended).
    BriefExpired {
        brief_id: String,
        reason: String,
        at: String,
    },
    /// The user put an open brief away without answering it
    /// (`status: dismissed`). For a daemon attention item (`brief_id` is
    /// the item's id) the item is marked dismissed instead
    /// (`AttentionItem::dismissed`).
    BriefDismissed {
        brief_id: String,
        by: BriefResponder,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by_id: Option<String>,
        at: String,
    },
    /// A dismissed brief (or attention item) is open again.
    BriefRestored {
        brief_id: String,
        at: String,
    },
    /// An answer reached its asker.
    BriefDelivered {
        brief_id: String,
        via: BriefDelivery,
        at: String,
    },
    LeaseGranted {
        agent_id: AgentId,
        path: String,
    },
    LeaseReleased {
        agent_id: AgentId,
        path: String,
    },
    AgentSpawned {
        agent: Agent,
        pane: Pane,
    },
    AgentExited {
        agent_id: AgentId,
        code: u32,
    },
    /// Pane closed by the user. Distinct from AgentExited: panes outlive
    /// agents by design (spawn-failure placeholders), so close is explicit.
    PaneClosed {
        pane_id: PaneId,
    },
    /// Durable dimensions used when reconstructing this pane after restart.
    PaneResized {
        pane_id: PaneId,
        cols: u16,
        rows: u16,
    },
    /// The user allowed Claude Code permission rules for good in this
    /// pane's session ("Always allow" on a permission brief): added to its
    /// `AgentProfile::allowed_tools`, passed again on every resume.
    PaneToolsAllowed {
        pane_id: PaneId,
        rules: Vec<String>,
    },
    /// The pane went to sleep (`Pane.sleeping`). A live agent in it was
    /// stopped and recorded with `AgentExited` just before.
    PaneSlept {
        pane_id: PaneId,
        sleep: PaneSleep,
    },
    /// A sleeping pane was relaunched (`AgentSpawned` into the same pane
    /// just before). `fresh`: a new conversation, not the resumed one.
    PaneWoken {
        pane_id: PaneId,
        at: String,
        #[serde(default)]
        fresh: bool,
    },
    /// An agent pane gave way to `by`, a newer pane of the same role (an
    /// orchestrator launched because this one could not be woken): it is
    /// closed like `PaneClosed`, so no restart or message revives it beside
    /// its replacement. Messages queued for it moved to `by` just before.
    PaneReplaced {
        pane_id: PaneId,
        by: PaneId,
        at: String,
    },
    /// A sleeping pane could not be woken: it stays asleep with
    /// `cannot_resume` set to `reason`.
    PaneWakeFailed {
        pane_id: PaneId,
        reason: String,
        at: String,
    },
    /// The daemon answered Claude Code's folder trust prompt in `pane_id`
    /// with "Yes, I trust this folder" (`Pane.trust_accepted`).
    ClaudeTrustAccepted {
        pane_id: PaneId,
        agent_id: AgentId,
        folder: String,
        at: String,
    },
    /// `pane_id`'s agent hit a Claude usage limit (`Some`), or it reset or
    /// the pane worked again (`None`): `Pane.usage_limit`.
    PaneUsageLimitChanged {
        pane_id: PaneId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<UsageLimit>,
    },
    /// A move of `pane_id`'s conversation to another Claude account was
    /// asked for and waits for a safe point (`Some`), or was called off
    /// (`None`): `Pane.account_move`.
    PaneAccountMoveChanged {
        pane_id: PaneId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pending: Option<PaneAccountMove>,
    },
    /// `pane_id`'s Claude conversation moved from account `from` to `to`:
    /// its agent was relaunched just before (`AgentSpawned`) as session
    /// `to_session` in `to`'s folder, forked from `from_session`'s
    /// transcript, which stays untouched in `from`'s folder. Clears
    /// `Pane.account_move`.
    PaneAccountMoved {
        pane_id: PaneId,
        from: ClaudeAccountRef,
        to: ClaudeAccountRef,
        from_session: String,
        to_session: String,
        at: String,
    },
    /// A message waits for `pane_id` (`OrchestrationMessage.queued_for`).
    MessageQueued {
        message_id: String,
        pane_id: PaneId,
    },
    /// A queued message was typed into its pane's agent.
    MessageDelivered {
        message_id: String,
        pane_id: PaneId,
        agent_id: AgentId,
        at: String,
    },
    /// A queued message is given up on, never typed: the user discarded
    /// what waited for a pane that is not woken for it (`AttentionDismiss`
    /// of its `messages-waiting` item), or its recipient finished (`reason`
    /// set, `OrchestrationMessage.undeliverable`). It is no longer queued.
    MessageDiscarded {
        message_id: String,
        pane_id: PaneId,
        at: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    ArtifactAttached {
        artifact: Artifact,
    },
    /// A session run was created (`run.kind` is session); its worktree, if
    /// any, exists and is recorded in `run.branches`.
    SessionCreated {
        run: Run,
    },
    /// A worktree-mode session landed into `base_branch` (see `RunLanded`)
    /// and its worktree was removed.
    SessionLanded {
        run_id: RunId,
        branch: String,
        base_branch: String,
        at: String,
    },
    /// A session was discarded: panes closed, worktree and branch removed.
    SessionDiscarded {
        run_id: RunId,
        at: String,
    },
    /// A session became a plan in place (`SessionPromote`): the run is now
    /// `kind: plan` titled `title`, its session record `promoted`. The pane
    /// `orchestrator_pane`, if any, is retitled `pane_title` so it is that
    /// plan's orchestrator. `commit` is the commit that saved the session
    /// worktree's uncommitted work onto the session branch, if there was any.
    SessionPromoted {
        run_id: RunId,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        orchestrator_pane: Option<PaneId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pane_title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commit: Option<String>,
        at: String,
    },
    /// `RemoteSetSettings`.
    RemoteSettingsChanged {
        settings: RemoteSettings,
    },
    /// A phone exchanged a pairing code for a device token.
    RemoteDevicePaired {
        device: RemoteDevice,
    },
    RemoteDeviceChanged {
        device_id: String,
        allow_terminal_input: bool,
    },
    RemoteDeviceRevoked {
        device_id: String,
        at: String,
    },
    /// Audit of one write a remote device asked for: `command` is its kind.
    /// `allowed: false` = refused by the device's scope; `error` = why it
    /// was refused or failed.
    RemoteWrite {
        device_id: String,
        command: String,
        allowed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trace_id: Option<String>,
        at: String,
    },
    /// A check started (`Check`, status running).
    CheckStarted {
        check: Check,
    },
    /// A check ended: pass, fail, timeout, cancelled, or interrupted by a
    /// daemon restart.
    CheckFinished {
        #[serde(flatten)]
        finish: CheckFinish,
    },
    /// A role was created (ADR-008): the daemon's Coordinator or a user's
    /// role. Its `state` is always `None` here.
    RoleCreated {
        role: Role,
    },
    /// A role's definition changed (name, charter, subscriptions, batching,
    /// model, budgets); `role` is the whole new definition, `state` `None`.
    /// The role's state stays as saved.
    RoleEdited {
        role: Role,
    },
    /// A new version of a role's state file was saved (validated: structure,
    /// size cap, secret scan, Decisions append-only) or an older one
    /// restored (`reverted_from`).
    RoleStateSaved {
        workspace_id: String,
        role_id: String,
        version: u32,
        body: String,
        by: String,
        at: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reverted_from: Option<u32>,
    },
    /// Decisions moved out of a role's state file at a wake, once its live
    /// Decisions passed `ROLE_DECISIONS_LIVE_MAX` (ADR-008 amendment of
    /// 2026-11-21): append-only, so nothing is dropped. The state version
    /// saved with it keeps a line counting them.
    RoleDecisionsArchived {
        #[serde(default)]
        workspace_id: String,
        #[serde(default)]
        role_id: String,
        /// Each decision's lines joined by `\n`, oldest first.
        #[serde(default)]
        lines: Vec<String>,
        #[serde(default)]
        at: String,
    },
    /// A role woke into a fresh conversation (ADR-008 section 4).
    RoleWoke {
        workspace_id: String,
        role_id: String,
        wake: RoleWake,
    },
    /// `base_branch` of `repo` was pushed to `origin`, from `from` (empty:
    /// the remote had no such branch) to `to`, on the user's approval of a
    /// release brief (`by`: "user" or the device). `plans` landed in it.
    ///
    /// A release by SHA (`ReleasePushSha`) pushed to `target_branch` (the
    /// repo's release branch); `None` is the base branch itself. `brief_id`
    /// is the release brief whose Push ran it.
    ReleasePushed {
        #[serde(default)]
        workspace_id: String,
        repo: String,
        #[serde(default)]
        base_branch: String,
        from: String,
        to: String,
        #[serde(default)]
        plans: Vec<RunId>,
        by: String,
        #[serde(default)]
        at: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_branch: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        brief_id: Option<String>,
    },
    /// A release went through for `record.repo`: its push and every step
    /// after it passed (`ReleaseRecord`). Read by kind
    /// (`Journal::release_records`).
    ReleaseRecorded {
        record: ReleaseRecord,
    },
    /// A named production command ran (`sambl prod check run`, or a
    /// release's pre-push, deploy or post-push step). Its output is only in
    /// `log`, a file under the data folder (read by kind:
    /// `Journal::prod_runs`).
    ProdCommandRan {
        workspace_id: String,
        name: String,
        command: String,
        when: ProdWhen,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<String>,
        by: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        brief_id: Option<String>,
        at: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        duration_ms: u64,
        log: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// A rule, priority, promise or decision of the user, recorded from a
    /// brief answer or by `sambl decision record` (read by kind:
    /// `Journal::decisions`).
    DecisionRecorded {
        #[serde(default)]
        decision: RecordedDecision,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SequencedEvent {
    pub seq: u64,
    pub event: Event,
}

// ---------------------------------------------------------------------------
// Commands: the only way to write. UI/CLI submit intents, daemon emits events.
// ---------------------------------------------------------------------------

/// Most panes one `SessionCreate` starts.
pub const SESSION_MAX_PANES: u8 = 4;

fn one_pane() -> u8 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Command {
    Snapshot,
    /// Read-only: a [`Snapshot`] without what makes a long-used journal's
    /// snapshot big: messages, artifacts and finished checks are empty
    /// (running checks stay), and briefs unless `briefs`. Runs, stages,
    /// attempts, settings, knowledge, roles and the rest are whole. What
    /// the CLI's verbs read; an older daemon refuses it, and the CLI then
    /// asks for the full `Snapshot`.
    SnapshotLean {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        briefs: bool,
    },
    WorktreeCreate {
        repo: String,
        path: String,
        branch: String,
    },
    WorktreeList {
        repo: String,
    },
    WorktreeMerge {
        repo: String,
        path: String,
        branch: String,
        into: String,
    },
    /// Verbatim PTY bytes when `raw`: no CRLF appended. UI raw keys/pastes set this.
    SessionSend {
        agent_id: AgentId,
        text: String,
        trace_id: String,
        #[serde(default)]
        raw: bool,
    },
    /// Read-only scrollback peek for reattach (UI reopen, CLI tail).
    /// `after` is an absolute byte cursor; omitted requests the bounded replay.
    SessionTail {
        agent_id: AgentId,
        max_bytes: usize,
        #[serde(default)]
        after: Option<u64>,
    },
    /// Resize the live PTY to match the terminal viewport.
    SessionResize {
        agent_id: AgentId,
        cols: u16,
        rows: u16,
    },
    PlanAddStage {
        run_id: RunId,
        stage_kind: StageKind,
        title: String,
        #[serde(default)]
        spec: String,
        after: Option<StageId>,
        #[serde(default)]
        as_proposed: bool,
        #[serde(default)]
        parallel_group: Option<String>,
        /// Workspace repos the stage works in (multi-repo workspaces).
        #[serde(default)]
        repos: Vec<String>,
        /// Testing level; `None` = the plan's effective default. An agent's
        /// level must lie within the plan's min and max test level.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        test_level: Option<TestLevel>,
        /// One line on why this level.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        test_level_reason: Option<String>,
        /// Where the stage's worker runs; `None` = on this PC.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        runs_on: Option<RunsOn>,
        /// The repo a multi-repo cloud stage starts in (`Stage::cloud_primary`);
        /// `None` = the first of its repos.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cloud_primary: Option<String>,
        /// Why the stage runs on this PC: needed for a local stage in a
        /// workspace that runs steps in the cloud by default.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        local_reason: Option<String>,
        /// The agent issuing the command; `None` = the user.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<AgentId>,
    },
    /// Edit queued or blocked plan content; omitted fields remain unchanged.
    PlanEditStage {
        run_id: RunId,
        stage_id: StageId,
        #[serde(default)]
        stage_kind: Option<StageKind>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        spec: Option<String>,
        #[serde(default)]
        parallel_group: Option<String>,
        /// Replaces the stage's repos; an empty list clears them.
        #[serde(default)]
        repos: Option<Vec<String>>,
        /// New testing level; `None` leaves it. Held to the plan's range
        /// when an agent sets it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        test_level: Option<TestLevel>,
        /// Back to the plan's effective default (with `test_level` unset).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        clear_test_level: bool,
        /// New reason; `None` leaves it, `""` clears it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        test_level_reason: Option<String>,
        /// Where the stage's worker runs from now on; `None` leaves it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        runs_on: Option<RunsOn>,
        /// New `Stage::cloud_primary`; `None` leaves it, `""` clears it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cloud_primary: Option<String>,
        /// New `Stage::local_reason`; `None` leaves it, `""` clears it.
        /// Needed with `runs_on` local in a workspace that runs steps in
        /// the cloud by default.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        local_reason: Option<String>,
        /// The agent issuing the command; `None` = the user.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<AgentId>,
    },
    /// Report execution progress. The only writer of `StageUpdated` —
    /// agents and the UI report here; nothing patches the journal directly.
    PlanUpdateStage {
        run_id: RunId,
        stage_id: StageId,
        status: StageStatus,
        progress: f32,
        done_items: u32,
        total_items: u32,
    },
    /// Append a durable message to the run's coordinator inbox. `to` may
    /// also be `role:<slug>` or `coordinator` (a role of the run's
    /// workspace); a recipient nobody owns goes to the Coordinator.
    MessageSend {
        run_id: RunId,
        from: String,
        to: String,
        message_type: String,
        subject: String,
        body: String,
        stage_id: Option<StageId>,
        attempt_id: Option<String>,
        /// Wake a role at once rather than at the end of its batch window.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        urgent: bool,
        /// The message this one passes on (`--forward`): one hop more.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        forward_of: Option<String>,
    },
    WorkerHeartbeat {
        run_id: RunId,
        attempt_id: String,
        agent_id: AgentId,
        heartbeat_at: String,
    },
    WorkerDone {
        run_id: RunId,
        attempt_id: String,
        agent_id: AgentId,
        outcome: AttemptStatus,
        summary: String,
        /// A short handover for the next steps, separate from the summary
        /// (at most `MAX_HANDOVER_CHARS`; longer is refused).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        handover: Option<String>,
    },
    /// An agent's CLI finished its turn and waits for the user (`sambl agent
    /// waiting`, called by the Stop and idle Notification hooks of
    /// Sambl-launched Claude Code sessions). `event` is "stop" or "idle";
    /// `message` is its last assistant message. Raises the agent's `waiting`
    /// attention item when its scope allows. The StopFailure hook sends
    /// "failure" (an API error ended the turn: a turn end without a reply)
    /// or "limit" (a usage limit, `limit`: the pane's `usage-limit` item).
    AgentWaiting {
        run_id: RunId,
        agent_id: AgentId,
        #[serde(default)]
        attempt_id: Option<String>,
        #[serde(default)]
        event: String,
        #[serde(default)]
        message: String,
        /// The conversation's size in tokens at the turn's end (the
        /// transcript's newest main-chain usage: input, cache and output
        /// tokens); `None` when the hook could not read it. What a
        /// keep-awake role pane's `refresh_tokens` is measured against.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_tokens: Option<u64>,
        /// `event` "limit": the usage limit the turn ended on.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<UsageLimit>,
        /// `event` "failure": the StopFailure's `error`
        /// (`authentication_failed`, `server_error`, ...).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Take `agent_id`'s pending knowledge digest (`sambl agent digest`,
    /// called by the UserPromptSubmit hook of Sambl-launched Claude Code
    /// sessions): `{"digest": "<one line>"}`, or `{"digest": null}` when no
    /// knowledge changed since it was last taken. Taking it marks it seen.
    AgentDigest {
        run_id: RunId,
        agent_id: AgentId,
    },
    /// A running worker asks for another workspace repo (`sambl worker repo
    /// add <rel>`): the daemon creates the repo's plan branch and worktree
    /// and a worker checkout in the attempt's mirror. Refused while the repo
    /// waits for a base branch (a `base-branch` attention item is raised);
    /// retry once it is chosen.
    WorkerRepoAdd {
        run_id: RunId,
        attempt_id: String,
        agent_id: AgentId,
        repo: String,
    },
    WorkerProgress {
        run_id: RunId,
        attempt_id: String,
        agent_id: AgentId,
        status: StageStatus,
        progress: f32,
        done_items: u32,
        total_items: u32,
    },
    /// Remove a stage that has not started or finished. Removing Sambl's
    /// Verify plan stage (it has not passed while it can be removed) skips
    /// the plan's final verification, as `RunLand::skip_verify` would: it
    /// needs `reason`, and only the user does it; from an agent (`by`,
    /// stamped from its CLI's agent header) it is refused and an approval
    /// brief asks the user.
    PlanRemoveStage {
        run_id: RunId,
        stage_id: StageId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// Reorder a queued or blocked stage within its plan. Give exactly one
    /// of `to` (index in the pipeline once the stage is taken out), `after`
    /// or `before` (another stage of the same plan). Running and finished
    /// stages cannot move.
    PlanMoveStage {
        run_id: RunId,
        stage_id: StageId,
        #[serde(default)]
        to: Option<usize>,
        #[serde(default)]
        after: Option<StageId>,
        #[serde(default)]
        before: Option<StageId>,
    },
    PlanAcceptProposed {
        run_id: RunId,
        stage_id: StageId,
    },
    LeaseGrant {
        agent_id: AgentId,
        path: String,
    },
    LeaseRelease {
        agent_id: AgentId,
        path: String,
    },
    /// Dismiss an informational attention item. Only `daemon-restarted`,
    /// `memory-limit` and `over-budget` items can be dismissed, and
    /// `messages-waiting`, which discards the messages it counts
    /// (`MessageDiscarded`); the others clear when their cause is resolved.
    AttentionDismiss {
        id: String,
    },
    AgentSpawn {
        run_id: RunId,
        pane_id: PaneId,
        profile: AgentProfile,
    },
    AgentKill {
        agent_id: AgentId,
    },
    /// Type the stall nudge into a running attempt's worker again (the
    /// `worker-stalled` item's "Nudge again"). Its stall state stays until
    /// the worker makes progress.
    AttemptNudge {
        attempt_id: String,
    },
    /// Type what is held for an agent's pane although its screen does not
    /// show the input box Sambl recognises (an `input-held` item with
    /// `type_anyway`): each held text is typed with its submit key and, for
    /// Claude Code, the confirming one, until nothing waits for the pane.
    /// Never while a dialog, the trust prompt or typed text is on screen.
    InputTypeAnyway {
        agent_id: AgentId,
    },
    /// Stop a running attempt's worker and start its stage again in a new
    /// attempt (the `worker-stalled` item's "Restart attempt"). The old
    /// attempt is cancelled, not failed, so it uses up no retry, and the new
    /// worker is told to continue from its kept checkout. A paused plan
    /// leaves the stage queued.
    AttemptRestart {
        attempt_id: String,
    },
    /// Close a pane: kills the bound agent if any and drops the pane row.
    PaneClose {
        pane_id: PaneId,
    },
    /// Put a live pane to sleep: stop its process, keep the pane, its role,
    /// run and native session, and save its last screen. Refused for the
    /// worker of a running attempt.
    PaneSleep {
        pane_id: PaneId,
    },
    /// Wake a sleeping pane: relaunch its agent with the native resume argv
    /// into the same pane, then type in the messages queued for it. Refused
    /// when there is no conversation to resume, unless `fresh`, which starts
    /// a new conversation in the pane instead.
    PaneWake {
        pane_id: PaneId,
        #[serde(default)]
        fresh: bool,
    },
    /// Move a Claude pane's conversation to another account: relaunch it
    /// there as a new session forked from its transcript, which stays in
    /// the old account's folder. An idle pane moves now, a busy one when
    /// its turn ends, a sleeping one at its wake (`Pane.account_move`).
    /// Refused for an account that is not set up and signed in, a role
    /// pane and a pane with no conversation yet; its own account calls off
    /// a waiting move.
    PaneMoveAccount {
        pane_id: PaneId,
        account_id: String,
    },
    /// Wake, once, the panes that were awake when the daemon last stopped
    /// and still sleep from that restart (`Snapshot::previous_panes`),
    /// whatever `after_restart` says. Panes of archived and paused plans
    /// stay asleep. Wakes are paced like every queued wake.
    PanesWakePrevious,
    /// Attach a produced file/report/URL to a run (screenshots, logs).
    RunAttachArtifact {
        run_id: RunId,
        label: String,
        uri: String,
        artifact_kind: String,
    },
    /// Mint a run bound to a workspace folder. Title = name.
    /// `base_branches` become the workspace's base branches
    /// (`WorkspaceSettingsChanged`) when the run starts a new workspace; an
    /// existing workspace's settings are left unchanged. They are validated
    /// like `WorkspaceSetBaseBranch` (`create_local` included) either way,
    /// and an invalid one rejects the whole create.
    ///
    /// `parent` makes the run a subplan (same workspace; `root` may be empty
    /// to take the parent's). `waits` are sibling plans it waits for. The
    /// family is validated (depth, cycles, siblings) before anything is
    /// appended.
    ///
    /// `workspace_name` becomes the workspace's display name, like
    /// `WorkspaceRename`, only when the run starts a new workspace; an
    /// existing workspace is never renamed. It is trimmed and limited to
    /// [`WORKSPACE_NAME_MAX`] characters either way; empty means none.
    ///
    /// `testing` becomes the plan's testing layer (`PlanSettings::testing`),
    /// validated like `RunSetSettings`; a [`PlanPreset`] writes it (unset =
    /// follow the workspace and Settings).
    RunCreate {
        name: String,
        root: String,
        #[serde(default)]
        base_branches: Vec<RepoBase>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<RunId>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        waits: Vec<PlanWaitSpec>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_name: Option<String>,
        #[serde(default, skip_serializing_if = "TestingSettings::is_unset")]
        testing: TestingSettings,
        /// The issuing agent (`$SAMBL_AGENT_ID`); unset = the user. A role's
        /// plan is a proposal (`PlanOwnership::proposed_by`) and may not be
        /// a subplan of another plan.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// Copy a plan in its current state into a new plan that goes on
    /// separately; the source does not change. The fork gets the source's
    /// root, bases, settings, notes, waits and parent, its stages with new
    /// IDs (done stays done; running, failed and queued become queued;
    /// proposed stays proposed; only done ones when `include_unfinished` is
    /// false; never the auto-added Verify plan stage), and a plan branch per
    /// repo at the source plan branch tip. It starts paused. Sessions and
    /// archived plans are refused. `title` defaults to "<source title>
    /// (fork)"; `by` is the issuing agent, unset = the user.
    RunFork {
        run_id: RunId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default = "default_true")]
        include_unfinished: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// Edit a plan itself (stages have `PlanEditStage`). `None` leaves a
    /// field unchanged; `parent: Some("")` makes the plan top-level and
    /// `waits: Some([])` clears its waits. The final state is validated as a
    /// whole, so one edit can move a plan and drop its waits together.
    /// Kept waits keep their release; new ones start unreleased.
    RunEdit {
        run_id: RunId,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        parent: Option<String>,
        #[serde(default)]
        waits: Option<Vec<PlanWaitSpec>>,
        /// The issuing agent (`$SAMBL_AGENT_ID`); unset = the user. A role
        /// changes waits and parent only of plans it owns.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// Read-only: the branches a plan could be based on (`BranchListing`),
    /// per repo of a folder (usable before any workspace exists), a
    /// workspace or a run. Give exactly one. Never fetches.
    RepoBranches {
        #[serde(default)]
        root: Option<String>,
        #[serde(default)]
        workspace_id: Option<String>,
        #[serde(default)]
        run_id: Option<RunId>,
    },
    /// Start a plan (`sambl plan start`): launch its orchestrator unless
    /// one is live (a sleeping one is woken), so a plan with no stages yet
    /// plans them, tell it who started it and `request` (what to plan),
    /// and start its runnable stages. Refused for sessions and archived or
    /// paused plans. `by`: the issuing agent; unset means the user.
    RunStart {
        run_id: RunId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    RunSetArchived {
        run_id: RunId,
        archived: bool,
    },
    /// `RunSetArchived` for several plans at once (`sambl plan archive
    /// --run a,b,c`): each is archived (or restored) on its own, the work
    /// they share (stopping panes, releasing held merges, settling
    /// knowledge, the sweep) is done once. A plan that cannot be is
    /// refused alone; the result lists each ([`PlanArchiveResult`]).
    RunsSetArchived {
        run_ids: Vec<RunId>,
        archived: bool,
    },
    /// Pin a plan (`kept`) or take the pin off (`sambl plan keep --run <id>
    /// [--off]`, `Run::kept`). A kept plan is never listed by
    /// `PlanArchiveSuggestions`, and the daemon's own cleanup skips it.
    RunSetKept {
        run_id: RunId,
        kept: bool,
    },
    /// Read-only: plans worth archiving ([`ArchiveSuggestions`]) of
    /// `workspace_id` (every workspace when unset): not archived, done,
    /// landed, released where the workspace has a release train, not kept,
    /// and no user contact for `days` days (default: each workspace's
    /// `WorkspaceSettings::archive_suggest_after_days`). Never archives.
    PlanArchiveSuggestions {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        days: Option<u32>,
    },
    /// `WorkspaceSettings::archive_suggest_after_days`; `None` resets it to
    /// [`DEFAULT_ARCHIVE_SUGGEST_AFTER_DAYS`]. Emits
    /// `WorkspaceSettingsChanged`.
    WorkspaceSetArchiveSuggest {
        workspace_id: String,
        #[serde(default)]
        days: Option<u32>,
    },
    WorkspaceSetArchived {
        workspace_id: String,
        archived: bool,
    },
    RunSetSettings {
        run_id: RunId,
        settings: PlanSettings,
    },
    /// Replace a plan's notes (`notes` empty clears them). `by` is the
    /// issuing agent (`$SAMBL_AGENT_ID` on the CLI); unset = the user.
    /// Workers may not change them. Live workers and the orchestrator of the
    /// plan and of its subplans get one message with the new notes.
    RunSetNotes {
        run_id: RunId,
        notes: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// Replace the handover of a stage's latest finished attempt
    /// (`StageAttempt::handover`; `handover` empty clears it), so the plan's
    /// orchestrator can trim or correct it before the next stage starts.
    /// Workers are refused. Emits `AttemptHandoverSet`.
    PlanSetHandover {
        run_id: RunId,
        stage_id: StageId,
        handover: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// Suggest moving a plan's slider to the stop `to` (see
    /// `PlanSlider::stops`), with a one-line `reason`. Only an orchestrator
    /// of the plan or of its parent (`by`, `$SAMBL_AGENT_ID` on the CLI);
    /// workers and the user are refused. Replaces the plan's open suggestion
    /// for the same slider. Emits `RunSliderSuggested`.
    RunSuggestSlider {
        run_id: RunId,
        slider: PlanSlider,
        to: String,
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// Close the plan's open suggestion for `slider`: `apply` writes the
    /// stop's values into the plan settings first (the same change as
    /// `RunSetSettings`, with its notices), otherwise it is dismissed. The
    /// user only (`by` unset); agents are refused. Emits
    /// `RunSliderSuggestionClosed`.
    RunResolveSliderSuggestion {
        run_id: RunId,
        slider: PlanSlider,
        #[serde(default)]
        apply: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// Pause or resume a plan. A pause is gentle unless `stop_workers`:
    /// running attempts finish, nothing new starts. `stop_workers` also stops
    /// the plan's running workers (their attempts become cancelled and their
    /// stages return to queued). `by` defaults to "user".
    RunSetPaused {
        run_id: RunId,
        paused: bool,
        #[serde(default)]
        stop_workers: bool,
        #[serde(default)]
        by: Option<String>,
    },
    SettingsSet {
        settings: GlobalSettings,
    },
    /// Plan override of the base branch the plan's branch in `repo` ("" =
    /// the workspace's own repo) is created from. Without it the workspace
    /// setting applies, else the checked-out branch when that is safe (see
    /// docs/plan-branches.md). The branch must exist locally; one that exists
    /// only as `origin/<b>` is created from it when `create_local` is set.
    /// Nothing is fetched. When the repo's plan branch already exists, its
    /// recorded base switches too (what status, landing, Verify plan and
    /// new checkouts use); refused when the plan branch holds commits of
    /// its old base that the new one lacks, or the repo is not the plan's.
    RunSetBaseBranch {
        run_id: RunId,
        #[serde(default)]
        repo: String,
        base_branch: String,
        #[serde(default)]
        create_local: bool,
    },
    /// Workspace-wide base branch for `repo`, used by every plan of the
    /// workspace without its own override. Same rules as `RunSetBaseBranch`.
    WorkspaceSetBaseBranch {
        workspace_id: String,
        #[serde(default)]
        repo: String,
        base_branch: String,
        #[serde(default)]
        create_local: bool,
    },
    /// Rename a workspace: its display name only. `name` is trimmed, at most
    /// [`WORKSPACE_NAME_MAX`] characters; `""` restores the folder name.
    /// Duplicate names are allowed. Emits `WorkspaceSettingsChanged`.
    WorkspaceRename {
        workspace_id: String,
        name: String,
    },
    /// Create a role in `workspace_id` (ADR-008). `role_id` is `role:<slug>`
    /// or the bare slug; `coordinator` is the daemon's. Unset budgets, batch
    /// window and staleness take the defaults. The user's only: agents are
    /// refused (`by`).
    RoleCreate {
        workspace_id: String,
        role_id: String,
        name: String,
        charter: String,
        #[serde(default)]
        subscriptions: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        batch_minutes: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        budget_wakes: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        budget_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stale_after_days: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        idle_minutes: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<AgentId>,
    },
    /// Change a role's definition; absent fields keep their value, `model:
    /// null` restores the default model. The user's only (`by`).
    RoleEdit {
        workspace_id: String,
        role_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        charter: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subscriptions: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        batch_minutes: Option<u32>,
        #[serde(
            default,
            deserialize_with = "deserialize_patch",
            skip_serializing_if = "Option::is_none"
        )]
        model: Option<Option<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        budget_wakes: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        budget_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stale_after_days: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        idle_minutes: Option<u32>,
        /// Keep one live pane awake (`Role::keep_awake`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        keep_awake: Option<bool>,
        /// Local `HH:MM` of the daily refresh of a keep-awake pane.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        refresh_at: Option<String>,
        /// Turns of unknown size after which a keep-awake pane is
        /// refreshed (the backstop of `refresh_tokens`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        refresh_turns: Option<u32>,
        /// Conversation size in tokens at which a keep-awake pane is
        /// refreshed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        refresh_tokens: Option<u64>,
        /// The shared Claude Code memory folder: `auto`, `off` or an
        /// absolute path (`Role::memory_dir`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        memory_dir: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<AgentId>,
    },
    /// Save a role's state file: `body`, or (`None`) the file the daemon
    /// wrote for the role (`RoleInfo::state_file`), read back now. Validated
    /// (`RoleSaveResult`); an unchanged body journals nothing.
    RoleSave {
        workspace_id: String,
        role_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        body: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<AgentId>,
    },
    /// Restore version `version` of a role's state as a new version (the
    /// one way to drop Decisions). The user's only (`by`).
    RoleRevert {
        workspace_id: String,
        role_id: String,
        version: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<AgentId>,
    },
    /// The roles of `workspace_id` (`Vec<Role>`), the Coordinator first;
    /// creates the Coordinator when the workspace has none yet.
    RoleList {
        workspace_id: String,
    },
    /// One role (`RoleInfo`), with its log when `log` and every decision
    /// when `decisions`; creates the Coordinator when asked for it and
    /// missing.
    RoleShow {
        workspace_id: String,
        role_id: String,
        #[serde(default)]
        log: bool,
        /// Every decision, archived and live (`RoleInfo::decisions_*`).
        #[serde(default)]
        decisions: bool,
    },
    /// Every version of a role's state with its diff (`RoleStateHistory`).
    RoleStateHistory {
        workspace_id: String,
        role_id: String,
    },
    /// The release state of `workspace_id`'s repos (`Vec<RepoRelease>`),
    /// or of `repo` only: landed work on each base not on `origin` yet, what
    /// a push would trigger and the after-landing checks of that work. Read
    /// without network; `fetch` (the user's only) fetches `origin <base>`
    /// first.
    ReleaseStatus {
        workspace_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<String>,
        #[serde(default)]
        fetch: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// Raise a release brief for the user ("Release <repo>: push <base>
    /// <old>..<new>", Push / Not yet) for each repo of `workspace_id` (or
    /// `repo`) with landed work to push. From the Coordinator (`by` its
    /// pane's agent) or the user. Answers `{"briefs": [...], "seqs": [...]}`.
    ReleasePropose {
        workspace_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// Record a rule, priority, promise or decision the user made
    /// (`DecisionRecorded`) and send it to the Coordinator of the
    /// workspace of `run_id` (else `workspace_id`, else the issuer's plan)
    /// as a `user_decision` message. From any agent (`by`) or the user.
    /// Answers `{"id", "seqs", "message_id", "adds_to"}`, or
    /// `{"already": "dec-N"}` when the same record exists.
    DecisionRecord {
        decision_kind: DecisionKind,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quote: Option<String>,
        /// The `brief-…` or `message-…` it came from.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<RunId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// Read-only: recorded decisions (`Vec<RecordedDecision>`), oldest
    /// first, of `workspace_id` (every workspace when `None`) since `since`
    /// (epoch ms).
    DecisionList {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since: Option<String>,
    },
    /// Push `base_branch` of `repo` from `from` (`origin/<base>`, empty when
    /// the remote has none) to `to` (the local tip): the Push action of a
    /// release brief, carried out only as the user's answer to that open
    /// brief, never sent on its own. Refused (and the brief withdrawn) when
    /// either tip moved since the brief; never forced.
    ReleasePush {
        workspace_id: String,
        repo: String,
        base_branch: String,
        from: String,
        to: String,
    },
    /// Raise a release brief for the user that pushes pinned SHAs to the
    /// release branches of the workspace's production config, repos in its
    /// order, fast-forward only. From the Coordinator, a release plan's
    /// orchestrator (`by` their agents) or the user; workers are refused.
    /// Answers `{"briefs": [...], "seqs": [...]}`.
    ReleaseProposeSha {
        workspace_id: String,
        pins: Vec<ReleasePin>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// The Push action of a release brief by SHA, carried out only as the
    /// user's answer to that open brief, never sent on its own. Per repo in
    /// order: fetch, refuse unless a fast-forward, pre-push commands, push
    /// `<sha>:refs/heads/<release_branch>` (never forced), deploy commands,
    /// post-push commands; stops at the first failure.
    ReleasePushSha {
        workspace_id: String,
        steps: Vec<ReleaseShaStep>,
    },
    /// Set (or with an empty `release_branch` remove) a repo of the
    /// workspace's production config. The user's only (`by` unset).
    WorkspaceProdSet {
        workspace_id: String,
        #[serde(default)]
        repo: String,
        #[serde(default)]
        release_branch: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        order: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// Add (or replace, by name) a named production command. A command the
    /// lint reads as a write (`prod_write_findings`) needs
    /// `confirm_write`. The user's only (`by` unset).
    WorkspaceProdCheckAdd {
        workspace_id: String,
        name: String,
        command: String,
        when: ProdWhen,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_secs: Option<u32>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        confirm_write: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// Remove a named production command. The user's only (`by` unset).
    WorkspaceProdCheckRemove {
        workspace_id: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// Read-only: the production config and each command's last run
    /// (`ProdShow`).
    WorkspaceProdShow {
        workspace_id: String,
    },
    /// Run the named `read` command of the workspace's production config
    /// as a daemon job: time-limited, output to a log under the data
    /// folder, `ProdCommandRan` journaled. The user, the workspace's roles
    /// and orchestrators only; never a worker, never an ad-hoc command.
    /// Answers the run (`ProdRun`) and `output`, masked for secrets.
    ProdCheckRun {
        workspace_id: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// Read-only: the last release that went through of each repo of
    /// `workspace_id` (or `repo` only), `Vec<ReleaseRecord>` by repo.
    ReleaseLast {
        workspace_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<String>,
    },
    /// Read-only: production runs and pushes (`ProdLog`), of `workspace_id`
    /// or every workspace.
    ProdLog {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_id: Option<String>,
    },
    /// Make `role_id` the owner of top-level plan `run_id` (ADR-008 section
    /// 5); `coordinator` gives it back to the default owner. The user's
    /// (`by` unset) takes effect at once; a role claiming a plan for itself
    /// (`by` its pane's agent) raises an approval brief for the user.
    RoleClaimPlan {
        run_id: RunId,
        role_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// Propose workspace knowledge for the workspace of `run_id`: a new entry,
    /// a replacement of `target`, or (`retire`) its retirement. The daemon
    /// sets the author's role from `agent_id`. Refused proposals (limits,
    /// secrets, pending cap) are never journaled.
    KnowledgePropose {
        run_id: RunId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<AgentId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<KnowledgeId>,
        #[serde(default)]
        retire: bool,
        section: KnowledgeSection,
        title: String,
        #[serde(default)]
        body: String,
        #[serde(default)]
        paths: Vec<String>,
        #[serde(default)]
        repos: Vec<String>,
        /// Required for, and only for, section `risky-paths`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        risky: Option<RiskyPath>,
        /// Required for, and only for, section `test-commands`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        test_commands: Option<TestCommands>,
        reason: String,
        /// CLI verbs, setting keys and commands the entry depends on. A
        /// `setup`, `run` or `test` proposal needs a path or an anchor.
        #[serde(default, skip_serializing_if = "KnowledgeAnchors::is_empty")]
        anchors: KnowledgeAnchors,
        /// Plan scope: absent = a new entry is workspace-wide and a
        /// replacement keeps its target's scope; `null` = workspace-wide
        /// (widens a scoped target); a scope = only that plan and its
        /// subplans. Agents scope to their own plan or its ancestors.
        #[serde(
            default,
            deserialize_with = "deserialize_patch",
            skip_serializing_if = "Option::is_none"
        )]
        scope: Option<Option<KnowledgeScope>>,
    },
    /// Accept or reject a pending proposal. `by` = the resolving agent, `None`
    /// = the user. Orchestrators resolve proposals of their own plan and its
    /// subplans, except their own; workers never resolve.
    KnowledgeResolve {
        proposal_id: KnowledgeProposalId,
        accept: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<AgentId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        edit: Option<KnowledgeEdit>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// Direct write by the user: a new entry (`entry_id: None`), a rewrite, or
    /// (`retire`) a retirement. Refused for agents, which propose instead.
    KnowledgeWrite {
        workspace_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        entry_id: Option<KnowledgeId>,
        section: KnowledgeSection,
        #[serde(default)]
        title: String,
        #[serde(default)]
        body: String,
        #[serde(default)]
        paths: Vec<String>,
        #[serde(default)]
        repos: Vec<String>,
        /// Required for, and only for, section `risky-paths`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        risky: Option<RiskyPath>,
        /// Required for, and only for, section `test-commands`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        test_commands: Option<TestCommands>,
        #[serde(default)]
        retire: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<AgentId>,
        #[serde(default, skip_serializing_if = "KnowledgeAnchors::is_empty")]
        anchors: KnowledgeAnchors,
        /// Plan scope: absent = keep the entry's (a new entry is
        /// workspace-wide); `null` = workspace-wide; a scope = only that
        /// plan and its subplans.
        #[serde(
            default,
            deserialize_with = "deserialize_patch",
            skip_serializing_if = "Option::is_none"
        )]
        scope: Option<Option<KnowledgeScope>>,
    },
    /// Record a miss as a `risky-paths` knowledge proposal: a failure traced
    /// to `stage_id`, which ran at `level` (default: its newest attempt's),
    /// where `check` failed on `files`. Proposes `glob` (default: the files'
    /// common directory) at `min_level` (default: the level after `level`);
    /// the user accepts it like any proposal.
    KnowledgeProposeRiskyMiss {
        run_id: RunId,
        stage_id: StageId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        level: Option<TestLevel>,
        check: String,
        files: Vec<String>,
        /// Multi-repo workspaces: the repo the files are in.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        glob: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_level: Option<TestLevel>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<AgentId>,
    },
    /// The user answers an attempt's held merge (`risky-rerun` or
    /// `risky-ceiling` item): `accept_risk: false` sets the stage's level to
    /// the one its risky paths need and raises the attempt to it (a live
    /// worker is told) or reruns the stage at it; `accept_risk: true` lets
    /// the stage merge those paths at its level (a live worker is told to
    /// finish again; else the stage reruns).
    AttemptRiskyResolve {
        attempt_id: String,
        #[serde(default)]
        accept_risk: bool,
        /// The agent issuing it: refused, only the user answers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<AgentId>,
    },
    /// Confirm an entry still works (`verify`) or flag it stale
    /// (`stale_reason`). Content is unchanged. Allowed to anyone.
    KnowledgeMark {
        entry_id: KnowledgeId,
        #[serde(default)]
        verify: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stale_reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<AgentId>,
        /// With `verify`: what was run and seen. Required from agents for an
        /// entry in the re-verify group of an open knowledge review.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        evidence: Option<String>,
    },
    /// Read-only: knowledge entries (`kn-`, retired ones too) and proposals
    /// (`kp-`, resolved ones too) by id, from any caller:
    /// `{entries, proposals, missing}`. No events.
    KnowledgeShow {
        ids: Vec<String>,
    },
    /// Make entries scoped to a closed plan, or pending landing on one,
    /// workspace-wide (`retire`: retire them, or bring back the version they
    /// replaced, as the plan's close would have). The plan must be closed
    /// (every stage done, archived, landed or discarded). Allowed to the
    /// user, a role of the workspace and the orchestrator of that plan or a
    /// plan above it.
    KnowledgeRelease {
        entry_ids: Vec<KnowledgeId>,
        reason: String,
        #[serde(default)]
        retire: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<AgentId>,
    },
    /// Pin an entry (it goes in full into every brief, first) or unpin it.
    /// Content, version and dates are unchanged. The user only.
    KnowledgePin {
        entry_id: KnowledgeId,
        pinned: bool,
        /// The agent issuing it: refused, only the user pins.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<AgentId>,
    },
    /// The knowledge review of plan `run_id`: without flags it only answers
    /// with the review and its task text; `reopen` opens it again (or opens
    /// one for a landed plan that has none) and sends the task to the plan's
    /// orchestrator; `done` closes it with the outcomes recorded so far and
    /// the workarounds the plan made obsolete.
    KnowledgeReview {
        run_id: RunId,
        #[serde(default)]
        reopen: bool,
        #[serde(default)]
        done: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        obsolete: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<AgentId>,
    },
    /// Disk settings of a workspace. `None` fields are reset to the default
    /// (5 GiB reserve, worktrees in the daemon's default root). A new `worktree_root`
    /// applies to worktrees created from now on.
    WorkspaceSetDiskSettings {
        workspace_id: String,
        #[serde(default)]
        min_free_bytes: Option<u64>,
        #[serde(default)]
        worktree_root: Option<String>,
    },
    /// The setup command of `repo` ("" = a single-repo workspace's repo),
    /// run in every new worker checkout before its worker starts. An empty
    /// `command` removes it. `timeout_secs` `None` = 15 minutes.
    WorkspaceSetSetupCommand {
        workspace_id: String,
        #[serde(default)]
        repo: String,
        #[serde(default)]
        command: String,
        #[serde(default)]
        timeout_secs: Option<u32>,
    },
    /// Whether Claude Code's folder trust prompt is answered for panes of
    /// this workspace; `None` follows `GlobalSettings::auto_accept_claude_trust`.
    WorkspaceSetClaudeTrust {
        workspace_id: String,
        #[serde(default)]
        auto_accept: Option<bool>,
    },
    /// Whether Claude Code panes of this workspace get Sambl's usage
    /// statusLine; `None` follows `GlobalSettings::claude_usage_status_line`.
    WorkspaceSetClaudeUsageStatusLine {
        workspace_id: String,
        #[serde(default)]
        on: Option<bool>,
    },
    /// The Claude account (`ClaudeAccount::id`) this workspace's fresh
    /// Claude Code sessions and its roles start under; `None` follows
    /// `GlobalSettings::claude_default_account`. Refused for an account
    /// that is not registered and enabled. Emits `WorkspaceSettingsChanged`.
    WorkspaceSetClaudeAccount {
        workspace_id: String,
        #[serde(default)]
        account: Option<String>,
    },
    /// Replace the workspace layer of the testing chain; unset values follow
    /// the global settings. Refused unless `testing.validate()` passes.
    /// Emits `WorkspaceSettingsChanged`.
    WorkspaceSetTesting {
        workspace_id: String,
        #[serde(default)]
        testing: TestingSettings,
    },
    /// Replace where a new plan's sliders start in this workspace; `None`
    /// (or every slider unset) clears them. Writes nothing into plans.
    /// Emits `WorkspaceSettingsChanged`.
    WorkspaceSetPlanSliderDefaults {
        workspace_id: String,
        #[serde(default)]
        defaults: Option<PlanSliderDefaults>,
    },
    /// Set (or with `None` remove) the machine's remote check host
    /// (`GlobalSettings::check_host`). Emits `GlobalSettingsChanged`.
    SetCheckHost {
        #[serde(default)]
        host: Option<CheckHost>,
    },
    /// Set (or with `None` remove) a workspace's override of the check
    /// host: off, commands that stay here, setup commands for the box.
    /// Emits `WorkspaceSettingsChanged`.
    WorkspaceSetCheckHost {
        workspace_id: String,
        #[serde(default)]
        host: Option<WorkspaceCheckHost>,
    },
    /// Register a new Claude account (docs/investigations/
    /// 2026-12-multi-account.md, section 5): creates the folder
    /// `<home>\.claude-<id>` (an existing one is taken as it is), copies
    /// the default account's non-secret user files into a new empty one
    /// when `copy_settings` (settings.json without `env` and auth helpers,
    /// CLAUDE.md, skills, agents, commands, output styles, keybindings), and
    /// registers it disabled until its folder is onboarded and signed in.
    /// Raises the login brief for the user. `id` defaults to the label made
    /// a slug, else `account-<n>`. Emits `GlobalSettingsChanged`.
    ClaudeAccountAdd {
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        label: Option<String>,
        #[serde(default = "default_true")]
        copy_settings: bool,
    },
    /// Rename a Claude account, turn it on or off, or mark it cloud ready
    /// (`None` leaves a value as it is). Enabling a duplicate is refused;
    /// enabling one that is not set up enables it once it is. The default
    /// account stays enabled. `cloud_ready`: the user ran `/web-setup` on
    /// it, so cloud sessions may start on it
    /// ([`ClaudeAccount::cloud_ready`]). Emits `GlobalSettingsChanged`.
    ClaudeAccountEdit {
        account_id: String,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        enabled: Option<bool>,
        #[serde(default)]
        cloud_ready: Option<bool>,
    },
    /// Unregister a Claude account. Its folder, with its login and
    /// transcripts, stays where it is; panes recorded on it keep it. The
    /// default account cannot be removed. Emits `GlobalSettingsChanged`.
    ClaudeAccountRemove {
        account_id: String,
    },
    /// Open the account's setup terminal: a plain shell pane in `run_id`
    /// (default: the plan the account briefs go to) with
    /// `CLAUDE_CONFIG_DIR` set to its folder (none for the default account)
    /// and no `SAMBL_*` variables, where the user runs `claude` to onboard
    /// and sign in. No agent ever types into it. Its pane is
    /// [`claude_setup_pane_id`]; one still running is left as it is.
    ClaudeAccountSetup {
        account_id: String,
        #[serde(default)]
        run_id: Option<RunId>,
    },
    /// Turn cloud workers on or off for a workspace; `None` follows the
    /// machine's `GlobalSettings::cloud_workers`. Its push approval stays.
    /// Emits `WorkspaceSettingsChanged`.
    WorkspaceSetCloudWorkers {
        workspace_id: String,
        #[serde(default)]
        enabled: Option<bool>,
    },
    /// The user's yes to pushing `sambl/cloud/*` branches of `repo` to
    /// `origin` (no credentials): the Allow action of the push approval
    /// brief. Refused when sent directly; only the user's answer to that
    /// brief runs it. Emits `WorkspaceSettingsChanged`.
    CloudPushApprove {
        workspace_id: String,
        #[serde(default)]
        repo: String,
        origin: String,
        /// A multi-repo workspace's brief: every origin it lists (`origin`
        /// among them), approved together (`CloudPushApproval::origins`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        origins: Vec<String>,
        /// The workspace's allow list the brief showed
        /// (`CloudPushApproval::allow_paths`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        allow_paths: Vec<String>,
    },
    /// Ask the push approval brief again after a "Not now": the decline
    /// stops holding the workspace's cloud steps, and the next one raises
    /// the brief again. Never done on its own. Emits
    /// `WorkspaceSettingsChanged`.
    CloudPushAskAgain {
        workspace_id: String,
    },
    /// Replace the workspace's own extra secret paths
    /// (`WorkspaceCloudWorkers::deny_paths`) the cloud preflight refuses.
    /// Emits `WorkspaceSettingsChanged`.
    WorkspaceSetCloudDenyPaths {
        workspace_id: String,
        #[serde(default)]
        deny_paths: Vec<String>,
    },
    /// Replace the workspace's reviewed allow list
    /// (`WorkspaceCloudWorkers::allow_paths`): files under it pass the
    /// cloud preflight's secret-file rule. A change makes the push approval
    /// brief ask again. Emits `WorkspaceSettingsChanged`.
    WorkspaceSetCloudAllowPaths {
        workspace_id: String,
        #[serde(default)]
        allow_paths: Vec<String>,
    },
    /// Run a plan's final verification on this PC or the check host
    /// instead of as a cloud session (a workspace with
    /// `WorkspaceCloudWorkers::verify_in_cloud`): its Verify plan stage
    /// runs locally (as `StageRunLocally`, a running verify session
    /// stopped too), or its held after-landing check starts here. `reason`
    /// is required and recorded.
    PlanVerifyLocally {
        run_id: RunId,
        reason: String,
    },
    /// Run a cloud step locally: its `runs_on` becomes local, a cloud
    /// attempt that waits (held, over the cap, a usage limit) is cancelled
    /// and its cloud items cleared, and a step that failed is queued again.
    StageRunLocally {
        run_id: RunId,
        stage_id: StageId,
        /// Why it runs here (`Stage::local_reason`); `None` = the user's
        /// "Run locally" in the app, recorded as such.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Where new steps of a workspace run when their `plan add` names
    /// none, and the primary repo of new multi-repo cloud steps
    /// (`WorkspaceCloudWorkers::default_runs_on`, `default_cloud_primary`).
    /// `None` leaves a value, `""` clears the primary. Emits
    /// `WorkspaceSettingsChanged`. `verify_in_cloud`: whether Verify plan
    /// (and the after-landing check) runs as a cloud session
    /// (`WorkspaceCloudWorkers::verify_in_cloud`); `None` leaves it.
    /// `secret_checks_run`: where secret-needing checks run instead
    /// (`WorkspaceCloudWorkers::secret_checks_run`); `None` leaves it,
    /// `""` clears it.
    WorkspaceSetCloudDefaults {
        workspace_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default_runs_on: Option<RunsOn>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default_cloud_primary: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        verify_in_cloud: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        secret_checks_run: Option<String>,
    },
    /// Start a cloud attempt's session again after its start was held by a
    /// usage limit (`CloudAttempt::start_held`): the user's call, since
    /// each start may spend usage.
    CloudStartRetry {
        attempt_id: String,
    },
    /// Start a cloud step's session again after its start named none (the
    /// launcher timed out or ended quietly, or the daemon restarted while
    /// it ran): the user looked on claude.ai/code and found no session of
    /// it (`confirm_no_session`). Refused while its start or status branch
    /// names a session, or while a start is in progress.
    CloudRetryUnconfirmed {
        run_id: RunId,
        stage_id: StageId,
        #[serde(default)]
        confirm_no_session: bool,
    },
    /// Probe the check host now (`CheckHostProbe`). With
    /// `pin_fingerprint`, pin the key the host offers when its SHA256
    /// fingerprint is that one (emits `GlobalSettingsChanged`).
    CheckHostTest {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pin_fingerprint: Option<String>,
    },
    /// The check host's login key (`CheckHostKey`); `generate` makes
    /// Sambl's own key for it when it has none.
    CheckHostKey {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        generate: bool,
    },
    /// The check host's power (`CheckHostPower`): its state from the
    /// provider, or power it on or off now.
    CheckHostPower {
        #[serde(default)]
        action: PowerAction,
    },
    /// `CheckHostPower` as the Power on action of briefs from the time the
    /// host was a workspace setting; `workspace_id` is not read.
    WorkspaceCheckHostPower {
        workspace_id: String,
        #[serde(default)]
        action: PowerAction,
    },
    /// Remove entries the `stale-worktrees` item reports, by path. Unmerged
    /// commits stay on their branch; uncommitted changes are discarded.
    /// Paths the current report doesn't list are refused.
    WorktreePrune {
        paths: Vec<String>,
    },
    /// Read-only: the knowledge block a brief of `run_id` would get
    /// (`KnowledgeBlockPreview`): a worker of `stage_id` (its repos), or the
    /// plan's orchestrator. No events.
    KnowledgePreview {
        run_id: RunId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stage_id: Option<StageId>,
        #[serde(default)]
        audience: KnowledgeAudience,
    },
    /// Read-only: likely duplicates, dated, long, unlinked, stale and
    /// never-shown entries of a workspace's active knowledge
    /// (`KnowledgeLintReport`). No events.
    KnowledgeLint {
        workspace_id: String,
    },
    /// Read-only: a workspace's active entries `run_id` sees (none: the
    /// user's or a role's view, without plan-scoped entries and entries
    /// pending landing) that share a word with `words` in title, body or
    /// paths, best first: `{hits: [{id, section, title, first_line,
    /// score}], matched}`. `limit` defaults to 10. No events.
    KnowledgeSearch {
        workspace_id: String,
        words: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        section: Option<KnowledgeSection>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<RunId>,
    },
    /// Read-only: one message in full (`OrchestrationMessage`); an error
    /// for an unknown ID. No events.
    MessageShow {
        message_id: String,
    },
    /// Read-only: the messages of `run_id`, oldest first
    /// (`Vec<OrchestrationMessage>`), filtered by addressee, sender and
    /// stage, those after `since` (a message ID) only, at most the newest
    /// `limit`. No events.
    MessageList {
        run_id: RunId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stage_id: Option<StageId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    /// Read-only: what `RunLand` would do (`LandingPreview`). No events.
    RunLandPreview {
        run_id: RunId,
        /// Preview only these repos; `None` = every repo of the plan.
        #[serde(default)]
        repos: Option<Vec<String>>,
    },
    /// Read-only: the current tip of each of the run's plan (or session)
    /// branches, as `{"tips": [{"repo", "branch", "sha"}]}`; `sha` is null
    /// when it can't be read. Read from Git's ref files without running
    /// git, so it is cheap enough to poll: the UI refreshes a landing
    /// preview only once a tip moved.
    RunBranchTips {
        run_id: RunId,
    },
    /// Land the plan into its base branch, locally and without pushing:
    /// merge the base into the plan branch in the plan worktree, then
    /// fast-forward the base to the plan tip. `expect` carries the SHAs the
    /// preview showed; landing is refused when they changed, while the plan
    /// has in-flight attempts, or for any other preview blocking reason. A
    /// conflict changes nothing and raises attention.
    ///
    /// In a multi-repo plan every repo is validated first and no base moves
    /// if any fails. Repos then land one by one; one that fails midway
    /// leaves the plan partially landed, and landing again retries only the
    /// rest. `repos` lands a subset; `None` = every repo with commits to land.
    ///
    /// Landing is also refused while Sambl's Verify plan stage has not
    /// passed and while a stage is failed; `skip_verify` and `allow_failed`
    /// land past them, each with its reason, recorded on the landing
    /// (`PlanLanding::overrides`). Only the user skips Verify: from an
    /// agent (`by`, stamped from its CLI's agent header) it is refused and
    /// a brief asks the user.
    RunLand {
        run_id: RunId,
        #[serde(default)]
        repos: Option<Vec<String>>,
        #[serde(default)]
        expect: Vec<LandExpectation>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        skip_verify: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allow_failed: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// Start a plan-less session in the workspace folder `root` and spawn its
    /// first pane (`agent_cli`, or a terminal when `None`) with `SAMBL_RUN_ID`
    /// and `SAMBL_SESSION_ID`. Worktree mode (the default) forks
    /// `sambl/session-<id>` from the resolved base branch into a worktree of
    /// its own; main mode runs in the root checkout itself. `panes` (1 to
    /// [`SESSION_MAX_PANES`], default 1) starts that many panes of the same
    /// kind in the one session.
    SessionCreate {
        root: String,
        #[serde(default)]
        title: String,
        #[serde(default)]
        agent_cli: Option<AgentCli>,
        #[serde(default)]
        mode: SessionMode,
        #[serde(default = "one_pane")]
        panes: u8,
        /// Claude Code only: launch the session's panes with
        /// `--dangerously-skip-permissions` (`Some(true)`) or without it,
        /// kept as the session's plan-level override. `None` follows the
        /// global setting.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        claude_skip_permissions: Option<bool>,
        /// Claude Code only: the Claude account (`ClaudeAccount::id`) the
        /// session's panes start under, kept as the session's
        /// `PlanSettings::claude_account`. `None` follows the workspace's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        claude_account: Option<String>,
    },
    /// Land a worktree-mode session into its base branch the way `RunLand`
    /// lands a plan, at the tips as they are now, then close its panes, remove
    /// its worktree and archive it. A conflict changes nothing and raises the
    /// landing-conflict attention item.
    SessionLand {
        run_id: RunId,
    },
    /// End a session without landing: close its panes, remove its worktree
    /// and branch (uncommitted and unlanded work is lost) and archive it. A
    /// main-mode session's checkout is left as it is.
    SessionDiscard {
        run_id: RunId,
    },
    /// Turn an open session into a plan in place: the run becomes
    /// `kind: plan` (titled `title` when given), keeps its panes, and its
    /// agent pane becomes the plan orchestrator. A worktree session's
    /// uncommitted work is committed to the session branch first, which then
    /// serves as the plan branch: stages fork from it and landing targets the
    /// session's original base branch.
    SessionPromote {
        run_id: RunId,
        #[serde(default)]
        title: String,
    },
    /// Add an accepted implementor stage at the end of the plan that merges
    /// the base into the plan branch at the SHA of the last landing conflict
    /// in `repo` and resolves the conflicting files. Idempotent: while an
    /// unfinished resolution stage for that conflict exists, it is returned
    /// instead. The landing-conflict attention item links to the stage
    /// (`stage_id`). The response is `{ seqs, stage_id, created }`.
    RunAddResolutionStage {
        run_id: RunId,
        /// Repo of the conflict; `None` = the repo of the open conflict.
        #[serde(default)]
        repo: Option<String>,
    },
    /// Raise a brief from agent `from` (`sambl brief ask`). With
    /// `attempt_id` the attempt must be live and the agent's; its stage
    /// comes from it, and a blocking brief shows a running stage as Blocked
    /// until it resolves. `brief_kind: "question"` is `sambl worker ask`: it also
    /// messages the orchestrator and keeps the attempt's question attention
    /// item. The response is `{ seqs, brief_id }`.
    BriefCreate {
        run_id: RunId,
        from: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stage_id: Option<StageId>,
        /// `None`: a worker's brief goes to its plan's orchestrator, any
        /// other agent's to the user. Approvals, merges, deploys and
        /// migrations, credentials and logins, permission prompts and
        /// `needs_desk` briefs always go to the user (`brief_needs_user`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<BriefTarget>,
        #[serde(default)]
        urgency: BriefUrgency,
        title: String,
        #[serde(default)]
        blocks: Vec<BriefBlock>,
        /// `None`: choice when a choice block is given, else text when a
        /// text input is, else ack.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answer_spec: Option<BriefAnswerKind>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default_answer: Option<BriefAnswer>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_secs: Option<u64>,
        #[serde(default)]
        needs_desk: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        brief_kind: Option<String>,
        /// A Claude Code permission prompt (`sambl brief permission`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        permission: Option<BriefPermission>,
    },
    /// Answer an open brief. The first answer wins; any later one is
    /// refused with who answered. A projected attention brief runs the
    /// chosen action's command; a waiting agent's brief types the text into
    /// its session. `by` defaults to the user; an agent id in `by_id` that
    /// is its run's orchestrator answers as the orchestrator.
    BriefAnswer {
        brief_id: String,
        #[serde(default)]
        answer: BriefAnswer,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<BriefResponder>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by_id: Option<String>,
    },
    BriefWithdraw {
        brief_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Put an open brief away without answering it, on every device. An
    /// agent's brief takes its default answer (`answered_by:
    /// dismissed-default`) when it has one; otherwise the agent is told it
    /// was dismissed (`dismissed_prompt`) and its stage is unblocked. A
    /// permission brief leaves the prompt to the terminal. Daemon briefs and
    /// items: land is "Not yet", a done report "OK", proposal lists and
    /// attention items stay hidden until they change, a waiting agent's
    /// item until its next turn end. `by` defaults to the user.
    BriefDismiss {
        brief_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<BriefResponder>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by_id: Option<String>,
    },
    /// Reopen a dismissed brief. Refused once its asker is gone (the
    /// attempt ended, the agent's pane closed) and for permission prompts.
    BriefRestore {
        brief_id: String,
    },
    /// Hand an orchestrator brief to the user.
    BriefEscalate {
        brief_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// "Wait until I'm at my desk": mark an open journaled brief as best
    /// answered at a desk (or clear the mark). It stays open.
    BriefSetNeedsDesk {
        brief_id: String,
        #[serde(default = "default_true")]
        needs_desk: bool,
    },
    /// Read: the brief, once it is no longer open or after `timeout_ms`
    /// (at most 30 s per call; the pipe transport answers at once). While
    /// a CLI keeps calling this, an answer is left to it instead of being
    /// typed into the asker's session. The response is the `Brief`.
    BriefWait {
        brief_id: String,
        #[serde(default)]
        timeout_ms: u64,
    },
    /// Replace the remote listener settings. The listener follows within a
    /// second, and after daemon restarts. Refused to remote devices.
    RemoteSetSettings {
        settings: RemoteSettings,
    },
    /// Read-only: `RemoteStatusInfo`. Refused to remote devices.
    RemoteStatus,
    /// Mint a one-time pairing code (5 minutes; replaces any earlier code)
    /// for a phone to exchange at `POST /pair` on the remote listener.
    /// Answers `RemotePairing`. Refused to remote devices.
    RemotePairStart,
    /// Read-only: Tailscale on this computer as phone access needs it, and
    /// whether a phone can reach the public URL. Runs the Tailscale CLI
    /// (`status --json`, `serve status --json`); answers `TailscaleReport`.
    /// Refused to remote devices.
    RemoteTailscale,
    /// Put `tailscale serve` (HTTPS on 443) in front of the remote listener,
    /// set the public URL to this machine's MagicDNS name and turn remote
    /// access on. A different serve config on port 443 is replaced only
    /// with `replace`. Answers `TailscaleReport` (what is missing, a
    /// conflict, or the commands' output on failure). Refused to remote
    /// devices.
    RemoteSetupTailscale {
        #[serde(default)]
        replace: bool,
    },
    /// Fetch `<public url>/remote/whoami` without a token: a 401 proves the
    /// proxy reaches the remote listener. Answers `RemoteCheckResult`.
    /// Refused to remote devices.
    RemoteCheck,
    /// A paired device's "Allow terminal input". Refused to remote devices.
    RemoteDeviceSet {
        device_id: String,
        allow_terminal_input: bool,
    },
    /// Revoke a paired device: its token stops working at once, open
    /// streams included. Refused to remote devices.
    RemoteDeviceRevoke {
        device_id: String,
    },
    /// Phone push (docs/remote-access.md): store (`Some`) or drop (`None`)
    /// a device's Web Push subscription. Over the remote listener
    /// `device_id` is always the calling device; the computer names one.
    PushSubscribe {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subscription: Option<PushSubscription>,
        /// The phone's `Date.getTimezoneOffset()`: quiet hours are its local
        /// time.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tz_offset_minutes: Option<i32>,
    },
    /// A device's notifications on or off (its subscription stays).
    PushSetEnabled {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device_id: Option<String>,
        enabled: bool,
    },
    /// The app is in the foreground on the device (sent while visible, at
    /// least every minute) or went to the background: no push while it is
    /// in front. Memory only.
    PushPresence {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device_id: Option<String>,
        foreground: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tz_offset_minutes: Option<i32>,
        /// The iOS app: the paired device of the Sambl web app on the same
        /// phone (handed over by the web app's "Open in the app" link).
        /// While this app is in front, that device counts as in front too,
        /// so the phone is not notified twice. Absent: no such link.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        web_device_id: Option<String>,
    },
    /// Send a test notification to the device now; answers once the push
    /// service took it, or with its error.
    PushTest {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device_id: Option<String>,
    },
    /// Start a check for a worker's attempt (`sambl check run`): its level's
    /// test commands from the workspace's test-commands knowledge (the
    /// attempt's level when `level` is `None`), the final verification's
    /// with `final_verification`, or `commands` as given, one after another
    /// in the attempt's checkout. A check of the attempt already running
    /// with the same commands is returned instead of starting another. The
    /// response is `{ seqs, check_id, attached }`.
    CheckStart {
        run_id: RunId,
        attempt_id: String,
        agent_id: AgentId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        level: Option<TestLevel>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        final_verification: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        commands: Vec<String>,
        /// Lower the time limit (seconds); never above the budget's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_secs: Option<u64>,
        /// Where the commands run, when the workspace has a check host.
        #[serde(default, skip_serializing_if = "CheckWhere::is_auto")]
        place: CheckWhere,
        /// Own limits of each of `commands` (a command's own
        /// `[sambl ...]` annotation beats them); refused without `commands`.
        #[serde(default, skip_serializing_if = "CommandLimits::is_unset")]
        limits: CommandLimits,
        /// Run every command, even those an earlier pass stands for
        /// (`sambl check run --no-reuse`).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        no_reuse: bool,
    },
    /// Read-only: one check with its live progress (`{ check, progress }`,
    /// progress `null` once finished). `check_id` names it; else the newest
    /// check of `attempt_id`, else of `run_id`.
    CheckStatus {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        check_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<RunId>,
    },
    /// Read-only: a check's log from byte `after` (default: the last
    /// `max_bytes`, default 64 KiB). The response is `{ check_id, text,
    /// start, end, size, running }`.
    CheckLog {
        check_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_bytes: Option<u64>,
    },
    /// Read-only: every scratch folder of this daemon's panes and, with
    /// `temp`, the Sambl test folders under `%TEMP%` (`ScratchListing`).
    /// Sizes are what the maintenance thread last measured (`None` = not
    /// yet); `removable` says whether the janitor removes it now.
    ScratchList {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        temp: bool,
    },
    /// Open a file or folder on the daemon's machine (a link clicked in the
    /// desktop UI). `path` is a `file://` URI, an absolute path (`\` or `/`)
    /// or a path relative to `base`; a trailing `:line[:col]` is dropped.
    /// It must exist. `reveal` shows it selected in its folder (Explorer);
    /// otherwise folders open in Explorer and files with a safe extension
    /// (documents, images, text, html) with their default app, while
    /// anything else (programs, scripts, shortcuts, ...) is only revealed,
    /// never run. The response is `{ path, action: "open" | "reveal", note? }`.
    /// Never from a remote device: it acts on the computer.
    PathOpen {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        reveal: bool,
    },
    /// Claude usage (`sambl usage`): the account's limit readings and the
    /// token spend per plan and pane in `window` (`five_hour`, the default;
    /// `seven_day`; `plan` = everything kept). Read-only; the answer is a
    /// [`UsageReport`].
    Usage {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window: Option<String>,
    },
    /// Stop a running check (its process tree is killed; `cancelled`).
    CheckCancel {
        check_id: String,
        /// Agent id; `None` = the user.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// Run a finished check again the way it first ran: a Verify plan
    /// stage's checks through a retry of the stage (merge included; with
    /// `full`, no repo skipped as unchanged), an
    /// after-landing check on the landed base. A worker's own check runs
    /// again with `sambl check run`.
    CheckRerun {
        check_id: String,
        /// A Verify plan check: run every command, none skipped for an
        /// unchanged repo, until a full run passes.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        full: bool,
    },
    /// The user's answer to an `after-landing-check` item: add a proposed
    /// stage that fixes the failure to the landed plan (land it again once
    /// done) or to a new plan in the same workspace. The response is
    /// `{ seqs, run_id, stage_id }`.
    CheckProposeFix {
        check_id: String,
        target: FixTarget,
    },
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Artifact {
    pub id: ArtifactId,
    pub run_id: RunId,
    /// Human label ("parity screenshot", "verify log").
    pub label: String,
    /// Namespaced location: `file://`, `artifact://`, `pr://`, `http(s)://`.
    pub uri: String,
    /// Producer-defined kind ("screenshot", "log", "report", …).
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Snapshot {
    pub cursor: u64,
    pub runs: Vec<Run>,
    pub workspaces: Vec<Workspace>,
    pub stages: Vec<Stage>,
    pub agents: Vec<Agent>,
    pub panes: Vec<Pane>,
    pub attention: Vec<AttentionItem>,
    pub artifacts: Vec<Artifact>,
    pub attempts: Vec<StageAttempt>,
    pub messages: Vec<OrchestrationMessage>,
    /// Missing in snapshots from older daemons: defaults apply.
    #[serde(default)]
    pub settings: GlobalSettings,
    #[serde(default)]
    pub workspace_settings: Vec<WorkspaceSettings>,
    /// Workspace knowledge entries, active and retired.
    #[serde(default)]
    pub knowledge: Vec<KnowledgeEntry>,
    /// Pending knowledge proposals only.
    #[serde(default)]
    pub knowledge_proposals: Vec<KnowledgeProposal>,
    /// Journaled briefs, then the daemon's attention items seen as briefs
    /// (`source: attention`, see [`attention_briefs`]).
    #[serde(default)]
    pub briefs: Vec<Brief>,
    /// The latest knowledge review of each plan that has one.
    #[serde(default)]
    pub knowledge_reviews: Vec<KnowledgeReview>,
    /// Checks the daemon ran or runs, oldest first. A recent snapshot keeps
    /// the running ones and the newest `RECENT_CHECKS_PER_RUN` per plan.
    #[serde(default)]
    pub checks: Vec<Check>,
    /// Every workspace's roles (ADR-008), each with its latest state only;
    /// older versions come from `RoleStateHistory`.
    #[serde(default)]
    pub roles: Vec<Role>,
    /// The release state of each workspace repo with landed work (ADR-008
    /// release train), computed off the daemon lock and cached per base
    /// tip; empty until first computed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub releases: Vec<RepoRelease>,
    /// Set on the default (recent) `GET /snapshot`: what it left out. Absent
    /// on a full snapshot (`GET /snapshot?full=1`, the CLI, the RPC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omitted: Option<SnapshotOmitted>,
    /// Why queued stages have not started, one entry per waiting stage of a
    /// plan. Computed by the daemon when it serves a snapshot (the CLI's
    /// journal-only `sambl snapshot` has none), so every client shows the
    /// same reason.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stage_waits: Vec<StageWait>,
    /// The machine's memory and the caps panes get now; absent from older
    /// daemons and where the platform reports no memory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<MemoryLimits>,
    /// The panes that were awake when the daemon last stopped (crash or
    /// clean quit). Computed by the daemon when it serves a snapshot; absent
    /// before the first restart that recorded them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_panes: Option<PreviousPanes>,
    /// Claude usage limits and each plan's share of the 5-hour window's
    /// tokens, computed by the daemon when it serves a snapshot; absent
    /// before its first reading (`Command::Usage` has the full report).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<UsageSnapshot>,
    /// The registered Claude accounts with their observed state, computed
    /// by the daemon when it serves a snapshot (the CLI's journal-only
    /// `sambl snapshot` has none).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub claude_accounts: Vec<ClaudeAccountStatus>,
}

/// The panes awake when the daemon last stopped, kept until the next
/// restart (`Command::PanesWakePrevious`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PreviousPanes {
    /// When this daemon started (epoch ms).
    pub restarted_at: String,
    /// Every pane that had no sleeping state when the daemon stopped.
    pub awake: Vec<PaneId>,
    /// Those `PanesWakePrevious` would wake now: still asleep since the
    /// restart, not queued to wake already, able to resume, and not of an
    /// archived plan, nor of a paused one unless it runs a worker. Empty
    /// once it was used.
    pub asleep: Vec<PaneId>,
    /// When `PanesWakePrevious` was used (epoch ms): it wakes them once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub woken_at: Option<String>,
}

/// A queued stage that is not starting, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StageWait {
    pub run_id: RunId,
    pub stage_id: StageId,
    /// What it waits for, e.g. "plan paused (resume with sambl plan resume
    /// --run run-3)", with the command that resolves it when there is one.
    pub wait_reason: String,
}

/// Memory caps in effect (docs/daemon-ops.md, "Pane memory limit"), in
/// bytes; 0 = no cap.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MemoryLimits {
    pub total_ram: u64,
    /// Most the machine can commit: RAM plus page files.
    pub commit_limit: u64,
    /// Cap of an orchestrator or session pane, from Settings.
    pub pane_limit: u64,
    /// Cap of a worker pane and of its checks and setup commands.
    pub worker_limit: u64,
    /// Budget of every pane, check and setup command together.
    pub budget: u64,
    /// What each cap is when its setting is unset ("Automatic").
    pub default_pane_limit: u64,
    pub default_worker_limit: u64,
    pub default_budget: u64,
    /// Free commit agents never take (`GlobalSettings::commit_floor_mb`, in
    /// effect): the daemon floor.
    #[serde(default)]
    pub commit_floor: u64,
    /// Free commit above the daemon floor heavy work leaves to the agents
    /// (`GlobalSettings::agent_commit_reserve_mb`, in effect).
    #[serde(default)]
    pub agent_commit_reserve: u64,
    /// Leaked Windows kernel tokens at the daemon's last reading (every 5
    /// minutes); absent off Windows and before the first reading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leaked_tokens: Option<u64>,
    /// Paged pool those tokens and their companion tags hold, in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leaked_token_bytes: Option<u64>,
    /// Leaked tokens past which the daemon warns (0 = never).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_leak_warn: Option<u64>,
}

/// Older messages a recent snapshot keeps per run; agent replies
/// ([`AGENT_REPLY_MESSAGE`]) as many again, counted apart.
pub const RECENT_MESSAGES_PER_RUN: usize = 100;

/// What a recent snapshot left out, so a client knows to ask for the full one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SnapshotOmitted {
    /// Archived runs (and runs of archived workspaces) whose stages,
    /// finished attempts, messages and artifacts were left out. Their run
    /// rows stay, so archive lists can show and restore them.
    pub archived_runs: Vec<RunId>,
    /// Older messages left out of runs that had more than the cap.
    pub messages: Vec<OmittedMessages>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OmittedMessages {
    pub run_id: RunId,
    pub count: u64,
}

impl Snapshot {
    /// The default view for clients that redraw on every change: archived
    /// runs keep their run rows but lose their stages, finished attempts,
    /// messages and artifacts, and every run keeps only its newest
    /// `messages_per_run` messages, and as many agent replies. A question from a live attempt and a
    /// message still queued for a pane are always kept, since both drive
    /// what a client shows as needing attention. Panes, agents and
    /// attention keep their rows: live panes rely on them. Then
    /// [`Snapshot::slim_recent`].
    pub fn recent(mut self, messages_per_run: usize) -> Snapshot {
        use std::collections::{HashMap, HashSet};
        let archived_workspaces: HashSet<&str> = self
            .workspaces
            .iter()
            .filter(|workspace| workspace.archived)
            .map(|workspace| workspace.id.as_str())
            .collect();
        let archived: Vec<RunId> = self
            .runs
            .iter()
            .filter(|run| {
                run.archived
                    || archived_workspaces.contains(workspace_key(&run.root, &run.id).as_str())
            })
            .map(|run| run.id.clone())
            .collect();
        let archived_ids: HashSet<String> = archived.iter().map(|id| id.0.clone()).collect();
        let is_archived = |run_id: &RunId| archived_ids.contains(&run_id.0);
        let archived_stages: HashSet<String> = self
            .runs
            .iter()
            .filter(|run| is_archived(&run.id))
            .flat_map(|run| run.pipeline.stages.iter().map(|id| id.0.clone()))
            .chain(
                self.attempts
                    .iter()
                    .filter(|attempt| is_archived(&attempt.run_id))
                    .map(|attempt| attempt.stage_id.0.clone()),
            )
            .collect();
        self.stages
            .retain(|stage| !archived_stages.contains(&stage.id.0));
        let active = |status: AttemptStatus| {
            matches!(status, AttemptStatus::Created | AttemptStatus::Running)
        };
        self.attempts
            .retain(|attempt| !is_archived(&attempt.run_id) || active(attempt.status));
        self.artifacts
            .retain(|artifact| !is_archived(&artifact.run_id));
        self.stage_waits.retain(|wait| !is_archived(&wait.run_id));
        self.briefs
            .retain(|brief| brief.is_open() || !brief.run_id.as_ref().is_some_and(is_archived));
        let live_attempts: HashSet<&str> = self
            .attempts
            .iter()
            .filter(|attempt| active(attempt.status))
            .map(|attempt| attempt.id.as_str())
            .collect();
        let pinned = |message: &OrchestrationMessage| {
            (message.message_type == "question"
                && message
                    .attempt_id
                    .as_deref()
                    .is_some_and(|id| live_attempts.contains(id)))
                || (message.queued_for.is_some() && message.delivered_at.is_none())
        };
        // Newest first per run: keep the cap, plus pinned ones beyond it.
        // Agent replies have a cap of their own, so a chatty orchestrator
        // does not push the plan's other messages out.
        let mut seen: HashMap<(String, bool), usize> = HashMap::new();
        let mut omitted: HashMap<String, u64> = HashMap::new();
        let mut keep = vec![false; self.messages.len()];
        for (index, message) in self.messages.iter().enumerate().rev() {
            if is_archived(&message.run_id) {
                if !pinned(message) {
                    continue;
                }
                keep[index] = true;
                continue;
            }
            let reply = message.message_type == AGENT_REPLY_MESSAGE;
            let count = seen.entry((message.run_id.0.clone(), reply)).or_default();
            if *count < messages_per_run || pinned(message) {
                keep[index] = true;
            } else {
                *omitted.entry(message.run_id.0.clone()).or_default() += 1;
            }
            *count += 1;
        }
        let mut keep = keep.into_iter();
        self.messages.retain(|_| keep.next().unwrap_or(true));
        // Checks: the running ones, and the newest per live plan.
        let mut kept_checks: HashMap<String, usize> = HashMap::new();
        let mut keep_check = vec![false; self.checks.len()];
        for (index, check) in self.checks.iter().enumerate().rev() {
            let count = kept_checks.entry(check.run_id.0.clone()).or_default();
            if check.status == CheckState::Running
                || (!is_archived(&check.run_id) && *count < RECENT_CHECKS_PER_RUN)
            {
                keep_check[index] = true;
            }
            *count += 1;
        }
        let mut keep_check = keep_check.into_iter();
        self.checks.retain(|_| keep_check.next().unwrap_or(true));
        let mut messages: Vec<OmittedMessages> = omitted
            .into_iter()
            .map(|(run_id, count)| OmittedMessages {
                run_id: RunId(run_id),
                count,
            })
            .collect();
        messages.sort_by(|a, b| a.run_id.0.cmp(&b.run_id.0));
        self.omitted = Some(SnapshotOmitted {
            archived_runs: archived,
            messages,
        });
        self.slim_recent(now_millis());
        self
    }

    /// What a recent snapshot leaves out on top of the archived plans' rows
    /// (oom-2026-12-04.md, stage 5 point 4), applied by both builders
    /// ([`Snapshot::recent`], the journal's `recent_snapshot`) after
    /// `omitted` is set:
    /// - panes of archived plans keep their rows (clients treat a missing
    ///   pane as closed) but not their sleeping screen;
    /// - closed knowledge reviews of archived plans;
    /// - `last_lines` and `results` of finished checks past the newest
    ///   [`RECENT_CHECK_DETAILS_PER_RUN`] per plan (`CheckStatus` reads
    ///   one whole);
    /// - closed briefs not updated for [`RECENT_CLOSED_BRIEF_MS`].
    ///
    /// An archived plan's view and "older messages" read the full snapshot.
    pub fn slim_recent(&mut self, now_ms: u64) {
        use std::collections::{HashMap, HashSet};
        let archived: HashSet<String> = self
            .omitted
            .as_ref()
            .map(|omitted| {
                omitted
                    .archived_runs
                    .iter()
                    .map(|id| id.0.clone())
                    .collect()
            })
            .unwrap_or_default();
        for pane in &mut self.panes {
            if let Some(sleep) = pane.sleeping.as_mut() {
                if archived.contains(&pane.run_id.0) {
                    sleep.screen.clear();
                }
            }
        }
        self.knowledge_reviews
            .retain(|review| review.is_open() || !archived.contains(&review.run_id.0));
        let mut detailed: HashMap<String, usize> = HashMap::new();
        for check in self.checks.iter_mut().rev() {
            if check.status == CheckState::Running {
                continue;
            }
            let count = detailed.entry(check.run_id.0.clone()).or_default();
            *count += 1;
            if *count > RECENT_CHECK_DETAILS_PER_RUN {
                check.last_lines = None;
                check.results.clear();
            }
        }
        let since = now_ms.saturating_sub(RECENT_CLOSED_BRIEF_MS);
        self.briefs.retain(|brief| {
            brief.is_open()
                || brief
                    .updated_at
                    .parse::<u64>()
                    .map_or(true, |updated| updated >= since)
        });
    }
}

/// Finished checks per plan whose `last_lines` and `results` a recent
/// snapshot keeps ([`Snapshot::slim_recent`]).
pub const RECENT_CHECK_DETAILS_PER_RUN: usize = 3;

/// How long a closed brief stays in a recent snapshot after its last
/// update: 7 days ([`Snapshot::slim_recent`]).
pub const RECENT_CLOSED_BRIEF_MS: u64 = 7 * 24 * 60 * 60 * 1000;

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Workspace {
    pub id: String,
    pub archived: bool,
}

// ---------------------------------------------------------------------------
// Transport: JSON-RPC 2.0, newline-delimited. Same framing on named pipe,
// unix socket, and stdio — one codec, three carriers.
// ---------------------------------------------------------------------------

/// JSON-RPC 2.0 request. `params` is always a wire `Command`.
/// `trace_id` correlates CLI → daemon → agent: the CLI mints it (or takes
/// `--trace`), the daemon logs it per RPC and re-exports it as
/// `SAMBL_TRACE_ID` to spawned agents.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RpcRequest {
    pub jsonrpc: String,
    pub id: u64,
    pub method: String,
    pub params: Command,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
    /// Idempotency key: a daemon with the `request-replay` feature applies
    /// a request once per key and answers a resend with the first answer.
    /// Unique per command a client sends ([`fresh_request_id`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// Mint a fresh request id (`r-<pid>-<nanos>-<n>`), unique per process and
/// call.
pub fn fresh_request_id() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("r-{}-{nanos}-{n}", std::process::id())
}

/// Mint a fresh trace id (`t-<pid>-<nanos>`). Unique per process instant;
/// cheap enough to call per request.
pub fn fresh_trace() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("t-{}-{nanos}", std::process::id())
}

/// JSON-RPC 2.0 response. Exactly one of `result` / `error` is set.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RpcResponse {
    pub jsonrpc: String,
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
}

/// Server-to-client push (stream events). Notification shape: no `id`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RpcNotification {
    pub jsonrpc: String,
    pub method: String,
    pub params: SequencedEvent,
}

/// Encode one frame: compact JSON + `\n`. No length prefix, no batching —
/// the daemon is the only writer per connection, so frames never interleave.
pub fn encode_frame<T: Serialize>(value: &T) -> Result<String, serde_json::Error> {
    let mut s = serde_json::to_string(value)?;
    s.push('\n');
    Ok(s)
}

/// Split a byte stream into frames. Returns complete frames and the
/// undecoded remainder. A `\n` inside a JSON string is escaped by the
/// serializer, so splitting on raw newlines is safe.
pub fn split_frames(buf: &str) -> (Vec<&str>, &str) {
    let mut frames = Vec::new();
    let mut rest = buf;
    while let Some(i) = rest.find('\n') {
        let (head, tail) = rest.split_at(i);
        if !head.trim().is_empty() {
            frames.push(head);
        }
        rest = &tail[1..];
    }
    (frames, rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_version_is_two() {
        assert_eq!(PROTOCOL_VERSION, 2);
    }

    #[test]
    fn a_workspace_check_host_of_the_old_shape_keeps_the_host_for_the_move() {
        let old: WorkspaceCheckHost = serde_json::from_value(serde_json::json!({
            "destination": "sambl@box",
            "base_dir": "/srv/sambl",
            "slots": 2,
            "local_commands": ["cmd /C dir"],
            "setup_commands": [{"repo": "", "command": "npm ci"}],
            "enabled": false,
        }))
        .unwrap();
        // `enabled` belonged to the host then.
        assert!(old.enabled);
        assert_eq!(old.local_commands, ["cmd /C dir"]);
        assert_eq!(old.setup_commands.len(), 1);
        let host = old.legacy_host.clone().unwrap();
        assert_eq!(
            (host.destination.as_str(), host.slots, host.enabled),
            ("sambl@box", Some(2), false)
        );
        // Written back (a projection), it keeps the host until it moves.
        let again: WorkspaceCheckHost =
            serde_json::from_value(serde_json::to_value(&old).unwrap()).unwrap();
        assert_eq!(again, old);
        // Today's shape: an override only.
        let off: WorkspaceCheckHost =
            serde_json::from_value(serde_json::json!({"enabled": false})).unwrap();
        assert!(!off.enabled && off.legacy_host.is_none());
        assert!(
            serde_json::from_value::<WorkspaceCheckHost>(serde_json::json!({}))
                .unwrap()
                .is_default()
        );
    }

    #[test]
    fn protocol_mismatch_says_which_side_to_restart() {
        assert_eq!(protocol_mismatch(2, 2), None);
        let old = protocol_mismatch(2, 3).unwrap();
        assert!(old.contains("daemon is too old"), "{old}");
        assert!(old.contains("sambl daemon stop"), "{old}");
        let new = protocol_mismatch(3, 2).unwrap();
        assert!(new.contains("daemon is too new"), "{new}");
    }

    #[test]
    fn hello_negotiates_shared_features() {
        let mut theirs = Hello::ours("sambl-cli");
        theirs.features.push("from-the-future".into());
        assert_eq!(
            Hello::negotiate(&theirs).unwrap(),
            vec!["bearer-token", "briefs", "remote-access", "request-replay"]
        );
        assert!(Hello::check_daemon(&Hello::ours("sambld")).is_ok());
        let mut older = Hello::ours("sambld 0.0.9");
        older.protocol_version = 1;
        let why = Hello::check_daemon(&older).unwrap_err();
        assert!(
            why.starts_with("sambld 0.0.9 (the daemon is too old"),
            "{why}"
        );
    }

    #[test]
    fn hello_rejects_mismatch() {
        let theirs = Hello {
            protocol_version: 999,
            features: vec![],
            client: "t".into(),
        };
        assert!(Hello::negotiate(&theirs).is_err());
    }

    #[test]
    fn snapshots_from_before_slider_suggestions_still_load() {
        // A run as an older daemon's snapshot sends it: no suggestions.
        let snapshot = serde_json::json!({
            "cursor": 7,
            "runs": [{
                "id": "run-1",
                "title": "plan",
                "status": "running",
                "pipeline": {"stages": []},
            }],
            "workspaces": [], "stages": [], "agents": [], "panes": [],
            "attention": [], "artifacts": [], "attempts": [], "messages": [],
        });
        let snapshot: Snapshot = serde_json::from_value(snapshot).unwrap();
        let run = &snapshot.runs[0];
        assert!(run.slider_suggestions.is_empty());
        // None stays out of the payload, so older readers see the same JSON.
        let json = serde_json::to_value(run).unwrap();
        assert!(json.get("slider_suggestions").is_none(), "{json}");
        let suggested = Run {
            slider_suggestions: vec![SliderSuggestion {
                slider: PlanSlider::Size,
                to: "broad".into(),
                reason: "eight one-file steps".into(),
                created_at: "1700".into(),
                by: "agent-1".into(),
            }],
            ..run.clone()
        };
        let json = serde_json::to_value(&suggested).unwrap();
        assert_eq!(
            json["slider_suggestions"],
            serde_json::json!([{
                "slider": "size", "to": "broad", "reason": "eight one-file steps",
                "created_at": "1700", "by": "agent-1",
            }])
        );
        let back: Run = serde_json::from_value(json).unwrap();
        assert_eq!(back.slider_suggestions, suggested.slider_suggestions);
    }

    #[test]
    fn journals_from_before_max_workers_and_slider_defaults_still_load() {
        let legacy_plan = serde_json::json!({
            "kind": "run-settings-changed",
            "run_id": "run-1",
            "settings": {
                "granularity": "focused",
                "worker_assignment": "fresh",
                "start_policy": "auto",
                "worktree_policy": "isolated",
                "auto_accept_stages": true,
            },
        });
        let Event::RunSettingsChanged { settings, .. } =
            serde_json::from_value(legacy_plan).unwrap()
        else {
            panic!("not a run-settings-changed event");
        };
        assert_eq!(settings.max_workers, None);
        assert_eq!(settings.granularity, PlanningGranularity::Focused);
        // Unset values stay out of the payload, so older readers see the
        // same JSON as before.
        let json = serde_json::to_value(&settings).unwrap();
        assert!(json.get("max_workers").is_none(), "{json}");
        let limited = PlanSettings {
            max_workers: Some(2),
            ..settings.clone()
        };
        let json = serde_json::to_value(&limited).unwrap();
        assert_eq!(json["max_workers"], 2);
        assert_eq!(
            serde_json::from_value::<PlanSettings>(json).unwrap(),
            limited
        );

        let legacy_workspace = serde_json::json!({
            "kind": "workspace-settings-changed",
            "settings": {"workspace_id": "root:c:/w", "display_name": "W"},
        });
        let Event::WorkspaceSettingsChanged { settings } =
            serde_json::from_value(legacy_workspace).unwrap()
        else {
            panic!("not a workspace-settings-changed event");
        };
        assert_eq!(settings.plan_slider_defaults, None);
        let json = serde_json::to_value(&settings).unwrap();
        assert!(json.get("plan_slider_defaults").is_none(), "{json}");
        let with_defaults = WorkspaceSettings {
            plan_slider_defaults: Some(PlanSliderDefaults {
                testing: Some(PlanPreset::Careful),
                parallel: Some(1),
                ..Default::default()
            }),
            ..settings
        };
        let json = serde_json::to_value(&with_defaults).unwrap();
        assert_eq!(
            json["plan_slider_defaults"],
            serde_json::json!({"testing": "careful", "parallel": 1})
        );
        assert_eq!(
            serde_json::from_value::<WorkspaceSettings>(json).unwrap(),
            with_defaults
        );

        // A command from a CLI that sends no defaults clears them.
        let command: Command = serde_json::from_value(serde_json::json!({
            "kind": "workspace-set-plan-slider-defaults",
            "workspace_id": "root:c:/w",
        }))
        .unwrap();
        assert!(matches!(
            command,
            Command::WorkspaceSetPlanSliderDefaults { defaults: None, .. }
        ));
    }

    #[test]
    fn schema_generates_for_snapshot_and_command() {
        let _ = schemars::schema_for!(Snapshot);
        let _ = schemars::schema_for!(Command);
        let _ = schemars::schema_for!(Event);
    }
    #[test]
    fn frame_round_trips_request() {
        let req = RpcRequest {
            jsonrpc: "2.0".into(),
            id: 7,
            method: "cmd".into(),
            params: Command::WorktreeList { repo: ".".into() },
            trace_id: Some("t-test".into()),
            request_id: None,
        };
        let frame = encode_frame(&req).unwrap();
        assert!(frame.ends_with('\n'));
        let (frames, _rest) = split_frames(&frame);
        assert_eq!(frames.len(), 1);
        let back: RpcRequest = serde_json::from_str(frames[0]).unwrap();
        assert_eq!(back.id, 7);
        assert_eq!(back.trace_id.as_deref(), Some("t-test"));
        // Old frames without trace_id still decode (optional field).
        let legacy: RpcRequest = serde_json::from_str(
            r#"{"jsonrpc":"2.0","id":8,"method":"cmd","params":{"kind":"snapshot"}}"#,
        )
        .unwrap();
        assert_eq!(legacy.trace_id, None);
    }

    #[test]
    fn session_tail_cursor_round_trips() {
        let command = Command::SessionTail {
            agent_id: AgentId("agent-1".into()),
            max_bytes: 4096,
            after: Some(42),
        };
        let json = serde_json::to_string(&command).unwrap();
        let back: Command = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            back,
            Command::SessionTail {
                max_bytes: 4096,
                after: Some(42),
                ..
            }
        ));

        let legacy: Command = serde_json::from_str(
            r#"{"kind":"session-tail","agent_id":"agent-1","max_bytes":4096}"#,
        )
        .unwrap();
        assert!(matches!(legacy, Command::SessionTail { after: None, .. }));
    }

    #[test]
    fn split_frames_holds_partial_tail() {
        let a = encode_frame(&Command::Snapshot).unwrap();
        let buf = format!("{a}{{\"jsonrpc\":");
        let (frames, rest) = split_frames(&buf);
        assert_eq!(frames.len(), 1);
        assert_eq!(rest, "{\"jsonrpc\":");
        let back: Command = serde_json::from_str(frames[0]).unwrap();
        assert!(matches!(back, Command::Snapshot));
    }
    #[test]
    fn agent_cli_settings_default_and_round_trip() {
        let legacy: PlanSettings = serde_json::from_str(
            r#"{"granularity":"balanced","worker_assignment":"fresh","start_policy":"auto"}"#,
        )
        .unwrap();
        assert_eq!(legacy.agent_cli, None);
        assert!(!serde_json::to_string(&legacy)
            .unwrap()
            .contains("agent_cli"));
        let plan = PlanSettings {
            agent_cli: Some(AgentCli::Claude),
            ..PlanSettings::default()
        };
        let json = serde_json::to_string(&plan).unwrap();
        assert!(json.contains(r#""agent_cli":"claude""#), "{json}");
        assert_eq!(serde_json::from_str::<PlanSettings>(&json).unwrap(), plan);
        let command: Command =
            serde_json::from_str(r#"{"kind":"settings-set","settings":{"default_cli":"claude"}}"#)
                .unwrap();
        assert!(matches!(
            command,
            Command::SettingsSet {
                settings: GlobalSettings {
                    default_cli: AgentCli::Claude,
                    archived_idle_sleep_minutes: DEFAULT_ARCHIVED_IDLE_SLEEP_MINUTES,
                    orchestrator_idle_sleep_minutes: DEFAULT_ORCHESTRATOR_IDLE_SLEEP_MINUTES,
                    after_restart: AfterRestart::Workers,
                    auto_accept_claude_trust: true,
                    memory_limit_mb: None,
                    worker_memory_limit_mb: None,
                    memory_budget_mb: None,
                    dispatch_memory_reserve_mb: None,
                    worker_memory_estimate_mb: None,
                    commit_floor_mb: None,
                    agent_commit_reserve_mb: None,
                    check_memory_estimate_mb: None,
                    memory_wait_brief_minutes: None,
                    check_reserve_minutes: None,
                    pagefile_disk_margin_mb: None,
                    token_leak_warn_tokens: None,
                    max_heavy_jobs: DEFAULT_MAX_HEAVY_JOBS,
                    cache_trim_mb: None,
                    cache_trim_idle_hours: None,
                    warm_build_mb: None,
                    warm_build_dir: None,
                    worker_stall_minutes: DEFAULT_WORKER_STALL_MINUTES,
                    claude_skip_permissions: false,
                    claude_permission_mode: None,
                    claude_permission_minutes: DEFAULT_CLAUDE_PERMISSION_MINUTES,
                    claude_usage_status_line: true,
                    auto_accept_stages: false,
                    auto_accept_knowledge: false,
                    brief_escalation_minutes: DEFAULT_BRIEF_ESCALATION_MINUTES,
                    notifications: NotificationSettings {
                        questions: true,
                        replies: true,
                        briefs: true,
                        quiet_hours: None,
                        quiet_hours_blocking: false,
                        fyi_digest: FyiDigest::Off,
                    },
                    testing: _,
                    attachment_max_mb: None,
                    check_host: None,
                    cloud_workers: CloudWorkers {
                        enabled: false,
                        max_parallel: DEFAULT_CLOUD_MAX_PARALLEL,
                        poll_seconds: DEFAULT_CLOUD_POLL_SECONDS,
                    },
                    claude_accounts: _,
                    claude_default_account: None,
                    claude_switch_at_five_hour_pct: None,
                    claude_switch_at_seven_day_pct: None,
                }
            }
        ));
        assert_eq!(GlobalSettings::default().default_cli, AgentCli::Omp);
    }

    #[test]
    fn sleep_state_and_idle_settings_default_for_legacy_records() {
        let settings: GlobalSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings.archived_idle_sleep_minutes, 15);
        assert_eq!(settings.orchestrator_idle_sleep_minutes, 60);
        assert_eq!(settings.worker_stall_minutes, 10);
        // Unset caps and cache trim follow the daemon's defaults.
        assert_eq!(settings.cache_trim_bytes(), DEFAULT_CACHE_TRIM_MB << 20);
        assert_eq!(settings.attachment_max_bytes(), 25 << 20);
        assert_eq!(
            settings.cache_trim_idle_hours(),
            DEFAULT_CACHE_TRIM_IDLE_HOURS
        );
        assert_eq!(settings.warm_build_mb(), DEFAULT_WARM_BUILD_MB);
        assert_eq!(settings.warm_build_dir, None);
        assert_eq!(
            (settings.worker_memory_limit_mb, settings.memory_budget_mb),
            (None, None)
        );
        let plan: PlanSettings = serde_json::from_str(
            r#"{"granularity":"balanced","worker_assignment":"fresh","start_policy":"auto"}"#,
        )
        .unwrap();
        assert_eq!(plan.archived_idle_sleep_minutes, None);
        assert_eq!(plan.worker_stall_minutes, None);
        let pane: Pane =
            serde_json::from_str(r#"{"id":"pane-1","run_id":"run-1","title":"orchestrator"}"#)
                .unwrap();
        assert!(pane.sleeping.is_none());
        let slept: Event = serde_json::from_str(
            r#"{"kind":"pane-slept","pane_id":"pane-1","sleep":{"reason":"idle","at":"5"}}"#,
        )
        .unwrap();
        assert!(matches!(
            slept,
            Event::PaneSlept { sleep: PaneSleep { reason: SleepReason::Idle, ref screen, cannot_resume: None, .. }, .. } if screen.is_empty()
        ));
        let wake: Command =
            serde_json::from_str(r#"{"kind":"pane-wake","pane_id":"pane-1"}"#).unwrap();
        assert!(matches!(wake, Command::PaneWake { fresh: false, .. }));
    }

    #[test]
    fn legacy_json_decodes_with_auto_accept_off() {
        let global: GlobalSettings =
            serde_json::from_str(r#"{"default_cli":"claude","claude_skip_permissions":true}"#)
                .unwrap();
        assert!(!global.auto_accept_stages && !global.auto_accept_knowledge);
        let plan: PlanSettings = serde_json::from_str(
            r#"{"granularity":"balanced","worker_assignment":"fresh","start_policy":"manual"}"#,
        )
        .unwrap();
        assert_eq!(plan.auto_accept_stages, None);
        assert_eq!(plan.auto_accept_knowledge, None);
        assert!(!plan.effective_auto_accept_stages(&global));
        assert!(!plan.effective_auto_accept_knowledge(&global));
        let json = serde_json::to_string(&plan).unwrap();
        assert!(!json.contains("auto_accept"), "{json}");

        // Global on, plan inherits; a plan override wins either way.
        let on = GlobalSettings {
            auto_accept_stages: true,
            auto_accept_knowledge: true,
            ..global.clone()
        };
        assert!(plan.effective_auto_accept_stages(&on));
        assert!(plan.effective_auto_accept_knowledge(&on));
        let off = PlanSettings {
            auto_accept_stages: Some(false),
            auto_accept_knowledge: Some(false),
            ..plan.clone()
        };
        assert!(!off.effective_auto_accept_stages(&on));
        assert!(!off.effective_auto_accept_knowledge(&on));
        let plan_on = PlanSettings {
            auto_accept_stages: Some(true),
            auto_accept_knowledge: Some(true),
            ..plan
        };
        assert!(plan_on.effective_auto_accept_stages(&global));
        assert!(plan_on.effective_auto_accept_knowledge(&global));
        let json = serde_json::to_string(&off).unwrap();
        assert!(json.contains(r#""auto_accept_stages":false"#), "{json}");
        assert_eq!(serde_json::from_str::<PlanSettings>(&json).unwrap(), off);

        // Stages and accept events journaled before auto-accept existed.
        let stage: Stage = serde_json::from_str(
            r#"{"id":"s","kind":"implementor","title":"t","status":"queued","progress":0.0,
                "done_items":0,"total_items":0,"owner":null,"gate":false,
                "proposed_by":"agent","accepted":true}"#,
        )
        .unwrap();
        assert!(!stage.auto_accepted);
        assert!(!serde_json::to_string(&stage)
            .unwrap()
            .contains("auto_accepted"));
        let event: Event =
            serde_json::from_str(r#"{"kind":"stage-accepted","run_id":"r","stage_id":"s"}"#)
                .unwrap();
        assert!(matches!(event, Event::StageAccepted { auto: false, .. }));
        let author: KnowledgeAuthor = serde_json::from_str(r#"{"role":"auto"}"#).unwrap();
        assert_eq!(author, KnowledgeAuthor::auto());
    }

    /// Records written before several Claude accounts read as the default
    /// account, and write nothing new until one is set.
    #[test]
    fn old_records_are_on_the_default_claude_account() {
        let global: GlobalSettings = serde_json::from_str(r#"{"default_cli":"claude"}"#).unwrap();
        assert!(global.claude_accounts.is_empty());
        assert_eq!(
            global.claude_account_registry(),
            vec![ClaudeAccount::main()]
        );
        let main = &global.claude_account_registry()[0];
        assert_eq!(main.id, MAIN_CLAUDE_ACCOUNT);
        assert!(main.enabled && main.config_dir.is_none());
        assert!(!serde_json::to_string(&global)
            .unwrap()
            .contains("claude_accounts"));

        let profile: AgentProfile = serde_json::from_str(
            r#"{"name":"worker","binary":"claude","args":[],"profile":"",
                "native_session":{"version":1,"provider":"claude","value":"s"}}"#,
        )
        .unwrap();
        assert_eq!(profile.claude_account, None);
        assert!(!serde_json::to_string(&profile)
            .unwrap()
            .contains("claude_account"));

        // Recorded: the exact folder string round-trips; the default
        // account records no folder.
        let work = ClaudeAccount {
            id: "work".into(),
            label: "Work".into(),
            config_dir: Some(r"C:\Users\u\.claude-work".into()),
            enabled: true,
            added_at: "1".into(),
            enable_when_ready: false,
            cloud_ready: None,
        };
        let settings = GlobalSettings {
            claude_accounts: vec![ClaudeAccount::main(), work.clone()],
            ..global
        };
        let json = serde_json::to_string(&settings).unwrap();
        assert_eq!(
            serde_json::from_str::<GlobalSettings>(&json).unwrap(),
            settings
        );
        let on_work = AgentProfile {
            claude_account: Some(work.reference()),
            ..profile
        };
        let back: AgentProfile =
            serde_json::from_str(&serde_json::to_string(&on_work).unwrap()).unwrap();
        assert_eq!(
            back.claude_account.unwrap().config_dir.as_deref(),
            Some(r"C:\Users\u\.claude-work")
        );
        assert_eq!(
            serde_json::to_value(ClaudeAccountRef::main()).unwrap(),
            serde_json::json!({"id": "main"})
        );
    }

    /// The account a fresh Claude session starts under: plan, parent plan,
    /// workspace, global default, default account; a role passes no plan.
    #[test]
    fn claude_account_resolves_plan_parent_workspace_global_main() {
        let account = |id: &str, enabled: bool| ClaudeAccount {
            id: id.into(),
            label: id.to_uppercase(),
            config_dir: Some(format!(r"C:\Users\u\.claude-{id}")),
            enabled,
            added_at: "1".into(),
            enable_when_ready: false,
            cloud_ready: None,
        };
        let mut global = GlobalSettings {
            claude_accounts: vec![
                ClaudeAccount::main(),
                account("work", true),
                account("home", true),
                account("old", false),
            ],
            ..GlobalSettings::default()
        };
        let pick = |id: &str| PlanSettings {
            claude_account: Some(id.into()),
            ..PlanSettings::default()
        };
        let inherit = PlanSettings::default();
        let workspace = WorkspaceSettings {
            workspace_id: "root:c:/w".into(),
            claude_account: Some("home".into()),
            ..WorkspaceSettings::default()
        };
        let resolved = |global: &GlobalSettings,
                        workspace: Option<&WorkspaceSettings>,
                        plans: &[&PlanSettings]| {
            let choice = resolve_claude_account(global, workspace, plans);
            (choice.account.id, choice.source)
        };
        use ClaudeAccountSource as S;

        // Nothing set anywhere: the default account.
        assert_eq!(
            resolved(&global, None, &[&inherit]),
            ("main".into(), S::Default)
        );
        // Global default.
        global.claude_default_account = Some("work".into());
        assert_eq!(
            resolved(&global, None, &[&inherit]),
            ("work".into(), S::Global)
        );
        // The workspace beats the global default; a role (no plan) too.
        assert_eq!(
            resolved(&global, Some(&workspace), &[&inherit]),
            ("home".into(), S::Workspace)
        );
        assert_eq!(
            resolved(&global, Some(&workspace), &[]),
            ("home".into(), S::Workspace)
        );
        // The plan beats the workspace.
        assert_eq!(
            resolved(&global, Some(&workspace), &[&pick("work")]),
            ("work".into(), S::Plan)
        );
        assert_eq!(
            resolved(&global, Some(&workspace), &[&pick("main")]),
            ("main".into(), S::Plan)
        );
        // A subplan inherits its parent's, then its grandparent's, unless it
        // sets its own.
        assert_eq!(
            resolved(&global, Some(&workspace), &[&inherit, &pick("work")]),
            ("work".into(), S::ParentPlan)
        );
        assert_eq!(
            resolved(
                &global,
                Some(&workspace),
                &[&inherit, &inherit, &pick("main")]
            ),
            ("main".into(), S::ParentPlan)
        );
        assert_eq!(
            resolved(&global, Some(&workspace), &[&pick("home"), &pick("work")]),
            ("home".into(), S::Plan)
        );
        // A disabled or removed account is passed over.
        assert_eq!(
            resolved(&global, Some(&workspace), &[&pick("old")]),
            ("home".into(), S::Workspace)
        );
        assert_eq!(
            resolved(&global, None, &[&pick("gone")]),
            ("work".into(), S::Global)
        );
        global.claude_default_account = Some("gone".into());
        assert_eq!(
            resolved(&global, None, &[&inherit]),
            ("main".into(), S::Default)
        );
        // An empty registry is the default account alone.
        assert_eq!(
            resolved(
                &GlobalSettings::default(),
                Some(&workspace),
                &[&pick("work")]
            ),
            ("main".into(), S::Default)
        );

        // Old records carry no choice; a choice round-trips.
        let old: PlanSettings = serde_json::from_str(
            r#"{"granularity":"balanced","worker_assignment":"fresh","start_policy":"auto"}"#,
        )
        .unwrap();
        assert_eq!(old.claude_account, None);
        assert!(!old.claude_stay_on_account);
        let json = serde_json::to_value(&old).unwrap();
        assert!(
            json.get("claude_account").is_none() && json.get("claude_stay_on_account").is_none()
        );
        let stay = PlanSettings {
            claude_stay_on_account: true,
            ..pick("work")
        };
        let json = serde_json::to_value(&stay).unwrap();
        assert_eq!(json["claude_account"], "work");
        assert_eq!(json["claude_stay_on_account"], true);
        assert_eq!(serde_json::from_value::<PlanSettings>(json).unwrap(), stay);
        let ws: WorkspaceSettings =
            serde_json::from_str(&serde_json::to_string(&workspace).unwrap()).unwrap();
        assert_eq!(ws.claude_account.as_deref(), Some("home"));
        let command: Command = serde_json::from_str(
            r#"{"kind":"workspace-set-claude-account","workspace_id":"root:c:/w","account":null}"#,
        )
        .unwrap();
        assert!(matches!(
            command,
            Command::WorkspaceSetClaudeAccount { account: None, .. }
        ));
    }

    #[test]
    fn old_settings_json_deserializes_with_false() {
        let global: GlobalSettings = serde_json::from_str(r#"{"default_cli":"claude"}"#).unwrap();
        assert!(!global.claude_skip_permissions);
        assert!(!GlobalSettings::default().claude_skip_permissions);
        let on = GlobalSettings {
            claude_skip_permissions: true,
            ..global
        };
        let json = serde_json::to_string(&on).unwrap();
        assert_eq!(serde_json::from_str::<GlobalSettings>(&json).unwrap(), on);

        let plan: PlanSettings = serde_json::from_str(
            r#"{"granularity":"balanced","worker_assignment":"fresh","start_policy":"auto","agent_cli":"claude"}"#,
        )
        .unwrap();
        assert_eq!(plan.claude_skip_permissions, None);
        assert!(!serde_json::to_string(&plan)
            .unwrap()
            .contains("claude_skip_permissions"));
        let plan = PlanSettings {
            claude_skip_permissions: Some(false),
            ..plan
        };
        let json = serde_json::to_string(&plan).unwrap();
        assert!(
            json.contains(r#""claude_skip_permissions":false"#),
            "{json}"
        );
        assert_eq!(serde_json::from_str::<PlanSettings>(&json).unwrap(), plan);

        let profile: AgentProfile =
            serde_json::from_str(r#"{"name":"claude","binary":"claude","args":[],"profile":""}"#)
                .unwrap();
        assert_eq!(profile.skip_permissions, None);
        assert!(!serde_json::to_string(&profile)
            .unwrap()
            .contains("skip_permissions"));
    }

    #[test]
    fn claude_permission_mode_is_optional_and_layers_plan_over_global() {
        // Records written before the setting existed load without it.
        let global: GlobalSettings =
            serde_json::from_str(r#"{"default_cli":"claude","claude_skip_permissions":false}"#)
                .unwrap();
        assert_eq!(global.claude_permission_mode, None);
        let plan: PlanSettings = serde_json::from_str(
            r#"{"granularity":"balanced","worker_assignment":"fresh","start_policy":"manual","auto_accept_stages":false}"#,
        )
        .unwrap();
        assert_eq!(plan.claude_permission_mode, None);
        let profile: AgentProfile = serde_json::from_str(
            r#"{"name":"claude","binary":"claude","args":[],"profile":"","skip_permissions":false}"#,
        )
        .unwrap();
        assert_eq!(profile.permission_mode, None);
        for json in [
            serde_json::to_string(&global).unwrap(),
            serde_json::to_string(&plan).unwrap(),
            serde_json::to_string(&profile).unwrap(),
        ] {
            assert!(!json.contains("permission_mode"), "{json}");
        }

        let default = Some(ClaudePermissionMode::Default);
        assert_eq!(serde_json::to_value(default).unwrap(), "default");
        assert_eq!(ClaudePermissionMode::parse(" Default "), default);
        assert_eq!(ClaudePermissionMode::parse("auto"), None);
        let pinned = PlanSettings {
            claude_permission_mode: default,
            ..plan.clone()
        };
        let json = serde_json::to_string(&pinned).unwrap();
        assert!(
            json.contains(r#""claude_permission_mode":"default""#),
            "{json}"
        );
        assert_eq!(serde_json::from_str::<PlanSettings>(&json).unwrap(), pinned);
        let global_pinned = GlobalSettings {
            claude_permission_mode: default,
            ..global.clone()
        };
        let json = serde_json::to_string(&global_pinned).unwrap();
        assert_eq!(
            serde_json::from_str::<GlobalSettings>(&json).unwrap(),
            global_pinned
        );

        // Plan, then global, then none.
        assert_eq!(plan.effective_claude_permission_mode(&global), None);
        assert_eq!(
            plan.effective_claude_permission_mode(&global_pinned),
            default
        );
        assert_eq!(pinned.effective_claude_permission_mode(&global), default);
    }

    #[test]
    fn pause_fields_default_for_legacy_records() {
        let run: Run = serde_json::from_str(
            r#"{"id":"r1","title":"t","status":"running","pipeline":{"stages":[]}}"#,
        )
        .unwrap();
        assert!(!run.paused && run.paused_at.is_none() && run.paused_by.is_none());
        let command: Command =
            serde_json::from_str(r#"{"kind":"run-set-paused","run_id":"r1","paused":true}"#)
                .unwrap();
        assert!(matches!(
            command,
            Command::RunSetPaused {
                paused: true,
                stop_workers: false,
                by: None,
                ..
            }
        ));
        let attempt: StageAttempt = serde_json::from_str(
            r#"{"id":"a","run_id":"r1","stage_id":"s","number":1,"status":"cancelled","agent_id":null,"started_at":null,"finished_at":null,"heartbeat_at":null,"deadline_at":null,"exit_reason":null}"#,
        )
        .unwrap();
        assert_eq!(attempt.worktree, None);
        // A legacy `deadline_at` is ignored.
        assert_eq!(attempt.stalled_since, None);
        assert!(!serde_json::to_string(&attempt)
            .unwrap()
            .contains("worktree"));
    }

    #[test]
    fn legacy_runs_are_plans_and_session_commands_decode() {
        let legacy: Run = serde_json::from_str(
            r#"{"id":"r1","title":"t","status":"running","pipeline":{"stages":[]}}"#,
        )
        .unwrap();
        assert_eq!(legacy.kind, RunKind::Plan);
        assert!(legacy.session.is_none() && !legacy.is_session());
        assert!(!serde_json::to_string(&legacy).unwrap().contains("session"));

        let create: Command =
            serde_json::from_str(r#"{"kind":"session-create","root":"C:/w"}"#).unwrap();
        assert!(matches!(
            create,
            Command::SessionCreate {
                agent_cli: None,
                mode: SessionMode::Worktree,
                panes: 1,
                ..
            }
        ));
        let main: Command = serde_json::from_str(
            r#"{"kind":"session-create","root":"C:/w","title":"fix","agent_cli":"claude","mode":"main","panes":3}"#,
        )
        .unwrap();
        assert!(matches!(
            main,
            Command::SessionCreate {
                agent_cli: Some(AgentCli::Claude),
                mode: SessionMode::Main,
                panes: 3,
                ..
            }
        ));
        for kind in ["session-land", "session-discard"] {
            let json = format!(r#"{{"kind":"{kind}","run_id":"session-3"}}"#);
            let command: Command = serde_json::from_str(&json).unwrap();
            assert_eq!(serde_json::to_string(&command).unwrap(), json);
        }
        let promote: Command =
            serde_json::from_str(r#"{"kind":"session-promote","run_id":"session-3"}"#).unwrap();
        assert!(
            matches!(promote, Command::SessionPromote { ref title, .. } if title.is_empty()),
            "{promote:?}"
        );

        let session = Run {
            kind: RunKind::Session,
            session: Some(SessionInfo {
                mode: SessionMode::Main,
                agent_cli: None,
                cwd: "C:/w".into(),
                state: SessionState::Open,
            }),
            ..legacy
        };
        let back: Run = serde_json::from_str(&serde_json::to_string(&session).unwrap()).unwrap();
        assert!(back.is_session());
        assert_eq!(back.open_session(), session.session.as_ref());
        let archived = Run {
            archived: true,
            ..back
        };
        assert!(archived.open_session().is_none());
    }

    #[test]
    fn workspace_display_name_defaults_and_rename_decodes() {
        let legacy: WorkspaceSettings = serde_json::from_str(
            r#"{"workspace_id":"root:c:/w","base_branches":[],"min_free_bytes":1}"#,
        )
        .unwrap();
        assert_eq!(legacy.display_name, None);
        assert!(!serde_json::to_string(&legacy)
            .unwrap()
            .contains("display_name"));
        let named = WorkspaceSettings {
            display_name: Some("Booking".into()),
            ..legacy
        };
        let back: WorkspaceSettings =
            serde_json::from_str(&serde_json::to_string(&named).unwrap()).unwrap();
        assert_eq!(back, named);
        let command: Command = serde_json::from_str(
            r#"{"kind":"workspace-rename","workspace_id":"root:c:/w","name":"Booking"}"#,
        )
        .unwrap();
        assert!(matches!(command, Command::WorkspaceRename { name, .. } if name == "Booking"));
    }

    #[test]
    fn knowledge_types_round_trip_and_legacy_snapshots_have_none() {
        let legacy: Snapshot = serde_json::from_str(
            r#"{"cursor":0,"runs":[],"workspaces":[],"stages":[],"agents":[],"panes":[],
                "attention":[],"artifacts":[],"attempts":[],"messages":[]}"#,
        )
        .unwrap();
        assert!(legacy.knowledge.is_empty() && legacy.knowledge_proposals.is_empty());
        let command: Command = serde_json::from_str(
            r#"{"kind":"knowledge-propose","run_id":"run-1","section":"test",
                "title":"Unit tests","body":"npm test","reason":"had to find it"}"#,
        )
        .unwrap();
        assert!(matches!(
            command,
            Command::KnowledgePropose {
                section: KnowledgeSection::Test,
                retire: false,
                target: None,
                ..
            }
        ));
        for section in KnowledgeSection::ORDER {
            let json = serde_json::to_string(&section).unwrap();
            assert_eq!(json, format!("\"{}\"", section.as_str()));
            assert_eq!(KnowledgeSection::parse(section.as_str()), Some(section));
        }
        assert_eq!(
            KnowledgeSection::parse(" Test "),
            Some(KnowledgeSection::Test)
        );
        assert_eq!(KnowledgeSection::parse("nope"), None);
        let entry = KnowledgeEntry {
            pinned: false,
            id: KnowledgeId("kn-1".into()),
            workspace_id: "root:c:/w".into(),
            section: KnowledgeSection::Run,
            title: "Start".into(),
            body: "node dev.cjs".into(),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: None,
            status: KnowledgeStatus::Active,
            version: 1,
            author: KnowledgeAuthor::user(),
            accepted_by: None,
            source: KnowledgeSource::default(),
            created_at: "1".into(),
            updated_at: "1".into(),
            verified_at: "1".into(),
            stale: None,
            anchors: Default::default(),
            origin: None,
            landed_version: None,
            needs_review: None,
            retired_reason: None,
            verified_evidence: None,
            scope: None,
            verified_by: None,
            released: None,
            release_asked: None,
        };
        let back: KnowledgeEntry =
            serde_json::from_str(&serde_json::to_string(&entry).unwrap()).unwrap();
        assert_eq!(back, entry);
    }

    /// `scope` on knowledge commands is a patch: absent keeps, `null`
    /// widens to the workspace, a scope narrows to a plan.
    #[test]
    fn knowledge_command_scope_is_absent_null_or_a_plan() {
        let scope_of = |json: &str| match serde_json::from_str::<Command>(json).unwrap() {
            Command::KnowledgePropose { scope, .. } | Command::KnowledgeWrite { scope, .. } => {
                scope
            }
            other => panic!("{other:?}"),
        };
        let propose = r#"{"kind":"knowledge-propose","run_id":"run-1","section":"test","title":"t","reason":"r""#;
        assert_eq!(scope_of(&format!("{propose}}}")), None);
        assert_eq!(
            scope_of(&format!(r#"{propose},"scope":null}}"#)),
            Some(None)
        );
        assert_eq!(
            scope_of(&format!(
                r#"{propose},"scope":{{"run_id":"run-2","on_land":"retire"}}}}"#
            )),
            Some(Some(KnowledgeScope {
                run_id: RunId("run-2".into()),
                on_land: KnowledgeOnLand::Retire,
            }))
        );
        let write = r#"{"kind":"knowledge-write","workspace_id":"w","section":"other","scope":{"run_id":"run-3"}}"#;
        assert_eq!(
            scope_of(write),
            Some(Some(KnowledgeScope {
                run_id: RunId("run-3".into()),
                on_land: KnowledgeOnLand::Review,
            }))
        );
        // Serialized: absent stays absent, null stays null.
        for json in [
            format!("{propose}}}"),
            format!(r#"{propose},"scope":null}}"#),
        ] {
            let command: Command = serde_json::from_str(&json).unwrap();
            let back = serde_json::to_value(&command).unwrap();
            let again: Command = serde_json::from_value(back).unwrap();
            assert_eq!(
                scope_of(&serde_json::to_string(&again).unwrap()),
                scope_of(&json)
            );
        }
        assert_eq!(
            KnowledgeOnLand::parse(" Retire "),
            Some(KnowledgeOnLand::Retire)
        );
        assert_eq!(KnowledgeOnLand::parse("keep"), None);
    }

    #[test]
    fn run_create_bases_and_repo_branches_decode() {
        let legacy: Command =
            serde_json::from_str(r#"{"kind":"run-create","name":"n","root":"C:/w"}"#).unwrap();
        assert!(
            matches!(legacy, Command::RunCreate { base_branches, workspace_name: None, .. } if base_branches.is_empty())
        );
        let named: Command = serde_json::from_str(
            r#"{"kind":"run-create","name":"n","root":"C:/w","workspace_name":"Booking"}"#,
        )
        .unwrap();
        assert!(
            matches!(&named, Command::RunCreate { workspace_name: Some(name), .. } if name == "Booking")
        );
        let with_bases: Command = serde_json::from_str(
            r#"{"kind":"run-create","name":"n","root":"C:/w","base_branches":[{"repo":"api","base_branch":"develop","create_local":true}]}"#,
        )
        .unwrap();
        let Command::RunCreate { base_branches, .. } = with_bases else {
            panic!("run-create");
        };
        assert_eq!(
            base_branches,
            [RepoBase {
                repo: "api".into(),
                base_branch: "develop".into(),
                create_local: true
            }]
        );
        // Stored bases never carry the request-only flag.
        let stored = RepoBase {
            create_local: false,
            ..base_branches[0].clone()
        };
        assert!(!serde_json::to_string(&stored)
            .unwrap()
            .contains("create_local"));
        let by_root: Command =
            serde_json::from_str(r#"{"kind":"repo-branches","root":"C:/w"}"#).unwrap();
        assert!(matches!(
            by_root,
            Command::RepoBranches {
                root: Some(_),
                workspace_id: None,
                run_id: None
            }
        ));
    }

    #[test]
    fn agent_cli_recognizes_binary_names_and_paths() {
        assert_eq!(AgentCli::from_binary("omp"), Some(AgentCli::Omp));
        #[cfg(windows)]
        assert_eq!(
            AgentCli::from_binary(r"C:\tools\Claude.EXE"),
            Some(AgentCli::Claude)
        );
        assert_eq!(AgentCli::from_binary("Claude.exe"), Some(AgentCli::Claude));
        assert_eq!(
            AgentCli::from_binary("/usr/local/bin/claude"),
            Some(AgentCli::Claude)
        );
        assert_eq!(AgentCli::from_binary(""), None);
        assert_eq!(AgentCli::from_binary("cmd"), None);
    }
}
