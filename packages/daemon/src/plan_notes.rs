//! Plan notes (`Run::notes`): standing instructions for every worker and the
//! orchestrator of a plan, such as files not to edit or services never to
//! touch. The user and the plan's orchestrator set them (`RunSetNotes`);
//! workers get them in their brief after the stage specification and before
//! the generated testing section, the orchestrator in its context. A subplan
//! also gets its parent's notes, as a separate "From parent plan" part.
//!
//! A change reaches each live worker and the orchestrator of the plan and of
//! its subplans as one `plan_notes` message, through the normal delivery path
//! (queued while a Claude Code dialog is open or the pane sleeps).

use crate::{family, knowledge, Daemon, DaemonError};
use sambl_wire::*;

/// Longest plan notes accepted, in characters.
pub(crate) const MAX_NOTES_CHARS: usize = 20_000;

/// How the brief ranks the plan notes against the rest.
pub(crate) const PRECEDENCE_LINE: &str = "Order of precedence: the stage specification, then these plan notes, then workspace knowledge; on testing, the generated testing section wins.";

/// What the orchestrator context says about plan notes (after the testing
/// levels).
pub(crate) fn orchestrator_notes_prompt(run_id: &RunId) -> String {
    format!(
        "Plan notes hold standing instructions for every worker of a plan (for example files not to edit, services never to touch, conventions of this plan). Put plan-wide rules in the notes with `sambl plan notes --run {id} --set '...'` (or `--file <path>` for longer text; with no flag it prints them) instead of repeating them in each stage spec; `--set` replaces the whole text, so include what should stay. Workers get the notes in their brief after the stage spec, live workers get a message when they change, and subplans also get their parent's notes. Keep testing instructions out of them: the generated testing section covers testing.",
        id = run_id.0
    )
}

/// The "Plan notes" section for `run`: its own notes, then its parent's as
/// "From parent plan", then the order of precedence. Empty when neither has
/// notes; otherwise ends with a newline.
pub(crate) fn notes_section(runs: &[Run], run: &Run) -> String {
    let own = run.notes.trim();
    let parent = run
        .parent
        .as_ref()
        .and_then(|parent| family::find_run(runs, parent))
        .filter(|parent| !parent.notes.trim().is_empty());
    if own.is_empty() && parent.is_none() {
        return String::new();
    }
    let mut out = String::from(
        "Plan notes (standing instructions for every worker of this plan, set by the user or the plan's orchestrator):\n",
    );
    if !own.is_empty() {
        out.push_str(own);
        out.push('\n');
    }
    if let Some(parent) = parent {
        out.push_str(&format!(
            "From parent plan '{}' ({}):\n{}\n",
            parent.title,
            parent.id.0,
            parent.notes.trim()
        ));
    }
    out.push_str(PRECEDENCE_LINE);
    out.push('\n');
    out
}

impl Daemon {
    /// `RunSetNotes`: validate, journal a change (nothing when the text is
    /// the same) and tell the live sessions of the plan and its subplans.
    pub(crate) fn set_run_notes(
        &mut self,
        run_id: &RunId,
        notes: &str,
        by: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let runs = self.journal.runs()?;
        let run = family::find_run(&runs, run_id)
            .ok_or_else(|| DaemonError::Rejected(format!("unknown run {}", run_id.0)))?;
        if run.is_session() {
            return Err(DaemonError::Rejected(format!(
                "{} is a session; only plans have notes",
                run_id.0
            )));
        }
        let by = by
            .map(|by| by.trim().to_string())
            .filter(|by| !by.is_empty())
            .unwrap_or_else(|| "user".into());
        if by != "user"
            && self
                .journal
                .attempts()?
                .iter()
                .any(|attempt| attempt.agent_id.as_ref().is_some_and(|agent| agent.0 == by))
        {
            return Err(DaemonError::Rejected(
                "workers cannot change plan notes; ask the orchestrator with `sambl worker ask`"
                    .into(),
            ));
        }
        // A role pane's change is the role's, not its passing agent's.
        let by = self.role_issuer(Some(&by)).map_or(by, |role| role.id);
        let notes = notes.trim();
        let chars = notes.chars().count();
        if chars > MAX_NOTES_CHARS {
            return Err(DaemonError::Rejected(format!(
                "plan notes are {chars} characters; the limit is {MAX_NOTES_CHARS}"
            )));
        }
        let secrets = knowledge::secret_findings(notes);
        if !secrets.is_empty() {
            return Err(DaemonError::Rejected(format!(
                "plan notes look like they contain a secret ({}). Say where it lives (file and variable name, vault item) instead of its value.",
                secrets.join(", ")
            )));
        }
        if run.notes == notes {
            return Ok(Vec::new());
        }
        let mut seqs = vec![self.journal.append(&Event::RunNotesChanged {
            run_id: run_id.clone(),
            notes: notes.to_string(),
            at: Self::now_millis().to_string(),
            by: by.clone(),
        })?];
        seqs.extend(self.announce_plan_notes(run_id, &by)?);
        Ok(seqs)
    }

