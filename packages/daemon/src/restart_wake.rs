//! What wakes after a daemon restart (docs/c4.md, "After a restart").
//!
//! Every agent pane comes back asleep (`sleep_after_restart`). Before that,
//! restart recovery records which panes were awake when the daemon stopped,
//! crash or clean quit alike: those with no sleeping state and an agent
//! running in them. The record lives in `journal_meta` (not the event log)
//! until the next restart replaces it.
//!
//! The `after_restart` setting (global, per-plan override) then decides
//! what wakes on its own: running workers (`workers`, the default), every
//! pane that was awake (`previous`), or nothing (`none`: running workers
//! stay asleep in their attempts until woken or their plan is resumed).
//! Panes of archived plans never wake on their own, and of a paused plan
//! only its running workers do. Panes with messages waiting still wake for
//! them whatever the setting (`wake_for_messages`).
//!
//! `PanesWakePrevious` wakes the recorded set once, whatever the setting:
//! the action on the daemon-restarted item and `sambl pane wake --previous`.
//! Every wake goes through the wake queue: running workers first, then
//! orchestrators, then sessions, paced by `WakeTuning`.

use crate::sleep::is_orchestrator;
use crate::{family, Daemon, DaemonError};
use sambl_wire::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// `journal_meta` key of the restart record.
const PREVIOUS_PANES_KEY: &str = "previous_panes";

/// The panes awake when the daemon last stopped.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct PreviousRecord {
    /// When the daemon that recorded it started (epoch ms).
    pub restarted_at: u64,
    pub awake: Vec<PaneId>,
    /// Restart recovery finished. A record left unfinished by a crash during
    /// recovery still holds panes the next recovery finds asleep.
    #[serde(default)]
    pub recovered: bool,
    /// When `PanesWakePrevious` used it (epoch ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub woken_at: Option<u64>,
}

/// Wake order after a restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum WakeRank {
    Worker,
    Orchestrator,
    Session,
}

impl Daemon {
    pub(crate) fn previous_record(&self) -> Result<Option<PreviousRecord>, DaemonError> {
        Ok(self
            .journal
            .meta(PREVIOUS_PANES_KEY)?
            .and_then(|value| serde_json::from_str(&value).ok()))
    }

    fn save_previous_record(&self, record: &PreviousRecord) -> Result<(), DaemonError> {
        let value = serde_json::to_string(record)
            .map_err(|error| DaemonError::Rejected(error.to_string()))?;
        self.journal.set_meta(PREVIOUS_PANES_KEY, Some(&value))?;
        Ok(())
    }

    /// Restart recovery, before anything is put to sleep or exited: record
    /// the panes awake when the daemon stopped. Returns them.
    pub(crate) fn record_previous_panes(&mut self) -> Result<HashSet<PaneId>, DaemonError> {
        let running: HashSet<PaneId> = self
            .journal
            .agents()?
            .into_iter()
            .map(|agent| agent.pane_id)
            .collect();
        let panes = self.journal.panes()?;
        let mut awake: Vec<PaneId> = panes
            .iter()
            .filter(|pane| {
                pane.sleeping.is_none() && pane.restart.is_some() && running.contains(&pane.id)
            })
            .map(|pane| pane.id.clone())
            .collect();
        // Still asleep since the last restart: nobody woke them or meant
        // them to sleep. Left out, a crash before "Wake previous panes"
        // lost them from it for good (2026-11-05: an orchestrator awake
        // before two supervisor restarts).
        let restart_asleep: HashSet<&PaneId> = panes
            .iter()
            .filter(|pane| {
                pane.sleeping
                    .as_ref()
                    .is_some_and(|sleep| sleep.reason == SleepReason::Restart)
            })
            .map(|pane| &pane.id)
            .collect();
        // A crash during the last recovery: its panes were put to sleep by
        // it, not by anyone who meant them to sleep.
        if let Some(previous) = self.previous_record()? {
            for pane in previous.awake {
                if !awake.contains(&pane) && (!previous.recovered || restart_asleep.contains(&pane))
                {
                    awake.push(pane);
                }
            }
        }
        let restarted_at = self
            .sleep
            .restart
            .map_or_else(Self::now_millis, |info| info.at);
        self.save_previous_record(&PreviousRecord {
            restarted_at,
            awake: awake.clone(),
            recovered: false,
            woken_at: None,
        })?;
        Ok(awake.into_iter().collect())
    }

