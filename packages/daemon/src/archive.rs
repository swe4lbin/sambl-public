//! `RunSetArchived` and `RunsSetArchived` with their slow parts outside
//! the daemon lock.
//!
//! Archiving is journaled first; then the plans' agents stop (up to
//! `STOP_WAIT` each, all panes at once), held merges are looked at again
//! (`git status` of the checkout) and knowledge scoped to the plans
//! expires (Git per entry pending landing). Under one lock that froze the
//! daemon for as long as all of it took, and every further archive waited
//! behind it. Written against [`Access`] like landing: direct callers pass
//! the daemon; serving, `http` runs it with the lock taken per look.
//! Several archives may run at once: each step re-reads what it changes.
//!
//! A batch (`sambl plan archive --run a,b,c`) journals each plan's flag,
//! then does the shared work once: one pane stop for all their panes, one
//! orphaned-brief pass, one held-merge pass, one knowledge settle, one
//! sweep. A plan that cannot be archived (an unknown ID) is refused alone.

use crate::prepare::Access;
use crate::{family, sleep, Daemon, DaemonError};
use sambl_wire::*;
use std::collections::HashSet;
use std::time::Instant;

/// What a [`set_archived_many`] did.
pub(crate) struct Archived {
    pub seqs: Vec<u64>,
    /// Each plan asked for, in the order asked (a repeated ID once).
    pub plans: Vec<PlanArchiveResult>,
    /// Microseconds per step, as logged (`briefs::laps_text`); tests read
    /// them.
    #[cfg_attr(not(test), allow(dead_code))]
    pub laps: Vec<(&'static str, u64)>,
}

/// `RunSetArchived`: [`set_archived_many`] for one plan, an unknown plan
/// refused.
pub(crate) fn set_archived<A: Access>(
    d: &mut A,
    run_id: &RunId,
    archived: bool,
) -> Result<Vec<u64>, DaemonError> {
    let done = set_archived_many(d, std::slice::from_ref(run_id), archived)?;
    match done.plans.into_iter().find_map(|plan| plan.refused) {
        Some(why) => Err(DaemonError::Rejected(why)),
        None => Ok(done.seqs),
    }
}

/// `RunsSetArchived`: archive (or restore) `run_ids`, each journaled on
/// its own, the work they share done once.
pub(crate) fn set_archived_many<A: Access>(
    d: &mut A,
    run_ids: &[RunId],
    archived: bool,
) -> Result<Archived, DaemonError> {
    let mut laps = Laps::new();
    let (mut seqs, plans) = d.with(
        |d| -> Result<(Vec<u64>, Vec<PlanArchiveResult>), DaemonError> {
            let known: HashSet<RunId> = d.journal.runs()?.into_iter().map(|run| run.id).collect();
            let (mut seqs, mut plans) = (Vec::new(), Vec::new());
            let mut asked = HashSet::new();
            for run_id in run_ids.iter().filter(|run_id| asked.insert(*run_id)) {
                let refused = if known.contains(run_id) {
                    seqs.push(d.journal.append(&Event::RunArchived {
                        run_id: run_id.clone(),
                        archived,
                    })?);
                    None
                } else {
                    Some(format!("unknown run {}", run_id.0))
                };
                plans.push(PlanArchiveResult {
                    run_id: run_id.clone(),
                    refused,
                });
            }
            if !seqs.is_empty() {
                d.keep_awake_runs_changed();
            }
            Ok((seqs, plans))
        },
    )?;
    laps.lap("journal");
    let done: Vec<RunId> = plans
        .iter()
        .filter(|plan| plan.refused.is_none())
        .map(|plan| plan.run_id.clone())
        .collect();
    if done.is_empty() {
        return Ok(Archived {
            seqs,
            plans,
            laps: laps.parts,
        });
    }
    // Archiving frees disk: merged worker worktrees, the clean plan
    // worktree, and a landed plan branch go.
    if archived {
        // Their agents stop using memory; they wake on demand.
        seqs.extend(sleep::sleep_runs_panes_stepwise(
            d,
            &done,
            SleepReason::Archived,
        )?);
        laps.lap("panes");
        seqs.extend(d.with(|d| -> Result<Vec<u64>, DaemonError> {
            // Nobody is left to answer their briefs and items.
            let mut seqs = d.close_orphaned_briefs()?;
            seqs.extend(d.sweep_soon());
            for run_id in &done {
                seqs.extend(d.notify_plan_archived(run_id)?);
            }
            Ok(seqs)
        })?);
        laps.lap("briefs");
        // An archived session no longer holds the root checkout.
        seqs.extend(crate::sessions::release_held_merges_stepwise(d)?);
        laps.lap("held_merges");
        // Knowledge scoped to a plan archived unlanded expires.
        // Only theirs: the others are the periodic sync's.
        seqs.extend(
            Daemon::sync_knowledge_origins_stepwise_of(d, Some(&done)).unwrap_or_else(|error| {
                tracing::warn!(%error, "could not settle knowledge after archiving");
                Vec::new()
            }),
        );
        laps.lap("knowledge");
    }
    // A look per plan: dispatching the plans that waited for one can take
    // a while.
    for run_id in &done {
        seqs.extend(d.with(|d| -> Result<Vec<u64>, DaemonError> {
            // Archived plans (and the subplans of an archived parent, whose
            // own flags stay as they are) dispatch nothing. Plans waiting
            // for an unfinished archived plan get attention; restoring
            // clears it and lets the group start again.
            let mut seqs = d.reconcile_dependents(run_id)?;
            if !archived {
                seqs.extend(d.dispatch_runnable_stages(run_id)?);
                let children: Vec<RunId> = family::children_of(&d.journal.runs()?, run_id)
                    .into_iter()
                    .map(|child| child.id.clone())
                    .collect();
                for child in children {
                    seqs.extend(d.dispatch_runnable_stages(&child)?);
                }
            }
            Ok(seqs)
        })?);
    }
    if !archived {
        // Panes that collected messages while archived wake.
        seqs.extend(d.with(|d| d.wake_restored_panes())?);
    }
    laps.lap("dependents");
    tracing::info!(
        plans = done.len(),
        refused = plans.len() - done.len(),
        ms = laps.started.elapsed().as_millis() as u64,
        steps = %crate::briefs::laps_text(&laps.parts),
        "{}",
        if archived { "plans archived" } else { "plans restored" }
    );
    Ok(Archived {
        seqs,
        plans,
        laps: laps.parts,
    })
}

/// Time per step of an archive, for its log line.
struct Laps {
    started: Instant,
    last: Instant,
    parts: Vec<(&'static str, u64)>,
}

impl Laps {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            started: now,
            last: now,
            parts: Vec::new(),
        }
    }

