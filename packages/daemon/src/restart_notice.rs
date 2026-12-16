//! Telling agents resumed after a daemon restart what happened
//! (docs/c4.md, "Sleeping panes").
//!
//! A resumed session (`claude --resume`, `omp --resume`) gets no new prompt,
//! so on its own it does not know that the daemon went down, that its last
//! command may have been cut off, or that its agent ID changed. Every agent
//! pane that was live when the daemon went down sleeps with
//! [`SleepReason::Restart`]; the first time it is resumed from that sleep it
//! is owed one notice, typed in through the normal submit path once it is
//! ready and before any message queued for it. Waking clears the restart
//! sleep, so the notice comes once per restart per pane. A worker also gets
//! its attempt and checkout; an orchestrator a summary of its plan since the
//! restart and how many messages are queued for it.
//!
//! A wake from any other sleep (idle, archived, requested) gets no note: the
//! conversation it resumes is intact, the message that woke it follows at
//! once, and the new agent ID is in its environment (`SAMBL_AGENT_ID`) while
//! messages to the old one still reach its pane.
//!
//! A pane started fresh instead (a worker whose session could not be
//! resumed, `sambl pane wake --fresh`) gets its launch prompt instead; for a
//! worker that is its brief plus [`INTERRUPTED_BRIEF`].

use crate::deliver::{Submit, Typed};
use crate::sleep::is_orchestrator;
use crate::{Daemon, DaemonError};
use sambl_wire::*;
use std::collections::HashMap;

/// Added to the brief of a worker started fresh in its interrupted attempt.
pub(crate) const INTERRUPTED_BRIEF: &str = "A previous run of this attempt was interrupted by a daemon restart. Its committed and uncommitted work is in this checkout; inspect it and continue rather than starting over.";

/// How often a serving daemon records that it is alive (`Journal::alive_at`).
pub(crate) const ALIVE_STAMP_MS: u64 = 30_000;

/// Most lines per section of an orchestrator's summary.
const SUMMARY_LINES: usize = 12;

/// This daemon's start, as its panes' restart notices tell it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RestartInfo {
    /// When this daemon opened its journal (epoch ms).
    pub at: u64,
    /// When the previous daemon was last known alive; None for journals
    /// that never recorded it.
    pub down_since: Option<u64>,
    /// Journal seq before restart recovery: later events happened since.
    pub boot_seq: u64,
}

/// A restart notice owed to a resumed pane, typed in once it is ready.
#[derive(Debug, Clone)]
pub(crate) struct OwedNotice {
    /// The resumed agent; another agent in the pane (a fresh relaunch) is
    /// not owed this notice.
    pub agent_id: AgentId,
    /// Set for the worker of this running attempt.
    pub attempt_id: Option<String>,
    /// When the daemon restarted (epoch ms).
    pub restarted_at: u64,
    /// How long it was down, when known.
    pub down_ms: Option<u64>,
    /// Typed once already and journaled as a daemon message: owed again
    /// only because its submit never showed.
    pub journaled: bool,
}

/// `HH:MM UTC` of an epoch-ms moment.
pub(crate) fn clock_time(ms: u64) -> String {
    let minutes = ms / 60_000 % (24 * 60);
    format!("{:02}:{:02} UTC", minutes / 60, minutes % 60)
}

fn down_text(ms: u64) -> String {
    match (ms + 30_000) / 60_000 {
        0 => "down under a minute".into(),
        minutes => format!("down {minutes} min"),
    }
}

/// First line of every restart notice.
pub(crate) fn notice_header(notice: &OwedNotice) -> String {
    let down = notice
        .down_ms
        .map(|ms| format!(" ({})", down_text(ms)))
        .unwrap_or_default();
    format!(
        "Sambl daemon restarted at {}{down}. Your agent ID is now {}.",
        clock_time(notice.restarted_at),
        notice.agent_id.0
    )
}

