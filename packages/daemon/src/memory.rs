//! Pane memory limits. Every pane's process tree (the agent CLI and all it
//! starts: shells, npm, node, chrome) runs in its own job with a commit cap
//! (`sambl_natives::memory`), so a runaway command has its own allocation
//! refused instead of starving the machine until the daemon dies.
//!
//! The cap is the plan's `memory_limit_mb`, else the daemon-wide setting
//! (`worker_memory_limit_mb` for workers, `memory_limit_mb` for the rest),
//! else the machine's default: half the commit limit and at most the RAM,
//! a quarter for workers; 0 = none. Checks and worktree setup commands get
//! a worker's cap. On top, every pane, check and setup command joins one
//! daemon-wide budget job first (`memory_budget_mb`, default three quarters
//! of the commit limit), so several runaway trees at their own caps still
//! cannot exhaust the machine and abort the daemon.
//!
//! That fraction alone did not hold (2026-11-24..29: ten aborts, no budget
//! hit): what runs outside the budget (other apps, trees a crashed daemon
//! left in its own budget job, the daemon's git and the daemon itself)
//! takes commit the budget never sees, and the commit limit is only what
//! the page file has now (it cannot grow on a full disk). So the budget's
//! limit follows the machine, re-read every few seconds
//! ([`budget_limit_now`]): no more than what Sambl's trees commit now plus
//! the free commit beyond a headroom for the daemon and the rest of the
//! machine (the daemon-wide `dispatch_memory_reserve_mb`, at least 1 GiB).
//! When commit runs short, a tree's allocation fails, not the daemon's.
//!
//! The budget outlives a crash: it nests inside a job named after the
//! journal instance ([`budget_job_name`]), which the next daemon of that
//! journal opens again instead of making a new one. The trees the crashed
//! daemon left running (workers, checks, setup commands) stay in it and
//! count: their commit is part of `budget_used` and comes off the cap of
//! the new daemon's own budget job (the watched one: a reopened job cannot
//! report to a new daemon), and the startup log says what was left behind.
//! Resumed panes start new trees, which join the reopened job like any
//! other. Test daemons name it apart, so they never open the live one.
//!
//! A hit becomes a `memory-limit` attention item on the attempt (or the
//! pane's agent), and the agent gets a message telling it to run a narrower
//! command. A budget hit goes to the pane whose tree made the allocation.
//! Nothing is failed or killed: the agent decides what to do next. Jobs
//! have no kill-on-close, so a daemon restart leaves them alone.
//!
//! Dispatch also looks before it starts a worker: while the free commit, or
//! the room left in the budget, is below the reserve
//! (`dispatch_memory_reserve_mb`, plan override, default 2 GiB, 0 = off)
//! plus a worker's estimate (`worker_memory_estimate_mb`, default 4 GiB
//! and at most its cap), or the available RAM below half the reserve,
//! the stage stays queued "waiting: memory, X free, Y needed" and the
//! maintenance thread dispatches it again once a worker fits. With no
//! worker or check of Sambl running it starts anyway: nothing would free
//! memory. A check about to run its commands on this PC, and a worker's
//! `repo add` setup command, wait the same way ([`Daemon::start_memory_hold`]),
//! queued "waiting: memory, ..."; they start anyway when nothing of Sambl
//! that could free memory runs. A held start and a budget hit log the
//! machine's memory in one line ([`MemoryState`]).

use crate::{Daemon, DaemonError};
use sambl_natives::memory::{complete_hit, LimitHit, MemoryJob, MemoryStatus, MemoryWatch};
use sambl_wire::{
    memory_limit_attention_id, AgentId, AttemptStatus, AttentionItem, Event, GlobalSettings,
    MemoryLimits, OrchestrationMessage, Run, RunId, ATTENTION_MEMORY_LIMIT,
    DEFAULT_DISPATCH_MEMORY_RESERVE_MB, DEFAULT_WORKER_MEMORY_ESTIMATE_MB,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How a stage waiting for memory is recorded on its attempt:
/// "Waiting for memory, 3.1 GiB free, 12.0 GiB needed (...)".
pub(crate) const MEMORY_WAIT: &str = "Waiting for memory";

/// How a check or setup command held for memory says so:
/// "waiting: memory, 3.1 GiB free, 6.0 GiB needed (...)".
pub(crate) const START_MEMORY_WAIT: &str = "waiting: memory";

/// The budget never goes below this (nor below what its trees commit), so
/// with nothing of Sambl running a stage still starts.
const MIN_BUDGET: u64 = 1 << 30;

/// Commit the budget leaves free at least, whatever the reserve setting.
const MIN_HEADROOM: u64 = 1 << 30;

/// How often the maintenance thread sizes the budget to the machine again.
const BUDGET_RESIZE_EVERY: Duration = Duration::from_secs(5);

/// The free memory (MiB) dispatch sees, in any mode (e2e daemons with fake
/// agents set it); unset in test mode = unknown, so workers start whatever
/// the machine has free.
pub const TEST_FREE_MEMORY_ENV: &str = "SAMBL_TEST_FREE_MEMORY_MB";

/// The watch and the job of every live agent.
#[derive(Default)]
pub(crate) struct PaneMemory {
    /// Made with the first job, so daemons that launch nothing start no thread.
    watch: Option<MemoryWatch>,
    next_key: u64,
    /// Jobs by agent id.
    jobs: HashMap<String, MemoryJob>,
    /// Agents in `jobs` that are workers (they get the worker cap).
    workers: HashSet<String>,
    /// The daemon-wide budget every tree joins first; made with the first
    /// tree (or at startup, `Daemon::open_memory_budget`), so it nests
    /// where every later process can join it. Its outer job, when it has
    /// one, is the journal instance's named job.
    budget: Option<Arc<MemoryJob>>,
    /// The name of the journal instance's job the budget nests in; none
    /// (a plain budget job) without an instance.
    budget_name: Option<String>,
    /// What the named job held when this daemon opened it again: the
    /// processes and commit an earlier daemon left behind.
    left_behind: Option<(u32, u64)>,
    /// Hits already reported, by job key and process id: a process that
    /// retries its allocation is reported once.
    reported: HashSet<(u64, u32)>,
    /// Jobs of running checks (see `checks`), by check id.
    checks: HashMap<String, Arc<MemoryJob>>,
    /// The first hit of each running check, by check id.
    check_hits: HashMap<String, LimitHit>,
    /// Tests: the free memory dispatch sees, instead of the machine's.
    probe: Option<MemoryProbe>,
    /// Tests: the machine's memory, instead of the real one.
    status_probe: Option<StatusProbe>,
    /// When the budget was last sized to the machine.
    resized_at: Option<Instant>,
    /// Starts held for memory and logged so ("run-7", "check-12",
    /// "setup attempt-9 web"): logged once until they start.
    held: HashSet<String>,
}

/// Free memory for a starting worker; `None` = unknown.
pub(crate) type MemoryProbe = Arc<dyn Fn() -> Option<FreeMemory> + Send + Sync>;

/// The machine's memory; `None` = unknown.
pub(crate) type StatusProbe = Arc<dyn Fn() -> Option<MemoryStatus> + Send + Sync>;

/// The machine's memory and the budget's use, for one log line:
/// `ram_free=1.2 GiB commit_free=800 MiB commit_limit=34.1 GiB
/// budget_used=20.3 GiB budget=21.1 GiB`.
pub(crate) struct MemoryState {
    status: Option<MemoryStatus>,
    /// What the budget's trees commit and its limit, once it is made.
    budget: Option<(u64, u64)>,
}

impl std::fmt::Display for MemoryState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.status {
            Some(status) => write!(
                f,
                "ram_free={} commit_free={} commit_limit={}",
                size(status.ram_free),
                size(status.commit_free),
                size(status.commit_limit)
            )?,
            None => write!(f, "ram_free=? commit_free=? commit_limit=?")?,
        }
        match self.budget {
            Some((used, limit)) => write!(f, " budget_used={} budget={}", size(used), cap(limit)),
            None => write!(f, " budget_used=0 MiB budget=not made yet"),
        }
    }
}