    /// Restart recovery is done: the record stands until the next restart.
    pub(crate) fn previous_panes_recovered(&mut self) -> Result<(), DaemonError> {
        if let Some(mut record) = self.previous_record()? {
            record.recovered = true;
            self.save_previous_record(&record)?;
        }
        Ok(())
    }

    /// `run`'s `after_restart`, its own override else the global setting.
    pub(crate) fn after_restart(&self, run: Option<&Run>, global: &GlobalSettings) -> AfterRestart {
        run.map_or(global.after_restart, |run| {
            run.settings.effective_after_restart(global)
        })
    }

    /// Asleep since the restart, of a plan that is neither archived nor
    /// paused (a paused plan's running worker counts), and able to resume.
    /// `Some` with the attempt of a running worker's pane, and its rank.
    fn previous_wakeable(
        &self,
        pane: &Pane,
        runs: &[Run],
    ) -> Result<Option<(WakeRank, Option<String>)>, DaemonError> {
        if pane
            .sleeping
            .as_ref()
            .is_none_or(|sleep| sleep.reason != SleepReason::Restart)
        {
            return Ok(None);
        }
        let Some(run) = family::find_run(runs, &pane.run_id) else {
            return Ok(None);
        };
        if family::effectively_archived(runs, run) {
            return Ok(None);
        }
        if let Some(attempt) = self.active_worker_pane(pane)? {
            return Ok(Some((WakeRank::Worker, Some(attempt))));
        }
        if run.paused || self.cannot_resume_now(pane).is_some() {
            return Ok(None);
        }
        let rank = if is_orchestrator(pane) && !run.is_session() {
            WakeRank::Orchestrator
        } else {
            WakeRank::Session
        };
        Ok(Some((rank, None)))
    }

    /// Queue wakes of `wakes` (pane, rank, attempt): workers, then
    /// orchestrators, then sessions, each group in the order given.
    pub(crate) fn enqueue_ranked(&mut self, mut wakes: Vec<(PaneId, WakeRank, Option<String>)>) {
        wakes.sort_by_key(|(_, rank, _)| *rank);
        for (pane, _, attempt) in wakes {
            self.enqueue_wake(pane, attempt);
        }
    }

    /// The recorded panes `PanesWakePrevious` would wake now, ranked, from
    /// `runs` and `panes` as just read.
    fn previous_wakes(
        &self,
        record: &PreviousRecord,
        runs: &[Run],
        panes: &[Pane],
    ) -> Result<Vec<(PaneId, WakeRank, Option<String>)>, DaemonError> {
        if record.woken_at.is_some() {
            return Ok(Vec::new());
        }
        let panes: HashMap<&PaneId, &Pane> = panes.iter().map(|pane| (&pane.id, pane)).collect();
        let mut wakes = Vec::new();
        for pane_id in &record.awake {
            let Some(pane) = panes.get(pane_id) else {
                continue;
            };
            // Already on its way.
            if self.sleep.waking.contains_key(&pane_id.0)
                || self
                    .sleep
                    .queue
                    .iter()
                    .any(|queued| queued.pane_id == *pane_id)
            {
                continue;
            }
            if let Some((rank, attempt)) = self.previous_wakeable(pane, runs)? {
                wakes.push((pane_id.clone(), rank, attempt));
            }
        }
        wakes.sort_by_key(|(_, rank, _)| *rank);
        Ok(wakes)
    }