/// Keep at most [`SUMMARY_LINES`] of `lines`, saying how many were left out.
fn capped(mut lines: Vec<String>) -> Vec<String> {
    if lines.len() > SUMMARY_LINES {
        let more = lines.len() - SUMMARY_LINES;
        lines.truncate(SUMMARY_LINES);
        lines.push(format!("... and {more} more (see the Sambl UI)"));
    }
    lines
}

/// One line of free text: a reason or subject cannot break the notice.
fn one_line(text: &str) -> String {
    let flat: String = text
        .trim()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if flat.chars().count() > 200 {
        let mut short: String = flat.chars().take(200).collect();
        short.push('…');
        short
    } else {
        flat
    }
}

impl Daemon {
    /// At open, before restart recovery: remember when the previous daemon
    /// was last alive, then say this one is.
    pub(crate) fn note_restart(&mut self) -> Result<(), DaemonError> {
        let at = Self::now_millis();
        self.sleep.restart = Some(RestartInfo {
            at,
            down_since: self.journal.alive_at()?,
            boot_seq: self.journal.latest_seq()?,
        });
        self.journal.set_alive_at(at)?;
        self.sleep.last_alive_stamp = Some(at);
        Ok(())
    }

    /// Now and then record that the daemon is alive, so the next start can
    /// tell how long it was down. Wall-clock time, like the restart itself.
    pub(crate) fn stamp_alive(&mut self) {
        if self.sleep.restart.is_none() {
            return; // In-memory journals never restart.
        }
        let now = Self::now_millis();
        if self
            .sleep
            .last_alive_stamp
            .is_some_and(|last| now.saturating_sub(last) < ALIVE_STAMP_MS)
        {
            return;
        }
        self.sleep.last_alive_stamp = Some(now);
        if let Err(error) = self.journal.set_alive_at(now) {
            tracing::debug!(%error, "could not record that the daemon is alive");
        }
    }

    /// `pane` (as it was before waking) was just resumed: if it slept
    /// through a daemon restart, it is owed a restart notice. `attempt_id`:
    /// it runs the worker of this attempt.
    pub(crate) fn owe_restart_notice(
        &mut self,
        pane: &Pane,
        attempt_id: Option<String>,
    ) -> Result<(), DaemonError> {
        let Some(sleep) = pane
            .sleeping
            .as_ref()
            .filter(|sleep| sleep.reason == SleepReason::Restart)
        else {
            return Ok(());
        };
        let Some(agent_id) = self.pane_agent(&pane.id)? else {
            return Ok(());
        };
        let slept_at = sleep.at.parse::<u64>().ok();
        // Asleep since this daemon's start: its restart is the one to tell.
        // Asleep since an earlier one: that restart, its downtime unknown.
        let (restarted_at, down_ms) = match self.sleep.restart {
            Some(info) if slept_at.is_none_or(|at| at >= info.at) => (
                info.at,
                info.down_since.map(|since| info.at.saturating_sub(since)),
            ),
            _ => (slept_at.unwrap_or_else(Self::now_millis), None),
        };
        self.sleep.notices.insert(
            pane.id.0.clone(),
            OwedNotice {
                agent_id,
                attempt_id,
                restarted_at,
                down_ms,
                journaled: false,
            },
        );
        Ok(())
    }

    /// The notice owed to `pane`, as typed into it.
    pub(crate) fn restart_notice_text(
        &self,
        pane: &Pane,
        notice: &OwedNotice,
    ) -> Result<String, DaemonError> {
        let header = notice_header(notice);
        if let Some(attempt_id) = &notice.attempt_id {
            let attempt = self
                .journal
                .attempts()?
                .into_iter()
                .find(|attempt| attempt.id == *attempt_id);
            let stage = match &attempt {
                Some(attempt) => self
                    .stage_for_run(&attempt.run_id, &attempt.stage_id)
                    .map(|stage| stage.title)
                    .unwrap_or_else(|_| attempt.stage_id.0.clone()),
                None => String::new(),
            };
            let checkout = pane
                .restart
                .as_ref()
                .map(|restart| restart.cwd.as_str())
                .unwrap_or("its checkout");
            return Ok(format!(
                "{header} Attempt {attempt_id} of stage '{stage}' is still running in {checkout}. The command you were running may have been interrupted: run git status, re-run any interrupted command, then continue and report with sambl worker done --attempt {attempt_id}."
            ));
        }
        let mut text = format!(
            "{header} Messages to your old agent ID still reach you here. The command you were running may have been interrupted: check its result and re-run it if needed."
        );
        let run = self.run_by_id(&pane.run_id);
        let plan = run.as_ref().is_some_and(|run| !run.is_session());
        if plan && is_orchestrator(pane) {
            text.push_str(&self.orchestrator_restart_summary(pane)?);
        }
        Ok(text)
    }

