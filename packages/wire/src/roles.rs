//! Standing roles (ADR-008): a workspace's standing responsibilities next to
//! its plans. A role has a charter, a versioned state file (its memory) and
//! an address (`role:<slug>`). Every workspace has the built-in Coordinator
//! (`role:coordinator`). Roles are journaled (`RoleCreated`, `RoleEdited`,
//! `RoleStateSaved`); the snapshot carries each role with its latest state,
//! and `RoleStateHistory` gives every version with its diff on demand.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::RunId;

/// The Coordinator's role ID: one per workspace, created by the daemon.
pub const COORDINATOR_ROLE: &str = "role:coordinator";

/// Address prefix of a role ID.
pub const ROLE_PREFIX: &str = "role:";

/// Longest role slug (the part after `role:`), in characters.
pub const ROLE_SLUG_MAX: usize = 40;

/// Longest role name, in characters.
pub const ROLE_NAME_MAX: usize = 60;

/// Longest charter, in bytes (8 KiB since the Coordinator's charter v2 of
/// 2026-11-22 passed 4 KiB).
pub const ROLE_CHARTER_MAX: usize = 8 * 1024;

/// Longest Facts and Open items of a state file together, in bytes
/// (ADR-008 section 3, amended 2026-11-21): a save over it is refused, so
/// the role prunes them. Rules and promises and Decisions do not count.
pub const ROLE_STATE_MAX: usize = 32 * 1024;

/// Rules and promises past this many bytes get a hint on the role page
/// (every fresh conversation carries them); never a refusal.
pub const ROLE_RULES_HINT: usize = 16 * 1024;

/// Live Decisions past this many are archived at the role's next wake
/// (`RoleDecisionsArchived`), the newest [`ROLE_DECISIONS_KEEP`] staying.
pub const ROLE_DECISIONS_LIVE_MAX: usize = 60;

/// Live Decisions an archive leaves in the state file.
pub const ROLE_DECISIONS_KEEP: usize = 40;

/// Events a role may subscribe to (ADR-008 section 4). A subscription is
/// one of these, optionally with `:<argument>` (`check-failed:after-landing`,
/// `daily:08:00`).
pub const ROLE_SUBSCRIPTIONS: [&str; 8] = [
    "plan-landed",
    "plan-created",
    "plan-archived",
    "check-failed",
    "check-host-down",
    "paths-landed",
    "brief-escalated",
    "daily",
];

/// Default wake batching window, in minutes.
pub const ROLE_BATCH_MINUTES: u32 = 5;

/// Days after which a fact counts as stale unless it says otherwise.
pub const ROLE_STALE_AFTER_DAYS: u32 = 7;

/// Default idle minutes after which an awake role pane sleeps again (not
/// the orchestrator's 10: every wake starts a fresh conversation anyway).
pub const ROLE_IDLE_MINUTES: u32 = 2;

/// Default local time (`HH:MM`) a keep-awake role pane is replaced by a
/// fresh conversation each day.
pub const ROLE_REFRESH_AT: &str = "04:00";

/// Default completed turns of unknown size (their agent reported no
/// conversation size: omp, or a transcript the hook could not read) after
/// which a keep-awake role pane is replaced by a fresh conversation (its
/// state file read back first): the backstop of [`ROLE_REFRESH_TOKENS`].
pub const ROLE_REFRESH_TURNS: u32 = 40;

/// Default conversation size in tokens (as its agent reported at a turn's
/// end) at which a keep-awake role pane is replaced by a fresh
/// conversation (decided 2026-11-21, brief-311854).
pub const ROLE_REFRESH_TOKENS: u64 = 100_000;

/// `Role::memory_dir` values besides an absolute path: Claude Code's
/// auto-memory folder for the workspace root, or none.
pub const ROLE_MEMORY_AUTO: &str = "auto";
pub const ROLE_MEMORY_OFF: &str = "off";

/// The smallest `refresh_tokens`: a fresh Claude Code conversation starts
/// near 20k tokens, so a lower size would refresh it after every turn.
pub const ROLE_REFRESH_TOKENS_MIN: u64 = 30_000;

