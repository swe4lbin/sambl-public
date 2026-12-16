//! Worker dispatch with its Git work outside the daemon lock.
//!
//! Dispatching a stage discovers a multi-repo root's repos, settles base
//! branches, creates or re-attaches plan branches and their worktrees, and
//! creates or recycles the worker's checkout: seconds of Git per repo, up to
//! half a minute for a large multi-repo plan. Under the daemon's one lock
//! that froze every terminal stream, command and snapshot meanwhile.
//!
//! The steps here are written once against [`Access`]: each look at the
//! daemon (journal reads and appends, caches, claims) is one short `with`,
//! and Git and file system work runs between them. Direct callers (unit
//! tests, restart recovery) pass the daemon itself, so everything runs
//! inline as before. Serving daemons queue the dispatch instead
//! ([`Daemon::queue_dispatch`]); the prepare thread (`http`) runs it with
//! the lock taken per step, holding the daemon's Git operations lock
//! ([`PrepareState::git_ops`]) so it never overlaps a landing, a session
//! land/discard/promote or a worker's merge.
//!
//! Between steps other commands run. A stage's dispatch is queued at most
//! once, one dispatch is prepared at a time, the attempt is created before
//! it is queued (so peers and reconciles see it), finished checkouts chosen
//! for recycling are reserved against sweeps, and the worker only starts
//! if its attempt is still the stage's unlaunched active attempt and the
//! plan is not paused.

use crate::disk::{CheckoutError, DiskShortage};
use crate::multirepo::{join_rel, REPO_SCAN_DEPTH};
use crate::{
    base_branch_attention_id, low_disk_attention_id, worker_cap, worktrees, BaseResolution, Daemon,
    DaemonError, CHECKOUT_WAIT, SLOT_WAIT,
};
use sambl_wire::*;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The daemon, directly or behind its lock.
pub(crate) trait Access {
    /// Run `f` with the daemon: directly, or under its lock taken for `f`
    /// alone (and launches it made settled after the lock is released).
    /// A long hold is logged with the caller of `with`.
    #[track_caller]
    fn with<T>(&mut self, f: impl FnOnce(&mut Daemon) -> T) -> T;

    /// Whether the lock is released between looks (the prepare thread),
    /// rather than held throughout by a direct caller.
    fn outside_lock(&self) -> bool {
        false
    }
}

impl Access for Daemon {
    fn with<T>(&mut self, f: impl FnOnce(&mut Daemon) -> T) -> T {
        f(self)
    }
}

/// A stage dispatch waiting for the prepare thread.
#[derive(Debug, Clone)]
pub(crate) struct QueuedDispatch {
    pub run_id: RunId,
    pub stage_id: StageId,
    pub attempt_id: String,
    /// Discover a multi-repo root's repos again first (`dispatch_stage`).
    pub refresh: bool,
}

/// Dispatches queued for the prepare thread, and what it holds.
#[derive(Default)]
pub(crate) struct PrepareState {
    queue: VecDeque<QueuedDispatch>,
    /// The attempt whose dispatch the thread is running.
    in_flight: Option<String>,
    /// Finished worker checkouts a dispatch is looking at for recycling:
    /// sweeps leave them alone until released.
    reserved: Vec<PathBuf>,
    /// Held across heavy Git operations that run outside the daemon lock
    /// (dispatch, landing, session land/discard/promote) and by worker done,
    /// so their Git work never overlaps. Always taken before the daemon
    /// lock, never while holding it.
    pub git_ops: Arc<Mutex<()>>,
}

impl Daemon {
    /// Serving: create the stage's attempt (so reconciles and peers see it)
    /// and queue its dispatch for the prepare thread, once.
    pub(crate) fn queue_dispatch(
        &mut self,
        run_id: &RunId,
        stage: &Stage,
        refresh: bool,
    ) -> Result<Vec<u64>, DaemonError> {
        let seqs = self.ensure_attempt(run_id, &stage.id, None)?;
        let Some(attempt) = self.active_attempt(run_id, &stage.id)? else {
            return Ok(seqs);
        };
        if attempt.agent_id.is_some()
            || self.setup_pending(&attempt.id)
            || self.prepare_pending(&attempt.id)
        {
            return Ok(seqs);
        }
        self.prepares.queue.push_back(QueuedDispatch {
            run_id: run_id.clone(),
            stage_id: stage.id.clone(),
            attempt_id: attempt.id,
            refresh,
        });
        Ok(seqs)
    }

    /// Whether `attempt_id`'s dispatch is queued or being prepared.
    pub(crate) fn prepare_pending(&self, attempt_id: &str) -> bool {
        self.prepares.in_flight.as_deref() == Some(attempt_id)
            || self
                .prepares
                .queue
                .iter()
                .any(|queued| queued.attempt_id == attempt_id)
    }

    /// The next queued dispatch, now in flight.
    pub(crate) fn next_dispatch(&mut self) -> Option<QueuedDispatch> {
        let next = self.prepares.queue.pop_front()?;
        self.prepares.in_flight = Some(next.attempt_id.clone());
        Some(next)
    }

    /// The prepare thread is done with the dispatch in flight.
    pub(crate) fn dispatch_done(&mut self) {
        self.prepares.in_flight = None;
    }

    /// The prepare thread is done with `queued`: when it moved on, the
    /// plan's next stages go.
    pub(crate) fn finish_dispatch(
        &mut self,
        queued: &QueuedDispatch,
    ) -> Result<Vec<u64>, DaemonError> {
        self.dispatch_done();
        if !self.dispatch_moved_on(&queued.attempt_id) {
            return Ok(Vec::new());
        }
        self.reconcile_runnable_stage(&queued.run_id)
    }

    /// Whether the dispatch of `attempt_id` ended with something for the
    /// plan's other stages to follow: its worker started or is being set
    /// up, or the attempt ended. Not when it waits (for a base branch, disk
    /// space or a checkout): reconciling then would only queue it again.
    fn dispatch_moved_on(&self, attempt_id: &str) -> bool {
        if self.setup_pending(attempt_id) {
            return true;
        }
        match self.journal.attempt(attempt_id) {
            Ok(Some(attempt)) => {
                attempt.agent_id.is_some() || attempt.status != AttemptStatus::Created
            }
            _ => false,
        }
    }

    /// The lock heavy Git operations outside the daemon lock hold.
    pub(crate) fn git_ops(&self) -> Arc<Mutex<()>> {
        Arc::clone(&self.prepares.git_ops)
    }

    /// Whether a dispatch reserved `path`, or a folder inside it, for
    /// recycling.
    pub(crate) fn reserved_for_recycling(&self, path: &Path) -> bool {
        self.prepares
            .reserved
            .iter()
            .any(|reserved| crate::disk::within(reserved, path))
    }

