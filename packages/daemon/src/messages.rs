//! Who a message can be addressed to, and reading messages back
//! (`sambl message show|list`).
//!
//! A message goes to "orchestrator", "user", an agent ID of its run, a
//! stage ID of its run or a role of its workspace (`role:<slug>`,
//! `coordinator`); an agent ID that exists nowhere and a stage ID of no plan
//! go to the Coordinator (`role_panes`), anything else is rejected when it
//! is sent ([`Daemon::check_recipient`]). An agent ID changes whenever its session
//! is relaunched; a stage ID does not: a message to a stage is resolved
//! when it is delivered, to the agent of the stage's active attempt
//! (`recipient_pane`). One sent while the stage has no live worker (none
//! yet, or it is restarting) is journaled; the next worker that comes up
//! for the stage gets it queued once ([`Daemon::queue_stage_messages`]).

use crate::{Daemon, DaemonError};
use sambl_wire::*;

/// Recipients that are neither an agent nor a stage (roles aside:
/// `role:<slug>` and `coordinator`, see `role_panes`).
const NAMED_RECIPIENTS: [&str; 2] = ["orchestrator", "user"];

/// Where a just-sent message stands, as `message-send` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Delivery {
    /// Typed into its recipient's session.
    Delivered,
    /// Waits for its recipient's pane: asleep (being woken), busy, or a
    /// Claude Code submit not yet seen; or for the next follow-up to its
    /// cloud session.
    Queued,
    /// No live recipient: journaled. A stage's next worker still gets it.
    NotRunning,
    /// For the user or the sender itself: nothing to type.
    Journaled,
    /// Nobody owns its recipient: it went to the Coordinator instead.
    Routed,
    /// The loop guard held it (ADR-008 section 7).
    Held,
}

impl Delivery {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Delivery::Delivered => "delivered",
            Delivery::Queued => "queued",
            Delivery::NotRunning => "not-running",
            Delivery::Journaled => "journaled",
            Delivery::Routed => "routed",
            Delivery::Held => "held",
        }
    }
}

impl Daemon {
    /// The stage of `run_id` that `to` names, if it names one.
    pub(crate) fn addressed_stage(
        &self,
        run_id: &RunId,
        to: &str,
    ) -> Result<Option<Stage>, DaemonError> {
        Ok(self
            .journal
            .stages_of_run(run_id)?
            .into_iter()
            .find(|stage| stage.id.0 == to))
    }

    /// The agent a message to `stage_id` goes to now: that of the stage's
    /// active attempt, once it has one.
    pub(crate) fn stage_worker(
        &self,
        run_id: &RunId,
        stage_id: &StageId,
    ) -> Result<Option<AgentId>, DaemonError> {
        Ok(self
            .active_attempt(run_id, stage_id)?
            .and_then(|attempt| attempt.agent_id))
    }

    /// Rejects a recipient that is not orchestrator or user, not an agent
    /// of `run_id` (live or not) and not one of its stages: such a message
    /// would be journaled and never reach anyone.
    pub(crate) fn check_recipient(&self, run_id: &RunId, to: &str) -> Result<(), DaemonError> {
        if NAMED_RECIPIENTS.contains(&to) || self.addressed_stage(run_id, to)?.is_some() {
            return Ok(());
        }
        let agent = AgentId(to.to_string());
        let known = self
            .journal
            .spawned_agent(&agent)?
            .is_some_and(|spawned| spawned.run_id == *run_id)
            || self
                .journal
                .attempts_of_run(run_id)?
                .iter()
                .any(|attempt| attempt.agent_id.as_ref() == Some(&agent));
        if known {
            return Ok(());
        }
        Err(DaemonError::Rejected(format!(
            "unknown recipient '{to}': not an agent of run {run}, not a stage of run {run}, not orchestrator or user (`sambl plan status --run {run}` lists its stages)",
            run = run_id.0
        )))
    }

    /// Where message `id` stands right after it was sent.
    pub(crate) fn delivery(&self, id: &str) -> Result<Delivery, DaemonError> {
        let Some(message) = self.journal.message(id)? else {
            return Ok(Delivery::Journaled);
        };
        let undeliverable = message.undeliverable.as_deref().unwrap_or_default();
        Ok(
            if undeliverable.starts_with(crate::role_panes::ROUTED_PREFIX)
                || message
                    .route
                    .as_ref()
                    .is_some_and(|route| route.routed_from.is_some())
            {
                Delivery::Routed
            } else if undeliverable.starts_with(crate::role_panes::HELD_PREFIX) {
                Delivery::Held
            } else if message.delivered_at.is_some() {
                Delivery::Delivered
            } else if message.queued_for.is_some() {
                Delivery::Queued
            } else if message.to == "user" || message.to == message.from {
                Delivery::Journaled
            } else if message.undeliverable.is_none() && self.for_cloud_session(&message)? {
                // The mailbox sends it to the session (`cloud_mailbox`).
                Delivery::Queued
            } else {
                Delivery::NotRunning
            },
        )
    }