/// Why a role woke (`RoleWake::reason`): its keep-awake pane started, was
/// restarted after its agent exited, was refreshed daily, at
/// `refresh_tokens` conversation size or after `refresh_turns` turns of
/// unknown size, or onto another Claude account at a limit, or the user
/// woke it.
pub const ROLE_WAKE_STARTED: &str = "started";
pub const ROLE_WAKE_RESTARTED: &str = "restarted-after-exit";
pub const ROLE_WAKE_DAILY_REFRESH: &str = "daily-refresh";
pub const ROLE_WAKE_SIZE_REFRESH: &str = "size-refresh";
pub const ROLE_WAKE_TURN_REFRESH: &str = "turn-refresh";
/// Refreshed onto another Claude account because its own is at its limit
/// or switch threshold (docs/investigations/2026-12-multi-account.md,
/// "Switching").
pub const ROLE_WAKE_ACCOUNT_REFRESH: &str = "account-refresh";
pub const ROLE_WAKE_USER: &str = "user-wake";

/// Prefix of a role pane's run ID (`role-<slug>-<workspace hash>`): a role
/// is no plan, but its pane, messages and briefs carry this ID where they
/// would carry a run's, and `SAMBL_RUN_ID` holds it in the role's pane.
pub const ROLE_RUN_PREFIX: &str = "role-";

/// Prefix of a role pane's ID (`pane-role-<slug>-<workspace hash>`).
pub const ROLE_PANE_PREFIX: &str = "pane-role-";

/// A message forwarded or routed more often than this is held by the loop
/// guard (ADR-008 section 7).
pub const ROLE_MAX_HOPS: u32 = 3;

/// More messages than this between the same two roles in an hour are held
/// by the loop guard.
pub const ROLE_PAIR_MAX_PER_HOUR: usize = 20;

/// Default daily budgets (ADR-008 section 6): the Coordinator's, then every
/// other role's.
pub const COORDINATOR_BUDGET_WAKES: u32 = 40;
pub const COORDINATOR_BUDGET_TOKENS: u64 = 1_500_000;
pub const ROLE_BUDGET_WAKES: u32 = 20;
pub const ROLE_BUDGET_TOKENS: u64 = 500_000;

fn batch_minutes() -> u32 {
    ROLE_BATCH_MINUTES
}

fn stale_after_days() -> u32 {
    ROLE_STALE_AFTER_DAYS
}

fn idle_minutes() -> u32 {
    ROLE_IDLE_MINUTES
}

fn refresh_at() -> String {
    ROLE_REFRESH_AT.into()
}

fn refresh_turns() -> u32 {
    ROLE_REFRESH_TURNS
}

fn refresh_tokens() -> u64 {
    ROLE_REFRESH_TOKENS
}

/// The full role ID of `id`: `coordinator` and `role:coordinator` are the
/// same role. Trimmed and lowercased.
pub fn role_id(id: &str) -> String {
    let id = id.trim().to_lowercase();
    if id.starts_with(ROLE_PREFIX) {
        id
    } else {
        format!("{ROLE_PREFIX}{id}")
    }
}

/// The slug of a role ID (`coordinator` of `role:coordinator`).
pub fn role_slug(id: &str) -> &str {
    id.strip_prefix(ROLE_PREFIX).unwrap_or(id)
}