/// The budget's limit now: `cap` (the setting, else the machine's
/// default; 0 = none) lowered to what its trees commit now (`used`) plus
/// the machine's free commit beyond `headroom`, so whatever else takes
/// commit, the budget's trees cannot take the last `headroom` of it. Never
/// below what they commit already (a lower cap would not free any) nor
/// below [`MIN_BUDGET`] (a first worker can still start), and never above
/// `cap`. Unknown memory leaves `cap`.
pub(crate) fn budget_limit_now(
    cap: u64,
    status: Option<&MemoryStatus>,
    used: u64,
    headroom: u64,
) -> u64 {
    let Some(status) = status else {
        return cap;
    };
    if cap == 0 {
        return 0;
    }
    let reachable = used.saturating_add(status.commit_free.saturating_sub(headroom));
    let floor = mib_up(used).max(MIN_BUDGET);
    cap.min(whole_mib(reachable).max(floor))
}

/// The job of journal `instance` every budget job nests in, in this
/// session's namespace: `Local\sambl-budget-<instance>`. Under test
/// `Local\sambl-test-budget-<instance>`, so a test daemon on a copy of the
/// live journal never opens the live daemon's.
pub(crate) fn budget_job_name(instance: &str) -> String {
    let kind = if crate::test_mode::active() {
        "sambl-test-budget"
    } else {
        "sambl-budget"
    };
    format!("Local\\{kind}-{instance}")
}

/// `bytes` rounded down to whole MiB (job limits are kept in pages).
fn whole_mib(bytes: u64) -> u64 {
    bytes & !((1 << 20) - 1)
}

/// `bytes` rounded up to whole MiB.
fn mib_up(bytes: u64) -> u64 {
    whole_mib(bytes.saturating_add((1 << 20) - 1))
}

/// What a starting worker could use, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FreeMemory {
    /// Free commit, and no more than the room left in the budget.
    pub commit: u64,
    /// Physical memory available.
    pub ram: u64,
}

impl PaneMemory {
    /// Memory limits of a daemon of journal `instance`: its budget nests in
    /// the instance's named job ([`budget_job_name`]).
    pub(crate) fn for_instance(instance: &str) -> Self {
        Self {
            budget_name: Some(budget_job_name(instance)),
            ..Self::default()
        }
    }

    /// A new job capped at `limit` bytes, or `None` (logged) when the
    /// platform refuses one; the pane then runs uncapped.
    pub(crate) fn job(&mut self, limit: u64) -> Option<MemoryJob> {
        self.new_job(limit)
    }

    /// The budget job, made on first use without a cap: inside the
    /// instance's named job, opened again when an earlier daemon left
    /// trees in it (logged, and kept in `left_behind`).
    fn open_budget(&mut self) -> Option<Arc<MemoryJob>> {
        if let Some(budget) = &self.budget {
            return Some(Arc::clone(budget));
        }
        let outer = self.budget_name.as_deref().and_then(|name| {
            MemoryJob::open_named(name)
                .inspect_err(|error| {
                    tracing::warn!(%error, name, "the memory budget cannot outlive this daemon")
                })
                .ok()
        });
        let budget = match outer {
            Some((outer, opened)) => {
                if opened {
                    let left = (outer.processes().unwrap_or(0), outer.commit().unwrap_or(0));
                    tracing::warn!(
                        processes = left.0,
                        commit = %size(left.1),
                        "memory budget job reopened: trees an earlier daemon left behind count against it"
                    );
                    self.left_behind = Some(left);
                }
                self.next_key += 1;
                let key = self.next_key;
                self.watch()?
                    .nested_job(key, 0, Arc::new(outer))
                    .inspect_err(|error| tracing::warn!(%error, "no memory budget"))
                    .ok()?
            }
            None => self.new_job(0)?,
        };
        let budget = Arc::new(budget);
        self.budget = Some(Arc::clone(&budget));
        Some(budget)
    }

