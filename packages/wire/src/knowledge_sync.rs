//! Workspace knowledge in step with the base branch
//! (docs/subplans-and-workspace-knowledge.md, "Knowledge and the base
//! branch"): an entry proposed on a plan branch follows its code until the
//! plan lands, entries declare what they depend on (`paths` and anchors), and
//! every landing reviews all active knowledge against what changed.

use crate::{KnowledgeAuthor, KnowledgeEntry, KnowledgeId, KnowledgeSection, RunId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Where an entry came from when it was proposed in a checkout whose commit
/// its plan's base does not contain yet. Until the plan lands, only the
/// origin plan and its subplans see the entry; a plan whose base contains
/// `commit` sees it too. Entries written by the user, or proposed from a
/// checkout the base already contains, have no origin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgeOrigin {
    pub run_id: RunId,
    /// Multi-repo workspaces: the repo of `commit`, relative to the root;
    /// `""` otherwise.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo: String,
    /// The proposer's checkout HEAD when it proposed.
    pub commit: String,
    /// Unix millis the origin plan landed `commit`; from then on the entry
    /// is workspace-wide.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landed_at: Option<String>,
}

impl KnowledgeOrigin {
    /// Not landed yet: the entry is still limited to its plan.
    pub fn pending(&self) -> bool {
        self.landed_at.is_none()
    }
}

/// What happens to a plan-scoped entry when its plan lands or is archived.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum KnowledgeOnLand {
    /// Retired automatically, with the reason journaled.
    Retire,
    /// Listed in the plan's landing review: promote it to the workspace or
    /// retire it.
    #[default]
    Review,
}

impl KnowledgeOnLand {
    pub fn as_str(self) -> &'static str {
        match self {
            KnowledgeOnLand::Retire => "retire",
            KnowledgeOnLand::Review => "review",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "retire" => Some(KnowledgeOnLand::Retire),
            "review" => Some(KnowledgeOnLand::Review),
            _ => None,
        }
    }
}

/// Knowledge that only matters to one plan (how to mock an endpoint that
/// exists only on its branch, notes valid until it lands): only that plan
/// and its subplans see it, and it expires when the plan lands or is
/// archived. Entries without a scope are workspace-wide.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgeScope {
    pub run_id: RunId,
    #[serde(default)]
    pub on_land: KnowledgeOnLand,
}

/// Active plan-scoped entries one plan may have (workspace-wide entries
/// have no cap): they expire with their plan.
pub const KNOWLEDGE_PLAN_ACTIVE_MAX: usize = 15;

/// Serde helper for patch fields: absent = `None` (keep), `null` =
/// `Some(None)` (clear), a value = `Some(Some(value))`.
pub fn deserialize_patch<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Declared links of an entry besides its `paths`: what the landing review
/// matches against a plan's changes. Never inferred from the body.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgeAnchors {
    /// CLI verbs the entry uses, e.g. `sambl plan edit`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cli: Vec<String>,
    /// Setting keys, e.g. `memory_limit_mb`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<String>,
    /// Scripts and commands, e.g. `pnpm --dir packages/ui install` or
    /// `packages/ui/scripts/shots.mjs`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<String>,
}

impl KnowledgeAnchors {
    pub fn is_empty(&self) -> bool {
        self.cli.is_empty() && self.settings.is_empty() && self.commands.is_empty()
    }

    /// Every anchor as `(kind, value)`, kind `cli`, `setting` or `command`.
    pub fn all(&self) -> Vec<(&'static str, &str)> {
        let mut out: Vec<(&'static str, &str)> = Vec::new();
        out.extend(self.cli.iter().map(|value| ("cli", value.as_str())));
        out.extend(
            self.settings
                .iter()
                .map(|value| ("setting", value.as_str())),
        );
        out.extend(
            self.commands
                .iter()
                .map(|value| ("command", value.as_str())),
        );
        out
    }
}

/// Sections whose proposals must declare at least one path or anchor.
pub const KNOWLEDGE_LINKED_SECTIONS: [KnowledgeSection; 3] = [
    KnowledgeSection::Setup,
    KnowledgeSection::Run,
    KnowledgeSection::Test,
];

/// Above this many active entries, a landing review's read-and-judge group
/// is limited to the sections the plan touched (see `KnowledgeReview`).
pub const KNOWLEDGE_REVIEW_READ_ALL_MAX: usize = 100;

/// Set on an entry a closed landing review left unreviewed; cleared when the
/// entry is verified or rewritten.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgeNeedsReview {
    pub run_id: RunId,
    /// The landed plan's title when the review closed.
    pub plan_title: String,
    pub review_id: String,
    /// Unix millis the review closed.
    pub since: String,
}

/// What made Sambl open a knowledge review.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum KnowledgeReviewTrigger {
    /// The plan landed.
    #[default]
    Landing,
    /// The plan's final verification passed before landing.
    FinalVerification,
}

