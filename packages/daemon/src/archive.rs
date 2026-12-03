//! `RunSetArchived` with its slow parts outside the daemon lock.
//!
//! Archiving is journaled first; then the plan's agents stop (up to
//! `STOP_WAIT` each), held merges are looked at again (`git status` of the
//! checkout) and knowledge scoped to the plan expires (Git per entry
//! pending landing). Under one lock that froze the daemon for as long as
//! all of it took, and every further archive waited behind it. Written
//! against [`Access`] like landing: direct callers pass the daemon; serving,
//! `http` runs it with the lock taken per look. Several archives may run at
//! once: each step re-reads what it changes.

use crate::prepare::Access;
use crate::{family, sleep, Daemon, DaemonError};
use sambl_wire::*;

/// `RunSetArchived`.
pub(crate) fn set_archived<A: Access>(
    d: &mut A,
    run_id: &RunId,
    archived: bool,
) -> Result<Vec<u64>, DaemonError> {
    let mut seqs = d.with(|d| -> Result<Vec<u64>, DaemonError> {
        let exists = d.journal.runs()?.iter().any(|run| run.id == *run_id);
        if !exists {
            return Err(DaemonError::Rejected(format!("unknown run {}", run_id.0)));
        }
        let seq = d.journal.append(&Event::RunArchived {
            run_id: run_id.clone(),
            archived,
        })?;
        d.keep_awake_runs_changed();
        Ok(vec![seq])
    })?;
    // Archiving frees disk: merged worker worktrees, the clean plan
    // worktree, and a landed plan branch go.
    if archived {
        // Its agents stop using memory; they wake on demand.
        seqs.extend(sleep::sleep_run_panes_stepwise(
            d,
            run_id,
            SleepReason::Archived,
        )?);
        seqs.extend(d.with(|d| -> Result<Vec<u64>, DaemonError> {
            // Nobody is left to answer its briefs and items.
            let mut seqs = d.close_orphaned_briefs()?;
            seqs.extend(d.sweep_soon());
            seqs.extend(d.notify_plan_archived(run_id)?);
            Ok(seqs)
        })?);
        // An archived session no longer holds the root checkout.
        seqs.extend(crate::sessions::release_held_merges_stepwise(d)?);
        // Knowledge scoped to a plan archived unlanded expires.
        seqs.extend(
            Daemon::sync_knowledge_origins_stepwise(d).unwrap_or_else(|error| {
                tracing::warn!(%error, "could not settle knowledge after archiving");
                Vec::new()
            }),
        );
    }
    seqs.extend(d.with(|d| -> Result<Vec<u64>, DaemonError> {
        // Archived plans (and the subplans of an archived parent, whose own
        // flags stay as they are) dispatch nothing. Plans waiting for an
        // unfinished archived plan get attention; restoring clears it and
        // lets the group start again.
        let mut seqs = d.reconcile_dependents(run_id)?;
        if !archived {
            seqs.extend(d.wake_restored_panes()?);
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
    Ok(seqs)
}