    /// The budget job with this daemon's trees capped at `limit` bytes
    /// (0 = none), made on first use. Its outer job gets `limit` plus what
    /// the trees left behind commit now, so it never refuses what the
    /// budget allows (a refusal there would go unreported).
    pub(crate) fn budget(&mut self, limit: u64) -> Option<Arc<MemoryJob>> {
        let budget = self.open_budget()?;
        set_limit(&budget, limit);
        if let Some(outer) = budget.outer() {
            let left = self.left_behind_commit();
            set_limit(
                outer,
                if limit == 0 {
                    0
                } else {
                    limit.saturating_add(mib_up(left))
                },
            );
        }
        Some(budget)
    }

    /// What the budget's trees commit now, those an earlier daemon left
    /// in its named job included; 0 before it is made.
    pub(crate) fn budget_used(&self) -> u64 {
        self.budget
            .as_ref()
            .and_then(|budget| budget.outer().unwrap_or(budget).commit().ok())
            .unwrap_or(0)
    }

    /// What this daemon's own trees in the budget commit now.
    fn own_budget_used(&self) -> u64 {
        self.budget
            .as_ref()
            .and_then(|budget| budget.commit().ok())
            .unwrap_or(0)
    }

    /// What the trees an earlier daemon left in the named job commit now.
    fn left_behind_commit(&self) -> u64 {
        self.budget_used().saturating_sub(self.own_budget_used())
    }

    /// The budget's limit for every tree in it, left-behind ones included.
    fn budget_limit(&self) -> u64 {
        self.budget
            .as_ref()
            .and_then(|budget| budget.outer().unwrap_or(budget).memory().ok())
            .map(|memory| memory.limit)
            .unwrap_or(0)
    }

    /// The machine's memory: the test probe's, else the real one.
    fn machine_status(&self) -> Option<MemoryStatus> {
        match &self.status_probe {
            Some(probe) => probe(),
            None => sambl_natives::memory::memory_status(),
        }
    }

    /// The machine's memory the budget is sized to: none under test
    /// without a probe (other tests use the machine), so tests see the
    /// budget their settings give.
    fn live_status(&self) -> Option<MemoryStatus> {
        if self.status_probe.is_none() && crate::test_mode::active() {
            return None;
        }
        self.machine_status()
    }

    /// The machine's memory and the budget's use, for a log line.
    pub(crate) fn state(&self) -> MemoryState {
        MemoryState {
            status: self.machine_status(),
            budget: self
                .budget
                .is_some()
                .then(|| (self.budget_used(), self.budget_limit())),
        }
    }

    /// The watch, started on first use; `None` (logged) when refused.
    fn watch(&mut self) -> Option<&MemoryWatch> {
        if self.watch.is_none() {
            match MemoryWatch::new() {
                Ok(watch) => self.watch = Some(watch),
                Err(error) => {
                    tracing::warn!(%error, "pane memory limits unavailable");
                    return None;
                }
            }
        }
        self.watch.as_ref()
    }

    fn new_job(&mut self, limit: u64) -> Option<MemoryJob> {
        self.next_key += 1;
        let key = self.next_key;
        let job = self.watch()?.job(key, limit);
        job.inspect_err(|error| tracing::warn!(%error, "pane runs without a memory limit"))
            .ok()
    }

    /// A job for the commands of check `id`, capped at `limit` bytes; its
    /// hits are kept for [`Self::forget_check`].
    pub(crate) fn check_job(&mut self, id: &str, limit: u64) -> Option<Arc<MemoryJob>> {
        let job = Arc::new(self.job(limit)?);
        self.checks.insert(id.to_string(), Arc::clone(&job));
        Some(job)
    }

    /// Stop watching check `id`; its first hit, if it had one.
    pub(crate) fn forget_check(&mut self, id: &str) -> Option<LimitHit> {
        self.checks.remove(id);
        self.check_hits.remove(id)
    }

    pub(crate) fn adopt(&mut self, agent: &AgentId, job: MemoryJob, worker: bool) {
        if worker {
            self.workers.insert(agent.0.clone());
        } else {
            self.workers.remove(&agent.0);
        }
        self.jobs.insert(agent.0.clone(), job);
    }

    /// Kill every process of a live agent's tree, those whose parent
    /// already exited included; an error without a job or off Windows.
    pub(crate) fn terminate(&self, agent: &AgentId) -> Result<(), String> {
        let job = self.jobs.get(&agent.0).ok_or("no job")?;
        job.terminate().map_err(|error| error.to_string())
    }

    /// CPU time (ms) used so far by a live agent's process tree; `None`
    /// without a job or off Windows.
    pub(crate) fn cpu_time_ms(&self, agent: &AgentId) -> Option<u64> {
        self.jobs.get(&agent.0)?.cpu_time_ms().ok()
    }

    /// The daemon-wide budget job, once made.
    #[cfg(test)]
    pub(crate) fn budget_job(&self) -> Option<&MemoryJob> {
        self.budget.as_deref()
    }

    /// The job of a live agent.
    #[cfg(all(test, windows))]
    pub(crate) fn job_of(&self, agent: &AgentId) -> Option<&MemoryJob> {
        self.jobs.get(&agent.0)
    }

