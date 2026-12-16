//! Briefs: one shape for everything that needs someone. An agent raises a
//! brief (`BriefCreate`, `sambl brief ask`); a person or the orchestrator
//! answers it (`BriefAnswer`); the answer goes back to the asking agent,
//! either to a CLI waiting for it (`BriefWait`) or typed into its session.
//!
//! Journaled briefs live in the `briefs` projection. The daemon's own
//! structured attention items (base branch, low disk, landing conflicts,
//! Claude Code dialogs, agents waiting for a reply, ...) stay
//! `AttentionItem`s in the journal, so older journals read unchanged, and
//! are projected as briefs with typed actions in the snapshot
//! ([`attention_briefs`], `source: attention`). A worker question
//! (`sambl worker ask`) is a journaled brief of kind "question"; its
//! `question-<attempt>` attention item is kept as a compatibility view for
//! older clients and clears when the brief resolves.

use crate::{
    AgentId, AttentionItem, Command, PaneId, RunId, StageId, StageStatus, WaitingTone,
    ATTENTION_BASE_BRANCH, ATTENTION_CLAUDE_DIALOG, ATTENTION_CLAUDE_TRUST,
    ATTENTION_CLOUD_APPROVAL_WAITING, ATTENTION_CLOUD_CHECKS_FAILED,
    ATTENTION_CLOUD_PREFLIGHT_REFUSED, ATTENTION_CLOUD_START_FAILED,
    ATTENTION_CLOUD_START_UNCONFIRMED, ATTENTION_CLOUD_USAGE_LIMIT, ATTENTION_DAEMON_RESTARTED,
    ATTENTION_DISCOVERY_CUT_SHORT, ATTENTION_KNOWLEDGE_PROPOSALS, ATTENTION_KNOWLEDGE_SIZE,
    ATTENTION_LANDING_CONFLICT, ATTENTION_LOW_DISK, ATTENTION_MEMORY_LIMIT,
    ATTENTION_MESSAGES_WAITING, ATTENTION_NO_REPOS, ATTENTION_OVER_BUDGET, ATTENTION_PLAN_WAIT,
    ATTENTION_QUESTION, ATTENTION_SESSION_DIRTY_CHECKOUT, ATTENTION_STALE_WORKTREES,
    ATTENTION_WAITING, ATTENTION_WORKER_STALLED,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// How soon a brief needs its answer. A blocking brief of a running stage
/// shows the stage as Blocked until it resolves.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BriefUrgency {
    #[default]
    Blocking,
    Soon,
    Fyi,
}

/// Who a brief is with. A worker's brief goes to its plan's orchestrator
/// first (a subplan's to its own); the orchestrator answers it or escalates
/// it to the user, and it escalates by itself after the
/// `brief_escalation_minutes` setting. A brief for the orchestrator goes to
/// the user when its run has no orchestrator (sessions, for one).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BriefTarget {
    Orchestrator,
    #[default]
    User,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BriefStatus {
    #[default]
    Open,
    Answered,
    /// Taken back by the asker, or by the user.
    Withdrawn,
    /// Nobody is left to answer: the asking attempt ended.
    Expired,
    /// Put away without an answer by the user (`BriefDismiss`, any device);
    /// `BriefRestore` reopens it while its asker is still there.
    Dismissed,
}

/// Who answered. `Timeout`: the brief's timeout passed and its default
/// answer was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BriefResponder {
    User,
    /// A paired device (`answered_by_id` names it).
    Device,
    Orchestrator,
    /// Another agent (`answered_by_id`).
    Agent,
    Timeout,
    /// The user dismissed the brief and its default answer was taken.
    DismissedDefault,
}

/// What kind of answer a brief expects.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BriefAnswerKind {
    /// One option of the brief's choice block (`BriefAnswer.choice`), with
    /// optional free text.
    Choice,
    /// Free text (`BriefAnswer.text`).
    Text,
    /// The checked items of its checklist block (`BriefAnswer.checked`).
    Checklist,
    /// One of the brief's `actions` (`BriefAnswer.action`).
    Action,
    /// Seen; anything or nothing.
    #[default]
    Ack,
}

/// Where an answer reached its asker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BriefDelivery {
    /// A `sambl brief ask --wait` (`BriefWait`) picked it up.
    Wait,
    /// Typed into the asking agent's session (queued while it sleeps or a
    /// Claude Code dialog is open), or answered in that session already.
    Session,
}