    /// What an orchestrator missed: its plan's stages, attempts and
    /// attention items since the restart, and its own queued messages.
    fn orchestrator_restart_summary(&self, pane: &Pane) -> Result<String, DaemonError> {
        let run_id = &pane.run_id;
        let attempts: HashMap<String, StageAttempt> = self
            .journal
            .attempts()?
            .into_iter()
            .filter(|attempt| attempt.run_id == *run_id)
            .map(|attempt| (attempt.id.clone(), attempt))
            .collect();
        let title = |stage: &StageId| {
            self.stage_for_run(run_id, stage)
                .map(|stage| stage.title)
                .unwrap_or_else(|_| stage.0.clone())
        };
        let attempt_label = |attempt: &StageAttempt| {
            format!(
                "Attempt {} of stage '{}'",
                attempt.id,
                title(&attempt.stage_id)
            )
        };
        let since = self.sleep.restart.map_or(0, |info| info.boot_seq);
        let mut changes = Vec::new();
        // The last word on each stage: queued-then-running churn is noise.
        let mut stage_outcomes: Vec<(StageId, StageStatus)> = Vec::new();
        for event in self.journal.read_after(since, u64::MAX)? {
            match event.event {
                Event::StageUpdated {
                    run_id: ref run,
                    ref stage_id,
                    status,
                    ..
                } if run == run_id => {
                    stage_outcomes.retain(|(stage, _)| stage != stage_id);
                    stage_outcomes.push((stage_id.clone(), status));
                }
                Event::AttemptFinished {
                    ref attempt_id,
                    status,
                    ref exit_reason,
                    ..
                } if status != AttemptStatus::Succeeded => {
                    if let Some(attempt) = attempts.get(attempt_id) {
                        let reason = exit_reason
                            .as_deref()
                            .map(|reason| format!(": {}", one_line(reason)))
                            .unwrap_or_default();
                        changes.push(format!(
                            "{} {}{reason}",
                            attempt_label(attempt),
                            match status {
                                AttemptStatus::Cancelled => "was cancelled",
                                _ => "failed",
                            }
                        ));
                    }
                }
                Event::PaneWoken {
                    ref pane_id, fresh, ..
                } => {
                    if let Some(attempt) = pane_id
                        .0
                        .strip_prefix("pane-")
                        .and_then(|id| attempts.get(id))
                    {
                        changes.push(format!(
                            "{} restarted ({})",
                            attempt_label(attempt),
                            if fresh {
                                "started fresh in its checkout"
                            } else {
                                "its session resumed"
                            }
                        ));
                    }
                }
                Event::AttentionUpserted { ref item } if item.run_id.as_ref() == Some(run_id) => {
                    changes.push(format!("Needs attention: {}", one_line(&item.label)));
                }
                _ => {}
            }
        }
        for (stage, status) in stage_outcomes {
            let outcome = match status {
                StageStatus::Done => "finished",
                StageStatus::Failed => "failed",
                StageStatus::Skipped => "was skipped",
                _ => continue,
            };
            changes.push(format!("Stage '{}' {outcome}", title(&stage)));
        }

        // Only its own queue: messages waiting for other panes are not the
        // orchestrator's to act on, and listing them in every notice typed
        // the same lines into its input again at each restart. Those for
        // finished workers are archived (`settle_undeliverable`); the
        // others show in the UI (`messages-waiting`, `input-held`).
        let own = self
            .journal
            .messages_of_run(run_id)?
            .iter()
            .filter(|message| {
                message.delivered_at.is_none() && message.queued_for.as_ref() == Some(&pane.id)
            })
            .count();

        let mut text = String::new();
        if changes.is_empty() {
            text.push_str("\nNothing in your plan changed since the restart.");
        } else {
            text.push_str("\nSince the restart:");
            for line in capped(changes) {
                text.push_str("\n- ");
                text.push_str(&line);
            }
        }
        if own > 0 {
            text.push_str(&format!(
                "\n{own} message{} queued for you follow{} this notice.",
                if own == 1 { "" } else { "s" },
                if own == 1 { "s" } else { "" }
            ));
        }
        Ok(text)
    }