    /// New hits of live agents' jobs, with the agent each belongs to. A
    /// budget hit goes to the agent or check whose tree holds the process;
    /// one nobody holds (a setup command's, or a process already gone)
    /// comes back with no agent.
    fn take_hits(&mut self) -> Vec<(Option<AgentId>, LimitHit)> {
        let Some(watch) = &self.watch else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for hit in watch.take_hits() {
            if let Some(budget) = self
                .budget
                .as_ref()
                .filter(|budget| budget.key() == hit.key)
            {
                let hit = complete_hit(hit, budget);
                if !self.reported.contains(&(hit.key, hit.pid)) {
                    // What the machine had left: the next crash log shows it.
                    tracing::warn!(
                        pid = hit.pid,
                        image = %hit.image,
                        peak = hit.peak_commit,
                        limit = hit.limit,
                        memory = %self.state(),
                        "a tree hit the memory budget"
                    );
                }
                // Known at the hit, else asked now (the process may be gone).
                let holds =
                    |job: &MemoryJob| hit.within.contains(&job.key()) || job.contains(hit.pid);
                if let Some((agent, _)) = self.jobs.iter().find(|(_, job)| holds(job)) {
                    if self.reported.insert((hit.key, hit.pid)) {
                        found.push((Some(AgentId(agent.clone())), hit));
                    }
                } else if let Some((check, _)) = self.checks.iter().find(|(_, job)| holds(job)) {
                    self.reported.insert((hit.key, hit.pid));
                    self.check_hits.entry(check.clone()).or_insert(hit);
                } else if self.reported.insert((hit.key, hit.pid)) {
                    found.push((None, hit));
                }
                continue;
            }
            let Some((agent, job)) = self.jobs.iter().find(|(_, job)| job.key() == hit.key) else {
                // A check's: kept for its result, not reported on its own.
                if let Some((check, job)) = self.checks.iter().find(|(_, job)| job.key() == hit.key)
                {
                    self.check_hits
                        .entry(check.clone())
                        .or_insert_with(|| complete_hit(hit, job));
                }
                continue;
            };
            if self.reported.insert((hit.key, hit.pid)) {
                found.push((Some(AgentId(agent.clone())), complete_hit(hit, job)));
            }
        }
        found
    }
}

/// Put `job` at `limit` bytes (0 = none) unless it is there already.
fn set_limit(job: &MemoryJob, limit: u64) {
    if job.memory().is_ok_and(|memory| memory.limit != limit) {
        if let Err(error) = job.set_limit(limit) {
            tracing::warn!(%error, "could not change the memory budget");
        }
    }
}

/// Bytes for people: `256 MiB`, `8.0 GiB`.
pub(crate) fn size(bytes: u64) -> String {
    if bytes < 1 << 30 {
        format!("{} MiB", bytes >> 20)
    } else {
        format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64)
    }
}

/// MiB to bytes; `None` stays unset.
fn mib(mb: Option<u64>) -> Option<u64> {
    mb.map(|mb| mb.saturating_mul(1 << 20))
}

/// The caps `global` gives a pane of a plan without its own
/// `memory_limit_mb`, a worker's and the budget, on a machine with
/// `machine`'s defaults (bytes; 0 = none).
pub(crate) fn limits(global: &GlobalSettings, machine: MemoryLimits) -> MemoryLimits {
    let pane_limit = mib(global.memory_limit_mb).unwrap_or(machine.default_pane_limit);
    // An explicit pane cap also bounds the worker default: a worker never
    // gets more than an orchestrator unless set so.
    let worker_default = match pane_limit {
        0 => machine.default_worker_limit,
        cap => machine.default_worker_limit.min(cap),
    };
    MemoryLimits {
        pane_limit,
        worker_limit: mib(global.worker_memory_limit_mb).unwrap_or(worker_default),
        budget: mib(global.memory_budget_mb).unwrap_or(machine.default_budget),
        ..machine
    }
}

/// The machine's memory and default caps; all 0 when unknown.
fn machine(status: Option<MemoryStatus>) -> MemoryLimits {
    status
        .map(|status| MemoryLimits {
            total_ram: status.total_ram,
            commit_limit: status.commit_limit,
            default_pane_limit: status.default_tree_limit(),
            default_worker_limit: status.default_worker_limit(),
            default_budget: status.default_budget(),
            ..MemoryLimits::default()
        })
        .unwrap_or_default()
}

/// A cap for people: a size, or `none`.
fn cap(bytes: u64) -> String {
    if bytes == 0 {
        "none".into()
    } else {
        size(bytes)
    }
}

/// The machine's memory and the caps, for the startup log.
fn summary(limits: &MemoryLimits, status: Option<MemoryStatus>) -> String {
    let caps = format!(
        "pane_limit={} worker_limit={} budget={}",
        cap(limits.pane_limit),
        cap(limits.worker_limit),
        cap(limits.budget)
    );
    match status {
        Some(status) => format!(
            "ram={} commit_limit={} commit_free={} {caps}",
            size(status.total_ram),
            size(status.commit_limit),
            size(status.commit_free),
        ),
        None => caps,
    }
}

impl Daemon {
    /// Memory of the machine and the caps the daemon-wide settings give,
    /// for the startup log: `ram=… commit_limit=… commit_free=…
    /// pane_limit=… worker_limit=… budget=…`.
    /// Once the budget job is open, also what it holds: `budget_job=new`,
    /// or `budget_job=reopened (3 processes, 2.1 GiB committed)` with the
    /// trees an earlier daemon left behind.
    pub fn memory_summary(&self) -> Result<String, DaemonError> {
        let mut line = summary(&self.memory_limits()?, self.memory.machine_status());
        if self.memory.budget.is_some() {
            match self.memory.left_behind {
                Some((processes, commit)) => line.push_str(&format!(
                    " budget_job=reopened ({processes} processes, {} committed)",
                    size(commit)
                )),
                None => line.push_str(" budget_job=new"),
            }
        }
        Ok(line)
    }

    /// Open the budget job at startup: one an earlier daemon of this
    /// journal left trees in counts them from the start (see the module
    /// doc), and [`Self::memory_summary`] says what it holds.
    pub fn open_memory_budget(&mut self) -> Result<(), DaemonError> {
        self.memory_budget().map(drop)
    }

    /// The caps in effect under the daemon-wide settings (for snapshots).
    pub(crate) fn memory_limits(&self) -> Result<MemoryLimits, DaemonError> {
        Ok(limits(
            &self.journal.global_settings()?,
            machine(self.memory.machine_status()),
        ))
    }

    /// Commit cap in bytes for a pane of `run` (`worker`: a worker's, its
    /// checks' and its setup commands'); 0 = none.
    pub(crate) fn pane_memory_limit(
        &self,
        run: Option<&Run>,
        worker: bool,
    ) -> Result<u64, DaemonError> {
        if let Some(mb) = run.and_then(|run| run.settings.memory_limit_mb) {
            return Ok(mb.saturating_mul(1 << 20));
        }
        let limits = self.memory_limits()?;
        Ok(if worker {
            limits.worker_limit
        } else {
            limits.pane_limit
        })
    }

