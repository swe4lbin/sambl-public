//! Sleeping and waking agent panes (docs/c4.md, "Sleeping panes").
//!
//! A sleeping pane keeps its row, title (role), run and native session
//! reference; only its process is stopped. Waking relaunches the agent with
//! its native resume argv into the same pane, then types in the messages
//! that were queued for it while it was not live, in order, exactly once.
//! Panes sleep when their plan is archived, when they idle past the plan's
//! timeout, on request, and after every daemon restart; after a restart
//! panes with queued messages wake on their own, and what else wakes
//! follows the `after_restart` setting (`restart_wake`), at most
//! [`WakeTuning::concurrency`] at a time. Messages never wake a pane that
//! cannot resume or belongs to an archived plan: they wait, and a
//! `messages-waiting` attention item says so. A pane resumed from a restart sleep
//! is first told what happened (`restart_notice`); a running worker that
//! cannot be resumed starts fresh in the same attempt and checkout.
//!
//! An agent that exits by itself while its pane is awake (it crashed, was
//! refused memory, or quit) leaves the pane asleep as exited
//! ([`SleepReason::Exited`]), so it wakes like any sleeping pane instead of
//! sitting dead forever (docs/investigations/oom-2026-12-04.md, stage 4).
//! A queued wake that fails, or whose agent dies before it is ready, is
//! tried again after [`wake_retry_delay`]; queued wakes wait for memory
//! (`memory::wake_allowed`). An orchestrator launched because the old one
//! could not be woken replaces the run's older orchestrator panes
//! (`PaneReplaced`): they are closed, so no restart revives them beside it.

use crate::deliver::{Confirm, Held, Outgoing, Submit, Typed};
use crate::restart_notice::{OwedNotice, RestartInfo, INTERRUPTED_BRIEF};
use crate::{message_notification, screen, Daemon, DaemonError};
use sambl_wire::*;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

/// Queued messages of one pane at or above this many are typed as one
/// digest (`Daemon::type_digest`), not a prompt each.
pub(crate) const DIGEST_AFTER: usize = 5;

/// Most messages a digest lists one by one.
const DIGEST_LINES: usize = 20;

/// A message queued this long (wall clock) for a pane that is not live is
/// given up (`expire_queued_messages`).
const QUEUED_MESSAGE_EXPIRY_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// Least time between two sweeps for queued messages nobody will read.
const EXPIRY_SWEEP_MS: u64 = 60_000;

const MINUTE_MS: u64 = 60_000;

/// Exit code of a process Windows could not give the commit to start
/// (`STATUS_COMMITMENT_LIMIT`): claude.exe failed so 4 times on 2026-12-04.
pub(crate) const STATUS_COMMITMENT_LIMIT: u32 = 0xC000_012D;

/// Wait (ms) before the next try of a queued wake that failed `failures`
/// times in a row: 1, 2, 5, then 10 minutes; `None` once it failed
/// [`PANE_WAKE_TRIES`] times (Sambl gives up and raises an item). A start
/// refused for commit uses up no try (`failures` stays) and waits for
/// memory too.
pub(crate) fn wake_retry_delay(failures: u32) -> Option<u64> {
    if failures >= PANE_WAKE_TRIES {
        return None;
    }
    let minutes = match failures {
        0 | 1 => 1,
        2 => 2,
        3 => 5,
        _ => 10,
    };
    Some(minutes * MINUTE_MS)
}

/// Whether a wake's error says Windows refused its agent the commit to
/// start ("spawn claude exited 3221225773").
fn commit_refused(error: &str) -> bool {
    error.contains(&format!("exited {STATUS_COMMITMENT_LIMIT}"))
}

/// A failed queued wake waiting for its next try ([`wake_retry_delay`]).
#[derive(Debug, Clone, Default)]
pub(crate) struct WakeRetry {
    /// Failed tries in a row that counted.
    pub failures: u32,
    /// When the wait started and when it ends (daemon clock ms).
    pub set: u64,
    pub due: u64,
    /// The last failure, for the item raised when Sambl gives up.
    pub error: String,
}

/// What became of a message's recipient (`Daemon::queued_recipient`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Recipient {
    /// Not a worker, or one still there: the message waits as before.
    Waits,
    /// Its worker's attempt ended and its stage runs a newer one, whose
    /// agent this is: the message goes there.
    Moved(AgentId),
    /// Its worker's attempt ended, its stage is over (done, failed,
    /// skipped, or gone) and nothing replaces it: undeliverable,
    /// for this reason.
    Finished(String),
}

/// A pane being put to sleep ([`Daemon::begin_sleep_pane`]): its agents
/// were told to stop; waiting for them to exit needs no daemon.
pub(crate) struct PaneStop {
    pane_id: PaneId,
    reason: SleepReason,
    screen: String,
    cannot_resume: Option<String>,
    /// Each agent of the pane and its PTY, when supervised here.
    agents: Vec<(AgentId, Option<Arc<crate::SupervisedPty>>)>,
}

impl PaneStop {
    /// Wait for the agents to exit (up to `STOP_WAIT` each): their exit
    /// codes, in order; 999 for one never supervised here.
    pub(crate) fn wait(&self) -> Vec<u32> {
        self.agents
            .iter()
            .map(|(agent, pty)| {
                pty.as_ref()
                    .map_or(999, |pty| Daemon::wait_stopped(agent, pty))
            })
            .collect()
    }
}

/// One prompt for several queued messages, oldest first: a line each (ID,
/// type, sender, subject or first line) and how to read them in full.
pub(crate) fn digest_text(messages: &[OrchestrationMessage], recipient: &AgentId) -> String {
    let one_line = |text: &str, max: usize| -> String {
        let line = text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("");
        let clean: String = line
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        if clean.chars().count() > max {
            format!("{}…", clean.chars().take(max).collect::<String>())
        } else {
            clean
        }
    };
    let mut text = format!(
        "[Sambl] {} messages arrived while you could not take input, oldest first. Read one in full with `sambl message show <id>`; `sambl message list --to {}` lists them.",
        messages.len(),
        recipient.0
    );
    for message in messages.iter().take(DIGEST_LINES) {
        let about = if message.subject.trim().is_empty() {
            one_line(&message.body, 90)
        } else {
            one_line(&message.subject, 90)
        };
        text.push_str(&format!(
            "\n- {} {} from {}: {about}",
            message.id,
            one_line(&message.message_type, 30),
            one_line(&message.from, 40)
        ));
    }
    if messages.len() > DIGEST_LINES {
        text.push_str(&format!("\n…and {} more.", messages.len() - DIGEST_LINES));
    }
    text
}

/// Milliseconds since the epoch. Injectable so idle timeouts are testable;
/// the daemon's own is a `clock::SteadyClock`.
pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// Pacing of wakes and idle sleep.
#[derive(Debug, Clone, Copy)]
pub struct WakeTuning {
    /// Most panes waking (launched, not ready yet) at once.
    pub concurrency: usize,
    /// Least time between two queued wakes.
    pub stagger_ms: u64,
    /// A woken agent is ready once its screen showed its idle, empty input
    /// box this long, whatever else it prints (Claude Code's status line
    /// may animate for good)...
    pub ready_box_ms: u64,
    /// ...or, on a screen whose input box is not recognised (a shell),
    /// once it printed something and then went quiet this long, but no
    /// sooner than `ready_min_ms` after launch...
    pub ready_quiet_ms: u64,
    pub ready_min_ms: u64,
    /// ...and in any case after this long.
    pub ready_timeout_ms: u64,
    /// Least time between two queued messages typed into one pane.
    pub delivery_gap_ms: u64,
    /// A Claude Code pane gets a second, lone submit key this long after a
    /// queued message, and another this long after each one while the text
    /// still shows in its input box (see `confirm_submits`).
    pub confirm_submit_ms: u64,
    /// Text that left a Claude Code pane's input box is looked for this
    /// long after it was typed before it counts as not sent: Claude Code
    /// takes text typed while it ends a turn, but writes the prompt only
    /// once the turn has ended, seconds later (`deliver`).
    pub submit_seen_grace_ms: u64,
    /// Nothing is typed into a Claude Code pane this long after its Stop
    /// hook reported a turn end: it may still be ending the turn and drop
    /// the keys (`deliver`, `Hold::TurnEnding`).
    pub turn_end_settle_ms: u64,
    /// Text held this long for a pane's input box (not for a dialog or the
    /// trust prompt) raises an attention item (`deliver`).
    pub hold_attention_ms: u64,
    /// Text held because its submit never showed (`Hold::Unconfirmed`)
    /// goes once more by itself after its pane's input box stayed empty
    /// and idle this long, without the user's Type anyway (`deliver`).
    pub auto_resume_ms: u64,
    /// How often idle panes are looked for.
    pub idle_check_ms: u64,
    /// Output this recent means the agent is mid-turn: it never idle-sleeps.
    pub mid_turn_ms: u64,
    /// How often live panes' screens are saved for panes asleep after a restart.
    pub screen_save_ms: u64,
}

impl Default for WakeTuning {
    fn default() -> Self {
        Self {
            concurrency: 2,
            stagger_ms: 2_000,
            ready_box_ms: 750,
            ready_quiet_ms: 2_000,
            ready_min_ms: 5_000,
            ready_timeout_ms: 60_000,
            delivery_gap_ms: 2_500,
            confirm_submit_ms: 1_500,
            submit_seen_grace_ms: 8_000,
            turn_end_settle_ms: 2_000,
            hold_attention_ms: 60_000,
            auto_resume_ms: 3 * 60_000,
            idle_check_ms: 30_000,
            mid_turn_ms: 60_000,
            screen_save_ms: 30_000,
        }
    }
}

/// A pane waiting for a wake slot. `attempt_id`: the worker of this running
/// attempt, relaunched into the same attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WakeRequest {
    pub pane_id: PaneId,
    pub attempt_id: Option<String>,
}

/// A pane launched but not ready for typed messages yet.
#[derive(Debug, Clone)]
pub(crate) struct Waking {
    pub agent_id: AgentId,
    pub started: u64,
    /// Since when its screen shows the idle input box (`ready_box_ms`).
    pub box_since: Option<u64>,
}

/// What a wake launches.
struct Launch {
    binary: String,
    argv: Vec<String>,
    resuming: bool,
    profile: AgentProfile,
}

/// A pane's screen to save: drawn from its output's tail and written
/// outside the daemon lock.
#[derive(Debug)]
pub(crate) struct ScreenSave {
    pane: String,
    root: PathBuf,
    file: PathBuf,
    bytes: Vec<u8>,
    cols: u16,
    rows: u16,
}

impl ScreenSave {
    pub(crate) fn run(self) {
        let text = screen::render(&self.bytes, self.cols, self.rows);
        if let Err(error) =
            std::fs::create_dir_all(&self.root).and_then(|()| std::fs::write(&self.file, text))
        {
            tracing::debug!(%error, pane = %self.pane, "could not save pane screen");
        }
    }
}