    /// Type each owed restart notice into its pane once the resumed agent is
    /// ready, and record it as a daemon message. A pane whose resumed agent
    /// is gone is owed nothing more.
    pub(crate) fn deliver_restart_notices(&mut self, now: u64) -> Result<Vec<u64>, DaemonError> {
        if self.sleep.notices.is_empty() {
            return Ok(Vec::new());
        }
        let owed: Vec<(String, OwedNotice)> = self
            .sleep
            .notices
            .iter()
            .map(|(pane, notice)| (pane.clone(), notice.clone()))
            .collect();
        let mut seqs = Vec::new();
        for (pane_key, notice) in owed {
            if self.sleep.waking.contains_key(&pane_key) {
                continue;
            }
            let pane_id = PaneId(pane_key.clone());
            if self.live_pty(&notice.agent_id).is_none() {
                self.sleep.notices.remove(&pane_key);
                continue;
            }
            if self
                .sleep
                .last_delivery
                .get(&pane_key)
                .is_some_and(|at| now.saturating_sub(*at) < self.wake_tuning.delivery_gap_ms)
            {
                continue;
            }
            let pane = self.pane(&pane_id)?;
            let text = self.restart_notice_text(&pane, &notice)?;
            // Enter would answer Claude Code's trust prompt or dialog: it is
            // typed only into the idle input box, and stays owed until then.
            let (submit, _) = self.submit(
                &notice.agent_id,
                &text,
                Some(Typed::Notice(notice.clone())),
                |_| Ok(Vec::new()),
            )?;
            match submit {
                Submit::Typed => {}
                Submit::Held(_) => continue,
                Submit::Failed(error) => {
                    tracing::warn!(%error, pane = %pane_key, "could not type the restart notice; trying again later");
                    self.sleep.last_delivery.insert(pane_key.clone(), now);
                    continue;
                }
            }
            self.sleep.notices.remove(&pane_key);
            self.sleep.last_delivery.insert(pane_key.clone(), now);
            self.touch_pane(&pane_id);
            if notice.journaled {
                tracing::info!(pane = %pane_key, agent = %notice.agent_id.0, "restart notice typed again");
                continue;
            }
            let attempt = notice.attempt_id.as_ref().and_then(|id| {
                self.journal
                    .attempts()
                    .ok()?
                    .into_iter()
                    .find(|attempt| attempt.id == *id)
            });
            let message = OrchestrationMessage {
                id: self.fresh_id("message"),
                run_id: pane.run_id.clone(),
                from: "daemon".into(),
                to: notice.agent_id.0.clone(),
                message_type: "daemon_restarted".into(),
                subject: "Daemon restarted".into(),
                body: text,
                stage_id: attempt.as_ref().map(|attempt| attempt.stage_id.clone()),
                attempt_id: notice.attempt_id.clone(),
                created_at: Self::now_millis().to_string(),
                attention_id: None,
                queued_for: None,
                delivered_at: Some(now.to_string()),
                undeliverable: None,
                route: None,
            };
            seqs.push(self.journal.append(&Event::MessageCreated { message })?);
            tracing::info!(pane = %pane_key, agent = %notice.agent_id.0, "restart notice delivered");
        }
        Ok(seqs)
    }
}