    fn reserve(&mut self, paths: &[PathBuf]) {
        self.prepares.reserved.extend(paths.iter().cloned());
    }

    /// Reserve `path`, a checkout about to be made outside the lock (a
    /// worker's added repo), against sweeps and recycling until `release`.
    /// Refused while a sweep removes it or a folder holding it, or another
    /// repo add is making it.
    pub(crate) fn reserve_new_checkout(&mut self, path: &Path) -> Result<(), String> {
        if self.being_removed(path) {
            return Err(format!(
                "{} is being removed by a sweep; nothing was created, try again",
                path.display()
            ));
        }
        if self
            .prepares
            .reserved
            .iter()
            .any(|reserved| crate::disk::same_path(reserved, path))
        {
            return Err(format!(
                "{} is being created already; nothing else was created",
                path.display()
            ));
        }
        self.reserve(&[path.to_path_buf()]);
        Ok(())
    }

    pub(crate) fn release(&mut self, paths: &[PathBuf]) {
        self.prepares.reserved.retain(|reserved| {
            !paths
                .iter()
                .any(|path| crate::disk::same_path(reserved, path))
        });
    }

    /// Whether `attempt` waits for a checkout or worker slot that no longer
    /// holds (the plan isolated its workers, the holder finished or
    /// `max_workers` went up), or held a cloud stage that now runs locally.
    /// Other waits are found again by its dispatch.
    fn wait_lifted(&self, attempt: &StageAttempt) -> Result<bool, DaemonError> {
        let Some(reason) = attempt.exit_reason.as_deref() else {
            return Ok(false);
        };
        if reason.starts_with(CHECKOUT_WAIT) {
            return Ok(self
                .checkout_wait_reason(&attempt.run_id, &attempt.stage_id, None)?
                .is_none());
        }
        if reason.starts_with(SLOT_WAIT) {
            let Some(run) = self.run_by_id(&attempt.run_id) else {
                return Ok(false);
            };
            return Ok(self.started_workers(&attempt.run_id)? < worker_cap(&run.settings));
        }
        self.cloud_wait_lifted(attempt)
    }

    /// Clear `attempt`'s checkout or worker-slot wait once it no longer
    /// holds, so the step stops showing it while its dispatch is queued.
    pub(crate) fn clear_lifted_wait(
        &mut self,
        attempt: &StageAttempt,
    ) -> Result<Vec<u64>, DaemonError> {
        if attempt.agent_id.is_some() || !self.wait_lifted(attempt)? {
            return Ok(Vec::new());
        }
        let mut cleared = attempt.clone();
        cleared.exit_reason = None;
        Ok(vec![self
            .journal
            .append(&Event::AttemptCreated { attempt: cleared })?])
    }

    /// Automatic plans with a step still waiting for a checkout or worker
    /// slot that no longer holds, its dispatch not queued, are reconciled
    /// again (a manual plan's waiter waits for its Start). A
    /// settings change or a finished holder reconciles at once; this is
    /// for a lifted wait no reconcile followed. The wait is cleared first,
    /// so a plan is retried once, not every round.
    pub(crate) fn retry_lifted_waits(&mut self) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        let mut lifted: Vec<RunId> = Vec::new();
        for attempt in self.journal.active_attempts()? {
            if attempt.agent_id.is_some()
                || self.prepare_pending(&attempt.id)
                || self.setup_pending(&attempt.id)
                || self.run_by_id(&attempt.run_id).is_none_or(|run| {
                    run.paused || run.archived || run.settings.start_policy != StartPolicy::Auto
                })
            {
                continue;
            }
            let cleared = self.clear_lifted_wait(&attempt)?;
            if !cleared.is_empty() && !lifted.contains(&attempt.run_id) {
                lifted.push(attempt.run_id.clone());
            }
            seqs.extend(cleared);
        }
        for run_id in lifted {
            tracing::info!(run = %run_id.0, "a step's wait lifted with no dispatch; reconciling");
            seqs.extend(self.reconcile_runnable_stage(&run_id)?);
        }
        Ok(seqs)
    }

    /// Wait for `reason`: the stage's attempt is created with it, or an
    /// unlaunched one already there shows it.
    pub(crate) fn wait_with_reason(
        &mut self,
        run_id: &RunId,
        stage_id: &StageId,
        reason: String,
    ) -> Result<Vec<u64>, DaemonError> {
        let created = self.ensure_attempt(run_id, stage_id, Some(reason.clone()))?;
        if !created.is_empty() {
            return Ok(created);
        }
        match self.active_attempt(run_id, stage_id)? {
            Some(attempt)
                if attempt.status == AttemptStatus::Created && attempt.agent_id.is_none() =>
            {
                self.set_waiting_reason(&attempt, reason)
            }
            _ => Ok(Vec::new()),
        }
    }
}

/// A queued dispatch, run by the prepare thread. Gone stale meanwhile (the
/// attempt finished or was replaced, the plan paused), it does nothing.
pub(crate) fn run_queued<A: Access>(
    d: &mut A,
    queued: &QueuedDispatch,
) -> Result<Vec<u64>, DaemonError> {
    let current = d.with(|d| -> Result<bool, DaemonError> {
        if d.run_paused(&queued.run_id)? {
            return Ok(false);
        }
        Ok(d.active_attempt(&queued.run_id, &queued.stage_id)?
            .is_some_and(|attempt| {
                attempt.id == queued.attempt_id
                    && attempt.status == AttemptStatus::Created
                    && attempt.agent_id.is_none()
            }))
    })?;
    if !current {
        return Ok(Vec::new());
    }
    let mut seqs = Vec::new();
    if queued.refresh {
        seqs.extend(refresh_workspace_repos(d, &queued.run_id)?);
    }
    seqs.extend(dispatch_steps(d, &queued.run_id, &queued.stage_id)?);
    seqs.extend(d.with(|d| d.notify_person_wait(&queued.run_id, &queued.stage_id))?);
    Ok(seqs)
}

/// Discover the repos of a non-Git root again and journal a change (see
/// [`Daemon::record_discovery`]). The scan runs between looks.
pub(crate) fn refresh_workspace_repos<A: Access>(
    d: &mut A,
    run_id: &RunId,
) -> Result<Vec<u64>, DaemonError> {
    let (run, budget) =
        d.with(|d| Ok::<_, DaemonError>((d.run_of(run_id)?, d.repo_scan_budget)))?;
    let root = Path::new(&run.root);
    if run.root.trim().is_empty() || !root.is_dir() {
        return Ok(Vec::new());
    }
    // The root is a repo itself: a `no-repos` item a scan raised while Git
    // could not answer (Windows shutting down, 2026-12-05) is stale.
    if worktrees::toplevel(root).is_some() {
        return d.with(|d| d.clear_attention(&no_repos_attention_id(run_id)));
    }
    let discovery = Daemon::scan_workspace(&run, budget);
    d.with(|d| d.record_discovery(&run, discovery))
}