/// Which review an entry gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum KnowledgeReviewGroup {
    /// A declared link (path, anchor, risky glob, test command) matches the
    /// changes: run the entry's command or check on the landed code.
    ReVerify,
    /// Read the entry and judge whether it still holds.
    Read,
    /// Scoped to the landed plan (`on_land: review`): promote it to the
    /// workspace or retire it. Left unreviewed, it is retired when the
    /// review closes.
    PlanScoped,
}

/// What the reviewer did with one entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum KnowledgeReviewOutcome {
    /// Verified without evidence: still true.
    Unchanged,
    /// Verified with evidence of running its command or check.
    ReVerified,
    /// A replacement was proposed.
    Updated,
    /// A retirement was proposed, or the entry was retired.
    Retired,
    /// Nothing recorded before the review closed.
    Unreviewed,
    /// A plan-scoped entry made workspace-wide (a replacement without
    /// scope was proposed or accepted).
    Promoted,
}

impl KnowledgeReviewOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            KnowledgeReviewOutcome::Unchanged => "unchanged",
            KnowledgeReviewOutcome::ReVerified => "re-verified",
            KnowledgeReviewOutcome::Updated => "updated",
            KnowledgeReviewOutcome::Retired => "retired",
            KnowledgeReviewOutcome::Unreviewed => "unreviewed",
            KnowledgeReviewOutcome::Promoted => "promoted",
        }
    }
}

/// One entry of a knowledge review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgeReviewItem {
    pub entry_id: KnowledgeId,
    pub section: KnowledgeSection,
    pub title: String,
    /// The entry's version when the review opened.
    pub version: u32,
    pub group: KnowledgeReviewGroup,
    /// Why it must be re-verified: `path local-dev/dev.cjs`, `cli sambl plan
    /// edit`, `setting memory_limit_mb`, `command pnpm shots`, `risky
    /// packages/journal`, `test command cargo test`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matched: Vec<String>,
    /// Proposed on this plan's branch (its origin is the reviewed plan) and
    /// not scoped: the reviewer also judges whether it is still useful to
    /// other plans after landing, and retires it if not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub proposed_here: bool,
    /// Set when the review closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<KnowledgeReviewOutcome>,
    /// The evidence (re-verified), the reason (retired) or the proposal
    /// (updated).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One plan tip a review covers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgeReviewCommit {
    /// Repo relative to the workspace root; `""` for a single-repo workspace.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo: String,
    pub base_branch: String,
    /// The base before the plan's changes (the merge base, or the base tip
    /// before landing).
    pub from: String,
    /// The reviewed code: the plan tip, or the base after landing.
    pub to: String,
}

/// The review of every active knowledge entry after a plan landed (or its
/// final verification passed before landing): one task for the plan's
/// orchestrator, closed with per-entry outcomes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KnowledgeReview {
    /// `kr-N`.
    pub id: String,
    pub run_id: RunId,
    pub workspace_id: String,
    pub plan_title: String,
    #[serde(default)]
    pub trigger: KnowledgeReviewTrigger,
    pub opened_at: String,
    pub commits: Vec<KnowledgeReviewCommit>,
    /// Changed files, workspace-relative, at most `KNOWLEDGE_REVIEW_FILES_MAX`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed_files: Vec<String>,
    #[serde(default)]
    pub changed_files_total: usize,
    /// Identifiers and CLI flags on added or removed lines (`fn`, `struct`,
    /// fields, `--flags`), a short list for the reviewer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed_symbols: Vec<String>,
    /// Re-verify entries first, then read-and-judge ones.
    pub items: Vec<KnowledgeReviewItem>,
    /// Active entries left out of the read group because the workspace has
    /// more than `KNOWLEDGE_REVIEW_READ_ALL_MAX` of them.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub skipped: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_by: Option<KnowledgeAuthor>,
    /// Workarounds this plan made obsolete, as the reviewer listed them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub obsolete_workarounds: Vec<String>,
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

/// Most changed files a review records.
pub const KNOWLEDGE_REVIEW_FILES_MAX: usize = 200;

impl KnowledgeReview {
    pub fn is_open(&self) -> bool {
        self.closed_at.is_none()
    }

    /// Items of `group`.
    pub fn group(&self, group: KnowledgeReviewGroup) -> impl Iterator<Item = &KnowledgeReviewItem> {
        self.items.iter().filter(move |item| item.group == group)
    }
}

/// Whether `entry` is scoped to one plan (and its subplans).
pub fn knowledge_plan_scoped(entry: &KnowledgeEntry) -> bool {
    entry.scope.is_some()
}

/// Whether `entry` is limited to its origin plan (proposed on a plan branch
/// that has not landed).
pub fn knowledge_pending_landing(entry: &KnowledgeEntry) -> bool {
    entry.origin.as_ref().is_some_and(KnowledgeOrigin::pending)
}