    /// Commit the budget leaves free for the daemon and the rest of the
    /// machine: the daemon-wide dispatch reserve, at least [`MIN_HEADROOM`].
    fn budget_headroom(global: &GlobalSettings) -> u64 {
        global
            .dispatch_memory_reserve_mb
            .unwrap_or(DEFAULT_DISPATCH_MEMORY_RESERVE_MB)
            .saturating_mul(1 << 20)
            .max(MIN_HEADROOM)
    }

    /// The budget job sized to the settings and the machine now
    /// ([`budget_limit_now`]), for a new process tree. Trees an earlier
    /// daemon left in it take their commit off the cap of this daemon's.
    pub(crate) fn memory_budget(&mut self) -> Result<Option<Arc<MemoryJob>>, DaemonError> {
        let global = self.journal.global_settings()?;
        let status = self.memory.machine_status();
        let before = self
            .memory
            .budget
            .as_ref()
            .and_then(|budget| budget.memory().ok())
            .map(|memory| memory.limit);
        self.memory.open_budget();
        let left = self.memory.left_behind_commit();
        let cap = match limits(&global, machine(status)).budget {
            // Never 0 (none) when they take it all: the floor applies.
            cap if cap > 0 && left > 0 => cap.saturating_sub(mib_up(left)).max(1 << 20),
            cap => cap,
        };
        let live = self.memory.live_status();
        let limit = budget_limit_now(
            cap,
            live.as_ref(),
            self.memory.own_budget_used(),
            Self::budget_headroom(&global),
        );
        let budget = self.memory.budget(limit);
        // Lowered under its cap by a gigabyte or more: say what the machine
        // had left.
        if limit < cap && before.is_some_and(|before| before >= limit.saturating_add(1 << 30)) {
            tracing::warn!(
                cap = %size(cap),
                memory = %self.memory.state(),
                "memory budget lowered: little commit left beyond the headroom"
            );
        }
        Ok(budget)
    }

    /// Size the budget to the machine again, every few seconds at most
    /// (maintenance thread): the commit limit and what else uses commit
    /// change while trees run.
    pub(crate) fn resize_memory_budget(&mut self) -> Result<(), DaemonError> {
        if self.memory.budget.is_none()
            || self
                .memory
                .resized_at
                .is_some_and(|at| at.elapsed() < BUDGET_RESIZE_EVERY)
        {
            return Ok(());
        }
        self.memory.resized_at = Some(Instant::now());
        self.memory_budget()?;
        Ok(())
    }

    /// Replace the machine's free memory as dispatch sees it (tests).
    #[cfg(test)]
    pub(crate) fn set_memory_probe(
        &mut self,
        probe: impl Fn() -> Option<FreeMemory> + Send + Sync + 'static,
    ) {
        self.memory.probe = Some(Arc::new(probe));
    }

    /// Replace the machine's memory (tests): the budget is sized to it,
    /// and dispatch and checks see its free commit and RAM unless
    /// [`Self::set_memory_probe`] says otherwise.
    #[cfg(test)]
    pub(crate) fn set_memory_status_probe(
        &mut self,
        probe: impl Fn() -> Option<MemoryStatus> + Send + Sync + 'static,
    ) {
        self.memory.status_probe = Some(Arc::new(probe));
    }

    /// Memory a starting worker or check can use: the machine's free
    /// commit, and no more than the room left under the budget's cap (the
    /// setting, else the machine's default), and its available RAM; `None`
    /// when unknown.
    fn free_for_worker(&self) -> Option<FreeMemory> {
        if let Some(probe) = &self.memory.probe {
            return probe();
        }
        // An e2e daemon with fake agents says what is free; a daemon under
        // test never waits on the machine's memory (other tests use it).
        let set = std::env::var(TEST_FREE_MEMORY_ENV)
            .ok()
            .and_then(|mb| mb.trim().parse::<u64>().ok())
            .map(|mb| FreeMemory {
                commit: mb.saturating_mul(1 << 20),
                ram: mb.saturating_mul(1 << 20),
            });
        if set.is_some() || (crate::test_mode::active() && self.memory.status_probe.is_none()) {
            return set;
        }
        let status = self.memory.machine_status()?;
        // The cap, not the job's limit now: that one already keeps the
        // headroom free, and the reserve below must not count twice.
        // Trees an earlier daemon left in the budget count.
        let cap = self.memory_limits().ok().map(|limits| limits.budget);
        let room = cap
            .filter(|cap| *cap > 0 && self.memory.budget.is_some())
            .map(|cap| cap.saturating_sub(self.memory.budget_used()));
        Some(FreeMemory {
            commit: room.map_or(status.commit_free, |room| room.min(status.commit_free)),
            ram: status.ram_free,
        })
    }

    /// The reserve a start of `run` keeps free (`dispatch_memory_reserve_mb`,
    /// the plan's else the daemon's) and what a worker or check is
    /// expected to need (`worker_memory_estimate_mb`, else 4 GiB and at
    /// most a worker's cap), in bytes.
    fn reserve_and_estimate(&self, run: Option<&Run>) -> Result<(u64, u64), DaemonError> {
        let global = self.journal.global_settings()?;
        let reserve = run
            .and_then(|run| run.settings.dispatch_memory_reserve_mb)
            .or(global.dispatch_memory_reserve_mb)
            .unwrap_or(DEFAULT_DISPATCH_MEMORY_RESERVE_MB)
            .saturating_mul(1 << 20);
        let estimate = match mib(global.worker_memory_estimate_mb) {
            Some(estimate) => estimate,
            None => {
                let cap = match self.pane_memory_limit(run, true)? {
                    0 => machine(self.memory.machine_status()).default_worker_limit,
                    cap => cap,
                };
                cap.min(DEFAULT_WORKER_MEMORY_ESTIMATE_MB << 20)
            }
        };
        Ok((reserve, estimate))
    }

