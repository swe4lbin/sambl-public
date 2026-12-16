//! The app API (docs/remote-access.md, "App API"): phone-sized reads under
//! `/app/`, the `/stream` frames a resuming client asks for, and what the
//! daemon tells a client it supports (`GET /app/capabilities`).
//!
//! Every read answers with the journal `cursor` it was read at: a client
//! opens `/stream?since=<cursor>` and refetches a read only when a frame's
//! [`StreamScope`] says it changed. Additive like the rest of the wire: a
//! client checks [`AppCapabilities::features`] before it uses a feature.

use crate::{
    AgentId, AttentionItem, Brief, Check, ClaudeAccountSource, ClaudeAccountStatus,
    OrchestrationMessage, PaneId, Run, RunId, RunKind, RunStatus, Stage, StageAttempt, StageId,
    StageKind, StageStatus, UsageSnapshot, UserContact,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Version of the `/app/` endpoints and `/stream` frames below; bumped only
/// for a change an older app could misread.
pub const APP_API_VERSION: u32 = 1;

/// Capabilities of this build's app API, announced in
/// [`AppCapabilities::features`] next to [`crate::FEATURES`].
///
/// - `app-reads`: `GET /app/inbox`, `/app/conversations`,
///   `/app/conversations/<run>/messages`, `/app/plans`, `/app/plans/<run>`,
///   `/app/agents`.
/// - `stream-resume`: `/stream` event frames carry `id:`, a reopen resumes
///   from `Last-Event-ID` or `since=`, and a cursor the daemon cannot
///   resume from gets an `event: reset` frame ([`StreamReset`]).
/// - `stream-slim`: `/stream?slim=1` sends [`StreamHint`] frames instead of
///   whole events, an `event: hello` frame ([`StreamHello`]) on open and
///   `event: ping` frames ([`StreamPing`]) as heartbeats (`heartbeat=`).
/// - `durable-request-replay`: a paired device's `/cmd` with a
///   `request_id` is applied once even across a daemon restart: its answer
///   is kept in the journal for [`AppLimits::request_replay_keep_secs`].
/// - `gzip`: the remote listener compresses answers for a client that
///   sends `Accept-Encoding: gzip`.
/// - `etag`: `/app/` reads carry an `ETag`; `If-None-Match` gets a 304.
/// - `agent-replies`: agents' turn-end replies are journaled as
///   [`crate::AGENT_REPLY_MESSAGE`] chat lines.
/// - `pair-token`: `POST /pair` answers the device token in its body.
/// - `app-checks`: `GET /app/checks`, and a plan card's `now`,
///   `stages_proposed` and `check_failed`.
/// - `chat-attachments`: `POST /app/attachments?run=<run>` saves a file
///   sent with a chat message (any paired device) and answers its path on
///   the daemon's machine and a `url` that serves it back when it is an
///   image; `/remote/whoami` says `attachment_max_mb`.
pub const APP_FEATURES: &[&str] = &[
    "app-reads",
    "stream-resume",
    "stream-slim",
    "durable-request-replay",
    "gzip",
    "etag",
    "agent-replies",
    "pair-token",
    "app-checks",
    "chat-attachments",
];

/// `GET /app/capabilities`: open on both listeners (no token), so an app
/// can tell a too-old daemon before it pairs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AppCapabilities {
    /// [`crate::PROTOCOL_VERSION`]: send it as `X-Sambl-Protocol`.
    pub protocol_version: u32,
    /// [`APP_API_VERSION`].
    pub app_api_version: u32,
    /// "sambld <version>".
    pub daemon: String,
    /// [`crate::FEATURES`] and [`APP_FEATURES`].
    pub features: Vec<String>,
    pub limits: AppLimits,
}

/// Page sizes and stream timing the daemon applies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AppLimits {
    /// Chat lines per page when `limit` is not given.
    pub messages_page_default: u32,
    /// Most chat lines per page, whatever `limit` asks.
    pub messages_page_max: u32,
    /// Most briefs `/app/inbox` lists (most urgent and newest first).
    pub inbox_max: u32,
    /// Newest checks a plan's detail carries.
    pub plan_checks_max: u32,
    /// Most finished checks `/app/checks` lists after the running ones.
    #[serde(default)]
    pub checks_max: u32,
    /// Seconds between `/stream` heartbeats by default, and the range
    /// `heartbeat=` is clamped to.
    pub stream_heartbeat_secs: u32,
    pub stream_heartbeat_min_secs: u32,
    pub stream_heartbeat_max_secs: u32,
    /// Most events a slim stream replays after a resume; further behind,
    /// it sends `event: reset` instead.
    pub stream_resume_max_gap: u64,
    /// The `retry:` the stream announces, in ms.
    pub stream_retry_ms: u32,
    /// How long a device's `/cmd` answer is kept for a resend.
    pub request_replay_keep_secs: u64,
}

