//! Worker handovers (`StageAttempt::handover`): a short text a worker
//! leaves at `worker done --handover` (a cloud session in its done event's
//! `Sambl-Handover` trailer) for the next steps, separate from its summary.
//! It is stored with the attempt, carried in the orchestrator's
//! `worker_done` message, shown by `plan status`, and replaced by the plan's
//! orchestrator with `plan handover` (`PlanSetHandover`). A reused worker's
//! next-stage prompt carries it instead of the summary. Worker-reported:
//! always shown as "verify before relying on it", never treated as fact.

use crate::{Daemon, DaemonError};
use sambl_wire::*;

/// The orchestrator context's line on handovers (kept short: kn-92141).
pub(crate) fn orchestrator_handover_prompt(run_id: &RunId) -> String {
    format!(
        "Workers leave handovers (see plan status); trim one: `sambl plan handover --run {} --stage <id> --set|--clear`.",
        run_id.0
    )
}

/// The `worker_done` message body: the summary, then the handover.
pub(crate) fn with_handover(summary: &str, handover: Option<&str>) -> String {
    match handover.map(str::trim).filter(|text| !text.is_empty()) {
        Some(handover) => format!(
            "{}\n\nHandover for the next steps (worker-reported; verify before relying on it):\n{handover}",
            summary.trim_end()
        ),
        None => summary.to_string(),
    }
}

/// The event storing `handover` as left by `attempt`'s worker.
pub(crate) fn handover_event(attempt: &StageAttempt, handover: Option<&str>) -> Event {
    Event::AttemptHandoverSet {
        attempt_id: attempt.id.clone(),
        handover: handover.map(str::to_string),
        by: attempt
            .agent_id
            .as_ref()
            .map_or_else(|| "worker".into(), |agent| agent.0.clone()),
    }
}

/// A cloud session's handover: its `Sambl-Handover` trailers joined. It
/// cannot be sent back to shorten, so text over the limit is cut and says
/// so.
pub(crate) fn cloud_handover(lines: &[String]) -> Option<String> {
    let text = lines.join("\n");
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if text.chars().count() <= MAX_HANDOVER_CHARS {
        return Some(text.to_string());
    }
    const CUT: &str = " [cut by Sambl at the handover limit]";
    let kept: String = text
        .chars()
        .take(MAX_HANDOVER_CHARS - CUT.chars().count())
        .collect();
    Some(format!("{}{CUT}", kept.trim_end()))
}

/// The attempt whose handover a stage shows and `plan handover` edits: the
/// stage's latest finished attempt.
pub(crate) fn latest_finished<'a>(
    attempts: &'a [StageAttempt],
    run_id: &RunId,
    stage_id: &StageId,
) -> Option<&'a StageAttempt> {
    attempts
        .iter()
        .filter(|attempt| attempt.run_id == *run_id && attempt.stage_id == *stage_id)
        .filter(|attempt| {
            !matches!(
                attempt.status,
                AttemptStatus::Created | AttemptStatus::Running
            )
        })
        .max_by_key(|attempt| attempt.number)
}