    /// What is short for a start needing `estimate` on top of `reserve`
    /// ("2.0 GiB free, 6.0 GiB needed (2.0 GiB reserve + 4.0 GiB for
    /// `what`)"), with the free memory it saw; `None` when it fits, with a
    /// reserve of 0, or with memory unknown. Commit runs out first and
    /// crashes; RAM only has to keep half the reserve (the rest pages).
    fn memory_shortfall(
        &self,
        reserve: u64,
        estimate: u64,
        what: &str,
    ) -> Option<(String, FreeMemory, u64)> {
        if reserve == 0 {
            return None;
        }
        let needed = reserve.saturating_add(estimate);
        let free = self.free_for_worker()?;
        let ram_floor = reserve / 2;
        let short = if free.commit < needed {
            format!(
                "{} free, {} needed ({} reserve + {} for {what})",
                size(free.commit),
                size(needed),
                size(reserve),
                size(estimate)
            )
        } else if free.ram < ram_floor {
            format!(
                "{} RAM free, {} needed (half the reserve)",
                size(free.ram),
                size(ram_floor)
            )
        } else {
            return None;
        };
        Some((short, free, needed))
    }

    /// Log a start held for memory once, with the machine's memory, until
    /// it starts (`key`: "run-7", "check-12").
    fn log_memory_hold(&mut self, key: &str, reason: &str) {
        if self.memory.held.insert(key.to_string()) {
            tracing::warn!(
                start = key,
                reason,
                memory = %self.memory.state(),
                "start held for memory"
            );
        }
    }

    /// Why `run`'s next worker may not start yet: the free commit (see
    /// [`Self::free_for_worker`]) is below the reserve
    /// (`dispatch_memory_reserve_mb`, the plan's else the daemon's) plus
    /// what a worker is expected to need (`worker_memory_estimate_mb`, else
    /// 4 GiB and at most a worker's cap), or the available RAM below half
    /// the reserve. `None` with a reserve of 0, memory unknown, or
    /// nothing of Sambl's running that could free any (waiting would then
    /// last for good). The stage starts by itself once there is room
    /// (`retry_memory_waits`).
    pub(crate) fn memory_wait_reason(&mut self, run: &Run) -> Result<Option<String>, DaemonError> {
        let key = run.id.0.clone();
        let (reserve, estimate) = self.reserve_and_estimate(Some(run))?;
        let Some((short, free, needed)) = self.memory_shortfall(reserve, estimate, "a worker")
        else {
            self.memory.held.remove(&key);
            return Ok(None);
        };
        let running = self.checks.running_any()
            || self
                .journal
                .active_attempts()?
                .iter()
                .any(|attempt| attempt.agent_id.is_some());
        if !running {
            tracing::warn!(
                free = free.commit,
                ram = free.ram,
                needed,
                run = %run.id.0,
                memory = %self.memory.state(),
                "little memory free, but no worker or check of Sambl runs: starting the worker anyway"
            );
            self.memory.held.remove(&key);
            return Ok(None);
        }
        let wait = format!("{MEMORY_WAIT}, {short}");
        self.log_memory_hold(&key, &wait);
        Ok(Some(wait))
    }

    /// Why a check about to run its commands on this PC, or a worker's
    /// setup command, may not start yet (`key` names it in the log): as
    /// for a worker ([`Self::memory_wait_reason`]), "waiting: memory, …".
    /// It starts anyway when nothing of Sambl that could free memory
    /// runs: no check on this PC, no setup command, and no worker but
    /// `attempt_id`'s that is not itself waiting for a check.
    pub(crate) fn start_memory_hold(
        &mut self,
        key: &str,
        run_id: &RunId,
        attempt_id: Option<&str>,
        what: &str,
    ) -> Result<Option<String>, DaemonError> {
        let run = self.run_by_id(run_id);
        let (reserve, estimate) = self.reserve_and_estimate(run.as_ref())?;
        let Some((short, free, needed)) = self.memory_shortfall(reserve, estimate, what) else {
            self.memory.held.remove(key);
            return Ok(None);
        };
        let could_free = self.checks.running_any()
            || self.setups_running()
            || self.journal.active_attempts()?.iter().any(|attempt| {
                Some(attempt.id.as_str()) != attempt_id
                    && attempt
                        .agent_id
                        .as_ref()
                        .is_some_and(|agent| !self.checks.busy_agent(&agent.0))
            });
        if !could_free {
            tracing::warn!(
                start = key,
                free = free.commit,
                ram = free.ram,
                needed,
                memory = %self.memory.state(),
                "little memory free, but nothing of Sambl runs that could free any: starting anyway"
            );
            self.memory.held.remove(key);
            return Ok(None);
        }
        let wait = format!("{START_MEMORY_WAIT}, {short}; it starts by itself once that is free");
        self.log_memory_hold(key, &wait);
        Ok(Some(wait))
    }

    /// Forget a held start that ended without starting (a cancelled check).
    pub(crate) fn forget_memory_hold(&mut self, key: &str) {
        self.memory.held.remove(key);
    }

    /// Dispatch again the plans with a stage waiting for memory, once a
    /// worker would now fit (maintenance thread).
    pub(crate) fn retry_memory_waits(&mut self) -> Result<Vec<u64>, DaemonError> {
        let waiting: Vec<RunId> = self
            .journal
            .active_attempts()?
            .into_iter()
            .filter(|attempt| {
                attempt.agent_id.is_none()
                    && attempt
                        .exit_reason
                        .as_deref()
                        .is_some_and(|reason| reason.starts_with(MEMORY_WAIT))
            })
            .map(|attempt| attempt.run_id)
            .collect();
        let mut seqs = Vec::new();
        let mut done: HashSet<RunId> = HashSet::new();
        for run_id in waiting {
            if !done.insert(run_id.clone()) {
                continue;
            }
            let Some(run) = self.run_by_id(&run_id) else {
                continue;
            };
            // A paused or archived plan starts nothing: retrying it ran a
            // whole reconcile under the lock every round for nothing.
            // Resuming a plan reconciles it.
            if run.paused || run.archived {
                continue;
            }
            if self.memory_wait_reason(&run)?.is_none() {
                seqs.extend(self.reconcile_runnable_stage(&run_id)?);
            }
        }
        Ok(seqs)
    }