/// Dispatch a stage that may need a checkout: wait for a base branch or a
/// held checkout, else prepare the worker's checkout and start it (after
/// its setup commands, if any).
pub(crate) fn dispatch_steps<A: Access>(
    d: &mut A,
    run_id: &RunId,
    stage_id: &StageId,
) -> Result<Vec<u64>, DaemonError> {
    // A cloud stage never starts here (docs/adr/009-cloud-workers.md).
    if let Some(seqs) = crate::cloud::hold_cloud_stage(d, run_id, stage_id)? {
        return Ok(seqs);
    }
    if let Some(seqs) = wait_for_base_branch(d, run_id, stage_id)? {
        return Ok(seqs);
    }
    enum Next {
        Done(Vec<u64>),
        Prepare(Vec<u64>, Box<StageAttempt>),
        /// Prepared or set up before a restart: its checkout's cwd.
        Resume(Vec<u64>, Box<StageAttempt>, String),
    }
    let next = d.with(|d| -> Result<Next, DaemonError> {
        if let Some(reason) = d.checkout_wait_reason(run_id, stage_id, None)? {
            return Ok(Next::Done(d.wait_with_reason(run_id, stage_id, reason)?));
        }
        let mut seqs = d.ensure_attempt(run_id, stage_id, None)?;
        let attempt = d.active_attempt(run_id, stage_id)?.ok_or_else(|| {
            DaemonError::Rejected("attempt was not projected after creation".into())
        })?;
        if attempt.agent_id.is_some() {
            return Ok(Next::Done(seqs));
        }
        // Its checkout is being set up; the worker starts when that is done.
        if d.setup_pending(&attempt.id) {
            return Ok(Next::Done(seqs));
        }
        // Not while a worker would not fit in memory: retried by the
        // maintenance thread (`retry_memory_waits`).
        let run = d.run_of(run_id)?;
        if let Some(reason) = d.memory_wait_reason(&run)? {
            seqs.extend(d.set_waiting_reason(&attempt, reason)?);
            return Ok(Next::Done(seqs));
        }
        // Not on a Claude account that is not set up: started again once
        // it is (`claude_setup`), its login brief raised meanwhile.
        // Every account at its limit: held until one resets, no brief
        // (`account_switch`).
        if let Some(reason) = d.claude_account_wait_reason(&run)? {
            let login = reason.starts_with(crate::claude_setup::ACCOUNT_WAIT);
            seqs.extend(d.set_waiting_reason(&attempt, reason)?);
            if login {
                seqs.extend(d.brief_waiting_account(&run.id)?);
            }
            return Ok(Next::Done(seqs));
        }
        // Prepared or set up before a restart: finish the setup in the
        // recorded checkout.
        if let Some(checkout) = Daemon::plan_checkout(&attempt)
            .filter(|checkout| !attempt.setup.is_empty() || Path::new(&checkout.path).exists())
            .cloned()
        {
            let cwd = d.checkout_cwd(run_id, &checkout);
            return Ok(Next::Resume(seqs, Box::new(attempt), cwd));
        }
        Ok(Next::Prepare(seqs, Box::new(attempt)))
    })?;
    let (mut seqs, attempt, resumed) = match next {
        Next::Done(seqs) => return Ok(seqs),
        Next::Prepare(seqs, attempt) => (seqs, *attempt, None),
        Next::Resume(seqs, attempt, cwd) => (seqs, *attempt, Some(cwd)),
    };
    let prepared = match resumed.clone() {
        Some(cwd) => Ok(cwd),
        None => prepare_worker_checkout(d, run_id, &attempt.id),
    };
    // The plan branch's changed files for the fresh brief: Git, so here
    // between looks (`earlier_work`).
    let files = match prepared {
        Ok(_) => d.with(|d| d.changed_files_job(run_id)).map(|job| job.run()),
        Err(_) => None,
    };
    seqs.extend(d.with(|d| -> Result<Vec<u64>, DaemonError> {
        if let Some(files) = files {
            d.set_changed_files(&attempt.id, files);
        }
        match resumed {
            Some(cwd) => d.launch_prepared(run_id, stage_id, attempt, cwd),
            None => d.after_prepare(run_id, stage_id, attempt, prepared),
        }
    })?);
    Ok(seqs)
}

impl Daemon {
    /// Record what preparing `attempt`'s checkout came to: wait for disk
    /// space, fail the attempt, or start its worker in the checkout, unless
    /// the attempt finished or the plan paused meanwhile.
    fn after_prepare(
        &mut self,
        run_id: &RunId,
        stage_id: &StageId,
        attempt: StageAttempt,
        prepared: Result<String, CheckoutError>,
    ) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        let stage = self.stage_for_run(run_id, stage_id)?;
        let cwd = match prepared {
            Ok(cwd) => cwd,
            // Nothing was created: the stage stays queued behind its attempt.
            Err(CheckoutError::LowDisk(shortage)) => {
                seqs.extend(self.raise_low_disk(run_id, Some(stage_id), &shortage, true)?);
                let reason = format!(
                    "Waiting for disk space: {} free on {}, {} needed",
                    crate::disk::gib(shortage.free),
                    shortage.root.display(),
                    crate::disk::gib(shortage.needed)
                );
                seqs.extend(self.set_waiting_reason(&attempt, reason)?);
                return Ok(seqs);
            }
            Err(CheckoutError::Failed(error)) => {
                let run = self.run_by_id(run_id);
                let legacy_isolation = match &run {
                    Some(run) => {
                        run.settings.worktree_policy != WorktreePolicy::Main
                            && !self.uses_plan_branch(run, Some(&attempt.id))?
                    }
                    None => false,
                };
                let reason = if legacy_isolation {
                    format!(
                        "could not prepare worker checkout: {error}. Change Worker checkout to Main checkout in Plan settings, then Retry"
                    )
                } else {
                    format!("could not prepare worker checkout: {error}")
                };
                seqs.extend(self.fail_unlaunched(run_id, attempt.id, &stage, reason)?);
                return Ok(seqs);
            }
        };
        seqs.extend(self.clear_attention(&low_disk_attention_id(run_id))?);
        seqs.extend(self.launch_prepared(run_id, stage_id, attempt, cwd)?);
        Ok(seqs)
    }

    /// Set up and start `attempt`'s worker in its prepared checkout
    /// (`cwd`). The brief names the checkout recorded for this attempt; an
    /// attempt stopped or replaced meanwhile starts nothing, and a paused
    /// plan starts it when resumed (its checkout is recorded).
    fn launch_prepared(
        &mut self,
        run_id: &RunId,
        stage_id: &StageId,
        attempt: StageAttempt,
        cwd: String,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(attempt) = self
            .active_attempt(run_id, stage_id)?
            .filter(|current| current.id == attempt.id && current.agent_id.is_none())
        else {
            return Ok(Vec::new());
        };
        if self.run_paused(run_id)? {
            return Ok(Vec::new());
        }
        let stage = self.stage_for_run(run_id, stage_id)?;
        self.set_up_and_launch(run_id, &stage, attempt, cwd)
    }
}