/// In-memory sleep/wake state of a daemon. Nothing here is durable: the
/// journal holds sleeping panes and queued messages, and a restart puts
/// every agent pane to sleep anyway.
#[derive(Default)]
pub(crate) struct SleepState {
    /// Last typed input or delivered message per pane (clock ms). Output
    /// times live in the scrollback rings.
    pub activity: HashMap<String, u64>,
    pub waking: HashMap<String, Waking>,
    pub queue: std::collections::VecDeque<WakeRequest>,
    pub last_wake_start: Option<u64>,
    pub last_delivery: HashMap<String, u64>,
    /// Claude Code panes owed a confirming submit key, by pane.
    pub confirm: HashMap<String, Confirm>,
    /// Text waiting for a pane's input box, by pane (`deliver`).
    pub outbox: HashMap<String, std::collections::VecDeque<Outgoing>>,
    /// Panes something waits for, by pane (for the attention item).
    pub holds: HashMap<String, Held>,
    /// Whether `input-held` items from before this daemon were cleared.
    pub holds_swept: bool,
    /// Panes whose held text the user said to type anyway
    /// (`InputTypeAnyway`), until nothing waits for them.
    pub forced: std::collections::HashSet<String>,
    /// Keys the user typed while a confirming submit key was owed, by agent.
    pub held_keys: HashMap<String, Vec<u8>>,
    /// When Claude Code's Stop hook last reported a turn end, by agent,
    /// while it may still be ending it (`deliver`).
    pub turn_ends: HashMap<String, u64>,
    /// Agents whose typed text never showed as sent, held until the user
    /// says to type anyway (`Hold::Unconfirmed`).
    pub unconfirmed: HashSet<String>,
    /// Agents whose [`Self::unconfirmed`] hold went on by itself once
    /// (`WakeTuning::auto_resume_ms`); a second such hold waits for the
    /// user or a turn end.
    pub auto_resumed: HashSet<String>,
    /// Typed texts (`settle_submit` keys) held once already: the next time
    /// they never show as sent they count as delivered, so a hold lifted by
    /// a turn end cannot retype the same text forever.
    pub held_before: HashSet<String>,
    /// Times typed text that did not show as sent was typed again, by
    /// message ID (or `outbox:<text>`).
    pub retypes: HashMap<String, u32>,
    /// The [`crate::deliver::Sightings`] of text being typed again, by the
    /// same keys, from before it was first typed.
    pub retype_sightings: HashMap<String, crate::deliver::Sightings>,
    /// Claude Code transcripts found, by session ID.
    pub transcripts: HashMap<String, PathBuf>,
    pub last_idle_check: Option<u64>,
    /// When queued messages were last swept for ones nobody will read
    /// (`expire_queued_messages`).
    pub last_expiry_sweep: Option<u64>,
    /// When queued messages were last checked for finished recipients
    /// (`settle_undeliverable`).
    pub last_recipient_check: Option<u64>,
    /// Queued, undelivered messages in order (message ID, pane), mirrored
    /// from the journal so polling never rereads every message. `None`
    /// until first needed after open.
    pub pending: Option<Vec<(String, PaneId)>>,
    /// Ring end and time of each pane's last saved screen.
    pub screens_saved: HashMap<String, (u64, u64)>,
    /// Screens to draw and write outside the lock (`take_screen_saves`).
    pub(crate) screen_saves: Vec<ScreenSave>,
    pub last_screen_check: Option<u64>,
    /// This daemon's start; None for in-memory journals.
    pub restart: Option<RestartInfo>,
    /// When `Journal::alive_at` was last written (wall clock ms).
    pub last_alive_stamp: Option<u64>,
    /// Restart notices owed to resumed panes, by pane.
    pub notices: HashMap<String, OwedNotice>,
    /// Workers resumed after a restart and not ready yet: agent -> attempt.
    /// One that exits before it is ready is started fresh instead.
    pub resumed_workers: HashMap<String, String>,
    /// Role wakes, the loop guard's counts and refused state saves.
    pub roles: crate::role_panes::RoleRuntime,
    /// Agents whose wake ended before they were ready, seen by `pump_wakes`
    /// before `poll_exits` reaped them: their exit is a failed start.
    pub start_failed: HashSet<String>,
    /// Failed queued wakes waiting for their next try, by pane.
    pub wake_retries: HashMap<String, WakeRetry>,
}

pub(crate) fn is_orchestrator(pane: &Pane) -> bool {
    pane.title.to_ascii_lowercase().contains("orchestrator")
        || pane.restart.as_ref().is_some_and(|restart| {
            restart
                .profile
                .name
                .to_ascii_lowercase()
                .contains("orchestrator")
        })
}

fn agent_pane(pane: &Pane) -> bool {
    pane.restart
        .as_ref()
        .is_some_and(|restart| AgentCli::from_binary(&restart.profile.binary).is_some())
}

impl Daemon {
    /// Replace the clock (tests). Rings created from now on stamp output
    /// with it too.
    pub fn set_clock(&mut self, clock: Clock) {
        self.clock.replace(clock);
    }

    /// Act as if the PC just resumed from sleep (tests): timers started
    /// before now count from now (`clock`).
    pub fn note_clock_gap(&mut self) {
        self.clock.note_gap();
    }

    /// Milliseconds from `since` to `now`, not counting time before the
    /// last suspend and resume (`clock`).
    pub(crate) fn elapsed_since(&self, now: u64, since: u64) -> u64 {
        self.clock.elapsed_since(now, since)
    }

    /// Whether `due`, a deadline set at `set` (both daemon clock ms), has
    /// passed by `now`: its span counts from the last resume when that came
    /// later (`elapsed_since`), so a deadline that fell while the PC slept
    /// gets its whole span again after the wake instead of firing at once.
    pub(crate) fn deadline_passed(&self, now: u64, set: u64, due: u64) -> bool {
        now >= due && self.elapsed_since(now, set) >= due.saturating_sub(set)
    }

    /// Replace wake pacing (tests).
    pub fn set_wake_tuning(&mut self, tuning: WakeTuning) {
        self.wake_tuning = tuning;
    }

    pub(crate) fn now(&self) -> u64 {
        self.clock.now()
    }

    pub(crate) fn pane(&self, pane_id: &PaneId) -> Result<Pane, DaemonError> {
        self.journal
            .pane(pane_id)?
            .ok_or_else(|| DaemonError::Rejected(format!("unknown pane {}", pane_id.0)))
    }

    /// The live agent in `pane_id`, if any.
    pub(crate) fn pane_agent(&self, pane_id: &PaneId) -> Result<Option<AgentId>, DaemonError> {
        Ok(self
            .journal
            .agents_in_pane(pane_id)?
            .into_iter()
            .rev()
            .map(|agent| agent.id)
            .find(|id| self.live_pty(id).is_some()))
    }

    pub(crate) fn last_output(&self, agent_id: &AgentId) -> Option<u64> {
        let ring = self.rings.get(&agent_id.0)?.lock().ok()?;
        (ring.last_output > 0).then_some(ring.last_output)
    }

    /// Typed input or a delivered message counts as activity; output is
    /// tracked by the ring.
    pub(crate) fn touch_pane(&mut self, pane_id: &PaneId) {
        let now = self.now();
        self.sleep.activity.insert(pane_id.0.clone(), now);
    }

    /// Worker pane of a created or running attempt.
    pub(crate) fn active_worker_pane(&self, pane: &Pane) -> Result<Option<String>, DaemonError> {
        let agents: HashSet<AgentId> = self
            .journal
            .agents_in_pane(&pane.id)?
            .into_iter()
            .map(|agent| agent.id)
            .collect();
        Ok(self
            .journal
            .active_attempts()?
            .into_iter()
            .find(|attempt| {
                pane.id.0 == format!("pane-{}", attempt.id)
                    || attempt
                        .agent_id
                        .as_ref()
                        .is_some_and(|agent| agents.contains(agent))
            })
            .map(|attempt| attempt.id))
    }

    /// The pane messages to "orchestrator" of `run_id` go to: its live
    /// orchestrator, else its newest sleeping one. Worker panes never count.
    pub(crate) fn orchestrator_pane(&self, run_id: &RunId) -> Result<Option<Pane>, DaemonError> {
        if let Some(agent) = self.live_orchestrator(run_id)? {
            if let Some(pane) = self.live_agent_pane(&agent)? {
                return Ok(Some(self.pane(&pane)?));
            }
        }
        let workers: HashSet<String> = self
            .journal
            .attempts()?
            .into_iter()
            .map(|attempt| format!("pane-{}", attempt.id))
            .collect();
        Ok(self.journal.panes()?.into_iter().rev().find(|pane| {
            pane.run_id == *run_id
                && pane.sleeping.is_some()
                && is_orchestrator(pane)
                && !workers.contains(&pane.id.0)
        }))
    }

    /// The pane a message is for: the run's orchestrator for "orchestrator",
    /// for a stage ID that of the stage's active attempt (none while it has
    /// no worker: `queue_stage_messages` hands it to the next), else the
    /// pane its agent ID was spawned into (the agent living there now may
    /// have another ID after a relaunch).
    fn recipient_pane(&self, message: &OrchestrationMessage) -> Result<Option<Pane>, DaemonError> {
        if message.to == "orchestrator" {
            return self.orchestrator_pane(&message.run_id);
        }
        let agent = match self.addressed_stage(&message.run_id, &message.to)? {
            Some(stage) => match self.stage_worker(&message.run_id, &stage.id)? {
                Some(agent) => agent,
                None => return Ok(None),
            },
            None => AgentId(message.to.clone()),
        };
        let pane_id = match self.live_agent_pane(&agent)? {
            Some(pane) => pane,
            None => match self.journal.agent_pane(&agent)? {
                Some(pane) => pane,
                None => return Ok(None),
            },
        };
        let pane = self
            .journal
            .pane(&pane_id)?
            .filter(|pane| pane.run_id == message.run_id);
        if let Some(pane) = &pane {
            // A worker whose attempt ended: its stage's newer worker.
            if let Recipient::Moved(agent) = self.queued_recipient(message, &pane.id)? {
                let moved = match self.live_agent_pane(&agent)? {
                    Some(pane) => Some(pane),
                    None => self.journal.agent_pane(&agent)?,
                };
                if let Some(moved) = moved {
                    return Ok(self
                        .journal
                        .pane(&moved)?
                        .filter(|pane| pane.run_id == message.run_id));
                }
            }
        }
        Ok(pane)
    }

    /// What became of the recipient of `message`, which is for `pane_id`
    /// (queued there, or about to be). Only a worker can finish: its
    /// attempt ended and no live agent is left in its pane to type into.
    pub(crate) fn queued_recipient(
        &self,
        message: &OrchestrationMessage,
        pane_id: &PaneId,
    ) -> Result<Recipient, DaemonError> {
        if self.pane_agent(pane_id)?.is_some() {
            return Ok(Recipient::Waits);
        }
        let active = self.journal.active_attempts()?;
        for attempt in &active {
            let in_pane = pane_id.0 == format!("pane-{}", attempt.id)
                || match &attempt.agent_id {
                    Some(agent) => self.journal.agent_pane(agent)?.as_ref() == Some(pane_id),
                    None => false,
                };
            if in_pane {
                return Ok(Recipient::Waits);
            }
        }
        // The attempt it was for: the one its agent ran, else its pane's.
        let addressed = self
            .journal
            .attempts_of_run(&message.run_id)?
            .into_iter()
            .rev()
            .find(|attempt| {
                attempt
                    .agent_id
                    .as_ref()
                    .is_some_and(|agent| agent.0 == message.to)
            });
        let attempt = match addressed {
            Some(attempt) => Some(attempt),
            None => match pane_id.0.strip_prefix("pane-") {
                Some(id) => self.journal.attempt(id)?,
                None => None,
            },
        };
        let Some(attempt) = attempt else {
            return Ok(Recipient::Waits);
        };
        if matches!(
            attempt.status,
            AttemptStatus::Created | AttemptStatus::Running
        ) {
            return Ok(Recipient::Waits);
        }
        let newer = active
            .iter()
            .rev()
            .find(|newer| newer.run_id == attempt.run_id && newer.stage_id == attempt.stage_id);
        let stage_open = || {
            self.stage_for_run(&attempt.run_id, &attempt.stage_id)
                .is_ok_and(|stage| {
                    matches!(
                        stage.status,
                        StageStatus::Queued | StageStatus::Running | StageStatus::Blocked
                    )
                })
        };
        Ok(match newer {
            Some(newer) => match &newer.agent_id {
                Some(agent) => Recipient::Moved(agent.clone()),
                // Its worker is still to come: the message moves then.
                None => Recipient::Waits,
            },
            // Its stage is not over (a paused plan, a retry to come): a
            // newer worker may still take the message.
            None if stage_open() => Recipient::Waits,
            None => Recipient::Finished(format!(
                "recipient finished ({} {})",
                attempt.id,
                match attempt.status {
                    AttemptStatus::Succeeded => "succeeded",
                    AttemptStatus::Cancelled => "was cancelled",
                    _ => "failed",
                }
            )),
        })
    }

    /// `message`, for `pane_id`, can never be delivered: archived with
    /// `reason` (`MessageDiscarded`), kept in the history, no longer queued.
    fn message_undeliverable(
        &mut self,
        message: &OrchestrationMessage,
        pane_id: &PaneId,
        reason: String,
    ) -> Result<Vec<u64>, DaemonError> {
        tracing::info!(message = %message.id, pane = %pane_id.0, %reason, "message undeliverable; archived");
        let seq = self.journal.append(&Event::MessageDiscarded {
            message_id: message.id.clone(),
            pane_id: pane_id.clone(),
            at: self.now().to_string(),
            reason: Some(reason),
        })?;
        self.pending()?.retain(|(id, _)| *id != message.id);
        self.sleep.retypes.remove(&message.id);
        Ok(vec![seq])
    }