/// Where a brief comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BriefSource {
    /// Journaled (`BriefCreated`).
    #[default]
    Journal,
    /// A daemon attention item seen as a brief; answered through its actions.
    Attention,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BriefOption {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BriefChecklistItem {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub checked: bool,
}

/// Declarative content of a brief, rendered by clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum BriefBlock {
    Markdown {
        text: String,
    },
    /// Options to pick one of; `recommended` is an option id.
    Choice {
        options: Vec<BriefOption>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recommended: Option<String>,
    },
    /// A free-text input.
    TextInput {
        #[serde(default)]
        label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
        #[serde(default)]
        multiline: bool,
    },
    Checklist {
        items: Vec<BriefChecklistItem>,
    },
    /// Unified diff text.
    Diff {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// An image: an artifact id or a `file://`/`http(s)://` URI.
    Image {
        artifact: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alt: Option<String>,
    },
    Mermaid {
        source: String,
    },
    Table {
        columns: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    /// Agent html, run by clients in a sandboxed frame: scripts run in an
    /// opaque origin with no network and answer only through one validated
    /// `sambl.answer({...})` message.
    Html {
        html: String,
    },
}

/// An answer. Which fields matter follows the brief's `answer_spec`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BriefAnswer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checked: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
}

impl BriefAnswer {
    /// One line for the asker ("B: use the cache"), "(no answer text)" when
    /// empty.
    pub fn summary(&self, brief: &Brief) -> String {
        let label = |id: &str| {
            brief
                .blocks
                .iter()
                .find_map(|block| match block {
                    BriefBlock::Choice { options, .. } => options
                        .iter()
                        .find(|option| option.id == id)
                        .map(|option| option.label.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| id.to_string())
        };
        let mut parts = Vec::new();
        if let Some(choice) = &self.choice {
            parts.push(label(choice));
        }
        if let Some(action) = &self.action {
            parts.push(
                brief
                    .actions
                    .iter()
                    .find(|candidate| candidate.id == *action)
                    .map_or_else(|| action.clone(), |candidate| candidate.label.clone()),
            );
        }
        if !self.checked.is_empty() {
            parts.push(format!("checked {}", self.checked.join(", ")));
        }
        if let Some(text) = self
            .text
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            parts.push(text.to_string());
        }
        if parts.is_empty() {
            "(no answer text)".into()
        } else {
            parts.join(": ")
        }
    }
}

/// A typed action of a projected attention brief. `command` runs when the
/// action is chosen (`BriefAnswer { action }`); `None` is for the client
/// to carry out (e.g. open the pane's terminal).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BriefAction {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Command>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recommended: bool,
}

/// What a Claude Code permission brief (`kind: permission`) asks to allow.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BriefPermission {
    /// Claude Code tool name ("Bash", "Edit", "WebFetch", ...).
    pub tool: String,
    /// The `--allowedTools` rules "Always allow" adds to this session only
    /// ("Bash(npm test:*)", "Edit").
    pub rules: Vec<String>,
}

/// A structured "needs you" request. Timestamps are epoch milliseconds.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct Brief {
    pub id: String,
    /// The plan or session (sessions are runs too) it belongs to; `None`
    /// only for daemon-wide items.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<RunId>,
    /// Set when the run is a plan-less session (the same id as the run).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_id: Option<StageId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<String>,
    /// The asking agent's id ("daemon" for projected attention items).
    pub from: String,
    /// The asking agent's pane, where its answer is typed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_id: Option<PaneId>,
    pub to: BriefTarget,
    pub urgency: BriefUrgency,
    pub title: String,
    #[serde(default)]
    pub blocks: Vec<BriefBlock>,
    pub answer_spec: BriefAnswerKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_answer: Option<BriefAnswer>,
    /// Seconds after which an open brief takes `default_answer`. Paused
    /// plans don't count down. Without a default it stays open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// When the timeout falls due (epoch ms); moved on when a plan resumes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_at: Option<String>,
    /// Best answered at a desk (a large diff, a terminal), not on a phone.
    #[serde(default)]
    pub needs_desk: bool,
    pub status: BriefStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<BriefAnswer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_by: Option<BriefResponder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_by_id: Option<String>,
    /// Who dismissed it (`status: dismissed`): the user, or a paired device
    /// (`dismissed_by_id` names it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dismissed_by: Option<BriefResponder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dismissed_by_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dismissed_at: Option<String>,
    /// Why it was withdrawn or expired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalated_at: Option<String>,
    /// Who escalated it: the orchestrator's agent id, or "daemon" when the
    /// escalation timeout passed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalated_by: Option<String>,
    /// The orchestrator's note or summary for the user, shown with the
    /// original question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalation_note: Option<String>,
    /// While with the orchestrator: when it goes to the user by itself
    /// (epoch ms); moved on when a paused plan resumes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalate_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_via: Option<BriefDelivery>,
    /// A blocking brief that set its running stage to Blocked: the status the
    /// stage returns to once no blocking brief holds it any more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_prior_status: Option<StageStatus>,
    /// "question" for `sambl worker ask`; the attention kind for projected
    /// items; one of the `BRIEF_KIND_*` kinds for briefs the daemon raises
    /// or that always need the user ([`brief_needs_user`]); else absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default)]
    pub source: BriefSource,
    /// Typed actions: projected attention briefs, and briefs the daemon
    /// raises (land, done reports).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<BriefAction>,
    /// A Claude Code permission prompt: the tool and the rules "Always
    /// allow" would add.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<Box<BriefPermission>>,
    /// Another open brief about the same thing, in snapshots only: an open
    /// permission brief and the Claude Code dialog item of its pane (the
    /// same prompt in the terminal) name each other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked: Option<String>,
}

impl Brief {
    pub fn is_open(&self) -> bool {
        self.status == BriefStatus::Open
    }

    /// Option ids of the brief's choice blocks.
    pub fn choice_ids(&self) -> Vec<&str> {
        self.blocks
            .iter()
            .flat_map(|block| match block {
                BriefBlock::Choice { options, .. } => {
                    options.iter().map(|option| option.id.as_str()).collect()
                }
                _ => Vec::new(),
            })
            .collect()
    }