/// A plan-branch dispatch whose plan branch can't be created yet because
/// no base is settled: the stage stays queued behind a waiting attempt, and
/// a `base-branch` attention item offers candidates. `None` when the
/// dispatch may proceed. Default bases are worked out between looks.
pub(crate) fn wait_for_base_branch<A: Access>(
    d: &mut A,
    run_id: &RunId,
    stage_id: &StageId,
) -> Result<Option<Vec<u64>>, DaemonError> {
    let Some(run) = d.with(|d| d.run_by_id(run_id)) else {
        return Ok(None);
    };
    if let Some(repos) = d.with(|d| d.multi_repo_stage(&run, stage_id, None))? {
        let mut needed = Vec::new();
        for rel in &repos {
            if run.branches.iter().any(|plan| plan.repo == *rel) {
                continue;
            }
            let Some(dir) = Daemon::repo_dir(&run, rel) else {
                continue;
            };
            if let BaseResolution::Needed { reason, candidates } =
                resolve_base(d, &run, rel, &dir).map_err(DaemonError::Rejected)?
            {
                needed.push((rel.clone(), reason, candidates));
            }
        }
        let Some(first) = needed.first().map(|(_, reason, _)| reason.clone()) else {
            return Ok(None);
        };
        return d
            .with(|d| -> Result<Vec<u64>, DaemonError> {
                let mut seqs = Vec::new();
                for (rel, reason, candidates) in needed {
                    seqs.extend(d.upsert_base_branch_item(
                        run_id,
                        &rel,
                        &reason,
                        candidates,
                        Some(stage_id),
                        None,
                    )?);
                }
                seqs.extend(d.wait_with_reason(run_id, stage_id, first)?);
                Ok(seqs)
            })
            .map(Some);
    }
    if run.branches.iter().any(|plan| plan.repo.is_empty())
        || !d.with(|d| d.uses_plan_branch(&run, None))?
    {
        return Ok(None);
    }
    let Some((repo, _)) = worktrees::toplevel(Path::new(&run.root)) else {
        return Ok(None);
    };
    let BaseResolution::Needed { reason, candidates } =
        resolve_base(d, &run, "", &repo).map_err(DaemonError::Rejected)?
    else {
        return Ok(None);
    };
    d.with(|d| -> Result<Vec<u64>, DaemonError> {
        let mut seqs =
            d.upsert_base_branch_item(run_id, "", &reason, candidates, Some(stage_id), None)?;
        seqs.extend(d.wait_with_reason(run_id, stage_id, reason)?);
        Ok(seqs)
    })
    .map(Some)
}

/// [`Daemon::resolve_base`]: the configured base under a look, the default
/// (Git) between looks.
pub(crate) fn resolve_base<A: Access>(
    d: &mut A,
    run: &Run,
    repo_rel: &str,
    repo: &Path,
) -> Result<BaseResolution, String> {
    match d.with(|d| d.configured_base(run, repo_rel))? {
        Some(base) => Ok(BaseResolution::Chosen(base)),
        None => Ok(Daemon::default_base(repo, repo_rel)),
    }
}

/// Make sure the worktree volume of `run_id` keeps its reserve after a new
/// checkout of `rev` in `repo` (`None`: nothing is created, only the
/// reserve counts). Short on space, it first sweeps what is safe to remove
/// and checks again: inline for direct callers, serving with the estimate
/// measured and the sweep run between looks.
pub(crate) fn ensure_disk_space<A: Access>(
    d: &mut A,
    run_id: &RunId,
    checkout: Option<(&Path, &str)>,
) -> Result<(), DiskShortage> {
    ensure_space_for(d, run_id, checkout, true)
}

/// [`ensure_disk_space`]; `dependencies: false` for a checkout that installs
/// none (a session worktree): only its tracked files count.
pub(crate) fn ensure_space_for<A: Access>(
    d: &mut A,
    run_id: &RunId,
    checkout: Option<(&Path, &str)>,
    dependencies: bool,
) -> Result<(), DiskShortage> {
    let inputs = d.with(|d| d.disk_inputs(run_id, checkout, dependencies));
    let Some(free) = inputs.free_bytes() else {
        return Ok(());
    };
    let estimate = match (checkout, inputs.estimate) {
        (Some(_), Some(bytes)) => bytes,
        (Some((repo, rev)), None) => {
            let mut dependency_sizes = inputs.dependency_sizes.clone();
            let bytes =
                crate::disk::estimate_checkout(repo, rev, &inputs.sources, &mut dependency_sizes);
            let sources = inputs.sources.clone();
            d.with(|d| d.store_estimate(repo, rev, sources, bytes, dependency_sizes));
            bytes
        }
        (None, _) => 0,
    };
    let needed = crate::disk::needed_bytes(estimate, inputs.reserve);
    if free >= needed {
        return Ok(());
    }
    tracing::warn!(root = %inputs.root.display(), free, needed, "low disk space; sweeping stale worktrees and build caches");
    sweep_short_of_space(d);
    let free = inputs.free_bytes().unwrap_or(free);
    if free >= needed {
        return Ok(());
    }
    Err(DiskShortage {
        root: inputs.root,
        free,
        needed,
    })
}

/// Removal claims of a sweep run between looks ([`Daemon::claim_removal`]).
struct AccessClaims<'a, A: Access>(&'a mut A);

impl<A: Access> crate::disk::RemovalClaims for AccessClaims<'_, A> {
    fn claim(&mut self, path: &Path) -> bool {
        self.0.with(|d| d.claim_removal(path))
    }

    fn release(&mut self, path: &Path) {
        self.0.with(|d| d.release_removal(path));
    }
}

/// Short of space: sweep what is safe to remove, build caches of idle
/// checkouts included. Direct callers sweep inline; serving, the sweep's Git
/// work and removals run between looks, each removal claimed first.
fn sweep_short_of_space<A: Access>(d: &mut A) {
    let outside = d.outside_lock();
    let job = d.with(|d| {
        if outside {
            d.sweep_job().map(|mut sweep| {
                sweep.short_of_space = true;
                sweep
            })
        } else {
            d.sweep_now(true);
            None
        }
    });
    if let Some(sweep) = job {
        let outcome = sweep.run(&mut AccessClaims(d));
        d.with(|d| d.apply_sweep(outcome));
    }
}