/// `GET /app/inbox`: the open briefs for the user and the open attention
/// items, nothing else.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AppInbox {
    pub cursor: u64,
    /// Open briefs to the user, most urgent first, then newest.
    pub briefs: Vec<Brief>,
    /// How many more open briefs there are past [`AppLimits::inbox_max`].
    #[serde(default)]
    pub more: u64,
    pub attention: Vec<AttentionItem>,
}

/// Who the user talks to in a conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AppConversationKind {
    /// A workspace's Coordinator (its role's run).
    Role,
    /// A plan's orchestrator.
    Plan,
    /// A session's agent.
    Session,
}

/// Which side a chat line is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ChatSide {
    User,
    Agent,
}

/// Where a line the user sent is, from the message's own fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ChatDelivery {
    /// Journaled; not typed yet and not queued.
    Sent,
    /// Waits for its sleeping or busy recipient (`queued_for`).
    Queued,
    /// Typed into the recipient's pane (`delivered_at`).
    Delivered,
    /// Never delivered (`undeliverable`, e.g. "recipient finished").
    Undeliverable,
}

impl ChatDelivery {
    pub fn of(message: &OrchestrationMessage) -> ChatDelivery {
        if message.undeliverable.is_some() {
            ChatDelivery::Undeliverable
        } else if message.delivered_at.is_some() {
            ChatDelivery::Delivered
        } else if message.queued_for.is_some() {
            ChatDelivery::Queued
        } else {
            ChatDelivery::Sent
        }
    }
}

/// One line of a conversation.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AppChatLine {
    pub side: ChatSide,
    /// The user's lines only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<ChatDelivery>,
    pub message: OrchestrationMessage,
}

/// A conversation in the chat list.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AppConversation {
    /// The run the lines are in: the role's, plan's or session's run ID.
    pub run_id: RunId,
    pub kind: AppConversationKind,
    pub title: String,
    /// `to` of a `message-send` from the user: "role:coordinator",
    /// "orchestrator", or the session's live agent (none: nobody to write to).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient: Option<String>,
    /// `workspace_key` of the conversation's run.
    pub workspace_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_name: Option<String>,
    /// The agent the user talks to, when one is live.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<AgentId>,
    /// That agent's turn runs (its activity is "working").
    #[serde(default)]
    pub working: bool,
    /// Open briefs to the user from this run.
    #[serde(default)]
    pub needs_you: u32,
    /// The newest line, for the preview and the time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<AppChatLine>,
}

/// `GET /app/conversations`: Coordinators first, then plans, then sessions.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AppConversations {
    pub cursor: u64,
    pub conversations: Vec<AppConversation>,
}

/// `GET /app/conversations/<run>/messages?before=<message id>&limit=<n>&with=<recipient>`:
/// one page of a conversation, oldest first.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AppMessagesPage {
    pub cursor: u64,
    pub run_id: RunId,
    pub lines: Vec<AppChatLine>,
    /// Older lines exist: ask again with `before` set to the first line's
    /// message id.
    pub more_before: bool,
}

/// A plan in the plan list.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AppPlanCard {
    pub run_id: RunId,
    pub title: String,
    pub status: RunStatus,
    pub kind: RunKind,
    pub workspace_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<RunId>,
    #[serde(default)]
    pub paused: bool,
    pub stages_total: u32,
    pub stages_done: u32,
    /// Attempts created or running.
    pub attempts_running: u32,
    /// Open briefs to the user from this plan.
    pub needs_you: u32,
    /// Stages an agent proposed that wait for the user to accept them.
    #[serde(default)]
    pub stages_proposed: u32,
    /// The step the plan is on, for the list's "Now" line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub now: Option<AppPlanNow>,
    /// The plan's newest check failed (or timed out): the command that
    /// failed, else the check's id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_failed: Option<String>,
    /// Its latest news (epoch ms): the newest message, attempt start or
    /// finish, or open brief of the run, as the desktop's `newsAt` reads
    /// them (heartbeats are not news). The plan list orders by it as the
    /// desktop does. Always sent, `null` when nothing happened yet: a card
    /// without the key comes from an older daemon, whose order the app keeps.
    #[serde(default)]
    pub news_at: Option<String>,
    /// A repo the plan changed has not landed (the desktop's land phase
    /// "ready" once every step is done): a finished plan stays among the
    /// active ones until it lands.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unlanded: bool,
    /// `Run::last_user_contact`, with contact not journaled yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_user_contact: Option<UserContact>,
    /// `Run::contact_recorded`: a missing contact means never, not unknown.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub contact_recorded: bool,
    /// `Run::kept`: the user's keep pin.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub kept: bool,
}

