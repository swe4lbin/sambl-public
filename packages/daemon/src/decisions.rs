//! Decision capture (docs/coordinator-like-orchestrator.md part 2, ADR-008
//! amendment of 2026-11-21): what the user decides in any plan or session
//! reaches the workspace's Coordinator.
//!
//! **Who records.** The daemon, when the user or a paired device answers a
//! brief ([`Daemon::record_brief_decision`]); never for an agent's or the
//! orchestrator's answer, a permission prompt, a credentials or login
//! brief (the answer may hold a secret), a daemon item (its answer is an
//! action) or a release brief (it sends its own messages). Any agent, and
//! the user, by `sambl decision record` (`DecisionRecord`).
//!
//! **Delivery.** Each record is journaled (`DecisionRecorded`) and sent to
//! the Coordinator as a `user_decision` daemon message, whatever it
//! subscribes to; not urgent. A record from the Coordinator's own pane or
//! brief is journaled only: no loops.
//!
//! **Dedupe.** A record whose source already has a brief-answer record
//! adds to it (`adds_to`) and goes as an addendum. Otherwise the same
//! source and kind, or the same workspace, kind and normalized text,
//! within [`DECISION_DEDUPE_DAYS`] is "already recorded" and sends nothing.

use crate::role_panes::role_run_id;
use crate::{Daemon, DaemonError};
use sambl_wire::*;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// Longest subject text of a `user_decision` message, in characters.
const SUBJECT_TEXT_MAX: usize = 120;

fn rejected(message: impl Into<String>) -> DaemonError {
    DaemonError::Rejected(message.into())
}

/// `text` on one line, cut to `max` characters (marked when cut).
fn one_line(text: &str, max: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line,
    }
}

/// `DecisionRecord`, as given.
pub(crate) struct NewDecision {
    pub(crate) kind: DecisionKind,
    pub(crate) text: String,
    pub(crate) quote: Option<String>,
    pub(crate) source: Option<String>,
    pub(crate) run_id: Option<RunId>,
    pub(crate) workspace_id: Option<String>,
    pub(crate) by: Option<String>,
}

impl NewDecision {
    /// From a `DecisionRecord` (panics on any other command).
    pub(crate) fn from_command(command: Command) -> Self {
        let Command::DecisionRecord {
            decision_kind,
            text,
            quote,
            source,
            run_id,
            workspace_id,
            by,
        } = command
        else {
            unreachable!("not a decision-record");
        };
        Self {
            kind: decision_kind,
            text,
            quote,
            source,
            run_id,
            workspace_id,
            by,
        }
    }
}

/// What recording did: a new record, or the existing one it repeats.
pub(crate) enum Recorded {
    New {
        decision: RecordedDecision,
        seqs: Vec<u64>,
    },
    Already(RecordedDecision),
}

impl Recorded {
    pub(crate) fn seqs(self) -> Vec<u64> {
        match self {
            Recorded::New { seqs, .. } => seqs,
            Recorded::Already(_) => Vec::new(),
        }
    }

    /// The answer of `DecisionRecord`.
    pub(crate) fn to_json(&self) -> serde_json::Value {
        match self {
            Recorded::New { decision, seqs } => serde_json::json!({
                "id": decision.id,
                "seqs": seqs,
                "message_id": decision.message_id,
                "adds_to": decision.adds_to,
                "workspace_id": decision.workspace_id,
            }),
            Recorded::Already(decision) => serde_json::json!({
                "already": decision.id,
                "seqs": [],
                "workspace_id": decision.workspace_id,
            }),
        }
    }
}

/// Why the daemon does not record the user's answer to `brief`, or `None`.
fn brief_not_recorded(brief: &Brief) -> Option<&'static str> {
    let kind = brief.kind.as_deref().unwrap_or_default();
    if kind == BRIEF_KIND_PERMISSION {
        Some("a permission prompt")
    } else if kind == BRIEF_KIND_CREDENTIALS || kind == BRIEF_KIND_LOGIN {
        Some("its answer may hold a secret")
    } else if brief.from == BRIEF_FROM_DAEMON {
        Some("a daemon item: its answer is an action")
    } else if kind == BRIEF_KIND_RELEASE || kind == BRIEF_KIND_RELEASE_FAILED {
        Some("a release brief sends its own messages")
    } else {
        None
    }
}