    fn lap(&mut self, name: &'static str) {
        let now = Instant::now();
        self.parts
            .push((name, now.duration_since(self.last).as_micros() as u64));
        self.last = now;
    }
}

/// Tests: an [`Access`] over a shared daemon that records each lock hold
/// (where it started, ms after the first look; how long; its caller).
#[cfg(test)]
pub(crate) struct TimedAccess<'a> {
    pub daemon: &'a std::sync::Arc<std::sync::Mutex<Daemon>>,
    pub started: Instant,
    pub holds: Vec<(u128, u128, String)>,
}

#[cfg(test)]
impl<'a> TimedAccess<'a> {
    pub(crate) fn new(daemon: &'a std::sync::Arc<std::sync::Mutex<Daemon>>) -> Self {
        Self {
            daemon,
            started: Instant::now(),
            holds: Vec::new(),
        }
    }

    /// The longest hold, in ms.
    pub(crate) fn longest(&self) -> u128 {
        self.holds.iter().map(|(_, ms, _)| *ms).max().unwrap_or(0)
    }

    /// How many looks came from `file` (`sleep.rs`, `sessions.rs`, ...).
    pub(crate) fn looks_from(&self, file: &str) -> usize {
        self.holds
            .iter()
            .filter(|(_, _, caller)| caller.starts_with(&format!("{file}:")))
            .count()
    }
}

#[cfg(test)]
impl Access for TimedAccess<'_> {
    #[track_caller]
    fn with<T>(&mut self, f: impl FnOnce(&mut Daemon) -> T) -> T {
        let caller = std::panic::Location::caller();
        let mut guard = self.daemon.lock().unwrap_or_else(|p| p.into_inner());
        let at = Instant::now();
        let out = f(&mut guard);
        drop(guard);
        let file = caller.file().rsplit(['/', '\\']).next().unwrap_or("");
        self.holds.push((
            at.duration_since(self.started).as_millis(),
            at.elapsed().as_millis(),
            format!("{file}:{}", caller.line()),
        ));
        out
    }

    fn outside_lock(&self) -> bool {
        true
    }
}