/// The step a plan is on: the first running stage, else the first blocked,
/// else the first failed, else the next accepted queued one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AppPlanNow {
    pub stage_id: StageId,
    pub title: String,
    pub kind: StageKind,
    pub status: StageStatus,
    /// 1-based place in the plan's pipeline (proposed stages count).
    pub number: u32,
    /// The worker of its active attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<AgentId>,
    /// When its active attempt started (epoch ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
}

/// `GET /app/plans`: plans and open sessions that are not archived.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AppPlans {
    pub cursor: u64,
    pub plans: Vec<AppPlanCard>,
    /// Claude usage as the snapshot's `usage` (per account its 5-hour and
    /// weekly readings and its largest 5-hour plan shares), at most 8
    /// accounts and 10 plans each; absent before the first reading and
    /// from older daemons. `Command::Usage` has the full breakdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<UsageSnapshot>,
    /// The registered Claude accounts and their state, as the snapshot's
    /// (read-only on the phone); absent from older daemons.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub claude_accounts: Vec<ClaudeAccountStatus>,
}

/// `GET /app/plans/<run>`: one plan with what its screen shows.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AppPlanDetail {
    pub cursor: u64,
    pub run: Run,
    pub stages: Vec<Stage>,
    /// Each stage's newest attempt, and every attempt still active.
    pub attempts: Vec<StageAttempt>,
    /// Older attempts left out.
    #[serde(default)]
    pub omitted_attempts: u64,
    /// The newest checks, at most [`AppLimits::plan_checks_max`].
    pub checks: Vec<Check>,
    #[serde(default)]
    pub omitted_checks: u64,
    /// Open briefs to the user from this plan.
    pub briefs: Vec<Brief>,
    pub agents: Vec<AppAgentCard>,
    /// The Claude account the plan's fresh Claude sessions start under,
    /// sent only while more than one account is enabled (the screen names
    /// it then); absent from older daemons.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_account: Option<AppClaudeAccount>,
}

/// A plan's Claude account as its screen names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AppClaudeAccount {
    pub id: String,
    pub label: String,
    /// Where the choice comes from: the plan itself, or what it inherits.
    pub source: ClaudeAccountSource,
    /// The plan's "Stay on this account".
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stay: bool,
}

/// What a live agent is to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AppAgentRole {
    Coordinator,
    Orchestrator,
    Worker,
    Session,
}

/// A live agent and its pane.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AppAgentCard {
    pub agent_id: AgentId,
    pub pane_id: PaneId,
    /// The pane's title.
    pub title: String,
    pub role: AppAgentRole,
    pub run_id: RunId,
    pub run_title: String,
    /// The agent CLI the pane runs ("claude", "omp", "codex"; a shell's
    /// binary for a plain terminal), when its pane records it. The phone's
    /// agent search matches it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli: Option<String>,
    /// The label of the Claude account the pane's session runs under, sent
    /// only while more than one account is enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_account: Option<String>,
    /// "working" or "waiting", when the daemon tracks its turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    /// Since when (epoch ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_since: Option<u64>,
    /// The pane sleeps (a message wakes it, so does `pane-wake`). No agent
    /// runs in a sleeping pane: its card's `agent_id` is the pane's id and
    /// `activity_since` says since when it sleeps.
    #[serde(default)]
    pub sleeping: bool,
    /// The PTY's own size (columns × rows) as the desktop last set it: the
    /// phone shows the terminal at this size and never resizes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cols: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<u16>,
}

/// `GET /app/agents`: every live agent of a plan, session or role that is
/// not archived, then their sleeping panes.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AppAgents {
    pub cursor: u64,
    pub agents: Vec<AppAgentCard>,
}

/// A check in the check list, with the names its row shows.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AppCheckCard {
    pub check: Check,
    pub run_title: String,
    /// The title of the check's stage, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_name: Option<String>,
}

/// `GET /app/checks`: the running checks (oldest first), then the newest
/// finished ones, at most [`AppLimits::checks_max`], of plans and sessions
/// that are not archived.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AppChecks {
    pub cursor: u64,
    pub checks: Vec<AppCheckCard>,
}

/// Which `/app/` read an event changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum StreamScope {
    /// Briefs and attention items: `/app/inbox`.
    Inbox,
    /// Messages: the run's conversation and `/app/conversations`.
    Chat,
    /// Plans, stages, attempts, checks: `/app/plans`, the run's detail and
    /// `/app/checks`.
    Plans,
    /// Agents and panes: `/app/agents`.
    Agents,
    /// Nothing the app reads (settings, roles, knowledge, devices).
    Other,
}

