//! Agent replies as chat lines (docs/daemon-ops.md, "Agent replies as chat
//! lines"). Agents answer the user in their terminal, so a chat on the
//! phone stayed one-sided: the user wrote, the answer stayed in the pane.
//! At a turn end the daemon journals the agent's last message as an
//! [`AGENT_REPLY_MESSAGE`] from the agent to "user": already delivered,
//! never typed or queued, never a question, a need-you or a push of its
//! own. The waiting item of the same turn end stays as it is.
//!
//! - Claude Code: the Stop hook's `last_assistant_message`, whole, cut at
//!   [`REPLY_CHARS`].
//! - omp and other agent CLIs (no hook text): the `TL;DR:` the waiting
//!   fallback read off the screen; without one nothing (a screen's last
//!   lines are mostly its prompt and status bar, no reply).
//!
//! Scope: orchestrators and session or ad-hoc agents always; a worker only
//! while its attempt is open and once the user wrote to it (its agent or
//! its stage) in a message, so the chat does not fill with workers'
//! progress. The turn a daemon notice about open briefs started
//! (`chat_answers`) is the daemon's, not the user's: no line.
//!
//! Duplicates: the Stop hook can fire again for a turn, and a pane resumed
//! after a restart runs under a new agent ID, so a reply equal to the last
//! one of the same pane within [`DEDUPE_MS`] is not journaled again, unless
//! a prompt was submitted in the pane since that reply (Claude Code's
//! UserPromptSubmit hook): then it answers a new turn, and the chat must
//! not leave the user's line unanswered because the answer repeats.
//!
//! A message from the user is typed without a `Reply:` footer: the agent
//! answers it in its turn, and that answer is the chat line. An agent that
//! wrote to the user itself during the turn (`sambl message send --to
//! user`) has answered in the chat already: its reply makes no second line. The turn
//! began at its first prompt (UserPromptSubmit), else at the turn end
//! before it.

use crate::waiting::{summary, Role};
use crate::{Daemon, DaemonError};
use sambl_wire::*;

/// Most characters of a reply a chat line keeps.
pub(crate) const REPLY_CHARS: usize = 8000;
/// The same reply from the same pane this soon again is the same turn end.
pub(crate) const DEDUPE_MS: u64 = 10 * 60 * 1000;
/// Most characters of a chat line's subject.
const SUBJECT_CHARS: usize = 80;

/// At most [`REPLY_CHARS`] of `text`, with a note where it was cut.
fn capped(text: &str) -> String {
    if text.chars().count() <= REPLY_CHARS {
        return text.to_string();
    }
    let head: String = text.chars().take(REPLY_CHARS).collect();
    format!(
        "{}\n\n\u{2026} (cut at {REPLY_CHARS} characters; the whole reply is in its terminal)",
        head.trim_end()
    )
}

/// The agent's TL;DR, else the first line of the reply, at most
/// [`SUBJECT_CHARS`].
fn subject(text: &str) -> String {
    let line = summary(text).unwrap_or_else(|| {
        text.lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or_default()
            .to_string()
    });
    if line.chars().count() <= SUBJECT_CHARS {
        return line;
    }
    let head: String = line.chars().take(SUBJECT_CHARS - 1).collect();
    format!("{}\u{2026}", head.trim_end())
}

impl Daemon {
    /// A turn of `agent` in `pane_id` ended with `text`: journal it as a
    /// chat line, when its scope allows and it is no repeat.
    pub(crate) fn journal_agent_reply(
        &mut self,
        agent: &AgentId,
        pane_id: &PaneId,
        text: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        // When a prompt began this turn, if one did; taken at every turn end.
        let prompted = self.waiting.prompted.remove(&pane_id.0);
        let turn_began = prompted.or_else(|| self.previous_turn_end(agent));
        let text = text.trim();
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let Ok(pane) = self.pane(pane_id) else {
            return Ok(Vec::new());
        };
        let own: Vec<String> = self
            .journal
            .agents_in_pane(pane_id)?
            .into_iter()
            .map(|agent| agent.id.0)
            .chain(std::iter::once(agent.0.clone()))
            .collect();
        let messages = self.journal.messages_of_run(&pane.run_id)?;
        let attempt = match self.waiting_role(agent, &pane)? {
            Role::Worker(attempt) => {
                let written = messages.iter().any(|message| {
                    message.from == "user"
                        && (own.contains(&message.to) || message.to == attempt.stage_id.0)
                });
                if !written {
                    return Ok(Vec::new());
                }
                Some(*attempt)
            }
            Role::FinishedWorker => return Ok(Vec::new()),
            Role::Other => None,
        };
        // An agent that wrote to the user itself this turn (`sambl message
        // send --to user`) has answered in the chat already, and its reply
        // would say it twice.
        let wrote = turn_began.is_some_and(|began| {
            messages.iter().any(|message| {
                message.to == "user"
                    && message.message_type != AGENT_REPLY_MESSAGE
                    && own.contains(&message.from)
                    && message
                        .created_at
                        .parse::<u64>()
                        .is_ok_and(|at| at >= began)
            })
        });
        if wrote {
            tracing::info!(agent = %agent.0, pane = %pane_id.0, "agent wrote to the user this turn; its reply is no second chat line");
            return Ok(Vec::new());
        }
        let body = capped(text);
        let now = Self::now_millis();
        let repeat = prompted.is_none()
            && messages
                .iter()
                .rev()
                .find(|message| {
                    message.message_type == AGENT_REPLY_MESSAGE && own.contains(&message.from)
                })
                .is_some_and(|last| {
                    last.body == body
                        && last
                            .created_at
                            .parse::<u64>()
                            .is_ok_and(|at| now.saturating_sub(at) < DEDUPE_MS)
                });
        if repeat {
            return Ok(Vec::new());
        }
        let message = OrchestrationMessage {
            id: self.fresh_id("message"),
            run_id: pane.run_id.clone(),
            from: agent.0.clone(),
            to: "user".into(),
            message_type: AGENT_REPLY_MESSAGE.into(),
            subject: subject(text),
            body,
            stage_id: attempt.as_ref().map(|attempt| attempt.stage_id.clone()),
            attempt_id: attempt.map(|attempt| attempt.id),
            created_at: now.to_string(),
            attention_id: None,
            queued_for: None,
            delivered_at: Some(now.to_string()),
            undeliverable: None,
            route: None,
        };
        tracing::info!(agent = %agent.0, pane = %pane_id.0, message = %message.id, "agent reply journaled as a chat line");
        Ok(vec![self
            .journal
            .append(&Event::MessageCreated { message })?])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_replies_are_capped_with_a_note_and_get_a_short_subject() {
        assert_eq!(capped("Short."), "Short.");
        let long = "word ".repeat(REPLY_CHARS);
        let cut = capped(&long);
        assert!(
            cut.ends_with("the whole reply is in its terminal)"),
            "{cut}"
        );
        assert!(cut.chars().count() < REPLY_CHARS + 100);
        assert_eq!(
            subject("Done with it.\n\nTL;DR: Parser moved; tests pass."),
            "Parser moved; tests pass."
        );
        assert_eq!(subject("\n  First line\nsecond"), "First line");
        let subject = subject(&"x".repeat(200));
        assert!(subject.ends_with('\u{2026}') && subject.chars().count() == SUBJECT_CHARS);
    }
}