/// The plan branch of `run_id` with its worktree present on disk, creating
/// both on the plan's first plan-branch dispatch ([`Daemon::ensure_plan_branch`]).
pub(crate) fn ensure_plan_branch<A: Access>(
    d: &mut A,
    run_id: &RunId,
    except: Option<&str>,
) -> Result<Option<PlanRepoBranch>, CheckoutError> {
    let run = d
        .with(|d| d.run_by_id(run_id))
        .ok_or_else(|| format!("unknown run {}", run_id.0))?;
    if !d
        .with(|d| d.uses_plan_branch(&run, except))
        .map_err(|error| error.to_string())?
    {
        return Ok(None);
    }
    let (repo, _) = worktrees::toplevel(Path::new(&run.root))
        .ok_or_else(|| format!("plan root {} is not in a Git work tree", run.root))?;
    let path = d.with(|d| d.plan_worktree_path(run_id));
    ensure_repo_branch(d, &run, "", &repo, path).map(Some)
}

/// The plan branch of repo `rel` with its plan worktree at `rel` below the
/// plan root, created (or re-attached) as needed.
pub(crate) fn ensure_repo_plan_branch<A: Access>(
    d: &mut A,
    run_id: &RunId,
    rel: &str,
) -> Result<PlanRepoBranch, CheckoutError> {
    let (run, known, path) = d
        .with(|d| -> Result<_, DaemonError> {
            let run = d.run_of(run_id)?;
            let known = d.workspace_repos(&run);
            let path = d.plan_repo_worktree_path(run_id, rel);
            Ok((run, known, path))
        })
        .map_err(|error| error.to_string())?;
    if !known.iter().any(|repo| repo == rel) {
        return Err(format!(
            "{rel} is not a Git repository of the workspace {} (found: {})",
            run.root,
            crate::multirepo::repo_list(&known)
        )
        .into());
    }
    let repo = Daemon::repo_dir(&run, rel)
        .ok_or_else(|| format!("repo {rel} is missing from the workspace {}", run.root))?;
    ensure_repo_branch(d, &run, rel, &repo, path)
}

/// The plan branch of workspace repo `rel` (checked out by the user at
/// `repo`) with its plan worktree at `path`, created from the resolved base
/// when the plan has none yet. A recorded plan worktree that disappeared is
/// re-attached to its branch; a recorded branch that disappeared is an
/// error, never silently recreated from the base. An existing plan branch
/// this plan never recorded is only adopted when this daemon's own plan
/// worktree has it checked out (a crash between creating it and journaling
/// it). In a multi-repo mirror, a link standing where the plan worktree
/// goes is replaced (only the link is removed).
pub(crate) fn ensure_repo_branch<A: Access>(
    d: &mut A,
    run: &Run,
    rel: &str,
    repo: &Path,
    path: PathBuf,
) -> Result<PlanRepoBranch, CheckoutError> {
    let run_id = &run.id;
    if let Some(recorded) = run.branches.iter().find(|plan| plan.repo == rel) {
        let mut plan = recorded.clone();
        let worktree = PathBuf::from(&recorded.worktree);
        if !rel.is_empty() {
            worktrees::unlink_if_link(&worktree)?;
        }
        let gone = std::fs::symlink_metadata(&worktree).is_err();
        if gone && worktrees::branch_exists(repo, &plan.plan_branch) {
            ensure_disk_space(d, run_id, Some((repo, &plan.plan_branch)))?;
        }
        // Only a plan worktree whose recorded path is gone moves to where
        // new ones go (off `%TEMP%`, or to a new `worktree_root`).
        if gone && !crate::disk::same_path(&worktree, &path) {
            if !rel.is_empty() {
                worktrees::unlink_if_link(&path)?;
            }
            plan.worktree = path.to_string_lossy().into_owned();
        }
        Daemon::attach_plan_worktree(repo, &plan)?;
        if plan.worktree != recorded.worktree {
            tracing::info!(run = %run_id.0, repo = rel, from = %recorded.worktree, to = %plan.worktree, "plan worktree re-attached at the current worktree root");
            d.with(|d| {
                d.journal.append(&Event::PlanBranchCreated {
                    run_id: run_id.clone(),
                    branch: plan.clone(),
                })
            })
            .map_err(|error| error.to_string())?;
            let run = d
                .with(|d| d.run_by_id(run_id))
                .unwrap_or_else(|| run.clone());
            Daemon::tidy_abandoned_plan_root(&run, recorded);
        }
        return Ok(plan);
    }
    let base_branch = match resolve_base(d, run, rel, repo)? {
        BaseResolution::Chosen(base) => base,
        BaseResolution::Needed { reason, .. } => return Err(reason.into()),
    };
    let plan_branch = d.with(|d| d.plan_branch_name(run));
    if !rel.is_empty() {
        worktrees::unlink_if_link(&path)?;
    }
    let forked_from = if worktrees::branch_exists(repo, &plan_branch) {
        let ours = worktrees::list(repo)?
            .iter()
            .any(|tree| Path::new(&tree.path) == path && tree.branch == plan_branch);
        if !ours {
            return Err(format!(
                "branch {plan_branch} already exists but this plan never recorded it; it was left untouched. Delete or rename it, then Retry"
            )
            .into());
        }
        worktrees::merge_base(repo, &base_branch, &plan_branch)?
    } else {
        if path.exists() {
            return Err(format!("plan worktree path already exists: {}", path.display()).into());
        }
        let forked_from = worktrees::rev_parse(repo, &base_branch)?;
        ensure_disk_space(d, run_id, Some((repo, &forked_from)))?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("create {}: {error}", parent.display()))?;
        }
        worktrees::create_from(repo, &path, &plan_branch, &forked_from)?;
        forked_from
    };
    let plan = PlanRepoBranch {
        repo: rel.to_string(),
        base_branch,
        plan_branch,
        worktree: path.to_string_lossy().into_owned(),
        forked_from,
        landed: None,
        unchanged: false,
    };
    tracing::info!(run = %run_id.0, repo = rel, branch = %plan.plan_branch, base = %plan.base_branch, "plan branch created");
    d.with(|d| -> Result<(), DaemonError> {
        d.journal.append(&Event::PlanBranchCreated {
            run_id: run_id.clone(),
            branch: plan.clone(),
        })?;
        d.clear_attention(&base_branch_attention_id(run_id, rel))?;
        Ok(())
    })
    .map_err(|error| error.to_string())?;
    Ok(plan)
}

