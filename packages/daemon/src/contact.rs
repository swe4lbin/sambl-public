//! The user's last contact with each run (`Run::last_user_contact`), so
//! the user can tell the plans they used from the ones they never touched.
//!
//! Only the user counts, and only from a request the user made: `/cmd`
//! without an agent header, from the desktop, a phone or the user's own
//! shell (`Daemon::set_user_request`). Daemon follow-ups outside such a
//! request (timeouts, nudges, delivered messages) and agents' commands
//! never count.
//!
//! - `pane_input`: text or Enter the user typed into one of the run's
//!   panes (`SessionSend`). Journaled at most once per pane per
//!   [`PANE_INPUT_JOURNAL_MS`]; input in between is kept in memory, shown
//!   at once (the overlay on snapshots and app reads) and journaled by
//!   [`Daemon::flush_pane_contacts`] once the window has passed.
//! - `chat`: a `MessageSend` from "user" to the run.
//! - `brief_answer`: a brief of the run (its workers' too) answered by the
//!   user or a paired device. Orchestrator, agent, timeout and dismissed
//!   defaults never count.
//!
//! A subplan's contact is its own: the parent does not fold its
//! subplans' contacts in.
//!
//! Older plans get one best-effort backfill ([`ContactBackfill`]): the
//! newest user brief answer or chat message the journal holds, marked
//! backfilled. It runs once per journal (its [`BACKFILL_DONE`] key in the
//! journal's meta table, not an event: clients see only the contacts), its scan
//! off the daemon lock.

use crate::{Daemon, DaemonError};
use sambl_journal::Journal;
use sambl_wire::*;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

/// The journal meta key set once the backfill ran (epoch ms).
pub(crate) const BACKFILL_DONE: &str = "user_contact_backfilled";

/// Pane input is journaled at most once per pane per this long.
pub(crate) const PANE_INPUT_JOURNAL_MS: u64 = 5 * 60_000;

/// Message types the daemon itself sends as "user": a brief's answer typed
/// to its asker (counted as the brief answer) and a daemon brief's request
/// to the orchestrator. The backfill never takes them for chat.
const DAEMON_USER_MESSAGES: &[&str] = &[crate::briefs::BRIEF_ANSWER_MESSAGE, "user_request"];

/// Newest contact per run ID, mirrored for reads off the daemon lock.
pub(crate) type ContactMirror = Arc<RwLock<HashMap<String, UserContact>>>;

#[derive(Default)]
pub(crate) struct ContactState {
    /// The newest contact noted per run since the daemon started,
    /// journaled or not.
    mirror: ContactMirror,
    /// Pane input per (run, pane): when it was last journaled, and the
    /// newest input since then that is not.
    panes: HashMap<(String, String), PaneInput>,
    /// The command under way comes from the user (`set_user_request`).
    user_request: bool,
    /// The backfill was handed out once already.
    backfill_taken: bool,
}

struct PaneInput {
    journaled_at: u64,
    pending: Option<u64>,
}

/// Put the newer of each run's journaled contact and `mirror`'s into
/// `runs`.
pub(crate) fn overlay(mirror: &HashMap<String, UserContact>, runs: &mut [Run]) {
    if mirror.is_empty() {
        return;
    }
    for run in runs {
        if let Some(noted) = mirror.get(&run.id.0) {
            run.last_user_contact =
                UserContact::newest(run.last_user_contact.as_ref(), Some(noted));
        }
    }
}

/// The one-time backfill's scan, run off the daemon lock.
pub(crate) struct ContactBackfill {
    journal: Option<PathBuf>,
}

/// What the scan found; `None` when it could not read a journal file (an
/// in-memory journal): the apply step scans under the lock then.
pub(crate) type BackfillFound = Option<Vec<(RunId, UserContact)>>;

impl ContactBackfill {
    pub(crate) fn run(self) -> BackfillFound {
        let reader = Journal::open_reader(self.journal.as_ref()?).ok()?;
        match reader.user_contact_backfill(DAEMON_USER_MESSAGES) {
            Ok(found) => Some(found),
            Err(error) => {
                tracing::warn!(%error, "reading the user contact backfill failed");
                None
            }
        }
    }
}