    /// `Snapshot::previous_panes`, from the snapshot's `runs` and `panes`:
    /// read again from the journal under the lock for every snapshot, they
    /// held it 352 s of 395 on a busy daemon (2026-11-05). A pane a recent
    /// snapshot leaves out is an archived plan's, which never wakes.
    pub(crate) fn previous_panes(
        &self,
        runs: &[Run],
        panes: &[Pane],
    ) -> Result<Option<PreviousPanes>, DaemonError> {
        let Some(record) = self.previous_record()? else {
            return Ok(None);
        };
        Ok(Some(PreviousPanes {
            restarted_at: record.restarted_at.to_string(),
            asleep: self
                .previous_wakes(&record, runs, panes)?
                .into_iter()
                .map(|(pane, _, _)| pane)
                .collect(),
            awake: record.awake,
            woken_at: record.woken_at.map(|at| at.to_string()),
        }))
    }

    /// `PanesWakePrevious`: queue the wakes of the recorded panes still
    /// asleep since the restart, once.
    pub(crate) fn wake_previous_panes(&mut self) -> Result<Vec<u64>, DaemonError> {
        let Some(mut record) = self.previous_record()? else {
            return Err(DaemonError::Rejected(
                "no restart recorded yet: no panes to wake".into(),
            ));
        };
        if let Some(at) = record.woken_at {
            return Err(DaemonError::Rejected(format!(
                "the panes awake before the last restart were already woken (at {at}); wake others one by one"
            )));
        }
        let runs = self.journal.runs()?;
        let panes = self.journal.panes()?;
        let wakes = self.previous_wakes(&record, &runs, &panes)?;
        tracing::info!(
            panes = wakes.len(),
            "waking the panes awake before the restart"
        );
        self.enqueue_ranked(wakes);
        record.woken_at = Some(Self::now_millis());
        self.save_previous_record(&record)?;
        Ok(Vec::new())
    }

    /// Restart recovery of an agent pane that is not a running worker's:
    /// whether `after_restart` wakes it. `pane` as recovery left it.
    pub(crate) fn wakes_after_restart(
        &self,
        pane: &Pane,
        awake: &HashSet<PaneId>,
        runs: &[Run],
        global: &GlobalSettings,
    ) -> Result<Option<WakeRank>, DaemonError> {
        if !awake.contains(&pane.id) {
            return Ok(None);
        }
        let run = family::find_run(runs, &pane.run_id);
        if self.after_restart(run, global) != AfterRestart::Previous {
            return Ok(None);
        }
        Ok(self
            .previous_wakeable(pane, runs)?
            .map(|(rank, _)| rank)
            .filter(|rank| *rank != WakeRank::Worker))
    }

    /// Resuming a plan wakes its running workers that still sleep (after a
    /// restart with `after_restart: none`).
    pub(crate) fn wake_sleeping_workers(&mut self, run_id: &RunId) -> Result<(), DaemonError> {
        for pane in self.journal.panes()? {
            if pane.run_id != *run_id || pane.sleeping.is_none() {
                continue;
            }
            if let Some(attempt) = self.active_worker_pane(&pane)? {
                tracing::info!(pane = %pane.id.0, %attempt, "plan resumed: waking its sleeping worker");
                self.enqueue_wake(pane.id, Some(attempt));
            }
        }
        Ok(())
    }
}

/// The daemon-restarted brief's *Wake previous panes* action says how many
/// it wakes, and goes when it would wake none.
pub(crate) fn count_wake_previous(snapshot: &mut Snapshot) {
    let count = snapshot
        .previous_panes
        .as_ref()
        .map_or(0, |previous| previous.asleep.len());
    for brief in &mut snapshot.briefs {
        if count == 0 {
            brief
                .actions
                .retain(|action| action.id != BRIEF_ACTION_WAKE_PREVIOUS);
        } else if let Some(action) = brief
            .actions
            .iter_mut()
            .find(|action| action.id == BRIEF_ACTION_WAKE_PREVIOUS)
        {
            action.label = format!("Wake previous panes ({count})");
        }
    }
}
