//! The release train (ADR-008, "Release duty"): per workspace repo, what
//! landed on the base branch and is not on its remote yet, what a push
//! would trigger, and the after-landing checks of that work. Read without
//! network (`origin/<base>` as last fetched); a fetch only when the user
//! asks. Sambl never pushes on its own: a push follows only the user's
//! Push answer to a release brief ([`BRIEF_KIND_RELEASE`]), after the
//! daemon re-checked the tips the brief showed.

use crate::{CheckState, PendingMigration, PreviewCommit, PushTrigger, RunId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Daemon briefs: "Release <repo>: push <base> <old>..<new>" with Push and
/// Not yet. Only the user's Push pushes.
pub const BRIEF_KIND_RELEASE: &str = "release";

/// Daemon briefs: a release push that failed or was refused, for the user.
pub const BRIEF_KIND_RELEASE_FAILED: &str = "release-failed";

/// Most commits a release state lists (`ahead` counts them all).
pub const RELEASE_COMMITS_MAX: usize = 50;

/// One repo's release state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RepoRelease {
    pub workspace_id: String,
    /// Repo path below the workspace root; empty for a single-repo
    /// workspace.
    pub repo: String,
    pub base_branch: String,
    /// The local base tip; `None` when the branch cannot be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_sha: Option<String>,
    /// `origin/<base>` as last fetched; `None` when the repo has no such
    /// remote-tracking branch (never pushed, or no `origin`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_sha: Option<String>,
    /// Whether the repo has a remote named `origin`.
    #[serde(default)]
    pub has_origin: bool,
    /// Local commits `origin/<base>` lacks.
    #[serde(default)]
    pub ahead: u32,
    /// Commits of `origin/<base>` the local base lacks: a push would be
    /// refused (never forced) until they are brought in.
    #[serde(default)]
    pub behind: u32,
    /// `origin/<base>..<base>`, newest first, at most
    /// [`RELEASE_COMMITS_MAX`].
    #[serde(default)]
    pub commits: Vec<PreviewCommit>,
    /// Plans whose latest landing into this base is among `commits`.
    #[serde(default)]
    pub plans: Vec<ReleasePlan>,
    /// Workflows a push of the base runs, read at the local tip.
    #[serde(default)]
    pub push_triggers: Vec<PushTrigger>,
    /// Other CI or hosting configs present (not analysed).
    #[serde(default)]
    pub other_ci: Vec<String>,
    /// Prisma migrations added in `commits`.
    #[serde(default)]
    pub pending_migrations: Vec<PendingMigration>,
    /// The latest after-landing check of each plan in `plans`.
    #[serde(default)]
    pub checks: Vec<ReleaseCheck>,
    /// What to know before pushing: possible deploys, migrations nothing
    /// applies, failing or missing checks, a base behind its remote.
    #[serde(default)]
    pub warnings: Vec<String>,
    /// The last push Sambl made of this base.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_push: Option<ReleasePushRecord>,
    /// The repo's last release that went through (`ReleaseRecorded`), to
    /// this base or a release branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_release: Option<ReleaseRecord>,
    /// The local base tip's tree is the tree of `last_release`: nothing
    /// to release, whatever the commits ahead.
    #[serde(default)]
    pub unchanged_since_release: bool,
    /// Why the state could not be read (no such repo, Git failed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// When it was computed (epoch ms).
    #[serde(default)]
    pub computed_at: String,
}

impl RepoRelease {
    /// Whether there is landed work to push: commits ahead and none behind.
    pub fn pushable(&self) -> bool {
        self.error.is_none()
            && self.has_origin
            && self.ahead > 0
            && self.behind == 0
            && !self.unchanged_since_release
    }
}

/// A landed plan in a release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReleasePlan {
    pub run_id: RunId,
    pub title: String,
    /// The base tip its landing made.
    pub landed_to: String,
    /// Epoch ms.
    pub landed_at: String,
}

/// The latest after-landing check of a plan in a release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReleaseCheck {
    pub check_id: String,
    pub run_id: RunId,
    /// The landed tip it checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    pub status: CheckState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failing_command: Option<String>,
}

/// A push Sambl made (`ReleasePushed`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReleasePushRecord {
    pub workspace_id: String,
    pub repo: String,
    pub base_branch: String,
    /// `origin/<base>` before; empty when the remote had no such branch.
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub plans: Vec<RunId>,
    /// Who approved it: "user" or a paired device.
    pub by: String,
    /// Epoch ms.
    pub at: String,
    /// A release by SHA: the branch it pushed to (`None`: `base_branch`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_branch: Option<String>,
    /// The release brief whose Push ran it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief_id: Option<String>,
}

/// A release that went through (`ReleaseRecorded`): the push of `commit`
/// to `branch` on origin and every step after it passed. Written once per
/// repo when the whole release ended well; a release that failed or
/// stopped records nothing. No Git tag, nothing pushed for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReleaseRecord {
    pub workspace_id: String,
    /// Repo path below the workspace root; empty for a single-repo
    /// workspace.
    #[serde(default)]
    pub repo: String,
    /// The branch it pushed to: the base, or a release branch.
    pub branch: String,
    /// `origin/<branch>` before; empty when the remote had no such branch.
    #[serde(default)]
    pub from: String,
    /// The released commit.
    pub commit: String,
    /// Its tree: a later tree equal to it is unchanged since this release.
    pub tree: String,
    /// Epoch ms.
    pub at: String,
    /// Who approved it: "user" or a paired device.
    #[serde(default)]
    pub by: String,
    /// The release brief whose Push ran it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief_id: Option<String>,
    /// The newest passing check that read this repo at `tree` when it was
    /// released: the evidence later checks reuse for its commands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_id: Option<String>,
}

impl ReleaseRecord {
    /// How people name it: its brief, else its commit.
    pub fn label(&self) -> String {
        match &self.brief_id {
            Some(brief) => brief.clone(),
            None => self.commit.chars().take(7).collect(),
        }
    }
}