/// The worker's cwd for a new attempt. Plan-branch attempts run in the
/// plan worktree or in a worker worktree forked from the plan tip, and
/// their checkout is journaled before the worker launches. Legacy attempts
/// use the user's checkout or a worktree forked from its HEAD.
pub(crate) fn prepare_worker_checkout<A: Access>(
    d: &mut A,
    run_id: &RunId,
    attempt_id: &str,
) -> Result<String, CheckoutError> {
    // Below the reserve nothing new starts, whatever it would create.
    ensure_disk_space(d, run_id, None)?;
    if let Some(repos) = d
        .with(|d| d.multi_repo_attempt(run_id, attempt_id))
        .map_err(|error| error.to_string())?
    {
        return prepare_multi_repo_checkout(d, run_id, attempt_id, &repos);
    }
    let Some(plan) = ensure_plan_branch(d, run_id, Some(attempt_id))? else {
        return prepare_legacy_checkout(d, run_id, attempt_id);
    };
    let (policy, owner, peers) = d
        .with(|d| -> Result<_, DaemonError> {
            let policy = d
                .run_by_id(run_id)
                .map(|run| run.settings.worktree_policy)
                .unwrap_or_default();
            let owner = d.plan_worktree_owner(run_id, Some(attempt_id))?;
            let peers = policy == WorktreePolicy::AutoWhenBusy
                && owner.is_none()
                && d.may_have_peers(run_id, attempt_id)?;
            Ok((policy, owner, peers))
        })
        .map_err(|error| error.to_string())?;
    let isolate = match policy {
        WorktreePolicy::Main => {
            if let Some(owner) = owner {
                return Err(format!(
                    "the plan checkout is already in use by {}; wait for or stop that worker, then Retry",
                    owner.id
                )
                .into());
            }
            false
        }
        WorktreePolicy::Isolated => true,
        WorktreePolicy::AutoWhenBusy => owner.is_some() || peers,
    };
    let plan_worktree = Path::new(&plan.worktree);
    let fork = worktrees::rev_parse(plan_worktree, &plan.plan_branch)?;
    let mut held = Vec::new();
    let checkout = (|| -> Result<AttemptWorktree, CheckoutError> {
        if !isolate {
            return Ok(AttemptWorktree {
                path: plan.worktree.clone(),
                branch: plan.plan_branch.clone(),
                forked_from: Some(fork.clone()),
                plan_branch: Some(plan.plan_branch.clone()),
                recycled: false,
                repos: Vec::new(),
                pending_removal: false,
            });
        }
        let (path, branch) = d.with(|d| d.isolated_checkout(run_id, attempt_id));
        let repo =
            worktrees::owning_repo(plan_worktree).unwrap_or_else(|| plan_worktree.to_path_buf());
        // A finished worker checkout of this plan is switched to the new
        // branch instead of checking out (and installing) a new one.
        if let Some(idle) = recyclable_checkout(d, run_id, &repo, &plan.plan_branch, &mut held)? {
            worktrees::recycle(&idle, &branch, &fork)?;
            tracing::info!(run = %run_id.0, attempt = attempt_id, path = %idle.display(), "worker checkout recycled");
            return Ok(AttemptWorktree {
                path: idle.to_string_lossy().into_owned(),
                branch,
                forked_from: Some(fork.clone()),
                plan_branch: Some(plan.plan_branch.clone()),
                recycled: true,
                repos: Vec::new(),
                pending_removal: false,
            });
        }
        if path.exists() {
            return Err(
                format!("isolated worktree path already exists: {}", path.display()).into(),
            );
        }
        ensure_disk_space(d, run_id, Some((plan_worktree, &fork)))?;
        #[cfg(test)]
        test_gate::pass(&repo);
        worktrees::create_from(plan_worktree, &path, &branch, &fork)?;
        Ok(AttemptWorktree {
            path: path.to_string_lossy().into_owned(),
            branch,
            forked_from: Some(fork.clone()),
            plan_branch: Some(plan.plan_branch.clone()),
            recycled: false,
            repos: Vec::new(),
            pending_removal: false,
        })
    })();
    record_checkout(d, run_id, attempt_id, checkout, &held)
}

/// Journal `checkout` for `attempt_id` and release what was reserved for
/// it; its cwd.
fn record_checkout<A: Access>(
    d: &mut A,
    run_id: &RunId,
    attempt_id: &str,
    checkout: Result<AttemptWorktree, CheckoutError>,
    held: &[PathBuf],
) -> Result<String, CheckoutError> {
    let recorded = d.with(|d| {
        let recorded = checkout.and_then(|checkout| {
            d.journal
                .append(&Event::AttemptCheckoutPrepared {
                    attempt_id: attempt_id.into(),
                    worktree: checkout.clone(),
                })
                .map_err(|error| CheckoutError::Failed(error.to_string()))?;
            Ok((checkout, d.cwd_for_run(run_id)))
        });
        // Recorded, the checkout is the attempt's: sweeps leave it alone.
        d.release(held);
        recorded
    })?;
    let (checkout, run_cwd) = recorded;
    Ok(Daemon::checkout_cwd_in(&run_cwd, &checkout))
}

/// A finished worker checkout of `run_id` that a new isolated attempt can
/// take over: registered, clean, its work merged into `plan_branch`, and
/// not used by any live attempt; the most recently used one first. The
/// candidates are reserved against sweeps while Git looks at them (`held`
/// keeps the one chosen until it is recorded).
fn recyclable_checkout<A: Access>(
    d: &mut A,
    run_id: &RunId,
    repo: &Path,
    plan_branch: &str,
    held: &mut Vec<PathBuf>,
) -> Result<Option<PathBuf>, String> {
    let candidates = d.with(|d| d.recycle_candidates(run_id, false))?;
    let mut chosen = None;
    let mut error = None;
    for candidate in &candidates {
        if candidate.owner().status == AttemptStatus::Cancelled {
            continue;
        }
        match worktrees::is_registered(repo, &candidate.path) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(failed) => {
                error = Some(failed);
                break;
            }
        }
        if !worktrees::is_clean(&candidate.path).unwrap_or(false)
            || worktrees::is_merging(&candidate.path)
            || !worktrees::is_merged_into(&candidate.path, "HEAD", plan_branch)
        {
            continue;
        }
        chosen = Some(candidate.path.clone());
        break;
    }
    let unused: Vec<PathBuf> = candidates
        .iter()
        .map(|candidate| candidate.path.clone())
        .filter(|path| Some(path) != chosen.as_ref())
        .collect();
    d.with(|d| d.release(&unused));
    if let Some(error) = error {
        return Err(error);
    }
    held.extend(chosen.clone());
    Ok(chosen)
}