/// A standing role of a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Role {
    /// `role:<slug>`, unique per workspace.
    pub id: String,
    pub workspace_id: String,
    /// One line, at most [`ROLE_NAME_MAX`] characters.
    pub name: String,
    /// What the role owns, decides and must ask the user about. Markdown, at
    /// most [`ROLE_CHARTER_MAX`] bytes.
    pub charter: String,
    /// Events that wake the role ([`ROLE_SUBSCRIPTIONS`]).
    #[serde(default)]
    pub subscriptions: Vec<String>,
    /// A role wakes at most once per this many minutes for what collected,
    /// unless a message is urgent.
    #[serde(default = "batch_minutes")]
    pub batch_minutes: u32,
    /// The model its pane runs; `None` = the default (the workspace's agent
    /// and model for the Coordinator, a smaller model for other roles).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Wakes a day before further wakes wait for the user.
    pub budget_wakes: u32,
    /// Tokens a day before further wakes wait for the user.
    pub budget_tokens: u64,
    /// Facts older than this many days are stale unless they set `stale:`.
    #[serde(default = "stale_after_days")]
    pub stale_after_days: u32,
    /// Idle minutes after which the role's awake pane sleeps again.
    #[serde(default = "idle_minutes")]
    pub idle_minutes: u32,
    /// One live pane, always awake (ADR-008 amendment of 2026-11-15):
    /// started once the daemon serves, restarted after its agent exits,
    /// replaced by a fresh conversation at `refresh_at`, at `refresh_tokens`
    /// conversation size and after `refresh_turns` turns of unknown size,
    /// never put to sleep when idle. `None` (roles
    /// journaled before it) means on for the Coordinator and off for other
    /// roles; the journal fills it in when it reads a role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_awake: Option<bool>,
    /// Local time `HH:MM` a keep-awake pane is refreshed each day.
    #[serde(default = "refresh_at")]
    pub refresh_at: String,
    /// Completed turns whose conversation size is unknown after which a
    /// keep-awake pane is refreshed: the backstop of `refresh_tokens`.
    #[serde(default = "refresh_turns")]
    pub refresh_turns: u32,
    /// Conversation size in tokens (reported at a turn's end) at which a
    /// keep-awake pane is refreshed. Roles journaled before it get
    /// [`ROLE_REFRESH_TOKENS`].
    #[serde(default = "refresh_tokens")]
    pub refresh_tokens: u64,
    /// The Claude Code auto-memory folder the role shares (ADR-008
    /// amendment part 3, option A of brief-316917): [`ROLE_MEMORY_AUTO`]
    /// (Claude Code's folder for the workspace root, the one the
    /// workspace's Claude Code orchestrators use), [`ROLE_MEMORY_OFF`] or
    /// an absolute path. A Claude Code pane starts with it as
    /// `autoMemoryDirectory`; an omp pane's brief names it. `None` (roles
    /// journaled before it) means auto for the Coordinator and off for
    /// other roles; the journal fills it in when it reads a role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_dir: Option<String>,
    /// The built-in Coordinator: created by the daemon, never removed.
    #[serde(default)]
    pub builtin: bool,
    /// "user", "daemon" or the creating agent's ID.
    pub created_by: String,
    /// Epoch milliseconds, like every daemon timestamp.
    pub created_at: String,
    pub updated_at: String,
    /// The latest saved state file; `None` until the first save. Events
    /// carry none (the state has its own `RoleStateSaved`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<RoleState>,
    /// The role's latest wake (`RoleWoke`); `None` until its first. Events
    /// carry none, like `state`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_wake: Option<RoleWake>,
    /// The role's synthetic run ID (`role-<slug>-<hash>`), which its pane
    /// (`pane-<run id>`), its outgoing messages and its briefs carry. Set
    /// in snapshots only, for clients; events and the journal carry none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<RunId>,
}

impl Role {
    /// Whether the role keeps one live pane awake: `keep_awake`, else on
    /// for the Coordinator only.
    pub fn keeps_awake(&self) -> bool {
        self.keep_awake.unwrap_or(self.id == COORDINATOR_ROLE)
    }

    /// The role's `memory_dir`: as set, else auto for the Coordinator and
    /// off for other roles.
    pub fn memory_dir_setting(&self) -> &str {
        match &self.memory_dir {
            Some(dir) => dir,
            None if self.id == COORDINATOR_ROLE => ROLE_MEMORY_AUTO,
            None => ROLE_MEMORY_OFF,
        }
    }
}