    /// A worker came up in `pane_id` (spawned, relaunched or reused for a
    /// next stage): queue for it, once and in order, the messages to its
    /// stage that no worker got (sent while the stage had none live).
    pub(crate) fn queue_stage_messages(
        &mut self,
        pane_id: &PaneId,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(pane) = self.journal.pane(pane_id)? else {
            return Ok(Vec::new());
        };
        let Some(attempt_id) = self.active_worker_pane(&pane)? else {
            return Ok(Vec::new());
        };
        let Some(attempt) = self
            .journal
            .attempts_of_run(&pane.run_id)?
            .into_iter()
            .find(|attempt| attempt.id == attempt_id)
        else {
            return Ok(Vec::new());
        };
        let own: Vec<String> = self
            .journal
            .agents_in_pane(&pane.id)?
            .into_iter()
            .map(|agent| agent.id.0)
            .chain(attempt.agent_id.map(|agent| agent.0))
            .collect();
        let waiting: Vec<OrchestrationMessage> = self
            .journal
            .messages_of_run(&attempt.run_id)?
            .into_iter()
            .filter(|message| {
                message.to == attempt.stage_id.0
                    && message.delivered_at.is_none()
                    && message.queued_for.is_none()
                    && !own.contains(&message.from)
            })
            .collect();
        let mut seqs = Vec::new();
        for message in &waiting {
            tracing::info!(message = %message.id, stage = %attempt.stage_id.0, pane = %pane.id.0, "stage message queued for its new worker");
            seqs.extend(self.queue_message(message, &pane)?);
        }
        Ok(seqs)
    }

    /// `MessageShow`: one message in full.
    pub(crate) fn message_show(&self, id: &str) -> Result<OrchestrationMessage, DaemonError> {
        self.journal
            .message(id)?
            .ok_or_else(|| DaemonError::Rejected(format!("unknown message {id}")))
    }

    /// `MessageList`: a run's messages, oldest first, filtered; `limit`
    /// keeps the newest.
    pub(crate) fn message_list(
        &self,
        run_id: &RunId,
        to: Option<&str>,
        from: Option<&str>,
        stage_id: Option<&StageId>,
        since: Option<&str>,
        limit: Option<u32>,
    ) -> Result<Vec<OrchestrationMessage>, DaemonError> {
        if !self.journal.runs()?.iter().any(|run| run.id == *run_id)
            && self.role_of_run(run_id).is_none()
        {
            return Err(DaemonError::Rejected(format!("unknown run {}", run_id.0)));
        }
        let mut messages = self.journal.messages_of_run(run_id)?;
        if let Some(since) = since {
            let Some(at) = messages.iter().position(|message| message.id == since) else {
                return Err(DaemonError::Rejected(format!(
                    "unknown message {since} in run {}",
                    run_id.0
                )));
            };
            messages.drain(..=at);
        }
        messages.retain(|message| {
            to.is_none_or(|to| message.to == to)
                && from.is_none_or(|from| message.from == from)
                && stage_id.is_none_or(|stage| {
                    message.stage_id.as_ref() == Some(stage) || message.to == stage.0
                })
        });
        if let Some(limit) = limit {
            let excess = messages.len().saturating_sub(limit as usize);
            messages.drain(..excess);
        }
        Ok(messages)
    }

    /// The spec of running `stage` was edited: tell its worker, through
    /// the stage address (a restarting worker gets it when it is back).
    pub(crate) fn notify_spec_updated(&mut self, run_id: &RunId, stage: &Stage) -> Vec<u64> {
        let message = OrchestrationMessage {
            id: self.fresh_id("message"),
            run_id: run_id.clone(),
            from: "daemon".into(),
            to: stage.id.0.clone(),
            message_type: STAGE_SPEC_UPDATED_MESSAGE.into(),
            subject: "Your stage spec was updated".into(),
            body: format!(
                "Stage '{}' now has this acceptance specification; it replaces the one in your brief:\n{}",
                stage.title,
                if stage.spec.trim().is_empty() {
                    "No additional specification."
                } else {
                    stage.spec.as_str()
                }
            ),
            stage_id: Some(stage.id.clone()),
            attempt_id: None,
            created_at: Self::now_millis().to_string(),
            attention_id: None,
            queued_for: None,
            delivered_at: None,
            undeliverable: None,
            route: None,
        };
        let mut seqs = match self.journal.append(&Event::MessageCreated {
            message: message.clone(),
        }) {
            Ok(seq) => vec![seq],
            Err(error) => {
                tracing::warn!(%error, stage = %stage.id.0, "could not journal the spec-updated message");
                return Vec::new();
            }
        };
        seqs.extend(self.deliver_message(&message));
        seqs
    }
}

/// `message_type` of the notice a running stage's worker gets when its
/// spec is edited.
pub const STAGE_SPEC_UPDATED_MESSAGE: &str = "stage_spec_updated";