impl Daemon {
    /// Whether the commands executed next come from the user (`/cmd`
    /// without an agent header). Set around one request, then cleared.
    pub(crate) fn set_user_request(&mut self, user: bool) {
        self.contact.user_request = user;
    }

    /// `execute` as a request of the user's (tests).
    #[cfg(test)]
    pub(crate) fn execute_as_user(&mut self, cmd: Command) -> Result<Vec<u64>, DaemonError> {
        self.set_user_request(true);
        let out = self.execute(cmd);
        self.set_user_request(false);
        out
    }

    /// The contact mirror, for reads off the lock.
    pub(crate) fn contact_mirror(&self) -> ContactMirror {
        Arc::clone(&self.contact.mirror)
    }

    /// [`overlay`] with this daemon's contacts.
    pub(crate) fn overlay_user_contacts(&self, runs: &mut [Run]) {
        overlay(
            &self
                .contact
                .mirror
                .read()
                .unwrap_or_else(|p| p.into_inner()),
            runs,
        );
    }

    fn mirror_contact(&self, run_id: &RunId, contact: &UserContact) {
        let mut mirror = self
            .contact
            .mirror
            .write()
            .unwrap_or_else(|p| p.into_inner());
        let newest = UserContact::newest(mirror.get(&run_id.0), Some(contact));
        if let Some(newest) = newest {
            mirror.insert(run_id.0.clone(), newest);
        }
    }

    fn journal_contact(
        &mut self,
        run_id: &RunId,
        at: u64,
        kind: UserContactKind,
    ) -> Result<u64, DaemonError> {
        Ok(self.journal.append(&Event::RunUserContact {
            run_id: run_id.clone(),
            at: at.to_string(),
            contact_kind: kind,
            backfilled: false,
        })?)
    }

    /// The user wrote to `run_id` in chat (`MessageSend` from "user"):
    /// journaled when the command is the user's own request.
    pub(crate) fn note_user_chat(&mut self, run_id: &RunId) -> Result<Vec<u64>, DaemonError> {
        if !self.contact.user_request {
            return Ok(Vec::new());
        }
        self.note_contact(run_id, UserContactKind::Chat)
    }

    /// A brief of `run_id` was answered by `by`: journaled for the user or
    /// a device, in the user's own request.
    pub(crate) fn note_brief_answer(
        &mut self,
        run_id: Option<&RunId>,
        by: BriefResponder,
    ) -> Result<Vec<u64>, DaemonError> {
        let user = matches!(by, BriefResponder::User | BriefResponder::Device);
        match run_id {
            Some(run_id) if user && self.contact.user_request => {
                self.note_contact(run_id, UserContactKind::BriefAnswer)
            }
            _ => Ok(Vec::new()),
        }
    }

    fn note_contact(
        &mut self,
        run_id: &RunId,
        kind: UserContactKind,
    ) -> Result<Vec<u64>, DaemonError> {
        let at = self.clock.now();
        self.mirror_contact(
            run_id,
            &UserContact {
                at: at.to_string(),
                kind,
                backfilled: false,
            },
        );
        Ok(vec![self.journal_contact(run_id, at, kind)?])
    }

    /// The user typed into `agent`'s pane (`SessionSend` with text or
    /// Enter, in the user's own request). Shown at once; journaled at most
    /// once per pane per [`PANE_INPUT_JOURNAL_MS`].
    pub(crate) fn note_user_pane_input(
        &mut self,
        agent: &AgentId,
    ) -> Result<Vec<u64>, DaemonError> {
        if !self.contact.user_request {
            return Ok(Vec::new());
        }
        let Some(agent) = self.journal.agent(agent)? else {
            return Ok(Vec::new());
        };
        let now = self.clock.now();
        self.mirror_contact(
            &agent.run_id,
            &UserContact {
                at: now.to_string(),
                kind: UserContactKind::PaneInput,
                backfilled: false,
            },
        );
        let key = (agent.run_id.0.clone(), agent.pane_id.0.clone());
        if let Some(input) = self.contact.panes.get_mut(&key) {
            if now.saturating_sub(input.journaled_at) < PANE_INPUT_JOURNAL_MS {
                input.pending = Some(now);
                return Ok(Vec::new());
            }
        }
        self.contact.panes.insert(
            key,
            PaneInput {
                journaled_at: now,
                pending: None,
            },
        );
        Ok(vec![self.journal_contact(
            &agent.run_id,
            now,
            UserContactKind::PaneInput,
        )?])
    }