    /// One `plan_notes` message to each live worker and to the orchestrator
    /// of `run_id` and of its subplans, with the notes as each now sees them.
    /// The orchestrator that made the change is not told.
    fn announce_plan_notes(&mut self, run_id: &RunId, by: &str) -> Result<Vec<u64>, DaemonError> {
        let runs = self.journal.runs()?;
        let attempts = self.journal.attempts()?;
        let agents = self.journal.agents()?;
        let targets: Vec<&Run> = runs
            .iter()
            .filter(|run| run.id == *run_id || run.parent.as_ref() == Some(run_id))
            .filter(|run| run.id == *run_id || !run.archived)
            .collect();
        let changed = family::find_run(&runs, run_id).expect("the plan was just changed");
        let mut seqs = Vec::new();
        for target in targets {
            let section = notes_section(&runs, target);
            let whose = if target.id == *run_id {
                format!("The plan notes of '{}' ({})", target.title, target.id.0)
            } else {
                format!(
                    "The notes of '{}' ({}), the parent plan of '{}' ({}),",
                    changed.title, changed.id.0, target.title, target.id.0
                )
            };
            let (subject, rest) = if section.is_empty() {
                (
                    "Plan notes cleared",
                    "There are no plan notes any more: the Plan notes section you were given no longer applies.".to_string(),
                )
            } else {
                (
                    "Plan notes changed",
                    format!(
                        "They replace the Plan notes you were given (read them in full with `sambl plan notes --run {}`):\n\n{}",
                        target.id.0,
                        section.trim_end()
                    ),
                )
            };
            let body = format!("{whose} were changed by {by}. {rest}");
            let workers = attempts.iter().filter(|attempt| {
                attempt.run_id == target.id
                    && matches!(
                        attempt.status,
                        AttemptStatus::Created | AttemptStatus::Running
                    )
            });
            for attempt in workers {
                let Some(agent) = &attempt.agent_id else {
                    continue;
                };
                seqs.extend(self.plan_notes_message(
                    &target.id,
                    agent.0.clone(),
                    subject,
                    &body,
                    Some(attempt),
                )?);
            }
            // The issuing orchestrator already knows.
            let from_this_plan = agents
                .iter()
                .any(|agent| agent.id.0 == by && agent.run_id == target.id);
            if !from_this_plan {
                seqs.extend(self.plan_notes_message(
                    &target.id,
                    "orchestrator".into(),
                    subject,
                    &body,
                    None,
                )?);
            }
        }
        Ok(seqs)
    }

    fn plan_notes_message(
        &mut self,
        run_id: &RunId,
        to: String,
        subject: &str,
        body: &str,
        attempt: Option<&StageAttempt>,
    ) -> Result<Vec<u64>, DaemonError> {
        let message = OrchestrationMessage {
            id: self.fresh_id("message"),
            run_id: run_id.clone(),
            from: "daemon".into(),
            to,
            message_type: "plan_notes".into(),
            subject: subject.into(),
            body: body.into(),
            stage_id: attempt.map(|attempt| attempt.stage_id.clone()),
            attempt_id: attempt.map(|attempt| attempt.id.clone()),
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
        Ok(seqs)
    }
}