/// One line for the user's answer to `brief`: the title, the option picked
/// (and whether it was the recommendation), checked items and the free
/// text. `None` when the answer says nothing.
pub(crate) fn brief_answer_text(brief: &Brief, answer: &BriefAnswer) -> Option<String> {
    let mut parts = Vec::new();
    for block in &brief.blocks {
        match block {
            BriefBlock::Choice {
                options,
                recommended,
            } => {
                let Some(choice) = answer.choice.as_deref() else {
                    continue;
                };
                let label = options
                    .iter()
                    .find(|option| option.id == choice)
                    .map_or(choice, |option| option.label.as_str());
                let note = match recommended.as_deref() {
                    Some(id) if id == choice => " (the recommendation)",
                    Some(_) => " (not the recommendation)",
                    None => "",
                };
                parts.push(format!("{label}{note}"));
            }
            BriefBlock::Checklist { items, .. } if !answer.checked.is_empty() => {
                let checked: Vec<&str> = items
                    .iter()
                    .filter(|item| answer.checked.contains(&item.id))
                    .map(|item| item.label.as_str())
                    .collect();
                if !checked.is_empty() {
                    parts.push(format!("checked: {}", checked.join(", ")));
                }
            }
            _ => {}
        }
    }
    if parts.is_empty() {
        if let Some(choice) = answer.choice.as_deref() {
            parts.push(choice.to_string());
        }
    }
    if let Some(text) = answer
        .text
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        if crate::knowledge::secret_findings(text).is_empty() {
            parts.push(format!("\"{}\"", one_line(text, DECISION_TEXT_MAX)));
        } else {
            parts.push("(free text left out: it looks like a secret)".into());
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(format!(
        "{}: {}",
        one_line(&brief.title, 200),
        parts.join("; ")
    ))
}

impl Daemon {
    /// `DecisionList`: recorded decisions, oldest first.
    pub(crate) fn decision_list(
        &self,
        workspace_id: Option<&str>,
        since: Option<&str>,
    ) -> Result<Vec<RecordedDecision>, DaemonError> {
        let since = since
            .map(|since| {
                since
                    .trim()
                    .parse::<u64>()
                    .map_err(|_| rejected(format!("since takes epoch ms, not '{since}'")))
            })
            .transpose()?;
        Ok(self
            .journal
            .decisions()?
            .into_iter()
            .filter(|decision| workspace_id.is_none_or(|id| decision.workspace_id == id))
            .filter(|decision| {
                since.is_none_or(|since| decision.at.parse::<u64>().unwrap_or(0) >= since)
            })
            .collect())
    }

    /// `DecisionRecord`: check, dedupe, journal and send.
    pub(crate) fn record_decision(&mut self, new: NewDecision) -> Result<Recorded, DaemonError> {
        let text = one_line(&new.text, usize::MAX);
        if text.is_empty() {
            return Err(rejected("decision record needs --text"));
        }
        let quote = new
            .quote
            .as_deref()
            .map(str::trim)
            .filter(|quote| !quote.is_empty())
            .map(str::to_string);
        for (what, value) in [("text", Some(&text)), ("quote", quote.as_ref())] {
            if value.is_some_and(|value| value.chars().count() > DECISION_TEXT_MAX) {
                return Err(rejected(format!(
                    "the decision's {what} is longer than {DECISION_TEXT_MAX} characters: record the gist and quote the key words"
                )));
            }
        }
        let mut found: Vec<&str> = crate::knowledge::secret_findings(&text);
        if let Some(quote) = &quote {
            for label in crate::knowledge::secret_findings(quote) {
                if !found.contains(&label) {
                    found.push(label);
                }
            }
        }
        if !found.is_empty() {
            return Err(rejected(format!(
                "the decision looks like it contains a secret ({}): record where it lives (file and variable name, vault item), never its value",
                found.join(", ")
            )));
        }
        let by = new
            .by
            .as_deref()
            .map(str::trim)
            .filter(|by| !by.is_empty())
            .map(str::to_string);
        let source = new
            .source
            .as_deref()
            .map(str::trim)
            .filter(|source| !source.is_empty())
            .map(str::to_string);
        // The source's run, when it names one.
        let source_run = match source.as_deref() {
            None => None,
            Some(id) if id.starts_with("brief-") => self
                .journal
                .brief(id)?
                .ok_or_else(|| rejected(format!("unknown brief {id}")))?
                .run_id
                .clone(),
            Some(id) if id.starts_with("message-") => Some(
                self.journal
                    .message(id)?
                    .ok_or_else(|| rejected(format!("unknown message {id}")))?
                    .run_id,
            ),
            Some(id) => {
                return Err(rejected(format!(
                    "--source takes a brief-… or message-… ID, not '{id}'"
                )))
            }
        };
        let agent_run = match by.as_deref().filter(|by| by.starts_with("agent-")) {
            Some(agent) => self
                .journal
                .agent(&AgentId(agent.to_string()))?
                .map(|agent| agent.run_id),
            None => None,
        };
        let run_id = new
            .run_id
            .filter(|run| !run.0.trim().is_empty())
            .or(source_run)
            .or(agent_run.clone());
        let workspace_id = match &run_id {
            Some(run) => self
                .workspace_of_run(run)
                .ok_or_else(|| rejected(format!("unknown plan or session {}", run.0)))?,
            None => {
                let workspace = new
                    .workspace_id
                    .filter(|id| !id.trim().is_empty())
                    .ok_or_else(|| {
                        rejected(
                            "decision record needs --run <plan or session> or --workspace <id>",
                        )
                    })?;
                self.known_workspace_id(&workspace)?;
                workspace
            }
        };
        let origin = if by.is_some() {
            DecisionOrigin::Agent
        } else {
            DecisionOrigin::User
        };
        let now = Self::now_millis();
        let recent: Vec<RecordedDecision> = self
            .journal
            .decisions()?
            .into_iter()
            .filter(|decision| decision.workspace_id == workspace_id)
            .filter(|decision| {
                decision
                    .at
                    .parse::<u64>()
                    .is_ok_and(|at| now.saturating_sub(at) <= DECISION_DEDUPE_DAYS * DAY_MS)
            })
            .collect();
        let normalized = normalized_decision_text(&text);
        if let Some(same) = recent.iter().find(|decision| {
            decision.origin != DecisionOrigin::BriefAnswer
                && decision.kind == new.kind
                && ((source.is_some() && decision.source == source)
                    || normalized_decision_text(&decision.text) == normalized)
        }) {
            return Ok(Recorded::Already(same.clone()));
        }
        let adds_to = source.as_ref().and_then(|source| {
            recent
                .iter()
                .rev()
                .find(|decision| {
                    decision.origin == DecisionOrigin::BriefAnswer
                        && decision.source.as_ref() == Some(source)
                })
                .map(|decision| decision.id.clone())
        });
        // No loops: the Coordinator's own record stays with it.
        let recorder_run = agent_run.or_else(|| run_id.clone());
        let own = recorder_run
            .and_then(|run| self.role_of_run(&run))
            .is_some_and(|role| role.id == COORDINATOR_ROLE && role.workspace_id == workspace_id);
        let decision = RecordedDecision {
            id: self.fresh_id("dec"),
            workspace_id,
            run_id,
            kind: new.kind,
            text,
            quote,
            source,
            origin,
            by: by.unwrap_or_else(|| "user".into()),
            adds_to,
            message_id: None,
            at: now.to_string(),
        };
        let (decision, seqs) = self.journal_decision(decision, !own)?;
        Ok(Recorded::New { decision, seqs })
    }

    /// The user's (or a paired device's) answer to `brief`, recorded as a
    /// decision for the Coordinator (from `record_answer`). Answers by
    /// anyone else, and briefs whose answers are no decision, are skipped.
    pub(crate) fn record_brief_decision(
        &mut self,
        brief: &Brief,
        answer: &BriefAnswer,
        by: BriefResponder,
        by_id: Option<&str>,
    ) -> Result<Vec<u64>, DaemonError> {
        if !matches!(by, BriefResponder::User | BriefResponder::Device) {
            return Ok(Vec::new());
        }
        if let Some(why) = brief_not_recorded(brief) {
            tracing::debug!(brief = %brief.id, why, "brief answer not recorded as a decision");
            return Ok(Vec::new());
        }
        let Some(run_id) = brief.run_id.clone() else {
            return Ok(Vec::new());
        };
        let Some(workspace_id) = self.workspace_of_run(&run_id) else {
            return Ok(Vec::new());
        };
        let Some(text) = brief_answer_text(brief, answer) else {
            return Ok(Vec::new());
        };
        // The Coordinator's own brief: its answer was typed into its pane.
        let own = self
            .role_of_run(&run_id)
            .is_some_and(|role| role.id == COORDINATOR_ROLE);
        let decision = RecordedDecision {
            id: self.fresh_id("dec"),
            workspace_id,
            run_id: Some(run_id),
            kind: DecisionKind::Decision,
            text,
            quote: None,
            source: Some(brief.id.clone()),
            origin: DecisionOrigin::BriefAnswer,
            by: match by {
                BriefResponder::Device => by_id.unwrap_or("user").to_string(),
                _ => "user".into(),
            },
            adds_to: None,
            message_id: None,
            at: Self::now_millis().to_string(),
        };
        Ok(self.journal_decision(decision, !own)?.1)
    }

    fn known_workspace_id(&self, workspace_id: &str) -> Result<(), DaemonError> {
        let known = self
            .journal
            .runs()?
            .iter()
            .any(|run| crate::workspace_key(&run.root, &run.id) == workspace_id)
            || self.journal.role(workspace_id, COORDINATOR_ROLE)?.is_some();
        if known {
            Ok(())
        } else {
            Err(rejected(format!("unknown workspace {workspace_id}")))
        }
    }

    /// Journal `decision` and, when `send`, send it to the workspace's
    /// Coordinator as a `user_decision` message.
    fn journal_decision(
        &mut self,
        mut decision: RecordedDecision,
        send: bool,
    ) -> Result<(RecordedDecision, Vec<u64>), DaemonError> {
        let mut seqs = Vec::new();
        let message = if send {
            seqs.extend(self.ensure_coordinator(&decision.workspace_id)?);
            let message = self.decision_message(&decision);
            decision.message_id = Some(message.id.clone());
            Some(message)
        } else {
            None
        };
        seqs.push(self.journal.append(&Event::DecisionRecorded {
            decision: decision.clone(),
        })?);
        if let Some(message) = message {
            seqs.push(self.journal.append(&Event::MessageCreated {
                message: message.clone(),
            })?);
            seqs.extend(self.deliver_to_role(&message)?);
        }
        tracing::info!(
            decision = %decision.id,
            workspace = %decision.workspace_id,
            kind = decision.kind.as_str(),
            sent = decision.message_id.is_some(),
            "decision recorded"
        );
        Ok((decision, seqs))
    }

    /// The `user_decision` message for `decision`.
    fn decision_message(&mut self, decision: &RecordedDecision) -> OrchestrationMessage {
        let plan = decision
            .run_id
            .as_ref()
            .and_then(|run| self.run_by_id(run))
            .filter(|run| !run.id.0.starts_with(ROLE_RUN_PREFIX));
        let place = match &plan {
            Some(run) if run.is_session() => format!("session \"{}\" ({})", run.title, run.id.0),
            Some(run) => format!("plan \"{}\" ({})", run.title, run.id.0),
            None => "no plan".into(),
        };
        let kind = decision.kind.as_str();
        let subject = match &decision.adds_to {
            Some(first) => format!(
                "User {kind}, adds to {first} ({place}): {}",
                one_line(&decision.text, SUBJECT_TEXT_MAX)
            ),
            None => format!(
                "User {kind} ({place}): {}",
                one_line(&decision.text, SUBJECT_TEXT_MAX)
            ),
        };
        let mut body = format!(
            "{}: a {kind} of the user, in {place}.\n{}\n",
            decision.id, decision.text
        );
        if let Some(quote) = &decision.quote {
            body.push_str(&format!("Their words: \"{quote}\"\n"));
        }
        if let Some(source) = &decision.source {
            body.push_str(&format!("Source: {source}\n"));
        }
        let origin = match decision.origin {
            DecisionOrigin::BriefAnswer => "Sambl, from the user's brief answer",
            DecisionOrigin::Agent => "an agent, from what the user told it",
            DecisionOrigin::User => "the user",
        };
        body.push_str(&format!("Recorded by {} ({origin}).\n", decision.by));
        if let Some(first) = &decision.adds_to {
            body.push_str(&format!(
                "It adds to {first}, the brief answer it came from: read the two together.\n"
            ));
        }
        body.push_str("Save it under Rules and promises or Decisions in your state file (one rule once: update its line, never add a second); ask the user when it conflicts with a saved rule.");
        OrchestrationMessage {
            id: self.fresh_id("message"),
            run_id: match &plan {
                Some(run) => run.id.clone(),
                None => role_run_id(&decision.workspace_id, COORDINATOR_ROLE),
            },
            from: BRIEF_FROM_DAEMON.into(),
            to: COORDINATOR_ROLE.into(),
            message_type: USER_DECISION_MESSAGE.into(),
            subject,
            body,
            stage_id: None,
            attempt_id: None,
            created_at: Self::now_millis().to_string(),
            attention_id: None,
            queued_for: None,
            delivered_at: None,
            undeliverable: None,
            route: None,
        }
    }
}