impl StreamScope {
    /// The scope of an event by its `kind`.
    pub fn of_kind(kind: &str) -> StreamScope {
        let prefix = |p: &str| kind.starts_with(p);
        if prefix("brief-") || prefix("attention-") {
            StreamScope::Inbox
        } else if prefix("message-") {
            StreamScope::Chat
        } else if prefix("agent-") || prefix("pane-") || kind == "claude-trust-accepted" {
            StreamScope::Agents
        } else if [
            "run-",
            "stage-",
            "attempt-",
            "plan-",
            "check-",
            "session-",
            "workspace-archived",
            "artifact-",
        ]
        .iter()
        .any(|p| prefix(p))
        {
            StreamScope::Plans
        } else {
            StreamScope::Other
        }
    }
}

/// `/stream?slim=1` event frame (`id: <seq>`, no event name): what changed,
/// not the event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StreamHint {
    pub seq: u64,
    /// The event's `kind` ("message-created", "brief-answered", ...).
    pub kind: String,
    pub scope: StreamScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// The changed row's id (brief, message, attempt, check, stage), when
    /// the event names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

/// `event: hello`, the first frame of a slim stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StreamHello {
    /// Where the stream starts: events after it follow.
    pub cursor: u64,
    /// The journal's newest seq at open.
    pub head: u64,
    pub heartbeat_secs: u32,
    pub app_api_version: u32,
}

/// `event: ping`, a slim stream's heartbeat: a client that sees none for
/// about two heartbeats reopens the stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StreamPing {
    pub head: u64,
}

/// `event: reset`: the stream cannot go on from the asked cursor; it goes
/// on from `cursor` instead, and the client refetches its reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StreamReset {
    /// "ahead": the cursor is past the journal (another journal, or a
    /// restored one); "gap": more than [`AppLimits::stream_resume_max_gap`]
    /// events behind.
    pub reason: String,
    pub cursor: u64,
    pub head: u64,
}

/// One root for the schema: every app API type, so one generated module
/// carries them all.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AppApi {
    pub capabilities: Option<AppCapabilities>,
    pub inbox: Option<AppInbox>,
    pub conversations: Option<AppConversations>,
    pub messages: Option<AppMessagesPage>,
    pub plans: Option<AppPlans>,
    pub plan: Option<AppPlanDetail>,
    pub agents: Option<AppAgents>,
    pub checks: Option<AppChecks>,
    pub hint: Option<StreamHint>,
    pub hello: Option<StreamHello>,
    pub ping: Option<StreamPing>,
    pub reset: Option<StreamReset>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_kinds_map_to_the_read_they_change() {
        assert_eq!(StreamScope::of_kind("brief-answered"), StreamScope::Inbox);
        assert_eq!(
            StreamScope::of_kind("attention-cleared"),
            StreamScope::Inbox
        );
        assert_eq!(StreamScope::of_kind("message-delivered"), StreamScope::Chat);
        assert_eq!(
            StreamScope::of_kind("attempt-heartbeat"),
            StreamScope::Plans
        );
        assert_eq!(StreamScope::of_kind("check-finished"), StreamScope::Plans);
        assert_eq!(StreamScope::of_kind("pane-slept"), StreamScope::Agents);
        assert_eq!(StreamScope::of_kind("agent-spawned"), StreamScope::Agents);
        assert_eq!(StreamScope::of_kind("remote-write"), StreamScope::Other);
        assert_eq!(StreamScope::of_kind("role-woke"), StreamScope::Other);
    }

    #[test]
    fn delivery_follows_the_message_fields() {
        let mut message: OrchestrationMessage = serde_json::from_value(serde_json::json!({
            "id": "message-1", "run_id": "run-1", "from": "user", "to": "orchestrator",
            "message_type": "message", "subject": "", "body": "hi", "stage_id": null,
            "attempt_id": null, "created_at": "1",
        }))
        .unwrap();
        assert_eq!(ChatDelivery::of(&message), ChatDelivery::Sent);
        message.queued_for = Some(PaneId("pane-1".into()));
        assert_eq!(ChatDelivery::of(&message), ChatDelivery::Queued);
        message.delivered_at = Some("2".into());
        assert_eq!(ChatDelivery::of(&message), ChatDelivery::Delivered);
        message.undeliverable = Some("recipient finished".into());
        assert_eq!(ChatDelivery::of(&message), ChatDelivery::Undeliverable);
    }
}