/// One wake of a role (ADR-008 section 4): a fresh conversation in the
/// role's pane, briefed with its charter, state file and waiting messages.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RoleWake {
    /// Epoch milliseconds.
    pub at: String,
    pub pane_id: String,
    pub agent_id: String,
    /// The messages its brief handed over, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<String>,
    /// The state version its brief showed (0: none saved yet). The next
    /// wake shows the user's edits after it.
    #[serde(default)]
    pub state_version: u32,
    /// Woken at once for an urgent message rather than at the end of its
    /// batch window.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub urgent: bool,
    /// Why a keep-awake role started ([`ROLE_WAKE_STARTED`] and the other
    /// `ROLE_WAKE_*`); `None` for a wake for messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The local date (`YYYY-MM-DD`) of the wake and the role's wakes on
    /// that date so far, this one included: what `budget_wakes` counts.
    /// Empty and 0 in wakes journaled before them.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub day: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub day_wakes: u32,
    /// The role was told about the state file's Rules and promises section
    /// (at this wake or an earlier one), or already had it: the one-time
    /// note after the upgrade of 2026-11-21 is not given again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rules_note: bool,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

/// One saved version of a role's state file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RoleState {
    /// 1 for the first save, one more for every save after.
    pub version: u32,
    /// The state file: an optional `## Rules and promises`, then
    /// `## Facts`, `## Decisions`, `## Open items`.
    pub body: String,
    /// "user" or the saving agent's ID.
    pub by: String,
    /// Epoch milliseconds.
    pub at: String,
    /// Set when this version restores an older one (`RoleRevert`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverted_from: Option<u32>,
}

/// What a line of a state diff is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RoleDiffKind {
    /// The `## ` heading of the section the next changes are in.
    Heading,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RoleDiffLine {
    pub kind: RoleDiffKind,
    pub text: String,
}

/// One version in `RoleStateHistory`, with what it changed against the
/// version before it (everything added for the first).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RoleStateVersion {
    #[serde(flatten)]
    pub state: RoleState,
    pub diff: Vec<RoleDiffLine>,
}

/// Decisions moved out of a role's state file at one wake
/// (`RoleDecisionsArchived`), oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RoleDecisionsArchive {
    /// Epoch milliseconds.
    pub at: String,
    /// Each decision's lines joined by `\n`, without the leading `- `.
    pub lines: Vec<String>,
}

/// `RoleStateHistory`'s answer: every version of a role's state, newest
/// first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RoleStateHistory {
    pub workspace_id: String,
    pub role_id: String,
    pub versions: Vec<RoleStateVersion>,
    /// The Decisions archived out of the state file, oldest first: before
    /// the current version's live Decisions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub archived: Vec<RoleDecisionsArchive>,
}

/// One line of a role's log (`RoleShow` with `log`): a definition change or
/// a state save, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RoleLogEntry {
    /// Epoch milliseconds.
    pub at: String,
    /// "user", "daemon" or an agent ID.
    pub by: String,
    /// `created`, `edited`, `state-saved`, `decisions-archived` or
    /// `release-pushed`.
    pub what: String,
    pub text: String,
}

/// `RoleShow`'s answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RoleInfo {
    pub role: Role,
    /// Where the daemon writes the state file for a wake and reads it back
    /// on `role save` (absolute).
    pub state_file: String,
    /// The current state file's text: the latest version, or the empty
    /// template before the first save.
    pub state_body: String,
    /// The role's log when asked for (`log`), else empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub log: Vec<RoleLogEntry>,
    /// With `decisions`: every archived decision, oldest first, then
    /// `decisions_live`, the ones still in the state file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions_archived: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions_live: Vec<String>,
    /// The Claude Code auto-memory folder the role shares (`memory_dir`
    /// resolved, absolute); `None` when off or unresolved (auto for a
    /// workspace with no plan or session yet).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_folder: Option<String>,
}

/// `RoleSave`'s and `RoleRevert`'s answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RoleSaveResult {
    pub role_id: String,
    /// The version now current.
    pub version: u32,
    /// False when the body equals the current version (nothing journaled).
    pub saved: bool,
    #[serde(default)]
    pub seqs: Vec<u64>,
}