    /// Settle queued messages whose recipient finished: each one for a
    /// stage that runs a newer worker goes to that worker, the others are
    /// archived as undeliverable. At restart recovery (the sweep of what
    /// older daemons left queued) and now and then from `pump_wakes`.
    pub(crate) fn settle_undeliverable(&mut self) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        let mut settled = HashSet::new();
        for (id, pane_id) in self.pending()?.clone() {
            let Some(message) = self.journal.message(&id)? else {
                continue;
            };
            match self.queued_recipient(&message, &pane_id)? {
                Recipient::Waits => continue,
                Recipient::Moved(agent) => {
                    tracing::info!(message = %id, from = %pane_id.0, to = %agent.0, "recipient finished; message moved to its stage's newer worker");
                    self.pending()?.retain(|(pending, _)| *pending != id);
                    seqs.extend(self.deliver_message(&message));
                }
                Recipient::Finished(reason) => {
                    seqs.extend(self.message_undeliverable(&message, &pane_id, reason)?);
                }
            }
            settled.insert(pane_id);
        }
        for pane_id in settled {
            if !self.has_pending_for(&pane_id)? {
                seqs.extend(self.clear_attention(&messages_waiting_attention_id(&pane_id))?);
            }
        }
        Ok(seqs)
    }

    /// The pane of a live agent (the small agents table, not the event log).
    pub(crate) fn live_agent_pane(&self, agent: &AgentId) -> Result<Option<PaneId>, DaemonError> {
        Ok(self.journal.agent(agent)?.map(|agent| agent.pane_id))
    }

    /// Queued, undelivered messages in order, read from the journal once
    /// after open and kept in step from then on.
    pub(crate) fn pending(&mut self) -> Result<&mut Vec<(String, PaneId)>, DaemonError> {
        if self.sleep.pending.is_none() {
            let pending = self
                .journal
                .messages()?
                .into_iter()
                .filter(|message| message.delivered_at.is_none())
                .filter_map(|message| Some((message.id, message.queued_for?)))
                .collect();
            self.sleep.pending = Some(pending);
        }
        Ok(self.sleep.pending.get_or_insert_with(Vec::new))
    }

    pub(crate) fn has_pending_for(&mut self, pane_id: &PaneId) -> Result<bool, DaemonError> {
        Ok(self.pending()?.iter().any(|(_, pane)| pane == pane_id))
    }

    /// Best-effort: type a journaled message into its recipient's live,
    /// ready session. A recipient that sleeps, is waking or still has older
    /// messages queued gets it queued instead (`MessageQueued`); a sleeping
    /// one is woken. The journal entry is the record, so delivery never
    /// fails the command that created it.
    pub(crate) fn deliver_message(&mut self, message: &OrchestrationMessage) -> Vec<u64> {
        match self.try_deliver_message(message) {
            Ok(seqs) => seqs,
            Err(error) => {
                tracing::warn!(%error, message = %message.id, "could not deliver message to its recipient");
                Vec::new()
            }
        }
    }

    fn try_deliver_message(
        &mut self,
        message: &OrchestrationMessage,
    ) -> Result<Vec<u64>, DaemonError> {
        if message.to.starts_with(ROLE_PREFIX) {
            return self.deliver_to_role(message);
        }
        let Some(pane) = self.recipient_pane(message)? else {
            tracing::debug!(message = %message.id, to = %message.to, "message recipient unknown; journal only");
            return Ok(Vec::new());
        };
        let live = self.pane_agent(&pane.id)?;
        if message.from == message.to || live.as_ref().is_some_and(|agent| message.from == agent.0)
        {
            tracing::debug!(message = %message.id, "not delivering a message back to its sender");
            return Ok(Vec::new());
        }
        if live.is_none() {
            if let Recipient::Finished(reason) = self.queued_recipient(message, &pane.id)? {
                return self.message_undeliverable(message, &pane.id, reason);
            }
        }
        let busy = self.pane_busy(&pane.id)?;
        match live {
            Some(agent) if !busy => {
                // Journaled before it is typed: a crash in between never
                // types it twice.
                // A Claude Code pane's message stays queued until its
                // submit shows (`deliver`): a crash in between types it
                // again rather than losing it.
                let claude = self.agent_cli(&agent)? == Some(AgentCli::Claude);
                let text = message_notification(message);
                let typed = claude.then(|| Typed::Message(message.id.clone()));
                let (submit, mut seqs) = self.submit(&agent, &text, typed, |daemon| {
                    if claude {
                        daemon.queue_message(message, &pane)
                    } else {
                        daemon.journal_delivered(message, &pane.id, &agent)
                    }
                })?;
                match submit {
                    Submit::Typed => {
                        let now = self.now();
                        self.sleep.last_delivery.insert(pane.id.0.clone(), now);
                        self.note_waiting_turn(&agent);
                        tracing::debug!(message = %message.id, agent = %agent.0, "message delivered");
                    }
                    // A Claude Code prompt or dialog would take the text
                    // and its Enter: it waits in the queue.
                    Submit::Held(hold) => {
                        tracing::debug!(message = %message.id, ?hold, "message held for the input box");
                        seqs.extend(self.queue_message(message, &pane)?);
                    }
                    Submit::Failed(error) => {
                        tracing::warn!(%error, message = %message.id, "could not type the message; queued");
                        if !self.pending()?.iter().any(|(id, _)| *id == message.id) {
                            seqs.extend(self.queue_message(message, &pane)?);
                        }
                    }
                }
                Ok(seqs)
            }
            Some(_) => self.queue_message(message, &pane),
            None if pane.sleeping.is_some() => {
                if self.plan_archived(&pane)? {
                    if let Some(seqs) = self.not_for_archived(message, &pane)? {
                        return Ok(seqs);
                    }
                }
                let mut seqs = self.queue_message(message, &pane)?;
                seqs.extend(self.wake_for_messages(&pane)?);
                Ok(seqs)
            }
            None => {
                tracing::debug!(message = %message.id, to = %message.to, "message recipient not live; journal only");
                Ok(Vec::new())
            }
        }
    }

    /// The submit of message `id`, typed into `pane`, showed: delivered.
    pub(crate) fn message_submitted(
        &mut self,
        id: &str,
        pane: &PaneId,
        agent: &AgentId,
    ) -> Result<Vec<u64>, DaemonError> {
        self.pending()?.retain(|(pending, _)| pending != id);
        let Some(message) = self
            .journal
            .message(id)?
            .filter(|message| message.delivered_at.is_none())
        else {
            return Ok(Vec::new());
        };
        tracing::info!(message = %id, pane = %pane.0, "message submit showed; delivered");
        self.journal_delivered(&message, pane, agent)
    }

    /// `MessageDelivered` for a message about to be typed.
    pub(crate) fn journal_delivered(
        &mut self,
        message: &OrchestrationMessage,
        pane: &PaneId,
        agent: &AgentId,
    ) -> Result<Vec<u64>, DaemonError> {
        let at = self.now().to_string();
        Ok(vec![self.journal.append(&Event::MessageDelivered {
            message_id: message.id.clone(),
            pane_id: pane.clone(),
            agent_id: agent.clone(),
            at,
        })?])
    }

    pub(crate) fn queue_message(
        &mut self,
        message: &OrchestrationMessage,
        pane: &Pane,
    ) -> Result<Vec<u64>, DaemonError> {
        tracing::info!(message = %message.id, pane = %pane.id.0, "message queued until its pane is live and ready");
        let seq = self.journal.append(&Event::MessageQueued {
            message_id: message.id.clone(),
            pane_id: pane.id.clone(),
        })?;
        self.pending()?.push((message.id.clone(), pane.id.clone()));
        Ok(vec![seq])
    }

    /// Why messages queued for sleeping `pane` do not wake it: it cannot
    /// resume, or its plan (or its parent plan) is archived. `None`: it
    /// wakes for them.
    fn wake_withheld(&self, pane: &Pane) -> Result<Option<String>, DaemonError> {
        let Some(sleep) = &pane.sleeping else {
            return Ok(None);
        };
        if sleep.cannot_resume.is_some() {
            if let Some(reason) = self.cannot_resume_now(pane) {
                return Ok(Some(format!("it cannot resume ({reason})")));
            }
        }
        Ok(self
            .plan_archived(pane)?
            .then(|| "its plan is archived".to_string()))
    }

    /// Whether `pane`'s plan (or its parent plan) is archived.
    fn plan_archived(&self, pane: &Pane) -> Result<bool, DaemonError> {
        let runs = self.journal.runs()?;
        Ok(runs
            .iter()
            .find(|run| run.id == pane.run_id)
            .is_some_and(|run| crate::family::effectively_archived(&runs, run)))
    }

    /// A message for sleeping `pane` of an archived plan, which is not
    /// woken for it: daemon notices are not queued (only a knowledge review
    /// is work someone may still wake the pane for), and an agent's goes to
    /// the workspace's Coordinator (ADR-008 section 2), which `message
    /// send` tells it. `None`: queue it, with its attention item (the
    /// user's own messages, and one of a run in no workspace).
    fn not_for_archived(
        &mut self,
        message: &OrchestrationMessage,
        pane: &Pane,
    ) -> Result<Option<Vec<u64>>, DaemonError> {
        match message.from.as_str() {
            "user" => Ok(None),
            "daemon" if message.message_type == "knowledge_review" => Ok(None),
            "daemon" => {
                tracing::info!(message = %message.id, pane = %pane.id.0, "notice for an archived plan's pane; not queued");
                Ok(Some(Vec::new()))
            }
            _ => self.route_from_archived(message, pane),
        }
    }

    /// Give up on the messages waiting for sleeping `pane_id` (the user
    /// dismissed its `messages-waiting` item): none is typed in later.
    pub(crate) fn discard_waiting(&mut self, pane_id: &PaneId) -> Result<Vec<u64>, DaemonError> {
        let ids: Vec<String> = self
            .pending()?
            .iter()
            .filter(|(_, queued)| queued == pane_id)
            .map(|(id, _)| id.clone())
            .collect();
        let at = self.now().to_string();
        let mut seqs = Vec::new();
        for id in &ids {
            seqs.push(self.journal.append(&Event::MessageDiscarded {
                message_id: id.clone(),
                pane_id: pane_id.clone(),
                at: at.clone(),
                reason: None,
            })?);
        }
        self.pending()?.retain(|(id, _)| !ids.contains(id));
        tracing::info!(pane = %pane_id.0, discarded = ids.len(), "waiting messages discarded");
        seqs.extend(self.clear_attention(&messages_waiting_attention_id(pane_id))?);
        Ok(seqs)
    }

    /// Give up on queued messages nobody will read (`MessageDiscarded`):
    /// their pane is not live and is gone (a worker's are left to
    /// `settle_undeliverable`, a role's pane is made at its first wake), or
    /// they waited
    /// [`QUEUED_MESSAGE_EXPIRY_MS`]. Every orchestrator restart notice
    /// listed such messages for a week ("still waits for pane
    /// pane-attempt-183979", queued 2026-10-21). At most once a minute.
    pub(crate) fn expire_queued_messages(&mut self, now: u64) -> Result<Vec<u64>, DaemonError> {
        if self
            .sleep
            .last_expiry_sweep
            .is_some_and(|at| now.saturating_sub(at) < EXPIRY_SWEEP_MS)
        {
            return Ok(Vec::new());
        }
        self.sleep.last_expiry_sweep = Some(now);
        if self.pending()?.is_empty() {
            return Ok(Vec::new());
        }
        let wall = Self::now_millis();
        // Ids and agents only: decoding every attempt asked for a 4 MiB
        // block each minute on a long-used journal.
        let attempts = self.journal.attempt_agents()?;
        let mut stale: Vec<(String, PaneId, &'static str)> = Vec::new();
        for (id, pane_id) in self.pending()?.clone() {
            if self.pane_agent(&pane_id)?.is_some() {
                continue;
            }
            let message = self.journal.message(&id)?;
            // One for a worker is settled by `settle_undeliverable`: moved to
            // its stage's newer worker, or archived once its stage is over
            // (a retry may still take it). Only a week's wait ends it here.
            let worker = attempts.iter().any(|(attempt, agent)| {
                pane_id.0 == format!("pane-{attempt}")
                    || message.as_ref().is_some_and(|message| {
                        agent.as_ref().is_some_and(|agent| *agent == message.to)
                    })
            });
            if let Some(message) = message.as_ref().filter(|_| worker) {
                if matches!(
                    self.queued_recipient(message, &pane_id)?,
                    Recipient::Moved(_)
                ) {
                    continue;
                }
            }
            // A role's pane is journaled only at its first wake
            // (`deliver_to_role`): not gone before that.
            let gone = !worker
                && self.journal.pane(&pane_id)?.is_none()
                && self.role_of_pane(&pane_id).is_none();
            let why = if gone {
                Some("its pane is gone")
            } else {
                message
                    .and_then(|message| message.created_at.parse::<u64>().ok())
                    .filter(|created| wall.saturating_sub(*created) >= QUEUED_MESSAGE_EXPIRY_MS)
                    .map(|_| "it waited a week")
            };
            if let Some(why) = why {
                stale.push((id, pane_id, why));
            }
        }
        let mut seqs = Vec::new();
        let at = now.to_string();
        let mut panes = HashSet::new();
        for (id, pane_id, why) in &stale {
            tracing::info!(message = %id, pane = %pane_id.0, why, "queued message nobody will read given up");
            seqs.push(self.journal.append(&Event::MessageDiscarded {
                message_id: id.clone(),
                pane_id: pane_id.clone(),
                at: at.clone(),
                reason: Some(format!("given up: {why}")),
            })?);
            panes.insert(pane_id.clone());
        }
        self.pending()?
            .retain(|(id, _)| !stale.iter().any(|(stale, _, _)| stale == id));
        for pane_id in panes {
            if !self.has_pending_for(&pane_id)? {
                seqs.extend(self.clear_attention(&messages_waiting_attention_id(&pane_id))?);
            }
        }
        Ok(seqs)
    }

    /// Messages wait for sleeping `pane`: wake it, unless it cannot resume
    /// or its plan is archived. Then they stay queued and an attention item
    /// says so, since nobody else sees them: an orchestrator that cannot
    /// resume after a restart would silently collect worker results,
    /// questions and stall notices.
    pub(crate) fn wake_for_messages(&mut self, pane: &Pane) -> Result<Vec<u64>, DaemonError> {
        // A role wakes fresh, when its batch window allows.
        if let Some(role) = self.role_of_pane(&pane.id) {
            self.schedule_role_wake(&role, false);
            return Ok(Vec::new());
        }
        let Some(why) = self.wake_withheld(pane)? else {
            self.enqueue_wake(pane.id.clone(), None);
            return Ok(Vec::new());
        };
        let waiting = self
            .pending()?
            .iter()
            .filter(|(_, queued)| *queued == pane.id)
            .count();
        let id = messages_waiting_attention_id(&pane.id);
        if waiting == 0 {
            return self.clear_attention(&id);
        }
        let name = if pane.title.trim().is_empty() {
            pane.id.0.clone()
        } else {
            pane.title.trim().to_string()
        };
        let plural = if waiting == 1 { " waits" } else { "s wait" };
        let act = if self.cannot_resume_now(pane).is_some() {
            "Start a new conversation in the pane to deliver them"
        } else {
            "Wake the pane to deliver them"
        };
        let label = format!(
            "{waiting} message{plural} for {name}, which sleeps and is not woken for them: {why}. {act}."
        );
        tracing::info!(pane = %pane.id.0, waiting, %why, "messages queued for a pane that is not woken for them");
        let item = AttentionItem {
            id,
            label,
            run_id: Some(pane.run_id.clone()),
            kind: Some(ATTENTION_MESSAGES_WAITING.into()),
            ..Default::default()
        };
        if self
            .journal
            .attention()?
            .iter()
            .any(|known| known.id == item.id && known.label == item.label)
        {
            return Ok(Vec::new());
        }
        Ok(vec![self
            .journal
            .append(&Event::AttentionUpserted { item })?])
    }

    /// Restoring a plan wakes its panes that collected messages while it
    /// was archived (those that can resume).
    pub(crate) fn wake_restored_panes(&mut self) -> Result<Vec<u64>, DaemonError> {
        let waiting: HashSet<String> = self
            .journal
            .attention()?
            .into_iter()
            .filter(|item| item.kind.as_deref() == Some(ATTENTION_MESSAGES_WAITING))
            .map(|item| item.id)
            .collect();
        let mut seqs = Vec::new();
        for pane in self.journal.panes()? {
            let id = messages_waiting_attention_id(&pane.id);
            if waiting.contains(&id)
                && pane.sleeping.is_some()
                && self.wake_withheld(&pane)?.is_none()
            {
                seqs.extend(self.clear_attention(&id)?);
                self.enqueue_wake(pane.id.clone(), None);
            }
        }
        Ok(seqs)
    }

    pub(crate) fn enqueue_wake(&mut self, pane_id: PaneId, attempt_id: Option<String>) {
        if self.sleep.waking.contains_key(&pane_id.0)
            || self
                .sleep
                .queue
                .iter()
                .any(|queued| queued.pane_id == pane_id)
        {
            return;
        }
        self.sleep.queue.push_back(WakeRequest {
            pane_id,
            attempt_id,
        });
    }

    /// Where live panes' last screens are saved between restarts.
    pub(crate) fn screen_file(&self, pane_id: &PaneId) -> Option<PathBuf> {
        let root = self.screens.as_ref()?;
        let encoded: String = pane_id
            .0
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        (!pane_id.0.is_empty() && pane_id.0.len() <= 100)
            .then(|| root.join(format!("{encoded}.txt")))
    }

    fn render_ring(&self, agent: &AgentId, restart: Option<&PaneRestart>) -> Option<(String, u64)> {
        let (bytes, cols, rows, end) = self.ring_tail(agent, restart)?;
        Some((screen::render(&bytes, cols, rows), end))
    }

    /// The tail of `agent`'s output a saved screen is drawn from (its
    /// scrollback included, within [`screen::screen_tail`]'s cap), copied
    /// under the ring's lock, with the pane's size and the ring end.
    fn ring_tail(
        &self,
        agent: &AgentId,
        restart: Option<&PaneRestart>,
    ) -> Option<(Vec<u8>, u16, u16, u64)> {
        let ring = self.rings.get(&agent.0)?.lock().ok()?;
        let (cols, rows) = restart.map_or((80, 24), |restart| (restart.cols, restart.rows));
        let lines = u16::try_from(screen::SCREEN_LINES)
            .unwrap_or(u16::MAX)
            .max(rows);
        let bytes = screen::screen_tail(&ring.bytes, cols, lines);
        Some((bytes, cols, rows, ring.end))
    }

    /// The pane's last screen: from its live agent, else as last saved.
    fn capture_screen(&self, pane: &Pane, agent: Option<&AgentId>) -> String {
        agent
            .and_then(|agent| self.render_ring(agent, pane.restart.as_ref()))
            .map(|(screen, _)| screen)
            .filter(|screen| !screen.is_empty())
            .or_else(|| {
                self.screen_file(&pane.id)
                    .and_then(|file| std::fs::read_to_string(file).ok())
            })
            .unwrap_or_default()
    }

    /// Screens `pump_wakes` left to save outside the lock (the wake pump
    /// thread draws and writes them: `ScreenSave::run`).
    pub(crate) fn take_screen_saves(&mut self) -> Vec<ScreenSave> {
        std::mem::take(&mut self.sleep.screen_saves)
    }

    /// Save live agent panes' screens now and then, so a pane asleep after a
    /// restart (or crash) still shows where it was. Only the output's tail
    /// is copied under the lock; drawing and writing it happen outside it
    /// when the wake pump thread runs (`dialogs.outside`), else inline.
    fn save_screens(&mut self, now: u64) -> Result<(), DaemonError> {
        let Some(root) = self.screens.clone() else {
            return Ok(());
        };
        let panes: HashMap<PaneId, Pane> = self
            .journal
            .panes()?
            .into_iter()
            .filter(agent_pane)
            .map(|pane| (pane.id.clone(), pane))
            .collect();
        for agent in self.journal.agents()? {
            let Some(pane) = panes.get(&agent.pane_id) else {
                continue;
            };
            let end = match self
                .rings
                .get(&agent.id.0)
                .and_then(|ring| ring.lock().ok())
            {
                Some(ring) => ring.end,
                None => continue,
            };
            let saved = self.sleep.screens_saved.get(&pane.id.0).copied();
            if saved.is_some_and(|(saved_end, at)| {
                saved_end == end || now.saturating_sub(at) < self.wake_tuning.screen_save_ms
            }) {
                continue;
            }
            let Some((bytes, cols, rows, end)) = self.ring_tail(&agent.id, pane.restart.as_ref())
            else {
                continue;
            };
            let Some(file) = self.screen_file(&pane.id) else {
                continue;
            };
            let save = ScreenSave {
                pane: pane.id.0.clone(),
                root: root.clone(),
                file,
                bytes,
                cols,
                rows,
            };
            if self.dialogs.outside {
                self.sleep.screen_saves.push(save);
            } else {
                save.run();
            }
            self.sleep
                .screens_saved
                .insert(pane.id.0.clone(), (end, now));
        }
        Ok(())
    }

    fn no_session_reason(&self, pane: &Pane, profile: &AgentProfile) -> String {
        match AgentCli::from_binary(&profile.binary) {
            Some(AgentCli::Claude) => {
                "Claude Code never wrote a transcript for this pane, so there is no conversation to resume".into()
            }
            _ if self.legacy_unscoped_omp(&pane.id, profile).unwrap_or(false) => {
                "this omp pane predates per-pane session directories, so its conversation cannot be found".into()
            }
            _ => "no omp session was recorded for this pane, so there is no conversation to resume".into(),
        }
    }

    /// How `pane` wakes: its native resume argv, or for `fresh` a new
    /// conversation. Plain terminals start a fresh shell either way. `Err`
    /// explains why an agent pane cannot resume.
    fn wake_launch(&self, pane: &Pane, fresh: bool) -> Result<Launch, String> {
        let restart = pane
            .restart
            .as_ref()
            .ok_or("this pane has no launch record")?;
        let profile = restart.profile.clone();
        if AgentCli::from_binary(&profile.binary).is_none() {
            let (binary, argv) = Self::fresh_shell();
            return Ok(Launch {
                binary,
                argv,
                resuming: false,
                profile,
            });
        }
        if fresh {
            return Ok(Self::fresh_launch(profile));
        }
        // A move to another account waiting for this wake resumes there
        // (`account_move`).
        let profile = match self.wake_move(pane, &profile) {
            Ok(moved) => moved.unwrap_or(profile),
            Err(reason) => {
                tracing::warn!(pane = %pane.id.0, %reason, "account move cannot happen; waking on the old account");
                profile
            }
        };
        match self.recovery_argv(&pane.id, &restart.cwd, &profile, &mut HashSet::new()) {
            Ok(Some(argv)) => Ok(Launch {
                binary: profile.binary.clone(),
                argv,
                resuming: true,
                profile,
            }),
            // Claude Code writes its transcript with the first prompt: a
            // session without one never took a prompt (an orchestrator of a
            // plan made elsewhere), so a new conversation loses nothing.
            Ok(None)
                if AgentCli::from_binary(&profile.binary) == Some(AgentCli::Claude)
                    && profile.native_session.is_some() =>
            {
                Ok(Self::fresh_launch(profile))
            }
            Ok(None) => Err(self.no_session_reason(pane, &profile)),
            Err(error) => Err(error.to_string()),
        }
    }

    fn fresh_launch(mut profile: AgentProfile) -> Launch {
        profile.native_session = None;
        let argv = if Self::omp_binary(&profile.binary) && !profile.profile.is_empty() {
            sambl_harness_omp::argv(&profile)
        } else {
            profile.args.clone()
        };
        Launch {
            binary: profile.binary.clone(),
            argv,
            resuming: false,
            profile,
        }
    }

    /// Why sleeping `pane` cannot resume, looked at again: a reason recorded
    /// when it fell asleep may no longer hold (a Claude Code pane without a
    /// transcript starts fresh now).
    pub(crate) fn cannot_resume_now(&self, pane: &Pane) -> Option<String> {
        pane.sleeping.as_ref()?.cannot_resume.as_ref()?;
        self.wake_launch(pane, false).err()
    }

    /// Put `pane_id` to sleep: save its last screen, stop its agent, keep
    /// everything else. Already asleep: nothing to do.
    pub(crate) fn sleep_pane(
        &mut self,
        pane_id: &PaneId,
        reason: SleepReason,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(stop) = self.begin_sleep_pane(pane_id, reason)? else {
            return Ok(Vec::new());
        };
        let codes = stop.wait();
        self.finish_sleep_pane(stop, codes)
    }

    /// [`Self::sleep_pane`] up to its agents told to stop (at once); waiting
    /// for them to exit ([`PaneStop::wait`]) needs no lock, and
    /// [`Self::finish_sleep_pane`] records it. `None`: asleep already.
    pub(crate) fn begin_sleep_pane(
        &mut self,
        pane_id: &PaneId,
        reason: SleepReason,
    ) -> Result<Option<PaneStop>, DaemonError> {
        let pane = self.pane(pane_id)?;
        if pane.sleeping.is_some() {
            return Ok(None);
        }
        if pane.restart.is_none() {
            return Err(DaemonError::Rejected(format!(
                "pane {} has no launch record, so it could never wake; close it instead",
                pane_id.0
            )));
        }
        if let Some(attempt) = self.active_worker_pane(&pane)? {
            return Err(DaemonError::Rejected(format!(
                "pane {} runs the worker of attempt {attempt}; pause the plan with Stop workers instead",
                pane_id.0
            )));
        }
        let agents: Vec<AgentId> = self
            .journal
            .agents()?
            .into_iter()
            .filter(|agent| agent.pane_id == *pane_id)
            .map(|agent| agent.id)
            .collect();
        let live = agents.iter().find(|agent| self.live_pty(agent).is_some());
        let screen = self.capture_screen(&pane, live);
        let cannot_resume = self.wake_launch(&pane, false).err();
        let agents = agents
            .into_iter()
            .map(|agent| {
                let pty = self.ptys.remove(&agent.0);
                if let Some(pty) = &pty {
                    self.rings.remove(&agent.0);
                    self.kill_tree(&agent, pty);
                }
                (agent, pty)
            })
            .collect();
        Ok(Some(PaneStop {
            pane_id: pane_id.clone(),
            reason,
            screen,
            cannot_resume,
            agents,
        }))
    }

    /// Record a [`PaneStop`]: its agents' exits (`codes`, in order) and the
    /// pane asleep. What changed meanwhile wins: an exit recorded already
    /// is not recorded again, and a pane closed or asleep since stays so.
    pub(crate) fn finish_sleep_pane(
        &mut self,
        stop: PaneStop,
        codes: Vec<u32>,
    ) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        for ((agent_id, _), code) in stop.agents.iter().zip(codes) {
            if self.journal.agent(agent_id)?.is_some() {
                seqs.push(self.journal.append(&Event::AgentExited {
                    agent_id: agent_id.clone(),
                    code,
                })?);
            }
        }
        let pane_id = &stop.pane_id;
        if !matches!(self.journal.pane(pane_id)?, Some(pane) if pane.sleeping.is_none()) {
            return Ok(seqs);
        }
        let at = self.now();
        seqs.push(self.journal.append(&Event::PaneSlept {
            pane_id: pane_id.clone(),
            sleep: PaneSleep {
                reason: stop.reason,
                at: at.to_string(),
                screen: stop.screen,
                cannot_resume: stop.cannot_resume,
            },
        })?);
        self.forget_pane(pane_id);
        tracing::info!(pane = %pane_id.0, reason = ?stop.reason, "pane asleep");
        Ok(seqs)
    }

    /// Drop in-memory wake state of a pane that sleeps or closed.
    pub(crate) fn forget_pane(&mut self, pane_id: &PaneId) {
        self.sleep.waking.remove(&pane_id.0);
        self.sleep.queue.retain(|queued| queued.pane_id != *pane_id);
        self.sleep.activity.remove(&pane_id.0);
        self.sleep.last_delivery.remove(&pane_id.0);
        self.sleep.confirm.remove(&pane_id.0);
        self.sleep.notices.remove(&pane_id.0);
    }

    /// A closed pane will never take its queued messages.
    pub(crate) fn drop_pending_for(&mut self, pane_id: &PaneId) {
        if let Some(pending) = self.sleep.pending.as_mut() {
            pending.retain(|(_, pane)| pane != pane_id);
        }
    }

    fn wake_failed(&mut self, pane_id: &PaneId, reason: &str) -> Result<u64, DaemonError> {
        let at = self.now().to_string();
        Ok(self.journal.append(&Event::PaneWakeFailed {
            pane_id: pane_id.clone(),
            reason: reason.into(),
            at,
        })?)
    }

    /// A pane was relaunched: record it and wait for it to be ready.
    pub(crate) fn woken(&mut self, pane_id: &PaneId, fresh: bool) -> Result<Vec<u64>, DaemonError> {
        let now = self.now();
        let seq = self.journal.append(&Event::PaneWoken {
            pane_id: pane_id.clone(),
            at: now.to_string(),
            fresh,
        })?;
        // Its queued messages go in now.
        let mut seqs = vec![seq];
        seqs.extend(self.clear_attention(&messages_waiting_attention_id(pane_id))?);
        seqs.extend(self.clear_attention(&pane_wake_failed_attention_id(pane_id))?);
        if let Some(agent_id) = self.pane_agent(pane_id)? {
            self.sleep.waking.insert(
                pane_id.0.clone(),
                Waking {
                    agent_id,
                    started: now,
                    box_since: None,
                },
            );
        }
        self.sleep.last_wake_start = Some(now);
        Ok(seqs)
    }

    /// Wake a sleeping pane now: resume its conversation (or, `fresh`, start
    /// a new one) in the same pane with the same role. Its queued messages
    /// follow once it is ready.
    pub(crate) fn wake_pane(
        &mut self,
        pane_id: &PaneId,
        fresh: bool,
    ) -> Result<Vec<u64>, DaemonError> {
        // A role never resumes: every wake is a fresh conversation.
        if let Some(role) = self.role_of_pane(pane_id) {
            return self.user_wake_role(&role);
        }
        let pane = self.pane(pane_id)?;
        if pane.sleeping.is_none() {
            if self.pane_agent(pane_id)?.is_some() {
                return Ok(Vec::new());
            }
            // Its agent is gone (one that died before Exited sleeps were
            // recorded): it sleeps as exited, then wakes like any.
            let Some(mut seqs) = self.sleep_dead_pane(pane_id)? else {
                return Err(DaemonError::Rejected(format!(
                    "pane {} is not asleep",
                    pane_id.0
                )));
            };
            seqs.extend(self.wake_pane(pane_id, fresh)?);
            return Ok(seqs);
        }
        self.sleep.queue.retain(|queued| queued.pane_id != *pane_id);
        if let Some(attempt) = self.active_worker_pane(&pane)? {
            return self.wake_worker(&attempt, pane_id);
        }
        // A move waiting for this wake goes where there is room now
        // (`account_switch`).
        let (pane, mut settled) = if fresh {
            (pane, Vec::new())
        } else {
            self.settle_wake_move(&pane)?
        };
        let launch = match self.wake_launch(&pane, fresh) {
            Ok(launch) => launch,
            Err(reason) => {
                self.wake_failed(pane_id, &reason)?;
                return Err(DaemonError::Rejected(format!(
                    "cannot resume pane {}: {reason}. Start a new conversation in it instead (`sambl pane wake --fresh`)",
                    pane_id.0
                )));
            }
        };
        if fresh {
            self.retire_omp_sessions(&pane, &launch.profile);
        }
        let Some(restart) = pane.restart.clone() else {
            return Err(DaemonError::Rejected(format!(
                "pane {} has no launch record",
                pane_id.0
            )));
        };
        let launched = launch.profile.clone();
        if let Err(error) = self.spawn_session(
            pane.run_id.clone(),
            pane.id.clone(),
            pane.title.clone(),
            launch.profile,
            launch.binary,
            launch.argv,
            restart.cwd,
            restart.cols,
            restart.rows,
            launch.resuming,
            None,
        ) {
            let reason = error.to_string();
            self.wake_failed(pane_id, &reason)?;
            return Err(DaemonError::Rejected(format!(
                "pane {} did not wake: {reason}",
                pane_id.0
            )));
        }
        tracing::info!(pane = %pane_id.0, fresh, resumed = launch.resuming, "pane woken");
        let mut seqs = std::mem::take(&mut settled);
        seqs.extend(self.woken(pane_id, fresh)?);
        seqs.extend(self.after_wake_move(&pane, &restart.profile, &launched)?);
        if launch.resuming {
            self.owe_restart_notice(&pane, None)?;
        }
        Ok(seqs)
    }

    /// A new omp conversation in a pane must not sit beside the old one in
    /// its session directory: recovery would find two and refuse both. The
    /// old sessions move aside, never deleted.
    pub(crate) fn retire_omp_sessions(&self, pane: &Pane, profile: &AgentProfile) {
        if !Self::omp_binary(&profile.binary) {
            return;
        }
        let Ok(Some(dir)) = self.pane_session_dir(&pane.id) else {
            return;
        };
        let has_sessions = std::fs::read_dir(&dir)
            .map(|entries| entries.flatten().next().is_some())
            .unwrap_or(false);
        if has_sessions {
            let retired = dir.with_extension(format!("retired-{}", self.now()));
            if let Err(error) = std::fs::rename(&dir, &retired) {
                tracing::warn!(%error, pane = %pane.id.0, "could not move old omp sessions aside");
            }
        }
    }

    /// Relaunch the worker of running `attempt_id` into its pane after a
    /// restart: resume its native session when it has one (it is then owed
    /// a restart notice), else, or when the resume fails, start it fresh in
    /// the same attempt and checkout (`relaunch_worker_fresh`). Only a failed
    /// fresh start ends the attempt (retryable while under the attempt cap).
    pub(crate) fn wake_worker(
        &mut self,
        attempt_id: &str,
        pane_id: &PaneId,
    ) -> Result<Vec<u64>, DaemonError> {
        let attempts = self.journal.attempts()?;
        let Some(attempt) = attempts.iter().find(|attempt| {
            attempt.id == attempt_id
                && matches!(
                    attempt.status,
                    AttemptStatus::Created | AttemptStatus::Running
                )
        }) else {
            // Cancelled or finished while queued: nothing to relaunch.
            return Ok(Vec::new());
        };
        let attempt = attempt.clone();
        let counted = Self::counted_attempts(&attempts, &attempt);
        let stage = self.stage_for_run(&attempt.run_id, &attempt.stage_id)?;
        let pane = self.pane(pane_id)?;
        // A move waiting for this wake goes where there is room now
        // (`account_switch`).
        let (pane, settled) = self.settle_wake_move(&pane)?;
        let Some(restart) = pane.restart.clone() else {
            return self.fail_restarted_attempt(
                &attempt,
                &stage,
                counted,
                "daemon restart could not relaunch worker".into(),
            );
        };
        let before = restart.profile;
        // A move to another account waiting for this wake resumes there
        // (`account_move`).
        let profile = match self.wake_move(&pane, &before) {
            Ok(moved) => moved.unwrap_or_else(|| before.clone()),
            Err(reason) => {
                tracing::warn!(pane = %pane.id.0, %reason, "account move cannot happen; waking the worker on the old account");
                before.clone()
            }
        };
        match self.recovery_argv(&pane.id, &restart.cwd, &profile, &mut HashSet::new()) {
            Err(error) => {
                tracing::warn!(pane = %pane.id.0, %error, "native session metadata is invalid or ambiguous; starting the worker fresh");
            }
            Ok(None) => {}
            Ok(Some(argv)) => match self.spawn_session(
                attempt.run_id.clone(),
                pane.id.clone(),
                pane.title.clone(),
                profile.clone(),
                profile.binary.clone(),
                argv,
                restart.cwd,
                restart.cols,
                restart.rows,
                true,
                Some(attempt.id.clone()),
            ) {
                Ok(seq) => {
                    let mut seqs = settled;
                    seqs.push(seq);
                    seqs.extend(self.woken(&pane.id, false)?);
                    if let Some(agent) = self.pane_agent(&pane.id)? {
                        self.sleep
                            .resumed_workers
                            .insert(agent.0, attempt.id.clone());
                    }
                    seqs.extend(self.after_wake_move(&pane, &before, &profile)?);
                    self.owe_restart_notice(&pane, Some(attempt.id.clone()))?;
                    return Ok(seqs);
                }
                Err(error) => {
                    tracing::warn!(pane = %pane.id.0, %error, "native worker resume failed; starting the worker fresh");
                }
            },
        }
        self.relaunch_worker_fresh(&attempt, &stage, counted, &pane)
    }

    /// Start the worker of running `attempt` again in its pane and checkout
    /// with its brief, told that an interrupted run left its work there. The
    /// attempt stays the same, so it uses up no retry.
    pub(crate) fn relaunch_worker_fresh(
        &mut self,
        attempt: &StageAttempt,
        stage: &Stage,
        counted: u32,
        pane: &Pane,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(restart) = pane.restart.clone() else {
            return self.fail_restarted_attempt(
                attempt,
                stage,
                counted,
                "daemon restart could not relaunch worker".into(),
            );
        };
        let mut profile = restart.profile;
        // A new conversation: the old one moves aside so recovery never
        // finds two, and a Claude launch mints its own session ID.
        profile.native_session = None;
        self.retire_omp_sessions(pane, &profile);
        let argv = self.fresh_worker_argv(attempt, stage, &profile)?;
        match self.spawn_session(
            attempt.run_id.clone(),
            pane.id.clone(),
            pane.title.clone(),
            profile.clone(),
            profile.binary.clone(),
            argv,
            restart.cwd,
            restart.cols,
            restart.rows,
            false,
            Some(attempt.id.clone()),
        ) {
            Ok(seq) => {
                let mut seqs = vec![seq];
                seqs.extend(self.woken(&pane.id, true)?);
                Ok(seqs)
            }
            Err(error) => {
                let message = format!("worker restart failed: {error}");
                tracing::warn!(pane = %pane.id.0, %message, "worker relaunch failed; attempt remains retryable");
                self.fail_restarted_attempt(attempt, stage, counted, message)
            }
        }
    }

    /// Launch arguments of a worker started fresh in its interrupted attempt.
    pub(crate) fn fresh_worker_argv(
        &self,
        attempt: &StageAttempt,
        stage: &Stage,
        profile: &AgentProfile,
    ) -> Result<Vec<String>, DaemonError> {
        let mut argv = profile.args.clone();
        argv.push(format!(
            "{}\n\n{INTERRUPTED_BRIEF}",
            self.worker_brief(attempt, stage)?
        ));
        Ok(argv)
    }

    /// A worker resumed after a restart exited before it was ready (its
    /// resume failed after all): start it fresh in the same attempt rather
    /// than fail it. Returns None when `agent_id` is no such worker.
    pub(crate) fn resume_exited(
        &mut self,
        agent_id: &AgentId,
    ) -> Result<Option<Vec<u64>>, DaemonError> {
        let Some(attempt_id) = self.sleep.resumed_workers.remove(&agent_id.0) else {
            return Ok(None);
        };
        let attempts = self.journal.attempts()?;
        let Some(attempt) = attempts.iter().find(|attempt| {
            attempt.id == attempt_id
                && attempt.agent_id.as_ref() == Some(agent_id)
                && matches!(
                    attempt.status,
                    AttemptStatus::Created | AttemptStatus::Running
                )
        }) else {
            return Ok(None);
        };
        let attempt = attempt.clone();
        let Some(pane_id) = self.journal.agent_pane(agent_id)? else {
            return Ok(None);
        };
        let pane = self.pane(&pane_id)?;
        self.sleep.notices.remove(&pane_id.0);
        self.sleep.waking.remove(&pane_id.0);
        let counted = Self::counted_attempts(&attempts, &attempt);
        let stage = self.stage_for_run(&attempt.run_id, &attempt.stage_id)?;
        tracing::warn!(pane = %pane_id.0, attempt = %attempt.id, "resumed worker exited before it was ready; starting it fresh");
        self.relaunch_worker_fresh(&attempt, &stage, counted, &pane)
            .map(Some)
    }

    pub(crate) fn fail_restarted_attempt(
        &mut self,
        attempt: &StageAttempt,
        stage: &Stage,
        counted: u32,
        reason: String,
    ) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = vec![self.journal.append(&Event::AttemptFinished {
            attempt_id: attempt.id.clone(),
            status: AttemptStatus::Failed,
            finished_at: Self::now_millis().to_string(),
            exit_reason: Some(reason),
        })?];
        if !matches!(stage.status, StageStatus::Done | StageStatus::Skipped) {
            let retryable = counted < crate::MAX_ATTEMPTS;
            seqs.push(self.journal.append(&Event::StageUpdated {
                run_id: attempt.run_id.clone(),
                stage_id: attempt.stage_id.clone(),
                status: if retryable {
                    StageStatus::Queued
                } else {
                    StageStatus::Failed
                },
                progress: stage.progress,
                done_items: stage.done_items,
                total_items: stage.total_items,
            })?);
        }
        Ok(seqs)
    }

    /// `pane`, an agent pane whose agent is gone while it was awake (it
    /// crashed, was refused memory, or quit), sleeps as exited
    /// ([`SleepReason::Exited`]) with `screen` as its last screen: `pane
    /// wake` and queued messages resume it like any sleeping pane.
    pub(crate) fn mark_exited(
        &mut self,
        pane: &Pane,
        screen: String,
    ) -> Result<Vec<u64>, DaemonError> {
        let cannot_resume = self.wake_launch(pane, false).err();
        let seq = self.journal.append(&Event::PaneSlept {
            pane_id: pane.id.clone(),
            sleep: PaneSleep {
                reason: SleepReason::Exited,
                at: self.now().to_string(),
                screen,
                cannot_resume,
            },
        })?;
        self.forget_pane(&pane.id);
        Ok(vec![seq])
    }

    /// Whether `pane` is an agent pane that sleeps as exited when its agent
    /// is gone: not a plain terminal, a role's pane (roles wake fresh on
    /// their own) or a worker's (its attempt settles the exit), and with no
    /// other live agent in it.
    fn exits_to_sleep(&self, pane: &Pane, agent: Option<&AgentId>) -> Result<bool, DaemonError> {
        if pane.sleeping.is_some()
            || !agent_pane(pane)
            || self.role_of_pane(&pane.id).is_some()
            || self.pane_agent(&pane.id)?.is_some()
        {
            return Ok(false);
        }
        let worker = self.journal.attempts()?.iter().any(|attempt| {
            pane.id.0 == format!("pane-{}", attempt.id)
                || (agent.is_some() && attempt.agent_id.as_ref() == agent)
        });
        Ok(!worker)
    }

    /// `pane_id`, if it is an agent pane left awake with no live agent (its
    /// agent died before this daemon recorded it, or under a daemon from
    /// before Exited sleeps), sleeps as exited now. `None`: no such pane.
    pub(crate) fn sleep_dead_pane(
        &mut self,
        pane_id: &PaneId,
    ) -> Result<Option<Vec<u64>>, DaemonError> {
        let Some(pane) = self.journal.pane(pane_id)? else {
            return Ok(None);
        };
        if !self.exits_to_sleep(&pane, None)? {
            return Ok(None);
        }
        let screen = self.capture_screen(&pane, None);
        tracing::info!(pane = %pane_id.0, "pane without a live agent sleeps as exited");
        self.mark_exited(&pane, screen).map(Some)
    }

    /// Agent `agent_id` exited by itself with `code` (`poll_exits`; not the
    /// worker of a running attempt). Its pane sleeps as exited, with the
    /// agent's last screen. An exit before its wake was ready is a failed
    /// start, tried again ([`Self::wake_retry`]); otherwise messages already
    /// queued for it wake it again a minute later, paced the same way, so a
    /// pane that dies at every wake is not relaunched in a loop.
    pub(crate) fn agent_exited(
        &mut self,
        agent_id: &AgentId,
        code: u32,
    ) -> Result<Vec<u64>, DaemonError> {
        let failed_start = self.sleep.start_failed.remove(&agent_id.0);
        let pane_id = match self.ring_panes.get(&agent_id.0) {
            Some(pane) => pane.clone(),
            None => match self.journal.agent_pane(agent_id)? {
                Some(pane) => pane,
                None => return Ok(Vec::new()),
            },
        };
        let failed_start = failed_start
            || self
                .sleep
                .waking
                .get(&pane_id.0)
                .is_some_and(|waking| waking.agent_id == *agent_id);
        let Some(pane) = self.journal.pane(&pane_id)? else {
            return Ok(Vec::new());
        };
        // An archived plan's dead pane is closed by upkeep instead.
        if !self.exits_to_sleep(&pane, Some(agent_id))? || self.plan_archived(&pane)? {
            return Ok(Vec::new());
        }
        tracing::warn!(pane = %pane_id.0, agent = %agent_id.0, code, failed_start, "agent exited while its pane was awake; the pane sleeps as exited and wakes again like any sleeping pane");
        let screen = self.capture_screen(&pane, Some(agent_id));
        let mut seqs = self.mark_exited(&pane, screen)?;
        if failed_start {
            let error = format!("its agent exited with code {code} before it was ready");
            seqs.extend(self.wake_retry(&pane_id, &error, code != STATUS_COMMITMENT_LIMIT)?);
        } else if self.has_pending_for(&pane_id)? {
            seqs.extend(self.wake_retry(&pane_id, "", false)?);
        }
        Ok(seqs)
    }

    /// The queued wake of `pane_id` failed with `error`: try it again,
    /// unless it cannot resume (messages then wait with their item) or its
    /// plan is archived. A start Windows refused for commit uses up no try.
    fn queued_wake_failed(
        &mut self,
        pane_id: &PaneId,
        error: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(pane) = self.journal.pane(pane_id)? else {
            return Ok(Vec::new());
        };
        if pane.sleeping.is_none() || self.wake_withheld(&pane)?.is_some() {
            return Ok(Vec::new());
        }
        self.wake_retry(pane_id, error, !commit_refused(error))
    }

    /// Try the wake of sleeping `pane_id` again after [`wake_retry_delay`]
    /// (`pump_wake_retries`). `counts`: the failure uses up a try (`error`
    /// says what failed; empty when nothing did); after [`PANE_WAKE_TRIES`]
    /// a `pane-wake-failed` item says so and Sambl stops trying. Cleared
    /// once a wake of the pane gets ready.
    fn wake_retry(
        &mut self,
        pane_id: &PaneId,
        error: &str,
        counts: bool,
    ) -> Result<Vec<u64>, DaemonError> {
        let now = self.now();
        let retry = self
            .sleep
            .wake_retries
            .entry(pane_id.0.clone())
            .or_default();
        if counts {
            retry.failures += 1;
        }
        if !error.is_empty() {
            retry.error = error.to_string();
        }
        if let Some(delay) = wake_retry_delay(retry.failures) {
            retry.set = now;
            retry.due = now.saturating_add(delay);
            tracing::info!(pane = %pane_id.0, failures = retry.failures, delay_ms = delay, "pane wake tried again later");
            return Ok(Vec::new());
        }
        let error = self
            .sleep
            .wake_retries
            .remove(&pane_id.0)
            .map(|retry| retry.error)
            .unwrap_or_default();
        let Some(pane) = self.journal.pane(pane_id)? else {
            return Ok(Vec::new());
        };
        let name = match pane.title.trim() {
            "" => pane.id.0.clone(),
            title => title.to_string(),
        };
        tracing::warn!(pane = %pane_id.0, %error, "pane wake failed {PANE_WAKE_TRIES} times; not tried again");
        let item = AttentionItem {
            id: pane_wake_failed_attention_id(pane_id),
            label: format!(
                "{name} did not wake after {PANE_WAKE_TRIES} tries (last: {error}). Sambl stopped trying: wake it again, or start a new conversation in it."
            ),
            run_id: Some(pane.run_id.clone()),
            kind: Some(ATTENTION_PANE_WAKE_FAILED.into()),
            ..Default::default()
        };
        Ok(vec![self
            .journal
            .append(&Event::AttentionUpserted { item })?])
    }

    /// Queue the retries that are due ([`Self::wake_retry`]): for a pane
    /// still asleep that may wake; one that woke, closed, cannot resume or
    /// belongs to an archived plan is dropped (its messages then wait with
    /// their item).
    fn pump_wake_retries(&mut self, now: u64) -> Result<Vec<u64>, DaemonError> {
        if self.sleep.wake_retries.is_empty() {
            return Ok(Vec::new());
        }
        let due: Vec<String> = self
            .sleep
            .wake_retries
            .iter()
            .filter(|(_, retry)| self.deadline_passed(now, retry.set, retry.due))
            .map(|(pane, _)| pane.clone())
            .collect();
        let mut seqs = Vec::new();
        for pane in due {
            if self.sleep.waking.contains_key(&pane)
                || self
                    .sleep
                    .queue
                    .iter()
                    .any(|queued| queued.pane_id.0 == pane)
            {
                continue;
            }
            let pane_id = PaneId(pane);
            match self.journal.pane(&pane_id)? {
                Some(pane) if pane.sleeping.is_some() => {
                    if self.wake_withheld(&pane)?.is_none() {
                        self.enqueue_wake(pane_id, None);
                    } else {
                        self.sleep.wake_retries.remove(&pane_id.0);
                        seqs.extend(self.wake_for_messages(&pane)?);
                    }
                }
                _ => {
                    self.sleep.wake_retries.remove(&pane_id.0);
                }
            }
        }
        Ok(seqs)
    }

    /// `by`, a new orchestrator of `run_id` launched because none could be
    /// woken (`launch_orchestrator`), replaces the run's other orchestrator
    /// panes that have no live agent, asleep or dead (`PaneReplaced`): they
    /// close and their queued messages move to it, so no restart or message
    /// wakes them beside it.
    pub(crate) fn replace_orchestrators(
        &mut self,
        run_id: &RunId,
        by: &PaneId,
    ) -> Result<Vec<u64>, DaemonError> {
        let workers: HashSet<String> = self
            .journal
            .attempts()?
            .into_iter()
            .map(|attempt| format!("pane-{}", attempt.id))
            .collect();
        let mut old = Vec::new();
        for pane in self.journal.panes()? {
            if pane.run_id == *run_id
                && pane.id != *by
                && is_orchestrator(&pane)
                && agent_pane(&pane)
                && !workers.contains(&pane.id.0)
                && self.role_of_pane(&pane.id).is_none()
                && self.pane_agent(&pane.id)?.is_none()
            {
                old.push(pane.id);
            }
        }
        let mut seqs = Vec::new();
        for pane_id in old {
            tracing::info!(pane = %pane_id.0, by = %by.0, "orchestrator pane replaced by a new one");
            seqs.extend(self.close_pane(&pane_id, Some(by))?);
        }
        Ok(seqs)
    }

    /// Restart recovery, before panes are put to sleep: per run, the
    /// orchestrator panes older than the one kept (the newest that had an
    /// agent at shutdown, else the newest) that had no agent then are
    /// replaced by it. A daemon from before `PaneReplaced` left such panes
    /// beside the orchestrator `plan start` launched, and a restart woke
    /// them all (2026-12-01). `panes` in journal order; `running`: panes
    /// with an agent at shutdown. Returns the panes replaced.
    pub(crate) fn replace_stale_orchestrators(
        &mut self,
        panes: &[Pane],
        running: &HashSet<PaneId>,
        workers: &HashSet<PaneId>,
    ) -> Result<HashSet<PaneId>, DaemonError> {
        let mut by_run: HashMap<&RunId, Vec<&Pane>> = HashMap::new();
        for pane in panes {
            if is_orchestrator(pane)
                && agent_pane(pane)
                && !workers.contains(&pane.id)
                && self.role_of_pane(&pane.id).is_none()
            {
                by_run.entry(&pane.run_id).or_default().push(pane);
            }
        }
        let mut replaced = HashSet::new();
        for orchestrators in by_run.values() {
            let keep = orchestrators
                .iter()
                .rposition(|pane| running.contains(&pane.id))
                .unwrap_or(orchestrators.len() - 1);
            let by = orchestrators[keep].id.clone();
            for pane in &orchestrators[..keep] {
                if running.contains(&pane.id) {
                    continue;
                }
                tracing::info!(pane = %pane.id.0, by = %by.0, "stale orchestrator pane replaced at restart");
                self.close_pane(&pane.id, Some(&by))?;
                replaced.insert(pane.id.clone());
            }
        }
        Ok(replaced)
    }

    /// Restart recovery: an agent pane comes back asleep, with the screen
    /// last saved for it. Returns whether it has messages waiting (wake it).
    /// A running worker's pane relaunches with its brief when it has no
    /// session to resume, so it never counts as unable to resume.
    pub(crate) fn sleep_after_restart(
        &mut self,
        pane: &Pane,
        worker: bool,
    ) -> Result<bool, DaemonError> {
        if pane.sleeping.is_none() {
            let screen = self
                .screen_file(&pane.id)
                .and_then(|file| std::fs::read_to_string(file).ok())
                .unwrap_or_default();
            let cannot_resume = if worker {
                None
            } else {
                self.wake_launch(pane, false).err()
            };
            self.journal.append(&Event::PaneSlept {
                pane_id: pane.id.clone(),
                sleep: PaneSleep {
                    reason: SleepReason::Restart,
                    at: self.now().to_string(),
                    screen,
                    cannot_resume,
                },
            })?;
        }
        self.has_pending_for(&pane.id)
    }

    /// Archiving plans puts their agent panes to sleep; running workers
    /// are left alone (an archived plan has none). The first look of
    /// [`sleep_runs_panes_stepwise`]: each pane's agents told to stop.
    fn begin_sleep_run_panes(
        &mut self,
        run_ids: &[RunId],
        reason: SleepReason,
    ) -> Result<Vec<PaneStop>, DaemonError> {
        let mut stops = Vec::new();
        for pane in self.journal.panes()? {
            if !run_ids.contains(&pane.run_id) || pane.sleeping.is_some() || !agent_pane(&pane) {
                continue;
            }
            if self.pane_agent(&pane.id)?.is_none() || self.active_worker_pane(&pane)?.is_some() {
                continue;
            }
            match self.begin_sleep_pane(&pane.id, reason) {
                Ok(stop) => stops.extend(stop),
                Err(error) => {
                    tracing::warn!(%error, pane = %pane.id.0, "could not put pane to sleep")
                }
            }
        }
        Ok(stops)
    }

    /// A stage of the plan runs or waits for a checkout, disk space, a base
    /// branch or a held merge: its orchestrator is needed.
    fn plan_busy(&self, run: &Run) -> Result<bool, DaemonError> {
        let running = self.journal.stages()?.iter().any(|stage| {
            run.pipeline.stages.contains(&stage.id) && stage.status == StageStatus::Running
        });
        let active = self.journal.attempts()?.iter().any(|attempt| {
            attempt.run_id == run.id
                && matches!(
                    attempt.status,
                    AttemptStatus::Created | AttemptStatus::Running
                )
        });
        let held = self
            .journal
            .attention()?
            .iter()
            .any(|item| item.id == session_dirty_checkout_attention_id(&run.id));
        Ok(running || active || held)
    }

    /// Idle minutes after which `pane` sleeps, if it ever idle-sleeps: agent
    /// panes of archived plans, and orchestrators of active plans while no
    /// stage of theirs runs or waits. Workers of running attempts never do.
    fn idle_limit(
        &self,
        pane: &Pane,
        run: &Run,
        settings: &GlobalSettings,
    ) -> Result<Option<u32>, DaemonError> {
        if !agent_pane(pane) || self.active_worker_pane(pane)?.is_some() {
            return Ok(None);
        }
        let minutes = if run.archived {
            run.settings
                .archived_idle_sleep_minutes
                .unwrap_or(settings.archived_idle_sleep_minutes)
        } else if is_orchestrator(pane) && !run.is_session() {
            if self.plan_busy(run)? {
                return Ok(None);
            }
            run.settings
                .orchestrator_idle_sleep_minutes
                .unwrap_or(settings.orchestrator_idle_sleep_minutes)
        } else {
            return Ok(None);
        };
        Ok((minutes > 0).then_some(minutes))
    }

    /// Milliseconds since `pane_id`'s last output, input or delivered
    /// message (its agent `agent`).
    pub(crate) fn pane_idle_ms(&self, pane_id: &PaneId, agent: &AgentId, now: u64) -> u64 {
        let output = self.last_output(agent).unwrap_or(0);
        let last = output.max(self.sleep.activity.get(&pane_id.0).copied().unwrap_or(0));
        self.elapsed_since(now, last)
    }

    /// Put every pane idle `min_idle_ms` or more to sleep now, to free
    /// memory (the `memory-wait` brief): never a running worker, a
    /// keep-awake role or one that could not resume. With how many slept.
    pub(crate) fn sleep_idle_panes_now(
        &mut self,
        min_idle_ms: u64,
    ) -> Result<(Vec<u64>, usize), DaemonError> {
        let now = self.now();
        let minutes = (min_idle_ms / 60_000).max(1) as u32;
        let mut seqs = Vec::new();
        let mut slept = 0;
        for pane in self.journal.panes()? {
            if pane.sleeping.is_some() || self.sleep.waking.contains_key(&pane.id.0) {
                continue;
            }
            let Some(agent) = self.pane_agent(&pane.id)? else {
                continue;
            };
            if self.pane_idle_ms(&pane.id, &agent, now) < min_idle_ms {
                continue;
            }
            if pane.id.0.starts_with(sambl_wire::ROLE_PANE_PREFIX) {
                // Keep-awake roles stay; others save their turn first.
                if self.role_idle_minutes(&pane).is_some() {
                    let more = self.sleep_idle_role(&pane, minutes, now)?;
                    slept += usize::from(!more.is_empty());
                    seqs.extend(more);
                }
                continue;
            }
            if !agent_pane(&pane) || self.active_worker_pane(&pane)?.is_some() {
                continue;
            }
            if self.wake_launch(&pane, false).is_err() {
                continue;
            }
            tracing::info!(pane = %pane.id.0, "idle pane put to sleep to free memory");
            seqs.extend(self.sleep_pane(&pane.id, SleepReason::Idle)?);
            slept += 1;
        }
        Ok((seqs, slept))
    }

    /// Put panes to sleep that had no output, input or delivered message for
    /// their idle limit. Never mid-turn, never one that could not resume.
    pub fn sleep_idle_panes(&mut self) -> Result<Vec<u64>, DaemonError> {
        let now = self.now();
        self.sleep.last_idle_check = Some(now);
        let settings = self.journal.global_settings()?;
        let runs: HashMap<RunId, Run> = self
            .journal
            .runs()?
            .into_iter()
            .map(|run| (run.id.clone(), run))
            .collect();
        let mut seqs = Vec::new();
        for pane in self.journal.panes()? {
            if pane.sleeping.is_some() || self.sleep.waking.contains_key(&pane.id.0) {
                continue;
            }
            let Some(run) = runs.get(&pane.run_id) else {
                if let Some(minutes) = self.role_idle_minutes(&pane) {
                    seqs.extend(self.sleep_idle_role(&pane, minutes, now)?);
                }
                continue;
            };
            let Some(agent) = self.pane_agent(&pane.id)? else {
                continue;
            };
            let Some(minutes) = self.idle_limit(&pane, run, &settings)? else {
                continue;
            };
            let output = self.last_output(&agent).unwrap_or(0);
            if self.elapsed_since(now, output) < self.wake_tuning.mid_turn_ms {
                continue;
            }
            let last = output.max(self.sleep.activity.get(&pane.id.0).copied().unwrap_or(0));
            if self.elapsed_since(now, last) < u64::from(minutes) * 60_000 {
                continue;
            }
            if let Err(reason) = self.wake_launch(&pane, false) {
                tracing::debug!(pane = %pane.id.0, %reason, "idle pane kept awake: it could not resume");
                continue;
            }
            tracing::info!(pane = %pane.id.0, minutes, "pane idle; putting it to sleep");
            seqs.extend(self.sleep_pane(&pane.id, SleepReason::Idle)?);
        }
        Ok(seqs)
    }

    fn agent_ready(&self, waking: &Waking, now: u64) -> bool {
        let tuning = &self.wake_tuning;
        let elapsed = self.elapsed_since(now, waking.started);
        if elapsed >= tuning.ready_timeout_ms {
            return true;
        }
        if self.trust_prompt_open(&waking.agent_id) {
            return false;
        }
        // A resumed Claude Code draws its input box while it still loads the
        // conversation, and drops the start of what is typed then: a woken
        // orchestrator got only the end of a message, Sambl retyped it and
        // held the pane. So never before `ready_min_ms`.
        if elapsed < tuning.ready_min_ms {
            return false;
        }
        // Its input box stayed up: it takes text now, without waiting for a
        // quiet its status line may never give.
        if waking
            .box_since
            .is_some_and(|since| self.elapsed_since(now, since) >= tuning.ready_box_ms)
        {
            return true;
        }
        self.last_output(&waking.agent_id)
            .is_some_and(|output| self.elapsed_since(now, output) >= tuning.ready_quiet_ms)
    }

    /// Type the oldest queued message of each ready, live pane into it.
    fn flush_queued_messages(&mut self, now: u64) -> Result<Vec<u64>, DaemonError> {
        if self.pending()?.is_empty() {
            return Ok(Vec::new());
        }
        let mut due = Vec::new();
        let mut seen = HashSet::new();
        for (id, pane) in self.pending()?.clone() {
            // Oldest first: a pane's later messages wait for its earlier ones.
            // A restart notice owed to the pane goes first.
            if !seen.insert(pane.clone())
                || self.sleep.waking.contains_key(&pane.0)
                || self.sleep.notices.contains_key(&pane.0)
                || self.account_move_holds_messages(&pane)?
            {
                continue;
            }
            if self
                .sleep
                .last_delivery
                .get(&pane.0)
                .is_some_and(|at| now.saturating_sub(*at) < self.wake_tuning.delivery_gap_ms)
            {
                continue;
            }
            if let Some(agent) = self.pane_agent(&pane)? {
                due.push((id, pane, agent));
            }
        }
        if due.is_empty() {
            return Ok(Vec::new());
        }
        let mut seqs = Vec::new();
        for (id, pane_id, agent) in due {
            // Several waiting: one digest, not a prompt each (an agent held
            // for a day had 56 queued).
            let queued: Vec<String> = self
                .pending()?
                .iter()
                .filter(|(_, pane)| *pane == pane_id)
                .map(|(id, _)| id.clone())
                .collect();
            if queued.len() >= DIGEST_AFTER {
                seqs.extend(self.type_digest(&pane_id, &agent, &queued, now)?);
                continue;
            }
            let Some(message) = self.journal.message(&id)? else {
                self.pending()?.retain(|(pending, _)| *pending != id);
                continue;
            };
            let message = &message;
            // Enter would answer Claude Code's trust prompt or dialog: it
            // is typed only into the idle input box, journaled first.
            // To a Claude Code pane it stays queued until its submit shows.
            let claude = self.agent_cli(&agent)? == Some(AgentCli::Claude);
            let text = message_notification(message);
            let before = self.sleep.retype_sightings.get(&id).copied();
            if claude
                && self.sleep.retypes.contains_key(&id)
                && self.submit_seen(&agent, &text, before.unwrap_or_default())
            {
                // Its earlier submit showed late after all: not typed twice.
                self.sleep.retypes.remove(&id);
                tracing::info!(message = %id, pane = %pane_id.0, "message submit showed late; not typed again");
                seqs.extend(self.message_submitted(&id, &pane_id, &agent)?);
                continue;
            }
            let typed = claude.then(|| Typed::Message(id.clone()));
            let (submit, journaled) = self.submit(&agent, &text, typed, |daemon| {
                if claude {
                    return Ok(Vec::new());
                }
                let seqs = daemon.journal_delivered(message, &pane_id, &agent)?;
                daemon.pending()?.retain(|(pending, _)| *pending != id);
                Ok(seqs)
            })?;
            seqs.extend(journaled);
            match submit {
                Submit::Typed => {
                    self.sleep.last_delivery.insert(pane_id.0.clone(), now);
                    self.note_waiting_turn(&agent);
                    tracing::info!(message = %id, pane = %pane_id.0, "queued message typed");
                }
                Submit::Held(_) => {}
                Submit::Failed(error) => {
                    tracing::warn!(%error, message = %id, "could not type a queued message; queued again");
                    self.sleep.last_delivery.insert(pane_id.0.clone(), now);
                    if self.pending()?.iter().all(|(pending, _)| *pending != id) {
                        seqs.push(self.journal.append(&Event::MessageQueued {
                            message_id: id.clone(),
                            pane_id: pane_id.clone(),
                        })?);
                        self.pending()?.insert(0, (id.clone(), pane_id.clone()));
                    }
                }
            }
        }
        Ok(seqs)
    }

    /// Type one digest of the messages `ids` (oldest first) queued for
    /// `pane_id`: a line each with how to read it in full. To a Claude Code
    /// pane they stay queued until its submit shows (`Typed::Digest`).
    fn type_digest(
        &mut self,
        pane_id: &PaneId,
        agent: &AgentId,
        ids: &[String],
        now: u64,
    ) -> Result<Vec<u64>, DaemonError> {
        let mut messages = Vec::new();
        for id in ids {
            match self.journal.message(id)? {
                Some(message) if message.delivered_at.is_none() => messages.push(message),
                _ => self.pending()?.retain(|(pending, _)| pending != id),
            }
        }
        if messages.is_empty() {
            return Ok(Vec::new());
        }
        let text = digest_text(&messages, agent);
        let ids: Vec<String> = messages.iter().map(|message| message.id.clone()).collect();
        let claude = self.agent_cli(agent)? == Some(AgentCli::Claude);
        let typed = claude.then(|| Typed::Digest(ids.clone()));
        let (submit, seqs) = self.submit(agent, &text, typed, |daemon| {
            if claude {
                return Ok(Vec::new());
            }
            let mut seqs = Vec::new();
            for message in &messages {
                seqs.extend(daemon.journal_delivered(message, pane_id, agent)?);
            }
            daemon
                .pending()?
                .retain(|(pending, _)| !ids.contains(pending));
            Ok(seqs)
        })?;
        match submit {
            Submit::Typed => {
                self.sleep.last_delivery.insert(pane_id.0.clone(), now);
                self.note_waiting_turn(agent);
                tracing::info!(pane = %pane_id.0, messages = ids.len(), "queued messages typed as one digest");
            }
            Submit::Held(_) => {}
            Submit::Failed(error) => {
                tracing::warn!(%error, pane = %pane_id.0, "could not type a digest; still queued");
                self.sleep.last_delivery.insert(pane_id.0.clone(), now);
            }
        }
        Ok(seqs)
    }

    /// Advance sleep and wake: settle waking panes, type queued messages
    /// into ready ones, start queued wakes (at most `concurrency` waking,
    /// `stagger_ms` apart), and now and then sleep idle panes and save
    /// screens. Cheap when there is nothing to do; called on every poll.
    pub fn pump_wakes(&mut self) -> Result<Vec<u64>, DaemonError> {
        // First, so a trust prompt holds back readiness and messages, and a
        // Claude Code dialog holds back messages.
        let mut seqs = self.pump_trust()?;
        seqs.extend(self.pump_dialogs()?);
        seqs.extend(self.pump_waiting()?);
        // Turn ends are known now: panes whose move to another Claude
        // account waited for one move (`account_move`).
        seqs.extend(self.pump_account_moves()?);
        let now = self.now();
        let waking: Vec<(String, Waking)> = self
            .sleep
            .waking
            .iter()
            .map(|(pane, waking)| (pane.clone(), waking.clone()))
            .collect();
        for (pane, mut waking) in waking {
            let live = self.live_pty(&waking.agent_id).is_some();
            // The input box must stay up: it counts from when it showed.
            waking.box_since = if self.input_box_idle(&waking.agent_id) {
                Some(waking.box_since.unwrap_or(now))
            } else {
                None
            };
            if let Some(entry) = self.sleep.waking.get_mut(&pane) {
                entry.box_since = waking.box_since;
            }
            if !live || self.agent_ready(&waking, now) {
                self.sleep.waking.remove(&pane);
            }
            if !live && self.ptys.contains_key(&waking.agent_id.0) {
                // Died before it was ready: `poll_exits` takes it as a
                // failed start.
                self.sleep.start_failed.insert(waking.agent_id.0.clone());
            }
            if live && !self.sleep.waking.contains_key(&pane) {
                // Ready: its resume worked.
                self.sleep.resumed_workers.remove(&waking.agent_id.0);
                self.sleep.wake_retries.remove(&pane);
            }
        }
        let ptys = &self.ptys;
        self.sleep
            .start_failed
            .retain(|agent| ptys.contains_key(agent));
        seqs.extend(self.pump_wake_retries(now)?);
        seqs.extend(self.confirm_submits(now)?);
        // Settled and expired before restart notices, which list the
        // messages still waiting.
        if self
            .sleep
            .last_recipient_check
            .is_none_or(|last| now.saturating_sub(last) >= self.wake_tuning.idle_check_ms)
        {
            self.sleep.last_recipient_check = Some(now);
            seqs.extend(self.settle_undeliverable()?);
        }
        seqs.extend(self.expire_queued_messages(now)?);
        seqs.extend(self.deliver_restart_notices(now)?);
        seqs.extend(self.pump_role_wakes()?);
        seqs.extend(self.flush_queued_messages(now)?);
        self.flush_outbox(now)?;
        seqs.extend(self.pump_holds(now)?);
        while self.sleep.waking.len() < self.wake_tuning.concurrency
            && self
                .sleep
                .last_wake_start
                .is_none_or(|last| now.saturating_sub(last) >= self.wake_tuning.stagger_ms)
        {
            if !self.wake_memory_allows() {
                break;
            }
            let Some(request) = self.sleep.queue.pop_front() else {
                break;
            };
            let result = match &request.attempt_id {
                Some(attempt) => self.wake_worker(attempt, &request.pane_id),
                None => match self.role_of_pane(&request.pane_id) {
                    // Only for messages (not `after_restart`).
                    Some(role) => self.wake_role(&role, true),
                    None => self.wake_pane(&request.pane_id, false),
                },
            };
            match result {
                Ok(woken) => seqs.extend(woken),
                Err(error) => {
                    tracing::warn!(%error, pane = %request.pane_id.0, "queued wake failed");
                    if request.attempt_id.is_none() && self.role_of_pane(&request.pane_id).is_none()
                    {
                        seqs.extend(self.queued_wake_failed(&request.pane_id, &error.to_string())?);
                    }
                }
            }
            self.sleep.last_wake_start = Some(now);
        }
        if self
            .sleep
            .last_idle_check
            .is_none_or(|last| now.saturating_sub(last) >= self.wake_tuning.idle_check_ms)
        {
            seqs.extend(self.sleep_idle_panes()?);
        }
        if self
            .sleep
            .last_screen_check
            .is_none_or(|last| now.saturating_sub(last) >= self.wake_tuning.screen_save_ms)
        {
            self.sleep.last_screen_check = Some(now);
            self.save_screens(now)?;
        }
        self.stamp_alive();
        Ok(seqs)
    }

    /// Whether the machine has memory for the next queued wake
    /// (`memory::wake_allowed`): the free commit covers the daemon floor
    /// plus an agent's start for it and each agent still starting. A
    /// `false` leaves the queue as it is for the next pump, held for
    /// memory (`memory-wait` lists it). False with nothing queued.
    fn wake_memory_allows(&mut self) -> bool {
        let Some(head) = self
            .sleep
            .queue
            .front()
            .map(|queued| queued.pane_id.clone())
        else {
            self.forget_memory_hold(crate::memory::WAKE_HOLD);
            return false;
        };
        let pane = match self.journal.pane(&head) {
            Ok(Some(pane)) => pane,
            // A role's pane is made at its first wake; a gone one fails it.
            _ => Pane {
                id: head.clone(),
                run_id: RunId(String::new()),
                title: String::new(),
                restart: None,
                sleeping: None,
                trust_accepted: None,
                usage_limit: None,
                account_move: None,
            },
        };
        let (waking, queued) = (self.sleep.waking.len(), self.sleep.queue.len());
        self.wake_memory_wait(&pane, waking, queued).is_none()
    }

    /// Panes waiting for a wake slot or not ready yet (tests, diagnostics).
    pub fn wakes_in_flight(&self) -> (usize, usize) {
        (self.sleep.queue.len(), self.sleep.waking.len())
    }
}