    /// Why `answer` doesn't fit the brief, if it doesn't. Choices match an
    /// option id or label (case-insensitive) and are normalized to its id.
    pub fn check_answer(&self, answer: &mut BriefAnswer) -> Result<(), String> {
        if !self.is_open() {
            let status = match self.status {
                BriefStatus::Answered => "answered",
                BriefStatus::Withdrawn => "withdrawn",
                BriefStatus::Expired => "expired",
                BriefStatus::Dismissed => "dismissed",
                BriefStatus::Open => "open",
            };
            let by = match self.answered_by {
                Some(by) => format!(
                    " by {}{}",
                    serde_json::to_value(by)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_string))
                        .unwrap_or_default(),
                    self.answered_by_id
                        .as_deref()
                        .map(|id| format!(" ({id})"))
                        .unwrap_or_default()
                ),
                None => String::new(),
            };
            return Err(format!(
                "brief {} was already {status}{by}; the first answer stands",
                self.id
            ));
        }
        if let Some(choice) = answer.choice.as_deref().map(str::trim) {
            let options: Vec<&BriefOption> = self
                .blocks
                .iter()
                .flat_map(|block| match block {
                    BriefBlock::Choice { options, .. } => options.iter().collect(),
                    _ => Vec::new(),
                })
                .collect();
            if !options.is_empty() {
                let found = options
                    .iter()
                    .find(|option| option.id == choice)
                    .or_else(|| {
                        options.iter().find(|option| {
                            option.id.eq_ignore_ascii_case(choice)
                                || option.label.eq_ignore_ascii_case(choice)
                        })
                    })
                    .ok_or_else(|| {
                        format!(
                            "{choice:?} is not an option of brief {} ({})",
                            self.id,
                            options
                                .iter()
                                .map(|option| option.id.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    })?;
                answer.choice = Some(found.id.clone());
            }
        }
        let has_text = answer.text.as_deref().is_some_and(|t| !t.trim().is_empty());
        match self.answer_spec {
            BriefAnswerKind::Choice if answer.choice.is_none() && !has_text => {
                Err(format!("brief {} needs a choice", self.id))
            }
            BriefAnswerKind::Text if !has_text && answer.choice.is_none() => {
                Err(format!("brief {} needs an answer text", self.id))
            }
            BriefAnswerKind::Action => match answer.action.as_deref() {
                Some(action) if self.actions.iter().any(|a| a.id == action) => Ok(()),
                _ => Err(format!(
                    "brief {} is answered with one of its actions ({})",
                    self.id,
                    self.actions
                        .iter()
                        .map(|a| a.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
            },
            BriefAnswerKind::Checklist => {
                let items: Vec<&str> = self
                    .blocks
                    .iter()
                    .flat_map(|block| match block {
                        BriefBlock::Checklist { items } => {
                            items.iter().map(|item| item.id.as_str()).collect()
                        }
                        _ => Vec::new(),
                    })
                    .collect();
                match answer
                    .checked
                    .iter()
                    .find(|id| !items.contains(&id.as_str()))
                {
                    Some(unknown) => {
                        Err(format!("{unknown:?} is not an item of brief {}", self.id))
                    }
                    None => Ok(()),
                }
            }
            _ => Ok(()),
        }
    }

    /// What is typed into the asker's session when the answer reaches it
    /// (or, for a dismissed brief, that nobody will answer it).
    pub fn answer_prompt(&self) -> String {
        if self.status == BriefStatus::Dismissed {
            return format!("{} [{}]", dismissed_prompt(&self.title), self.id);
        }
        let answer = self
            .answer
            .as_ref()
            .map_or_else(|| "(no answer text)".to_string(), |a| a.summary(self));
        let by = match self.answered_by {
            Some(BriefResponder::Timeout) => " (its timeout passed: the default answer)",
            Some(BriefResponder::Orchestrator) => " (from the orchestrator)",
            Some(BriefResponder::DismissedDefault) => {
                " (the user dismissed it without answering: its default answer)"
            }
            _ => "",
        };
        format!(
            "Answer to your brief {}: {answer}{by} [{}]",
            self.title.trim(),
            self.id
        )
    }
}

fn attention_brief_base(item: &AttentionItem, kind: &str) -> Brief {
    Brief {
        id: item.id.clone(),
        run_id: item.run_id.clone(),
        stage_id: item.stage_id.clone(),
        attempt_id: item.attempt_id.clone(),
        from: item
            .agent_id
            .as_ref()
            .map_or_else(|| "daemon".to_string(), |agent| agent.0.clone()),
        pane_id: item.pane_id.clone(),
        to: BriefTarget::User,
        urgency: BriefUrgency::Soon,
        title: item.label.clone(),
        blocks: Vec::new(),
        answer_spec: BriefAnswerKind::Action,
        kind: Some(kind.to_string()),
        source: BriefSource::Attention,
        ..Default::default()
    }
    .routed(item.route.as_ref())
}

impl Brief {
    /// The brief as its item's route has it: with the orchestrator until
    /// escalated, and the escalation's note.
    fn routed(mut self, route: Option<&BriefRoute>) -> Self {
        if let Some(route) = route {
            self.to = route.to;
            self.escalate_at = route.escalate_at.clone();
            self.escalated_at = route.escalated_at.clone();
            self.escalated_by = route.escalated_by.clone();
            self.escalation_note = route.note.clone();
        }
        self
    }
}

/// The "Run locally" action of a cloud step's item (`StageRunLocally`).
pub const BRIEF_ACTION_RUN_LOCALLY: &str = "run-locally";
/// Action id of a `cloud-checks-failed` item's brief: the failures are
/// pre-existing, take the held result in as it is (`PlanUpdateStage` done,
/// which lands it without an intake check).
pub const BRIEF_ACTION_CLOUD_ACCEPT: &str = "cloud-accept";
/// Action id of a `cloud-start-unconfirmed` item's brief: the user found
/// no session on claude.ai, start it again (`CloudRetryUnconfirmed`).
pub const BRIEF_ACTION_CLOUD_RETRY_UNCONFIRMED: &str = "cloud-retry-unconfirmed";

fn action(
    id: impl Into<String>,
    label: impl Into<String>,
    command: Option<Command>,
) -> BriefAction {
    BriefAction {
        id: id.into(),
        label: label.into(),
        command,
        recommended: false,
    }
}

fn open_terminal() -> BriefAction {
    action("open-terminal", "Open terminal", None)
}

/// The daemon's attention items seen as briefs (`source: attention`), with
/// typed actions where one is safe. `all` is every current item: low-disk
/// offers pruning only for entries the stale-worktrees report lists, which
/// is all `WorktreePrune` accepts. Question and knowledge-proposal items are
/// left out (their briefs are journaled), and so are items without a kind
/// (merge notices).
/// Action of the `daemon-restarted` brief that wakes the panes awake before
/// the restart (`Command::PanesWakePrevious`).
pub const BRIEF_ACTION_WAKE_PREVIOUS: &str = "wake-previous";

pub fn attention_briefs(all: &[AttentionItem]) -> Vec<Brief> {
    let stale: Vec<&str> = all
        .iter()
        .filter(|item| item.kind.as_deref() == Some(ATTENTION_STALE_WORKTREES))
        .flat_map(|item| item.worktrees.iter().map(|entry| entry.path.as_str()))
        .collect();
    all.iter()
        .filter_map(|item| attention_brief(item, &stale))
        .collect()
}

fn attention_brief(item: &AttentionItem, stale: &[&str]) -> Option<Brief> {
    let kind = item.kind.as_deref()?;
    if kind == ATTENTION_QUESTION || kind == ATTENTION_KNOWLEDGE_PROPOSALS {
        return None;
    }
    let mut brief = attention_brief_base(item, kind);
    match kind {
        ATTENTION_BASE_BRANCH => {
            let run_id = item.run_id.clone()?;
            let repo = item.repo.clone().unwrap_or_default();
            brief.urgency = BriefUrgency::Blocking;
            brief.actions = item
                .base_candidates
                .iter()
                .map(|candidate| BriefAction {
                    id: format!("base:{}", candidate.branch),
                    label: candidate.branch.clone(),
                    command: Some(Command::RunSetBaseBranch {
                        run_id: run_id.clone(),
                        repo: repo.clone(),
                        base_branch: candidate.branch.clone(),
                        create_local: candidate.remote_only,
                    }),
                    recommended: candidate.recommended,
                })
                .collect();
        }
        ATTENTION_LOW_DISK | ATTENTION_STALE_WORKTREES => {
            brief.urgency = if kind == ATTENTION_LOW_DISK {
                BriefUrgency::Blocking
            } else {
                BriefUrgency::Fyi
            };
            brief.needs_desk = true;
            let prunable: Vec<String> = item
                .worktrees
                .iter()
                .map(|entry| entry.path.clone())
                .filter(|path| stale.contains(&path.as_str()))
                .collect();
            if !prunable.is_empty() {
                brief.actions.push(action(
                    "prune-all",
                    format!("Remove {} listed worktree(s)", prunable.len()),
                    Some(Command::WorktreePrune {
                        paths: prunable.clone(),
                    }),
                ));
                brief.actions.extend(prunable.into_iter().map(|path| {
                    action(
                        format!("prune:{path}"),
                        format!("Remove {path}"),
                        Some(Command::WorktreePrune { paths: vec![path] }),
                    )
                }));
            }
        }
        ATTENTION_LANDING_CONFLICT => {
            brief.urgency = BriefUrgency::Blocking;
            brief.needs_desk = true;
            if let Some(run_id) = item.run_id.clone() {
                brief.actions.push(BriefAction {
                    recommended: true,
                    ..action(
                        "resolve",
                        "Open a resolution stage",
                        Some(Command::RunAddResolutionStage {
                            run_id,
                            repo: item.repo.clone(),
                        }),
                    )
                });
            }
            // Landing again needs the SHAs a fresh preview shows.
            brief
                .actions
                .push(action("retry", "Preview and land again", None));
        }
        ATTENTION_CLAUDE_DIALOG | ATTENTION_CLAUDE_TRUST => {
            brief.urgency = BriefUrgency::Blocking;
            brief.needs_desk = true;
            if !item.screen_lines.is_empty() {
                brief.blocks.push(BriefBlock::Markdown {
                    text: format!("```\n{}\n```", item.screen_lines.join("\n")),
                });
            }
            brief.actions.push(open_terminal());
        }
        ATTENTION_WAITING => {
            brief.urgency = match item.waiting {
                Some(WaitingTone::Question) => BriefUrgency::Soon,
                _ => BriefUrgency::Fyi,
            };
            // The item's label is the excerpt of its last message.
            brief.title = WAITING_TITLE.into();
            brief.blocks.push(BriefBlock::Markdown {
                text: item.label.clone(),
            });
            // A reply is typed into the agent's session as it is.
            brief.answer_spec = BriefAnswerKind::Text;
            brief.blocks.push(BriefBlock::TextInput {
                label: "Reply".into(),
                placeholder: None,
                multiline: true,
            });
            brief.actions.push(open_terminal());
        }
        ATTENTION_WORKER_STALLED => {
            let attempt_id = item.attempt_id.clone()?;
            if !item.screen_lines.is_empty() {
                brief.blocks.push(BriefBlock::Markdown {
                    text: format!("```\n{}\n```", item.screen_lines.join("\n")),
                });
            }
            brief.actions = vec![
                action(
                    "nudge",
                    "Nudge again",
                    Some(Command::AttemptNudge {
                        attempt_id: attempt_id.clone(),
                    }),
                ),
                action(
                    "restart",
                    "Restart attempt",
                    Some(Command::AttemptRestart { attempt_id }),
                ),
                open_terminal(),
            ];
        }
        // A cloud step that cannot go on in the cloud: run it here, or (a
        // usage limit) start its session again once usage is back, or (no
        // session named, none on claude.ai) start it again. Its own checks
        // failed: the item shows the failing command's last lines.
        ATTENTION_CLOUD_PREFLIGHT_REFUSED
        | ATTENTION_CLOUD_START_FAILED
        | ATTENTION_CLOUD_START_UNCONFIRMED
        | ATTENTION_CLOUD_USAGE_LIMIT
        | ATTENTION_CLOUD_APPROVAL_WAITING
        | ATTENTION_CLOUD_CHECKS_FAILED => {
            brief.urgency = BriefUrgency::Soon;
            if !item.screen_lines.is_empty() {
                brief.blocks.push(BriefBlock::Markdown {
                    text: format!(
                        "```
{}
```",
                        item.screen_lines.join(
                            "
"
                        )
                    ),
                });
            }
            if let (Some(run_id), Some(stage_id)) = (item.run_id.clone(), item.stage_id.clone()) {
                brief.actions.push(BriefAction {
                    recommended: true,
                    ..action(
                        BRIEF_ACTION_RUN_LOCALLY,
                        "Run locally",
                        Some(Command::StageRunLocally {
                            run_id,
                            stage_id,
                            reason: None,
                        }),
                    )
                });
            }
            if kind == ATTENTION_CLOUD_CHECKS_FAILED {
                if let (Some(run_id), Some(stage_id)) = (item.run_id.clone(), item.stage_id.clone())
                {
                    brief.actions.push(action(
                        BRIEF_ACTION_CLOUD_ACCEPT,
                        "Accept the result (failures pre-existing)",
                        Some(Command::PlanUpdateStage {
                            run_id,
                            stage_id,
                            status: StageStatus::Done,
                            progress: 1.0,
                            done_items: 0,
                            total_items: 0,
                        }),
                    ));
                }
            }
            if kind == ATTENTION_CLOUD_USAGE_LIMIT {
                if let Some(attempt_id) = item.attempt_id.clone() {
                    brief.actions.push(action(
                        "cloud-start-again",
                        "Start in the cloud again",
                        Some(Command::CloudStartRetry { attempt_id }),
                    ));
                }
            }
            if kind == ATTENTION_CLOUD_START_UNCONFIRMED {
                if let Some(path) = &item.log_path {
                    brief.blocks.push(BriefBlock::Markdown {
                        text: format!("What claude --cloud printed: {path}"),
                    });
                }
                if let (Some(run_id), Some(stage_id)) = (item.run_id.clone(), item.stage_id.clone())
                {
                    brief.actions.push(action(
                        BRIEF_ACTION_CLOUD_RETRY_UNCONFIRMED,
                        "No session on claude.ai: start again",
                        Some(Command::CloudRetryUnconfirmed {
                            run_id,
                            stage_id,
                            confirm_no_session: true,
                        }),
                    ));
                }
            }
        }
        // Acknowledged: hidden (dismissed) until it clears.
        ATTENTION_KNOWLEDGE_SIZE => {
            brief.urgency = BriefUrgency::Fyi;
        }
        ATTENTION_DAEMON_RESTARTED | ATTENTION_MEMORY_LIMIT | ATTENTION_OVER_BUDGET => {
            brief.urgency = BriefUrgency::Fyi;
            if kind == ATTENTION_DAEMON_RESTARTED {
                // A serving daemon counts the panes into the label, or drops
                // the action when there are none (`Snapshot::previous_panes`).
                brief.actions.push(action(
                    BRIEF_ACTION_WAKE_PREVIOUS,
                    "Wake previous panes",
                    Some(Command::PanesWakePrevious),
                ));
            }
            brief.actions.push(action(
                "dismiss",
                "Dismiss",
                Some(Command::AttentionDismiss {
                    id: item.id.clone(),
                }),
            ));
        }
        // Messages wait for a pane that is not woken for them: wake it to
        // type them in, or give up on them.
        ATTENTION_MESSAGES_WAITING => {
            if let Some(pane) = item.id.strip_prefix("messages-waiting-") {
                brief.actions.push(action(
                    "wake",
                    "Wake pane",
                    Some(Command::PaneWake {
                        pane_id: PaneId(pane.into()),
                        fresh: false,
                    }),
                ));
            }
            brief.actions.push(action(
                "discard",
                "Discard messages",
                Some(Command::AttentionDismiss {
                    id: item.id.clone(),
                }),
            ));
        }
        // Only says what happened: the plan goes on without the user.
        ATTENTION_NO_REPOS | ATTENTION_DISCOVERY_CUT_SHORT => {
            brief.urgency = BriefUrgency::Fyi;
            brief.answer_spec = BriefAnswerKind::Ack;
        }
        // Work is held until the user acts: a plan that waits for an
        // archived one, a merge or landing held by a dirty session checkout.
        ATTENTION_PLAN_WAIT | ATTENTION_SESSION_DIRTY_CHECKOUT => {
            brief.urgency = BriefUrgency::Blocking;
            brief.answer_spec = BriefAnswerKind::Ack;
        }
        // Soon: text held for a pane,
        // a failed check after landing, risky-path merges; each needs an
        // action or a decision.
        _ => {
            brief.answer_spec = BriefAnswerKind::Ack;
        }
    }
    if brief.actions.is_empty() && brief.answer_spec == BriefAnswerKind::Action {
        brief.answer_spec = BriefAnswerKind::Ack;
    }
    if let Some(dismissed) = &item.dismissed {
        brief.status = BriefStatus::Dismissed;
        brief.dismissed_by = Some(dismissed.by);
        brief.dismissed_by_id = dismissed.by_id.clone();
        brief.dismissed_at = Some(dismissed.at.clone());
        brief.updated_at = dismissed.at.clone();
    }
    Some(brief)
}

/// A dismissed attention item: hidden (a `dismissed` brief) until what it
/// is about changes, i.e. its [`attention_dismiss_key`] does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionDismissal {
    pub by: BriefResponder,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_id: Option<String>,
    pub at: String,
    /// The item's [`attention_dismiss_key`] when it was dismissed.
    pub key: String,
}

/// What an attention item is about, for its dismissal: a refresh with the
/// same key stays hidden, a changed one (new base candidates, other
/// worktrees, a new conflict or dialog) shows again. Counters that move on
/// their own (free bytes, screen lines, the route) are left out. A waiting
/// agent's item shows again at its next turn end whatever it says
/// (the daemon clears it first).
pub fn attention_dismiss_key(item: &AttentionItem) -> String {
    let kind = item.kind.as_deref().unwrap_or_default();
    let detail = match kind {
        ATTENTION_BASE_BRANCH => item
            .base_candidates
            .iter()
            .map(|candidate| candidate.branch.as_str())
            .collect::<Vec<_>>()
            .join(","),
        ATTENTION_LOW_DISK | ATTENTION_STALE_WORKTREES => item
            .worktrees
            .iter()
            .map(|entry| entry.path.as_str())
            .collect::<Vec<_>>()
            .join(","),
        ATTENTION_WORKER_STALLED => item.attempt_id.clone().unwrap_or_default(),
        // Its counts move with every write: dismissed until it clears.
        ATTENTION_KNOWLEDGE_SIZE => String::new(),
        _ => item.label.clone(),
    };
    format!(
        "{kind}|{}|{}|{detail}",
        item.repo.as_deref().unwrap_or_default(),
        item.check_id.as_deref().unwrap_or_default()
    )
}

/// What an agent is told when the user dismissed its brief without
/// answering.
pub fn dismissed_prompt(title: &str) -> String {
    format!(
        "The user dismissed your brief '{}' without answering. Continue with your best judgment, or ask again later only if you are truly blocked.",
        title.trim()
    )
}

/// The agent a projected waiting brief's reply is typed into.
pub fn waiting_reply_target(brief: &Brief) -> Option<AgentId> {
    (brief.source == BriefSource::Attention && brief.kind.as_deref() == Some(ATTENTION_WAITING))
        .then(|| AgentId(brief.from.clone()))
}

/// Title of an agent's projected waiting brief; its last message excerpt
/// is the first block.
pub const WAITING_TITLE: &str = "Waiting for your reply";

/// Choices of the [`BRIEF_KIND_PERMISSION`] brief `sambl brief permission`
/// opens for a Claude Code permission prompt; the answer's text is a note
/// back to the agent.
pub const PERMISSION_ALLOW: &str = "allow";
pub const PERMISSION_ALWAYS: &str = "always";
pub const PERMISSION_DENY: &str = "deny";

/// Link each open permission brief with the Claude Code dialog item of its
/// pane (`claude-dialog-<pane>`), both ways: the prompt the hook did not
/// answer in time is that dialog, answered in the terminal.
pub fn link_permission_dialogs(briefs: &mut [Brief]) {
    let pairs: Vec<(usize, usize)> = briefs
        .iter()
        .enumerate()
        .filter(|(_, brief)| {
            brief.is_open() && brief.kind.as_deref() == Some(BRIEF_KIND_PERMISSION)
        })
        .filter_map(|(at, brief)| {
            let dialog = crate::claude_dialog_attention_id(brief.pane_id.as_ref()?);
            let other = briefs.iter().position(|candidate| {
                candidate.source == BriefSource::Attention && candidate.id == dialog
            })?;
            Some((at, other))
        })
        .collect();
    for (permission, dialog) in pairs {
        briefs[permission].linked = Some(briefs[dialog].id.clone());
        briefs[dialog].linked = Some(briefs[permission].id.clone());
    }
}

/// Kind of the brief `sambl worker ask` opens. Its compatibility attention
/// item keeps the attempt's
/// [`crate::question_attention_id`].
pub const BRIEF_KIND_QUESTION: &str = ATTENTION_QUESTION;

/// Brief kinds that always go to the user, whoever asks
/// ([`brief_needs_user`]): approving an irreversible action, merges,
/// deploys and production migrations, credentials and logins, and
/// permission prompts.
pub const BRIEF_KIND_APPROVAL: &str = "approval";
pub const BRIEF_KIND_MERGE: &str = "merge";
pub const BRIEF_KIND_DEPLOY: &str = "deploy";
pub const BRIEF_KIND_MIGRATION: &str = "migration";
pub const BRIEF_KIND_CREDENTIALS: &str = "credentials";
pub const BRIEF_KIND_LOGIN: &str = "login";
pub const BRIEF_KIND_PERMISSION: &str = "permission";
/// Daemon briefs: "Accept N proposed stages?" (checklist of stage ids).
pub const BRIEF_KIND_PROPOSED_STAGES: &str = "proposed-stages";
/// Daemon briefs: pending workspace knowledge proposals (checklist of
/// proposal ids).
pub const BRIEF_KIND_KNOWLEDGE: &str = "knowledge-proposals";
/// Daemon briefs: "Land <plan> into <base>?" once a plan's last stage is done.
pub const BRIEF_KIND_LAND: &str = "land";
/// Daemon briefs: a worker's done report (fyi).
pub const BRIEF_KIND_DONE_REPORT: &str = "done-report";
/// Daemon briefs: "Power on <host> for check-N?" (`PowerOn::Ask`).
pub const BRIEF_KIND_CHECK_HOST_POWER_ON: &str = "check-host-power-on";
/// Daemon briefs: "Let <role> own plan <plan>?" (`RoleClaimPlan` from a
/// role).
pub const BRIEF_KIND_ROLE_CLAIM: &str = "role-claim";
/// Daemon briefs: a role did not handle its messages in time, or cannot
/// start (ADR-008 section 7).
pub const BRIEF_KIND_ROLE_ESCALATION: &str = "role-escalation";
/// Daemon briefs: "Give the Coordinator the new built-in charter lines?"
/// when the user edited its charter before a new built-in text (Apply /
/// Keep mine).
pub const BRIEF_KIND_ROLE_CHARTER: &str = "role-charter";
/// Daemon briefs: heavy work waited long for memory (one for all plans):
/// "Sleep idle panes now" or "Keep waiting".
pub const BRIEF_KIND_MEMORY_WAIT: &str = "memory-wait";
/// Daemon briefs: the Windows kernel token leak passed
/// `GlobalSettings::token_leak_warn_tokens` (fyi-like, soon): reboot soon.
pub const BRIEF_KIND_TOKEN_LEAK: &str = "token-leak";
/// `from` of briefs the daemon raises itself.
pub const BRIEF_FROM_DAEMON: &str = "daemon";

/// Kinds a person must decide, never the orchestrator.
pub const BRIEF_USER_KINDS: [&str; 18] = [
    BRIEF_KIND_APPROVAL,
    BRIEF_KIND_MERGE,
    BRIEF_KIND_DEPLOY,
    BRIEF_KIND_MIGRATION,
    BRIEF_KIND_CREDENTIALS,
    BRIEF_KIND_LOGIN,
    BRIEF_KIND_PERMISSION,
    BRIEF_KIND_PROPOSED_STAGES,
    BRIEF_KIND_KNOWLEDGE,
    BRIEF_KIND_LAND,
    BRIEF_KIND_DONE_REPORT,
    BRIEF_KIND_CHECK_HOST_POWER_ON,
    BRIEF_KIND_ROLE_CLAIM,
    BRIEF_KIND_ROLE_ESCALATION,
    BRIEF_KIND_ROLE_CHARTER,
    BRIEF_KIND_MEMORY_WAIT,
    ATTENTION_CLAUDE_DIALOG,
    ATTENTION_CLAUDE_TRUST,
];

/// Whether a brief goes straight to the user: its kind is one a person must
/// decide ([`BRIEF_USER_KINDS`]), or it is best answered at a desk.
pub fn brief_needs_user(kind: Option<&str>, needs_desk: bool) -> bool {
    needs_desk
        || kind.is_some_and(|kind| {
            BRIEF_USER_KINDS
                .iter()
                .any(|user| user.eq_ignore_ascii_case(kind.trim()))
        })
}

/// Where an attention item's brief is: with the orchestrator until it
/// escalates (with an optional note) or `escalate_at` passes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BriefRoute {
    pub to: BriefTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalate_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalated_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BaseCandidate, WorktreeEntry};

    fn choice_brief() -> Brief {
        Brief {
            id: "brief-1".into(),
            from: "agent-1".into(),
            title: "Cache?".into(),
            answer_spec: BriefAnswerKind::Choice,
            blocks: vec![BriefBlock::Choice {
                options: vec![
                    BriefOption {
                        id: "a".into(),
                        label: "Keep it".into(),
                        description: None,
                    },
                    BriefOption {
                        id: "b".into(),
                        label: "Drop it".into(),
                        description: None,
                    },
                ],
                recommended: Some("b".into()),
            }],
            ..Default::default()
        }
    }

    #[test]
    fn answers_are_checked_normalized_and_first_one_wins() {
        let mut brief = choice_brief();
        let mut answer = BriefAnswer {
            choice: Some("drop it".into()),
            ..Default::default()
        };
        brief.check_answer(&mut answer).unwrap();
        assert_eq!(answer.choice.as_deref(), Some("b"));
        let mut wrong = BriefAnswer {
            choice: Some("c".into()),
            ..Default::default()
        };
        assert!(brief
            .check_answer(&mut wrong)
            .unwrap_err()
            .contains("not an option"));
        assert!(brief
            .check_answer(&mut BriefAnswer::default())
            .unwrap_err()
            .contains("needs a choice"));

        brief.status = BriefStatus::Answered;
        brief.answered_by = Some(BriefResponder::User);
        brief.answer = Some(answer.clone());
        let again = brief.check_answer(&mut answer).unwrap_err();
        assert!(again.contains("already answered by user"), "{again}");
        assert_eq!(
            brief.answer_prompt(),
            "Answer to your brief Cache?: Drop it [brief-1]"
        );
    }

    #[test]
    fn messages_waiting_briefs_wake_the_pane_or_discard_the_messages() {
        let item = AttentionItem {
            id: "messages-waiting-pane-orch".into(),
            label: "2 messages wait for orchestrator".into(),
            kind: Some(ATTENTION_MESSAGES_WAITING.into()),
            ..Default::default()
        };
        let briefs = attention_briefs(&[item]);
        let commands: Vec<_> = briefs[0]
            .actions
            .iter()
            .map(|action| serde_json::to_value(&action.command).unwrap())
            .collect();
        assert_eq!(
            commands,
            vec![
                serde_json::json!({"kind": "pane-wake", "pane_id": "pane-orch", "fresh": false}),
                serde_json::json!({"kind": "attention-dismiss", "id": "messages-waiting-pane-orch"}),
            ]
        );
    }

    #[test]
    fn attention_items_project_as_briefs_with_typed_actions() {
        let run = RunId("run-1".into());
        let items = vec![
            AttentionItem {
                id: "base-branch-run-1".into(),
                label: "Choose a base".into(),
                run_id: Some(run.clone()),
                kind: Some(ATTENTION_BASE_BRANCH.into()),
                base_candidates: vec![BaseCandidate {
                    branch: "main".into(),
                    recommended: true,
                    remote_only: false,
                    note: String::new(),
                    warning: None,
                }],
                ..Default::default()
            },
            AttentionItem {
                id: "stale-worktrees".into(),
                label: "Stale".into(),
                kind: Some(ATTENTION_STALE_WORKTREES.into()),
                worktrees: vec![WorktreeEntry {
                    path: "C:/w/old".into(),
                    reason: "unmerged commits".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            AttentionItem {
                id: "low-disk-run-1".into(),
                label: "Low disk".into(),
                run_id: Some(run.clone()),
                kind: Some(ATTENTION_LOW_DISK.into()),
                worktrees: vec![
                    WorktreeEntry {
                        path: "C:/w/old".into(),
                        reason: "big".into(),
                        ..Default::default()
                    },
                    WorktreeEntry {
                        path: "C:/w/live".into(),
                        reason: "big".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
            AttentionItem {
                id: "question-attempt-1".into(),
                label: "?".into(),
                kind: Some(ATTENTION_QUESTION.into()),
                ..Default::default()
            },
        ];
        let briefs = attention_briefs(&items);
        assert_eq!(briefs.len(), 3, "the question has a journaled brief");
        let base = &briefs[0];
        assert_eq!(base.source, BriefSource::Attention);
        assert_eq!(base.urgency, BriefUrgency::Blocking);
        assert!(base.actions[0].recommended);
        assert!(matches!(
            &base.actions[0].command,
            Some(Command::RunSetBaseBranch { base_branch, .. }) if base_branch == "main"
        ));
        let low = &briefs[2];
        // Only what the stale report lists can be pruned.
        assert!(matches!(
            &low.actions[0].command,
            Some(Command::WorktreePrune { paths }) if paths == &vec!["C:/w/old".to_string()]
        ));
    }

    #[test]
    fn informational_items_are_fyi_and_held_work_is_blocking() {
        let urgency = |kind: &str| {
            attention_briefs(&[AttentionItem {
                id: format!("{kind}-run-1"),
                label: kind.into(),
                kind: Some(kind.into()),
                ..Default::default()
            }])[0]
                .urgency
        };
        for kind in [ATTENTION_NO_REPOS, ATTENTION_DISCOVERY_CUT_SHORT] {
            assert_eq!(urgency(kind), BriefUrgency::Fyi, "{kind}");
        }
        for kind in [ATTENTION_PLAN_WAIT, ATTENTION_SESSION_DIRTY_CHECKOUT] {
            assert_eq!(urgency(kind), BriefUrgency::Blocking, "{kind}");
        }
        for kind in [
            crate::ATTENTION_MESSAGES_WAITING,
            crate::ATTENTION_INPUT_HELD,
            crate::ATTENTION_AFTER_LANDING_CHECK,
            crate::ATTENTION_RISKY_RERUN,
            crate::ATTENTION_RISKY_CEILING,
        ] {
            assert_eq!(urgency(kind), BriefUrgency::Soon, "{kind}");
        }
    }

    #[test]
    fn an_over_budget_item_is_an_fyi_brief_the_phone_can_dismiss() {
        let item = AttentionItem {
            id: "over-budget-attempt-1".into(),
            label: "Over budget".into(),
            kind: Some(ATTENTION_OVER_BUDGET.into()),
            ..Default::default()
        };
        let briefs = attention_briefs(&[item]);
        assert_eq!(briefs[0].urgency, BriefUrgency::Fyi);
        assert!(matches!(
            &briefs[0].actions[0].command,
            Some(Command::AttentionDismiss { id }) if id == "over-budget-attempt-1"
        ));
    }
}