impl Daemon {
    /// `PlanSetHandover`: replace (or clear, when empty) the handover of
    /// the stage's latest finished attempt. Nothing is journaled when the
    /// text is the same. Workers are refused, like for plan notes.
    pub(crate) fn set_stage_handover(
        &mut self,
        run_id: &RunId,
        stage_id: &StageId,
        handover: &str,
        by: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let handover = checked_handover(handover).map_err(DaemonError::Rejected)?;
        let stage = self.stage_for_run(run_id, stage_id)?;
        let by = by
            .map(|by| by.trim().to_string())
            .filter(|by| !by.is_empty())
            .unwrap_or_else(|| "user".into());
        let attempts = self.journal.attempts()?;
        if by != "user"
            && attempts
                .iter()
                .any(|attempt| attempt.agent_id.as_ref().is_some_and(|agent| agent.0 == by))
        {
            return Err(DaemonError::Rejected(
                "workers cannot change a handover; leave yours with `sambl worker done --handover`"
                    .into(),
            ));
        }
        // A role pane's change is the role's, not its passing agent's.
        let by = self.role_issuer(Some(&by)).map_or(by, |role| role.id);
        let attempt = latest_finished(&attempts, run_id, stage_id).ok_or_else(|| {
            DaemonError::Rejected(format!(
                "stage {} ('{}') has no finished attempt, so no handover yet",
                stage_id.0, stage.title
            ))
        })?;
        if attempt.handover == handover {
            return Ok(Vec::new());
        }
        Ok(vec![self.journal.append(&Event::AttemptHandoverSet {
            attempt_id: attempt.id.clone(),
            handover,
            by,
        })?])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_message_carries_the_handover_after_the_summary() {
        assert_eq!(with_handover("Built it.", None), "Built it.");
        assert_eq!(with_handover("Built it.", Some("  ")), "Built it.");
        assert_eq!(
            with_handover("Built it.\n", Some("Check a.rs first.")),
            "Built it.\n\nHandover for the next steps (worker-reported; verify before relying on it):\nCheck a.rs first."
        );
    }

    #[test]
    fn the_limit_refuses_and_names_both_lengths() {
        assert_eq!(checked_handover("  "), Ok(None));
        assert_eq!(checked_handover(" ok \n"), Ok(Some("ok".into())));
        assert!(checked_handover(&"x".repeat(MAX_HANDOVER_CHARS)).is_ok());
        let refused = checked_handover(&"x".repeat(MAX_HANDOVER_CHARS + 1)).unwrap_err();
        assert!(
            refused.contains("1501 characters; the limit is 1500"),
            "{refused}"
        );
    }

    #[test]
    fn a_cloud_handover_over_the_limit_is_cut_visibly() {
        assert_eq!(cloud_handover(&[]), None);
        assert_eq!(
            cloud_handover(&["Check a.rs.".into(), "Then b.rs.".into()]),
            Some("Check a.rs.\nThen b.rs.".into())
        );
        let cut = cloud_handover(&["y".repeat(2000)]).unwrap();
        assert_eq!(cut.chars().count(), MAX_HANDOVER_CHARS);
        assert!(
            cut.ends_with("[cut by Sambl at the handover limit]"),
            "{cut}"
        );
    }

    /// Journals from before handovers: a `worker-done` command, an attempt
    /// row and an `attempt-handover-set` event without the new fields.
    #[test]
    fn old_records_without_the_field_still_read() {
        let command: Command = serde_json::from_value(serde_json::json!({
            "kind": "worker-done", "run_id": "run-1", "attempt_id": "attempt-1",
            "agent_id": "agent-1", "outcome": "succeeded", "summary": "done",
        }))
        .unwrap();
        assert!(matches!(
            command,
            Command::WorkerDone { handover: None, .. }
        ));
        let attempt: StageAttempt = serde_json::from_value(serde_json::json!({
            "id": "attempt-1", "run_id": "run-1", "stage_id": "stage-1", "number": 1,
            "status": "succeeded", "agent_id": "agent-1", "started_at": null,
            "finished_at": "2", "heartbeat_at": null, "exit_reason": "done",
        }))
        .unwrap();
        assert_eq!(attempt.handover, None);
        let event: Event = serde_json::from_value(serde_json::json!({
            "kind": "attempt-handover-set", "attempt_id": "attempt-1",
        }))
        .unwrap();
        assert!(matches!(
            event,
            Event::AttemptHandoverSet { handover: None, .. }
        ));
    }

    #[test]
    fn the_latest_finished_attempt_holds_the_stage_handover() {
        let attempt = |number: u32, status: &str, handover: Option<&str>| -> StageAttempt {
            serde_json::from_value(serde_json::json!({
                "id": format!("attempt-{number}"), "run_id": "run-1", "stage_id": "stage-1",
                "number": number, "status": status, "agent_id": null, "started_at": null,
                "finished_at": null, "heartbeat_at": null, "exit_reason": null,
                "handover": handover,
            }))
            .unwrap()
        };
        let attempts = vec![
            attempt(1, "failed", Some("first try")),
            attempt(2, "succeeded", Some("second try")),
            attempt(3, "running", None),
        ];
        let run = RunId("run-1".into());
        let stage = StageId("stage-1".into());
        let latest = latest_finished(&attempts, &run, &stage).unwrap();
        assert_eq!(latest.handover.as_deref(), Some("second try"));
        assert!(latest_finished(&attempts, &run, &StageId("other".into())).is_none());
    }
}