/// A finished isolated worker mirror of `run` that a new attempt on exactly
/// `repos` can take over: every repo checkout registered, clean, not
/// mid-merge and merged into its plan branch, and no live attempt using the
/// mirror; the most recently used one first, with its repo checkouts.
/// Reserved like [`recyclable_checkout`]'s.
fn recyclable_mirror<A: Access>(
    d: &mut A,
    run: &Run,
    repos: &[String],
    held: &mut Vec<PathBuf>,
) -> Result<Option<(PathBuf, Vec<AttemptRepo>)>, String> {
    let candidates = d.with(|d| d.recycle_candidates(&run.id, true))?;
    let mut chosen = None;
    let mut error = None;
    'mirrors: for mirror in &candidates {
        if mirror.owner().status == AttemptStatus::Cancelled {
            continue;
        }
        let recorded = Daemon::plan_checkout(mirror.owner()).expect("worker mirror");
        if recorded.repos.len() != repos.len()
            || !repos
                .iter()
                .all(|rel| recorded.repos.iter().any(|repo| repo.repo == *rel))
        {
            continue;
        }
        for repo in &recorded.repos {
            let (Some(plan), Some(dir)) = (
                run.branches.iter().find(|plan| plan.repo == repo.repo),
                Daemon::repo_dir(run, &repo.repo),
            ) else {
                continue 'mirrors;
            };
            let path = Path::new(&repo.path);
            match worktrees::is_registered(&dir, path) {
                Ok(true) if path.exists() => {}
                Ok(_) => continue 'mirrors,
                Err(failed) => {
                    error = Some(failed);
                    break 'mirrors;
                }
            }
            if !worktrees::is_clean(path).unwrap_or(false)
                || worktrees::is_merging(path)
                || !worktrees::is_merged_into(path, "HEAD", &plan.plan_branch)
            {
                continue 'mirrors;
            }
        }
        chosen = Some((mirror.path.clone(), recorded.repos.clone()));
        break;
    }
    let unused: Vec<PathBuf> = candidates
        .iter()
        .map(|candidate| candidate.path.clone())
        .filter(|path| chosen.as_ref().map(|(root, _)| root) != Some(path))
        .collect();
    d.with(|d| d.release(&unused));
    if let Some(error) = error {
        return Err(error);
    }
    held.extend(chosen.as_ref().map(|(root, _)| root.clone()));
    Ok(chosen)
}

impl Daemon {
    /// Finished worker checkouts (`mirrors`: multi-repo mirrors) of `run_id`
    /// that exist and no attempt, live agent or sweep uses, most recently
    /// used first; each is reserved until released.
    fn recycle_candidates(
        &mut self,
        run_id: &RunId,
        mirrors: bool,
    ) -> Result<Vec<crate::disk::WorkerCheckout>, String> {
        let mine: Vec<StageAttempt> = self
            .journal
            .attempts_of_run(run_id)
            .map_err(|error| error.to_string())?;
        let checkouts = if mirrors {
            Self::worker_mirrors(&mine)
        } else {
            Self::worker_checkouts(&mine)
        };
        let candidates: Vec<crate::disk::WorkerCheckout> = checkouts
            .into_iter()
            .rev()
            .filter(|checkout| {
                // Merged residue whose removal is pending is never handed
                // out again: the next worker gets a fresh checkout.
                checkout.path.exists()
                    && !checkout.users.iter().any(crate::disk::pending_removal)
                    && !self.checkout_in_use(checkout)
                    && !self.reserved_for_recycling(&checkout.path)
            })
            .collect();
        let paths: Vec<PathBuf> = candidates.iter().map(|c| c.path.clone()).collect();
        self.reserve(&paths);
        Ok(candidates)
    }
}

fn prepare_legacy_checkout<A: Access>(
    d: &mut A,
    run_id: &RunId,
    attempt_id: &str,
) -> Result<String, CheckoutError> {
    let (root, isolated) = d.with(|d| -> Result<_, String> {
        Ok((
            d.cwd_for_run(run_id),
            d.worktree_for_attempt(run_id, attempt_id)?,
        ))
    })?;
    let Some((path, branch)) = isolated else {
        return Ok(root);
    };
    let path = PathBuf::from(path);
    if path.exists() {
        return Err(format!("isolated worktree path already exists: {}", path.display()).into());
    }
    ensure_disk_space(d, run_id, Some((Path::new(&root), "HEAD")))?;
    worktrees::create(Path::new(&root), &path, &branch)?;
    Ok(path.to_string_lossy().into_owned())
}

/// Complete the plan root's mirror: every discovered repo without a plan
/// worktree there gets a link to the user's checkout (a junction on
/// Windows), so relative references between repos resolve. Links are
/// read-through by convention; cleanup never follows them. The links are
/// made between looks.
pub(crate) fn sync_plan_mirror<A: Access>(d: &mut A, run_id: &RunId) -> Result<(), String> {
    let (run, root, repos) = d
        .with(|d| -> Result<_, DaemonError> {
            let run = d.run_of(run_id)?;
            let repos = d.workspace_repos(&run);
            Ok((run, d.plan_worktree_path(run_id), repos))
        })
        .map_err(|error| error.to_string())?;
    Daemon::link_plan_mirror(&run, &root, &repos)
}