    /// Put the live jobs at the caps the current settings give them.
    pub(crate) fn refresh_memory_limits(&mut self) -> Result<(), DaemonError> {
        if self.memory.budget.is_some() {
            self.memory_budget()?;
        }
        if self.memory.jobs.is_empty() {
            return Ok(());
        }
        let runs = self.journal.runs()?;
        for agent in self.journal.agents()? {
            let Some(job) = self.memory.jobs.get(&agent.id.0) else {
                continue;
            };
            let run = runs.iter().find(|run| run.id == agent.run_id);
            let worker = self.memory.workers.contains(&agent.id.0);
            let limit = self.pane_memory_limit(run, worker)?;
            if let Err(error) = job.set_limit(limit) {
                tracing::warn!(%error, agent = %agent.id.0, "could not change a pane's memory limit");
            }
        }
        Ok(())
    }

    /// Report limit hits since the last poll, and forget the jobs of agents
    /// that are gone (their leftover processes keep the cap).
    pub(crate) fn report_memory_limits(&mut self) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        for (agent, hit) in self.memory.take_hits() {
            match agent {
                Some(agent) => seqs.extend(self.report_memory_limit(&agent, &hit)?),
                None => tracing::warn!(
                    pid = hit.pid,
                    image = %hit.image,
                    peak = hit.peak_commit,
                    limit = hit.limit,
                    "a process outside any pane or check (a setup command, or one already gone) hit the memory budget"
                ),
            }
        }
        let ptys = &self.ptys;
        self.memory.jobs.retain(|agent, _| ptys.contains_key(agent));
        let jobs = &self.memory.jobs;
        self.memory.workers.retain(|agent| jobs.contains_key(agent));
        Ok(seqs)
    }

    fn report_memory_limit(
        &mut self,
        agent_id: &AgentId,
        hit: &LimitHit,
    ) -> Result<Vec<u64>, DaemonError> {
        let budget = self
            .memory
            .budget
            .as_ref()
            .is_some_and(|budget| budget.key() == hit.key);
        let Some(agent) = self
            .journal
            .agents()?
            .into_iter()
            .find(|agent| agent.id == *agent_id)
        else {
            return Ok(Vec::new());
        };
        let attempt = self.journal.attempts()?.into_iter().rev().find(|attempt| {
            attempt.agent_id.as_ref() == Some(agent_id)
                && matches!(
                    attempt.status,
                    AttemptStatus::Created | AttemptStatus::Running
                )
        });
        let image = if hit.image.is_empty() {
            "A process".to_string()
        } else {
            format!("`{}`", hit.image)
        };
        let owner = match &attempt {
            Some(attempt) => format!("attempt {}", attempt.id),
            None => format!("agent {}", agent_id.0),
        };
        tracing::warn!(
            agent = %agent_id.0,
            pid = hit.pid,
            image = %hit.image,
            peak = hit.peak_commit,
            limit = hit.limit,
            "pane process hit its memory limit"
        );
        let which = if budget {
            format!(
                "the {} memory budget shared by every pane, check and setup command, from a tree of {owner}",
                size(hit.limit)
            )
        } else {
            format!("the {} memory limit of {owner}", size(hit.limit))
        };
        let label = format!(
            "{image} (pid {}) hit {which} (peak commit {}). Windows refused the allocation; the agent was told to run a narrower command.",
            hit.pid,
            size(hit.peak_commit),
        );
        let mut seqs = vec![self.journal.append(&Event::AttentionUpserted {
            item: AttentionItem {
                id: memory_limit_attention_id(
                    attempt
                        .as_ref()
                        .map(|attempt| attempt.id.as_str())
                        .unwrap_or(agent_id.0.as_str()),
                ),
                label,
                run_id: Some(agent.run_id.clone()),
                kind: Some(ATTENTION_MEMORY_LIMIT.into()),
                stage_id: attempt.as_ref().map(|attempt| attempt.stage_id.clone()),
                attempt_id: attempt.as_ref().map(|attempt| attempt.id.clone()),
                agent_id: Some(agent_id.clone()),
                ..AttentionItem::default()
            },
        })?];
        let process = if hit.image.is_empty() {
            format!("pid {}", hit.pid)
        } else {
            format!("{}, pid {}", hit.image, hit.pid)
        };
        let message = OrchestrationMessage {
            id: self.fresh_id("message"),
            run_id: agent.run_id.clone(),
            from: "daemon".into(),
            to: agent_id.0.clone(),
            message_type: "memory_limit".into(),
            subject: "A command exceeded the memory limit".into(),
            body: format!(
                "A process you started ({process}) tried to commit more than {} (peak {}), so Windows refused its allocation and that command probably failed or crashed with an out-of-memory error. Do not rerun it as is: run a narrower command instead, e.g. one test file or project, without watch mode or coverage, with fewer parallel workers.",
                if budget {
                    format!(
                        "the {} memory budget all Sambl panes share (other panes use part of it)",
                        size(hit.limit)
                    )
                } else {
                    format!("the {} memory limit of your session", size(hit.limit))
                },
                size(hit.peak_commit),
            ),
            stage_id: attempt.as_ref().map(|attempt| attempt.stage_id.clone()),
            attempt_id: attempt.as_ref().map(|attempt| attempt.id.clone()),
            created_at: Self::now_millis().to_string(),
            attention_id: None,
            queued_for: None,
            delivered_at: None,
            undeliverable: None,
            route: None,
        };
        seqs.push(self.journal.append(&Event::MessageCreated {
            message: message.clone(),
        })?);
        // Typing it into a plain terminal would run it as a command.
        if self.agent_cli(agent_id)?.is_some() {
            seqs.extend(self.deliver_message(&message));
        }
        Ok(seqs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workers_default_below_orchestrators_and_settings_override_both() {
        let gib = 1u64 << 30;
        // The machine of 2026-09-28: 13.9 GB RAM, 40.7 GB commit limit.
        let machine = MemoryLimits {
            total_ram: 14 * gib,
            commit_limit: 40 * gib,
            default_pane_limit: 14 * gib,
            default_worker_limit: 10 * gib,
            default_budget: 30 * gib,
            ..MemoryLimits::default()
        };
        let auto = limits(&GlobalSettings::default(), machine);
        assert_eq!(
            (auto.pane_limit, auto.worker_limit, auto.budget),
            (14 * gib, 10 * gib, 30 * gib)
        );
        // A lower pane cap bounds the worker default; 0 lifts only the pane cap.
        let set = |pane, worker, budget| GlobalSettings {
            memory_limit_mb: pane,
            worker_memory_limit_mb: worker,
            memory_budget_mb: budget,
            ..GlobalSettings::default()
        };
        let low = limits(&set(Some(8192), None, None), machine);
        assert_eq!((low.pane_limit, low.worker_limit), (8 * gib, 8 * gib));
        let none = limits(&set(Some(0), None, None), machine);
        assert_eq!((none.pane_limit, none.worker_limit), (0, 10 * gib));
        let own = limits(&set(Some(4096), Some(6144), Some(0)), machine);
        assert_eq!(
            (own.pane_limit, own.worker_limit, own.budget),
            (4 * gib, 6 * gib, 0)
        );
        assert_eq!(own.default_worker_limit, 10 * gib, "defaults stay visible");
    }

    #[test]
    fn sizes_read_naturally() {
        assert_eq!(size(256 << 20), "256 MiB");
        assert_eq!(size(8 << 30), "8.0 GiB");
        assert_eq!(size(14_900_000_000), "13.9 GiB");
    }

    fn status(limit_gib: u64, free_gib: u64) -> MemoryStatus {
        let gib = 1u64 << 30;
        MemoryStatus {
            total_ram: 14 * gib,
            commit_limit: limit_gib * gib,
            commit_free: free_gib * gib,
            ram_free: 2 * gib,
        }
    }

    #[test]
    fn the_budget_leaves_the_headroom_of_the_commit_free_now() {
        let gib = 1u64 << 30;
        // 2026-11-29 after the 20:48 crash: 55.9 GiB limit, 23 GiB of it
        // used outside the budget. Three quarters of the limit would let
        // Sambl's trees take every byte left; the budget keeps 2 GiB free.
        let machine = status(56, 33);
        assert_eq!(machine.default_budget(), 42 * gib);
        assert_eq!(
            budget_limit_now(42 * gib, Some(&machine), 0, 2 * gib),
            31 * gib
        );
        // What its trees commit already stays theirs: 10 GiB used, 3 GiB
        // free leaves them 1 GiB more.
        assert_eq!(
            budget_limit_now(42 * gib, Some(&status(56, 3)), 10 * gib, 2 * gib),
            11 * gib
        );
        // Plenty free: the cap (setting or default) is the limit.
        assert_eq!(
            budget_limit_now(8 * gib, Some(&status(56, 40)), 0, 2 * gib),
            8 * gib
        );
        // Nothing beyond the headroom: never below what is committed, nor
        // below 1 GiB (a first worker still starts).
        assert_eq!(
            budget_limit_now(42 * gib, Some(&status(56, 1)), 5 * gib + 12345, 2 * gib),
            5 * gib + (1 << 20)
        );
        assert_eq!(
            budget_limit_now(42 * gib, Some(&status(56, 1)), 0, 2 * gib),
            gib
        );
        // A budget of 0 (none) and unknown memory stay as set.
        assert_eq!(budget_limit_now(0, Some(&machine), 0, 2 * gib), 0);
        assert_eq!(budget_limit_now(42 * gib, None, 0, 2 * gib), 42 * gib);
    }

    #[test]
    fn the_budget_shrinks_when_the_commit_limit_drops() {
        use std::sync::atomic::{AtomicU64, Ordering};
        let gib = 1u64 << 30;
        let mut daemon = Daemon::in_memory().unwrap();
        // The page file at 40 GiB with 30 GiB free; then the commit
        // limit drops to 30 GiB (page file back to its size on a full
        // disk) with 8 GiB free.
        let limit = Arc::new(AtomicU64::new(40));
        let free = Arc::new(AtomicU64::new(30));
        let (l, f) = (Arc::clone(&limit), Arc::clone(&free));
        daemon.set_memory_status_probe(move || {
            Some(status(l.load(Ordering::SeqCst), f.load(Ordering::SeqCst)))
        });
        let budget = |daemon: &mut Daemon| {
            daemon.memory_budget().unwrap();
            daemon
                .memory
                .budget_job()
                .map(|job| job.memory().unwrap().limit)
        };
        // Three quarters of 40 GiB, under 30 - 2 GiB free.
        assert_eq!(budget(&mut daemon), Some(28 * gib));
        assert_eq!(daemon.memory_limits().unwrap().budget, 30 * gib);
        limit.store(30, Ordering::SeqCst);
        free.store(8, Ordering::SeqCst);
        assert_eq!(budget(&mut daemon), Some(6 * gib));
        assert_eq!(daemon.memory_limits().unwrap().budget, 22 * gib + gib / 2);
        // The maintenance thread re-reads it every few seconds.
        free.store(4, Ordering::SeqCst);
        daemon.memory.resized_at = None;
        daemon.resize_memory_budget().unwrap();
        assert_eq!(
            daemon
                .memory
                .budget_job()
                .map(|job| job.memory().unwrap().limit),
            Some(2 * gib)
        );
        // A larger reserve keeps more free.
        daemon
            .execute(sambl_wire::Command::SettingsSet {
                settings: GlobalSettings {
                    dispatch_memory_reserve_mb: Some(3072),
                    ..GlobalSettings::default()
                },
            })
            .unwrap();
        assert_eq!(budget(&mut daemon), Some(gib));
        // The startup line and the hold line read the same machine.
        let state = daemon.memory.state().to_string();
        assert!(
            state.starts_with(
                "ram_free=2.0 GiB commit_free=4.0 GiB commit_limit=30.0 GiB budget_used="
            ),
            "{state}"
        );
        assert!(state.ends_with(" budget=1.0 GiB"), "{state}");
        assert!(daemon
            .memory_summary()
            .unwrap()
            .starts_with("ram=14.0 GiB commit_limit=30.0 GiB commit_free=4.0 GiB"));
    }
}