/// Put the agent panes of `run_ids` to sleep between looks at the daemon:
/// each pane's agents are told to stop under the lock, their exits (up to
/// `STOP_WAIT` each) awaited without it, every pane at once, and the panes
/// recorded asleep under it again. Waiting pane after pane took up to
/// `STOP_WAIT` times the panes.
pub(crate) fn sleep_runs_panes_stepwise<A: crate::prepare::Access>(
    d: &mut A,
    run_ids: &[RunId],
    reason: SleepReason,
) -> Result<Vec<u64>, DaemonError> {
    let stops = d.with(|d| d.begin_sleep_run_panes(run_ids, reason))?;
    if stops.is_empty() {
        return Ok(Vec::new());
    }
    let codes: Vec<Vec<u32>> = std::thread::scope(|scope| {
        let waits: Vec<_> = stops
            .iter()
            .map(|stop| scope.spawn(move || stop.wait()))
            .collect();
        waits
            .into_iter()
            .zip(&stops)
            .map(|(wait, stop)| wait.join().unwrap_or_else(|_| vec![999; stop.agents.len()]))
            .collect()
    });
    d.with(|d| -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        for (stop, codes) in stops.into_iter().zip(codes) {
            seqs.extend(d.finish_sleep_pane(stop, codes)?);
        }
        Ok(seqs)
    })
}