/// The worker checkout of a multi-repo attempt. The plan branches of the
/// stage's repos are created first and the plan root's mirror completed. A
/// worker in the plan worktrees works in the plan root; an isolated one gets
/// a worker worktree per stage repo, forked from each plan tip, under its
/// own mirror root. The cwd is the mirror root, or the repo checkout when
/// the stage has exactly one repo.
pub(crate) fn prepare_multi_repo_checkout<A: Access>(
    d: &mut A,
    run_id: &RunId,
    attempt_id: &str,
    repos: &[String],
) -> Result<String, CheckoutError> {
    if repos.is_empty() {
        return Err("the stage names no workspace repo".to_string().into());
    }
    let mut plans = Vec::new();
    for rel in repos {
        plans.push(ensure_repo_plan_branch(d, run_id, rel)?);
    }
    sync_plan_mirror(d, run_id)?;
    let (run, owner, plan_branch, known, isolated, plan_root) = d
        .with(|d| -> Result<_, DaemonError> {
            let run = d.run_of(run_id)?;
            let owner = d.plan_worktree_owner(run_id, Some(attempt_id))?;
            let plan_branch = d.plan_branch_name(&run);
            let known = d.workspace_repos(&run);
            let isolated = d.isolated_checkout(run_id, attempt_id);
            let plan_root = d.plan_worktree_path(run_id);
            Ok((run, owner, plan_branch, known, isolated, plan_root))
        })
        .map_err(|error| error.to_string())?;
    let isolate = match run.settings.worktree_policy {
        WorktreePolicy::Main => {
            if let Some(owner) = owner {
                return Err(format!(
                    "the plan checkout is already in use by {}; wait for or stop that worker, then Retry",
                    owner.id
                )
                .into());
            }
            false
        }
        WorktreePolicy::Isolated => true,
        WorktreePolicy::AutoWhenBusy => owner.is_some(),
    };
    let mut held = Vec::new();
    let checkout = (|| -> Result<AttemptWorktree, CheckoutError> {
        let recycled = if isolate {
            recyclable_mirror(d, &run, repos, &mut held)?
        } else {
            None
        };
        if let Some((root, recorded)) = recycled {
            // A finished worker mirror of this plan with the same repos: each
            // checkout is switched to the new branch at its plan tip, so
            // ignored files (`node_modules`, build caches) survive.
            let (_, branch) = isolated.clone();
            let mut checkout_repos = Vec::new();
            for plan in &plans {
                let recorded = recorded
                    .iter()
                    .find(|repo| repo.repo == plan.repo)
                    .expect("a recyclable mirror has the stage's repos");
                let fork = worktrees::rev_parse(Path::new(&plan.worktree), &plan.plan_branch)?;
                worktrees::recycle(Path::new(&recorded.path), &branch, &fork)?;
                checkout_repos.push(AttemptRepo {
                    repo: plan.repo.clone(),
                    path: recorded.path.clone(),
                    forked_from: fork,
                });
            }
            // Plan worktrees may have appeared since: link the other repos anew.
            for rel in &known {
                if !repos.contains(rel) {
                    worktrees::unlink_if_link(&join_rel(&root, rel))?;
                }
            }
            Daemon::link_worker_mirror(&run, &known, &root, repos)?;
            tracing::info!(run = %run_id.0, attempt = attempt_id, path = %root.display(), "worker mirror recycled");
            return Ok(AttemptWorktree {
                path: root.to_string_lossy().into_owned(),
                branch,
                forked_from: None,
                plan_branch: Some(plan_branch.clone()),
                recycled: true,
                repos: checkout_repos,
                pending_removal: false,
            });
        }
        if !isolate {
            let mut checkout_repos = Vec::new();
            for plan in &plans {
                checkout_repos.push(AttemptRepo {
                    repo: plan.repo.clone(),
                    path: plan.worktree.clone(),
                    forked_from: worktrees::rev_parse(
                        Path::new(&plan.worktree),
                        &plan.plan_branch,
                    )?,
                });
            }
            return Ok(AttemptWorktree {
                path: plan_root.to_string_lossy().into_owned(),
                branch: plan_branch.clone(),
                forked_from: None,
                plan_branch: Some(plan_branch.clone()),
                recycled: false,
                repos: checkout_repos,
                pending_removal: false,
            });
        }
        let (root, branch) = isolated.clone();
        if root.exists() {
            return Err(
                format!("isolated worktree path already exists: {}", root.display()).into(),
            );
        }
        let mut made = Vec::new();
        let created = (|| -> Result<(), CheckoutError> {
            for plan in &plans {
                let plan_worktree = Path::new(&plan.worktree);
                let fork = worktrees::rev_parse(plan_worktree, &plan.plan_branch)?;
                ensure_disk_space(d, run_id, Some((plan_worktree, &fork)))?;
                let path = join_rel(&root, &plan.repo);
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|error| format!("create {}: {error}", parent.display()))?;
                }
                worktrees::create_from(plan_worktree, &path, &branch, &fork)?;
                made.push((plan.clone(), path, fork));
            }
            Daemon::link_worker_mirror(&run, &known, &root, repos)?;
            Ok(())
        })();
        if let Err(error) = created {
            // Nothing half-made stays behind; links are only unlinked.
            let checkouts: Vec<(PathBuf, PathBuf)> = made
                .iter()
                .map(|(plan, path, _)| (PathBuf::from(&plan.worktree), path.clone()))
                .collect();
            if let Err(cleanup) = worktrees::remove_mirror_link_safe(&root, &checkouts) {
                tracing::warn!(path = %root.display(), %cleanup, "partial worker mirror cleanup deferred");
            }
            return Err(error);
        }
        Ok(AttemptWorktree {
            path: root.to_string_lossy().into_owned(),
            branch,
            forked_from: None,
            plan_branch: Some(plan_branch.clone()),
            recycled: false,
            repos: made
                .into_iter()
                .map(|(plan, path, fork)| AttemptRepo {
                    repo: plan.repo,
                    path: path.to_string_lossy().into_owned(),
                    forked_from: fork,
                })
                .collect(),
            pending_removal: false,
        })
    })();
    record_checkout(d, run_id, attempt_id, checkout, &held)
}

/// Directory scan for [`refresh_workspace_repos`], logged like
/// [`Daemon::discover_workspace`].
impl Daemon {
    pub(crate) fn scan_workspace(
        run: &Run,
        budget: worktrees::ScanBudget,
    ) -> worktrees::RepoDiscovery {
        let discovery =
            worktrees::discover_repos_within(Path::new(&run.root), REPO_SCAN_DEPTH, budget);
        if discovery.cut_short {
            tracing::warn!(
                run = %run.id.0,
                root = %run.root,
                visited = discovery.visited,
                repos = %crate::multirepo::repo_list(&discovery.repos),
                "repo discovery cut short"
            );
        }
        discovery
    }
}

/// Tests hold a dispatch inside its Git work (before the worker checkout
/// of a repo is created), to look at the daemon meanwhile.
#[cfg(test)]
pub(crate) mod test_gate {
    use std::path::{Path, PathBuf};
    use std::sync::{Condvar, Mutex};

    /// Closed repos, and whether a dispatch waits at each.
    static CLOSED: Mutex<Vec<(PathBuf, bool)>> = Mutex::new(Vec::new());
    static CHANGED: Condvar = Condvar::new();

    fn same(a: &Path, b: &Path) -> bool {
        crate::disk::same_path(a, b)
            || a.canonicalize()
                .ok()
                .zip(b.canonicalize().ok())
                .is_some_and(|(a, b)| a == b)
    }

    pub(crate) fn close(repo: &Path) {
        CLOSED.lock().unwrap().push((repo.to_path_buf(), false));
    }

    pub(crate) fn open(repo: &Path) {
        CLOSED
            .lock()
            .unwrap()
            .retain(|(closed, _)| !same(closed, repo));
        CHANGED.notify_all();
    }

    /// Whether a dispatch waits at `repo`'s gate.
    pub(crate) fn waiting(repo: &Path) -> bool {
        CLOSED
            .lock()
            .unwrap()
            .iter()
            .any(|(closed, waiting)| *waiting && same(closed, repo))
    }

    /// Times anything reached a closed gate, per repo.
    static ARRIVED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    /// How many times work reached `repo`'s gate while it was closed.
    pub(crate) fn arrivals(repo: &Path) -> usize {
        ARRIVED
            .lock()
            .unwrap()
            .iter()
            .filter(|arrived| same(arrived, repo))
            .count()
    }

    /// Wait while `repo`'s gate is closed.
    pub(crate) fn pass(repo: &Path) {
        let mut closed = CLOSED.lock().unwrap();
        if closed.iter().any(|(closed, _)| same(closed, repo)) {
            ARRIVED.lock().unwrap().push(repo.to_path_buf());
        }
        loop {
            let Some(entry) = closed.iter_mut().find(|(closed, _)| same(closed, repo)) else {
                return;
            };
            entry.1 = true;
            closed = CHANGED.wait(closed).unwrap();
        }
    }
}