    /// Journal pane input held back by the throttle once its pane's window
    /// has passed, and forget panes quiet for a whole window.
    pub(crate) fn flush_pane_contacts(&mut self) -> Result<Vec<u64>, DaemonError> {
        let now = self.clock.now();
        let due: Vec<((String, String), u64)> = self
            .contact
            .panes
            .iter()
            .filter(|(_, input)| now.saturating_sub(input.journaled_at) >= PANE_INPUT_JOURNAL_MS)
            .filter_map(|(key, input)| Some((key.clone(), input.pending?)))
            .collect();
        let mut seqs = Vec::new();
        for (key, at) in due {
            let run_id = RunId(key.0.clone());
            seqs.push(self.journal_contact(&run_id, at, UserContactKind::PaneInput)?);
            self.contact.panes.insert(
                key,
                PaneInput {
                    journaled_at: now,
                    pending: None,
                },
            );
        }
        self.contact.panes.retain(|_, input| {
            input.pending.is_some()
                || now.saturating_sub(input.journaled_at) < PANE_INPUT_JOURNAL_MS
        });
        Ok(seqs)
    }

    /// The backfill's scan, once per daemon and only while the journal has
    /// no [`BACKFILL_DONE`].
    pub(crate) fn take_contact_backfill(&mut self) -> Option<ContactBackfill> {
        if std::mem::replace(&mut self.contact.backfill_taken, true) {
            return None;
        }
        match self.journal.meta(BACKFILL_DONE) {
            Ok(None) => Some(ContactBackfill {
                journal: self.journal_file(),
            }),
            Ok(Some(_)) => None,
            Err(error) => {
                tracing::warn!(%error, "checking the user contact backfill failed");
                None
            }
        }
    }

    /// Journal what the backfill found for runs from before contact was
    /// recorded that still have none, then set [`BACKFILL_DONE`].
    /// Idempotent: once that is set it does nothing.
    pub(crate) fn apply_contact_backfill(
        &mut self,
        found: BackfillFound,
    ) -> Result<Vec<u64>, DaemonError> {
        if self.journal.meta(BACKFILL_DONE)?.is_some() {
            return Ok(Vec::new());
        }
        let found = match found {
            Some(found) => found,
            None => self.journal.user_contact_backfill(DAEMON_USER_MESSAGES)?,
        };
        let runs: HashMap<String, Run> = self
            .journal
            .runs()?
            .into_iter()
            .map(|run| (run.id.0.clone(), run))
            .collect();
        let events: Vec<Event> = found
            .into_iter()
            .filter(|(run_id, _)| {
                runs.get(&run_id.0)
                    .is_some_and(|run| !run.contact_recorded && run.last_user_contact.is_none())
            })
            .map(|(run_id, contact)| Event::RunUserContact {
                run_id,
                at: contact.at,
                contact_kind: contact.kind,
                backfilled: true,
            })
            .collect();
        let seqs = self.journal.append_all(&events)?;
        self.journal
            .set_meta(BACKFILL_DONE, Some(&Self::now_millis().to_string()))?;
        if !events.is_empty() {
            tracing::info!(runs = events.len(), "backfilled the user's last contact");
        }
        Ok(seqs)
    }

    /// Panes whose input is tracked for the throttle (tests).
    #[cfg(test)]
    pub(crate) fn contact_panes_noted(&self) -> usize {
        self.contact.panes.len()
    }

    /// As a new daemon on this journal: the backfill not handed out yet
    /// (tests).
    #[cfg(test)]
    pub(crate) fn contact_backfill_untaken(&mut self) {
        self.contact.backfill_taken = false;
    }

    /// The whole backfill under the lock (tests, and daemons serving no
    /// maintenance thread).
    #[cfg(test)]
    pub(crate) fn backfill_user_contacts(&mut self) -> Result<Vec<u64>, DaemonError> {
        match self.take_contact_backfill() {
            Some(job) => {
                let found = job.run();
                self.apply_contact_backfill(found)
            }
            None => Ok(Vec::new()),
        }
    }
}
