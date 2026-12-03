//! Briefs answered in chat. A brief closes on an answer through Sambl, but
//! the user often answers by writing to the agent in its terminal instead,
//! and the brief stays open. Agents are told to check their open briefs
//! when the user writes to them (`BRIEF_WRITING`); this is the reminder:
//!
//! - Typed input that is a real reply (`typed_reply` in `SessionSend`)
//!   remembers the agent's open briefs at that moment: briefs it asked
//!   (`from`) or that came from its pane (a relaunched session has a new
//!   agent id). Not the daemon's own, and not permission briefs (their hook
//!   sees the prompt answered in the terminal). Answers and notices the
//!   daemon types in are not `SessionSend`, so they never count.
//! - At the agent's next turn end (`waiting::turn_end`) the ones still open
//!   go to it in one notice ([`notice_text`]), typed like any message once
//!   its input box is idle, never mid-turn. Each brief is named once per
//!   reply; one answered, withdrawn or dismissed meanwhile is left out.
//! - The turn the notice starts ends as the turn before it did: its
//!   waiting item is the one the user's reply led to, so the notice raises
//!   none of its own.

use crate::{Daemon, DaemonError};
use sambl_wire::*;

/// `message_type` of the notice.
pub(crate) const CHAT_ANSWERS_MESSAGE: &str = "open-briefs";
/// Most briefs a notice names.
const LISTED: usize = 5;
/// Most characters of a title in the notice.
const TITLE_CHARS: usize = 120;

/// What the notice says about `briefs` (all open, at least one).
pub(crate) fn notice_text(briefs: &[Brief]) -> String {
    let mut text = String::from(
        "The user wrote to you in your terminal while these briefs of yours were open:",
    );
    for brief in briefs.iter().take(LISTED) {
        let title = brief.title.lines().next().unwrap_or_default().trim();
        let title: String = match title.char_indices().nth(TITLE_CHARS) {
            Some((at, _)) => format!("{}…", &title[..at]),
            None => title.to_string(),
        };
        text.push_str(&format!("\n- {}: {title}", brief.id));
    }
    if briefs.len() > LISTED {
        text.push_str(&format!(
            "\n- and {} more (`sambl brief list --mine`)",
            briefs.len() - LISTED
        ));
    }
    text.push_str(
        "\nIf the message answered one, withdraw it: `sambl brief withdraw <id> --reason 'Answered in chat: <the answer>'`. Leave it open if the message did not answer it.",
    );
    text
}

/// Whether `agent` (in `pane`) asked `brief` and is the one to withdraw it.
fn asked_by(brief: &Brief, agent: &AgentId, pane: Option<&PaneId>) -> bool {
    brief.from != BRIEF_FROM_DAEMON
        && brief.kind.as_deref() != Some(BRIEF_KIND_PERMISSION)
        && (brief.from == agent.0 || pane.is_some_and(|pane| brief.pane_id.as_ref() == Some(pane)))
}

impl Daemon {
    /// The user typed a reply into `agent`'s pane: remember the briefs it
    /// has open now for its next turn end.
    pub(crate) fn note_chat_reply(&mut self, agent: &AgentId) -> Result<(), DaemonError> {
        let pane = self.live_agent_pane(agent)?;
        let open: Vec<String> = self
            .journal
            .open_briefs()?
            .into_iter()
            .filter(|brief| asked_by(brief, agent, pane.as_ref()))
            .map(|brief| brief.id)
            .collect();
        if !open.is_empty() {
            self.waiting
                .chat_answers
                .entry(agent.0.clone())
                .or_default()
                .extend(open);
        }
        Ok(())
    }

    /// `agent`'s turn ended: when briefs it had open while the user wrote
    /// to it are still open, send it one notice naming them. `Some` with
    /// what was journaled when a notice went out.
    pub(crate) fn check_chat_answers(
        &mut self,
        agent: &AgentId,
    ) -> Result<Option<Vec<u64>>, DaemonError> {
        let Some(ids) = self.waiting.chat_answers.remove(&agent.0) else {
            return Ok(None);
        };
        let mut open = Vec::new();
        for id in ids {
            if let Some(brief) = self.journal.brief(&id)?.filter(Brief::is_open) {
                open.push(brief);
            }
        }
        let Some(pane) = self.live_agent_pane(agent)? else {
            return Ok(None);
        };
        let Some(run_id) = self.journal.pane(&pane)?.map(|pane| pane.run_id) else {
            return Ok(None);
        };
        if open.is_empty() {
            return Ok(None);
        }
        tracing::info!(agent = %agent.0, briefs = open.len(), "user replied while briefs were open; asking the agent to check them");
        let message = OrchestrationMessage {
            id: self.fresh_id("message"),
            run_id,
            from: "daemon".into(),
            to: agent.0.clone(),
            message_type: CHAT_ANSWERS_MESSAGE.into(),
            subject: "Did the user's message answer your open briefs?".into(),
            body: notice_text(&open),
            stage_id: None,
            attempt_id: None,
            created_at: Self::now_millis().to_string(),
            attention_id: None,
            queued_for: None,
            delivered_at: None,
            undeliverable: None,
            route: None,
        };
        let mut seqs = vec![self.journal.append(&Event::MessageCreated {
            message: message.clone(),
        })?];
        seqs.extend(self.deliver_message(&message));
        Ok(Some(seqs))
    }
}
